//! Joins kept on a layer (#4161): `layer.addJoin`, `layer.removeJoin`, `layer.removeAllJoins`,
//! and working their columns out again when either side changes ([`Session::refresh_joins`]).

use std::collections::HashMap;
use std::sync::Weak;

use rustgis_analysis::{DuplicateStrategy, JoinFieldOptions, JoinFieldReport, join_field_within};
use rustgis_data::loss::{LossCode, Note};
use rustgis_data::{Dataset, Feature, Features, Field, GeometryType, Piece, RowRef, ValueRef};
use rustgis_map::design::RuleKind;
use rustgis_map::join::{Applied, Join, MAX_JOINS};
use rustgis_map::{Layer, Map};
use serde_json::{Value, json};

use super::{need_feature_layer, ps};
use crate::project::{Project, Table};
use crate::{CmdResult, CommandSpec as C, Session};

const NO_SOURCE: &str = "no other table or layer of the map is named";

/// The memory planned for each joined value while its column is made, and for each row of the
/// joined side while the index of its keys is held.
const BYTES_A_VALUE: u64 = 64;

/// What a join past the [`MAX_JOINS`] a layer takes is kept as.
const OVER: &str = "the layer has more joins than it takes";

/// What a layer's definition query is called where it is said.
const QUERY: &str = "definition query";

#[cfg(test)]
thread_local! {
    /// The memory a test plans for, in place of the computer's.
    static ROOM: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// How many times a column was looked for by name: a frame looks for each join's key only.
    static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many rows were matched against a joined side.
    static MATCHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many fields a `not_given` call indexes.
    static INDEXED_FIELDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn commands() -> Vec<C> {
    vec![
        C::new("layer.addJoin", "Add Join", "Data › Data Design", add)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .when(need_feature_layer)
            .params(r#"{"layer"?: name|id, "field": the layer's key field, "joinTable": name of a standalone table or of a layer of the map, "joinField"?: its key field (default: "field")} (adds its fields, read-only, as <joinTable>.<field>; kept up to date and saved with the project)"#),
        C::new("layer.removeJoin", "Remove Join", "Data › Data Design", remove)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .when(need_feature_layer)
            .params(r#"{"layer"?: name|id, "name"?: the join's name, as its fields begin (needed when the layer has several)}"#),
        C::new("layer.removeAllJoins", "Remove All Joins", "Data › Data Design", remove_all)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .when(need_feature_layer)
            .params(r#"{"layer"?: name|id}"#),
    ]
}

/// The table or layer a join reads.
struct Source<'a> {
    /// Among tables, or among the map's layers.
    id: u32,
    name: &'a str,
    instance: u64,
    is_table: bool,
    /// Its data as it stands, its own joins included: what says whether it changed.
    shown: &'a Dataset,
    /// The layer, when it is one: a join reads its own data, without its joins.
    layer: Option<&'a Layer>,
}

impl<'a> Source<'a> {
    fn table(t: &'a Table) -> Self {
        Source { id: t.id, name: &t.dataset.name, instance: t.instance_id(), is_table: true, shown: &t.dataset, layer: None }
    }

    fn layer(l: &'a Layer) -> Self {
        Source { id: l.id, name: &l.name, instance: l.instance_id(), is_table: false, shown: &l.dataset, layer: Some(l) }
    }

    fn data(&self) -> std::borrow::Cow<'a, Dataset> {
        self.layer.map_or(std::borrow::Cow::Borrowed(self.shown), Layer::own_dataset)
    }
}

/// The runtime identity of what `join` last read, or for a join not found yet of what its saved id
/// named. 0: neither.
fn last_read(join: &Join) -> u64 {
    match join.applied.from_instance {
        0 => join.applied.bound,
        read => read,
    }
}

/// The table or layer `join` of the layer `target` names: the one it last read, renamed or not, or
/// for a join not found yet the one its saved id named, else the only one of its name.
fn find<'a>(layers: &'a [Layer], tables: &'a [Table], target: &Layer, join: &Join) -> Result<Source<'a>, String> {
    let all = || tables.iter().map(Source::table).chain(layers.iter().filter(|l| l.id != target.id).map(Source::layer));
    let kind = |s: &Source| join.from_table.is_none_or(|table| s.is_table == table);
    let read = last_read(join);
    let known = all().find(|s| s.instance == read && kind(s));
    if let Some(known) = known {
        return Ok(known);
    }
    let mut named = all().filter(|s| kind(s) && s.name.eq_ignore_ascii_case(&join.from));
    let name = &join.from;
    let first = named.next().ok_or_else(|| format!("{NO_SOURCE} '{name}'"))?;
    if named.next().is_some() {
        return Err(format!("'{name}' names more than one table or layer: give them different names"));
    }
    Ok(first)
}

/// Finds what each join of a project names by the id saved with it, within the project as its file
/// gives it: before ids that are repeated are given anew, and before anything of it goes elsewhere,
/// where the same number would name something else. What follows goes by runtime identity.
pub(crate) fn bind_saved_sources(project: &mut Project) {
    let Project { maps, tables, offline_areas, .. } = project;
    let tables = by_id(tables.iter().map(|t| (t.id, t.instance_id())));
    for map in maps.iter_mut().chain(offline_areas.iter_mut().map(|a| &mut a.data)) {
        bind_map(map, Some(&tables));
    }
}

/// [`bind_saved_sources`] for a map file, which holds no tables: its joins of layers only. A table's
/// id would name some other table of the project it goes into, so those keep going by name.
pub(crate) fn bind_saved_layers(map: &mut Map) {
    bind_map(map, None);
}

/// Each id that one of `all` has, with that one's runtime identity: an id two have names neither (0).
fn by_id(all: impl Iterator<Item = (u32, u64)>) -> HashMap<u32, u64> {
    let mut found = HashMap::new();
    for (id, instance) in all {
        found.entry(id).and_modify(|held| *held = 0).or_insert(instance);
    }
    found
}

/// Binds each join of `map`'s layers to what its saved id names: a layer of the map, or one of
/// `tables` when they came with it.
fn bind_map(map: &mut Map, tables: Option<&HashMap<u32, u64>>) {
    let layers = by_id(map.layers.iter().map(|l| (l.id, l.instance_id())));
    for layer in map.layers.iter_mut().filter(|l| !l.joins.is_empty()) {
        for join in layer.joins.iter_mut().take(MAX_JOINS) {
            // A kind that isn't said leaves two ids to choose from, and 0 is no id.
            let read_from = match join.from_table {
                Some(true) => tables,
                Some(false) => Some(&layers),
                None => None,
            };
            join.applied.bound = match join.from_id {
                Some(id @ 1..) => read_from.and_then(|h| h.get(&id)).copied().unwrap_or(0),
                _ => 0,
            };
            // An id that names nothing is not kept: an offline area is never worked out to put
            // it right, and a repeated number goes to another table as the file is opened.
            if join.applied.bound == 0 {
                join.from_id = None;
            }
        }
    }
}

/// What `join` of `layer` reads now: `Some(Some(id))` a layer, `Some(None)` a table, `None`
/// neither. A file saving the layer judges by it what it holds, not by the source's name.
pub(crate) fn reads_from(layers: &[Layer], tables: &[Table], layer: &Layer, join: &Join) -> Option<Option<u32>> {
    find(layers, tables, layer, join).ok().map(|s| s.layer.map(|l| l.id))
}

/// Points the joins of the copied layers at the copies of what they read, where that was copied
/// with them: `copies` is each copied layer's name and identity as copied, and its copy's id.
pub(crate) fn follow_copies(map: &mut Map, copies: &[(String, u64, u32)]) {
    for (_, _, id) in copies {
        let Some(layer) = map.layer(*id) else { continue };
        let follow: Vec<Option<(String, u64)>> = layer
            .joins
            .iter()
            .map(|join| {
                if join.from_table == Some(true) {
                    return None;
                }
                let read = last_read(join);
                // By identity when it was found before, else (from a file) by a name one copy has.
                let mut found = copies.iter().filter(|(name, instance, copy)| {
                    copy != id && if read == 0 { name.eq_ignore_ascii_case(&join.from) } else { *instance == read }
                });
                let (_, _, copy) = found.next().filter(|_| found.next().is_none())?;
                map.layer(*copy).map(|l| (l.name.clone(), l.instance_id()))
            })
            .collect();
        let Some(layer) = map.layer_mut(*id) else { continue };
        for (join, follow) in layer.joins.iter_mut().zip(follow) {
            if let Some((name, instance)) = follow {
                join.from = name;
                join.from_table = Some(false);
                join.applied.from_instance = instance;
            }
        }
    }
}

/// [`find`], refusing a layer a join can't read from.
fn source<'a>(layers: &'a [Layer], tables: &'a [Table], target: &Layer, join: &Join) -> Result<Source<'a>, String> {
    let found = find(layers, tables, target, join)?;
    let Some(layer) = found.layer else { return Ok(found) };
    let name = &layer.name;
    if layer.is_raster() || layer.is_streamed() {
        return Err(format!("'{name}' is a raster or is read in place, so it can't be joined; export it to a layer first"));
    }
    // Two layers joining each other would be worked out again without end.
    let mut seen = vec![layer.id];
    let mut next = 0;
    while let Some(reader) = seen.get(next).and_then(|id| layers.iter().find(|l| l.id == *id)) {
        for join in reader.joins.iter().take(MAX_JOINS) {
            let Ok(Source { layer: Some(read), .. }) = find(layers, tables, reader, join) else { continue };
            if read.id == target.id {
                return Err(format!("'{name}' joins '{}' itself, directly or through other layers", target.name));
            }
            if !seen.contains(&read.id) {
                seen.push(read.id);
            }
        }
        next += 1;
    }
    Ok(found)
}

/// Why a layer can't have joins.
fn unjoinable(layer: &Layer) -> Option<String> {
    let name = &layer.name;
    if layer.is_streamed() {
        Some(format!("'{name}' is read in place, so it can't have joins; export it to a layer first"))
    } else if layer.edit_versions().is_some() {
        Some(format!("'{name}' is edited in a GeoPackage or PostGIS table, and joins aren't supported there yet"))
    } else {
        None
    }
}

/// The memory planned for the columns a join adds.
fn join_room() -> u64 {
    let room = rustgis_data::memory::planned(256 << 20, usize::MAX, 1) as u64;
    #[cfg(test)]
    let room = ROOM.get().unwrap_or(room);
    room
}

/// Why a join that needs `need` bytes is refused.
fn too_much(need: u64) -> String {
    let room = join_room();
    format!(
        "joining needs about {} MiB, more than the {} MiB planned for it: join a table with fewer fields or rows",
        need >> 20,
        room >> 20
    )
}

/// What a join of `rows` rows takes of the planned memory for its values: one for each of the
/// joined side's `fields` but the key, in every row.
fn values_need(rows: usize, fields: usize) -> u64 {
    (rows as u64).saturating_mul(fields.saturating_sub(1) as u64).saturating_mul(BYTES_A_VALUE)
}

/// What the index over a joined side of `rows` rows takes of it for the while its keys are
/// matched: a long side takes it however few rows the layer has.
fn index_need(rows: usize) -> u64 {
    (rows as u64).saturating_mul(BYTES_A_VALUE)
}

/// The joined columns of `join` for the rows of `target`, from the data `from`, and the bytes of
/// text they hold. `held` is what columns that stay already take of the planned memory. Refused for
/// want of memory, `short` takes the bytes it needs.
fn joined(
    target: &Dataset,
    from: &Dataset,
    join: &Join,
    held: u64,
    short: &mut Option<u64>,
) -> Result<(Features, Vec<Field>, JoinFieldReport, u64), String> {
    #[cfg(test)]
    MATCHED.set(MATCHED.get() + target.features.len());
    let values = values_need(target.features.len(), from.fields.len()).saturating_add(held);
    let need = values.saturating_add(index_need(from.features.len()));
    let Some(room) = join_room().checked_sub(need) else {
        *short = Some(need);
        return Err(too_much(need));
    };
    let prefix = format!("{}.", join.name);
    for field in &from.fields {
        let name = format!("{prefix}{}", field.name);
        if !field.name.eq_ignore_ascii_case(&join.from_field) && target.field_index(&name).is_some() {
            return Err(format!("the layer already has a field named '{name}'"));
        }
    }
    let options = JoinFieldOptions {
        target_field: &join.field,
        join_field: &join.from_field,
        fields_to_transfer: None,
        prefix: &prefix,
        duplicate_strategy: DuplicateStrategy::First,
        output_name: target.name.clone(),
    };
    // A text can be long, and copied to every row that shares its key.
    let (mut out, report, text) = join_field_within(target, from, &options, room)?.map_err(|text| {
        let need = need.saturating_add(text);
        *short = Some(need);
        too_much(need)
    })?;
    let fields = out.fields.split_off(target.fields.len().min(out.fields.len()));
    Ok((out.features, fields, report, text))
}

/// Puts the columns [`joined`] made on the layer.
fn attach(layer: &mut Layer, applied: &mut Applied, features: Features, fields: Vec<Field>) {
    layer.dataset.features = features;
    applied.fields = fields.iter().map(|f| f.name.clone()).collect();
    layer.dataset.fields.extend(fields);
    applied.failed = None;
}

/// The storage of the column of `ds` named `name`; nothing when it has none.
fn column(ds: &Dataset, name: &str) -> Vec<Piece> {
    #[cfg(test)]
    LOOKUPS.set(LOOKUPS.get() + 1);
    // As the join finds its key: the exact name first, of two that differ only by case.
    ds.find_field(name).ok().flatten().map(|i| ds.features.column_pieces(i)).unwrap_or_default()
}

/// Whether the two are the same storage, so nothing in it changed.
fn same(a: &[Piece], b: &[Piece]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.id() == b.id())
}

/// The joined side's own fields, with where each is: what a join of it reads. A change to what its
/// own joins add is no change to it.
fn own_of<'a>(from: &Source<'a>) -> impl Iterator<Item = (usize, &'a Field)> {
    let joined = from.layer.map(Layer::joined_names).unwrap_or_default();
    from.shown.fields.iter().enumerate().filter(move |(_, f)| !joined.contains(f.name.as_str()))
}

/// What a join reads of the joined side: the storage of its row ids and of its own columns, and
/// its own fields.
fn read_side(from: &Source) -> (Vec<Piece>, Vec<Field>) {
    let mut pieces = from.shown.features.id_pieces();
    let mut fields = Vec::new();
    for (i, field) in own_of(from) {
        pieces.extend(from.shown.features.column_pieces(i));
        fields.push(field.clone());
    }
    (pieces, fields)
}

/// Whether [`read_side`] would give what `applied` holds, without copying it.
fn reads_same(from: &Source, applied: &Applied) -> bool {
    let mut held = applied.from.iter();
    let mut is = |pieces: Vec<Piece>| pieces.iter().all(|p| held.next().is_some_and(|h| h.id() == p.id()));
    if !is(from.shown.features.id_pieces()) {
        return false;
    }
    let mut fields = applied.from_fields.iter();
    for (i, field) in own_of(from) {
        if fields.next() != Some(field) || !is(from.shown.features.column_pieces(i)) {
            return false;
        }
    }
    fields.next().is_none() && held.next().is_none()
}

/// Whether the layer's own data is what it was in `before`: a join worked out again since gives
/// it another table of rows, not other values of its own.
pub(super) fn own_unchanged(layer: &Layer, before: &Dataset) -> bool {
    let now = layer.own_dataset();
    now.fields == before.fields
        && same(&now.features.id_pieces(), &before.features.id_pieces())
        && now.features.shares_geometry(&before.features)
        && (0..now.fields.len()).all(|i| same(&now.features.column_pieces(i), &before.features.column_pieces(i)))
}

/// The definition of the key field `name`, found as the join finds its column.
fn key_field<'a>(ds: &'a Dataset, name: &str) -> Option<&'a Field> {
    ds.find_field(name).ok().flatten().and_then(|i| ds.fields.get(i))
}

/// Records the rows every join of the layer is now worked out for, and what of them it read. Not
/// for one past the most: a file can list any number, and each would hold the layer's field names.
fn seal(layer: &mut Layer) {
    let names: Vec<String> = layer.own_field_names().map(String::from).collect();
    let Layer { joins, dataset, .. } = layer;
    let rows = dataset.features.allocation_key();
    let mut at = names.len();
    for join in joins.iter_mut().take(MAX_JOINS) {
        let applied = &mut join.applied;
        applied.rows = rows.clone();
        applied.names.clone_from(&names);
        // The key, then the join's columns: it is its own field or an earlier join's.
        applied.key_field = key_field(dataset, &join.field).cloned();
        let end = at + applied.fields.len();
        let found = dataset.find_field(&join.field).ok().flatten();
        let kept: Vec<usize> = found.into_iter().chain(at..end).collect();
        // No geometry: an edit of it works no join out again, so the old one would stay in memory.
        applied.seen = dataset.features.values_only(&kept);
        at = end;
    }
}

/// Whether the layer's fields are its own as last joined, then each join's: one pass over them.
fn laid_out(layer: &Layer) -> bool {
    let Some(first) = layer.joins.first() else { return true };
    let expected = first.applied.names.iter().chain(layer.joins.iter().flat_map(|j| j.applied.fields.iter()));
    layer.dataset.fields.iter().map(|f| &f.name).eq(expected)
}

/// What of a layer's joins is to be worked out again.
#[derive(Clone, Copy)]
enum Change {
    /// Only the layer's rows or keys changed: the other rows' values stand ([`patch`]).
    Rows,
    Joins,
}

/// Whether the columns of `layer`'s joins are no longer what its keys, its rows and the joined
/// sides give. With `retry`, a join refused that would be taken now counts too.
fn stale(layers: &[Layer], tables: &[Table], layer: &Layer, retry: bool) -> Option<Change> {
    if !laid_out(layer) {
        return Some(Change::Joins);
    }
    let ids = layer.dataset.features.id_pieces();
    let mut rows = false;
    let mut at = layer.joins.first().map_or(0, |j| j.applied.names.len());
    for join in layer.joins.iter().take(MAX_JOINS) {
        let applied = &join.applied;
        let end = at + applied.fields.len();
        let columns: Vec<Piece> = (at..end).flat_map(|i| layer.dataset.features.column_pieces(i)).collect();
        at = end;
        let seen: Vec<Piece> = (1..=applied.fields.len()).flat_map(|i| applied.seen.column_pieces(i)).collect();
        // Never worked out, or made editable or read in place since: the columns come off.
        if (applied.from_instance == 0 && applied.failed.is_none()) || (!applied.fields.is_empty() && unjoinable(layer).is_some()) {
            return Some(Change::Joins);
        }
        let changed = !same(&applied.seen.id_pieces(), &ids)
            || !same(&applied.seen.column_pieces(0), &column(&layer.dataset, &join.field))
            || !same(&seen, &columns);
        rows |= changed;
        // A join refused for memory may fit the rows or keys as they are now, which only matching
        // tells, unless the values and the index alone are still too many.
        let may_fit = || {
            let rows = source(layers, tables, layer, join).map_or(0, |from| from.shown.features.len());
            values_need(layer.dataset.features.len(), applied.from_fields.len()).saturating_add(index_need(rows)) <= join_room()
        };
        if changed && applied.short.is_some() && may_fit() {
            return Some(Change::Joins);
        }
        // A key's type or time zone changes what every row matches.
        if applied.key_field.as_ref() != key_field(&layer.dataset, &join.field) {
            return Some(Change::Joins);
        }
        let again = match source(layers, tables, layer, join) {
            Ok(from) => !reads_same(&from, applied) || (retry && taken_now(layer, join)),
            Err(why) => applied.failed.as_ref() != Some(&why),
        };
        if again {
            return Some(Change::Joins);
        }
    }
    rows.then_some(Change::Rows)
}

