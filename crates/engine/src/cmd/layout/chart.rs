//! Chart and scale bar options.

use super::*;

/// What a chart's options given for another element are told.
pub(in crate::cmd::layout) const ONLY_CHART_OPTIONS: &str = "only charts take a label, group, statistic, order, bars, other, stack, field2, values, decimals, \
     barColor, classes, labelAlign, mirror, max, hideLabels, barOutline, form, percent, endColors or endNames";

/// The keys only a chart takes: what it draws, then how it draws it.
pub(in crate::cmd::layout) const CHART_DATA_KEYS: [&str; 8] = ["label", "group", "statistic", "order", "bars", "other", "stack", "field2"];
/// What a chart is given that changes the room its title and key leave its bars, beside its size.
pub(in crate::cmd::layout) const CHART_ROOM_KEYS: [&str; 7] =
    ["orientation", "title", "values", "decimals", "hideLabels", "percent", "endNames"];
/// How a chart draws, but for its `min`, which a profile takes too, as its own: a new element's
/// kind and [`chart_update`] tell them apart.
pub(in crate::cmd::layout) const CHART_LOOK_KEYS: [&str; 13] = [
    "values",
    "decimals",
    "barColor",
    "classes",
    "labelAlign",
    "mirror",
    "max",
    "hideLabels",
    "barOutline",
    "form",
    "percent",
    "endColors",
    "endNames",
];

pub(in crate::cmd::layout) fn gives_chart_options(p: &Value) -> bool {
    gives_chart_data(p) || CHART_LOOK_KEYS.iter().any(|k| gives(p, k))
}

/// Whether `p` gives an element that isn't a chart the options only a chart takes: a scale bar
/// and a colorbar (`decimals_too`) take `decimals` as their own, in the same shape.
pub(in crate::cmd::layout) fn gives_chart_options_to(p: &Value, decimals_too: bool) -> bool {
    gives_chart_data(p) || CHART_LOOK_KEYS.iter().any(|k| !(decimals_too && *k == "decimals") && gives(p, k))
}

/// Whether `p` tells a chart what to draw, which it says its losses of again.
pub(in crate::cmd::layout) fn gives_chart_data(p: &Value) -> bool {
    CHART_DATA_KEYS.iter().any(|k| gives(p, k))
}

/// Whether `p` changes a chart's look: with a colorbar's and a legend's `orientation` and
/// `title`, and `null` too, which gives a chart's title or bar colour its default again.
pub(in crate::cmd::layout) fn changes_chart_look(p: &Value) -> bool {
    ["orientation", "title", "min"].iter().chain(CHART_LOOK_KEYS.iter()).any(|k| p.get(*k).is_some())
}

/// What a scale bar's details given for another element are told.
pub(in crate::cmd::layout) const ONLY_SCALE_BAR_DETAILS: &str = "only scale bars take subdivisions, divisionsBeforeZero, labelPosition (a grid takes labelPosition too), unitLabel, unitLabelPosition or divisionValue";

/// The keys only a scale bar takes: its details beyond its units, divisions, style and colours,
/// and its `decimals`, which a chart takes too.
pub(in crate::cmd::layout) const SCALE_BAR_KEYS: [&str; 7] =
    ["subdivisions", "divisionsBeforeZero", "labelPosition", "unitLabel", "unitLabelPosition", "fit", "divisionValue"];

/// Whether `p` gives a detail only a scale bar takes: its `fit` aside, which a legend takes too, by
/// its own names ([`ONLY_FIT`]).
pub(in crate::cmd::layout) fn gives_scale_bar_details(p: &Value) -> bool {
    SCALE_BAR_KEYS.iter().filter(|k| **k != "fit").any(|k| gives(p, k))
}

/// A whole number from 0 to `hi` given as `k`, when it's given (and not null): an error when it's
/// not a number, not whole or out of range.
pub(in crate::cmd::layout) fn given_count(p: &Value, k: &str, hi: usize) -> Result<Option<usize>, String> {
    given_count_from(p, k, 0, hi)
}

/// [`given_count`] with a lowest count other than 0: one outside `lo..=hi` is refused, not held
/// to the nearest end.
pub(in crate::cmd::layout) fn given_count_from(p: &Value, k: &str, lo: usize, hi: usize) -> Result<Option<usize>, String> {
    let what = format!("a whole number from {lo} to {hi}");
    match given_num(p, k, &what)? {
        Some(n) if n >= lo as f64 && n.fract() == 0.0 && n <= hi as f64 => Ok(Some(n as usize)),
        Some(_) => Err(format!("{k} is {what}")),
        None => Ok(None),
    }
}

/// A scale bar's or colorbar's `"decimals"`, when given (and not null): `"auto"`, as none, or a
/// whole number from 0 to `most`, given as the counts are.
pub(in crate::cmd::layout) fn given_decimals(p: &Value, most: usize) -> Result<Option<Option<u8>>, String> {
    match p.get("decimals").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) if v.as_str().is_some_and(|t| t.trim().eq_ignore_ascii_case("auto")) => Ok(Some(None)),
        Some(_) => given_count(p, "decimals", most)
            .ok()
            .flatten()
            .and_then(|n| u8::try_from(n).ok())
            .map(|n| Some(Some(n)))
            .ok_or_else(|| format!("decimals is \"auto\" or a whole number from 0 to {most}")),
    }
}

/// The name given as `k`, when it's given (and not null): an error when it's not text. The caller
/// says which name it doesn't know, in its own words.
pub(in crate::cmd::layout) fn given_name<'a>(p: &'a Value, k: &str, names: &str) -> Result<Option<&'a str>, String> {
    match p.get(k).filter(|v| !v.is_null()) {
        Some(v) => v.as_str().map(Some).ok_or_else(|| format!("{k} is {names}")),
        None => Ok(None),
    }
}

/// The layer given as `layer` in `map`, by its name, its id or its id as text (#3509), when it's
/// given (and not null): an error when it's neither text nor a number.
pub(in crate::cmd::layout) fn given_layer_in<'a>(map: &'a rustgis_map::Map, p: &'a Value, names: &str) -> Result<Option<&'a str>, String> {
    match p.get("layer") {
        Some(Value::String(_) | Value::Number(_)) => crate::cmd::given_layer_name(map, p, "layer"),
        _ => given_name(p, "layer", names),
    }
}

/// A choice given as `k` by name, when it's given (and not null): an error when it isn't one of
/// `names`.
pub(in crate::cmd::layout) fn given_choice<T>(p: &Value, k: &str, from: fn(&str) -> Option<T>, names: &str) -> Result<Option<T>, String> {
    given_name(p, k, names)?.map(|v| from(v).ok_or_else(|| format!("{k} is {names}"))).transpose()
}

