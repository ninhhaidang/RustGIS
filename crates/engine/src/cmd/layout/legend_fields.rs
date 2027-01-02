//! A legend's `classDetails` read from the fields of a layer (#5196): the values of the first feature
//! of each class, put in the command as the details given class by class are, before those are read.

use super::*;
use rustgis_data::loss::LossCode;
use rustgis_data::query::Env;

/// What a read of class details from fields says, with the code of what it loses.
pub(in crate::cmd::layout) type DetailsSaid = Vec<(Option<LossCode>, String)>;

/// A part of a class's details read from a field: its key, the most characters it holds and the
/// field's name.
type PartField<'a> = (&'static str, usize, &'a str);

/// The fields a layer's value in `classDetails` names: `None` for the form that names classes. A
/// class may itself be called `code`, `title` or `text`, but it is given an object or `null`, never a
/// text, so a text tells a field's name. A value with both is refused, as half of it would be lost.
fn part_fields(classes: &Value) -> Result<Option<Vec<PartField<'_>>>, String> {
    let Some(given) = classes.as_object().filter(|_| names_field(classes)) else { return Ok(None) };
    let mut fields = Vec::new();
    for (key, field) in given {
        let part = ClassDetail::KEYS.into_iter().find(|(part, _)| part == key);
        let ((part, most), field) = part.zip(field.as_str()).ok_or(CLASS_DETAILS.shape)?;
        fields.push((part, most, field));
    }
    Ok(Some(fields))
}

/// What `classDetails` in `p` names, for what the command reads ([`legend_class_details`]): a layer
/// whose details come from fields is named with no class, as its features aren't read for that.
pub(in crate::cmd::layout) fn named_class_details(
    input: &impl crate::cmd::InputSource,
    at: (&Layout, u32),
    p: &Value,
) -> Result<Option<GivenClassDetails>, String> {
    let given = given_details(p);
    if !given.clone().any(|(_, classes)| names_field(classes)) {
        return legend_class_details(input, at, p);
    }
    let mut named = serde_json::Map::new();
    for (layer, classes) in given {
        named.insert(layer.clone(), if part_fields(classes)?.is_some() { Value::Null } else { classes.clone() });
    }
    legend_class_details(input, at, &json!({"classDetails": named}))
}

/// The layers `p` gives class details, each with what it gives.
fn given_details(p: &Value) -> impl Iterator<Item = (&String, &Value)> + Clone {
    p.get("classDetails").and_then(Value::as_object).into_iter().flatten()
}

/// Whether what a layer is given holds a text, as only a field's name is one.
fn names_field(classes: &Value) -> bool {
    classes.as_object().is_some_and(|c| c.values().any(Value::is_string))
}

/// `p` with the class details it reads from fields in place of the fields, class by class, and what
/// is to be said of them once the command succeeds.
///
/// They are read here, once, rather than at each drawing: the legend then holds what one given class
/// by class does, in the same saved form, and drawing it costs no read. The command is what is asked
/// again after the data changes.
///
/// It runs on the calling thread, which in the app is the window's, as no control of a pane gives
/// fields: a task, a script or the Assistant does. One that did would prepare this ahead, as
/// `layer.sizeBy` does its range. It is one walk over the rows in memory, as `layer.symbology` makes
/// on that thread to find the same classes (#1562). In a release build, 20 million features
/// take 0.6 s and 50 million 1.6 s, and with three fields that agree in every class, the longest,
/// 1.6 s and 4 s, where making the classes takes 1.1 s and 2.7 s. A layer read from its file a part
/// at a time, whose walk would read it whole, is refused ([`rustgis_map::Layer::class_firsts`]).
pub(in crate::cmd::layout) fn read_class_details<'p>(
    s: &Session,
    (l, frame): (&Layout, u32),
    p: &'p Value,
) -> Result<(Cow<'p, Value>, DetailsSaid), String> {
    let mut said = DetailsSaid::new();
    if !given_details(p).any(|(_, classes)| names_field(classes)) {
        return Ok((Cow::Borrowed(p), said));
    }
    // A layer named twice or too many of them are refused before any row is read.
    named_class_details(s, (l, frame), p)?;
    // Its layers shown and hidden by the map theme the frame follows.
    let map = &*frame_shown(s, l, frame)?;
    // On the map series page shown and at the frame's scale, which the filters and an expression that
    // gives the classes may read.
    let env = crate::render::layout::series_env(l, &s.project.maps)?;
    let scale = match l.element(frame).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { center, scale, .. }) => crate::render::layout::frame_render_scale(map, *center, *scale),
        _ => return Err("the legend's frame isn't a map frame".into()),
    };
    let mut read = serde_json::Map::new();
    for (layer, classes) in given_details(p) {
        let classes = match part_fields(classes)? {
            Some(fields) => read_layer(map, legend_layer(map, layer)?, &fields, (scale, &env), &mut said)?,
            None => classes.clone(),
        };
        read.insert(layer.clone(), classes);
    }
    let mut p = p.clone();
    if let Some(details) = p.get_mut("classDetails") {
        *details = Value::Object(read);
    }
    Ok((Cow::Owned(p), said))
}