/// Whether a join refused for want of memory, or for what the layer's design names, would be taken
/// now.
fn taken_now(layer: &Layer, join: &Join) -> bool {
    let applied = &join.applied;
    if let Some(need) = applied.short {
        return need <= join_room();
    }
    applied.blocked && {
        let others = applied.from_fields.iter().filter(|f| !f.name.eq_ignore_ascii_case(&join.from_field));
        let added: Vec<Field> = others.map(|f| Field { name: format!("{}.{}", join.name, f.name), ..f.clone() }).collect();
        designed(layer, &added).is_none()
    }
}

/// Joins only the rows that are new, have another key or hold other joined values than were last
/// worked out, so that adding or deleting rows doesn't join the whole layer again. False when
/// that can't be done.
fn patch(layers: &mut [Layer], tables: &[Table], at: usize) -> bool {
    let Some(layer) = layers.get(at) else { return false };
    let mut offset = layer.joins.first().map_or(0, |j| j.applied.names.len());
    // In order, each join written before the next is read: a later key may be an earlier field.
    for k in 0..layers.get(at).map_or(0, |l| l.joins.len().min(MAX_JOINS)) {
        let Some((layer, join)) = layers.get(at).and_then(|l| Some((l, l.joins.get(k)?))) else { return false };
        let width = join.applied.fields.len();
        if width == 0 {
            continue;
        }
        let Some(key) = layer.dataset.find_field(&join.field).ok().flatten() else { return false };
        let features = &layer.dataset.features;
        let pairs: Vec<(usize, usize)> = std::iter::once((key, 0)).chain((0..width).map(|i| (offset + i, 1 + i))).collect();
        // The joined values too: ids are given again, and a command that drops a row and adds one
        // with its id and key leaves only its lack of them to tell the two apart.
        let rows = features.rows_differing(&join.applied.seen, &pairs);
        // For large edits, rebuilding the join avoids writing most rows one cell at a time.
        if rows.len() > features.len() / 2 {
            return false;
        }
        if !rows.is_empty() {
            let Ok(from) = source(layers, tables, layer, join) else { return false };
            // What the other rows' values keep, against the planned memory. A full join counts
            // anew where this is too much.
            let kept = ((features.len() - rows.len()) as u64).saturating_mul(width as u64);
            let held = kept.saturating_mul(BYTES_A_VALUE).saturating_add(join.applied.text);
            let Some(field) = layer.dataset.fields.get(key) else { return false };
            let mut some = Dataset::new(layer.dataset.name.clone(), GeometryType::None, vec![field.clone()]);
            for &row in &rows {
                some.push(None, vec![features.value(row, key).to_value()]);
            }
            let Ok((values, fields, _, text)) = joined(&some, &from.data(), join, held, &mut None) else { return false };
            if layer.dataset.fields.get(offset..offset + width) != Some(fields.as_slice()) {
                return false;
            }
            let Some(layer) = layers.get_mut(at) else { return false };
            if let Some(join) = layer.joins.get_mut(k) {
                join.applied.text = join.applied.text.saturating_add(text);
            }
            for (n, &row) in rows.iter().enumerate() {
                for i in 0..width {
                    // After the key, the only column of `some`.
                    layer.dataset.features.set_value(row, offset + i, values.value(n, i + 1).to_value());
                }
            }
        }
        offset += width;
    }
    let Some(layer) = layers.get_mut(at) else { return false };
    seal(layer);
    true
}

/// Whether `expression` reads when `full` has a field and not once it is gone, as it is from
/// `masked`. `calculation` reads it as Calculate Field does, else as a where clause.
fn reads(expression: &str, full: &Dataset, masked: &Dataset, calculation: bool) -> bool {
    let read = |ds: &Dataset| match calculation {
        true => super::edit::Calculation::parse(expression, ds).is_ok(),
        false => rustgis_data::query::parse(expression, ds).is_ok(),
    };
    read(full) && !read(masked)
}

/// The first of the joined fields `names` that `expression` reads, of the fields of `full`.
fn read_field<'a>(expression: &str, full: &Dataset, names: &[&'a str], calculation: bool) -> Option<&'a str> {
    names.iter().copied().find(|name| {
        let mut masked = Dataset::new(full.name.clone(), full.geometry_type, full.fields.clone());
        for field in masked.fields.iter_mut().filter(|f| f.name == **name) {
            // A name no expression can write, in the same place, so the others keep theirs.
            field.name = "\u{0}".into();
        }
        reads(expression, full, &masked, calculation)
    })
}

/// The first part of the layer's data design that names one of `added`, and the field. A design
/// runs as a feature is edited, before the join is worked out again, so it can't use one.
fn designed(layer: &Layer, added: &[Field]) -> Option<(String, String)> {
    let design = &layer.design;
    let names: Vec<&str> = added.iter().map(|f| f.name.as_str()).collect();
    let named = |field: &str| names.iter().copied().find(|n| n.eq_ignore_ascii_case(field));
    let says = |what: String, field: &str| Some((what, field.to_string()));
    for domain in &design.domains {
        if let Some(field) = named(&domain.field) {
            return says("a domain".into(), field);
        }
    }
    if let Some(subtypes) = &design.subtypes {
        let defaults = subtypes.subtypes.iter().flat_map(|s| s.defaults.iter().map(|(f, _)| f));
        if let Some(field) = std::iter::once(&subtypes.field).chain(defaults).find_map(|f| named(f)) {
            return says("the subtypes".into(), field);
        }
    }
    for set in &design.contingent {
        if let Some(field) = set.fields.iter().find_map(|f| named(f)) {
            return says(format!("the contingent values '{}'", set.name), field);
        }
    }
    for template in &design.templates {
        if let Some(field) = template.defaults.iter().find_map(|(f, _)| named(f)) {
            return says(format!("the template '{}'", template.name), field);
        }
    }
    if design.rules.is_empty() {
        return None;
    }
    let mut full = Dataset::new(layer.dataset.name.clone(), layer.dataset.geometry_type, layer.dataset.fields.clone());
    full.fields.extend(added.iter().cloned());
    for rule in &design.rules {
        let calculation = rule.kind == RuleKind::Calculation;
        let used = calculation.then(|| named(&rule.field)).flatten().or_else(|| read_field(&rule.expression, &full, &names, calculation));
        if let Some(field) = used {
            return says(format!("the attribute rule '{}'", rule.name), field);
        }
    }
    None
}

/// A warning about keys the joined side repeats.
fn repeated(layer: &str, join: &Join, duplicates: usize) -> String {
    format!("{layer}: join '{}': rows of '{}' repeating a key: {duplicates}; the first row of each key is joined", join.name, join.from)
}

/// Whether `join`'s key is a field a join named `name` adds.
fn keyed_on(join: &Join, name: &str) -> bool {
    join.field.get(..name.len()).is_some_and(|p| p.eq_ignore_ascii_case(name))
        && join.field.get(name.len()..).is_some_and(|rest| rest.starts_with('.'))
}

/// Lists each join after the one its key comes from, so one pass works them all out.
fn order(joins: &mut [Join]) {
    let most = joins.len().min(MAX_JOINS);
    for start in 0..most {
        let Some(rest) = joins.get_mut(start..most) else { return };
        let waits = |join: &Join| rest.iter().any(|other| other.name != join.name && keyed_on(join, &other.name));
        let next = rest.iter().position(|join| !waits(join)).unwrap_or(0);
        if let Some(run) = rest.get_mut(..=next) {
            run.rotate_right(1);
        }
    }
}

/// The layer's definition query and display filters that don't read now: each with its text,
/// why, and whether it only waits for fields of joins ([`awaits`]).
fn unread_filters(layer: &Layer) -> Vec<(String, String, String, bool)> {
    let query = layer.definition_query.iter().map(|q| (QUERY.to_string(), q));
    let filters = layer.display_filters.iter().map(|f| (format!("display filter '{}'", f.name), &f.where_));
    query
        .chain(filters)
        .filter_map(|(what, text)| {
            let why = rustgis_data::query::parse_fields(text, &layer.dataset).err()?;
            let waits = awaits(&layer.joins, &layer.dataset, &[], text);
            Some((what, text.clone(), why.to_string(), waits))
        })
        .collect()
}

/// Works out every join of the layer at `at` again, adding what is to be said to `said`.
fn apply(layers: &mut [Layer], tables: &[Table], at: usize, said: &mut Vec<Note>) {
    let Some(layer) = layers.get_mut(at) else { return };
    // The joins with nothing in the data now: taken off with the rows replaced, never worked
    // out, or failed.
    let bare = layer.joins.iter().filter(|j| j.applied.names.is_empty() || j.applied.failed.is_some());
    let bare: Vec<String> = bare.map(|j| j.name.clone()).collect();
    let unread = unread_filters(layer);
    layer.detach_joins();
    order(&mut layer.joins);
    let count = layer.joins.len();
    // Said once: each join past the most is marked.
    if layer.joins.iter().skip(MAX_JOINS).any(|j| j.applied.failed.is_none()) {
        said.push(Note::loss(
            LossCode::DroppedJoin,
            format!("{}: only the first {MAX_JOINS} joins are worked out; kept without their fields: {}", layer.name, count - MAX_JOINS),
        ));
        for join in layer.joins.iter_mut().skip(MAX_JOINS) {
            join.applied.failed = Some(OVER.into());
            // Never looked up, so its id is not kept up with what it names.
            join.from_id = None;
        }
    }
    for k in 0..count.min(MAX_JOINS) {
        let Some(layer) = layers.get(at) else { return };
        let Some(join) = layer.joins.get(k) else { return };
        let found = source(layers, tables, layer, join);
        let read = found.as_ref().ok().map(|s| (s.name.to_string(), s.id, s.instance, s.is_table, read_side(s)));
        let mut short = None;
        let made = found.and_then(|from| match unjoinable(layer) {
            Some(why) => Err(why),
            None => joined(&layer.dataset, &from.data(), join, 0, &mut short),
        });
        let mut blocked = false;
        let made = made.and_then(|made| match designed(layer, &made.1) {
            Some((what, field)) => {
                blocked = true;
                Err(format!("{what} of the layer uses '{field}', which the join would add: remove it first"))
            }
            None => Ok(made),
        });
        let Some(layer) = layers.get_mut(at) else { return };
        let Some(mut join) = layer.joins.get(k).cloned() else { return };
        if let Some((name, id, instance, is_table, (pieces, fields))) = read {
            join.from = name;
            join.from_id = Some(id);
            join.applied.from_instance = instance;
            join.from_table = Some(is_table);
            join.applied.from = pieces;
            join.applied.from_fields = fields;
        } else {
            // Nothing was read, so the same rows coming back must count as a change; the fields too,
            // as a source with no rows has nothing else to compare.
            join.applied.from.clear();
            join.applied.from_fields.clear();
        }
        match made {
            Ok((features, fields, report, text)) => {
                attach(layer, &mut join.applied, features, fields);
                join.applied.text = text;
                if report.duplicate_keys != join.applied.duplicates && report.duplicate_keys > 0 {
                    said.push(Note::plain(repeated(&layer.name, &join, report.duplicate_keys)));
                }
                join.applied.duplicates = report.duplicate_keys;
                join.applied.short = None;
                join.applied.blocked = false;
            }
            Err(why) => {
                // Tried again and still short of memory: the figures differ, it is said once.
                if !(short.is_some() && join.applied.short.is_some()) && join.applied.failed.as_ref() != Some(&why) {
                    let gone = format!("{}: the fields of join '{}' aren't there: {why}", layer.name, join.name);
                    said.push(Note::loss(LossCode::DroppedJoin, gone));
                }
                join.applied.failed = Some(why);
                join.applied.short = short;
                join.applied.blocked = blocked;
            }
        }
        if let Some(slot) = layer.joins.get_mut(k) {
            *slot = join;
        }
    }
    let Some(layer) = layers.get_mut(at) else { return };
    seal(layer);
    // A filter that can't be read hides nothing: said for one that read before, or that waited
    // for fields and either doesn't read with them, or waits for one its join came back without.
    let back = layer.joins.iter().filter(|j| j.applied.failed.is_none() && bare.contains(&j.name));
    let back: Vec<Join> = back.cloned().collect();
    let lost: Vec<(LossCode, String)> = unread_filters(layer)
        .into_iter()
        .filter(|(_, text, _, waits)| {
            let was = unread.iter().find(|u| u.1 == *text);
            was.is_none_or(|u| u.3 && (!*waits || awaits(&back, &layer.dataset, &[], text)))
        })
        .map(|(what, _, why, _)| {
            let code = if what == QUERY { LossCode::AssumedNoQuery } else { LossCode::DroppedDisplayFilter };
            (code, format!("{what} ({why})"))
        })
        .collect();
    // The features a filter hid are drawn, so each kind is a loss, as a service refresh says it.
    for code in [LossCode::AssumedNoQuery, LossCode::DroppedDisplayFilter] {
        let names: Vec<&str> = lost.iter().filter(|(c, _)| *c == code).map(|(_, name)| name.as_str()).collect();
        if !names.is_empty() {
            let said_so = format!(
                "{}: each of these filters nothing, as it can't be read with the joined fields as they are now ({}): {}",
                layer.name,
                names.len(),
                super::items::listed(&names)
            );
            said.push(Note::loss(code, said_so));
        }
    }
}

/// One pass over every layer with joins; whether any was worked out again.
fn refresh_once(project: &mut Project, said: &mut Vec<Note>, retry: bool) -> bool {
    let mut changed = false;
    let Project { maps, tables, .. } = project;
    for map in maps {
        for at in 0..map.layers.len() {
            let Some(layer) = map.layers.get(at).filter(|l| !l.joins.is_empty()) else { continue };
            // A rename is followed even where nothing else changed, so a save names it right.
            let found: Vec<Option<(String, u32)>> = layer
                .joins
                .iter()
                .take(MAX_JOINS)
                .map(|j| find(&map.layers, tables, layer, j).ok().map(|s| (s.name.to_string(), s.id)))
                .collect();
            let change = stale(&map.layers, tables, layer, retry);
            if let Some(layer) = map.layers.get_mut(at) {
                let rows = layer.dataset.features.allocation_key();
                for (join, found) in layer.joins.iter_mut().zip(found) {
                    // Of what is read now, so a save names that and no number that is gone.
                    join.from_id = found.as_ref().map(|(_, id)| *id);
                    if let Some((name, _)) = found.filter(|_| join.applied.from_instance != 0 || join.applied.bound != 0) {
                        join.from = name;
                    }
                    // Rows edited elsewhere than the keys: the columns stand, for the new rows.
                    if change.is_none() {
                        join.applied.rows = rows.clone();
                    }
                }
            }
            if let Some(change) = change {
                if !(matches!(change, Change::Rows) && patch(&mut map.layers, tables, at)) {
                    apply(&mut map.layers, tables, at, said);
                }
                changed = true;
            }
        }
    }
    changed
}

impl Session {
    /// Works the joined columns out again wherever a key, the rows or a joined side changed
    /// (#4161): run when a project is opened, around every command, and by the window each frame.
    pub fn refresh_joins(&mut self) {
        self.refresh_joins_and(false);
    }

    /// [`Session::refresh_joins`]; with `retry`, a join refused for memory or for the layer's
    /// design is tried again where it would be taken now, which only a command asks.
    pub(crate) fn refresh_joins_and(&mut self, retry: bool) {
        if self.project.maps.iter().all(|m| m.layers.iter().all(|l| l.joins.is_empty())) {
            return;
        }
        let mut said = Vec::new();
        // Outside the caller's Cancel and scope: a join left half done would stay without fields.
        // So it runs on the window thread: moving it off, with progress and Cancel, is a later
        // part of #4161.
        rustgis_analysis::control::uninterrupted(|| {
            // A layer joined from a layer joined later in the list takes one more pass.
            for _ in 0..MAX_JOINS {
                if !refresh_once(&mut self.project, &mut said, retry) {
                    break;
                }
            }
        });
        for note in said {
            self.say_warning(note);
        }
    }
}

fn add(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let from =
        ps(p, "joinTable").ok_or_else(|| super::required_parameter(p, "joinTable", "joinTable is required (a table's or layer's name)"))?;
    let field = ps(p, "field").ok_or_else(|| super::required_parameter(p, "field", "field is required (text)"))?;
    let from_field = match p.get("joinField") {
        None | Some(Value::Null) => field,
        Some(Value::String(name)) => name,
        Some(_) => return Err("joinField must be a field's name".into()),
    };
    let layer = s.map().layer(id).ok_or("no layer")?;
    if let Some(why) = unjoinable(layer) {
        return Err(why);
    }
    if layer.joins.len() >= MAX_JOINS {
        return Err(format!("'{}' has {MAX_JOINS} joins, the most a layer takes", layer.name));
    }
    let mut join = Join {
        name: String::new(),
        from: from.to_string(),
        field: field.to_string(),
        from_field: from_field.to_string(),
        from_table: None,
        from_id: None,
        applied: Applied::default(),
    };
    // The command's refusal carries the code; the notice of a join already kept doesn't.
    let found = source(&s.map().layers, &s.project.tables, layer, &join)
        .map_err(|why| if why.starts_with(NO_SOURCE) { rustgis_data::error::ErrorCode::LayerNotFound.message(why) } else { why })?;
    join.name = found.name.to_string();
    join.from = found.name.to_string();
    if layer.joins.iter().any(|j| j.name.eq_ignore_ascii_case(&join.name)) {
        return Err(format!("'{}' already has a join named '{}'", layer.name, join.name));
    }
    let data = found.data();
    let key = |ds: &Dataset, name: &str| -> Result<String, String> {
        crate::cmd::edit::field_in(&ds.fields, name)?
            .and_then(|i| ds.fields.get(i))
            .map(|f| f.name.clone())
            .ok_or_else(|| rustgis_data::error::ErrorCode::FieldNotFound.message(format!("'{}' has no field named '{name}'", ds.name)))
    };
    join.field = key(&layer.dataset, field)?;
    join.from_field = key(&data, from_field)?;
    if data.fields.len() < 2 {
        return Err(format!("'{}' has no field to join besides its key", join.from));
    }
    // On the window thread for a click, as one undo step: one pass over both sides, refused when
    // it would not fit in memory. Moving it off, with progress and Cancel, is a later part of #4161.
    let (features, fields, report, text) = joined(&layer.dataset, &data, &join, 0, &mut None)?;
    if let Some((what, field)) = designed(layer, &fields) {
        return Err(format!("{what} of the layer uses '{field}', which the join would add: remove it first"));
    }
    let (pieces, read) = read_side(&found);
    join.applied.from_instance = found.instance;
    join.from_table = Some(found.is_table);
    join.from_id = Some(found.id);
    join.applied.from = pieces;
    join.applied.from_fields = read;
    join.applied.duplicates = report.duplicate_keys;
    join.applied.text = text;

    let added: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
    let layer = s.map_mut().layer_mut(id).ok_or("no layer")?;
    attach(layer, &mut join.applied, features, fields);
    let name = layer.name.clone();
    layer.joins.push(join.clone());
    seal(layer);
    // A join keyed on a field this one brings back is worked out again, after it.
    for other in layer.joins.iter_mut().filter(|other| keyed_on(other, &join.name)) {
        other.applied.from.clear();
        other.applied.from_fields.clear();
    }
    s.notify(
        format!(
            "Joined '{}' to '{name}' on {} = {}: {} of {} rows matched; fields added: {}",
            join.from,
            join.field,
            join.from_field,
            report.matched_records,
            report.total_records,
            added.len()
        ),
        false,
    );
    if report.duplicate_keys > 0 {
        s.warn(repeated(&name, &join, report.duplicate_keys));
    }
    let notes = [report.leading_zero_notice(), report.unmatched_target_notice(), report.unmatched_join_notice(), report.near_miss_notice()];
    for note in notes.into_iter().flatten() {
        s.warn(format!("{name}: join '{}': {note}", join.name));
    }
    Ok(
        json!({"name": join.name, "fields": added, "matched": report.matched_records, "unmatched": report.unmatched_records, "duplicateKeys": report.duplicate_keys}),
    )
}