/// A chart's options beyond its layer and field ([`ElementKind::Chart`], #2487).
pub(in crate::cmd::layout) struct ChartOptions {
    pub(in crate::cmd::layout) label: Option<String>,
    pub(in crate::cmd::layout) group: Option<String>,
    pub(in crate::cmd::layout) statistic: StatKind,
    pub(in crate::cmd::layout) order: ChartOrder,
    pub(in crate::cmd::layout) bars: usize,
    pub(in crate::cmd::layout) other: bool,
    pub(in crate::cmd::layout) orientation: Orientation,
    pub(in crate::cmd::layout) values: bool,
    pub(in crate::cmd::layout) decimals: Option<u8>,
    pub(in crate::cmd::layout) title: Option<String>,
    pub(in crate::cmd::layout) bar_color: Option<Rgba>,
    pub(in crate::cmd::layout) label_align: TextAlign,
    pub(in crate::cmd::layout) classes: bool,
    pub(in crate::cmd::layout) stack: Option<String>,
    pub(in crate::cmd::layout) mirror: bool,
    pub(in crate::cmd::layout) max: Option<f64>,
    pub(in crate::cmd::layout) hide_labels: bool,
    pub(in crate::cmd::layout) bar_outline: Option<ChartOutline>,
    pub(in crate::cmd::layout) form: ChartForm,
    pub(in crate::cmd::layout) percent: bool,
    pub(in crate::cmd::layout) field2: Option<String>,
    pub(in crate::cmd::layout) end_colors: Option<[Rgba; 2]>,
    pub(in crate::cmd::layout) end_names: Option<[String; 2]>,
    pub(in crate::cmd::layout) min: Option<f64>,
    /// A range's `field2` is gone from its layer, so it is drawn as bars (#5314): set where its
    /// layer is read, never stored.
    pub(in crate::cmd::layout) field2_gone: bool,
}

impl Default for ChartOptions {
    fn default() -> Self {
        ChartOptions {
            label: None,
            group: None,
            statistic: StatKind::default(),
            order: ChartOrder::default(),
            bars: CHART_BARS,
            other: false,
            orientation: Orientation::default(),
            values: false,
            decimals: None,
            title: None,
            bar_color: None,
            label_align: TextAlign::Left,
            classes: false,
            stack: None,
            mirror: false,
            max: None,
            hide_labels: false,
            bar_outline: None,
            form: ChartForm::Bars,
            percent: false,
            field2: None,
            end_colors: None,
            end_names: None,
            min: None,
            field2_gone: false,
        }
    }
}

/// The chart options `p` gives over `base`, for a chart of `ds`: a label, group or stack field the
/// layer has (named as the layer names it; "" for none), a statistic, an order, a number of bars
/// and whether the rest go in an Other bar. Each one that isn't valid is refused, not dropped;
/// whether the chart can stack is [`stack_or_refuse`]'s.
pub(in crate::cmd::layout) fn chart_options(p: &Value, base: ChartOptions, ds: &rustgis_data::Dataset) -> Result<ChartOptions, String> {
    let field = |key: &str, what: &str| -> Result<Option<Option<String>>, String> {
        match p.get(key).filter(|v| !v.is_null()) {
            None => Ok(None),
            Some(v) => match v.as_str().map(str::trim) {
                Some("") => Ok(Some(None)),
                Some(n) => ds
                    .field_index(n)
                    .and_then(|i| ds.fields.get(i))
                    .map(|f| Some(Some(f.name.clone())))
                    .ok_or_else(|| format!("the layer has no field '{n}' to {what}")),
                None => Err(format!("{key} is a field's name, or \"\" for none")),
            },
        }
    };
    let label = field("label", "label the bars with")?.unwrap_or(base.label);
    let group = field("group", "group by")?.unwrap_or(base.group);
    let stack = field("stack", "stack by")?.unwrap_or(base.stack);
    // A range's second field (#5314) is a number, as its first is.
    let field2 = field("field2", "draw each row to")?.unwrap_or(base.field2);
    if let Some(f2) = field2.as_deref().filter(|_| gives(p, "field2"))
        && ds.field_index(f2).and_then(|i| ds.fields.get(i)).is_some_and(|f| !f.ty.is_numeric())
    {
        return Err(format!("'{f2}' isn't a numeric field: a range draws each row to a number (field2)"));
    }
    let statistic = match p.get("statistic").filter(|v| !v.is_null()) {
        None => base.statistic,
        Some(v) => v.as_str().and_then(StatKind::from_code).ok_or("statistic is count, sum, mean, min or max")?,
    };
    let order = match p.get("order").filter(|v| !v.is_null()) {
        None => base.order,
        Some(v) => v.as_str().and_then(ChartOrder::from_code).ok_or("order is descending, ascending, category, layer or difference")?,
    };
    let bars = match p.get("bars").filter(|v| !v.is_null()) {
        None => base.bars,
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=MAX_CHART_BARS as u64).contains(n))
            .map(|n| n as usize)
            .ok_or_else(|| format!("bars is a whole number from 1 to {MAX_CHART_BARS}"))?,
    };
    let other = match p.get("other").filter(|v| !v.is_null()) {
        None => base.other,
        Some(v) => crate::cmd::bool_value(v).ok_or("other must be true or false")?,
    };
    chart_look_options(p, ChartOptions { label, group, statistic, order, bars, other, stack, field2, ..base })
}

