//! The key of a map drawn by two variables at once (#5197): a square grid of the layer's class
//! colours, the classes of one variable along it and those of the other up it.

use std::collections::BTreeSet;

use rustgis_data::loss::{LossCode, Note};

use super::*;
use crate::symbology::Renderer;

/// How many classes each variable of a bivariate key has.
pub const BIVARIATE_CLASSES: std::ops::RangeInclusive<usize> = 2..=6;

/// The longest axis title, and the longest part of a class value in an axis' order, in characters.
pub const MAX_BIVARIATE_TEXT: usize = 200;

/// What a class value's two parts can be joined by, in the order preferred: the marks seldom found
/// inside a part first.
const MARKS: [char; 11] = ['|', ';', '/', '\\', ':', '_', '-', '\u{2013}', ',', '+', '&'];
/// Marks that also split classes of one variable, words and decimal numbers: the last preferred,
/// and not enough for a layer to be taken as one of two variables unless named ([`bivariate_layer`]).
const LOOSE_MARKS: [char; 2] = [' ', '.'];
/// How a layer lists a class of missing values.
const NULL_CLASS: &str = "<Null>";

/// A bivariate key element: the classes of a vector layer drawn by Unique Values whose values each
/// name two classes, x first ("1-1", "Low|High"), as a grid of their colours.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BivariateKey {
    /// The map frame, and the layer of its map (by name, any case).
    pub frame: u32,
    pub layer: String,
    /// Written along each axis, beside its arrow. Left out when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub x_title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub y_title: String,
    /// The parts of the class values along each axis, low to high; empty, numbers by value and
    /// other texts as the layer lists its classes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub x_classes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub y_classes: Vec<String>,
    /// Whether each cell shows its class's share of the features the grid's classes draw.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shares: bool,
    /// The colour of its titles, arrows and outlines; none, the dark grey of [`INK`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgba>,
    /// The size of its titles and shares, in points, within [`LAYOUT_TEXT_SIZE`].
    #[serde(default = "colorbar_text_pt", skip_serializing_if = "is_colorbar_text_pt")]
    pub text_size: f64,
}

/// A cell of a bivariate key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BivariateCell {
    /// The layer's class at this place of its list, in the colour it shows.
    Class(usize, Rgba),
    /// A class switched off, whose features the map doesn't draw.
    Off(usize),
    /// No class of the layer.
    Missing,
}

/// The grid of a bivariate key, as [`bivariate_grid`] reads it from its layer.
#[derive(Clone, Debug, PartialEq)]
pub struct BivariateGrid {
    /// The parts along each axis, low to high.
    pub x: Vec<String>,
    pub y: Vec<String>,
    /// Whether each axis, x first, is in the order the layer lists its classes: neither numbers nor
    /// given an order.
    pub listed: [bool; 2],
    /// What joins a class value's parts.
    pub separator: char,
    /// Whether the layer also draws a class of missing values, which has no cell.
    pub null: bool,
    /// The cells row by row from the bottom, each row from the left.
    pub cells: Vec<BivariateCell>,
}

impl BivariateKey {
    pub fn new(frame: u32, layer: String) -> BivariateKey {
        BivariateKey {
            frame,
            layer,
            x_title: String::new(),
            y_title: String::new(),
            x_classes: Vec::new(),
            y_classes: Vec::new(),
            shares: false,
            color: None,
            text_size: COLORBAR_TEXT_PT,
        }
    }

    /// Holds what a project file gives to what a key draws; whether a text was cut.
    pub(super) fn clamp(&mut self) -> bool {
        self.text_size = layout_text_in_range(self.text_size, COLORBAR_TEXT_PT);
        let mut cut = false;
        for list in [&mut self.x_classes, &mut self.y_classes] {
            // One past the most is kept, so a list too long is refused rather than read as its start.
            cut |= list.len() > BIVARIATE_CLASSES.end() + 1;
            list.truncate(BIVARIATE_CLASSES.end() + 1);
        }
        for text in [&mut self.x_title, &mut self.y_title].into_iter().chain(&mut self.x_classes).chain(&mut self.y_classes) {
            if let Some((end, _)) = text.char_indices().nth(MAX_BIVARIATE_TEXT) {
                text.truncate(end);
                cut = true;
            }
        }
        cut
    }
}

impl BivariateGrid {
    /// Whether the layer draws none of its classes, every one switched off.
    pub fn all_off(&self) -> bool {
        !self.cells.iter().any(|c| matches!(c, BivariateCell::Class(..)))
    }