/// What a class's details are read from: the text its first feature has in each field, whole, and
/// whether another of its features has another text there.
struct ClassRead {
    texts: Vec<String>,
    differs: Vec<bool>,
    /// How many features it has, in every layer of the name.
    features: usize,
}

/// The details of each class of the layers named `name` (any case) that draws a feature at
/// 1:`scale` on the page of `env`: its first one's values of `fields`, a missing or blank one empty,
/// which takes that part off. What is cut, taken from features that differ, empty or not read is
/// added to `said`.
fn read_layer(map: &Map, name: &str, fields: &[PartField], (scale, env): (f64, &Env), said: &mut DetailsSaid) -> Result<Value, String> {
    let listed: std::collections::HashSet<String> = class_rows(map, name).into_iter().collect();
    // Every class met, in the legend's order, and what was read of those with a feature.
    let (mut classes, mut met) = (Vec::new(), std::collections::HashSet::new());
    let mut read: std::collections::HashMap<String, ClassRead> = Default::default();
    // The rows of features in no class, which the layers of one name share by label as they do classes.
    let mut rest: std::collections::BTreeMap<String, usize> = Default::default();
    // Not a layer the legend lists without classes, a heat map say, though its renderer has some.
    let lists = |l: &rustgis_map::Layer| l.has_feature_classes() && !crate::render::layout::class_row_labels(l).is_empty();
    let mut layers: Vec<&rustgis_map::Layer> = map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name) && lists(l)).collect();
    // Those the frame draws come first, so that one that is off or out of its scale range gives only
    // the classes they have no feature in.
    layers.sort_by_key(|l| !map.draws_at(l, scale));
    for l in layers {
        let ds = &l.dataset;
        let at = fields
            .iter()
            .map(|(_, _, field)| {
                ds.find_field(field)
                    .map_err(|e| format!("'{}': {e}", l.name))?
                    .ok_or_else(|| ErrorCode::FieldNotFound.message(format!("'{}' has no field '{field}'", l.name)))
            })
            .collect::<Result<Vec<usize>, String>>()?;
        let Some(firsts) = l.class_firsts(scale, env, &at)? else { continue };
        if let Some((label, features)) = firsts.rest.filter(|(label, _)| listed.contains(label)) {
            *rest.entry(label).or_default() += features;
        }
        for class in firsts.classes.into_iter().filter(|class| listed.contains(&class.label)) {
            if met.insert(class.label.clone()) {
                classes.push(class.label.clone());
            }
            let Some(row) = class.row else { continue };
            let text = |fi: &usize| {
                let value = ds.value(row, *fi);
                if value.is_null() { String::new() } else { value.to_string() }
            };
            let texts: Vec<String> = at.iter().map(text).collect();
            match read.entry(class.label) {
                // Of two layers of one name, the first with a feature in the class gives its details.
                std::collections::hash_map::Entry::Occupied(mut held) => {
                    let ClassRead { texts: first, differs, features } = held.get_mut();
                    *features += class.features;
                    for (i, differs) in differs.iter_mut().enumerate() {
                        *differs |= class.differs.get(i) == Some(&true) || first.get(i).map(|t| t.trim()) != texts.get(i).map(|t| t.trim());
                    }
                }
                std::collections::hash_map::Entry::Vacant(new) => {
                    _ = new.insert(ClassRead { texts, differs: class.differs, features: class.features })
                }
            }
        }
    }
    if classes.is_empty() {
        return Err(format!("'{name}' has no classes of features to read details for from its fields"));
    }
    // A class of one layer under the label of another's row of features in no class isn't told apart
    // from it, so it isn't read either.
    for (label, features) in &mut rest {
        classes.retain(|class| class != label);
        *features += read.remove(label).map_or(0, |class| class.features);
    }
    if read.is_empty() {
        return Err(format!("no class of '{name}' has a feature the map draws to read its details from"));
    }
    let mut details = serde_json::Map::new();
    let (mut found, mut without) = (vec![FieldRead::default(); fields.len()], Vec::new());
    for class in classes {
        let Some(ClassRead { texts, differs, .. }) = read.remove(&class) else {
            without.push(class);
            continue;
        };
        let mut detail = serde_json::Map::new();
        for (((part, most, _), found), (mut text, differs)) in fields.iter().zip(&mut found).zip(texts.into_iter().zip(differs)) {
            if differs {
                found.differ.push(class.clone());
            }
            if text.trim().is_empty() {
                text.clear();
                found.empty.push(class.clone());
            } else if let Some((end, _)) = text.char_indices().nth(*most) {
                text.truncate(end);
                found.cut.push(class.clone());
            }
            detail.insert((*part).into(), text.into());
        }
        details.insert(class, detail.into());
    }
    say_read(name, fields, &found, said);
    if !without.is_empty() {
        let keep = if without.len() == 1 { "keeps what it had" } else { "keep what they had" };
        said.push((
            None,
            format!(
                "'{name}': class details weren't read for {} without a feature the map draws, which {keep} ({})",
                counted(without.len(), "class", "classes"),
                some_of(&without)
            ),
        ));
    }
    for (label, features) in rest {
        let features = counted(features, "feature", "features");
        said.push((
            None,
            format!("'{name}': class details weren't read for the {features} under '{label}', as that row can hold several classes: give them by that label"),
        ));
    }
    Ok(Value::Object(details))
}

