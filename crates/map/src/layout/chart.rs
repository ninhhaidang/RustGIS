//! The chart element's data: bars, order, look and stacks.

use super::*;

/// The bars a chart draws unless told otherwise, and the most it takes.
pub const CHART_BARS: usize = 20;
pub const MAX_CHART_BARS: usize = 100;

pub(super) fn chart_bars() -> usize {
    CHART_BARS
}

pub(super) fn is_chart_bars(n: &usize) -> bool {
    *n == CHART_BARS
}

/// The least memory a grouped chart's tally may take (#4191): the figure in the browser and where
/// the computer's memory isn't known.
pub(super) const TALLY_FLOOR: usize = 64 << 20;
/// The most, however much memory the computer has.
const TALLY_CEILING: usize = 1 << 30;
/// What a distinct value of the group field holds besides its text: a tally (48 bytes), its bar (16),
/// its colour (8), its name's slot (24) and its entries in the lookup tables, with their control bytes.
pub(super) const PER_GROUP: usize = 192;
/// What a distinct value of the stack field holds besides its text.
pub(super) const PER_STACK_VALUE: usize = 96;
/// What a key of a number or a yes/no holds in `by_value` (its key, its index and the table's control
/// bytes): charged for each key, since values written alike (1 and 1.0000001) are one group but
/// each is a key of its own.
pub(super) const PER_KEY: usize = 48;
/// What a pair of a group value and a stack value holds: a sum, a colour and two indexes in a B-tree.
pub(super) const PER_CELL: usize = 64;
/// What a range's second tally holds for each group value, its `field2`'s (#5314).
pub(super) const PER_TALLY: usize = 48;

/// The most bytes a grouped chart's tally of group values, stack values and their pairs may take
/// before it is refused, with a way out (#4191): what [`rustgis_data::memory::planned`] leaves of the
/// computer's memory now, from [`TALLY_FLOOR`] up to 1 GiB. Independent of the layer's size, so a
/// chart of any layer is refused only for the number of distinct values it would hold.
pub fn tally_limit() -> usize {
    rustgis_data::memory::planned(TALLY_FLOOR, TALLY_CEILING, 1)
}

/// What a refusal for the tally says after who was refused, with the way out (#4191).
pub const TOO_MANY_VALUES: &str =
    "has more distinct values than this computer can tally now: group by a field with fewer values, or filter first";

/// The bytes a grouped chart's tally holds: its distinct group values and stack values with their
/// names and number keys, and `cells` pairs of them (a stacked chart's).
pub(super) fn tally_bytes(groups: &ValueIndex, stacks: &ValueIndex, cells: usize) -> usize {
    groups
        .len
        .saturating_mul(PER_GROUP)
        .saturating_add(groups.text)
        .saturating_add(groups.by_value.len().saturating_mul(PER_KEY))
        .saturating_add(stacks.len.saturating_mul(PER_STACK_VALUE))
        .saturating_add(stacks.text)
        .saturating_add(stacks.by_value.len().saturating_mul(PER_KEY))
        .saturating_add(cells.saturating_mul(PER_CELL))
}

/// The bars of a chart of a layer shown outside a layout, in the Infographics pane (#3678): one per
/// value of the `group` field, its `statistic` of `field` over the rows `kept` marks (all of them
/// without it), the largest first, cut to `bars` with the rest gathered in a last [`CHART_OTHER`]
/// bar, so none is left out. As a layout's chart reads them ([`ElementKind::chart_data_of`]),
/// without a definition query of its own (`kept` says which rows), colours or stacks: the same
/// tallies, the same counts of what has no number or is past a number's range, and the same looks
/// at Cancel. `None` when `ds` has no such field, or the read was cancelled. A group field with
/// more distinct values than [`tally_limit`] holds gives no bars and [`ChartData::too_many_values`].
pub fn grouped_bars(
    ds: &rustgis_data::Dataset,
    kept: Option<&[bool]>,
    group: &str,
    field: &str,
    statistic: StatKind,
    bars: usize,
) -> Option<ChartData> {
    grouped_bars_within(ds, kept, group, field, statistic, bars, None)
}

/// [`grouped_bars`] with the tally held to `tally_cap` bytes instead of [`tally_limit`] (`None`).
pub fn grouped_bars_within(
    ds: &rustgis_data::Dataset,
    kept: Option<&[bool]>,
    group: &str,
    field: &str,
    statistic: StatKind,
    bars: usize,
    tally_cap: Option<usize>,
) -> Option<ChartData> {
    ElementKind::Chart {
        frame: 0,
        layer: String::new(),
        field: field.to_string(),
        label: None,
        color: None,
        group: Some(group.to_string()),
        statistic,
        order: ChartOrder::Descending,
        bars,
        other: true,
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
    }
    .chart_data_within(ds, kept, None, tally_cap)
}

/// How a chart orders its bars.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChartOrder {
    /// The largest value first.
    #[default]
    Descending,
    /// The smallest value first.
    Ascending,
    /// By label, A to Z (case aside).
    Category,
    /// As the features come in the layer (grouped, as each value first comes).
    Layer,
    /// Drawn as a range (#5314), the largest difference between a row's two values first; another
    /// form takes the largest value first.
    Difference,
}