/// Which of the layer's columns a join added.
pub(crate) fn joined_columns(layer: &Layer) -> Vec<usize> {
    let fields = layer.dataset.fields.iter().enumerate();
    fields.filter(|(_, f)| layer.joined_by(&f.name).is_some()).map(|(i, _)| i).collect()
}

/// `row` without the values of the columns `joined`: the feature as the layer's own.
pub(crate) fn own_feature(row: RowRef<'_>, joined: &[usize]) -> Feature {
    let (id, shape, values) = row.to_feature().into_shape_parts();
    let own = values.into_iter().enumerate().filter(|(i, _)| !joined.contains(i)).map(|(_, v)| v).collect();
    Feature::with_shape(id, shape, own)
}

/// Whether `text` names the field `name`, and not a longer one that begins or ends with it.
fn names_field(text: &str, name: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    text.match_indices(name).any(|(at, found)| {
        let before = text.get(..at).and_then(|t| t.chars().next_back());
        let after = text.get(at + found.len()..).and_then(|t| t.chars().next());
        !before.is_some_and(part) && !after.is_some_and(part)
    })
}

/// Whether `name` is a field of one of `joins`, as `<join>.<field>`, that `ds` doesn't have now.
/// A refresh judges a layer's settings with its joined columns off, and a join may not be worked
/// out at all: what reads one is kept, as when the joined table changes. `had` are the layer's
/// own fields before it: one of them that is gone is the layer's, however it is named.
pub(crate) fn awaits_field(joins: &[Join], ds: &Dataset, had: &[String], name: &str) -> bool {
    let of = |join: &Join| {
        name.get(..join.name.len()).is_some_and(|p| p.eq_ignore_ascii_case(&join.name))
            && name.get(join.name.len()..).is_some_and(|rest| rest.starts_with('.'))
    };
    ds.field_index(name).is_none() && !had.iter().any(|h| h.eq_ignore_ascii_case(name)) && joins.iter().any(of)
}

/// Whether the expression `text` lacks fields of `ds`, and every one it lacks is a join's
/// ([`awaits_field`]): one that reads another missing field is judged as any.
pub(crate) fn awaits(joins: &[Join], ds: &Dataset, had: &[String], text: &str) -> bool {
    !joins.is_empty()
        && rustgis_data::query::missing_fields(text, ds)
            .is_some_and(|missing| !missing.is_empty() && missing.iter().all(|name| awaits_field(joins, ds, had, name)))
}

/// Takes the joins `gone` picks off the layer, and says what went. It stays on the window thread:
/// dropping columns is cheap, but the joins that stay are worked out again after the command, and
/// moving that off is a later part of #4161.
fn take_off(s: &mut Session, id: u32, gone: impl Fn(usize) -> bool) -> CmdResult {
    let layer = s.map_mut().layer_mut(id).ok_or("no layer")?;
    let (mut names, mut fields) = (Vec::new(), Vec::new());
    for (_, join) in layer.joins.iter().enumerate().filter(|(i, _)| gone(*i)) {
        names.push(format!("'{}'", join.name));
        fields.extend(join.applied.fields.iter().cloned());
    }
    layer.detach_joins();
    let mut i = 0;
    layer.joins.retain(|_| {
        let keep = !gone(i);
        i += 1;
        keep
    });
    // Symbology, labels and queries are kept, so Undo or the same join again brings them back.
    let kept = serde_json::to_string(&(
        (&layer.renderer, &layer.labels, &layer.definition_query, &layer.time),
        (&layer.size_by, &layer.symbol_by, &layer.marker_rotation, &layer.diagram, &layer.extrusion),
        (&layer.aggregation, &layer.display_filters, &layer.line_strokes, &layer.fill_layers),
    ))
    .unwrap_or_default();
    let still = fields.iter().any(|f| names_field(&kept, f));
    let name = layer.name.clone();
    s.notify(format!("Removed join {} from '{name}'", names.join(", ")), false);
    if still {
        s.warn(format!("{name}: its symbology, labels, definition query or other settings still name a removed joined field"));
    }
    Ok(json!({"removed": names.len()}))
}

fn remove(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no layer")?;
    let name = &layer.name;
    if layer.joins.is_empty() {
        return Err(format!("'{name}' has no joins"));
    }
    let listed = || layer.joins.iter().map(|j| format!("'{}'", j.name)).collect::<Vec<_>>().join(", ");
    let at = match p.get("name") {
        None | Some(Value::Null) if layer.joins.len() == 1 => 0,
        None | Some(Value::Null) => return Err(format!("name is required: '{name}' has the joins {}", listed())),
        Some(Value::String(join)) => layer
            .joins
            .iter()
            .position(|j| j.name.eq_ignore_ascii_case(join))
            .ok_or_else(|| format!("'{name}' has no join named '{join}'; it has {}", listed()))?,
        Some(_) => return Err("name must be a join's name".into()),
    };
    take_off(s, id, |i| i == at)
}

fn remove_all(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no layer")?;
    if layer.joins.is_empty() {
        let name = layer.name.clone();
        s.notify(format!("'{name}' has no joins"), false);
        return Ok(json!({"removed": 0}));
    }
    take_off(s, id, |_| true)
}

/// The names a command's parameter `key`, an object, gives values for.
fn keys<'a>(p: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    p.get(key).and_then(Value::as_object).into_iter().flatten().map(|(k, _)| k.as_str())
}

/// Refuses a command that would write a joined field, or have a data design use one (#4161).
pub(crate) fn refuse_write(s: &Session, command: &str, p: &Value) -> Result<(), String> {
    const FIELD: [&str; 7] = [
        "edit.setValue",
        "edit.calculateField",
        "edit.calculateGeometry",
        "edit.deleteField",
        "edit.convertField",
        "edit.fieldAlias",
        "edit.fieldTimeZone",
    ];
    let edit = command.starts_with("edit.") && p.get("table").is_none_or(Value::is_null);
    if !edit && !command.starts_with("data.") {
        return Ok(());
    }
    let Some(layer) = s.layer_id(p).ok().and_then(|id| s.map().layer(id)).filter(|l| !l.joins.is_empty()) else { return Ok(()) };
    let off = |key: &str| !p.get(key).and_then(super::bool_value).unwrap_or(false);
    let fields = &layer.dataset.fields;
    // The field a name reads, when a join added it.
    let joined = |name: &str| {
        let field = crate::cmd::edit::field_in(fields, name).ok().flatten().and_then(|i| fields.get(i))?;
        layer.joined_by(&field.name).map(|join| (field.name.clone(), join.to_string()))
    };

    let used: Vec<&str> = match command {
        "edit.template" if off("remove") => keys(p, "defaults").collect(),
        "data.domain" | "data.subtypes" if off("clear") => {
            let subtypes = p.get("subtypes").and_then(Value::as_array).into_iter().flatten();
            let defaults = subtypes.filter_map(|s| s.get("defaults").and_then(Value::as_object)).flat_map(|d| d.keys()).map(String::as_str);
            ps(p, "field").into_iter().chain(defaults).collect()
        }
        "data.contingentValues" if off("remove") => {
            p.get("fields").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect()
        }
        "data.attributeRule" if off("remove") => {
            let calculation = ps(p, "kind") == Some("calculation");
            let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).filter(|name| layer.joined_by(name).is_some()).collect();
            let read = ps(p, "expression").and_then(|e| read_field(e.trim(), &layer.dataset, &names, calculation));
            ps(p, "field").filter(|_| calculation).into_iter().chain(read).collect()
        }
        _ => Vec::new(),
    };
    if let Some((field, join)) = used.into_iter().find_map(joined) {
        return Err(format!(
            "'{field}' comes from the join '{join}': attribute rules, domains, subtypes, contingent values and templates can't use a joined field"
        ));
    }
    let named = ps(p, "field").filter(|_| FIELD.contains(&command));
    let written = (edit && command != "edit.template").then(|| keys(p, "attributes"));
    match named.into_iter().chain(written.into_iter().flatten()).find_map(joined) {
        Some((field, join)) => Err(read_only(&field, &join)),
        None => Ok(()),
    }
}

/// How a write to a joined field is refused.
fn read_only(field: &str, join: &str) -> String {
    format!("'{field}' comes from the join '{join}' and is read-only: edit the joined table or layer, or remove the join")
}

/// The joined columns of one layer before a command, with the keys they were read by: what
/// [`check`] compares with, to refuse a command that wrote one.
pub(crate) struct Held {
    map: u64,
    layer: u64,
    /// Each join's name, key field and the rows it was worked out for.
    joins: Vec<(String, String, Weak<rustgis_data::Table>)>,
    data: Dataset,
}

/// The joined columns as they are, shared and not copied.
pub(crate) fn hold(s: &Session) -> Vec<Held> {
    let layers = s.project.maps.iter().flat_map(|m| m.layers.iter().map(move |l| (m.instance_id(), l)));
    layers
        .filter(|(_, l)| !l.joins.is_empty())
        .map(|(map, l)| {
            let keys: Vec<&str> = l.joins.iter().map(|j| j.field.as_str()).collect();
            let joins = l.joins.iter().map(|j| (j.name.clone(), j.field.clone(), j.applied.rows.clone())).collect();
            Held { map, layer: l.instance_id(), joins, data: l.joined_dataset(&keys) }
        })
        .collect()
}

/// Refuses a command that changed, renamed or removed a joined field, however it did: the last
/// guard behind [`refuse_write`], which says it first where the parameters name the field. A
/// layer whose joins were worked out again, restored or taken off since isn't judged.
pub(crate) fn check(s: &Session, held: &[Held]) -> Result<(), String> {
    for before in held {
        let map = s.project.maps.iter().find(|m| m.instance_id() == before.map);
        let Some(layer) = map.and_then(|m| m.layers.iter().find(|l| l.instance_id() == before.layer)) else { continue };
        let untouched = layer.joins.len() == before.joins.len()
            && layer.joins.iter().zip(&before.joins).all(|(j, (name, _, rows))| j.name == *name && Weak::ptr_eq(&j.applied.rows, rows));
        if !untouched {
            continue;
        }
        if let Some((added, name)) = written(&layer.joins, &before.data, &layer.dataset) {
            return Err(read_only(added, name));
        }
    }
    Ok(())
}

/// Whether two values are not the same, or not of the same type; a float that is no number is the
/// same as itself.
fn differ(a: ValueRef, b: ValueRef) -> bool {
    match (a, b) {
        (ValueRef::Float(a), ValueRef::Float(b)) => a.to_bits() != b.to_bits(),
        _ => a != b,
    }
}

/// Works the joins out and counts the values of `meant`, each a row of `layer`, a joined field's
/// name and a value meant for it, that the join doesn't give.
pub(super) fn not_given<'a>(s: &mut Session, layer: u32, meant: impl Iterator<Item = (usize, &'a str, rustgis_data::Value)>) -> usize {
    s.refresh_joins();
    let Some(ds) = s.map().layer(layer).map(|l| &l.dataset) else { return 0 };
    let mut fields = HashMap::with_capacity(ds.fields.len());
    for (at, field) in ds.fields.iter().enumerate() {
        #[cfg(test)]
        INDEXED_FIELDS.set(INDEXED_FIELDS.get() + 1);
        fields.entry(field.name.to_ascii_lowercase()).or_insert(at);
    }
    let mut lookup_name = String::new();
    meant
        .filter(|(row, name, value)| {
            lookup_name.clear();
            lookup_name.push_str(name);
            lookup_name.make_ascii_lowercase();
            fields.get(&lookup_name).is_none_or(|&at| differ(ds.value(*row, at), value.into()))
        })
        .count()
}

