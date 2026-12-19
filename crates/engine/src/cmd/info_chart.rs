//! `info.chart` reads a layer for the Infographics pane (#3678). Scatter plots keep each row's
//! pair of numeric values together. Bars count features or aggregate a field by group.
//!
//! Its scope is given, never guessed: the whole layer, or only the features in view. Either way it
//! reads the features the layer's definition query keeps, as the map draws them. The bars are a
//! layout chart's ([`rustgis_map::layout::grouped_bars`]): the largest first, those past the limit
//! gathered in a last Other bar, so no bar is left out.
//!
//! The work grows with the rows, so the desktop app does it on a thread of its own first
//! ([`chart_ahead`]), with progress and **Cancel**, and the command takes that result as it lands;
//! a layer changed meanwhile is told to ask again rather than counted again here, which would hold
//! the window. A view that moved meanwhile is not: the answer is of the view it was asked in, which
//! its `extent` gives, so the pane that asked can tell and ask again. Synchronous Session adapters
//! (scripts, the command line, the embedded assistant) count on their caller's thread. A registered
//! window owner refuses an unprepared inline count instead of holding the window. The browser has
//! one thread.
//!
//! It holds a byte per feature while it reads (which rows it counts), when the layer has a
//! definition query or the scope is the view, besides what a layout's grouped chart holds: a tally
//! per value of the group field. The rows are shared with the layer, not copied, unless the layer
//! is edited while a read ahead runs: the edit then copies them and the read keeps the rows it
//! began with until it ends, as `table.statistics`' read does, and Undo's memory budget counts them
//! meanwhile ([`crate::undo_memory::ReadRows`]).

use rustgis_data::Dataset;
use rustgis_data::loss::{LossCode, Note};
use rustgis_geom::Extent;
use rustgis_map::layout::{CHART_BARS, MAX_CHART_BARS, TOO_MANY_VALUES, grouped_bars_within};
use rustgis_map::report::StatKind;
use serde_json::{Value, json};

use super::ps;
use crate::{CmdResult, Session};

/// What a count stopped by Cancel says.
const CANCELLED: &str = "the chart was cancelled";

/// What a request asks for, checked against the layer: which layer, fields and rows.
struct Target {
    id: u32,
    layer: String,
    /// The X and Y fields of a scatter, which reads pairs with no group or statistic; none for
    /// bars.
    axes: Option<(String, String)>,
    group: String,
    /// The numeric field its statistic reads; none for a count, which reads no number.
    field: Option<String>,
    statistic: StatKind,
    bars: usize,
    /// Scoped to the view: the view when asked, in the layer's own coordinates, as its features'
    /// boxes are, and in longitude/latitude for the answer. None for the whole layer.
    view: Option<(Extent, Extent)>,
    /// The layer's definition query when asked.
    query: Option<String>,
}