impl ChartOrder {
    pub const ALL: [ChartOrder; 5] =
        [ChartOrder::Descending, ChartOrder::Ascending, ChartOrder::Category, ChartOrder::Layer, ChartOrder::Difference];
    pub fn code(self) -> &'static str {
        match self {
            ChartOrder::Descending => "descending",
            ChartOrder::Ascending => "ascending",
            ChartOrder::Category => "category",
            ChartOrder::Layer => "layer",
            ChartOrder::Difference => "difference",
        }
    }
    pub fn from_code(s: &str) -> Option<ChartOrder> {
        ChartOrder::ALL.into_iter().find(|o| o.code().eq_ignore_ascii_case(s))
    }
    pub fn label(self) -> &'static str {
        match self {
            ChartOrder::Descending => "Largest first",
            ChartOrder::Ascending => "Smallest first",
            ChartOrder::Category => "By label",
            ChartOrder::Layer => "Layer order",
            ChartOrder::Difference => "Largest difference first",
        }
    }
}

/// The shape a chart draws its bars' values as (#2860), from the same [`ChartData`]: its grouping,
/// statistic, limit, Other bar and colours are the same whatever its form.
///
/// A form whose shapes are parts of a whole ([`ChartForm::is_whole`]) takes a grouped chart only
/// summing or counting ([`chart_form_refusal`]), draws no shape for a value of zero or below
/// ([`ChartData::without_area`]) and always the largest first. Each form but bars has a project
/// capability of its own ([`ChartForm::capability`]), so an older reader refuses it rather than
/// drawing bars.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChartForm {
    /// Bars running across or columns standing up.
    #[default]
    Bars,
    /// A box per bar, its area in proportion to its value, laid out squarified ([`treemap`]).
    Treemap,
    /// A row per bar (#5314), or a column: a line from its value to its second one, its `field2`'s, or
    /// grouped without one ([`chart_spans_groups`]) from its group's least value to its greatest
    /// ([`ChartData::ends`]), a circle at the first end and a diamond at the second, which a key
    /// over the rows names, on a scale from the smallest value rounded down ([`range_axis`]).
    Range,
}

impl ChartForm {
    pub const ALL: [ChartForm; 3] = [ChartForm::Bars, ChartForm::Treemap, ChartForm::Range];
    pub fn code(self) -> &'static str {
        match self {
            ChartForm::Bars => "bars",
            ChartForm::Treemap => "treemap",
            ChartForm::Range => "range",
        }
    }
    pub fn from_code(s: &str) -> Option<ChartForm> {
        ChartForm::ALL.into_iter().find(|f| f.code().eq_ignore_ascii_case(s.trim()))
    }
    pub fn label(self) -> &'static str {
        match self {
            ChartForm::Bars => "Bars",
            ChartForm::Treemap => "Treemap",
            ChartForm::Range => "Range",
        }
    }
    /// The chart keys, as commands name them, that a chart drawn in this form doesn't read, kept
    /// for its bars: a treemap has no order but the largest first, no orientation, mirror, maximum
    /// or stack, and its names are in its boxes (#2860); a range has no Other row, mirror, stack,
    /// colours by classes or outline (#5314). None for bars.
    pub fn unread_keys(self) -> &'static [&'static str] {
        match self {
            ChartForm::Bars => &[],
            ChartForm::Treemap => &["order", "orientation", "labelAlign", "mirror", "max", "hideLabels", "stack"],
            ChartForm::Range => &["other", "mirror", "stack", "classes", "barOutline"],
        }
    }
    /// Whether its shapes are parts of a whole, their sizes adding up to it: a grouped chart then
    /// only sums or counts, and a value of zero or below has no shape.
    pub fn is_whole(self) -> bool {
        match self {
            ChartForm::Bars | ChartForm::Range => false,
            ChartForm::Treemap => true,
        }
    }
    /// The capability a project or layout file with a chart of this form requires, so that an
    /// older reader refuses it rather than drawing its bars; none for bars.
    pub fn capability(self) -> Option<&'static str> {
        match self {
            ChartForm::Bars => None,
            ChartForm::Treemap => Some("layout-chart-treemap"),
            ChartForm::Range => Some("layout-chart-range"),
        }
    }
}

/// Why a chart grouped by `group`, taking `statistic` and with the second field `field2`, can't be
/// drawn in `form`; none when it can (#2860). A form whose shapes are parts of a whole
/// ([`ChartForm::is_whole`]) needs its values to add up to one: a bar per feature does, and a
/// grouped chart summing or counting. A range (#5314) needs a second field to draw each row to, or a
/// group, whose least and greatest values it draws ([`chart_spans_groups`]); grouped with a second
/// field, a statistic that reads numbers: a count is the same for both fields. Commands refuse a
/// form given otherwise and draw a chart a change leaves unable to take it as bars again, with this
/// reason; a stored one that can't is drawn as bars ([`ElementKind::chart_form`]).
pub fn chart_form_refusal(form: ChartForm, group: Option<&str>, statistic: StatKind, field2: Option<&str>) -> Option<&'static str> {
    let second = field2.is_some_and(|f| !f.trim().is_empty());
    match group {
        Some(_) if form.is_whole() && !matches!(statistic, StatKind::Sum | StatKind::Count) => {
            Some("its shapes add up to the whole, which a mean, least or greatest of each group's features doesn't")
        }
        None if form == ChartForm::Range && !second => {
            Some("it has no second field (field2) to draw each row to, nor a group whose least and greatest values to draw")
        }
        Some(_) if form == ChartForm::Range && second && statistic == StatKind::Count => {
            Some("a count of each group's features is the same for both its fields")
        }
        _ => None,
    }
}