/// The look options `p` gives a chart over `base` (#2487): none reads its layer, so a chart
/// whose layer is gone still takes them. Each one that isn't valid is refused, not dropped.
pub(in crate::cmd::layout) fn chart_look_options(p: &Value, base: ChartOptions) -> Result<ChartOptions, String> {
    let orientation = orientation(p)?.unwrap_or(base.orientation);
    let values = match p.get("values").filter(|v| !v.is_null()) {
        None => base.values,
        Some(v) => crate::cmd::bool_value(v).ok_or("values must be true or false")?,
    };
    let decimals = match p.get("decimals").filter(|v| !v.is_null()) {
        None => base.decimals,
        Some(v) if v.as_str().is_some_and(|t| t.trim().eq_ignore_ascii_case("auto")) => None,
        Some(v) => Some(
            v.as_u64()
                .filter(|n| *n <= MAX_CHART_DECIMALS as u64)
                .map(|n| n as u8)
                .ok_or_else(|| format!("decimals is \"auto\" or a whole number from 0 to {MAX_CHART_DECIMALS}"))?,
        ),
    };
    // Null gives it back the title it is given, as it gives the bars their default colour.
    let title = match p.get("title") {
        None => base.title,
        Some(Value::Null) => None,
        Some(v) => Some(crate::cmd::within(
            "title",
            "a chart's title",
            v.as_str().ok_or("a chart's title is a text, \"\" for none, or null for the title it is given")?,
            rustgis_map::layout::MAX_TITLE_CHARS,
        )?),
    };
    let bar_color = match p.get("barColor") {
        None => base.bar_color,
        Some(Value::Null) => None,
        Some(_) => Some(color(p, "barColor", CHART_BAR)?),
    };
    // Columns centre their labels whatever it says, so a centre has nothing to set.
    let label_align = match p.get("labelAlign").filter(|v| !v.is_null()) {
        None => base.label_align,
        Some(v) => v.as_str().and_then(TextAlign::from_name).filter(|a| *a != TextAlign::Center).ok_or("labelAlign is left or right")?,
    };
    // Coloured by classes, it reads its layer's colours when drawn, not now.
    let classes = match p.get("classes").filter(|v| !v.is_null()) {
        None => base.classes,
        Some(v) => crate::cmd::bool_value(v).ok_or("classes must be true or false")?,
    };
    // Facing another chart (#2487 part 4): mirrored, on a fixed maximum, its labels hidden.
    let mirror = match p.get("mirror").filter(|v| !v.is_null()) {
        None => base.mirror,
        Some(v) => crate::cmd::bool_value(v).ok_or("mirror must be true or false")?,
    };
    // The shape it draws its bars' values as (#2860); whether it can take it is [`form_or_refuse`]'s.
    let form = given_choice(p, "form", ChartForm::from_code, "\"bars\", \"treemap\" or \"range\"")?.unwrap_or(base.form);
    // Null or "auto" gives it back its bars' own; a maximum not above 0 has no bars' room to end,
    // but a range's scale (#5314) runs between any two numbers.
    let auto = |v: &Value| v.is_null() || v.as_str().is_some_and(|t| t.trim().eq_ignore_ascii_case("auto"));
    let max = match p.get("max") {
        None => base.max,
        Some(v) if auto(v) => None,
        Some(v) if form == ChartForm::Range => {
            Some(v.as_f64().ok_or("max is a number, or \"auto\" (or null) for the range's largest value")?)
        }
        Some(v) => Some(
            v.as_f64()
                .and_then(|m| rustgis_map::layout::chart_max(Some(m)))
                .ok_or("max is a number above 0, or \"auto\" (or null) for its bars' own (any number for a range)")?,
        ),
    };
    let min = match p.get("min") {
        None => base.min,
        Some(v) if auto(v) => None,
        Some(v) => Some(v.as_f64().ok_or("min is a number, or \"auto\" (or null) for the range's smallest value, rounded down")?),
    };
    if let (Some(a), Some(b)) = (min, max)
        && a >= b
        && form == ChartForm::Range
        && ["min", "max", "form"].iter().any(|k| gives(p, k))
    {
        return Err(format!("a range's min is below its max: {a} isn't below {b}"));
    }
    let hide_labels = match p.get("hideLabels").filter(|v| !v.is_null()) {
        None => base.hide_labels,
        Some(v) => crate::cmd::bool_value(v).ok_or("hideLabels must be true or false")?,
    };
    // A line round each bar (#2487 part 4b): the keys not given keep the outline's, or the one it
    // is first given; a width of 0, or null, none.
    let bar_outline = match p.get("barOutline") {
        None => base.bar_outline,
        Some(Value::Null) => None,
        Some(v @ Value::Object(_)) => {
            let current = base.bar_outline.unwrap_or(CHART_OUTLINE);
            let (color, width) = outline_style(v, (current.color, current.width), (0.0, MAX_CHART_OUTLINE_WIDTH))?;
            Some(ChartOutline { color, width }).filter(|o| o.width > 0.0)
        }
        Some(_) => return Err("barOutline is an object of color and width (points, 0 for none), or null for none".into()),
    };
    // A range's two end colours (#5314); null gives it back its own.
    let end_colors = match p.get("endColors") {
        None => base.end_colors,
        Some(Value::Null) => None,
        Some(v) => {
            let bad = "endColors is two colours, [\"#RRGGBB\" or \"#RRGGBBAA\", …], or null for a range's own";
            let colour = |c: &Value| c.as_str().and_then(Rgba::from_hex).ok_or(bad);
            match v.as_array().map(Vec::as_slice) {
                Some([a, b]) => Some([colour(a)?, colour(b)?]),
                _ => return Err(bad.into()),
            }
        }
    };
    // The names its key gives them; a blank one, or null, its field's.
    let end_names = match p.get("endNames") {
        None => base.end_names,
        Some(Value::Null) => None,
        Some(v) => {
            let bad = "endNames is two texts, [first, second], \"\" for a field's own name, or null for both fields'";
            let name = |n: &Value| {
                let n = n.as_str().ok_or(bad)?.trim();
                crate::cmd::within("endNames", "the name of a range's end", n, rustgis_map::layout::MAX_END_NAME_CHARS)
            };
            match v.as_array().map(Vec::as_slice) {
                Some([a, b]) => Some([name(a)?, name(b)?]).filter(|n| n.iter().any(|n| !n.is_empty())),
                _ => return Err(bad.into()),
            }
        }
    };
    // Its values written as shares of the whole (#2860 part 2); which forms read it is
    // [`unread_by_form`]'s to say.
    let percent = match p.get("percent").filter(|v| !v.is_null()) {
        None => base.percent,
        Some(v) => crate::cmd::bool_value(v).ok_or("percent must be true or false")?,
    };
    Ok(ChartOptions {
        orientation,
        values,
        decimals,
        title,
        bar_color,
        label_align,
        classes,
        mirror,
        max,
        hide_labels,
        bar_outline,
        form,
        percent,
        end_colors,
        end_names,
        min,
        ..base
    })
}

/// Lets go of a maximum not above 0 that only a range draws to, when the chart is no longer one and
/// its second field is taken away (#5314): bars have no room that ends there, and a file read again wouldn't keep it. Said.
fn max_or_let_go(o: &mut ChartOptions) -> Option<String> {
    let max = o.max.filter(|m| o.form != ChartForm::Range && o.field2.is_none() && *m <= 0.0)?;
    o.max = None;
    Some(format!("the chart no longer ends at its maximum of {max}: only a range's scale ends at one not above 0"))
}

/// A stack field a chart of `o` can't draw ([`rustgis_map::layout::chart_stack_refusal`], #2487
/// part 3b): refused when `p` gives it, let go when it is kept from before and `p` changes what it
/// needs, which is returned to be said.
pub(in crate::cmd::layout) fn stack_or_refuse(p: &Value, o: &mut ChartOptions) -> Result<Option<String>, String> {
    let Some(st) = o.stack.as_deref() else { return Ok(None) };
    let Some(why) = rustgis_map::layout::chart_stack_refusal(o.group.as_deref(), o.statistic, st) else { return Ok(None) };
    if gives(p, "stack") {
        return Err(format!("the chart can't stack by '{st}': {why} (it stacks grouped by another field, summing or counting)"));
    }
    let said = format!("the chart no longer stacks by '{st}': {why}");
    o.stack = None;
    Ok(Some(said))
}