    /// Each cell's share of the features its classes draw, in tenths of a percent, from the number
    /// each class of the layer has (`counts`, in the order of its list). They add up to 1000: what
    /// rounding down leaves goes to the cells that lose most by it. Each is 0 when no feature is drawn;
    /// `None` for a cell with no class drawn.
    pub fn shares(&self, counts: &[u64]) -> Vec<Option<u32>> {
        let of = |c: &BivariateCell| match c {
            BivariateCell::Class(i, _) => Some(u128::from(counts.get(*i).copied().unwrap_or(0))),
            BivariateCell::Off(_) | BivariateCell::Missing => None,
        };
        let total: u128 = self.cells.iter().filter_map(of).sum();
        if total == 0 {
            return self.cells.iter().map(|c| of(c).map(|_| 0)).collect();
        }
        let mut shares: Vec<Option<u32>> =
            self.cells.iter().map(|c| of(c).map(|n| u32::try_from(n * 1000 / total).unwrap_or(1000))).collect();
        let mut lost: Vec<(u128, usize)> =
            self.cells.iter().enumerate().filter_map(|(i, c)| of(c).map(|n| (n * 1000 % total, i))).collect();
        // The largest first; of equal ones, the first cell.
        lost.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let left = 1000u32.saturating_sub(shares.iter().flatten().sum());
        for (_, i) in lost.into_iter().take(left as usize) {
            if let Some(Some(share)) = shares.get_mut(i) {
                *share += 1;
            }
        }
        shares
    }

    /// The combinations of the cells `which` picks, as the class values name them: the first 5.
    fn named(&self, which: impl Fn(&BivariateCell) -> bool) -> (usize, String) {
        let combinations = self.y.iter().flat_map(|y| self.x.iter().map(move |x| (x, y)));
        let all: Vec<String> =
            combinations.zip(&self.cells).filter(|(_, c)| which(c)).map(|((x, y), _)| format!("{x}{}{y}", self.separator)).collect();
        let mut names = all.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        if all.len() > 5 {
            names.push_str(&format!(" and {} more", all.len() - 5));
        }
        (all.len(), names)
    }
}

/// What a bivariate key can show, said where a layer can't be.
pub const BIVARIATE_SHOWS: &str = "a bivariate key shows a vector layer drawn by Unique Values without stacked strokes or fills, \
     each class value naming its two classes, x first, as in \"1-3\" or \"Low|High\"";

/// The class values split in two at a mark, and the parts along each axis ([`axis`]).
type Split<'a> = (char, Vec<(&'a str, &'a str)>, [(Vec<&'a str>, bool); 2]);

/// The grid a bivariate key of `l` draws, its axes in the order `x_classes` and `y_classes` give
/// (empty, the order of [`axis`]); or why it draws none. Its class values are split at the mark
/// that leaves the fewest cells without a class, the first of [`MARKS`] when several do: a part can
/// hold a mark too, as in "0-10_High".
pub fn bivariate_grid(l: &Layer, x_classes: &[String], y_classes: &[String]) -> Result<BivariateGrid, String> {
    grid_split_at(l, x_classes, y_classes, &LOOSE_MARKS)
}

