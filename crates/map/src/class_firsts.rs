//! The first feature of each class of a layer, for what a layout legend reads of a class from the
//! layer's fields (#5196).

use std::collections::HashMap;

use rustgis_data::ValueRef;
use rustgis_data::query::{CHECK_ROWS, Env};

use crate::{Layer, Renderer};

/// The first feature of each of a layer's classes ([`Layer::class_firsts`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassFirsts {
    /// Each class, in the legend's order. Classes under one label are one, and one under the label
    /// of `rest` is left out: its row stands for those features too, and `rest` counts its own.
    pub classes: Vec<ClassFirst>,
    /// The label of the legend row of the features in no class, when there are some, and how many
    /// features are under that row.
    pub rest: Option<(String, usize)>,
}

/// A class's first feature.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassFirst {
    /// The label the layer's legend shows for the class.
    pub label: String,
    /// The row of its first feature; `None` when it has none.
    pub row: Option<usize>,
    /// How many features it has.
    pub features: usize,
    /// For each field asked about, whether another of its features has another value than the first.
    pub differs: Vec<bool>,
}

impl Layer {
    /// Whether the layer is drawn by classes of its features, those [`Layer::class_firsts`] finds:
    /// by Unique Values or Graduated Colors.
    pub fn has_feature_classes(&self) -> bool {
        !self.is_raster() && matches!(self.renderer, Renderer::Unique { .. } | Renderer::Graduated { .. })
    }

    /// The first feature of each class of Unique Values or Graduated Colors, among those the layer
    /// draws at 1:`scale` on the page of `env` ([`Layer::drawn_rows_with`]: the definition query, the
    /// time window and the display filters), and whether its others have its values of `fields`.
    /// `None` for a layer drawn without classes of features.
    ///
    /// One walk over the rows, which reads the field the classes are of and `fields`, where they
    /// haven't differed in the class yet. It keeps a row number, a count and a flag a field for each
    /// class, and with a filter a mask of a byte a row. It looks at Cancel, where the caller's thread has
    /// one ([`rustgis_data::progress::check`]). A layer that holds only the features of its view is
    /// refused, as is one with too many to class by its expression.
    pub fn class_firsts(&self, scale: f64, env: &Env, fields: &[usize]) -> Result<Option<ClassFirsts>, String> {
        if !self.has_feature_classes() {
            return Ok(None);
        }
        let (ds, renderer) = (&self.dataset, &self.renderer);
        if ds.windowed {
            return Err(format!(
                "{}: load all its features first (Layers › Load All Features), so the first feature of each class is known",
                self.name
            ));
        }
        if renderer.too_many_to_class(ds.features.len()) {
            return Err(format!("'{}' has too many features to class by its expression", self.name));
        }
        let env = env.at_scale(Some(scale));
        let drawn = match self.has_drawn_filter(scale) {
            true => self.drawn_rows_with_checked(scale, &env).map_err(|e| e.to_string())?,
            false => Vec::new(),
        };
        // The entries in the legend's order, each with its class's place in the renderer.
        let entries = renderer.class_entries();
        let slots: Vec<usize> = match renderer {
            Renderer::Unique { .. } => renderer.class_order(),
            _ => (0..entries.len()).collect(),
        };
        let other = |a: usize, b: usize, field: usize| !same_text(ds.value(a, field), ds.value(b, field));
        let mut found = vec![ClassFirst { differs: vec![false; fields.len()], ..Default::default() }; slots.len()];
        let (mut rest, mut walked, mut looked) = (0usize, 0usize, Ok(()));
        renderer.visit_classes(ds, &drawn, env, |row, class| {
            if walked.is_multiple_of(CHECK_ROWS) {
                looked = rustgis_data::progress::check();
            }
            walked += 1;
            match class.and_then(|i| found.get_mut(i)) {
                Some(class) => {
                    class.features += 1;
                    class.take(row, fields, other);
                }
                None => rest += 1,
            }
            looked.is_ok()
        });
        looked.map_err(|e| e.to_string())?;
        let mut out = ClassFirsts::default();
        let mut places: HashMap<String, usize> = HashMap::new();
        for (slot, entry) in slots.iter().zip(&entries) {
            let mut class = found.get(*slot).cloned().unwrap_or_default();
            let at = *places.entry(entry.label.clone()).or_insert(out.classes.len());
            match out.classes.get_mut(at) {
                // The earlier of the two takes the other's first feature as one of its own.
                Some(held) => {
                    held.features += class.features;
                    if class.row.is_some_and(|row| held.row.is_none_or(|first| row < first)) {
                        std::mem::swap(&mut held.row, &mut class.row);
                    }
                    for (held, differs) in held.differs.iter_mut().zip(&class.differs) {
                        *held |= differs;
                    }
                    if let Some(row) = class.row {
                        held.take(row, fields, other);
                    }
                }
                None => out.classes.push(ClassFirst { label: entry.label.clone(), ..class }),
            }
        }
        if rest > 0 {
            let fallback = entries.into_iter().find(|e| e.fallback).or_else(|| renderer.no_data_legend(ds, None));
            out.rest = fallback.map(|e| (e.label, rest));
            if let Some((label, features)) = &mut out.rest {
                out.classes.retain(|class| {
                    let apart = class.label != *label;
                    if !apart {
                        *features += class.features;
                    }
                    apart
                });
            }
        }
        Ok(Some(out))
    }
}