/// A form a chart of `o` can't be drawn in ([`rustgis_map::layout::chart_form_refusal`], #2860):
/// refused when `p` gives it, drawn as bars again when it is kept from before and `p` changes what
/// it needs (a mean, least or greatest of grouped bars), which is returned to be said. One kept
/// from before that it already couldn't take (`drawn`: false, from a hand-edited file) is left as
/// stored, drawn as bars as before: its chart's notices say so.
pub(in crate::cmd::layout) fn form_or_refuse(p: &Value, o: &mut ChartOptions, drawn: bool) -> Result<Option<String>, String> {
    let Some(why) = refusal(o) else { return Ok(None) };
    let form = o.form.code();
    if !gives(p, "form") && !drawn {
        return Ok(None);
    }
    if gives(p, "form") {
        let takes = match o.form {
            ChartForm::Range => {
                "it takes a field2 to draw each row to, and grouped, a sum, mean, least or greatest of both; or a group alone, \
                 drawing its least and greatest value"
            }
            _ => "it takes a bar per feature, or grouped bars summing or counting",
        };
        return Err(format!("the chart can't be drawn as a {form}: {why} ({takes})"));
    }
    o.form = ChartForm::Bars;
    Ok(Some(format!("the chart is drawn as bars again, no longer as a {form}: {why}")))
}

/// Whether a chart of `o` draws each group's least and greatest value
/// ([`rustgis_map::layout::chart_spans_groups`], #5314).
fn spans_groups(o: &ChartOptions) -> bool {
    rustgis_map::layout::chart_spans_groups(o.form, o.group.as_deref(), o.field2.as_deref())
}

/// What [`rustgis_map::layout::chart_form_refusal`] says of a chart of `o`.
fn refusal(o: &ChartOptions) -> Option<&'static str> {
    rustgis_map::layout::chart_form_refusal(o.form, o.group.as_deref(), o.statistic, o.field2.as_deref())
}

/// What a chart of `o` says of the keys `p` gives that its form doesn't read: a treemap has no
/// order but the largest first, no orientation, mirror, maximum or stack, and its names are in its
/// boxes (#2860); a range has no Other row, mirror, stack, colours by classes or outline (#5314).
/// They are kept, for its bars; a range's own keys are kept for a range. None for bars given none of
/// those, nor for a stored form it can't take or a range whose field2 is gone, which are drawn as
/// bars and read them.
pub(in crate::cmd::layout) fn unread_by_form(p: &Value, o: &ChartOptions) -> Option<String> {
    let drawn = if refusal(o).is_some() || o.field2_gone { ChartForm::Bars } else { o.form };
    // Shares of the whole are written only on parts of a whole, and only with values on (#2860 part 2).
    let percent = o.percent && gives(p, "percent");
    let mut said = Vec::new();
    let unread: Vec<&str> = drawn.unread_keys().iter().copied().filter(|k| gives(p, k)).collect();
    if !unread.is_empty() {
        said.push(format!("a {} doesn't read {}: kept for when the chart is drawn as bars", drawn.code(), unread.join(", ")));
    }
    // Only those it keeps: `"field2": ""` and `"endColors": null` take them away.
    let kept = [
        ("field2", o.field2.is_some()),
        ("endColors", o.end_colors.is_some()),
        ("endNames", o.end_names.is_some()),
        ("min", o.min.is_some()),
    ];
    let own: Vec<&str> = kept.iter().filter(|(k, set)| *set && drawn != ChartForm::Range && gives(p, k)).map(|(k, _)| *k).collect();
    if !own.is_empty() {
        said.push(format!("only a range reads {}: kept for when the chart is drawn as one", own.join(", ")));
    }
    if o.order == ChartOrder::Difference && drawn == ChartForm::Bars && gives(p, "order") {
        said.push(
            "only a range orders by difference: bars go largest first, and the order is kept for when the chart is drawn as one".into(),
        );
    }
    if spans_groups(o) && gives(p, "statistic") {
        said.push("a range with no field2 draws each group's least and greatest value: its statistic is kept for when it has one".into());
    }
    if percent && !drawn.is_whole() {
        said.push(format!(
            "{} don't write their values as shares: percent is kept for when the chart is drawn as a treemap",
            if drawn == ChartForm::Range { "a range's rows" } else { "bars" }
        ));
    } else if percent && !o.values {
        said.push("percent writes the values as shares only with values on: kept for when it has them".to_string());
    }
    (!said.is_empty()).then(|| said.join("; "))
}

/// What a chart drawn in `form` draws a bar's value as, in its notices.
fn form_shape(form: ChartForm) -> &'static str {
    match form {
        ChartForm::Bars => "bar",
        ChartForm::Treemap => "box",
        ChartForm::Range => "row",
    }
}

/// Whether a chart of these options charts `field`: a number, or any field when it groups and
/// counts, which reads none (ungrouped, its statistic isn't read, nor by a range of each group's
/// least and greatest value).
pub(in crate::cmd::layout) fn chart_takes(field: &rustgis_data::Field, o: &ChartOptions) -> bool {
    field.ty.is_numeric() || o.group.is_some() && o.statistic == StatKind::Count && !spans_groups(o)
}

/// Refuses a chart field that [`chart_takes`] doesn't.
pub(in crate::cmd::layout) fn chart_measures(field: &rustgis_data::Field, o: &ChartOptions) -> Result<(), String> {
    if chart_takes(field, o) {
        return Ok(());
    }
    Err(format!("'{}' isn't a numeric field: a chart measures a number, unless it groups and counts", field.name))
}

/// The features of `layer` in the map of the frame `frame`, as a chart on it draws them.
pub(in crate::cmd::layout) fn frame_dataset<'a>(s: &'a Session, l: &Layout, frame: u32, layer: &str) -> Option<&'a rustgis_data::Dataset> {
    frame_layer(s, l, frame, layer).map(|l| &l.dataset)
}

/// The layer `layer` in the map of the frame `frame`, with its symbology for a chart coloured by it.
pub(in crate::cmd::layout) fn frame_layer<'a>(s: &'a Session, l: &Layout, frame: u32, layer: &str) -> Option<&'a rustgis_map::Layer> {
    let Some(ElementKind::MapFrame { map, .. }) = l.element(frame).map(|e| &e.kind) else { return None };
    s.project.maps.iter().find(|m| m.is_called(map))?.layer_by_name(layer)
}