/// [`bivariate_grid`], its class values split at one of [`MARKS`] or of `more`.
fn grid_split_at(l: &Layer, x_classes: &[String], y_classes: &[String], more: &[char]) -> Result<BivariateGrid, String> {
    let refused = |drawn: &str| Err(format!("'{}' {drawn}: {BIVARIATE_SHOWS}", l.name));
    let (classes, off) = match &l.renderer {
        _ if l.is_raster() => return refused("is a raster"),
        _ if l.geometry_type() == rustgis_data::GeometryType::None => return refused("is a table, with nothing drawn"),
        _ if l.bins_points() => return refused("is drawn as bins or a heat map"),
        Renderer::Unique { classes, off, .. } => (classes, off),
        Renderer::Single(_) => return refused("is drawn by a single symbol"),
        Renderer::Graduated { .. } => return refused("is drawn by Graduated Colors"),
        Renderer::Proportional { .. } => return refused("is drawn by Proportional Symbols"),
    };
    if stacked(l) {
        return refused("is drawn with stacked strokes or fills, whose colours a key doesn't follow");
    }
    if coloured_by_expression(l, classes) {
        return refused("has its colours set by an expression (layer.symbolBy), which a key doesn't follow");
    }
    // An image is drawn in its own colours, not in its class's.
    let image =
        |(value, symbol): &(String, crate::Symbol)| value != NULL_CLASS && matches!(symbol.marker, crate::symbology::Marker::Picture(_));
    if l.geometry_type() == rustgis_data::GeometryType::Point && classes.iter().any(image) {
        return refused("is drawn with image markers, which don't show their classes' colours");
    }
    let most = BIVARIATE_CLASSES.end() * BIVARIATE_CLASSES.end();
    // Counted before anything is sorted or split: a layer of many classes is refused at once.
    let mut distinct = BTreeSet::new();
    for (value, _) in classes.iter().filter(|(value, _)| value != NULL_CLASS) {
        distinct.insert(value.as_str());
        if distinct.len() > most {
            return refused(&format!("has over {most} classes, the most a key holds ({0} by {0})", BIVARIATE_CLASSES.end()));
        }
    }
    if distinct.is_empty() {
        return refused("is drawn by Unique Values with no classes");
    }
    // Each value's first class, which draws its features, as the layer lists them.
    let mut listed: Vec<(usize, &str, Rgba)> = Vec::new();
    for i in l.renderer.class_order() {
        if let Some((value, symbol)) = classes.get(i)
            && distinct.remove(value.as_str())
        {
            let first = classes.iter().position(|(v, _)| v == value).unwrap_or(i);
            let symbol = classes.get(first).map_or(symbol, |(_, s)| s);
            listed.push((first, value, plain_colour(l, symbol)));
        }
    }
    let mut why = None;
    let mut best: Option<(usize, Split)> = None;
    for separator in MARKS.iter().chain(more).copied() {
        let split: Option<Vec<(&str, &str)>> = listed.iter().map(|(_, value, _)| parts(value, separator)).collect();
        let Some(split) = split else { continue };
        let axes = [axis(split.iter().map(|(x, _)| *x)), axis(split.iter().map(|(_, y)| *y))];
        let [across, up] = axes.each_ref().map(|(axis, _)| axis.len());
        if let Some((name, n)) = [("x", across), ("y", up)].into_iter().find(|(_, n)| !BIVARIATE_CLASSES.contains(n)) {
            // Another mark may split them in as many as a key holds.
            let (least, most) = (BIVARIATE_CLASSES.start(), BIVARIATE_CLASSES.end());
            why.get_or_insert(format!(
                "'{}' has {n} class{} on the {name} axis, its class values split at \"{separator}\": a bivariate key has {least} to {most} on each",
                l.name,
                if n == 1 { "" } else { "es" }
            ));
            continue;
        }
        let first = |at: &(&str, &str)| split.iter().position(|other| other == at);
        if let Some((a, b)) = split.iter().enumerate().find_map(|(b, at)| first(at).filter(|a| *a < b).map(|a| (a, b))) {
            let value = |i: usize| listed.get(i).map_or("", |(_, value, _)| *value);
            why.get_or_insert(format!("'{}' has two classes for one cell of a bivariate key, '{}' and '{}'", l.name, value(a), value(b)));
            continue;
        }
        let empty = (across * up).saturating_sub(split.len());
        if best.as_ref().is_none_or(|(least, _)| empty < *least) {
            best = Some((empty, (separator, split, axes)));
        }
    }
    let Some((_, (separator, split, [(x, x_numbers), (y, y_numbers)]))) = best else {
        if let Some(why) = why {
            return Err(why);
        }
        // One that splits at no mark, or else the first, each splitting at a mark of its own.
        let splits = |v: &str| MARKS.iter().chain(more).any(|s| parts(v, *s).is_some());
        let odd = listed.iter().find(|(_, v, _)| !splits(v)).or(listed.first());
        let odd: String = odd.map_or("", |(_, v, _)| v).chars().take(60).collect();
        return refused(&format!("has class values that don't all split in two at one mark ('{odd}')"));
    };
    let (x, y) = (ordered(x, x_classes, "xClasses", &l.name)?, ordered(y, y_classes, "yClasses", &l.name)?);
    let cell = |x: &str, y: &str| match split.iter().position(|at| *at == (x, y)).and_then(|i| listed.get(i)) {
        Some((i, value, _)) if off.contains(*value) => BivariateCell::Off(*i),
        Some((i, _, colour)) => BivariateCell::Class(*i, *colour),
        None => BivariateCell::Missing,
    };
    let cells = y.iter().flat_map(|y| x.iter().map(move |x| (x, y))).map(|(x, y)| cell(x, y)).collect();
    Ok(BivariateGrid {
        listed: [!x_numbers && x_classes.is_empty(), !y_numbers && y_classes.is_empty()],
        null: classes.iter().any(|(value, _)| value == NULL_CLASS) && !off.contains(NULL_CLASS),
        x,
        y,
        separator,
        cells,
    })
}

/// Whether an expression sets the colour a key would show for some class of `l`: a line's stroke, a
/// polygon's or point's fill, or the stroke of a class drawn without a fill ([`plain_colour`]). Not
/// the class of missing values, which has no cell.
fn coloured_by_expression(l: &Layer, classes: &[(String, crate::Symbol)]) -> bool {
    let (fill, stroke) = (l.symbol_by.draws_fill(&l.dataset), l.symbol_by.draws_stroke(&l.dataset));
    let line = l.geometry_type() == rustgis_data::GeometryType::Polyline;
    (fill && !line) || (stroke && (line || classes.iter().any(|(value, symbol)| value != NULL_CLASS && symbol.fill.a() == 0)))
}