/// Whether a chart drawn in `form` draws each group's least and greatest value (#5314): a range
/// grouped by `group`, with no second field `field2`, which reads no statistic.
pub fn chart_spans_groups(form: ChartForm, group: Option<&str>, field2: Option<&str>) -> bool {
    form == ChartForm::Range && group.is_some() && field2.is_none_or(|f| f.trim().is_empty())
}

/// The names a range drawing each group's least and greatest value gives its ends (#5314).
pub const CHART_SPAN_ENDS: [&str; 2] = ["Minimum", "Maximum"];

/// The colours of a range's two ends (#5314) unless given others: a green circle at its first
/// value and an orange diamond at its second.
pub const CHART_RANGE_ENDS: [Rgba; 2] = [Rgba::rgb(0x2E, 0x8B, 0x57), Rgba::rgb(0xE6, 0x7E, 0x22)];

/// The colour of the line between a range's ends unless given a bar colour: a light grey.
pub const CHART_RANGE_LINE: Rgba = Rgba::rgb(0xBD, 0xBD, 0xBD);

/// The most characters of a name given to one of a range's ends (#5314).
pub const MAX_END_NAME_CHARS: usize = 100;

/// The minimum and maximum a range (#5314) of values from `lo` to `hi` takes its scale's ends from:
/// both given, both when the minimum is below the maximum, wherever its values are, so that charts
/// given the same two share a scale; one alone, a minimum below `hi` or a maximum above `lo`. One it
/// doesn't take is none here, and that end is its values' own.
pub fn range_limits(lo: f64, hi: f64, min: Option<f64>, max: Option<f64>) -> (Option<f64>, Option<f64>) {
    let (min, max) = (min.filter(|m| m.is_finite()), max.filter(|m| m.is_finite()));
    match (min, max) {
        (Some(a), Some(b)) if a < b => (min, max),
        (Some(_), Some(_)) => (None, None),
        _ => (min.filter(|m| *m < hi), max.filter(|m| *m > lo)),
    }
}

/// The scale a range (#5314) draws values from `lo` to `hi` on, between the `min` and `max` it
/// takes ([`range_limits`]). Without a minimum it starts at `lo` rounded down to a multiple of the
/// power of ten under half its span (0.31 to 0.82 from 0.3), not at zero, as the rows' positions
/// carry their values; without a maximum it ends at `hi`. A span of nothing runs a step past `lo`.
/// None when the values aren't finite or `lo` is above `hi`.
pub fn range_axis(lo: f64, hi: f64, min: Option<f64>, max: Option<f64>) -> Option<(f64, f64)> {
    if !(lo.is_finite() && hi.is_finite() && lo <= hi) {
        return None;
    }
    let (min, max) = range_limits(lo, hi, min, max);
    let hi = max.unwrap_or(hi);
    if let Some(min) = min {
        return Some((min, hi));
    }
    let ten = |v: f64| 10f64.powf(v.log10().floor());
    // Half the span, so one past a number's range is measured all the same.
    let half = hi / 2.0 - lo / 2.0;
    let step = if half > 0.0 {
        ten(half)
    } else if lo != 0.0 {
        ten(lo.abs())
    } else {
        1.0
    };
    let floor = (lo / step).floor() * step;
    let floor = if floor.is_finite() && floor <= lo { floor } else { lo };
    Some((floor, if hi > floor { hi } else { floor + step }))
}