fn resolve(s: &Session, p: &Value) -> Result<Target, String> {
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    if l.is_raster() || l.graphics {
        return Err(format!("{}: a chart is of the fields of a feature layer", l.name));
    }
    let ds = &l.dataset;
    if ds.windowed {
        return Err(format!("{}: load all its features first (Layers › Load All Features), so the chart covers them all", l.name));
    }
    let named = |key: &str| ps(p, key).filter(|f| !f.trim().is_empty());
    // The name as given first, so that " region " beside "region" is the field it names; looked
    // up as the chart reads it (`field_index`), so the field it says is the one it read.
    let field_of = |name: &str| {
        ds.field_index(name)
            .or_else(|| ds.field_index(name.trim()))
            .and_then(|i| ds.fields.get(i))
            .ok_or_else(|| rustgis_data::error::ErrorCode::FieldNotFound.message(format!("{}: no field named '{}'", l.name, name.trim())))
    };
    let axes = match p.get("form").and_then(Value::as_str) {
        Some("scatter") => {
            for key in ["group", "statistic", "bars", "field"] {
                if p.get(key).is_some_and(|v| !v.is_null()) {
                    return Err(format!("scatter takes x and y, not {key}"));
                }
            }
            let axis = |key: &str| -> Result<String, String> {
                let field = field_of(named(key).ok_or_else(|| format!("give a numeric {key} field"))?)?;
                if !field.ty.is_numeric() {
                    return Err(format!("{}: {} is not numeric", l.name, field.name));
                }
                Ok(field.name.clone())
            };
            Some((axis("x")?, axis("y")?))
        }
        Some("bar") => None,
        None if p.get("form").is_none_or(Value::is_null) => None,
        _ => return Err("form is bar or scatter".into()),
    };
    let (group, statistic, field) = if axes.is_some() {
        (String::new(), StatKind::Count, None)
    } else {
        for key in ["x", "y"] {
            if p.get(key).is_some_and(|v| !v.is_null()) {
                return Err(format!("{key} requires form \"scatter\""));
            }
        }
        let group = field_of(named("group").ok_or("give the field to group by (\"group\")")?)?.name.clone();
        let statistic = match p.get("statistic").filter(|v| !v.is_null()) {
            None => StatKind::Count,
            Some(v) => v.as_str().and_then(StatKind::from_code).ok_or("statistic is count, sum, mean, min or max")?,
        };
        let field = match (statistic, named("field")) {
            (StatKind::Count, _) => None,
            (_, None) => return Err(format!("give the numeric field to take the {} of (\"field\")", statistic.code())),
            (_, Some(name)) => {
                let f = field_of(name)?;
                if !f.ty.is_numeric() {
                    return Err(format!("{}: '{}' isn't a numeric field, so it has no {}", l.name, f.name, statistic.code()));
                }
                Some(f.name.clone())
            }
        };
        (group, statistic, field)
    };
    let view = match p.get("scope").filter(|v| !v.is_null()).map(Value::as_str) {
        None | Some(Some("layer")) => None,
        Some(Some("view")) => {
            let lonlat = super::workspace::view_extent(s);
            // Refused, not an empty view (`extent_from_lonlat` gives one), when the view can't be
            // given in the layer's coordinates: no feature would be counted, and nothing would say why.
            let to = rustgis_data::raster::Crs::LonLat.to(ds.coord_crs()).map_err(|e| {
                format!("{}: the view can't be given in the layer's coordinates, so it can't be charted in view: {e}", l.name)
            })?;
            Some((to.unnoted().extent(&lonlat), lonlat))
        }
        Some(_) => return Err("scope is \"layer\" (the whole layer) or \"view\" (the features in view)".into()),
    };
    let bars = match p.get("bars").filter(|v| !v.is_null()) {
        None => CHART_BARS,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (1..=MAX_CHART_BARS).contains(n))
            .ok_or_else(|| format!("bars is a whole number from 1 to {MAX_CHART_BARS}"))?,
    };
    Ok(Target { id, layer: l.name.clone(), axes, group, field, statistic, bars, view, query: l.definition_query.clone() })
}

/// An answer, and what it says to the user.
struct Done {
    answer: Value,
    /// What the chart left out, each with its code: every one is a real loss.
    notices: Vec<Note>,
    /// Why the layer's definition query doesn't read, when it doesn't: the chart is of every
    /// feature then, as the map draws them, and says so.
    query_error: Option<String>,
}

/// Reads the bars, or a scatter's pairs, `t` asks for from `ds`, looking at Cancel as it goes: every 1024 rows while it
/// marks the rows it counts (with progress), then as a layout's chart does while it tallies them.
/// Ordering the bars once they are read is one step, without a look.
fn gather(ds: &Dataset, t: &Target) -> Result<Done, String> {
    gather_within(ds, t, None)
}