/// A class value's two parts around `separator`; `None` when it doesn't split in exactly two, or
/// splits beside the mark that joins them: "1_-2" is "1" and "-2", not "1_" and "2".
fn parts(value: &str, separator: char) -> Option<(&str, &str)> {
    let (x, y) = value.split_once(separator)?;
    let (x, y) = (x.trim(), y.trim());
    (!x.is_empty() && !y.is_empty() && !y.contains(separator) && !torn(x) && !torn(y)).then_some((x, y))
}

/// Whether a part ends or begins in one of [`MARKS`], other than the plus of "65+" and "+5" and the
/// minus of a number.
fn torn(part: &str) -> bool {
    let mark = |c: char| c != '+' && MARKS.contains(&c);
    let unsigned = part.strip_prefix(['-', '\u{2013}']).filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    part.ends_with(mark) || unsigned.unwrap_or(part).starts_with(mark)
}

/// The different parts along an axis, low to high: numbers by value, other texts in the order the
/// layer lists its classes; and whether they are numbers.
fn axis<'a>(parts: impl Iterator<Item = &'a str>) -> (Vec<&'a str>, bool) {
    let mut axis: Vec<&str> = Vec::new();
    for part in parts {
        if !axis.contains(&part) {
            axis.push(part);
        }
    }
    let number = |part: &str| part.parse::<f64>().ok().filter(|v| v.is_finite());
    let numbers = axis.iter().all(|part| number(part).is_some());
    if numbers {
        axis.sort_by(|a, b| number(a).unwrap_or(0.0).total_cmp(&number(b).unwrap_or(0.0)));
    }
    (axis, numbers)
}

/// The parts `found` on an axis in the order `given` lists them, when it does; refused unless it
/// names each of them once.
fn ordered(found: Vec<&str>, given: &[String], key: &str, layer: &str) -> Result<Vec<String>, String> {
    let named: BTreeSet<&str> = given.iter().map(|part| part.trim()).collect();
    if given.is_empty() {
        return Ok(found.into_iter().map(str::to_string).collect());
    }
    if given.len() != found.len() || named != found.iter().copied().collect() {
        let shown: Vec<String> = found.iter().map(|part| part.chars().take(40).collect()).collect();
        return Err(format!("{key} names each class '{layer}' has on that axis once, low to high: {}", shown.join(", ")));
    }
    Ok(given.iter().map(|part| part.trim().to_string()).collect())
}

/// The top layer `map` shows that a bivariate key can show: a new key's unless given one. Not one
/// whose class values split at one of [`LOOSE_MARKS`] alone, which more likely shows one variable.
pub fn bivariate_layer(map: &Map) -> Option<&Layer> {
    map.layers.iter().filter(|l| map.shows(l)).find(|l| grid_split_at(l, &[], &[], &[]).is_ok_and(|g| !g.all_off()))
}

/// What the bivariate key `name` of `l` says of what it draws otherwise than asked: that it draws
/// an empty placeholder, or its empty cells (with no class, or one switched off), the class of
/// missing values it leaves out and the shares it can't write. `None` for `l`: its layer, its map or
/// its map frame is gone.
pub fn bivariate_said(l: Option<&Layer>, key: &BivariateKey, name: &str) -> Vec<Note> {
    let empty = |why: String| format!("the bivariate key \"{name}\" draws an empty placeholder: {why}");
    let Some(l) = l else {
        let gone = empty(format!("its map frame shows no layer '{}'", key.layer));
        return vec![Note::loss(LossCode::DroppedReference, gone)];
    };
    let grid = match bivariate_grid(l, &key.x_classes, &key.y_classes) {
        Ok(grid) if grid.all_off() => return vec![empty(format!("every class of '{}' is switched off", l.name)).into()],
        Ok(grid) => grid,
        Err(why) => return vec![Note::loss(LossCode::DroppedColorKey, empty(why))],
    };
    let mut said: Vec<Note> = Vec::new();
    let cells = |n: usize| if n == 1 { "an empty outlined cell" } else { "empty outlined cells" };
    let (n, names) = grid.named(|c| *c == BivariateCell::Missing);
    if n > 0 {
        let combinations = if n == 1 { "combination" } else { "combinations" };
        said.push(
            format!("the bivariate key \"{name}\" draws {n} {combinations} with no class in '{}' as {}: {names}", l.name, cells(n)).into(),
        );
    }
    let (n, names) = grid.named(|c| matches!(c, BivariateCell::Off(_)));
    if n > 0 {
        said.push(
            format!(
                "the bivariate key \"{name}\" draws {n} class{} of '{}' switched off as {}, as the map draws none of their features: {names}",
                if n == 1 { "" } else { "es" },
                l.name,
                cells(n)
            )
            .into(),
        );
    }
    if grid.null {
        // Without its brackets, at which a notice would be cut (#4220).
        said.push(format!("the bivariate key \"{name}\" leaves out the Null class of '{}', whose features have no cell", l.name).into());
    }
    if key.shares
        && let Some(why) = shares_unread(l)
    {
        said.push(format!("the bivariate key \"{name}\" writes no shares: {why}").into());
    }
    said
}