pub(in crate::cmd::layout) fn is_chart(s: &Session, li: usize, id: u32) -> bool {
    matches!(s.project.layouts.get(li).and_then(|l| l.element(id)).map(|e| &e.kind), Some(ElementKind::Chart { .. }))
}

/// Whether `p` gives a range (#5314) an end of its scale, a number or `null` (which [`gives`] leaves
/// out): with `null` the other one, alone now, may be past its values.
pub(in crate::cmd::layout) fn range_limit_let_go(s: &Session, li: usize, id: u32, p: &Value) -> bool {
    let form = s.project.layouts.get(li).and_then(|l| l.element(id)).and_then(|e| e.kind.chart_form());
    form == Some(ChartForm::Range) && ["min", "max"].iter().any(|k| p.get(*k).is_some())
}

/// A chart's options after `layout.update`, the field it now measures when it changes, and what it
/// says.
pub(in crate::cmd::layout) type ChartChange = (ChartOptions, Option<String>, Vec<String>);

/// A chart's options after `layout.update` (`p`) with the layer and field it will chart
/// (`checked`, from [`checked_update`]), and what it says of the label or group it loses on a
/// new layer without them; `None` when `p` changes neither. A field `p` doesn't name that the
/// chart no longer measures (ungrouped, or no longer counting) gives way to the layer's first
/// numeric field, which is said and returned. Look options alone read nothing of its layer.
/// Chart options given for another element are refused.
pub(in crate::cmd::layout) fn chart_update(
    s: &Session,
    p: &Value,
    li: usize,
    id: u32,
    checked: Option<&(String, Option<String>)>,
) -> Result<Option<ChartChange>, String> {
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    let e = l.element(id).ok_or_else(|| format!("no element {id}"))?;
    let ElementKind::Chart {
        frame,
        layer,
        field,
        label,
        group,
        statistic,
        order,
        bars,
        other,
        orientation,
        values,
        decimals,
        title,
        bar_color,
        label_align,
        classes,
        stack,
        mirror,
        max,
        hide_labels,
        bar_outline,
        form,
        percent,
        field2,
        end_colors,
        end_names,
        min,
        ..
    } = &e.kind
    else {
        let decimals_too = matches!(e.kind, ElementKind::ScaleBar { .. } | ElementKind::Colorbar { .. });
        return if gives_chart_options_to(p, decimals_too) { Err(ONLY_CHART_OPTIONS.into()) } else { Ok(None) };
    };
    if checked.is_none() && !gives_chart_options(p) && !changes_chart_look(p) {
        return Ok(None);
    }
    let look = ChartOptions {
        label: label.clone(),
        group: group.clone(),
        statistic: *statistic,
        order: *order,
        bars: *bars,
        other: *other,
        orientation: *orientation,
        values: *values,
        decimals: *decimals,
        title: title.clone(),
        bar_color: *bar_color,
        label_align: *label_align,
        classes: *classes,
        stack: stack.clone(),
        mirror: *mirror,
        max: *max,
        hide_labels: *hide_labels,
        bar_outline: *bar_outline,
        form: *form,
        percent: *percent,
        field2: field2.clone(),
        end_colors: *end_colors,
        end_names: end_names.clone(),
        min: *min,
        field2_gone: false,
    };
    // Whether its stored form is drawn now: one that isn't (a hand-edited file) is left as it is.
    let drawn = refusal(&look).is_none();
    // Told only how to draw, it reads its layer only to see whether a range's second field is
    // still there (a layer that is gone counts as having it).
    if checked.is_none() && !gives_chart_data(p) {
        let mut o = chart_look_options(p, look)?;
        // What it doesn't read is said for the form it is drawn in: bars, its field2 gone (#5314).
        let ds = frame_dataset(s, l, *frame, layer);
        // A blank one (from a hand-edited file) is as none.
        let second = o.field2.as_deref().filter(|f| !f.trim().is_empty());
        o.field2_gone = o.form == ChartForm::Range && second.is_some_and(|f| ds.is_some_and(|ds| ds.field_index(f).is_none()));
        let mut said: Vec<String> = form_or_refuse(p, &mut o, drawn)?.into_iter().collect();
        said.extend(max_or_let_go(&mut o));
        // A chart counting a field of texts made a range of its least and greatest (#5314) needs numbers.
        if gives(p, "form")
            && let Some(f) = ds.and_then(|ds| ds.fields.get(ds.field_index(field)?))
        {
            chart_measures(f, &o)?;
        }
        return Ok(Some((o, None, said)));
    }
    let stored = field.as_str();
    let (layer, field) = match checked {
        Some((name, f)) => (name.as_str(), f.as_deref().unwrap_or(stored)),
        None => (layer.as_str(), stored),
    };
    let ds = frame_dataset(s, l, *frame, layer).ok_or_else(|| format!("no feature layer '{layer}' in the frame's map"))?;
    // On a new layer, a label, group, stack or second field it hasn't is let go, and said; so is a
    // second field that isn't a number there (#5314).
    let mut said = Vec::new();
    let mut keep = |name: &Option<String>, what: &str, number: bool| {
        let n = name.as_deref()?;
        let f = ds.field_index(n).and_then(|i| ds.fields.get(i));
        let kept = f.filter(|f| !number || f.ty.is_numeric()).map(|f| f.name.clone());
        if kept.is_none() {
            let has = if f.is_some() { "a field" } else { "no field" };
            said.push(format!(
                "{layer} has {has} '{n}'{}: the chart no longer {what}",
                if f.is_some() { " that isn't a number" } else { "" }
            ));
        }
        kept
    };
    // A label, group, stack or second field the update itself sets or takes away isn't said to be lost.
    let base = ChartOptions {
        label: if gives(p, "label") { None } else { keep(label, "labels its bars with it", false) },
        group: if gives(p, "group") { None } else { keep(group, "groups by it", false) },
        stack: if gives(p, "stack") { None } else { keep(stack, "stacks by it", false) },
        field2: if gives(p, "field2") { None } else { keep(field2, "draws its rows to it", true) },
        ..look
    };
    let mut o = chart_options(p, base, ds)?;
    said.extend(stack_or_refuse(p, &mut o)?);
    said.extend(form_or_refuse(p, &mut o, drawn)?);
    said.extend(max_or_let_go(&mut o));
    let f = ds.field_index(field).and_then(|i| ds.fields.get(i)).ok_or_else(|| format!("no field '{field}' in {layer}"))?;
    if gives(p, "field") || chart_takes(f, &o) {
        chart_measures(f, &o)?;
        // A field picked for it (on a new layer without one it can measure) is said too.
        if !gives(p, "field") && field != stored {
            said.push(format!("{layer} has no field '{stored}' the chart can measure: it now measures {field}"));
        }
        return Ok(Some((o, None, said)));
    }
    let to = ds.fields.iter().find(|f| f.ty.is_numeric()).ok_or_else(|| {
        format!("'{field}' isn't a numeric field and {layer} has none: a chart measures a number, unless it groups and counts")
    })?;
    said.push(format!("'{field}' isn't a number: the chart now measures {}", to.name));
    Ok(Some((o, Some(to.name.clone()), said)))
}