/// [`gather`] with the chart's tally held to `tally_cap` bytes (`None`: what memory gives it): a group field with more distinct values
/// than that holds is refused, with the way out (#4191).
fn gather_within(ds: &Dataset, t: &Target, tally_cap: Option<usize>) -> Result<Done, String> {
    let rows = ds.features.len();
    // A query that doesn't read keeps every feature, as the map draws them all then.
    let (query, query_error) = match rustgis_data::rows::Query::compile(t.query.as_deref(), ds) {
        Ok(query) => (Some(query).filter(rustgis_data::rows::Query::is_filtered), None),
        Err(e) => (None, Some(e)),
    };
    let env = rustgis_data::query::Env::default();
    let in_scope = |row: usize| {
        query.as_ref().is_none_or(|q| q.matches(ds, row, &env))
            && t.view.as_ref().is_none_or(|(view, _)| ds.features.geometry(row).is_some_and(|g| g.extent().intersects(view)))
    };
    if let Some((x, y)) = &t.axes {
        let xi = ds.field_index(x).ok_or("missing X field")?;
        let yi = ds.field_index(y).ok_or("missing Y field")?;
        // Bound both the JSON reply and the work to paint it on each frame.
        const LIMIT: usize = 4096;
        let mut points = Vec::new();
        let mut skipped = 0usize;
        rustgis_data::progress::begin(rows);
        for row in 0..rows {
            if row % 1024 == 0 {
                rustgis_data::progress::step((rows - row).min(1024)).map_err(|_| CANCELLED.to_string())?;
            }
            if !in_scope(row) {
                continue;
            }
            let number = |i| ds.value(row, i).as_f64().filter(|v| v.is_finite());
            if let (Some(a), Some(b)) = (number(xi), number(yi)) {
                if points.len() >= LIMIT {
                    let action = if t.view.is_some() { "zoom in" } else { "choose In view" };
                    return Err(format!("Scatter chart exceeds {LIMIT} points. Filter the layer or {action}."));
                }
                points.push(json!([a, b]));
            } else {
                skipped += 1;
            }
        }
        let mut notices = Vec::new();
        if skipped > 0 {
            notices.push(Note::loss(
                LossCode::DroppedValue,
                format!("{}: {skipped} features without a finite pair in '{x}' and '{y}' left out of the chart", t.layer),
            ));
        }
        let features = points.len() + skipped;
        let mut answer = json!({"layer":t.layer,"layerId":t.id,"form":"scatter","x":x,"y":y,"features":features,"skipped":skipped,
            "scope":if t.view.is_some() {"view"} else {"layer"}, "extent":t.view.as_ref().map(|(_,e)| [e.min_x,e.min_y,e.max_x,e.max_y])});
        answer["points"] = Value::Array(points);
        return Ok(Done { answer, notices, query_error });
    }
    let kept: Option<Vec<bool>> = if query.is_none() && t.view.is_none() {
        None
    } else {
        let mut kept = Vec::with_capacity(rows);
        rustgis_data::progress::begin(rows);
        for row in 0..rows {
            if row % 1024 == 0 {
                rustgis_data::progress::step((rows - row).min(1024)).map_err(|_| CANCELLED.to_string())?;
            }
            kept.push(in_scope(row));
        }
        Some(kept)
    };
    let features = kept.as_ref().map_or(rows, |k| k.iter().filter(|k| **k).count());
    // A count reads no number: its field is only looked up, so the group's own stands in.
    let field = t.field.as_deref().unwrap_or(&t.group);
    // The fields were checked against these rows, so no bars is a read stopped by Cancel.
    let data = grouped_bars_within(ds, kept.as_deref(), &t.group, field, t.statistic, t.bars, tally_cap).ok_or(CANCELLED)?;
    if data.too_many_values {
        return Err(format!("{}: '{}' {TOO_MANY_VALUES}", t.layer, t.group));
    }
    let bars: Vec<Value> = data.bars.iter().map(|(value, label)| json!({"label": label, "value": value})).collect();
    let mut notices = Vec::new();
    if data.no_number > 0 {
        notices.push(Note::loss(
            LossCode::DroppedValue,
            format!("{}: {} feature(s) with no number in '{field}' left out of the chart", t.layer, data.no_number),
        ));
    }
    if data.out_of_range > 0 {
        notices.push(Note::loss(
            LossCode::DroppedCalculationResult,
            format!(
                "{}: {} bar(s) left out of the chart: the {} of '{field}' is past a number's range (about 1.8e308)",
                t.layer,
                data.out_of_range,
                t.statistic.code()
            ),
        ));
    }
    let answer = json!({
        "layer": t.layer, "layerId": t.id, "group": t.group, "field": t.field, "statistic": t.statistic.code(),
        "scope": if t.view.is_some() { "view" } else { "layer" },
        "extent": t.view.as_ref().map(|(_, e)| [e.min_x, e.min_y, e.max_x, e.max_y]), "features": features, "bars": bars,
        "noNumber": data.no_number, "outOfRange": data.out_of_range,
    });
    Ok(Done { answer, notices, query_error })
}

/// The key a chart read ahead is taken by (see [`super::reads`]).
fn ahead_key(id: u32) -> String {
    format!("info.chart:{id}")
}

/// A chart read ahead: the rows it read (shared with the layer, not copied), what it was asked and
/// what it found.
struct ChartAhead {
    dataset: Dataset,
    target: Target,
    done: Result<Done, String>,
    /// Keeps the rows counted in Undo's memory budget while the read holds them.
    _retained: crate::undo_memory::ReadRows,
}