/// The boxes of a treemap of `values` in the box at `(x, y)`, `w` × `h` (#2860): each one's `(x,
/// y, w, h)`, its area in proportion to its value, in the order given; none for a value that has
/// no area (zero or below, or not finite). Laid out squarified (Bruls, Huizing and van Wijk,
/// "Squarified Treemaps", 2000): rows along the box's shorter side, each row taking values while
/// that keeps its boxes nearer square, in the order given from the top left. Values come largest
/// first for boxes near square; in another order (a chart's Other bar last, which may be larger)
/// they are laid out all the same. The values are taken as parts of the largest, so values near
/// the largest number add up without passing it; a part so small it rounds to nothing keeps the
/// smallest area there is, so every value with an area has a box, however thin.
pub fn treemap(values: &[f64], (x, y, w, h): (f64, f64, f64, f64)) -> Vec<Option<(f64, f64, f64, f64)>> {
    let mut out = vec![None; values.len()];
    let largest = values.iter().copied().filter(|v| v.is_finite()).fold(0.0_f64, f64::max);
    if !(largest > 0.0 && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return out;
    }
    // Each value with an area, as a part of the largest (at most 1), and the box's area each takes.
    let parts: Vec<(usize, f64)> = values
        .iter()
        .enumerate()
        .filter(|(_, v)| v.is_finite() && **v > 0.0)
        .map(|(i, v)| (i, (v / largest).max(f64::MIN_POSITIVE)))
        .collect();
    let total: f64 = parts.iter().map(|(_, p)| p).sum();
    if total.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return out;
    }
    let scale = w * h / total;
    let areas: Vec<(usize, f64)> = parts.into_iter().map(|(i, p)| (i, p * scale)).collect();
    // The worst ratio of long side to short of a row of boxes of these areas along a side `side`.
    let worst = |row: &[(usize, f64)], side: f64| {
        let sum: f64 = row.iter().map(|(_, a)| a).sum();
        let (lo, hi) = row.iter().fold((f64::INFINITY, 0.0_f64), |(lo, hi), (_, a)| (lo.min(*a), hi.max(*a)));
        if !(sum > 0.0 && lo > 0.0 && side > 0.0) {
            return f64::INFINITY;
        }
        let (s2, sum2) = (side * side, sum * sum);
        (s2 * hi / sum2).max(sum2 / (s2 * lo))
    };
    let (mut bx, mut by, mut bw, mut bh) = (x, y, w, h);
    let mut at = 0;
    while at < areas.len() {
        let side = bw.min(bh);
        let mut end = at + 1;
        while let Some(row) = areas.get(at..=end)
            && areas.get(at..end).is_some_and(|before| worst(row, side) <= worst(before, side))
        {
            end += 1;
        }
        let Some(row) = areas.get(at..end) else { break };
        let last = end >= areas.len();
        let sum: f64 = row.iter().map(|(_, a)| a).sum();
        // The last row takes what is left, so the boxes fill the whole box whatever the rounding.
        let wide = bw >= bh;
        let thick = if last { if wide { bw } else { bh } } else { (sum / side).min(if wide { bw } else { bh }) };
        let mut along = 0.0;
        for (n, (i, a)) in row.iter().enumerate() {
            // The last box of a row ends at the row's end.
            // A row whose areas round to nothing shares its side evenly.
            let share = if sum > 0.0 { a / sum } else { 1.0 / row.len() as f64 };
            let len = if n + 1 == row.len() { side - along } else { share * side };
            let b = if wide { (bx, by + along, thick, len) } else { (bx + along, by, len, thick) };
            if let Some(slot) = out.get_mut(*i) {
                *slot = Some(b);
            }
            along += len;
        }
        if wide {
            (bx, bw) = (bx + thick, (bw - thick).max(0.0));
        } else {
            (by, bh) = (by + thick, (bh - thick).max(0.0));
        }
        at = end;
    }
    out
}

/// The ink written on a chart's shape of colour `fill` (#2860): black or white, whichever contrasts
/// more with it (by WCAG's relative luminance), a see-through fill taken over `behind`, what the
/// page shows under the chart (its paper, or the element's background).
pub fn chart_ink_on(fill: Rgba, behind: Rgba) -> Rgba {
    let a = f64::from(fill.a()) / 255.0;
    let channel = |c: u8, under: u8| {
        // Over what is behind it, then from sRGB to linear light.
        let v = (f64::from(c) / 255.0) * a + (f64::from(under) / 255.0) * (1.0 - a);
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let l = 0.2126 * channel(fill.r(), behind.r()) + 0.7152 * channel(fill.g(), behind.g()) + 0.0722 * channel(fill.b(), behind.b());
    // Contrast with black (l + 0.05) / 0.05 against white's 1.05 / (l + 0.05): equal at about 0.179.
    if (l + 0.05) * (l + 0.05) >= 1.05 * 0.05 { Rgba::rgb(0, 0, 0) } else { Rgba::rgb(0xFF, 0xFF, 0xFF) }
}

/// The most decimals a chart writes its values with.
pub const MAX_CHART_DECIMALS: u8 = 6;

/// A chart's bars' colour unless given one.
pub const CHART_BAR: Rgba = Rgba::rgb(0x3B, 0x82, 0xC4);

/// How a chart draws its bars ([`ElementKind::chart_look`]), its data aside.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartLook {
    pub orientation: Orientation,
    pub values: bool,
    pub decimals: Option<u8>,
    pub bar_color: Rgba,
    pub label_align: TextAlign,
    /// Drawn as its mirror image ([`ElementKind::Chart`]'s `mirror`).
    pub mirror: bool,
    /// The value at the far end of its bars' room, above 0; none, its bars' own. Drawn as a range
    /// (#5314), any number, the end of its scale ([`range_limits`]).
    pub max: Option<f64>,
    /// Drawn as a range, the start of its scale ([`range_limits`]); none, its values' own.
    pub min: Option<f64>,
    pub hide_labels: bool,
    /// The line round each bar, as it is read ([`chart_outline`]); none, no line.
    pub bar_outline: Option<ChartOutline>,
    /// The form it is drawn in, as it is read ([`ElementKind::chart_form`]).
    pub form: ChartForm,
    /// Its values written as their share of the whole ([`ChartData::share`]), as it is read: only
    /// by a form whose shapes are parts of a whole; drawn only with `values` on (#2860 part 2).
    pub percent: bool,
    /// Drawn as a range (#5314), the colours of its first and second ends; [`CHART_RANGE_ENDS`]
    /// unless given others.
    pub end_colors: [Rgba; 2],
    /// What the page shows under it, opaque: its paper, or its element's background over that.
    /// White unless the page that draws it says otherwise; a treemap's ink is chosen over it.
    pub paper: Rgba,
}