/// Says [`chart_notices`] of the chart `id` of layout `li`: what it leaves out of what it is told to
/// draw (an existing loss made said) and whether its box is too small for it. It reads the chart's
/// layer, its definition query over every feature and then the features it keeps, on the command's
/// thread, as drawing the chart does on every draw of the page: run when a chart is added, told what to
/// draw or coloured by classes; resized or restyled, it reads them too, for [`say_chart_crowded`] to
/// say the last alone: whether the box is too small depends on the bars, and the Layout view reads them
/// on this thread as well when it draws the edited page. An export says [`chart_notices`] of what its
/// pages drew.
pub(in crate::cmd::layout) fn say_chart_losses(s: &mut Session, li: usize, id: u32) {
    say_chart(s, li, id, false);
}

/// [`say_chart_losses`]' warning of a chart whose box is too small for it, alone.
pub(in crate::cmd::layout) fn say_chart_crowded(s: &mut Session, li: usize, id: u32) {
    say_chart(s, li, id, true);
}

/// [`say_chart_losses`], or `crowded_only` [`say_chart_crowded`].
fn say_chart(s: &mut Session, li: usize, id: u32, crowded_only: bool) {
    let said = {
        let Some(l) = s.project.layouts.get(li) else { return };
        let Some(e) = l.element(id) else { return };
        let ElementKind::Chart { frame, layer, .. } = &e.kind else { return };
        // Read as the page draws it: at the frame's scale and on the series page shown.
        let (m, env) = match rustgis_render::layout::frame_page_env(l, &s.project.maps, *frame) {
            Ok(Some(frame)) => frame,
            Ok(None) => return,
            Err(error) => {
                s.warn(error);
                return;
            }
        };
        let Some(data) = m.layer_by_name(layer).and_then(|fl| e.kind.chart_data_of(fl, &env)) else { return };
        chart_notices(e, &data, crowded_only)
    };
    for note in said {
        say_chart_note(s, note);
    }
}

/// A chart's notice, and the code of the loss it says, if it says one (#2860).
pub(in crate::cmd) type ChartNote = (String, Option<rustgis_data::loss::LossCode>);

/// Says a chart's notice: a loss with its code, so `--strict`, Python and MCP see it, else a warning.
pub(in crate::cmd) fn say_chart_note(s: &mut Session, (text, code): ChartNote) {
    match code {
        Some(code) => s.notify_loss(code, text.into()),
        None => s.warn(text),
    }
}

/// Said of a chart whose bars, or the room they run in, come under a point.
const THIN: &str = "the chart is too small for its bars: some draw under 1 pt until its box is larger";

/// The notices of the chart element `e` drawing `data`; `crowded_only`, that its box is too small
/// for it alone. None of an element that isn't a chart.
pub(in crate::cmd::layout) fn chart_notices(
    e: &rustgis_map::layout::Element,
    data: &rustgis_map::layout::ChartData,
    crowded_only: bool,
) -> Vec<ChartNote> {
    use rustgis_data::loss::LossCode;
    use rustgis_render::layout::Crowded;
    let ElementKind::Chart { layer, field, .. } = &e.kind else { return Vec::new() };
    let mut said: Vec<ChartNote> = if crowded_only { Vec::new() } else { chart_losses(&e.kind, data, layer, field) };
    // Refused for its tally (#4191): it draws as a placeholder, and no bar is there to be crowded.
    if data.too_many_values {
        return said;
    }
    let kind = &e.kind;
    // Drawn as parts of a whole (#2860), a bar of zero or below has no shape.
    let form = kind.chart_drawn_form(data).unwrap_or_default();
    let no_area = if form.is_whole() { data.without_area() } else { 0 };
    if no_area > 0 && !crowded_only {
        let (plural, its, gets, is) = if no_area == 1 { ("", "its", "gets", "is") } else { ("s", "their", "get", "are") };
        let mut text = format!(
            "{no_area} bar{plural} of the chart {gets} no {}: {its} value{plural} {is} zero or below, with no area",
            form_shape(form)
        );
        // Gathered in Other, they leave their values below zero out of its figure (#2860 part 2).
        let below = data.gathered_below_zero;
        if below < 0.0 && data.gathered_negative > 0 {
            let n = data.gathered_negative;
            // Written as a value is, or with an exponent when that would round it to 0.
            let amount = rustgis_map::layout::chart_value_text(below, None);
            let amount = if amount.bytes().any(|b| (b'1'..=b'9').contains(&b)) { amount } else { format!("{below:.3e}") };
            text.push_str(&format!(
                "; {n} of them, gathered in its Other {} below zero, leave{} {amount} out of it, which adds only the values above zero",
                form_shape(form),
                if n == 1 { "s" } else { "" },
            ));
        }
        said.push((text, Some(LossCode::DroppedChartShape)));
    }
    if let Some(why) = rustgis_render::layout::chart_crowded(data, &e.kind.chart_drawn_look(data).unwrap_or_default(), e.w, e.h) {
        let text = match why {
            Crowded::Head => {
                "the chart's title and key leave its bars no room: it draws as a placeholder until its box is taller".to_string()
            }
            Crowded::Columns => {
                "the chart's labels and values leave its columns no height: it draws as a placeholder until its box is taller".to_string()
            }
            Crowded::Thin => THIN.to_string(),
            Crowded::RangeRoom => "the chart's title, key, labels, values and marks leave its rows no room: it draws as a placeholder \
                 until its box is larger"
                .to_string(),
            // A range's name cut short in its key is a loss, as a treemap's is.
            Crowded::RangeKey { cut, thin } => {
                let (names, are) = if cut == 1 { ("1 name", "is") } else { ("2 names", "are") };
                let text = format!(
                    "{names} of the chart's key {are} cut short with \"…\" to its width, until the chart is wider or the names shorter"
                );
                said.push((text, Some(LossCode::DroppedChartShape)));
                if !thin {
                    return one_per_code(said);
                }
                THIN.to_string()
            }
            Crowded::TreemapHead => {
                "the chart's title leaves its boxes no room: it draws as a placeholder until its box is taller".to_string()
            }
            Crowded::TreemapKey => "the chart's key, which names its boxes too small for their text, leaves its boxes no room: \
                 it draws as a placeholder until its box is larger"
                .to_string(),
            // A treemap's key lines cut short, and its boxes under a point across, are losses; a box
            // too small for its text is named in the key, which loses nothing.
            Crowded::Boxes { cut, thin } => {
                let code = Some(LossCode::DroppedChartShape);
                if cut > 0 {
                    let (lines, are) = if cut == 1 { ("1 line".to_string(), "is") } else { (format!("{cut} lines"), "are") };
                    said.push((
                        format!("{lines} of the chart's key {are} cut short with \"…\" to its width, until the chart is wider or the names shorter"),
                        code,
                    ));
                }
                if thin > 0 {
                    let (boxes, are) = if thin == 1 { ("1 box".to_string(), "is") } else { (format!("{thin} boxes"), "are") };
                    said.push((
                        format!(
                            "{boxes} of the chart {are} drawn under 1 pt across, not to {} share, until the chart is larger",
                            if thin == 1 { "its" } else { "their" }
                        ),
                        code,
                    ));
                }
                return one_per_code(said);
            }
        };
        // A treemap drawn as its placeholder draws none of its values: a loss; bars' placeholders
        // keep their plain warning, as before.
        let code = matches!(why, Crowded::TreemapHead | Crowded::TreemapKey | Crowded::RangeRoom).then_some(LossCode::DroppedChartShape);
        said.push((text, code));
    }
    one_per_code(said)
}