/// Why the features of `l` can't be counted by class, when they can't: read a part at a time from
/// a source that isn't read whole for a page, or too many to class by an expression.
pub fn shares_unread(l: &Layer) -> Option<String> {
    let mut features = l.dataset.features.len();
    if l.dataset.windowed {
        let Some(source) = l.source.as_ref().and_then(|s| s.count_source()) else {
            return Some(format!("'{}' is read from its source a part at a time, so its features aren't counted", l.name));
        };
        features = source.info().count.map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX));
    }
    l.renderer.too_many_to_class(features).then(|| format!("'{}' has too many features to class by its expression", l.name))
}

/// Which order the key `name` of `l` has the classes of an axis in, where they are words with no
/// order given: a layer lists them by name unless told otherwise, so "High" comes before "Low".
pub fn bivariate_order_said(l: &Layer, key: &BivariateKey, name: &str) -> Option<String> {
    let grid = bivariate_grid(l, &key.x_classes, &key.y_classes).ok().filter(|g| !g.all_off())?;
    let axes = [("x", &grid.x), ("y", &grid.y)].into_iter().zip(grid.listed).filter(|(_, listed)| *listed);
    let (orders, keys): (Vec<String>, Vec<String>) =
        axes.map(|((axis, classes), _)| (format!("{} on {axis}", classes.join(", ")), format!("\"{axis}Classes\""))).unzip();
    (!orders.is_empty()).then(|| {
        format!(
            "the bivariate key \"{name}\" has the classes of '{}' in the order the layer lists them, low to high: {}; give {} for another order",
            l.name,
            orders.join(" and "),
            keys.join(" and ")
        )
    })
}