impl ClassFirst {
    /// Takes `row` as a feature of the class: its first, or one whose values of `fields` are
    /// compared with the first's by `other`.
    fn take(&mut self, row: usize, fields: &[usize], other: impl Fn(usize, usize, usize) -> bool) {
        let first = *self.row.get_or_insert(row);
        if first == row {
            return;
        }
        for (differs, field) in self.differs.iter_mut().zip(fields) {
            *differs = *differs || other(first, row, *field);
        }
    }
}

/// Whether two values write the same text, a null one as an empty one and without the blanks at the
/// ends. Equal ones, the usual case, are told without writing them.
fn same_text(a: ValueRef, b: ValueRef) -> bool {
    let text = |v: ValueRef| if v.is_null() { String::new() } else { v.to_string().trim().to_string() };
    a == b || text(a) == text(b)
}

#[cfg(test)]
mod tests {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};

    use super::*;
    use crate::{Ramp, Symbol};

    /// A point layer of `kind`s and numbers, drawn by Unique Values of `kind`.
    fn layer(rows: &[(&str, Option<i64>)]) -> Layer {
        let fields = vec![Field::new("kind", FieldType::Text), Field::new("n", FieldType::Integer)];
        let mut d = Dataset::new("Units", GeometryType::Point, fields);
        for (i, (kind, n)) in rows.iter().enumerate() {
            d.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![Value::Text((*kind).into()), n.map_or(Value::Null, Value::Int)]);
        }
        let mut l = Layer::new(1, d);
        l.renderer = Renderer::unique(&l.dataset, &[], "kind", Ramp::Ember, Symbol::default_for(GeometryType::Point, 0)).unwrap();
        l
    }

    fn firsts(l: &Layer) -> ClassFirsts {
        l.class_firsts(1e6, &Env::default(), &[]).unwrap().unwrap()
    }

    /// Classes with the row of their first feature and how many they have.
    fn classes(of: &[(&str, Option<usize>, usize)]) -> Vec<ClassFirst> {
        of.iter().map(|(label, row, n)| ClassFirst { label: label.to_string(), row: *row, features: *n, differs: Vec::new() }).collect()
    }

    const ROWS: [(&str, Option<i64>); 5] = [("b", Some(9)), ("c", None), ("a", Some(1)), ("b", Some(2)), ("a", Some(3))];

    /// In the legend's order, each with the earliest row the layer draws.
    #[test]
    fn each_class_has_its_first_kept_row() {
        let mut l = layer(&ROWS);
        assert_eq!(firsts(&l), ClassFirsts { classes: classes(&[("a", Some(2), 2), ("b", Some(0), 2), ("c", Some(1), 1)]), rest: None });
        l.definition_query = Some("n >= 2".into());
        assert_eq!(firsts(&l).classes, classes(&[("a", Some(4), 1), ("b", Some(0), 2), ("c", None, 0)]));
    }

    /// A class differs in a field when any of its drawn features has another value than the first, those
    /// of every class under its label together.
    #[test]
    fn a_class_differs_where_its_features_do() {
        let rows = [("a", Some(1)), ("b", Some(2)), ("a", Some(1)), ("c", None), ("b", Some(3)), ("b", Some(2)), ("c", None)];
        let mut l = layer(&rows);
        let differ = |l: &Layer| {
            let found = l.class_firsts(1e6, &Env::default(), &[1, 0]).unwrap().unwrap();
            found.classes.into_iter().map(|c| (c.label, c.row, c.differs)).collect::<Vec<_>>()
        };
        let class = |label: &str, row: usize, n: bool, kind: bool| (label.to_string(), Some(row), vec![n, kind]);
        assert_eq!(differ(&l), [class("a", 0, false, false), class("b", 1, true, false), class("c", 3, false, false)]);
        l.definition_query = Some("n is null or n <> 3".into());
        assert_eq!(differ(&l)[1], class("b", 1, false, false));
        let Renderer::Unique { class_labels, .. } = &mut l.renderer else { panic!() };
        for k in ["b", "c"] {
            class_labels.insert(k.into(), "Both".into());
        }
        assert_eq!(differ(&l), [class("a", 0, false, false), class("Both", 1, true, true)]);
    }

    /// Classes of one label are one class, at the earliest of their rows; a feature of no class is
    /// counted apart.
    #[test]
    fn classes_of_one_label_are_one_and_the_rest_is_counted() {
        let mut l = layer(&ROWS);
        let Renderer::Unique { classes: list, class_labels, .. } = &mut l.renderer else { panic!() };
        list.retain(|(k, _)| k != "c");
        for k in ["a", "b"] {
            class_labels.insert(k.into(), "Both".into());
        }
        let found = firsts(&l);
        assert_eq!(found.classes, classes(&[("Both", Some(0), 4)]));
        assert_eq!(found.rest, Some((crate::symbology::OTHER_VALUES.to_string(), 1)));
        // The fallback's label on a class too: one row stands for both, so the class isn't told apart,
        // and its two features are counted with the other.
        let Renderer::Unique { class_labels, other_label, .. } = &mut l.renderer else { panic!() };
        class_labels.insert("a".into(), "Other".into());
        *other_label = Some("Other".into());
        let found = firsts(&l);
        assert_eq!((found.classes, found.rest), (classes(&[("Both", Some(0), 2)]), Some(("Other".into(), 3))));
    }

    /// Ranges take the number's first row in each, and a missing number is in none of them.
    #[test]
    fn ranges_and_expressions_have_first_rows() {
        let mut l = layer(&ROWS);
        let Renderer::Unique { expression, .. } = &mut l.renderer else { panic!() };
        *expression = Some("if(n > 5, 'c', 'a')".into());
        assert_eq!(firsts(&l).classes, classes(&[("a", Some(1), 4), ("b", None, 0), ("c", Some(0), 1)]));
        l.renderer =
            Renderer::graduated_manual_open(&l.dataset, "n", &[2.0], Ramp::Ember, Symbol::default_for(GeometryType::Point, 0)).unwrap();
        let found = firsts(&l);
        assert_eq!(found.classes, classes(&[("up to 2", Some(2), 2), ("more than 2", Some(0), 2)]));
        assert_eq!(found.rest, Some(("No data".into(), 1)));
    }

    #[test]
    fn a_layer_of_one_symbol_has_none_and_one_held_in_part_is_refused() {
        let mut l = layer(&ROWS);
        l.dataset.windowed = true;
        assert!(l.class_firsts(1e6, &Env::default(), &[]).unwrap_err().contains("load all its features first"));
        l.renderer = Renderer::Single(Symbol::default_for(GeometryType::Point, 0));
        assert_eq!(l.class_firsts(1e6, &Env::default(), &[]), Ok(None));
    }
}