/// The classes whose value of a field was cut, was taken from a first feature the others differ
/// from, and was empty.
#[derive(Clone, Default)]
struct FieldRead {
    cut: Vec<String>,
    differ: Vec<String>,
    empty: Vec<String>,
}

/// Says what a read of `fields` cut, what it took from one of features that differ, both losses, and
/// what it found empty: `found`, in the order of `fields`.
fn say_read(name: &str, fields: &[PartField], found: &[FieldRead], said: &mut DetailsSaid) {
    let mut say = |of: fn(&FieldRead) -> &Vec<String>, text: &dyn Fn(&PartField, &str) -> String, code: Option<LossCode>, what: &str| {
        let some = fields.iter().zip(found).map(|(field, found)| (field, of(found))).filter(|(_, classes)| !classes.is_empty());
        let parts: Vec<String> = some
            .map(|(field, classes)| {
                format!("{}, from '{}' ({})", text(field, &counted(classes.len(), "class", "classes")), field.2, some_of(classes))
            })
            .collect();
        if !parts.is_empty() {
            said.push((code, format!("'{name}': {what}: {}", parts.join("; "))));
        }
    };
    say(
        |f| &f.cut,
        &|(part, most, _), classes| format!("the {part} of {classes} to {most} characters"),
        Some(LossCode::ChangedCut),
        "class details read from fields were cut",
    );
    say(
        |f| &f.differ,
        &|(part, ..), classes| format!("the {part} of {classes}"),
        Some(LossCode::ApproximatedFirstFeature),
        "class details were taken from the first feature of classes whose other features have different values",
    );
    say(
        |f| &f.empty,
        &|(part, ..), classes| format!("no {part} for {classes}"),
        None,
        "the first features of some classes have no value for their class details",
    );
}

fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The first of `classes`, quoted, and how many more there are.
fn some_of(classes: &[String]) -> String {
    let named = classes.iter().take(CLASSES_SAID).map(|c| format!("'{c}'")).collect::<Vec<_>>().join(", ");
    match classes.len().saturating_sub(CLASSES_SAID) {
        0 => named,
        more => format!("{named} and {more} more"),
    }
}

/// Says what [`read_class_details`] found, once the command it read for has changed the legend.
pub(in crate::cmd::layout) fn say_details_read(s: &mut Session, said: DetailsSaid) {
    for (loss, text) in said {
        match loss {
            Some(code) => s.notify_loss(code, text.into()),
            None => s.warn(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plan of a command that reads details from fields binds the layer it reads, without reading
    /// its features: a field it hasn't is the command's to refuse.
    #[test]
    fn a_plan_binds_the_layer_whose_fields_are_read() {
        let mut s = Session::new(crate::sample::world_project());
        s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
        s.run("layout.new", &json!({"name": "L", "template": "map"})).unwrap();
        let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id;
        let countries = (s.map().instance_id(), s.map().layer_by_name("Countries").unwrap().id);
        let input = crate::cmd::InputSource::input_context(&s);
        for field in ["name", "gone"] {
            let details = json!({"countries": {"title": field}});
            let update = update_inputs(&input, &json!({"element": legend, "classDetails": details})).unwrap();
            assert_eq!(update.layers, [countries]);
            let add = element_inputs(&input, &json!({"kind": "legend", "classDetails": details})).unwrap();
            assert_eq!(add.layers, [countries]);
        }
        let mixed = json!({"element": legend, "classDetails": {"Countries": {"title": "name", "Africa": null}}});
        assert!(update_inputs(&input, &mixed).is_err_and(|e| e.starts_with("classDetails is an object")));
    }
}