/// A chart's notes with those of each loss code joined in one, where the first of them was, so a
/// chart says each kind of loss once, with each of its counts (#2860).
pub(in crate::cmd::layout) fn one_per_code(said: Vec<ChartNote>) -> Vec<ChartNote> {
    let mut out: Vec<ChartNote> = Vec::with_capacity(said.len());
    for (text, code) in said {
        match out.iter_mut().find(|(_, c)| code.is_some() && *c == code) {
            Some((joined, _)) => {
                joined.push_str("; ");
                joined.push_str(&text);
            }
            None => out.push((text, code)),
        }
    }
    out
}

/// What a range (#5314) drawing `data` says of the ends its scale is given: one it doesn't take, and
/// the rows that run past one it does, a loss, as they stop there. Read as the drawing reads them
/// ([`rustgis_map::layout::range_limits`]).
fn range_limit_notes(data: &rustgis_map::layout::ChartData, min: Option<f64>, max: Option<f64>) -> Vec<ChartNote> {
    let (lo, hi) = data.range_span();
    if !(lo.is_finite() && hi.is_finite()) {
        return Vec::new();
    }
    let text = |v: f64| rustgis_map::layout::chart_value_text(v, None);
    if let (Some(min), Some(max)) = (min, max)
        && min >= max
    {
        let (min, max) = (text(min), text(max));
        return vec![(format!("the chart's minimum of {min} isn't below its maximum of {max}: its scale runs over its rows' own"), None)];
    }
    let (start, end) = rustgis_map::layout::range_limits(lo, hi, min, max);
    let mut said = Vec::new();
    for (what, given, taken, side, of, own, scale) in [
        ("minimum", min, start, "below its largest", hi, "starts", "start"),
        ("maximum", max, end, "above its smallest", lo, "ends", "end"),
    ] {
        let Some(limit) = given else { continue };
        let past = |v: f64| if scale == "start" { v < limit } else { v > limit };
        let n = data.bars.iter().zip(&data.ends).filter(|((a, _), b)| past(*a) || past(**b)).count();
        if taken.is_none() {
            let (limit, of) = (text(limit), text(of));
            said.push((format!("the chart's {what} of {limit} isn't {side} value, {of}: its scale {own} at its rows' own"), None));
        } else if n > 0 {
            let (plural, run) = if n == 1 { ("", "runs") } else { ("s", "run") };
            let note = format!("{n} row{plural} of the chart {run} past its {what} of {}: drawn to the {scale} of its scale", text(limit));
            said.push((note, Some(rustgis_data::loss::LossCode::DroppedChartShape)));
        }
    }
    said
}