/// A chart's bar outline (#2487 part 4b): its colour and width in points. A key left out of a
/// hand-edited file takes the one it is first given ([`CHART_OUTLINE`]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChartOutline {
    #[serde(default = "chart_outline_color")]
    pub color: Rgba,
    #[serde(default = "chart_outline_width")]
    pub width: f64,
}

pub(super) fn chart_outline_color() -> Rgba {
    CHART_OUTLINE.color
}

pub(super) fn chart_outline_width() -> f64 {
    CHART_OUTLINE.width
}

/// A bar outline's colour and width when first given, and the widest it is drawn.
pub const CHART_OUTLINE: ChartOutline = ChartOutline { color: Rgba::rgb(0x22, 0x22, 0x22), width: 0.5 };
pub const MAX_CHART_OUTLINE_WIDTH: f64 = 5.0;

/// A chart's bar outline as it is read: a width above 0 and finite, drawn at most
/// [`MAX_CHART_OUTLINE_WIDTH`]; else none.
pub fn chart_outline(o: Option<ChartOutline>) -> Option<ChartOutline> {
    o.filter(|o| o.width.is_finite() && o.width > 0.0).map(|o| ChartOutline { width: o.width.min(MAX_CHART_OUTLINE_WIDTH), ..o })
}

impl Default for ChartLook {
    fn default() -> Self {
        ChartLook {
            orientation: Orientation::Horizontal,
            values: false,
            decimals: None,
            bar_color: CHART_BAR,
            label_align: TextAlign::Left,
            mirror: false,
            max: None,
            min: None,
            hide_labels: false,
            bar_outline: None,
            form: ChartForm::Bars,
            percent: false,
            end_colors: CHART_RANGE_ENDS,
            paper: Rgba::rgb(0xFF, 0xFF, 0xFF),
        }
    }
}

/// A chart's fixed maximum as it is read: above 0 and finite, else none (its bars' own).
pub fn chart_max(max: Option<f64>) -> Option<f64> {
    max.filter(|m| m.is_finite() && *m > 0.0)
}

/// A chart's value as written on its bar: its thousands apart with commas, with `decimals`
/// decimals, or none given, up to two, the zeros they end in dropped (`2,095`, `13.3`, `-0.25`).
/// The point is a decimal point; a layout with a decimal comma swaps the two when it prints it.
pub fn chart_value_text(v: f64, decimals: Option<u8>) -> String {
    let d = decimals.unwrap_or(2).min(MAX_CHART_DECIMALS) as usize;
    let mut s = format!("{:.*}", d, v.abs());
    if decimals.is_none() && s.contains('.') {
        s.truncate(s.trim_end_matches('0').trim_end_matches('.').len());
    }
    let (whole, fraction) = s.split_once('.').map_or((s.as_str(), None), |(w, f)| (w, Some(f)));
    let mut out = String::new();
    // Rounded to nothing, a negative value is written as 0, not -0.
    if v < 0.0 && s.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        out.push('-');
    }
    out.push_str(&crate::graphics::commas(whole));
    if let Some(f) = fraction {
        out.push('.');
        out.push_str(f);
    }
    out
}

/// A share of a chart's whole ([`ChartData::share`], 0 to 1) as a percentage, as written on its
/// shape (#2860 part 2): with `decimals` decimals, or none given, up to two with the zeros they end
/// in dropped, as [`chart_value_text`] writes a value, then `%`. A share above zero that would be
/// written as 0 is written as less than the least one shown (`< 0.1%` with one decimal).
pub fn chart_share_text(share: f64, decimals: Option<u8>) -> String {
    let pct = share * 100.0;
    let text = chart_value_text(pct, decimals);
    if pct > 0.0 && !text.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        let d = decimals.unwrap_or(2).min(MAX_CHART_DECIMALS);
        let least = 10f64.powi(-i32::from(d));
        return format!("< {}%", chart_value_text(least, Some(d)));
    }
    format!("{text}%")
}

/// What a bar with no value of a chart's `group` field is labelled, as a report's chart does.
pub const CHART_BLANK: &str = "(blank)";
/// The label of the bar gathering a chart's bars past its limit.
pub const CHART_OTHER: &str = "Other";