/// The first joined field that `now` doesn't hold as `old` did, and its join: gone, defined
/// otherwise, or with another value in a row still there with the same key. A new row, or one whose
/// key changed, isn't judged: its join is worked out again after the command, which replaces a
/// value written there. [`refuse_write`] refuses a command that names a joined field, and
/// `edit.paste`, which matches fields by name, leaves the joined ones to their join.
fn written<'a>(joins: &'a [Join], old: &Dataset, now: &Dataset) -> Option<(&'a str, &'a str)> {
    let index = |ds: &Dataset| -> HashMap<String, usize> { ds.fields.iter().enumerate().map(|(i, f)| (f.name.clone(), i)).collect() };
    let (old_at, now_at) = (index(old), index(now));
    for join in joins {
        let mut fields = Vec::new();
        for added in &join.applied.fields {
            let Some(&was) = old_at.get(added) else { continue };
            let lost = (added.as_str(), join.name.as_str());
            let Some(&is) = now_at.get(added) else { return Some(lost) };
            if old.fields.get(was) != now.fields.get(is) {
                return Some(lost);
            }
            fields.push((lost, (is, was)));
        }
        let (Some(&was), Some(&is)) = (old_at.get(&join.field), now_at.get(&join.field)) else { continue };
        // Rows with another key are among both; more rows among the second have another value.
        let keyed = now.features.rows_differing(&old.features, &[(is, was)]).len();
        let differ = |pairs: &[(usize, usize)]| now.features.rows_differing(&old.features, pairs).len() > keyed;
        let all: Vec<(usize, usize)> = std::iter::once((is, was)).chain(fields.iter().map(|f| f.1)).collect();
        if differ(&all) {
            return fields.iter().find(|f| differ(&[(is, was), f.1])).map(|f| f.0);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::Session;
    use crate::project::Project;

    /// A folder of the test's own, removed when it ends.
    struct Folder(std::path::PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("rustgis-4161-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        fn file(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    const AREAS: &str = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"code":1,"kind":"a"},"geometry":{"type":"Point","coordinates":[-70.0,-33.0]}},
{"type":"Feature","properties":{"code":2,"kind":"b"},"geometry":{"type":"Point","coordinates":[-70.1,-33.0]}},
{"type":"Feature","properties":{"code":3,"kind":"c"},"geometry":{"type":"Point","coordinates":[-70.2,-33.0]}}]}"#;
    const CENSUS: &str = "code,people\n1,120\n2,45\n2,99\n9,7\n";

    /// A point layer "areas" (codes 1 to 3) and a table "census" (1, 2 twice, 9).
    fn session() -> Session {
        let mut s = Session::new(Project::default());
        s.run("layer.addDataText", &json!({"fileName": "areas.geojson", "text": AREAS, "name": "areas"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "census.csv", "text": CENSUS, "name": "census"})).unwrap();
        s
    }

    fn joined_session() -> Session {
        let mut s = session();
        add(&mut s, "areas", "census").unwrap();
        s
    }

    fn add(s: &mut Session, layer: &str, from: &str) -> Result<Value, String> {
        s.run("layer.addJoin", &json!({"layer": layer, "field": "code", "joinTable": from}))
    }

    /// Field `name` of "areas", row by row; `None` when the layer has no such field.
    fn column(s: &Session, name: &str) -> Option<Vec<String>> {
        let ds = &s.map().layer_by_name("areas").unwrap().dataset;
        let i = ds.fields.iter().position(|f| f.name == name)?;
        Some((0..ds.features.len()).map(|r| ds.value(r, i).to_string().replace("<Null>", "")).collect())
    }

    fn people(s: &Session) -> Option<Vec<String>> {
        column(s, "census.people")
    }

    fn said(s: &Session, mark: u64) -> Vec<String> {
        s.notices_since(mark).iter().map(|n| n.text.to_string()).collect()
    }

    fn fields(s: &mut Session) -> Vec<(String, Value)> {
        let listed = s.run("layer.fields", &json!({"layer": "areas"})).unwrap();
        listed.as_array().unwrap().iter().map(|f| (f["name"].as_str().unwrap().to_string(), f["join"].clone())).collect()
    }

    /// Split, merge and explode on a joined layer pass the check on writes, and each piece takes
    /// the joined values of its key.
    #[test]
    fn split_merge_and_explode_keep_the_joined_values() {
        let mut s = session();
        let roads = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"code":1},"geometry":{"type":"MultiLineString","coordinates":[[[-70,-33],[-70.1,-33]],[[-70.2,-33],[-70.3,-33]]]}},
{"type":"Feature","properties":{"code":2},"geometry":{"type":"LineString","coordinates":[[-70,-34],[-70.1,-34],[-70.2,-34]]}}]}"#;
        s.run("layer.addDataText", &json!({"fileName": "roads.geojson", "text": roads, "name": "roads"})).unwrap();
        add(&mut s, "roads", "census").unwrap();
        // Each row's key and joined value.
        let pairs = |s: &Session| {
            let ds = &s.map().layer_by_name("roads").unwrap().dataset;
            let at = |name: &str| ds.fields.iter().position(|f| f.name == name).unwrap();
            let (code, people) = (at("code"), at("census.people"));
            let mut pairs: Vec<String> = (0..ds.features.len()).map(|r| format!("{} {}", ds.value(r, code), ds.value(r, people))).collect();
            pairs.sort();
            pairs
        };
        let select = |s: &mut Session, code: u32| {
            s.run("select.byAttributes", &json!({"layer": "roads", "where": format!("code = {code}")})).unwrap();
        };
        select(&mut s, 1);
        s.run("edit.explode", &json!({})).unwrap();
        assert_eq!(pairs(&s), ["1 120", "1 120", "2 45"]);
        select(&mut s, 2);
        s.run("edit.split", &json!({"lon": -70.1, "lat": -34.0})).unwrap();
        assert_eq!(pairs(&s), ["1 120", "1 120", "2 45", "2 45"]);
        for code in [1, 2] {
            select(&mut s, code);
            s.run("edit.merge", &json!({})).unwrap();
        }
        assert_eq!(pairs(&s), ["1 120", "2 45"]);
    }

    #[test]
    fn a_join_adds_named_fields_and_says_what_matched() {
        let mut s = session();
        let mark = s.notice_mark();
        let out = add(&mut s, "areas", "census").unwrap();
        assert_eq!(out, json!({"name": "census", "fields": ["census.people"], "matched": 2, "unmatched": 1, "duplicateKeys": 1}));
        assert_eq!(people(&s).unwrap(), ["120", "45", ""]);
        assert_eq!(
            said(&s, mark),
            [
                "Joined 'census' to 'areas' on code = code: 2 of 3 rows matched; fields added: 1",
                "areas: join 'census': rows of 'census' repeating a key: 1; the first row of each key is joined",
                "areas: join 'census': 1 of 3 target records have no match: '3'",
                "areas: join 'census': 1 of 4 join-table rows matched no target: '9'",
            ]
        );
        assert_eq!(fields(&mut s), [("code".into(), Value::Null), ("kind".into(), Value::Null), ("census.people".into(), json!("census"))]);
        // Usable where a field is.
        let picked = s.run("select.byAttributes", &json!({"layer": "areas", "where": "\"census.people\" > 100"})).unwrap();
        assert_eq!(s.map().layer_by_name("areas").unwrap().selection, [0], "{picked}");
        let mark = s.notice_mark();
        s.run("layer.fields", &json!({"layer": "areas"})).unwrap();
        assert!(said(&s, mark).is_empty(), "nothing is said again while nothing changes");
    }

    #[test]
    fn joined_fields_are_read_only_but_readable() {
        let mut s = joined_session();
        let refused = "'census.people' comes from the join 'census' and is read-only: edit the joined table or layer, or remove the join";
        for (command, params) in [
            ("edit.setValue", json!({"field": "census.people", "row": 0, "value": 1})),
            ("edit.calculateField", json!({"field": "CENSUS.PEOPLE", "expression": "1"})),
            ("edit.calculateGeometry", json!({"field": "census.people", "property": "x"})),
            ("edit.deleteField", json!({"field": "census.people"})),
            ("edit.convertField", json!({"field": "census.people", "type": "Text"})),
            ("edit.fieldAlias", json!({"field": "census.people", "alias": "People"})),
            ("edit.addFeature", json!({"geometry": {"type": "Point", "coordinates": [0, 0]}, "attributes": {"census.people": 1}})),
        ] {
            let mut params = params;
            params["layer"] = json!("areas");
            assert_eq!(s.run(command, &params).unwrap_err(), refused, "{command}");
        }
        assert_eq!(people(&s).unwrap(), ["120", "45", ""]);
        s.run("edit.calculateField", &json!({"layer": "areas", "field": "kind", "expression": "\"census.people\""})).unwrap();
        assert_eq!(column(&s, "kind").unwrap(), ["120", "45", ""]);
    }

    #[test]
    fn the_join_follows_both_sides_and_undo() {
        let mut s = joined_session();
        // A change to the joined table.
        s.run("edit.setValue", &json!({"table": "census", "field": "people", "row": 0, "value": 500})).unwrap();
        assert_eq!(people(&s).unwrap(), ["500", "45", ""]);
        // A change to the layer's key, and a new row.
        s.run("edit.setValue", &json!({"layer": "areas", "field": "code", "row": 0, "value": 9})).unwrap();
        s.run(
            "edit.addFeature",
            &json!({"layer": "areas", "geometry": {"type": "Point", "coordinates": [0, 0]}, "attributes": {"code": 2}}),
        )
        .unwrap();
        assert_eq!(people(&s).unwrap(), ["7", "45", "", "45"]);
        for _ in 0..3 {
            s.run("edit.undo", &json!({})).unwrap();
        }
        assert_eq!(people(&s).unwrap(), ["120", "45", ""]);
        // The joined table removed: its fields go, said once, and the join waits for it.
        let mark = s.notice_mark();
        s.run("table.remove", &json!({"table": "census"})).unwrap();
        assert_eq!(people(&s), None);
        s.run("layer.fields", &json!({"layer": "areas"})).unwrap();
        assert_eq!(
            said(&s, mark),
            ["areas: the fields of join 'census' aren't there: no other table or layer of the map is named 'census'"]
        );
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(people(&s).unwrap(), ["120", "45", ""]);
    }

    #[test]
    fn a_saved_project_keeps_the_join_and_not_its_columns() {
        let mut s = joined_session();
        let dir = Folder::new("save");
        let path = dir.file("joins.rgis");
        s.run("project.saveAs", &json!({"path": path})).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(saved["requires"].as_array().unwrap().contains(&json!("layer-joins")));
        let layer = &saved["maps"][0]["layers"][0];
        let kept = json!([{"name": "census", "from": "census", "field": "code", "from_field": "code", "from_table": true, "from_id": 1}]);
        assert_eq!(layer["joins"], kept);
        assert_eq!(layer["dataset"]["fields"].as_array().unwrap().len(), 2);
        assert_eq!(layer["dataset"]["features"][0]["attrs"].as_array().unwrap().len(), 2);
        assert_eq!(people(&s).unwrap(), ["120", "45", ""], "saving takes nothing from the open layer");

        let mut s = Session::new(Project::default());
        s.run("project.open", &json!({"path": path})).unwrap();
        assert_eq!(people(&s).unwrap(), ["120", "45", ""]);
        // An export keeps the joined values as fields of their own.
        let out = dir.file("out.geojson");
        s.run("share.exportLayer", &json!({"layer": "areas", "path": out})).unwrap();
        assert!(std::fs::read_to_string(&out).unwrap().contains("\"census.people\""));
    }

    #[test]
    fn publishing_to_the_source_file_leaves_joined_fields_out() {
        let dir = Folder::new("publish");
        let path = dir.file("areas.geojson");
        std::fs::write(&path, AREAS).unwrap();
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "census.csv", "text": CENSUS, "name": "census"})).unwrap();
        add(&mut s, "areas", "census").unwrap();
        let state = |s: &mut Session| s.run("source.syncState", &json!({"layer": "areas"})).unwrap()["state"].clone();
        assert_eq!(state(&mut s), "inSync");
        s.run("edit.setValue", &json!({"layer": "areas", "field": "kind", "row": 0, "value": "z"})).unwrap();
        s.run("source.publish", &json!({"layer": "areas"})).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("\"z\"") && !written.contains("census"), "{written}");
        assert_eq!(people(&s).unwrap(), ["120", "45", ""]);
        assert_eq!(state(&mut s), "inSync");
    }

    #[test]
    fn removing_joins() {
        let mut s = joined_session();
        s.run("layer.addDataText", &json!({"fileName": "rates.csv", "text": "code,rate\n1,3\n", "name": "rates"})).unwrap();
        add(&mut s, "areas", "rates").unwrap();
        assert_eq!(add(&mut s, "areas", "Rates").unwrap_err(), "'areas' already has a join named 'rates'");
        let remove = |s: &mut Session, p: Value| s.run("layer.removeJoin", &p);
        assert_eq!(remove(&mut s, json!({"layer": "areas"})).unwrap_err(), "name is required: 'areas' has the joins 'census', 'rates'");
        assert_eq!(
            remove(&mut s, json!({"layer": "areas", "name": "x"})).unwrap_err(),
            "'areas' has no join named 'x'; it has 'census', 'rates'"
        );
        s.run("layer.definitionQuery", &json!({"layer": "areas", "where": "\"census.people\" > 0"})).unwrap();
        let mark = s.notice_mark();
        assert_eq!(remove(&mut s, json!({"layer": "areas", "name": "census"})).unwrap(), json!({"removed": 1}));
        assert_eq!(
            said(&s, mark)[..2],
            [
                "Removed join 'census' from 'areas'",
                "areas: its symbology, labels, definition query or other settings still name a removed joined field"
            ]
        );
        assert_eq!(people(&s), None);
        assert_eq!(column(&s, "rates.rate").unwrap(), ["3", "", ""], "the other join stays");
        assert_eq!(s.run("layer.removeAllJoins", &json!({"layer": "areas"})).unwrap(), json!({"removed": 1}));
        assert_eq!(column(&s, "rates.rate"), None);
        assert_eq!(remove(&mut s, json!({"layer": "areas"})).unwrap_err(), "'areas' has no joins");
    }

    #[test]
    fn a_layer_joins_another_layers_own_fields() {
        let mut s = session();
        s.run("layer.addDataText", &json!({"fileName": "sites.geojson", "text": AREAS, "name": "sites"})).unwrap();
        add(&mut s, "sites", "census").unwrap();
        assert_eq!(add(&mut s, "areas", "sites").unwrap()["fields"], json!(["sites.kind"]));
        assert_eq!(add(&mut s, "sites", "areas").unwrap_err(), "'areas' joins 'sites' itself, directly or through other layers");
        s.run("layer.rename", &json!({"layer": "sites", "name": "places"})).unwrap();
        s.run("edit.setValue", &json!({"layer": "places", "field": "kind", "row": 0, "value": "new"})).unwrap();
        assert_eq!(column(&s, "sites.kind").unwrap(), ["new", "b", "c"], "a rename is followed, the field's name kept");
        assert_eq!(s.map().layer_by_name("areas").unwrap().joins[0].from, "places");
    }

    #[test]
    fn refusals() {
        let mut s = session();
        let run = |s: &mut Session, p: Value| s.run("layer.addJoin", &p).unwrap_err();
        assert_eq!(
            run(&mut s, json!({"layer": "areas", "field": "nope", "joinTable": "census"})),
            "[error.field-not-found] 'areas' has no field named 'nope'"
        );
        assert_eq!(
            run(&mut s, json!({"layer": "areas", "field": "code", "joinTable": "gone"})),
            "[error.layer-not-found] no other table or layer of the map is named 'gone'"
        );
        assert_eq!(
            run(&mut s, json!({"layer": "areas", "field": "code", "joinTable": "census", "joinField": 1})),
            "joinField must be a field's name"
        );
        let out = Folder::new("gpkg");
        let path = out.file("areas.gpkg");
        s.run("share.exportLayer", &json!({"layer": "areas", "path": path})).unwrap();
        s.run("gpkg.addLayer", &json!({"path": path, "name": "edited"})).unwrap();
        assert_eq!(
            run(&mut s, json!({"layer": "edited", "field": "code", "joinTable": "census"})),
            "'edited' is edited in a GeoPackage or PostGIS table, and joins aren't supported there yet"
        );
    }

    /// The fixture's join is worked out once the project is in a session.
    #[test]
    fn a_project_file_with_a_join_reads() {
        let project = crate::project::Project::from_json(include_str!("../../../../schema/fixtures/layer_joins.rgis")).unwrap();
        let mut s = Session::new(project);
        s.refresh_joins();
        let ds = &s.map().layers[0].dataset;
        assert_eq!(ds.fields.last().unwrap().name, "Census.people");
        assert_eq!(ds.value(1, 1).to_string(), "45");
    }

    /// The saved id names what a reopened project reads, whatever else has the name by then.
    #[test]
    fn a_reopened_join_reads_what_it_read_whatever_has_its_name() {
        let out = Folder::new("saved-id");
        let path = out.file("p.rgis");
        let mut s = session();
        for (name, text) in [("sites", AREAS.to_string()), ("others", AREAS.replace("\"kind\":\"a\"", "\"kind\":\"other\""))] {
            s.run("layer.addDataText", &json!({"fileName": format!("{name}.geojson"), "text": text, "name": name})).unwrap();
        }
        add(&mut s, "areas", "sites").unwrap();
        s.run("layer.rename", &json!({"layer": "others", "name": "sites"})).unwrap();
        s.run("project.saveAs", &json!({"path": path})).unwrap();
        let mut opened = Session::new(Project::default());
        opened.run("project.open", &json!({"path": path})).unwrap();
        assert_eq!(column(&opened, "sites.kind").unwrap(), ["a", "b", "c"]);
    }

    /// What the fixture's join gives once the project is read with its join changed by `change`:
    /// the joined values, the name of its source, its saved id and what was said of it.
    fn reread(change: impl FnOnce(&mut Value)) -> (Option<Vec<String>>, String, Option<u32>, Vec<String>) {
        let mut project: Value = serde_json::from_str(include_str!("../../../../schema/fixtures/layer_joins.rgis")).unwrap();
        change(&mut project);
        let s = Session::new(crate::project::Project::from_json(&project.to_string()).unwrap());
        let layer = &s.map().layers[0];
        let ds = &layer.dataset;
        let at = ds.fields.iter().position(|f| f.name == "Census.people");
        let values = at.map(|at| (0..ds.features.len()).map(|r| ds.value(r, at).to_string()).collect());
        (values, layer.joins[0].from.clone(), layer.joins[0].from_id, said(&s, 0))
    }

    fn saved_join(project: &mut Value) -> &mut serde_json::Map<String, Value> {
        project["maps"][0]["layers"][0]["joins"][0].as_object_mut().unwrap()
    }

    /// A second table, like the first but for its id, name and people.
    fn second_table(project: &mut Value, id: u32, name: &str) {
        let mut table = project["tables"][0].clone();
        table["id"] = json!(id);
        table["name"] = json!(name);
        table["features"][0]["attrs"][1] = json!({"Int": 7});
        project["tables"].as_array_mut().unwrap().push(table);
    }

    #[test]
    fn a_saved_id_is_read_before_the_name() {
        let both = || Some(vec!["120".to_string(), "45".to_string()]);
        // Renamed since: the id finds it, and the name saved is the one it has now.
        let (values, from, id, _) = reread(|p| saved_join(p)["from"] = json!("Gone"));
        assert_eq!((values, from.as_str(), id), (both(), "Census", Some(1)));
        // Another has the name: the id says which.
        let (values, _, id, _) = reread(|p| second_table(p, 3, "Census"));
        assert_eq!((values, id), (both(), Some(1)));
        // No id saved: the name, and the id it has from then on.
        let (values, _, id, _) = reread(|p| {
            saved_join(p).remove("from_id");
        });
        assert_eq!((values, id), (both(), Some(1)));
    }

    /// Where the saved id says nothing sure, the join goes by name, as it did without one.
    #[test]
    fn a_saved_id_that_says_nothing_sure_leaves_the_join_to_its_name() {
        // Nothing to say which of two, without an id or with one that is gone.
        for gone in [None, Some(9)] {
            let (values, from, id, said) = reread(|p| {
                second_table(p, 3, "Census");
                match gone {
                    Some(id) => saved_join(p)["from_id"] = json!(id),
                    None => drop(saved_join(p).remove("from_id")),
                }
            });
            assert_eq!((values, from.as_str(), id), (None, "Census", None), "{gone:?}");
            assert!(said.iter().any(|t| t.contains("'Census' names more than one table or layer")), "{said:?}");
        }
        // The id of another kind: a table has it, and the join reads a layer.
        let (values, _, id, _) = reread(|p| saved_join(p)["from_table"] = json!(false));
        assert_eq!((values, id), (None, None));
        // An id two tables have, before one of them is given another.
        let (values, _, id, _) = reread(|p| {
            second_table(p, 1, "Other");
            saved_join(p)["from"] = json!("Gone");
        });
        assert_eq!((values, id), (None, None));
    }

    /// The id saved is of what the join reads as it is saved, and none once that is gone.
    #[test]
    fn a_saved_id_follows_what_the_join_reads() {
        let mut s = joined_session();
        let id = |s: &Session| s.map().layer_by_name("areas").unwrap().joins[0].from_id;
        assert_eq!(id(&s), Some(s.project.tables[0].id));
        s.run("table.remove", &json!({"table": "census"})).unwrap();
        assert_eq!(id(&s), None);
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(id(&s), Some(s.project.tables[0].id));
        s.run("table.remove", &json!({"table": "census"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "census.csv", "text": CENSUS, "name": "census"})).unwrap();
        assert_eq!(id(&s), Some(s.project.tables[0].id), "the one added with the name");
    }

    /// In a layer file or an imported map the saved id is another project's number: the join goes
    /// by name there.
    #[test]
    fn a_join_from_a_file_goes_by_name_not_by_id() {
        let out = Folder::new("by-name");
        let (layer, project) = (out.file("areas.rgislyr"), out.file("p.rgis"));
        let map = out.file("m.rgismap");
        let mut s = joined_session();
        s.run("layer.save", &json!({"layer": "areas", "path": layer})).unwrap();
        s.run("project.saveAs", &json!({"path": project})).unwrap();
        s.run("map.save", &json!({"path": map})).unwrap();
        // The table of the saved id is another one here.
        let mut other = Session::new(Project::default());
        for (name, csv) in [("wrong", "code,people\n1,-1\n2,-2\n"), ("census", CENSUS)] {
            other.run("layer.addDataText", &json!({"fileName": "t.csv", "text": csv, "name": name})).unwrap();
        }
        let census = other.project.tables[1].id;
        other.run("layer.addLayerFile", &json!({"path": layer})).unwrap();
        assert_eq!(people(&other).unwrap(), ["120", "45", ""]);
        assert_eq!(other.map().layer_by_name("areas").unwrap().joins[0].from_id, Some(census));
        other.run("map.import", &json!({"path": project})).unwrap();
        let imported = &other.project.maps[1].layers[0];
        assert_eq!(imported.joins[0].from_id, Some(census));
        assert_eq!(imported.dataset.fields.last().unwrap().name, "census.people");
        assert_eq!(imported.dataset.value(0, imported.dataset.fields.len() - 1).to_string(), "120");
        // A map file holds no tables.
        other.run("map.import", &json!({"path": map})).unwrap();
        let imported = &other.project.maps[2].layers[0];
        assert_eq!(imported.joins[0].from_id, Some(census));
        assert_eq!(imported.dataset.value(0, imported.dataset.fields.len() - 1).to_string(), "120");
    }

    fn download_everything(s: &mut Session) {
        s.run("offline.download", &json!({"name": "Crew", "extent": [-180.0, -90.0, 180.0, 90.0]})).unwrap();
    }

    fn open_offline(s: &mut Session) {
        s.run("offline.open", &json!({"name": "Crew"})).unwrap();
    }

    /// Joined to the layer "census", with another layer given that name since.
    fn shared_name_session() -> Session {
        let mut s = layer_joined_session(120);
        census_points(&mut s, "other", -1);
        s.run("layer.rename", &json!({"layer": "other", "name": "census"})).unwrap();
        s
    }

    /// An offline map is a copy of the layers: each of its joins reads the copy of the layer it
    /// read, whatever else has that name, opened in this session or from the saved project.
    #[test]
    fn an_offline_map_reads_the_copies_that_came_with_it() {
        let out = Folder::new("offline-names");
        let path = out.file("p.rgis");
        let mut s = shared_name_session();
        download_everything(&mut s);
        s.run("project.saveAs", &json!({"path": path})).unwrap();
        let mut reopened = Session::new(Project::default());
        reopened.run("project.open", &json!({"path": path})).unwrap();
        for s in [&mut s, &mut reopened] {
            open_offline(s);
            assert_eq!(people(s).unwrap(), ["120", "240", ""]);
        }
    }

    /// A sync renews the offline map, which keeps reading its own copy.
    #[test]
    fn a_synced_offline_map_keeps_its_joined_values() {
        let mut s = layer_joined_session(120);
        census_points(&mut s, "other", -1);
        download_everything(&mut s);
        open_offline(&mut s);
        s.project.active_map = 0;
        s.run("layer.rename", &json!({"layer": "other", "name": "census"})).unwrap();
        s.run("offline.sync", &json!({"name": "Crew"})).unwrap();
        s.project.active_map = 1;
        s.refresh_joins();
        assert_eq!(people(&s).unwrap(), ["120", "240", ""]);
    }

    /// A map imported from a project or a map file brings the layer its join reads, found by the
    /// saved id, though two have its name (#6383).
    #[test]
    fn an_imported_map_reads_the_joined_layer_by_its_id() {
        let out = Folder::new("import-names");
        let (project, map) = (out.file("p.rgis"), out.file("m.rgismap"));
        let mut s = shared_name_session();
        s.run("project.saveAs", &json!({"path": project})).unwrap();
        s.run("map.save", &json!({"path": map})).unwrap();
        for path in [project, map] {
            let mut other = Session::new(Project::default());
            other.run("map.import", &json!({"path": path})).unwrap();
            other.project.active_map = 1;
            other.refresh_joins();
            assert_eq!(people(&other).unwrap(), ["120", "240", ""], "{path}");
        }
    }

    /// An area is a subset of the rows: it keeps none of the home layer's columns, and its offline
    /// map is joined all the same.
    #[test]
    fn an_area_keeps_none_of_the_home_layers_columns() {
        let mut s = joined_session();
        download_everything(&mut s);
        assert_eq!(s.project.offline_areas[0].data.layers[0].joins[0].applied.seen.len(), 0);
        open_offline(&mut s);
        assert_eq!(people(&s).unwrap(), ["120", "45", ""]);
    }

    /// An area is never worked out, so an id two tables have is not kept in its join: the repair
    /// gives one of them another number, and the join would read the other from then on.
    #[test]
    fn a_repeated_table_id_leaves_an_areas_join_to_its_name() {
        let out = Folder::new("repeated");
        let (path, again) = (out.file("p.rgis"), out.file("again.rgis"));
        let mut s = session();
        s.run("layer.addDataText", &json!({"fileName": "b.csv", "text": "code,people\n1,-1\n2,-2\n", "name": "B"})).unwrap();
        add(&mut s, "areas", "census").unwrap();
        download_everything(&mut s);
        s.run("project.saveAs", &json!({"path": path})).unwrap();
        let mut saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // The other table first, and both numbered as it is.
        saved["tables"].as_array_mut().unwrap().reverse();
        let id = saved["tables"][0]["id"].clone();
        saved["tables"][1]["id"] = id.clone();
        for data in ["/maps/0", "/offline_areas/0/data"] {
            saved.pointer_mut(data).unwrap()["layers"][0]["joins"][0]["from_id"] = id.clone();
        }
        std::fs::write(&path, saved.to_string()).unwrap();
        let mut opened = Session::new(Project::default());
        opened.run("project.open", &json!({"path": path})).unwrap();
        opened.run("project.saveAs", &json!({"path": again})).unwrap();
        let mut reopened = Session::new(Project::default());
        reopened.run("project.open", &json!({"path": again})).unwrap();
        for s in [&mut opened, &mut reopened] {
            open_offline(s);
            assert_eq!(people(s).unwrap(), ["120", "45", ""]);
        }
    }

    const READ_ONLY: &str =
        "'census.people' comes from the join 'census' and is read-only: edit the joined table or layer, or remove the join";

    fn script(s: &mut Session, steps: &[(&str, Value)]) -> Result<Value, String> {
        let script = steps.iter().map(|(id, p)| format!("{id} {p}")).collect::<Vec<_>>().join("\n");
        s.run("script.run", &json!({"script": script}))
    }

    fn set_code(value: i64) -> (&'static str, Value) {
        ("edit.setValue", json!({"layer": "areas", "row": 0, "field": "code", "value": value}))
    }

    /// Every way a command runs works the joins out around it: a script's, a task's and a
    /// background read's steps, not only `run`.
    #[test]
    fn a_scripts_next_step_reads_what_its_edit_changed() {
        let mut s = joined_session();
        let copy = ("edit.calculateField", json!({"layer": "areas", "field": "kind", "expression": "census.people"}));
        script(&mut s, &[set_code(2), copy]).unwrap();
        assert_eq!(column(&s, "kind").unwrap(), ["45", "45", ""]);
    }

    #[test]
    fn a_script_a_task_and_a_background_read_refuse_a_joined_field() {
        let mut s = joined_session();
        let set = json!({"layer": "areas", "row": 0, "field": "census.people", "value": 5});
        let delete = json!({"layer": "areas", "field": "census.people"});
        for (id, p) in [("edit.setValue", &set), ("edit.deleteField", &delete)] {
            let why = script(&mut s, &[(id, p.clone())]).unwrap_err();
            assert!(why.contains(READ_ONLY), "{id}: {why}");
        }
        s.run("task.new", &json!({"name": "Write", "steps": [{"title": "Set", "command": "edit.setValue", "params": set}]})).unwrap();
        let why = s.run("task.run", &json!({"task": "Write"})).unwrap_err();
        assert!(why.contains(READ_ONLY), "{why}");
        let convert = json!({"layer": "areas", "field": "census.people", "type": "text"});
        let why = crate::cmd::reads::read_ahead(&mut s, "edit.convertField", &convert).err().unwrap();
        assert!(why.contains(READ_ONLY), "{why}");
        assert_eq!(people(&s).unwrap(), ["120", "45", ""]);
    }

    #[test]
    fn a_script_reads_joined_fields_after_opening_a_project_and_removing_a_join() {
        let out = Folder::new("script");
        let path = out.file("p.rgis");
        let mut s = joined_session();
        s.run("layer.addDataText", &json!({"fileName": "rates.csv", "text": "code,rate\n1,3\n2,4\n", "name": "rates"})).unwrap();
        add(&mut s, "areas", "rates").unwrap();
        s.run("project.saveAs", &json!({"path": path})).unwrap();
        let select =
            |field: &str, value: u32| ("select.byAttributes", json!({"layer": "areas", "where": format!("\"{field}\" = {value}")}));
        let selected = |s: &Session| s.map().layer_by_name("areas").unwrap().selection.clone();

        let mut opened = Session::new(Project::default());
        script(&mut opened, &[("project.open", json!({"path": path})), select("census.people", 45)]).unwrap();
        assert_eq!(selected(&opened), [1]);
        script(&mut opened, &[("layer.removeJoin", json!({"layer": "areas", "name": "census"})), select("rates.rate", 3)]).unwrap();
        assert_eq!(selected(&opened), [0]);
    }

    /// The last guard, for a command that writes a joined field without naming it.
    #[test]
    fn a_write_that_gets_past_the_refusal_is_undone() {
        let mut s = joined_session();
        s.registry.commands.push(crate::CommandSpec::new("test.write", "Write", "Test", |s, p| {
            let ds = &mut s.map_mut().layers[0].dataset;
            let at = ds.field_index("census.people").ok_or("no field")?;
            let code = ds.field_index("code").ok_or("no field")?;
            match p["how"].as_str() {
                Some("key and value") => {
                    ds.features.set_value(1, code, rustgis_data::Value::Int(1));
                    ds.features.set_value(1, at, rustgis_data::Value::Int(9));
                }
                Some("value") => {
                    ds.features.set_value(1, at, rustgis_data::Value::Int(9));
                }
                Some("alias") => ds.fields[at].alias = Some("Inhabitants".into()),
                _ => {
                    ds.fields.remove(at);
                    ds.features.remove_column(at);
                }
            }
            Ok(Value::Null)
        }));
        for how in ["value", "alias", "field"] {
            assert_eq!(s.run("test.write", &json!({"how": how})), Err(READ_ONLY.to_string()), "{how}");
            assert_eq!(people(&s).unwrap(), ["120", "45", ""], "{how}");
            let ds = &s.map().layers[0].dataset;
            assert_eq!(ds.fields.last().unwrap().alias, None, "{how}");
        }
        // A row whose key the command changed isn't judged: it is joined again for the new key,
        // which replaces what was written. No command of RustGIS writes both.
        let mark = s.notice_mark();
        assert_eq!(s.run("test.write", &json!({"how": "key and value"})), Ok(Value::Null));
        assert_eq!(people(&s).unwrap(), ["120", "120", ""]);
        assert!(said(&s, mark).iter().all(|t| !t.contains("read-only")), "{:?}", said(&s, mark));
    }

    /// Crash recovery compares the shape a command left: the joined fields it gives or takes are
    /// worked out again around each command, so they aren't part of it.
    #[test]
    fn work_after_a_change_to_how_many_fields_a_join_gives_is_recovered() {
        use crate::journal::{Recorded, Replay};
        for (command, p) in [
            ("edit.addField", json!({"table": "census", "name": "extra", "type": "integer"})),
            ("edit.deleteField", json!({"table": "census", "field": "people"})),
            ("table.remove", json!({"table": "census"})),
            ("edit.deleteField", json!({"layer": "areas", "field": "code"})),
        ] {
            let mut s = joined_session();
            let mut restored = Session::new(s.project.clone());
            let mut replay = Replay::new(s.state(), &restored);
            let entry = std::sync::Arc::new(std::sync::Mutex::new(None));
            let out = entry.clone();
            s.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
            s.run(command, &p).unwrap();
            let Some(Recorded::Entry { bytes, .. }) = entry.lock().unwrap().take() else { panic!("{command} not recorded") };
            assert_eq!(replay.step(&mut restored, &bytes).map_err(|e| e.reason), Ok(()), "{command} {p}");
        }
    }

    struct Live;

    impl crate::policy::Revocation for Live {
        fn allows(&self, _: crate::policy::Effects) -> bool {
            true
        }
    }

    /// A join worked out for a caller who cancels, or whose request no longer stands, is finished:
    /// left half done it would stay without its fields.
    #[test]
    fn a_callers_cancel_or_scope_does_not_leave_a_join_without_its_fields() {
        let mut s = joined_session();
        s.map_mut().editing.settings.enabled = true;
        let text = serde_json::to_string(&s.project).unwrap();
        rustgis_data::source::remote::with_still(std::sync::Arc::new(|| false), || {
            let ds = &mut s.map_mut().layers[0].dataset;
            ds.features.set_value(0, 0, rustgis_data::Value::Int(2));
            s.refresh_joins();
        });
        assert_eq!(people(&s).unwrap(), ["45", "45", ""]);

        let line = |command: &str, p: Value| format!("{command} {p}");
        let script = [
            line("project.openText", json!({"text": text})),
            line("select.byAttributes", json!({"layer": "areas", "where": "\"census.people\" = 45"})),
        ];
        let agent = crate::policy::Scope::agent(crate::policy::AgentAccess::Full, false, "test", None, std::sync::Arc::new(Live));
        let mut opened = Session::new(Project::default());
        let call = crate::policy::Call::command("script.run", json!({"script": script.join("\n")}));
        opened.run_scoped(agent, &call).unwrap();
        assert_eq!(people(&opened).unwrap(), ["120", "45", ""]);
        assert_eq!(opened.map().layers[0].selection, [1]);
    }

    /// How many rows `work` matched against a joined side.
    fn matched(s: &mut Session, work: impl FnOnce(&mut Session)) -> usize {
        let before = super::MATCHED.get();
        work(s);
        super::MATCHED.get() - before
    }

    /// Adding, deleting and keying rows joins only the rows that are new or have another key, and
    /// gives what joining them all would.
    #[test]
    fn an_edit_of_rows_matches_only_those_rows() {
        let mut s = joined_session();
        s.run("layer.addDataText", &json!({"fileName": "rates.csv", "text": "people,rate\n120,3\n45,4\n", "name": "rates"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "census.people", "joinTable": "rates", "joinField": "people"})).unwrap();
        s.map_mut().editing.settings.enabled = true;
        let both = |s: &Session| (column(s, "census.people").unwrap(), column(s, "rates.rate").unwrap());

        let added = matched(&mut s, |s| {
            let point = json!({"type": "Point", "coordinates": [-70.3, -33.0]});
            let feature = json!({"layer": "areas", "geometry": point, "attributes": {"code": 2}});
            s.run("edit.addFeature", &feature).unwrap();
        });
        assert_eq!(added, 2, "one row for each of the two joins");
        assert_eq!(
            both(&s),
            (vec!["120".into(), "45".into(), "".into(), "45".into()], vec!["3".into(), "4".into(), "".into(), "4".into()])
        );

        let deleted = matched(&mut s, |s| {
            s.run("select.byAttributes", &json!({"layer": "areas", "where": "code = 1"})).unwrap();
            s.run("edit.delete", &json!({"layer": "areas"})).unwrap();
        });
        assert_eq!(deleted, 0);
        assert_eq!(both(&s), (vec!["45".into(), "".into(), "45".into()], vec!["4".into(), "".into(), "4".into()]));

        let keyed = matched(&mut s, |s| {
            s.run("edit.setValue", &json!({"layer": "areas", "row": 1, "field": "code", "value": 1})).unwrap();
        });
        assert_eq!(keyed, 2);
        assert_eq!(both(&s), (vec!["45".into(), "120".into(), "45".into()], vec!["4".into(), "3".into(), "4".into()]));

        assert_eq!(
            matched(&mut s, |s| {
                s.run("edit.undo", &Value::Null).unwrap();
            }),
            0
        );
        assert_eq!(both(&s).1, ["4", "", "4"]);
    }

    /// The window works the joins out each frame: unchanged, it looks up only each join's key.
    #[test]
    fn a_frame_looks_up_only_each_joins_key_whatever_the_field_count() {
        let mut s = session();
        let names: Vec<String> = (0..50).map(|i| format!("v{i}")).collect();
        let row = vec!["1"; 51].join(",");
        for join in ["a", "b", "c"] {
            let text = format!("code,{}\n{row}\n", names.join(","));
            s.run("layer.addDataText", &json!({"fileName": format!("{join}.csv"), "text": text, "name": join})).unwrap();
            add(&mut s, "areas", join).unwrap();
        }
        let before = super::LOOKUPS.get();
        s.refresh_joins();
        assert_eq!(super::LOOKUPS.get() - before, 3);
    }

    #[test]
    fn a_join_the_design_refused_comes_back_once_the_design_no_longer_names_it() {
        let mut s = joined_session();
        s.run("layer.removeJoin", &json!({"layer": "areas", "name": "census"})).unwrap();
        s.map_mut().layers[0].design.rules.push(rustgis_map::design::AttributeRule {
            name: "copy".into(),
            kind: rustgis_map::design::RuleKind::Calculation,
            field: "kind".into(),
            expression: "census.people".into(),
        });
        let mut saved = serde_json::to_value(&s.project).unwrap();
        saved["maps"][0]["layers"][0]["joins"] = json!([{"name": "census", "from": "census", "field": "code", "from_field": "code"}]);
        let mut s = Session::new(serde_json::from_value(saved).unwrap());
        assert_eq!(people(&s), None);
        let mark = s.notice_mark();
        s.run("layer.fields", &json!({"layer": "areas"})).unwrap();
        assert_eq!(said(&s, mark), Vec::<String>::new(), "said once");
        s.run("data.attributeRule", &json!({"layer": "areas", "name": "copy", "remove": true})).unwrap();
        assert_eq!(people(&s).unwrap(), ["120", "45", ""]);
    }

    #[test]
    fn a_join_to_a_layer_with_no_rows_comes_back_with_the_layer() {
        let mut s = joined_session();
        let sites = json!({"type": "FeatureCollection", "features": [
            {"type": "Feature", "geometry": {"type": "Point", "coordinates": [0, 0]}, "properties": {"code": 1, "use": "a"}}]});
        s.run("layer.addDataText", &json!({"fileName": "sites.geojson", "text": sites.to_string(), "name": "sites"})).unwrap();
        s.run("edit.enable", &json!({"on": true})).unwrap();
        let id = s.map().layer_by_name("sites").unwrap().id;
        s.active_layer = Some(id);
        s.map_mut().layer_mut(id).unwrap().selection = vec![0];
        s.run("edit.delete", &json!({})).unwrap();
        assert!(s.map().layer(id).unwrap().dataset.features.is_empty());
        let added = |s: &Session| s.map().layer_by_name("areas").unwrap().dataset.fields.iter().any(|f| f.name == "sites.use");
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "code", "joinTable": "sites"})).unwrap();
        assert!(added(&s));
        s.run("layer.copy", &json!({"layer": "sites"})).unwrap();
        s.run("layer.remove", &json!({"layer": "sites"})).unwrap();
        assert!(!added(&s));
        s.run("layer.paste", &json!({})).unwrap();
        assert!(added(&s));
    }

    #[test]
    fn a_saved_item_says_which_joins_it_holds_without_their_values() {
        let out = Folder::new("items");
        let mut s = joined_session();
        let lost = "1 join(s) saved without their values, as what they read isn't saved with them: areas (census)";
        for (command, p) in [
            ("layer.save", json!({"layer": "areas", "path": out.file("l.rgislyr")})),
            ("map.save", json!({"path": out.file("m.rgismap")})),
            ("project.saveTemplate", json!({"path": out.file("t.rgistemplate")})),
        ] {
            let mark = s.notice_mark();
            s.run(command, &p).unwrap();
            assert!(said(&s, mark).iter().any(|t| t == lost), "{command}: {:?}", said(&s, mark));
        }
        // The project package holds the table.
        for (command, path) in [("project.saveAs", "p.rgis"), ("project.package", "p.rgispkg")] {
            let mark = s.notice_mark();
            s.run(command, &json!({"path": out.file(path)})).unwrap();
            assert!(!said(&s, mark).iter().any(|t| t.contains("saved without their values")), "{command}: {:?}", said(&s, mark));
        }

        s.run("table.remove", &json!({"table": "census"})).unwrap();
        for (command, path, said_so) in [
            ("project.package", "q.rgispkg", lost),
            ("map.package", "q.rgismpk", "Joins with no fields now are left out of the package: areas (census)"),
        ] {
            let mark = s.notice_mark();
            s.run(command, &json!({"path": out.file(path)})).unwrap();
            assert!(said(&s, mark).iter().any(|t| t == said_so), "{command}: {:?}", said(&s, mark));
        }
    }

    /// The globe locator copies the map's polygons into a map of its own, without the other layers.
    #[test]
    fn a_publication_locator_keeps_the_joined_values_as_fields() {
        let mut s = Session::new(Project::default());
        let square = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"code":1},