/// What [`say_chart_losses`] says of the chart `kind` of `layer` and `field`, drawing `data`.
pub(in crate::cmd::layout) fn chart_losses(
    kind: &ElementKind,
    data: &rustgis_map::layout::ChartData,
    layer: &str,
    field: &str,
) -> Vec<ChartNote> {
    use rustgis_data::loss::LossCode;
    // Losses carry their code, so `--strict`, Python and MCP see them.
    let mut said = Vec::new();
    // No bars were read: nothing else of the chart is true to say.
    if data.too_many_values {
        return vec![(
            format!("the chart is not drawn: its group or stack field {}", rustgis_map::layout::TOO_MANY_VALUES),
            Some(LossCode::DroppedFeature),
        )];
    }
    // Drawn as a range (#5314), its rows and their second field; one whose second field is gone
    // from its layer is drawn as bars, and said.
    let drawn = kind.chart_drawn_form(data);
    let range = drawn == Some(ChartForm::Range);
    let field2 = match kind {
        ElementKind::Chart { field2: Some(f2), .. } if range => f2.as_str(),
        _ => "",
    };
    if data.field2_gone
        && let ElementKind::Chart { field2: Some(f2), .. } = kind
    {
        said.push((
            format!("the chart is drawn as bars, not as a range: {layer} has no field '{f2}' to draw each row to"),
            Some(LossCode::DroppedChartShape),
        ));
    }
    if data.left_out > 0 {
        let drawn = data.bars.len();
        let other = if range { "" } else { ", \"other\": true gathers the rest in an Other bar" };
        said.push((
            format!(
                "the chart draws {drawn} of {} {}s: {} left out (\"bars\" draws up to {MAX_CHART_BARS}{other})",
                drawn + data.left_out,
                if range { "row" } else { "bar" },
                data.left_out
            ),
            Some(LossCode::DroppedFeature),
        ));
    }
    if data.one_end > 0 {
        let n = data.one_end;
        let (plural, has) = if n == 1 { ("", "has") } else { ("s", "have") };
        said.push((
            format!("{n} row{plural} of the chart left out: {has} a value in only one of {field} and {field2}"),
            Some(LossCode::DroppedFeature),
        ));
    }
    if data.out_of_range > 0 {
        let n = data.out_of_range;
        said.push((
            format!(
                "{n} {}{} of the chart left out: {} statistic is past a number's range",
                if range { "row" } else { "bar" },
                if n == 1 { "" } else { "s" },
                if n == 1 { "its" } else { "their" }
            ),
            Some(LossCode::DroppedFeature),
        ));
    }
    // Not grouped, a range's feature with a number in neither field is left out of the chart
    // (#5314); grouped, a feature with no number in one field is left out of that field's
    // statistic alone, the other field's still reading it.
    let grouped_by = match kind {
        ElementKind::Chart { group: Some(_), .. } if range && field2.trim().is_empty() => Some("minimum and maximum".to_string()),
        ElementKind::Chart { group: Some(_), statistic, .. } if range => Some(statistic.label().to_lowercase()),
        _ => None,
    };
    for (n, field) in [(data.no_number, field), (data.no_number2, field2)] {
        if n > 0 {
            let plural = if n == 1 { "" } else { "s" };
            said.push((
                match &grouped_by {
                    Some(stat) => format!("{n} feature{plural} of {layer} with no number in {field} left out of the {stat} of {field}"),
                    None if range => {
                        format!("{n} feature{plural} of {layer} with no number in either {field} or {field2} left out of the chart")
                    }
                    None => format!("{n} feature{plural} of {layer} with no number in {field} left out of the chart"),
                },
                Some(LossCode::DroppedFeature),
            ));
        }
    }
    // Coloured by classes, the bars that keep the bar colour all the same.
    for (n, why) in [(data.mixed, "have several colours"), (data.unshown, "show no colour")] {
        if n > 0 {
            let (plural, its) = if n == 1 { ("", "its") } else { ("s", "their") };
            let keep = if n == 1 { "keeps" } else { "keep" };
            said.push((format!("{n} bar{plural} {keep} the chart's bar colour: {its} features {why} on the map"), None));
        }
    }
    // Stacked, the values gathered in its key's Other, and coloured by classes, those that keep
    // their palette colour.
    if data.key_gathered > 0 {
        let n = data.key_gathered;
        let named = data.key.len().saturating_sub(1);
        let stack = drawn.and_then(|f| kind.chart_stack_in(f)).unwrap_or_default();
        said.push((
            format!(
                "the chart's key names {named} of the {} values of {stack} on its bars: {n} {} gathered in its grey Other",
                named + n,
                if n == 1 { "is" } else { "are" }
            ),
            None,
        ));
    }
    if data.key_kept > 0 {
        let n = data.key_kept;
        let (plural, its, keep) = if n == 1 { ("", "its", "keeps") } else { ("s", "their", "keep") };
        said.push((format!(
            "{n} value{plural} of the chart's key {keep} {its} palette colour: {its} features have several colours on the map, or show none"
        ), None));
    }
    // A form stored that it can't take (from a file: commands refuse it or turn it back) is drawn
    // as bars, and said (#2860).
    if let ElementKind::Chart { form: stored, group, statistic, field2, .. } = kind
        && let Some(why) = rustgis_map::layout::chart_form_refusal(*stored, group.as_deref(), *statistic, field2.as_deref())
    {
        said.push((format!("the chart is drawn as bars, not as a {}: {why}", stored.code()), Some(LossCode::DroppedChartShape)));
    }
    // As it is drawn: a range drawn as bars, its field2 gone, doesn't end at a maximum below 0 (#5314).
    let look = kind.chart_drawn_look(data);
    let (min, max) = look.map_or((None, None), |l| (l.min, l.max));
    if range {
        said.extend(range_limit_notes(data, min, max));
    }
    if let Some(max) = max.filter(|_| drawn == Some(ChartForm::Bars)) {
        // How far each bar reaches above zero, its stretches above it added up when stacked.
        let reach = |i: usize, v: f64| data.stretches.get(i).filter(|s| !s.is_empty()).map_or(v, |s| s.iter().filter(|v| **v > 0.0).sum());
        let n = data.bars.iter().enumerate().filter(|(i, (v, _))| reach(*i, *v) > max).count();
        if n > 0 {
            let (plural, run) = if n == 1 { ("", "runs") } else { ("s", "run") };
            let max = rustgis_map::layout::chart_value_text(max, None);
            said.push((
                format!("{n} bar{plural} of the chart {run} past its maximum of {max}: drawn to the end of its bars' room"),
                Some(LossCode::DroppedChartShape),
            ));
        }
    }
    if data.stack_gone {
        let stack = drawn.and_then(|f| kind.chart_stack_in(f)).unwrap_or_default();
        said.push((
            format!("the chart draws its bars whole: {layer} has no field '{stack}' to stack them by"),
            Some(LossCode::DroppedChartShape),
        ));
    }
    if data.whole > 0 {
        let n = data.whole;
        let (plural, is, its) = if n == 1 { ("", "is", "its") } else { ("s", "are", "their") };
        said.push((
            format!("{n} bar{plural} of the chart {is} drawn whole, not stacked: {its} stretches add up past the largest number"),
            Some(LossCode::DroppedChartShape),
        ));
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_map::layout::ChartData;

    /// A chart refused for its tally (#4191) says so once, with the way out, and nothing of the bars
    /// it never read; one drawn says nothing of it.
    #[test]
    fn a_chart_refused_for_its_tally_says_so_and_nothing_else() {
        let kind: ElementKind =
            serde_json::from_value(json!({"Chart": {"frame": 1, "layer": "Parcels", "field": "area", "group": "id"}})).unwrap();
        let refused = ChartData { too_many_values: true, ..ChartData::default() };
        assert_eq!(
            chart_losses(&kind, &refused, "Parcels", "area").into_iter().map(|(t, _)| t).collect::<Vec<_>>(),
            [
                "the chart is not drawn: its group or stack field has more distinct values than this computer can tally now: group by a field with fewer values, or filter first"
            ]
        );
        let drawn = ChartData { bars: vec![(1.0, "a".into())], ..ChartData::default() };
        assert!(chart_losses(&kind, &drawn, "Parcels", "area").is_empty());
    }

    /// A refused chart in a box too small for a treemap gets its one notice and no crowded one, though
    /// the data it would have had does crowd the box (the guard).
    #[test]
    fn a_refused_chart_in_a_small_box_gets_no_crowded_notice() {
        let element: rustgis_map::layout::Element = serde_json::from_value(json!({
            "id": 1, "name": "c", "x": 0.0, "y": 0.0, "w": 5.0, "h": 5.0,
            "kind": {"Chart": {"frame": 1, "layer": "Parcels", "field": "area", "group": "id", "form": "treemap"}}
        }))
        .unwrap();
        let crowded = ChartData { bars: vec![(1.0, "a".into())], title: "Count by id".into(), ..ChartData::default() };
        let look = element.kind.chart_look().unwrap_or_default();
        assert!(rustgis_render::layout::chart_crowded(&crowded, &look, element.w, element.h).is_some(), "the box must crowd the data");
        let refused = ChartData { too_many_values: true, ..crowded };
        let said = chart_notices(&element, &refused, false);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].0.starts_with("the chart is not drawn: "), "{said:?}");
        assert!(chart_notices(&element, &refused, true).is_empty());
    }
}
