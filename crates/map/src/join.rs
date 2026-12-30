//! Attribute joins kept on a layer (#4161). A join adds the fields of a table or layer to the
//! layer's rows by a key, as columns named `<joined>.<field>` after the layer's own. The engine
//! works them out again when either side changes. They are never part of the layer's own data:
//! saving the project or writing to the layer's source leaves them out ([`Layer::own_dataset`]).

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Weak;

use rustgis_data::{Dataset, Features, Field, Piece};
use serde::{Deserialize, Serialize};

use crate::Layer;

/// The most joins of one layer that are worked out.
pub const MAX_JOINS: usize = 16;

/// A table or layer joined to a layer by a key.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Join {
    /// What the joined fields' names begin with: the joined table's or layer's name when the join
    /// was added.
    pub name: String,
    /// The standalone table or layer of the same map that is joined, by its name now.
    pub from: String,
    /// The layer's key field.
    pub field: String,
    /// The joined side's key field.
    pub from_field: String,
    /// Whether `from` is a standalone table, else a layer: its name alone never picks the other
    /// kind. `None` (not said) reads either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_table: Option<bool>,
    /// The id of that table or layer, so the project read again finds it under another name, or
    /// beside another that has its name. Looked up only as a project file is read, opened or
    /// imported from, and for a layer of the same file as a saved map is imported: elsewhere the
    /// number names something else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_id: Option<u32>,
    /// What the engine has worked out; not saved.
    #[serde(skip)]
    pub applied: Applied,
}

/// What a join's columns were last worked out from.
#[derive(Clone, Debug, Default)]
pub struct Applied {
    /// The names of the columns the join added to the layer's data.
    pub fields: Vec<String>,
    /// The layer's rows once every join was worked out: an edit gives them another identity.
    pub rows: Weak<rustgis_data::Table>,
    /// The layer's own fields' names when the columns were worked out.
    pub names: Vec<String>,
    /// The key field as it was defined: matching reads its time zone, which changes no storage.
    pub key_field: Option<Field>,
    /// What of the joined side they were made from: the storage of its row ids and of its own
    /// columns, and its own fields.
    pub from: Vec<Piece>,
    pub from_fields: Vec<Field>,
    /// The bytes of text the join's columns hold, at most: a patch adds what it copies and doesn't
    /// take off what it replaces, which the next full join counts anew.
    pub text: u64,
    /// The bytes a join refused for want of memory needed: a command tries it again once that much
    /// is planned.
    pub short: Option<u64>,
    /// The join was refused as the layer's data design names a field it would add: the first
    /// command after the design no longer does brings it back.
    pub blocked: bool,
    /// The layer's rows as last joined, with only the key column and then the join's own: what
    /// shows that they changed, and which rows. An edit of another column leaves them as they were.
    /// The columns are shared with the layer's until one is written.
    pub seen: Features,
    /// The joined table's or layer's runtime identity, which follows it through a rename. 0: not
    /// found yet.
    pub from_instance: u64,
    /// The identity of what `from_id` named in the file the project was read from, for a join not
    /// found yet. 0: none.
    pub bound: u64,
    /// Why the join's fields aren't there, as last said: said again only when it changes.
    pub failed: Option<String>,
    /// The repeated keys of the joined side, as last counted.
    pub duplicates: usize,
}

/// Takes the columns named in `names` out of `dataset`; the other columns stay shared.
fn remove_columns(dataset: &mut Dataset, names: &HashSet<&str>) {
    for i in (0..dataset.fields.len()).rev() {
        if dataset.fields.get(i).is_some_and(|f| names.contains(f.name.as_str())) {
            dataset.fields.remove(i);
            dataset.features.remove_column(i);
        }
    }
}

impl Layer {
    /// The names of the fields the layer's joins added.
    pub fn joined_names(&self) -> HashSet<&str> {
        self.joins.iter().flat_map(|j| j.applied.fields.iter().map(String::as_str)).collect()
    }

    /// The name of the join that added the field named exactly `field`.
    pub fn joined_by(&self, field: &str) -> Option<&str> {
        self.joins.iter().find(|j| j.applied.fields.iter().any(|f| f == field)).map(|j| j.name.as_str())
    }

    /// The layer's data without its joined columns: what is saved and written to its source.
    /// Shares every other column with the layer's data.
    pub fn own_dataset(&self) -> Cow<'_, Dataset> {
        let names = self.joined_names();
        if names.is_empty() {
            return Cow::Borrowed(&self.dataset);
        }
        let mut own = self.dataset.clone();
        remove_columns(&mut own, &names);
        Cow::Owned(own)
    }

    /// The layer's own fields' names: all but the joined ones.
    pub fn own_field_names(&self) -> impl Iterator<Item = &str> {
        let joined = self.joined_names();
        self.dataset.fields.iter().map(|f| f.name.as_str()).filter(move |name| !joined.contains(name))
    }

    /// The rows with the joined columns and the columns `keep` names, shared with the layer's.
    pub fn joined_dataset(&self, keep: &[&str]) -> Dataset {
        let others: HashSet<&str> = self.own_field_names().filter(|name| !keep.contains(name)).collect();
        let mut joined = self.dataset.clone();
        remove_columns(&mut joined, &others);
        joined
    }

    /// Takes the joined columns off the layer's data; the joins stay, to be worked out again.
    /// For whatever replaces or merges the layer's rows: the joins are no longer worked out.
    pub fn detach_joins(&mut self) {
        for join in &mut self.joins {
            join.applied.rows = Weak::new();
            join.applied.names.clear();
            join.applied.seen = Features::default();
        }
        let fields: Vec<String> = self.joins.iter_mut().flat_map(|j| std::mem::take(&mut j.applied.fields)).collect();
        if !fields.is_empty() {
            remove_columns(&mut self.dataset, &fields.iter().map(String::as_str).collect());
        }
    }
}