/// The bars a chart draws from its layer, and what it leaves out of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChartData {
    /// Each bar's value and label, in the order drawn.
    pub bars: Vec<(f64, String)>,
    /// Whether its bars have labels: when grouped, or labelled by a field.
    pub labelled: bool,
    /// Bars past its limit, left out (none when gathered in an "Other" bar).
    pub left_out: usize,
    /// Bars whose statistic is past a number's range (a sum or mean overflowing), left out; an
    /// Other bar's counts the bars it would gather.
    pub out_of_range: usize,
    /// Features with no number in its field (not a number, or not finite), left out; a count
    /// counts them. Drawn as a range and not grouped, those with a number in neither field.
    pub no_number: usize,
    /// Drawn as a range (#5314), each bar's second value, its `field2`'s or its group's greatest, in
    /// the order of `bars`; empty for another form.
    pub ends: Vec<f64>,
    /// Drawn as a range, the names its key gives its first and second ends; empty for another form.
    pub end_names: [String; 2],
    /// Drawn as a range and grouped, the features with no number in its `field2`, left out of that
    /// field's statistic.
    pub no_number2: usize,
    /// Drawn as a range, the rows (features, or groups) with only one of their two values, left out.
    pub one_end: usize,
    /// Stored as a range, its `field2` isn't in the layer (deleted since, say): it is drawn as bars.
    pub field2_gone: bool,
    /// Its group or stack values, with their pairs, would take more memory than [`tally_limit`]
    /// gives the tally (#4191): no bars were read, and `bars` is empty.
    pub too_many_values: bool,
    /// Its title: the field, or the statistic of the field by the group.
    pub title: String,
    /// Coloured by classes, each bar's colour as its features have it on the map, in the order of
    /// `bars`: `None` keeps the chart's bar colour (an Other bar, or a bar whose features have
    /// several or none). Empty when not coloured by classes, and when stacked: its stretches
    /// take the colours of its `key`.
    pub colors: Vec<Option<Rgba>>,
    /// Bars drawn whose features have several colours on the map, which keep the chart's.
    pub mixed: usize,
    /// Bars drawn whose features show no colour on the map (a hidden class, points drawn as an
    /// image), which keep the chart's.
    pub unshown: usize,
    /// Stacked, the key: each value of the stack field the bars drawn show, with its colour, in the
    /// order its stretch takes along every bar, a last [`CHART_OTHER`] gathering the values past
    /// [`CHART_STACKS`]. Empty when not stacked.
    pub key: Vec<(String, Rgba)>,
    /// Stacked, each bar's stretches in the order of `key` (0 where the bar has none of that
    /// value), which add up to the bar's value. Empty when not stacked.
    pub stretches: Vec<Vec<f64>>,
    /// Stacked and coloured by classes, the values of the key that keep their palette colour:
    /// their features have several colours on the map, or show none.
    pub key_kept: usize,
    /// Stacked, the values the bars drawn show past [`CHART_STACKS`], gathered in the key's Other.
    pub key_gathered: usize,
    /// Stacked, the bars drawn whole (their `stretches` empty): a stretch of theirs, or their
    /// stretches stacked, add up past a number's range, though their total doesn't.
    pub whole: usize,
    /// Its stack field isn't in the layer (deleted since, say): its bars are drawn whole.
    pub stack_gone: bool,
    /// The whole its shares are of (#2860 part 2, [`Self::share`]): every bar's own value above
    /// zero, before its limit, those left out or gathered in an Other bar included, added up as
    /// parts of `share_unit`.
    pub whole_parts: f64,
    /// The value `whole_parts` are parts of: the largest bar's own value above zero, before its
    /// limit; 0 when not worked out (its bars' values are taken then).
    pub share_unit: f64,
    /// Drawn as parts of a whole, the bars gathered in its Other bar with a value of zero or below,
    /// which add nothing to its box: they have no area ([`Self::without_area`]).
    pub gathered_without_area: usize,
    /// Drawn as parts of a whole, the values below zero its Other box leaves out, added up: its box
    /// is its bars' values above zero, so its figure is this much above their net sum, which bars
    /// draw. 0 without an Other box, or with none below zero.
    pub gathered_below_zero: f64,
    /// How many of the bars gathered in its Other box add up to `gathered_below_zero`: those with a
    /// value below zero (not zero, nor one that isn't finite).
    pub gathered_negative: usize,
}

impl ChartData {
    /// Drawn as a range (#5314), its smallest and largest values, of both its fields, that are
    /// numbers: what [`range_axis`] takes, and what its notices read.
    pub fn range_span(&self) -> (f64, f64) {
        let all = || self.bars.iter().map(|(v, _)| *v).chain(self.ends.iter().copied()).filter(|v| v.is_finite());
        (all().fold(f64::INFINITY, f64::min), all().fold(f64::NEG_INFINITY, f64::max))
    }

    /// The bars whose value is zero or below, which a form drawing parts of a whole
    /// ([`ChartForm::is_whole`]) draws no shape for: they have no area; those gathered in its Other
    /// bar too, which add nothing to its shape. A value that isn't finite
    /// is counted too, as [`treemap`] draws no box for it, though a chart's data holds none (its
    /// statistics past a number's range are left out and counted in `out_of_range`).
    pub fn without_area(&self) -> usize {
        self.bars.iter().filter(|(v, _)| !v.is_finite() || v.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)).count()
            + self.gathered_without_area
    }

    /// The share of the whole that `v`, one of its bars' values, is (#2860 part 2), 0 to 1: of every
    /// bar's own value above zero, those past its limit included, left out or gathered in an Other
    /// bar ([`Self::whole_parts`]), so leaving bars out doesn't make the others' shares larger, nor
    /// a value below zero gathered with them. Without a whole worked out, its bars' values above
    /// zero. A share too small for a number is the smallest there is, never 0. None for a value of
    /// zero or below, which has no shape in a form drawing parts of a whole, or one that isn't finite.
    pub fn share(&self, v: f64) -> Option<f64> {
        if !(v.is_finite() && v > 0.0) {
            return None;
        }
        // As parts of the largest value, so values near the largest number add up without passing it.
        let (unit, whole) = if self.share_unit > 0.0 {
            (self.share_unit, self.whole_parts)
        } else {
            let positive = || self.bars.iter().map(|(b, _)| *b).filter(|b| b.is_finite() && *b > 0.0);
            let unit = positive().fold(0.0, f64::max);
            if unit.is_nan() || unit <= 0.0 {
                return None;
            }
            (unit, positive().map(|b| b / unit).sum::<f64>())
        };
        if whole.is_nan() || whole <= 0.0 {
            return None;
        }
        Some((v / unit / whole).clamp(f64::MIN_POSITIVE, 1.0))
    }
}