"geometry":{"type":"Polygon","coordinates":[[[-71,-34],[-69,-34],[-69,-32],[-71,-32],[-71,-34]]]}}]}"#;
        s.run("layer.addDataText", &json!({"fileName": "zones.geojson", "text": square, "name": "zones"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "areas.geojson", "text": AREAS, "name": "areas"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": "zones", "field": "code", "joinTable": "areas"})).unwrap();
        let mark = s.notice_mark();
        let made = s.run("layout.publication", &json!({"locator": "globe"})).unwrap();
        let sketch = s.project.maps.iter().find(|m| Some(m.name.as_str()) == made["locator"].as_str()).unwrap();
        let zones = sketch.layer_by_name("zones").unwrap();
        assert!(zones.joins.is_empty() && zones.dataset.field_index("areas.kind").is_some());
        assert!(!said(&s, mark).iter().any(|t| t.contains("aren't there")), "{:?}", said(&s, mark));
    }

    /// A tool run by itself passes no `invoke`: what it writes on a joined side shows at once,
    /// for a model's next step.
    #[test]
    fn a_tool_run_by_itself_leaves_the_joins_worked_out() {
        let mut s = session();
        s.run("layer.addDataText", &json!({"fileName": "stats.geojson", "text": AREAS, "name": "stats"})).unwrap();
        add(&mut s, "areas", "stats").unwrap();
        crate::cmd::gp::run_tool(&mut s, "calculateGeometry", &json!({"input": "stats"})).unwrap();
        assert!(column(&s, "stats.point_x").is_some(), "{:?}", s.map().layer_by_name("areas").unwrap().dataset.fields);
    }

    #[test]
    fn joins_past_the_most_are_said_once() {
        let mut s = joined_session();
        let join = s.map().layers[0].joins[0].clone();
        let mut saved = serde_json::to_value(&s.project).unwrap();
        let many: Vec<Value> = (0..rustgis_map::join::MAX_JOINS + 1)
            .map(|i| json!({"name": format!("j{i}"), "from": join.from, "field": "code", "from_field": "code"}))
            .collect();
        saved["maps"][0]["layers"][0]["joins"] = json!(many);
        s = Session::new(serde_json::from_value(saved).unwrap());
        let mark = 0;
        s.run("edit.setValue", &json!({"table": "census", "row": 0, "field": "people", "value": 8})).unwrap();
        let over = said(&s, mark).into_iter().filter(|t| t.contains("only the first")).count();
        assert_eq!(over, 1);
    }

    fn pieces(s: &Session, layer: &str) -> Vec<usize> {
        let ds = &s.map().layer_by_name(layer).unwrap().dataset;
        let at = ds.fields.iter().position(|f| f.name.ends_with(".people") || f.name.ends_with(".kind")).unwrap();
        ds.features.column_pieces(at).iter().map(rustgis_data::Piece::id).collect()
    }

    #[test]
    fn a_join_is_worked_out_again_only_when_what_it_reads_changes() {
        let mut s = joined_session();
        s.run("layer.addDataText", &json!({"fileName": "sites.geojson", "text": AREAS, "name": "sites"})).unwrap();
        add(&mut s, "sites", "areas").unwrap();
        let (areas, sites) = (pieces(&s, "areas"), pieces(&s, "sites"));

        s.run("edit.setValue", &json!({"layer": "areas", "row": 0, "field": "kind", "value": "z"})).unwrap();
        assert_eq!(pieces(&s, "areas"), areas, "a field that is no key leaves the joined columns");
        assert_ne!(pieces(&s, "sites"), sites, "sites reads areas.kind");

        let sites = pieces(&s, "sites");
        s.run("edit.setValue", &json!({"table": "census", "row": 0, "field": "people", "value": 500})).unwrap();
        assert_eq!(people(&s).unwrap(), ["500", "45", ""]);
        assert_eq!(pieces(&s, "sites"), sites, "sites reads only the fields that are areas' own");

        s.run("edit.setValue", &set_code(2).1).unwrap();
        assert_eq!(people(&s).unwrap(), ["45", "45", ""]);
    }

    #[test]
    fn a_join_refused_for_memory_is_tried_again_by_a_command_and_not_by_a_frame() {
        let mut s = joined_session();
        super::ROOM.set(Some(0));
        let mark = s.notice_mark();
        s.run("edit.setValue", &json!({"table": "census", "row": 0, "field": "people", "value": 500})).unwrap();
        assert_eq!(people(&s), None);
        s.run("layer.fields", &json!({"layer": "areas"})).unwrap();
        assert_eq!(said(&s, mark).iter().filter(|t| t.contains("aren't there: joining needs about")).count(), 1, "{:?}", said(&s, mark));
        super::ROOM.set(None);
        s.refresh_joins();
        assert_eq!(people(&s), None, "a frame doesn't try again");
        s.run("layer.fields", &json!({"layer": "areas"})).unwrap();
        assert_eq!(people(&s).unwrap(), ["500", "45", ""]);
    }

    /// Three rows share a long text: the 64 bytes counted a value fit, the copies don't.
    #[test]
    fn a_join_counts_the_text_it_would_copy() {
        let out = Folder::new("long-text");
        let mut s = session();
        let note = "n".repeat(1000);
        let csv = format!("kind,note\na,{note}\nb,{note}\nc,{note}\n");
        s.run("layer.addDataText", &json!({"fileName": "notes.csv", "text": csv, "name": "notes"})).unwrap();
        let notes = json!({"layer": "areas", "field": "kind", "joinTable": "notes"});
        super::ROOM.set(Some(2000));
        let refused = s.run("layer.addJoin", &notes).unwrap_err();
        assert!(refused.contains("joining needs about"), "{refused}");
        assert_eq!(column(&s, "notes.note"), None);
        super::ROOM.set(None);
        s.run("layer.addJoin", &notes).unwrap();
        s.run("project.saveAs", &json!({"path": out.file("p.rgis")})).unwrap();

        // Opening a project joins again, under the same count.
        super::ROOM.set(Some(2000));
        let mut other = Session::new(Project::default());
        let mark = other.notice_mark();
        other.run("project.open", &json!({"path": out.file("p.rgis")})).unwrap();
        assert_eq!(column(&other, "notes.note"), None);
        other.run("layer.fields", &json!({"layer": "areas"})).unwrap();
        let why = said(&other, mark).iter().filter(|t| t.contains("aren't there: joining needs about")).count();
        assert_eq!(why, 1, "{:?}", said(&other, mark));
        super::ROOM.set(None);
        other.run("layer.fields", &json!({"layer": "areas"})).unwrap();
        assert_eq!(column(&other, "notes.note").unwrap(), [note.as_str(); 3]);
    }

    /// A joined table much longer than the layer: the index over its keys is counted too, whatever
    /// the few rows' values take.
    #[test]
    fn a_join_counts_the_index_over_the_joined_keys() {
        let mut s = session();
        let csv = (0..40).fold(String::from("kind,n\n"), |csv, i| csv + &format!("k{i},{i}\n"));
        s.run("layer.addDataText", &json!({"fileName": "long.csv", "text": csv, "name": "long"})).unwrap();
        super::ROOM.set(Some(2000));
        let refused = s.run("layer.addJoin", &json!({"layer": "areas", "field": "kind", "joinTable": "long"}));
        super::ROOM.set(None);
        assert!(refused.as_ref().is_err_and(|why| why.contains("joining needs about")), "{refused:?}");
        assert_eq!(column(&s, "long.n"), None);
    }

    /// One refused for its index, the values fitting, doesn't have an edit join the others again.
    #[test]
    fn a_join_refused_for_its_index_leaves_an_edit_to_the_changed_rows() {
        let mut s = session();
        s.map_mut().editing.settings.enabled = true;
        s.run("layer.addDataText", &json!({"fileName": "notes.csv", "text": "kind,note\na,x\nb,y\nc,z\n", "name": "notes"})).unwrap();
        let csv = (0..40).fold(String::from("code,n\n"), |csv, i| csv + &format!("{i},{i}\n"));
        s.run("layer.addDataText", &json!({"fileName": "long.csv", "text": csv, "name": "long"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "kind", "joinTable": "notes"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "code", "joinTable": "long"})).unwrap();
        let point = json!({"type": "Point", "coordinates": [0, 0]});
        let new = json!({"layer": "areas", "geometry": point, "attributes": {"kind": "a"}});
        super::ROOM.set(Some(1000));
        s.run("edit.addFeature", &new).unwrap();
        assert_eq!(column(&s, "long.n"), None);
        let before = super::MATCHED.get();
        s.run("edit.addFeature", &new).unwrap();
        let matched = super::MATCHED.get() - before;
        super::ROOM.set(None);
        assert_eq!(matched, 1);
    }

    /// However long the keys of the joined side are, the index holds them: counted by their text.
    #[test]
    fn a_join_counts_the_text_of_the_joined_keys() {
        let mut s = session();
        let long = "k".repeat(400);
        let csv = (0..5).fold(String::from("kind,n\n"), |csv, i| csv + &format!("{long}{i},{i}\n"));
        s.run("layer.addDataText", &json!({"fileName": "long.csv", "text": csv, "name": "long"})).unwrap();
        super::ROOM.set(Some(2000));
        let refused = s.run("layer.addJoin", &json!({"layer": "areas", "field": "kind", "joinTable": "long"}));
        super::ROOM.set(None);
        assert!(refused.as_ref().is_err_and(|why| why.contains("joining needs about")), "{refused:?}");
        assert_eq!(column(&s, "long.n"), None);
    }

    /// New rows get their joined values from the join: a copied one that differs is said.
    #[test]
    fn a_paste_leaves_a_joined_field_to_its_join() {
        let mut s = joined_session();
        s.run("select.byAttributes", &json!({"layer": "areas", "where": "code = 1"})).unwrap();
        s.run("edit.copy", &json!({})).unwrap();
        let lost = |s: &Session, mark: u64| {
            let said = codes(s, mark).into_iter().filter(|(c, _)| *c == Some("dropped.value"));
            said.map(|(_, text)| text).collect::<Vec<_>>()
        };
        let mark = s.notice_mark();
        s.run("edit.paste", &json!({"layer": "areas"})).unwrap();
        assert_eq!(people(&s).unwrap(), ["120", "45", "", "120"]);
        assert_eq!(lost(&s, mark), Vec::<String>::new());

        // The table changed since the copy.
        s.run("edit.setValue", &json!({"table": "census", "row": 0, "field": "people", "value": 500})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.paste", &json!({"layer": "areas"})).unwrap();
        assert_eq!(people(&s).unwrap(), ["500", "45", "", "500", "500"]);
        let said = lost(&s, mark);
        assert!(said.len() == 1 && said[0].starts_with("Paste: 1 pasted value(s) of joined fields"), "{said:?}");
    }

    /// A script's approval binds what each join it adds reads, as it binds its layer.
    #[test]
    fn a_join_source_renamed_after_approval_is_refused() {
        use crate::policy::{Call, Effects, Outcome, Revocation, Scope};
        struct Live;
        impl Revocation for Live {
            fn allows(&self, _: Effects) -> bool {
                true
            }
        }
        let scope = || Scope::assistant(4161, std::sync::Arc::new(Live));
        let out = Folder::new("approved");
        for renamed in [false, true] {
            let mut s = session();
            s.run("layer.addDataText", &json!({"fileName": "other.csv", "text": "code,people\n1,7\n", "name": "other"})).unwrap();
            let export = json!({"layer": "areas", "path": out.file(&format!("{renamed}.geojson"))});
            let script =
                format!("layer.addJoin {}\nshare.exportLayer {export}", json!({"field": "code", "joinTable": "census", "layer": "areas"}));
            let call = Call::command("script.run", json!({"script": script}));
            let permit = match s.review(&scope(), &call) {
                Outcome::NeedsApproval(permit) => permit.allow(),
                _ => panic!("writing a file asks"),
            };
            if renamed {
                for t in &mut s.project.tables {
                    let name = if t.dataset.name == "census" { "earlier" } else { "census" };
                    t.dataset.name = name.into();
                }
            }
            let ran = s.run_permitted(scope(), permit, &call).map_err(|e| e.to_string());
            match renamed {
                false => assert!(ran.is_ok() && people(&s).is_some(), "{ran:?}"),
                true => assert!(ran.unwrap_err().contains("changed since you approved it") && people(&s).is_none()),
            }
        }
    }

    /// A row added later copies its text too, against what the other rows already hold.
    #[test]
    fn a_join_of_changed_rows_counts_the_text_already_held() {
        let mut s = session();
        let note = "n".repeat(1000);
        let csv = format!("kind,note\na,{note}\nb,{note}\nc,{note}\n");
        s.run("layer.addDataText", &json!({"fileName": "notes.csv", "text": csv, "name": "notes"})).unwrap();
        // Room for the three rows' text, not for a fourth.
        super::ROOM.set(Some(3500));
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "kind", "joinTable": "notes"})).unwrap();
        let mark = s.notice_mark();
        let point = json!({"type": "Point", "coordinates": [0, 0]});
        s.run("edit.addFeature", &json!({"layer": "areas", "geometry": point, "attributes": {"kind": "a"}})).unwrap();
        super::ROOM.set(None);
        assert_eq!(column(&s, "notes.note"), None);
        assert!(said(&s, mark).iter().any(|t| t.contains("aren't there: joining needs about")), "{:?}", said(&s, mark));
    }

    #[test]
    fn a_data_design_cannot_use_a_joined_field() {
        let mut s = joined_session();
        let refused = "'census.people' comes from the join 'census': attribute rules, domains, subtypes, contingent values and templates can't use a joined field";
        let uses = [
            (
                "data.attributeRule",
                json!({"layer": "areas", "name": "copy", "kind": "calculation", "field": "kind", "expression": "census.people"}),
            ),
            (
                "data.attributeRule",
                json!({"layer": "areas", "name": "set", "kind": "calculation", "field": "census.people", "expression": "1"}),
            ),
            ("data.attributeRule", json!({"layer": "areas", "name": "low", "kind": "constraint", "expression": "\"census.people\" < 500"})),
            ("data.domain", json!({"layer": "areas", "field": "census.people", "min": 0, "max": 9})),
            (
                "data.subtypes",
                json!({"layer": "areas", "field": "code", "subtypes": [{"code": 1, "name": "one", "defaults": {"census.people": 1}}]}),
            ),
            (
                "data.contingentValues",
                json!({"layer": "areas", "name": "pairs", "fields": ["kind", "census.people"], "combos": [["a", 1]]}),
            ),
            ("edit.template", json!({"layer": "areas", "name": "t", "defaults": {"census.people": 1}})),
        ];
        for (id, p) in uses {
            assert_eq!(s.run(id, &p), Err(refused.to_string()), "{id} {p}");
        }
        // One that reads only the layer's own fields is taken.
        s.run("data.attributeRule", &json!({"layer": "areas", "name": "ok", "kind": "constraint", "expression": "code > 0"})).unwrap();
    }

    #[test]
    fn a_join_adds_no_field_the_layers_design_names() {
        use rustgis_map::design::RuleKind::{Calculation, Constraint};
        for (kind, expression) in [(Calculation, "census.people"), (Constraint, "\"census.people\" > 0")] {
            let mut s = joined_session();
            s.run("layer.removeJoin", &json!({"layer": "areas", "name": "census"})).unwrap();
            let layer = s.map().layer_by_name("areas").unwrap().id;
            s.map_mut().layer_mut(layer).unwrap().design.rules.push(rustgis_map::design::AttributeRule {
                name: "copy".into(),
                kind,
                field: "kind".into(),
                expression: expression.into(),
            });
            let why = "the attribute rule 'copy' of the layer uses 'census.people', which the join would add: remove it first";
            assert_eq!(add(&mut s, "areas", "census"), Err(why.to_string()));
            assert_eq!(people(&s), None);

            // A project that already holds both, as one edited by hand can.
            let out = Folder::new("rule");
            let path = out.file("p.rgis");
            s.run("project.saveAs", &json!({"path": path})).unwrap();
            let mut saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            saved["maps"][0]["layers"][0]["joins"] = json!([{"name": "census", "from": "census", "field": "code", "from_field": "code"}]);
            let mut s = Session::new(serde_json::from_value(saved).unwrap());
            assert_eq!(people(&s), None);
            let mark = 0;
            s.refresh_joins();
            assert!(
                said(&s, mark).iter().any(|t| t == &format!("areas: the fields of join 'census' aren't there: {why}")),
                "{:?}",
                said(&s, mark)
            );
        }
    }

    /// An archive restore looks for rules that read the area with the joined columns off. One that
    /// also reads a joined field would not parse then, but there is no having it, either way round.
    #[test]
    fn no_rule_reads_a_joined_field_beside_the_area() {
        let mut s = session();
        let ring = json!([[[0, 0], [1, 0], [1, 1], [0, 0]]]);
        let plot = json!({"type": "Feature", "geometry": {"type": "Polygon", "coordinates": ring}, "properties": {"code": 1}});
        let text = json!({"type": "FeatureCollection", "features": [plot]}).to_string();
        s.run("layer.addDataText", &json!({"fileName": "plots.geojson", "text": text, "name": "plots"})).unwrap();
        let id = s.map().layer_by_name("plots").unwrap().id;
        let expression = "$area > \"census.people\"";
        // The rule first, as a project edited by hand can have it: the join is refused.
        s.map_mut().layer_mut(id).unwrap().design.rules.push(rustgis_map::design::AttributeRule {
            name: "big".into(),
            kind: rustgis_map::design::RuleKind::Constraint,
            field: String::new(),
            expression: expression.into(),
        });
        assert!(add(&mut s, "plots", "census").is_err_and(|why| why.contains("uses 'census.people', which the join would add")));
        // The join first: the rule is refused.
        s.map_mut().layer_mut(id).unwrap().design.rules.clear();
        add(&mut s, "plots", "census").unwrap();
        let rule = json!({"layer": "plots", "name": "big", "kind": "constraint", "expression": expression});
        assert!(s.run("data.attributeRule", &rule).is_err_and(|why| why.contains("can't use a joined field")));
    }

    #[test]
    fn an_archive_holds_and_restores_the_layers_own_values() {
        let mut s = joined_session();
        s.run("data.archive", &json!({"layer": "areas", "on": true})).unwrap();
        s.run("edit.setValue", &json!({"layer": "areas", "row": 0, "field": "kind", "value": "z"})).unwrap();
        let archive = |s: &Session| s.map().layer_by_name("areas").unwrap().design.archive.clone().unwrap();
        let entry = archive(&s).remove(0);
        assert_eq!(entry.before.unwrap().attrs.len(), 2);
        assert_eq!(entry.after.unwrap().attrs.len(), 2);

        s.run("edit.addField", &json!({"layer": "areas", "name": "extra", "type": "integer"})).unwrap();
        s.run("layer.removeJoin", &json!({"layer": "areas", "name": "census"})).unwrap();
        s.run("edit.enable", &json!({"on": true})).unwrap();
        s.run("data.archiveRestore", &json!({"layer": "areas", "time": 0})).unwrap();
        assert_eq!(column(&s, "extra").unwrap(), ["", "", ""]);
        add(&mut s, "areas", "census").unwrap();
        assert_eq!(people(&s).unwrap(), ["120", "45", ""]);
    }

    #[test]
    fn a_map_package_holds_the_joined_values_as_fields() {
        let out = Folder::new("package");
        let package = out.file("map.rgismpk");
        let mut s = joined_session();
        let mark = s.notice_mark();
        s.run("map.package", &json!({"path": package})).unwrap();
        let lost = "areas: joined fields are packaged as fields of their own, without the join";
        assert!(said(&s, mark).iter().any(|t| t == lost), "{:?}", said(&s, mark));
        let entries = rustgis_data::zip::read_matching(&std::fs::read(&package).unwrap(), |n| n.ends_with(".rgismap")).unwrap();
        let packed = String::from_utf8(entries[0].1.clone()).unwrap();
        assert!(packed.contains("census.people") && !packed.contains("\"joins\""));
    }

    #[test]
    fn removing_a_join_compares_whole_field_names() {
        assert!(!super::names_field("\"census.people\"", "census.p"));
        assert!(!super::names_field("[old_census.p]", "census.p"));
        assert!(super::names_field("\"[census.p] + 1\"", "census.p"));
    }

    /// A point layer named `name`: codes 1 and 2, with `people` and twice that.
    fn census_points(s: &mut Session, name: &str, people: i64) {
        let point = |code: i64| {
            json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [code, 0]},
                "properties": {"code": code, "people": people * code}})
        };
        let text = json!({"type": "FeatureCollection", "features": [point(1), point(2)]}).to_string();
        s.run("layer.addDataText", &json!({"fileName": format!("{name}.geojson"), "text": text, "name": name})).unwrap();
    }

    /// A session of "areas" joined from the point layer "census".
    fn layer_joined_session(people: i64) -> Session {
        let mut s = Session::new(Project::default());
        s.run("layer.addDataText", &json!({"fileName": "areas.geojson", "text": AREAS, "name": "areas"})).unwrap();
        census_points(&mut s, "census", people);
        add(&mut s, "areas", "census").unwrap();
        s
    }

    fn codes(s: &Session, mark: u64) -> Vec<(Option<&'static str>, String)> {
        s.notices_since(mark).iter().map(|n| (n.loss.map(|c| c.spec().id), n.text.to_string())).collect()
    }

    #[test]
    fn a_join_left_out_of_what_is_written_is_a_loss() {
        let out = Folder::new("loss");
        let mut s = joined_session();
        let has = |s: &Session, mark: u64, code: &str, part: &str| {
            assert!(codes(s, mark).iter().any(|(c, t)| *c == Some(code) && t.contains(part)), "{part}: {:?}", codes(s, mark));
        };
        let mark = s.notice_mark();
        s.run("layer.save", &json!({"layer": "areas", "path": out.file("a.rgislyr")})).unwrap();
        has(&s, mark, "dropped.join", "saved without their values");
        let mark = s.notice_mark();
        s.run("map.package", &json!({"path": out.file("a.rgismpk")})).unwrap();
        has(&s, mark, "changed.join", "packaged as fields of their own");
        let mark = s.notice_mark();
        crate::cmd::field::package(&mut s, &json!({"name": "Crew", "extent": [-80.0, -40.0, -60.0, -20.0]})).unwrap();
        has(&s, mark, "dropped.join", "aren't in the field package");
        s.run("table.remove", &json!({"table": "census"})).unwrap();
        let mark = s.notice_mark();
        s.run("map.package", &json!({"path": out.file("b.rgismpk")})).unwrap();
        has(&s, mark, "dropped.join", "Joins with no fields now are left out");

        // Fields gone as the joined table is, and none lost while it is there.
        let mut s = joined_session();
        s.run("edit.enable", &json!({"on": true})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.setValue", &json!({"table": "census", "row": 0, "field": "people", "value": 7})).unwrap();
        assert!(codes(&s, mark).iter().all(|(code, _)| code.is_none()), "{:?}", codes(&s, mark));
        let mark = s.notice_mark();
        s.run("table.remove", &json!({"table": "census"})).unwrap();
        has(&s, mark, "dropped.join", "the fields of join 'census' aren't there");

        let mut s = joined_session();
        let id = s.map().layer_by_name("areas").unwrap().id;
        let layer = s.map_mut().layer_mut(id).unwrap();
        let join = layer.joins[0].clone();
        layer.detach_joins();
        layer.joins = (0..17).map(|i| rustgis_map::join::Join { name: format!("c{i}"), ..join.clone() }).collect();
        layer.joins.iter_mut().for_each(|j| j.applied = Default::default());
        let mark = s.notice_mark();
        s.refresh_joins();
        has(&s, mark, "dropped.join", "only the first 16 joins");
        // The one past them holds nothing of the layer: a file can list any number of joins.
        let joins = &s.map().layer(id).unwrap().joins;
        assert!(!joins[15].applied.names.is_empty() && joins[16].applied.names.is_empty());
    }

    /// A restore judges the area a display filter reads even when the filter reads a join too.
    #[test]
    fn a_restore_of_a_joined_layer_still_refuses_an_ambiguous_area() {
        use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
        let ring: Vec<Coord> = (0..12).map(|i| Coord::new(-30.0 * f64::from(i), 0.3)).chain([Coord::new(0.0, 0.3)]).collect();
        let mut ds = Dataset::new("band", GeometryType::Polygon, vec![Field::new("code", FieldType::Integer)]);
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Cell::Int(1)]);
        let mut s = session();
        let id = s.map_mut().add_dataset(ds);
        s.run("layer.addJoin", &json!({"layer": id, "field": "code", "joinTable": "census"})).unwrap();
        s.map_mut().layer_mut(id).unwrap().display_filters = vec![rustgis_map::effects::DisplayFilter {
            name: "Large".into(),
            min_scale: None,
            max_scale: None,
            where_: "$area > 0 AND \"census.people\" > 0".into(),
        }];
        s.run("data.archive", &json!({"layer": id, "on": true})).unwrap();
        s.run("edit.enable", &json!({"on": true})).unwrap();
        let square = json!({"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]]});
        s.run("edit.setGeometry", &json!({"layer": id, "row": 0, "geometry": square})).unwrap();
        let refused = s.run("data.archiveRestore", &json!({"layer": id, "time": 0}));
        assert!(refused.as_ref().is_err_and(|why| why.contains("ambiguous")), "{refused:?}");
    }

    /// A join whose source comes in the same file or clipboard reads the copy that came, not a
    /// layer of that name already in the map.
    #[test]
    fn a_pasted_or_added_join_reads_the_copy_that_came_with_it() {
        let out = Folder::new("group");
        let file = out.file("g.rgislyr");
        let mut s = layer_joined_session(120);
        s.run("group.add", &json!({"name": "g", "layers": ["areas", "census"]})).unwrap();
        s.run("layer.save", &json!({"group": "g", "path": file})).unwrap();
        let mut other = Session::new(Project::default());
        census_points(&mut other, "census", 1);
        other.run("layer.addLayerFile", &json!({"path": file})).unwrap();
        assert_eq!(people(&other).unwrap(), ["120", "240", ""]);
        assert_eq!(other.map().layer_by_name("areas").unwrap().joins[0].from, "census copy");

        // Pasted beside the originals.
        s.run("layer.copy", &json!({"layer": ["areas", "census"]})).unwrap();
        s.run("layer.paste", &json!({})).unwrap();
        let pasted = |s: &Session| s.map().layer_by_name("areas copy").unwrap().joins[0].from.clone();
        assert_eq!(pasted(&s), "census copy");

        // Copied without its source: the original is still the one read.
        s.run("layer.copy", &json!({"layer": "areas"})).unwrap();
        s.run("layer.paste", &json!({})).unwrap();
        assert_eq!(s.map().layer_by_name("areas copy 2").unwrap().joins[0].from, "census");

        // A duplicated map, where two layers have the source's name.
        let mut s = layer_joined_session(120);
        let mut twin = s.map().layer_by_name("census").unwrap().dataset.clone();
        twin.name = "other".into();
        let id = s.map_mut().add_dataset(twin);
        s.map_mut().layer_mut(id).unwrap().name = "census".into();
        s.run("map.duplicate", &json!({})).unwrap();
        s.run("layer.fields", &json!({"layer": "areas"})).unwrap();
        assert_eq!(people(&s).unwrap(), ["120", "240", ""]);
    }

    /// A join of a table is never taken to read a layer that has its name, and isn't said to be
    /// saved with one.
    #[test]
    fn a_table_join_is_not_read_from_a_layer_of_its_name() {
        let out = Folder::new("kind");
        let (layer_file, map_file) = (out.file("a.rgislyr"), out.file("m.rgismap"));
        let mut s = joined_session();
        census_points(&mut s, "other", 777);
        let id = s.map().layer_by_name("other").unwrap().id;
        s.map_mut().layer_mut(id).unwrap().name = "census".into();
        let lost = "1 join(s) saved without their values, as what they read isn't saved with them: areas (census)";
        for (command, p) in [("layer.save", json!({"layer": "areas", "path": layer_file})), ("map.save", json!({"path": map_file}))] {
            let mark = s.notice_mark();
            s.run(command, &p).unwrap();
            assert!(said(&s, mark).iter().any(|t| t == lost), "{command}: {:?}", said(&s, mark));
        }
        let mark = s.notice_mark();
        crate::cmd::field::package(&mut s, &json!({"name": "Crew", "extent": [-80.0, -40.0, -60.0, -20.0]})).unwrap();
        assert!(said(&s, mark).iter().any(|t| t.contains("aren't in the field package")), "{:?}", said(&s, mark));

        let mut other = Session::new(Project::default());
        census_points(&mut other, "census", 777);
        let mark = other.notice_mark();
        other.run("layer.addData", &json!({"path": layer_file})).unwrap();
        assert_eq!(people(&other), None);
        assert!(said(&other, mark).iter().any(|t| t.starts_with("areas: the fields of join 'census' aren't there")));
    }

    #[test]
    fn the_key_edited_is_the_one_of_the_exact_name() {
        let twins = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"Code":9,"code":1},"geometry":{"type":"Point","coordinates":[-70.0,-33.0]}}]}"#;
        let mut s = Session::new(Project::default());
        s.run("layer.addDataText", &json!({"fileName": "areas.geojson", "text": twins, "name": "areas"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "census.csv", "text": CENSUS, "name": "census"})).unwrap();
        add(&mut s, "areas", "census").unwrap();
        assert_eq!(people(&s).unwrap(), ["120"]);
        s.run("edit.enable", &json!({"on": true})).unwrap();
        s.run("edit.setValue", &json!({"layer": "areas", "row": 0, "field": "code", "value": 2})).unwrap();
        assert_eq!(people(&s).unwrap(), ["45"]);
    }

    /// A join keyed on another join's field comes back with it, however the joins are listed.
    #[test]
    fn joins_keyed_on_joined_fields_come_back_with_their_key() {
        let mut s = joined_session();
        let text = |s: &mut Session, name: &str, rows: &str| {
            s.run("layer.addDataText", &json!({"fileName": format!("{name}.csv"), "text": rows, "name": name})).unwrap();
        };
        text(&mut s, "rates", "people,rate\n120,3\n45,4\n");
        text(&mut s, "zones", "rate,zone\n3,x\n4,y\n");
        for (key, from, theirs) in [("census.people", "rates", "people"), ("rates.rate", "zones", "rate")] {
            s.run("layer.addJoin", &json!({"layer": "areas", "field": key, "joinTable": from, "joinField": theirs})).unwrap();
        }
        let zones = |s: &Session| column(s, "zones.zone");
        assert_eq!(zones(&s).unwrap(), ["x", "y", ""]);
        s.run("layer.removeJoin", &json!({"layer": "areas", "name": "census"})).unwrap();
        assert_eq!(zones(&s), None);
        add(&mut s, "areas", "census").unwrap();
        s.run("layer.fields", &json!({"layer": "areas"})).unwrap();
        assert_eq!(zones(&s).unwrap(), ["x", "y", ""]);

        // Listed backwards, as a file written by hand may.
        let id = s.map().layer_by_name("areas").unwrap().id;
        let layer = s.map_mut().layer_mut(id).unwrap();
        layer.detach_joins();
        layer.joins.sort_by_key(|j| std::cmp::Reverse(j.field.clone() == "code"));
        layer.joins.reverse();
        layer.joins.iter_mut().for_each(|j| j.applied = Default::default());
        let mark = s.notice_mark();
        s.refresh_joins();
        assert_eq!(zones(&s).unwrap(), ["x", "y", ""], "{:?}", said(&s, mark));
        assert!(!said(&s, mark).iter().any(|t| t.contains("there")), "{:?}", said(&s, mark));
    }

    /// [`joined_session`] with `areas` read from a Shapefile, which has a record to check.
    fn file_layer(dir: &Folder) -> Session {
        let path = dir.file("areas.shp");
        session().run("share.exportLayer", &json!({"layer": "areas", "path": path})).unwrap();
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path, "name": "areas"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "census.csv", "text": CENSUS, "name": "census"})).unwrap();
        add(&mut s, "areas", "census").unwrap();
        s
    }

    /// A check of the file made ahead stands though a join was worked out again meanwhile: it
    /// read the layer's own rows.
    #[test]
    fn a_join_worked_out_during_a_file_check_leaves_the_check_standing() {
        let dir = Folder::new("checked");
        let mut s = file_layer(&dir);
        let ahead = crate::cmd::reads::read_ahead(&mut s, "source.syncState", &json!({"layer": "areas"})).unwrap();
        let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        s.run("edit.enable", &json!({"on": true})).unwrap();
        s.run("edit.setValue", &json!({"table": "census", "row": 0, "field": "people", "value": 500})).unwrap();
        assert_eq!(people(&s).unwrap(), ["500", "45", ""]);
        assert_eq!(crate::cmd::reads::read_land(&mut s, read).map(|v| v["state"].clone()), Ok(json!("inSync")));
    }

    /// Matching reads the key's time zone, on either side: setting it matches the rows again.
    #[test]
    fn a_time_zone_set_on_a_key_matches_the_rows_again() {
        use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
        let when = |t: &str| Cell::parse(t, FieldType::DateTime);
        let (local, utc) = ("2026-03-05T14:30:00", "2026-03-05T20:30:00Z");
        for (ours, theirs, zoned_table) in [(local, utc, false), (utc, local, true)] {
            let mut sites = Dataset::new("sites", GeometryType::Point, vec![Field::new("seen", FieldType::DateTime)]);
            sites.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![when(ours)]);
            let fields = vec![Field::new("seen", FieldType::DateTime), Field::new("n", FieldType::Integer)];
            let mut log = Dataset::new("log", GeometryType::None, fields);
            log.push(None, vec![when(theirs), Cell::Int(7)]);
            let mut s = Session::new(Project::default());
            let table = s.project.add_table(log);
            let id = s.map_mut().add_dataset(sites);
            s.run("layer.addJoin", &json!({"layer": id, "field": "seen", "joinTable": "log"})).unwrap();
            let joined = |s: &Session| {
                let ds = &s.map().layer(id).unwrap().dataset;
                ds.value(0, ds.field_index("log.n").unwrap()).to_string().replace("<Null>", "")
            };
            assert_eq!(joined(&s), "");
            let target = if zoned_table { json!({"table": table}) } else { json!({"layer": id}) };
            for (zone, matched) in [(json!("America/Chicago"), "7"), (Value::Null, "")] {
                let mut p = target.clone();
                p["field"] = json!("seen");
                p["zone"] = zone;
                s.run("edit.fieldTimeZone", &p).unwrap();
                assert_eq!(joined(&s), matched, "zone on the table: {zoned_table}");
            }
        }
    }

    /// A filter that read a joined field and can't be read once the join is worked out again
    /// filters nothing, which is said.
    #[test]
    fn a_filter_the_joined_fields_no_longer_read_is_said() {
        let mut s = session();
        let log = "code,people,when\n1,120,2026-01-01\n2,45,soon\n";
        s.run("layer.addDataText", &json!({"fileName": "log.csv", "text": log, "name": "log"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "code", "joinTable": "log"})).unwrap();
        let id = s.map().layer_by_name("areas").unwrap().id;
        s.run("layer.definitionQuery", &json!({"layer": id, "where": "\"log.people\" > 100"})).unwrap();
        s.map_mut().layer_mut(id).unwrap().display_filters = vec![rustgis_map::effects::DisplayFilter {
            name: "Day".into(),
            min_scale: None,
            max_scale: None,
            where_: "\"log.when\" = '2026/01/01'".into(),
        }];
        let unread = |s: &Session, mark: u64| said(s, mark).into_iter().filter(|t| t.contains("filters nothing")).collect::<Vec<_>>();
        s.run("edit.enable", &json!({"on": true})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.setValue", &json!({"table": "log", "row": 0, "field": "people", "value": 130})).unwrap();
        assert_eq!(unread(&s, mark), Vec::<String>::new());
        let mark = s.notice_mark();
        s.run("edit.deleteField", &json!({"table": "log", "field": "people"})).unwrap();
        let lost = unread(&s, mark);
        assert!(lost.len() == 1 && lost[0].contains("definition query") && lost[0].contains("log.people"), "{lost:?}");
        let coded = |s: &Session, mark: u64| codes(s, mark).into_iter().filter_map(|(code, _)| code).collect::<Vec<_>>();
        assert_eq!(coded(&s, mark), ["assumed.no-query"]);
        // The parser reads a field's type: a date isn't compared with one written another way.
        let mark = s.notice_mark();
        s.run("edit.convertField", &json!({"table": "log", "field": "when", "type": "date"})).unwrap();
        let lost = unread(&s, mark);
        assert!(lost.len() == 1 && lost[0].contains("display filter 'Day'"), "{lost:?}");
        assert!(coded(&s, mark).contains(&"dropped.display-filter"), "{:?}", codes(&s, mark));
        // As after a service refresh: judged with the joined columns off, then joined again.
        let layer = s.map_mut().layer_mut(id).unwrap();
        layer.detach_joins();
        layer.definition_query = Some("\"log.when\" + 1 > 0".into());
        layer.display_filters.clear();
        let mark = s.notice_mark();
        s.refresh_joins();
        let lost = unread(&s, mark);
        assert!(lost.len() == 1 && lost[0].contains("definition query"), "{lost:?}");
    }

    /// A service refresh takes the joined columns off and replaces both sides: a filter still
    /// waiting for a field once the joins are back filters nothing, which is said once.
    #[test]
    fn a_filter_left_waiting_after_a_refresh_is_said_once() {
        let mut s = session();
        let log = "code,people,note\n1,120,a\n2,45,b\n";
        s.run("layer.addDataText", &json!({"fileName": "log.csv", "text": log, "name": "log"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "code", "joinTable": "log"})).unwrap();
        let id = s.map().layer_by_name("areas").unwrap().id;
        s.run("layer.definitionQuery", &json!({"layer": id, "where": "\"log.people\" > 100"})).unwrap();
        s.map_mut().layer_mut(id).unwrap().detach_joins();
        let source = &mut s.project.tables.iter_mut().find(|t| t.dataset.name == "log").unwrap().dataset;
        let at = source.field_index("people").unwrap();
        source.fields.remove(at);
        source.features.remove_column(at);
        let unread = |s: &Session, mark: u64| said(s, mark).into_iter().filter(|t| t.contains("filters nothing")).count();
        let mark = s.notice_mark();
        s.refresh_joins();
        assert_eq!(unread(&s, mark), 1, "{:?}", said(&s, mark));
        s.run("edit.enable", &json!({"on": true})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.setValue", &json!({"layer": id, "row": 0, "field": "code", "value": 2})).unwrap();
        assert_eq!(column(&s, "log.note").unwrap()[0], "b");
        assert_eq!(unread(&s, mark), 0, "{:?}", said(&s, mark));
    }

    /// A join with no fields at all says why itself: the filter waiting for it is said only once
    /// the fields are back without the one it reads, and not again after.
    #[test]
    fn a_filter_waiting_for_a_join_with_no_fields_is_not_said() {
        let mut s = session();
        let log = "code,people,note\n1,120,a\n2,45,b\n";
        s.run("layer.addDataText", &json!({"fileName": "log.csv", "text": log, "name": "log"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "code", "joinTable": "log"})).unwrap();
        let id = s.map().layer_by_name("areas").unwrap().id;
        s.run("layer.definitionQuery", &json!({"layer": id, "where": "\"log.people\" > 100"})).unwrap();
        s.map_mut().layer_mut(id).unwrap().detach_joins();
        let at = s.project.tables.iter().position(|t| t.dataset.name == "log").unwrap();
        let mut table = s.project.tables.remove(at);
        let unread = |s: &Session, mark: u64| said(s, mark).into_iter().filter(|t| t.contains("filters nothing")).count();
        let mark = s.notice_mark();
        s.refresh_joins();
        assert!(said(&s, mark).iter().any(|t| t.contains("the fields of join 'log' aren't there")), "{:?}", said(&s, mark));
        assert_eq!(unread(&s, mark), 0, "{:?}", said(&s, mark));
        // The source is back, without the field the filter reads.
        let at = table.dataset.field_index("people").unwrap();
        table.dataset.fields.remove(at);
        table.dataset.features.remove_column(at);
        s.project.tables.push(table);
        let mark = s.notice_mark();
        s.refresh_joins();
        assert_eq!(unread(&s, mark), 1, "{:?}", said(&s, mark));
        s.run("edit.enable", &json!({"on": true})).unwrap();
        let mark = s.notice_mark();
        s.run("edit.setValue", &json!({"layer": id, "row": 0, "field": "code", "value": 2})).unwrap();
        assert_eq!(column(&s, "log.note").unwrap()[0], "b");
        assert_eq!(unread(&s, mark), 0, "{:?}", said(&s, mark));
    }

    /// Publishing lands after the joined table changed: the layer takes what the file holds.
    #[test]
    fn a_join_worked_out_during_a_publish_leaves_the_layer_in_sync() {
        let dir = Folder::new("guard");
        let mut s = file_layer(&dir);
        let state = |s: &mut Session| s.run("source.syncState", &json!({"layer": "areas"})).unwrap()["state"].clone();
        // Defining the projection has the publish hand back the rows as the file reads them.
        s.run("layer.defineProjection", &json!({"layer": "areas", "crs": "EPSG:4326"})).unwrap();
        assert_eq!(state(&mut s), "edited");
        let id = s.map().layer_by_name("areas").unwrap().id;
        let work = crate::cmd::publish::publish_work(&s, &json!({"layer": id})).unwrap();
        let mut wrote = work().unwrap();
        s.run("edit.enable", &json!({"on": true})).unwrap();
        s.run("edit.setValue", &json!({"table": "census", "row": 0, "field": "people", "value": 500})).unwrap();
        wrote.then.take().unwrap()(&mut s, &mut wrote.answer).unwrap();
        // Read right after the landing, with no command or frame between: the fields are back.
        assert_eq!(people(&s).unwrap(), ["500", "45", ""]);
        assert_eq!(state(&mut s), "inSync");
    }

    #[test]
    fn a_mobile_package_says_nothing_of_a_join_it_leaves_behind() {
        let out = Folder::new("mobile");
        let mut s = joined_session();
        s.run("layer.addDataText", &json!({"fileName": "b.geojson", "text": AREAS, "name": "shown"})).unwrap();
        let id = s.map().layer_by_name("areas").unwrap().id;
        s.map_mut().layer_mut(id).unwrap().visible = false;
        let mark = s.notice_mark();
        s.run("map.package", &json!({"path": out.file("m.rgismpk"), "mobile": true})).unwrap();
        assert!(!said(&s, mark).iter().any(|t| t.contains("join")), "{:?}", said(&s, mark));
    }

    #[test]
    fn a_project_package_says_an_offline_areas_join_without_its_values() {
        let out = Folder::new("offline");
        let mut s = joined_session();
        for area in ["A", "B"] {
            s.run("offline.download", &json!({"name": area, "extent": [-80.0, -40.0, -60.0, -20.0]})).unwrap();
        }
        s.run("layer.removeJoin", &json!({"layer": "areas", "name": "census"})).unwrap();
        s.run("table.remove", &json!({"table": "census"})).unwrap();
        assert_eq!(s.project.offline_areas[0].data.layer_by_name("areas").unwrap().joins.len(), 1);
        let mark = s.notice_mark();
        s.run("project.package", &json!({"path": out.file("p.rgispkg")})).unwrap();
        // One notice for both areas, with how many.
        let lost = "2 join(s) saved without their values, as what they read isn't saved with them: areas (census), areas (census)";
        let said: Vec<String> = said(&s, mark).into_iter().filter(|t| t.contains("join")).collect();
        assert_eq!(said, [lost]);
    }

    /// A plugin needs the edit permission to change a layer's joins.
    #[test]
    fn the_join_commands_declare_edits() {
        for id in ["layer.addJoin", "layer.removeJoin", "layer.removeAllJoins"] {
            let spec = crate::cmd::spec(id).unwrap();
            assert!(crate::policy::command_effects(spec, &json!({})).contains(crate::policy::Effect::Edits), "{id}");
        }
    }

    /// Every layer's fields and values, in full: types and bits, not only what is shown.
    fn all_values(s: &Session) -> Vec<(String, Vec<String>, Vec<Vec<String>>)> {
        let layers = s.map().layers.iter();
        layers
            .map(|l| {
                let ds = &l.dataset;
                let fields = ds.fields.iter().map(|f| format!("{f:?}")).collect();
                let row = |r: usize| (0..ds.fields.len()).map(|i| format!("{:?}", ds.value(r, i))).collect();
                (l.name.clone(), fields, (0..ds.features.len()).map(row).collect())
            })
            .collect()
    }

    /// The same project with every join matched whole, as when it is opened.
    fn joined_whole(s: &Session) -> Session {
        let mut project = s.project.clone();
        for layer in project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()) {
            layer.detach_joins();
            layer.joins.iter_mut().for_each(|j| j.applied = Default::default());
        }
        Session::new(project)
    }

    /// Random edits of a layer with chained joins and of the tables it joins, undone and redone,
    /// with filters and fields deleted: after each, the joined values are those of a whole match.
    /// Returns the steps that matched only a few rows.
    fn random_edits(mut seed: u64, base: usize, steps: usize) -> usize {
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut s = Session::new(Project::default());
        let features: Vec<Value> = (0..base)
            .map(|i| {
                let (x, y) = (-70.0 + (i % 100) as f64 * 0.01, -33.0 + (i / 100) as f64 * 0.01);
                let kind = [json!("a"), json!("B"), json!("b "), json!(null), json!("")][i % 5].clone();
                json!({"type": "Feature", "properties": {"code": i % 7, "kind": kind}, "geometry": {"type": "Point", "coordinates": [x, y]}})
            })
            .collect();
        let text = json!({"type": "FeatureCollection", "features": features}).to_string();
        for (file, text, name) in [
            ("areas.geojson", text.as_str(), "areas"),
            ("sites.geojson", AREAS, "sites"),
            ("census.csv", "code,people,rate\n1,120,0.5\n2,45,1.5\n2,99,2.5\n4,,\n5,3,-0.0\n9,7,1\n", "census"),
            ("rates.csv", "people,grade\n120,x\n45,yy\n3,\n99,zzz\n", "rates"),
            ("notes.csv", "kind,note\na,long text\nb,other\nB,third\n,empty\n", "notes"),
        ] {
            s.run("layer.addDataText", &json!({"fileName": file, "text": text, "name": name})).unwrap();
        }
        for (layer, field, from) in
            [("areas", "code", "census"), ("areas", "census.people", "rates"), ("areas", "kind", "notes"), ("sites", "code", "areas")]
        {
            let p = json!({"layer": layer, "field": field, "joinTable": from, "joinField": field.trim_start_matches("census.")});
            s.run("layer.addJoin", &p).unwrap();
        }
        s.map_mut().editing.settings.enabled = true;
        let mut few = 0;
        for step in 0..steps {
            let rows = s.map().layer_by_name("areas").unwrap().dataset.features.len() as u64;
            let code = [json!(null), json!(1), json!(2), json!(4), json!(5), json!(8), json!(9)][next(7) as usize].clone();
            let kind = [json!(null), json!("a"), json!("b"), json!("B"), json!(" a"), json!("")][next(6) as usize].clone();
            let point = json!({"type": "Point", "coordinates": [-70.0 - next(100) as f64 * 0.01, -34.0]});
            let row = next(rows.max(1));
            let id = next(rows.max(1) + 3);
            let line = |c: &str, p: Value| (c.to_string(), p);
            let pick = |w: String| ("select.byAttributes".to_string(), json!({"layer": "areas", "where": w}));
            let add = line("edit.addFeature", json!({"layer": "areas", "geometry": point, "attributes": {"code": code, "kind": kind}}));
            let key = line("edit.setValue", json!({"layer": "areas", "row": row, "field": "code", "value": code}));
            let ops: Vec<(String, Value)> = match next(23) {
                0..=2 => vec![add],
                3 | 4 => vec![key],
                5 => vec![line("edit.setValue", json!({"layer": "areas", "row": row, "field": "kind", "value": kind}))],
                6 | 7 => vec![pick(format!("@row_number = {id}")), line("edit.delete", json!({"layer": "areas"}))],
                8 => vec![pick(format!("code = {} AND @row_number < 40", next(7))), line("edit.delete", json!({"layer": "areas"}))],
                9 => vec![pick(format!("code = {}", next(9))), line("edit.copy", json!({})), line("edit.paste", json!({"layer": "areas"}))],
                10 => vec![line(
                    "edit.setValue",
                    json!({"table": "census", "field": "people", "row": next(6), "value": ([45, 120, 3, 77][next(4) as usize])}),
                )],
                11 => vec![line("edit.setValue", json!({"table": "census", "field": "code", "row": next(6), "value": next(9)}))],
                12 => vec![line("edit.delete", json!({"table": "census", "rows": [next(6)]}))],
                13..=15 => vec![line("edit.undo", json!({}))],
                16 | 17 => vec![line("edit.redo", json!({}))],
                18 => vec![
                    pick(format!("@row_number < {}", next(9))),
                    line("edit.calculateField", json!({"layer": "areas", "field": "code", "expression": "code + 1"})),
                ],
                // What a layer joined from "areas" reads is what its filter shows.
                19 => vec![line(
                    "layer.definitionQuery",
                    json!({"layer": "areas", "where": (["", "code > 2", "code <= 4"][next(3) as usize])}),
                )],
                20 => vec![line("edit.deleteField", json!({"table": "census", "field": "rate"}))],
                21 => vec![line("edit.deleteField", json!({"layer": "areas", "field": "kind"}))],
                _ => {
                    // One command of several edits, the joined table's among them.
                    let table = json!({"table": "census", "field": "people", "row": next(6), "value": ([45, 120, 3][next(3) as usize])});
                    let lines = [add, line("edit.setValue", table), key].map(|(c, p)| format!("{c} {p}"));
                    vec![line("script.run", json!({"script": lines.join("\n")}))]
                }
            };
            let before = super::MATCHED.get();
            let mut told = Vec::new();
            for (command, p) in ops {
                let ok = s.run(&command, &p);
                told.push(format!("{command} {p}: {ok:?}"));
            }
            let cost = super::MATCHED.get() - before;
            few += usize::from(cost > 0 && cost < base / 2);
            assert!(all_values(&s) == all_values(&joined_whole(&s)), "seed step {step}: {told:#?}");
        }
        few
    }

    /// Patch exactly half the rows, but rebuild the join for a majority.
    #[test]
    fn a_patch_stops_at_half_the_rows() {
        let mut s = session();
        let layer = s.map().layer_by_name("areas").unwrap().id;
        s.map_mut().layer_mut(layer).unwrap().dataset.features.truncate_rows(2);
        add(&mut s, "areas", "census").unwrap();
        let key = s.map().layer(layer).unwrap().dataset.field_index("code").unwrap();
        s.map_mut().layer_mut(layer).unwrap().dataset.features.set_value(0, key, rustgis_data::Value::Int(2));
        assert_eq!(matched(&mut s, Session::refresh_joins), 1, "one changed row is patched");
        assert_eq!(people(&s).unwrap(), ["45", "45"]);

        let mut s = joined_session();
        let layer = s.map().layer_by_name("areas").unwrap().id;
        let key = s.map().layer(layer).unwrap().dataset.field_index("code").unwrap();
        s.map_mut().layer_mut(layer).unwrap().dataset.features.set_value(0, key, rustgis_data::Value::Int(0));
        s.map_mut().layer_mut(layer).unwrap().dataset.features.set_value(1, key, rustgis_data::Value::Int(1));
        assert_eq!(matched(&mut s, Session::refresh_joins), 3, "two changed rows fall back to matching the whole layer");
        assert_eq!(people(&s).unwrap(), ["", "120", ""]);
    }

    /// A later join can reject a patch after an earlier one ran. The full fallback replaces both.
    #[test]
    fn a_later_join_falling_back_replaces_an_earlier_partial_patch() {
        let mut s = session();
        add(&mut s, "areas", "census").unwrap();
        s.run("layer.addDataText", &json!({"fileName": "notes.csv", "text": "kind,note\na,alpha\nb,beta\nc,gamma\n", "name": "notes"}))
            .unwrap();
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "kind", "joinTable": "notes"})).unwrap();
        let layer = s.map().layer_by_name("areas").unwrap().id;
        let ds = &s.map().layer(layer).unwrap().dataset;
        let (code, kind) = (ds.field_index("code").unwrap(), ds.field_index("kind").unwrap());
        {
            let ds = &mut s.map_mut().layer_mut(layer).unwrap().dataset;
            ds.features.set_value(0, code, rustgis_data::Value::Int(2));
            ds.features.set_value(0, kind, rustgis_data::Value::Text("b".into()));
            ds.features.set_value(1, kind, rustgis_data::Value::Text("c".into()));
        }
        assert_eq!(matched(&mut s, Session::refresh_joins), 7, "one row was patched, then both three-row joins were rebuilt");
        assert_eq!(people(&s).unwrap(), ["45", "45", ""]);
        assert_eq!(column(&s, "notes.note").unwrap(), ["beta", "gamma", "gamma"]);
        assert_eq!(all_values(&s), all_values(&joined_whole(&s)));
    }

    /// Pasted values use one field index, with the first case-insensitive match as `field_index` does.
    #[test]
    fn not_given_indexes_fields_once_and_keeps_the_first_case_insensitive_match() {
        use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as Cell};

        let mut ds = Dataset::new(
            "twins",
            GeometryType::None,
            vec![Field::new("Tag", FieldType::Text), Field::new("tag", FieldType::Text), Field::new("other", FieldType::Integer)],
        );
        ds.push(None, vec![Cell::Text("first".into()), Cell::Text("second".into()), Cell::Int(7)]);
        let mut s = Session::new(Project::default());
        let layer = s.map_mut().add_dataset(ds);
        let meant = (0..24).map(|i| match i % 3 {
            0 => (0, "TAG", Cell::Text("first".into())),
            1 => (0, "tag", Cell::Text("second".into())),
            _ => (0, "OTHER", Cell::Int(7)),
        });
        super::INDEXED_FIELDS.set(0);
        assert_eq!(super::not_given(&mut s, layer, meant), 8);
        assert_eq!(super::INDEXED_FIELDS.get(), 3, "each field is indexed once for all pasted values");
    }

    #[test]
    fn random_edits_give_what_a_whole_match_gives() {
        let few: usize = (1..=4).map(|seed| random_edits(seed * 7919, 40, 80)).sum();
        assert!(few > 0, "no step matched only the changed rows");
        // More rows than a part of the storage holds.
        random_edits(99, 9000, 10);
    }

    /// Deleting every row and adding some again.
    #[test]
    fn rows_added_to_an_emptied_layer_are_joined() {
        let mut s = joined_session();
        s.map_mut().editing.settings.enabled = true;
        s.run("select.byAttributes", &json!({"layer": "areas", "where": "code > 0"})).unwrap();
        s.run("edit.delete", &json!({"layer": "areas"})).unwrap();
        assert_eq!(people(&s), Some(vec![]));
        let point = json!({"type": "Point", "coordinates": [0, 0]});
        s.run("edit.addFeature", &json!({"layer": "areas", "geometry": point, "attributes": {"code": 1}})).unwrap();
        assert_eq!(people(&s), Some(vec!["120".into()]));
        s.run("edit.undo", &json!({})).unwrap();
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(people(&s), Some(vec!["120".into(), "45".into(), "".into()]));
    }

    /// The joined values are compared as well as the key: a command that drops a row and adds one
    /// with its id and key leaves nothing else to tell them apart.
    #[test]
    fn a_row_with_a_known_key_and_no_joined_values_is_joined() {
        let mut s = joined_session();
        let layer = s.map_mut().layers.iter_mut().find(|l| l.name == "areas").unwrap();
        let at = layer.dataset.fields.iter().position(|f| f.name == "census.people").unwrap();
        layer.dataset.features.set_value(0, at, rustgis_data::Value::Null);
        s.refresh_joins();
        assert_eq!(people(&s), Some(vec!["120".into(), "45".into(), "".into()]));
    }

    /// Three rows' text fits the planned memory and four don't.
    fn refused_for_text() -> Session {
        let mut s = session();
        s.map_mut().editing.settings.enabled = true;
        let note = "n".repeat(1000);
        let csv = format!("kind,note\na,{note}\nb,{note}\nc,{note}\n");
        s.run("layer.addDataText", &json!({"fileName": "notes.csv", "text": csv, "name": "notes"})).unwrap();
        super::ROOM.set(Some(3500));
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "kind", "joinTable": "notes"})).unwrap();
        let point = json!({"type": "Point", "coordinates": [0, 0]});
        s.run("edit.addFeature", &json!({"layer": "areas", "geometry": point, "attributes": {"kind": "a"}})).unwrap();
        assert_eq!(column(&s, "notes.note"), None, "four rows' text doesn't fit");
        s
    }

    #[test]
    fn a_join_refused_for_memory_comes_back_when_rows_are_deleted() {
        let mut s = refused_for_text();
        s.run("select.byAttributes", &json!({"layer": "areas", "where": "code = 1"})).unwrap();
        s.run("edit.delete", &json!({"layer": "areas"})).unwrap();
        let back = column(&s, "notes.note").map(|c| c.len());
        super::ROOM.set(None);
        assert_eq!(back, Some(3), "three rows' text fits again");
    }

    /// A join whose values alone are too many for the rows stays refused without every join of
    /// the layer being matched again at each edit.
    #[test]
    fn a_join_refused_for_its_rows_leaves_an_edit_to_the_changed_rows() {
        let mut s = session();
        s.map_mut().editing.settings.enabled = true;
        s.run("layer.addDataText", &json!({"fileName": "notes.csv", "text": "kind,note\na,x\nb,y\nc,z\n", "name": "notes"})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "wide.csv", "text": "code,a,b\n1,2,3\n", "name": "wide"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "kind", "joinTable": "notes"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": "areas", "field": "code", "joinTable": "wide"})).unwrap();
        let point = json!({"type": "Point", "coordinates": [0, 0]});
        let new = json!({"layer": "areas", "geometry": point, "attributes": {"kind": "a"}});
        // Room for one value in each of five rows and the index over three, not for two in each of four.
        super::ROOM.set(Some(550));
        s.run("edit.addFeature", &new).unwrap();
        assert_eq!((column(&s, "notes.note").map(|c| c.len()), column(&s, "wide.a")), (Some(4), None));
        let before = super::MATCHED.get();
        s.run("edit.addFeature", &new).unwrap();
        let matched = super::MATCHED.get() - before;
        super::ROOM.set(None);
        assert_eq!(matched, 1);
    }

    /// What a join keeps of the rows holds no geometry, so an edit of it leaves no second copy.
    #[test]
    fn a_join_keeps_no_geometry() {
        let mut s = joined_session();
        s.map_mut().editing.settings.enabled = true;
        let point = json!({"type": "Point", "coordinates": [0, 0]});
        s.run("edit.setGeometry", &json!({"layer": "areas", "row": 0, "geometry": point})).unwrap();
        let seen = &s.map().layer_by_name("areas").unwrap().joins[0].applied.seen;
        assert_eq!(seen.len(), 3);
        assert!((0..seen.len()).all(|row| seen.geometry(row).is_none()));
    }
}