#[cfg(test)]
mod tests {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};

    use super::*;
    use crate::Symbol;

    /// A polygon layer "Two" drawn by Unique Values, its classes `values`, the i-th of red `i`.
    fn layer(values: &[&str]) -> Layer {
        let mut d = Dataset::new("Two", GeometryType::Polygon, vec![Field::new("class", FieldType::Text)]);
        for (i, v) in values.iter().enumerate() {
            let at = |x: f64, y: f64| Coord::new(i as f64 + x, y);
            let square = Geometry::Polygon(vec![vec![vec![at(0.0, 0.0), at(0.9, 0.0), at(0.9, 1.0), at(0.0, 0.0)]]]);
            d.push(Some(square), vec![Value::Text((*v).into())]);
        }
        let mut l = Layer::new(1, d);
        let base = Symbol::default_for(GeometryType::Polygon, 0);
        let symbol = |i: usize| Symbol { fill: Rgba::rgb(i as u8, 0, 0), ..Symbol::default_for(GeometryType::Polygon, 0) };
        let mut r = Renderer::unique(&l.dataset, &[], "class", crate::Ramp::Ember, base).unwrap();
        let Renderer::Unique { classes, .. } = &mut r else { panic!("{r:?}") };
        *classes = values.iter().enumerate().map(|(i, v)| (v.to_string(), symbol(i))).collect();
        l.renderer = r;
        l
    }

    fn texts(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// The axes of `values`, and each cell's class (its place in `values`).
    fn read(values: &[&str]) -> Result<(Vec<String>, Vec<String>, Vec<Option<usize>>), String> {
        let grid = bivariate_grid(&layer(values), &[], &[])?;
        let class = |c: &BivariateCell| match c {
            BivariateCell::Class(i, colour) => {
                assert_eq!(usize::from(colour.r()), *i, "the class's own colour");
                Some(*i)
            }
            _ => None,
        };
        Ok((grid.x, grid.y, grid.cells.iter().map(class).collect()))
    }

    #[test]
    fn nine_classes_fill_a_grid_with_x_to_the_right_and_y_upward() {
        // Listed out of order: "2-1" is the second column of the bottom row.
        let (x, y, cells) = read(&["3-3", "2-1", "1-1", "1-2", "3-1", "2-2", "1-3", "3-2", "2-3"]).unwrap();
        assert_eq!((x, y), (texts(&["1", "2", "3"]), texts(&["1", "2", "3"])));
        assert_eq!(cells, [2, 1, 4, 3, 5, 7, 6, 8, 0].map(Some));
    }

    #[test]
    fn numbers_go_by_value_and_words_as_the_layer_lists_its_classes() {
        let (x, y, _) = read(&["10|High", "9|High", "10|Low", "9|Low"]).unwrap();
        assert_eq!((x, y), (texts(&["9", "10"]), texts(&["High", "Low"])));
        let mut l = layer(&["Low|a", "Medium|a", "High|a", "Low|b"]);
        let x = |l: &Layer, given: &[&str]| bivariate_grid(l, &texts(given), &[]).map(|g| g.x);
        assert_eq!(x(&l, &[]).unwrap(), texts(&["High", "Low", "Medium"]));
        assert_eq!(x(&l, &["Low", "Medium", "High"]).unwrap(), texts(&["Low", "Medium", "High"]));
        // Listed by hand, as the layer keeps them.
        let Renderer::Unique { keep_order, .. } = &mut l.renderer else { panic!() };
        *keep_order = true;
        assert_eq!(x(&l, &[]).unwrap(), texts(&["Low", "Medium", "High"]));
        let refused = "xClasses names each class 'Two' has on that axis once, low to high: Low, Medium, High";
        for wrong in [&["Low", "High"][..], &["Low", "Medium", "Top"], &["Low", "Medium", "High", "High"], &["Low", "Low", "High"]] {
            assert_eq!(x(&l, wrong).unwrap_err(), refused, "{wrong:?}");
        }
    }

    #[test]
    fn the_mark_is_one_that_splits_every_class_in_two() {
        // A dash inside a part, a space round the mark, and a decimal point.
        assert_eq!(read(&["0-10|a", "10-20|a", "0-10|b"]).unwrap().0, texts(&["0-10", "10-20"]));
        assert_eq!(read(&["Very low - a", "Low - a", "Low - b"]).unwrap().0, texts(&["Low", "Very low"]));
        assert_eq!(read(&["1.1", "1.2", "2.1"]).unwrap().1, texts(&["1", "2"]));
        // Both leave two cells empty: "_" is seldom inside a part, and "-" often.
        assert_eq!(read(&["0-10_High", "10-20_Low"]).unwrap().0, texts(&["0-10", "10-20"]));
        // "_" would leave one class on x, so "-" is taken.
        assert_eq!(read(&["c_1-1", "c_2-1", "c_1-2"]).unwrap().0, texts(&["c_1", "c_2"]));
    }

    /// Of the marks that split every class, the one that leaves the fewest cells empty.
    #[test]
    fn a_mark_inside_a_part_doesnt_split_it() {
        // Each x by each y, joined by the mark between.
        for (x, mark, y) in [
            (["0-10", "10-20"], "_", ["High", "Low"]),
            (["0-10", "10-20"], " ", ["High", "Low"]),
            (["0-10", "10-20"], ",", ["High", "Low"]),
            (["-10-0", "0-10"], "_", ["High", "Low"]),
            (["High", "Low"], "_", ["0-10", "10-20"]),
            (["0-10", "10-20"], "_", ["0-5", "5-15"]),
            (["Arid", "Semi-arid"], "_", ["High", "Low"]),
            (["Semi-arid", "Sub-humid"], "_", ["High", "Low"]),
            (["1", "2"], "_", ["-2", "-1"]),
            (["-2", "-1"], ",", ["-2", "-1"]),
            (["1.5", "2.5"], "-", ["10", "20"]),
            (["0-14", "65+"], "_", ["High", "Low"]),
            (["1", "2"], "-", ["1", "2"]),
            (["High", "Low"], "-", ["High", "Low"]),
            (["A", "B"], " ", ["C", "D"]),
        ] {
            let values: Vec<String> = x.iter().flat_map(|x| y.iter().map(move |y| format!("{x}{mark}{y}"))).collect();
            let grid = bivariate_grid(&layer(&values.iter().map(String::as_str).collect::<Vec<_>>()), &[], &[]).unwrap();
            assert_eq!((grid.separator.to_string().as_str(), grid.x, grid.y), (mark, texts(&x), texts(&y)), "{values:?}");
            assert!(!grid.cells.contains(&BivariateCell::Missing), "{values:?}");
        }
    }

    /// Decimals and names of two words also split in two: a layer of them is taken when named, not
    /// as a new key's own choice.
    #[test]
    fn a_new_key_doesnt_take_a_layer_of_one_variable() {
        for (values, taken) in [
            (&["1.1", "1.2", "2.1"][..], false),
            (&["Dry forest", "Dry grass", "Wet forest"], false),
            (&["0-10 High", "0-10 Low", "10-20 High"], true),
            (&["1-1", "1-2", "2-1"], true),
        ] {
            let mut map = Map::new("m");
            map.layers.push(layer(values));
            assert_eq!(bivariate_layer(&map).is_some(), taken, "{values:?}");
            assert!(bivariate_grid(&map.layers[0], &[], &[]).is_ok(), "{values:?}");
        }
    }

    #[test]
    fn the_null_class_is_left_out_and_said() {
        let mut l = layer(&["1-1", "2-1", "1-2", "2-2", "<Null>"]);
        let key = BivariateKey::new(1, "Two".into());
        let left_out = "the bivariate key \"K\" leaves out the Null class of 'Two', whose features have no cell";
        assert_eq!(bivariate_grid(&l, &[], &[]).unwrap().cells.len(), 4);
        assert_eq!(bivariate_said(Some(&l), &key, "K"), [left_out]);
        assert_eq!(rustgis_data::diagnostics::redact(left_out), left_out, "said whole");
        let Renderer::Unique { off, .. } = &mut l.renderer else { panic!() };
        off.insert("<Null>".into());
        assert_eq!(bivariate_said(Some(&l), &key, "K"), [""; 0]);
    }

    #[test]
    fn the_order_of_words_is_said_and_that_of_numbers_or_one_given_isnt() {
        let l = layer(&["High|1", "Low|1", "Medium|2"]);
        let mut key = BivariateKey::new(1, "Two".into());
        let said = "the bivariate key \"K\" has the classes of 'Two' in the order the layer lists them, low to high: High, Low, Medium on x; \
                    give \"xClasses\" for another order";
        assert_eq!(bivariate_order_said(&l, &key, "K").as_deref(), Some(said));
        key.x_classes = texts(&["Low", "Medium", "High"]);
        assert_eq!(bivariate_order_said(&l, &key, "K"), None);
        let both = bivariate_order_said(&layer(&["b|d", "a|c"]), &BivariateKey::new(1, "Two".into()), "K").unwrap();
        assert!(both.ends_with("low to high: a, b on x and c, d on y; give \"xClasses\" and \"yClasses\" for another order"), "{both}");
    }

    #[test]
    fn a_layer_that_doesnt_fit_is_refused_saying_why() {
        let why = |values: &[&str]| read(values).unwrap_err();
        assert!(
            why(&["1-1", "2-1", "forest"]).contains("don't all split in two at one mark ('forest')"),
            "{}",
            why(&["1-1", "2-1", "forest"])
        );
        assert!(why(&["1-1", "2-1-3", "2-2"]).contains("don't all split in two at one mark"));
        assert!(
            why(&["1-1", "2-1"]).starts_with("'Two' has 1 class on the y axis, its class values split at \"-\""),
            "{}",
            why(&["1-1", "2-1"])
        );
        let seven: Vec<String> = (0..7).flat_map(|x| [format!("{x}-1"), format!("{x}-2")]).collect();
        let seven: Vec<&str> = seven.iter().map(String::as_str).collect();
        assert!(why(&seven).contains("7 classes on the x axis"));
        let many: Vec<String> = (0..40).map(|x| format!("{x}-1")).collect();
        assert!(why(&many.iter().map(String::as_str).collect::<Vec<_>>()).contains("has over 36 classes"));
        assert!(why(&["1-1", "1 - 1", "2-2"]).contains("two classes for one cell"));
        assert!(why(&[]).contains("with no classes"));
        let mut l = layer(&["1-1", "2-2"]);
        l.fill_layers = vec![Default::default()];
        assert!(bivariate_grid(&l, &[], &[]).unwrap_err().contains("stacked strokes or fills"));
        l.renderer = Renderer::Single(Symbol::default_for(GeometryType::Polygon, 0));
        l.fill_layers.clear();
        assert_eq!(bivariate_grid(&l, &[], &[]).unwrap_err(), format!("'Two' is drawn by a single symbol: {BIVARIATE_SHOWS}"));
    }

    /// Colours an expression sets aren't the classes': refused where they would be the key's.
    #[test]
    fn colours_set_by_an_expression_are_refused() {
        let mut l = layer(&["1-1", "2-1", "2-2"]);
        let fits = |l: &Layer| bivariate_grid(l, &[], &[]).map(|_| ());
        let red = Some("'#ff0000'".to_string());
        // The outline alone, which the key doesn't show, and an expression that draws nothing.
        l.symbol_by.stroke = red.clone();
        l.symbol_by.fill = Some("gone_field".into());
        assert_eq!(fits(&l), Ok(()));
        l.symbol_by.fill = red;
        let why = format!("'Two' has its colours set by an expression (layer.symbolBy), which a key doesn't follow: {BIVARIATE_SHOWS}");
        assert_eq!(fits(&l), Err(why.clone()));
        // Without a fill, a class shows its outline's colour; the Null class has no cell to show it.
        l.symbol_by.fill = None;
        let Renderer::Unique { classes, .. } = &mut l.renderer else { panic!() };
        classes.push((NULL_CLASS.into(), Symbol { fill: Rgba([0, 0, 0, 0]), ..Symbol::default_for(GeometryType::Polygon, 0) }));
        assert_eq!(fits(&l), Ok(()));
        let Renderer::Unique { classes, .. } = &mut l.renderer else { panic!() };
        classes[0].1.fill = Rgba([0, 0, 0, 0]);
        assert_eq!(fits(&l), Err(why));
    }

    #[test]
    fn a_point_layer_drawn_with_images_is_refused() {
        use crate::symbology::{Marker, Picture};
        let mut l = layer(&["1-1", "2-1", "2-2"]);
        let mut points = Layer::new(2, Dataset::new("Dots", GeometryType::Point, vec![Field::new("class", FieldType::Text)]));
        points.renderer = l.renderer.clone();
        assert!(bivariate_grid(&points, &[], &[]).is_ok());
        for l in [&mut points, &mut l] {
            let Renderer::Unique { classes, .. } = &mut l.renderer else { panic!() };
            classes[1].1.marker = Marker::Picture(Picture::new("iVBORw0KGgo="));
        }
        let why = format!("'Dots' is drawn with image markers, which don't show their classes' colours: {BIVARIATE_SHOWS}");
        assert_eq!(bivariate_grid(&points, &[], &[]).map(|_| ()), Err(why));
        // A polygon is drawn with no marker.
        assert!(bivariate_grid(&l, &[], &[]).is_ok());
    }

    /// An order past what is kept of it is counted as cut, as a text is.
    #[test]
    fn a_file_with_too_long_an_order_is_said_to_be_cut() {
        let mut key = BivariateKey::new(1, "Two".into());
        key.y_classes = vec!["Low".to_string(); 7];
        assert!(!key.clamp());
        key.y_classes = vec!["Low".to_string(); 8];
        assert!(key.clamp());
        assert_eq!(key.y_classes.len(), 7);
    }

    #[test]
    fn empty_cells_are_said() {
        let mut l = layer(&["1-1", "2-1", "2-2"]);
        let key = BivariateKey::new(1, "Two".into());
        let missing = "the bivariate key \"K\" draws 1 combination with no class in 'Two' as an empty outlined cell: 1-2";
        assert_eq!(bivariate_said(Some(&l), &key, "K"), [missing]);
        let off = |l: &mut Layer, values: &[&str]| {
            let Renderer::Unique { off, .. } = &mut l.renderer else { panic!() };
            *off = values.iter().map(|v| v.to_string()).collect();
        };
        off(&mut l, &["2-1"]);
        let switched = "the bivariate key \"K\" draws 1 class of 'Two' switched off as an empty outlined cell, as the map draws none of \
                        their features: 2-1";
        assert_eq!(bivariate_said(Some(&l), &key, "K"), [missing, switched]);
        off(&mut l, &["1-1", "2-1", "2-2"]);
        let none = "the bivariate key \"K\" draws an empty placeholder: every class of 'Two' is switched off";
        assert_eq!(bivariate_said(Some(&l), &key, "K"), [none]);
    }

    #[test]
    fn shares_that_cant_be_counted_are_said() {
        let mut l = layer(&["1-1", "2-1", "1-2", "2-2"]);
        let said = |l: &Layer, shares: bool| bivariate_said(Some(l), &BivariateKey { shares, ..BivariateKey::new(1, "Two".into()) }, "K");
        assert_eq!(said(&l, true), [""; 0]);
        let Renderer::Unique { expression, .. } = &mut l.renderer else { panic!() };
        *expression = Some("class".into());
        assert_eq!(said(&l, true), [""; 0], "few enough to class");
        // Past the steps classing by an expression may take.
        let row = l.dataset.features.iter().next().unwrap().clone();
        l.dataset.features = vec![row; crate::symbology::MAX_LEGEND_STEPS / 4 + 1].into();
        let many = "the bivariate key \"K\" writes no shares: 'Two' has too many features to class by its expression";
        assert_eq!(said(&l, true), [many]);
        // Read a part at a time, from no source that can be read whole.
        l.dataset.windowed = true;
        let part =
            "the bivariate key \"K\" writes no shares: 'Two' is read from its source a part at a time, so its features aren't counted";
        assert_eq!(said(&l, true), [part]);
        assert_eq!(said(&l, false), [""; 0], "none asked for");
    }

    #[test]
    fn shares_add_up_to_a_hundred_percent_of_the_classes_drawn() {
        let mut l = layer(&["1-1", "2-1", "1-2", "2-2"]);
        let grid = bivariate_grid(&l, &[], &[]).unwrap();
        // The fallback's features, last, are no cell's.
        assert_eq!(grid.shares(&[1, 1, 1, 0, 50]), [Some(334), Some(333), Some(333), Some(0)]);
        assert_eq!(grid.shares(&[0, 0, 0, 0, 9]), [Some(0); 4]);
        assert_eq!(grid.shares(&[u64::MAX, u64::MAX, 0, 0]), [Some(500), Some(500), Some(0), Some(0)]);
        let Renderer::Unique { off, .. } = &mut l.renderer else { panic!() };
        off.insert("2-2".into());
        assert_eq!(bivariate_grid(&l, &[], &[]).unwrap().shares(&[1, 1, 2, 4]), [Some(250), Some(250), Some(500), None]);
    }
}