/// The most values of a stack field a chart's key lists, one per colour of
/// [`crate::diagram::CATEGORY_COLORS`]: past it, all but the last, and an Other for the rest.
pub const CHART_STACKS: usize = crate::diagram::CATEGORY_COLORS.len();

/// The colour a grouped bar's features share on the map ([`ElementKind::chart_data_of`]): none
/// read yet (or only features drawn with nothing), one, or several.
#[derive(Clone, Copy, Debug)]
pub(super) enum Shade {
    Unread,
    One(Rgba),
    Mixed,
}

impl Shade {
    /// The colour two sets of features share: the one they both show, or either's when the other
    /// shows none.
    pub(super) fn merge(&mut self, other: Shade) {
        match other {
            Shade::Unread => {}
            Shade::One(c) => self.add(Some(c)),
            Shade::Mixed => *self = Shade::Mixed,
        }
    }

    /// A feature drawn with nothing (a hidden class) shows no colour, so it leaves the bar the
    /// colour of the features that do show.
    pub(super) fn add(&mut self, c: Option<Rgba>) {
        let Some(c) = c else { return };
        *self = match *self {
            Shade::Unread => Shade::One(c),
            Shade::One(o) if o == c => Shade::One(o),
            _ => Shade::Mixed,
        };
    }
}

/// The values of a field a chart groups or stacks its bars by, each numbered as it first comes
/// ([`ElementKind::chart_data_of`]). Each name is held once, in `index`; a text is looked up as it
/// is, and only a new value's name is copied. A number or a yes/no is looked up by its value in
/// `by_value` first, so it is written out once per value, not per feature: a value first seen goes
/// through `index` by its name, so values written alike (3 and 3.0) stay one. No value, or only
/// spaces, is the one blank value (apart from a value that reads "(blank)").
#[derive(Default)]
pub(super) struct ValueIndex {
    pub(super) index: std::collections::HashMap<String, usize>,
    pub(super) by_value: std::collections::HashMap<GroupKey, usize>,
    pub(super) blank: Option<usize>,
    pub(super) len: usize,
    /// The bytes of the names copied into `index` (the tally's meter, [`tally_bytes`]).
    pub(super) text: usize,
}

impl ValueIndex {
    /// The number of `value`, a new one for a value not seen before.
    pub(super) fn slot(&mut self, value: rustgis_data::ValueRef<'_>) -> usize {
        match (value, GroupKey::of(value)) {
            (rustgis_data::ValueRef::Null, _) => self.named(None),
            (rustgis_data::ValueRef::Text(t), _) => self.named(Some(t)),
            (v, Some(key)) => match self.by_value.get(&key) {
                Some(at) => *at,
                None => {
                    let at = self.named(Some(&v.to_string()));
                    self.by_value.insert(key, at);
                    at
                }
            },
            (v, None) => self.named(Some(&v.to_string())),
        }
    }

    pub(super) fn named(&mut self, text: Option<&str>) -> usize {
        let at = match text.filter(|t| !t.trim().is_empty()) {
            None => match self.blank {
                Some(at) => return at,
                None => {
                    self.blank = Some(self.len);
                    self.len
                }
            },
            Some(t) => match self.index.get(t) {
                Some(at) => return *at,
                None => {
                    self.text = self.text.saturating_add(t.len());
                    self.index.insert(t.to_string(), self.len);
                    self.len
                }
            },
        };
        self.len += 1;
        at
    }

    /// Each value's name by its number, none for the blank one.
    pub(super) fn names(self) -> Vec<Option<String>> {
        let mut names = vec![None; self.len];
        for (name, i) in self.index {
            if let Some(slot) = names.get_mut(i) {
                *slot = Some(name);
            }
        }
        names
    }
}

/// Why a chart grouped by `group` and taking `statistic` can't stack its bars by `stack`; none
/// when it can (#2487 part 3b). It stacks grouped by another field, summing or counting, so that
/// its stretches add up to their bar. Commands refuse a stack given otherwise and let go one a
/// change leaves unable to stack, with this reason; the Format pane offers only fields it takes.
pub fn chart_stack_refusal(group: Option<&str>, statistic: StatKind, stack: &str) -> Option<&'static str> {
    match group {
        _ if stack.trim().is_empty() => Some("it names no field"),
        None => Some("it doesn't group its bars"),
        Some(g) if g.trim().eq_ignore_ascii_case(stack.trim()) => Some("it groups by that field"),
        Some(_) if !matches!(statistic, StatKind::Sum | StatKind::Count) => {
            Some("a mean, least or greatest of its stretches wouldn't add up to its bar")
        }
        Some(_) => None,
    }
}

/// Adds a run of features' total and colour to their pair's in `cells`.
pub(super) fn add_cell(
    cells: &mut std::collections::BTreeMap<(usize, usize), (f64, Shade)>,
    pair: (usize, usize),
    (total, shade): (f64, Shade),
) {
    let (t, s) = cells.entry(pair).or_insert((0.0, Shade::Unread));
    *t += total;
    s.merge(shade);
}