impl ChartAhead {
    /// Whether it read `l` as it is, for the request as it is now: the same rows (the same
    /// allocation: an edit copies them), fields and definition query. Scoped to the view, the view
    /// it read is the one it was asked in, whatever the view is now: its answer says which. It is
    /// of the layer's coordinates as they were then, so not of a layer whose coordinate system
    /// was defined since (Define Projection changes no row); the whole layer reads no coordinate.
    fn of(&self, l: &rustgis_map::Layer, t: &Target) -> bool {
        let asked = &self.target;
        (asked.id, &asked.layer, &asked.group, &asked.field) == (t.id, &t.layer, &t.group, &t.field)
            && (asked.statistic, asked.bars, &asked.query) == (t.statistic, t.bars, &t.query)
            && asked.axes == t.axes
            && asked.view.is_some() == t.view.is_some()
            && (asked.view.is_none() || l.dataset.coord_crs() == self.dataset.coord_crs())
            && l.dataset.features.shares(&self.dataset.features)
            && l.dataset.fields == self.dataset.fields
    }
}

/// The read `info.chart` makes before it runs in the desktop app: on a thread of its own with
/// progress and Cancel. A request that is wrong gives nothing: the command says why.
pub(crate) fn chart_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    let target = resolve(s, p).ok()?;
    let dataset = s.map().layer(target.id)?.dataset.clone();
    let retained = s.undo_memory.readers().retain(dataset.features.pieces().collect());
    Some(super::reads::ahead("Chart a Layer", ahead_key(target.id), move || {
        let done = gather(&dataset, &target);
        ChartAhead { dataset, target, done, _retained: retained }
    }))
}

/// Synchronous dispatch can't move a borrowed Session to a worker, nor answer later. The desktop
/// app prepares the read before dispatch ([`chart_ahead`]); other synchronous adapters must run
/// off their window thread, as `table.statistics` asks of them.
pub(super) fn run(s: &mut Session, p: &Value) -> CmdResult {
    let target = resolve(s, p)?;
    let ahead = super::reads::take::<ChartAhead>(s, &ahead_key(target.id));
    #[cfg(not(target_arch = "wasm32"))]
    if ahead.is_none() && s.statistics_window_thread == Some(std::thread::current().id()) {
        return Err("a chart of a layer needs the desktop background read queue; use Chart this layer in the Infographics pane".into());
    }
    let l = s.map().layer(target.id).ok_or("no such layer")?;
    let done = match ahead {
        Some(a) if a.of(l, &target) => a.done?,
        // Reading again here would hold the window: the read made on its thread is dropped.
        Some(_) => return Err(format!("{}: the layer changed while the chart was read: ask again", l.name)),
        None => gather(&l.dataset, &target)?,
    };
    for n in done.notices {
        s.say(n);
    }
    if let Some(error) = done.query_error {
        use crate::notice_text::NoticeText;
        let detail = NoticeText::format("{layer}: {error}", [("layer", target.layer.into()), ("error", error.into())]);
        if let Some(notice) = NoticeText::unreadable_queries(1, vec![detail]) {
            s.notify_loss(LossCode::AssumedNoQuery, notice);
        }
    }
    Ok(done.answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{Field, FieldType, GeometryType, Value as Data};

    /// A layer of `n` features, each with an `id` of its own and one of three `kind`s.
    fn parcels(n: usize) -> Dataset {
        let fields = vec![Field::new("id", FieldType::Text), Field::new("kind", FieldType::Text)];
        let mut ds = Dataset::new("Parcels", GeometryType::None, fields);
        for i in 0..n {
            ds.push(None, vec![Data::Text(format!("id-{i}")), Data::Text(format!("k{}", i % 3))]);
        }
        ds
    }

    fn target(group: &str) -> Target {
        Target {
            id: 1,
            layer: "Parcels".into(),
            axes: None,
            group: group.into(),
            field: None,
            statistic: StatKind::Count,
            bars: CHART_BARS,
            view: None,
            query: None,
        }
    }

    /// A group field with a value for every feature is refused past the tally's limit, with the way
    /// out and nothing said of bars; a field with a few values is not, however many features (#4191).
    #[test]
    fn a_chart_past_the_tally_limit_is_refused_with_the_way_out() {
        let ds = parcels(2000);
        let limit = Some(100 * 192);
        let Err(error) = gather_within(&ds, &target("id"), limit) else { panic!("a value per feature was charted") };
        assert_eq!(
            error,
            "Parcels: 'id' has more distinct values than this computer can tally now: group by a field with fewer values, or filter first"
        );
        let done = gather_within(&ds, &target("kind"), limit).unwrap();
        assert_eq!(done.answer["bars"].as_array().map(Vec::len), Some(3));
        assert!(done.notices.is_empty());
        let roomy = gather_within(&ds, &target("id"), Some(1 << 30)).unwrap();
        assert_eq!(roomy.answer["bars"].as_array().map(Vec::len), Some(CHART_BARS));
    }
}