/// A stacked chart's key and stretches ([`ElementKind::chart_data_of`]) from the total of each pair of
/// a group value and a stack value (`cells`), the bar each group is drawn in (`bar_of`, an Other
/// bar's groups all in the last of `bars`) and the stack values' names; `coloured`, each pair's
/// colour gives a value the one its features share over the bars shown. The key holds the values
/// the bars show, by their total over them, largest first; past [`CHART_STACKS`], the largest all
/// but the last and an Other for the rest; `by_label`, those kept A to Z. Returns the key, each
/// bar's stretches by the key's order, the values of the key keeping their palette colour though
/// coloured, the values gathered, and the bars drawn whole (their stretches empty) as a stretch of
/// theirs is past a number's range.
pub(super) fn stack_bars(
    cells: &std::collections::BTreeMap<(usize, usize), (f64, Shade)>,
    bar_of: &[Option<usize>],
    bars: usize,
    mut names: Vec<Option<String>>,
    coloured: bool,
    by_label: bool,
) -> (Vec<(String, Rgba)>, Vec<Vec<f64>>, usize, usize, usize) {
    // The map is read in its own order, so an Other stretch is always the same sum.
    let shown = || cells.iter().filter_map(|((g, k), (t, shade))| Some((bar_of.get(*g).copied().flatten()?, *k, *t, *shade)));
    let mut totals: Vec<Option<f64>> = vec![None; names.len()];
    let mut shades = vec![Shade::Unread; names.len()];
    for (_, k, t, shade) in shown() {
        if let (Some(s), Some(c)) = (totals.get_mut(k), shades.get_mut(k)) {
            *s = Some(s.unwrap_or(0.0) + t);
            c.merge(shade);
        }
    }
    // The key keeps the values with the largest totals, ordered by label once kept.
    // A value whose total is past a number's range, a pair's or once added up, orders as 0.
    let mut by_total: Vec<(f64, usize)> =
        totals.iter().enumerate().filter_map(|(k, t)| t.map(|t| (if t.is_finite() { t } else { 0.0 }, k))).collect();
    by_total.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let own = if by_total.len() > CHART_STACKS { CHART_STACKS - 1 } else { by_total.len() };
    if let Some(kept) = by_label.then(|| by_total.get_mut(..own)).flatten() {
        kept.sort_by_cached_key(|(_, k)| names.get(*k).and_then(|n| n.as_deref()).unwrap_or(CHART_BLANK).to_lowercase());
    }
    let mut key_of = vec![own; names.len()];
    let (mut key, mut kept) = (Vec::with_capacity(own + 1), 0);
    for (at, (_, k)) in by_total.iter().take(own).enumerate() {
        if let Some(slot) = key_of.get_mut(*k) {
            *slot = at;
        }
        let palette = crate::diagram::CATEGORY_COLORS.get(at).copied().unwrap_or(crate::symbology::OTHER_FILL);
        let colour = match (coloured, shades.get(*k)) {
            (false, _) => palette,
            (true, Some(Shade::One(c))) => *c,
            (true, _) => {
                kept += 1;
                palette
            }
        };
        let name = names.get_mut(*k).and_then(Option::take).unwrap_or_else(|| CHART_BLANK.to_string());
        key.push((name, colour));
    }
    let gathered = by_total.len() - own;
    if gathered > 0 {
        key.push((CHART_OTHER.to_string(), crate::symbology::OTHER_FILL));
    }
    let mut stretches = vec![vec![0.0; key.len()]; bars];
    for (bar, k, t, _) in shown() {
        if let Some(s) = key_of.get(k).and_then(|at| stretches.get_mut(bar)?.get_mut(*at)) {
            *s += t;
        }
    }
    // A bar a stretch of which adds up past a number's range, or whose stretches above zero or
    // below it do once stacked (features of opposite signs near the largest number, its total
    // still within it), is drawn whole, with no stretches.
    let past = |s: &[f64]| {
        let (lo, hi) = s.iter().fold((0.0_f64, 0.0_f64), |(lo, hi), v| if *v < 0.0 { (lo + v, hi) } else { (lo, hi + v) });
        !(lo.is_finite() && hi.is_finite())
    };
    let mut whole = 0;
    for s in stretches.iter_mut().filter(|s| past(s)) {
        s.clear();
        whole += 1;
    }
    (key, stretches, kept, gathered, whole)
}

/// A chart's group value looked up by itself rather than by its name ([`ElementKind::chart_data_of`]):
/// a whole number, a number's bits, or a yes/no. The same key is always written alike, so a bar
/// found by it is the bar of that name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum GroupKey {
    Whole(i64),
    Bits(u64),
    Bool(bool),
}

impl GroupKey {
    /// `v`'s key; none for a text, a date or no value, looked up by name.
    pub(super) fn of(v: rustgis_data::ValueRef<'_>) -> Option<GroupKey> {
        match v {
            rustgis_data::ValueRef::Int(i) => Some(GroupKey::Whole(i)),
            rustgis_data::ValueRef::Float(f) => Some(GroupKey::Bits(f.to_bits())),
            rustgis_data::ValueRef::Bool(b) => Some(GroupKey::Bool(b)),
            _ => None,
        }
    }
}
