//! Compare Repairs (#2003): a read-only table of the invalid features, each with what Repair
//! Geometry ([`crate::repair`]) would make of it under each rule, so the rule can be chosen before
//! the layer is repaired. Nothing of the input is changed or copied but each feature's id.
use super::check_geometry::{features, joined};
use super::repair_geometry::repairs_names;
use super::*;
use crate::repair::{self, Outcome, Rule};

const TOOL: &str = "Compare Repairs";
/// The rows compared at a time: their results are kept only for the invalid features, so a layer
/// of millions of valid rows never holds a result for each.
const CHUNK: usize = 4096;

/// What one rule makes of a feature.
enum Made<'a> {
    /// Left as it was (too complex, out of memory, or the repair failed): nothing to measure.
    Kept,
    /// Its geometry once repaired, or none when it can't be repaired.
    Shape(Option<Cow<'a, Geometry>>),
}

impl<'a> Made<'a> {
    fn of(outcome: Outcome, g: Option<&'a Geometry>) -> Made<'a> {
        match outcome {
            // Not reached for a feature the other rule finds invalid (both check it the same way).
            Outcome::Valid => Made::Shape(g.map(Cow::Borrowed)),
            Outcome::Repaired(r) => Made::Shape(Some(Cow::Owned(r.geometry))),
            Outcome::Gone(_) | Outcome::GoneAfterDuplicates { .. } => Made::Shape(None),
            Outcome::Kept(_) => Made::Kept,
        }
    }

    fn shape(&self) -> Option<Option<&Geometry>> {
        match self {
            Made::Kept => None,
            Made::Shape(g) => Some(g.as_deref()),
        }
    }
}

/// One rule's columns for a feature.
struct Side {
    repairs: String,
    area: Option<f64>,
    parts: Option<i64>,
    holes: Option<i64>,
}

/// One invalid feature's row, before it is made a feature of the output.
struct Row {
    id: u64,
    smh: Side,
    eo: Side,
    added: Option<f64>,
    removed: Option<f64>,
    differ: Option<bool>,
    /// Some area the row should have couldn't be measured on the ground.
    unmeasured: bool,
    /// The overlay finding what one rule's result adds to the other's failed or was too large.
    no_difference: bool,
}

/// The parts and holes of `g`: holes only for polygons. None for no geometry: no parts, and no
/// holes when `polygon`.
fn parts_holes(g: Option<&Geometry>, polygon: bool) -> (i64, Option<i64>) {
    let n = |k: usize| i64::try_from(k).unwrap_or(i64::MAX);
    match g {
        None => (0, polygon.then_some(0)),
        Some(Geometry::Polygon(polys)) => (n(polys.len()), Some(n(polys.iter().map(|r| r.len().saturating_sub(1)).sum()))),
        Some(Geometry::Line(parts)) => (n(parts.len()), None),
        Some(Geometry::MultiPoint(pts)) => (n(pts.len()), None),
        Some(Geometry::Point(_)) => (1, None),
    }
}

/// The ground area of `g` in square metres, given in longitude/latitude by `to`: none when it
/// can't be placed there.
fn ground_area(g: &Geometry, to: Option<&rustgis_data::raster::Reprojection>) -> Option<f64> {
    let ll = for_ground_measure(to?, g)?;
    if ll.ambiguous_area_rings() > 0 {
        return None;
    }
    Some(ground_area_perimeter(&ll).0).filter(|a| a.is_finite())
}

/// The table of the invalid features (the selected ones, or all) with, for each rule, what Repair
/// Geometry would write in `repairs`, the repaired area on the ground (m²), parts and holes; the
/// area Even-Odd adds to and takes from the Shells Minus Holes result; and whether the two differ.
pub(super) fn run(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    let ds = input(inp, p, "input")?;
    if ds.geometry_type == GeometryType::None {
        return Err(format!("{TOOL} needs a layer with geometry: '{}' is a table", ds.name));
    }
    let mut rows = rows(inp, p, "input", ds);
    rows.sort_unstable();
    rows.dedup();
    // Areas are measured on the ground, each result given in longitude/latitude: a local drawing
    // has no place there, and its rows have no areas (said below).
    let to = ds.lonlat_conversion();
    let no_place = to.as_ref().err().cloned();
    let to = to.ok();

    let fields = [
        ("feature", FieldType::Integer),
        ("smh_repairs", FieldType::Text),
        ("smh_area_m2", FieldType::Double),
        ("smh_parts", FieldType::Integer),
        ("smh_holes", FieldType::Integer),
        ("eo_repairs", FieldType::Text),
        ("eo_area_m2", FieldType::Double),
        ("eo_parts", FieldType::Integer),
        ("eo_holes", FieldType::Integer),
        ("eo_added_m2", FieldType::Double),
        ("eo_removed_m2", FieldType::Double),
        ("differ", FieldType::Boolean),
    ];
    let mut out = Dataset::new(out_name(p, format!("{}_repairs_compared", ds.name)), GeometryType::None, Vec::new());
    out.fields = fields.iter().map(|(name, kind)| Field::new(*name, *kind)).collect();

    let no_memory = |e: TryReserveError| format!("{TOOL}: not enough memory for the comparison: {e}");
    // Each chunk's rows become the table's features as the chunk is done, so the rows of every
    // invalid feature are never held beside the table, and each part of the table is packed as it
    // fills (as a reader's are).
    let mut list = rustgis_data::Features::default();
    let (mut differ, mut unknown, mut unmeasured, mut no_difference) = (0usize, 0usize, 0usize, 0usize);
    let float = |v: Option<f64>| v.map_or(Value::Null, Value::Float);
    let int = |v: Option<i64>| v.map_or(Value::Null, Value::Int);
    crate::control::begin(rows.len());
    for chunk in rows.chunks(CHUNK) {
        // Each feature on several cores for many (#1252), in their order, as on one thread.
        let made = crate::parallel::try_map_features(
            chunk,
            PARALLEL_FEATURES,
            |&row| ds.features.row(row).map_or(0, |f| f.coord_count()),
            || (),
            |_, _, row| compare(ds, *row, to.as_ref(), &web_has_room),
        )?;
        for r in made.into_iter().flatten() {
            differ += usize::from(r.differ == Some(true));
            unknown += usize::from(r.differ.is_none() && !r.no_difference);
            unmeasured += usize::from(r.unmeasured);
            no_difference += usize::from(r.no_difference);
            let mut attrs = Vec::new();
            attrs.try_reserve_exact(fields.len()).map_err(no_memory)?;
            attrs.extend([
                i64::try_from(r.id).map_or(Value::Null, Value::Int),
                Value::Text(r.smh.repairs),
                float(r.smh.area),
                int(r.smh.parts),
                int(r.smh.holes),
                Value::Text(r.eo.repairs),
                float(r.eo.area),
                int(r.eo.parts),
                int(r.eo.holes),
                float(r.added),
                float(r.removed),
                r.differ.map_or(Value::Null, Value::Bool),
            ]);
            if let Err(e) = list.try_push_parts(r.id, None, attrs) {
                drop(list);
                return Err(no_memory(e));
            }
        }
    }
    let invalid = list.len();
    out.features = list;

    let mut messages = vec![if rows.is_empty() {
        format!("{TOOL}: no features to compare")
    } else if invalid == 0 {
        format!("{TOOL}: no invalid features in {}: there is nothing to repair", features(rows.len()))
    } else {
        format!(
            "{TOOL}: {invalid} of {} {} invalid; Shells Minus Holes and Even-Odd would repair {differ} of them differently",
            features(rows.len()),
            if invalid == 1 { "is" } else { "are" }
        )
    }];
    if unknown > 0 {
        messages.push(format!(
            "{TOOL}: {} would be left as {} under at least one rule (too_complex or repair_failed in smh_repairs or eo_repairs), so differ is empty for {}",
            features(unknown),
            if unknown == 1 { "it is" } else { "they are" },
            if unknown == 1 { "it" } else { "them" }
        ));
    }
    if no_difference > 0 {
        messages.push(format!(
            "{TOOL}: what one rule's result adds to or takes from the other's couldn't all be found for {}: too complex, or the overlay failed; eo_added_m2 or eo_removed_m2 is empty where it wasn't found, and differ is empty unless the area that was found or the parts or holes show a difference",
            features(no_difference)
        ));
    }
    if unmeasured > 0 {
        let why = no_place.unwrap_or_else(|| "some of their places can't be given in longitude/latitude, their rings enclose no single area, or their areas aren't finite".to_string());
        messages.push(format!("{TOOL}: the areas of {} couldn't be measured on the ground ({why}) and are empty", features(unmeasured)));
    }
    Ok(ToolResult { findings: None, output: Output::Table(out), messages, losses: Vec::new() })
}

/// The row of feature `row` of `ds`, none when it is valid: each rule's repair, measured, and what
/// Even-Odd's result adds to and takes from Shells Minus Holes', asking `has_room` before the
/// overlay finds it ([`web_has_room`]; tests refuse it).
fn compare(
    ds: &Dataset,
    row: usize,
    to: Option<&rustgis_data::raster::Reprojection>,
    has_room: &dyn Fn(u64) -> bool,
) -> Result<Option<Row>, String> {
    let Some(f) = ds.features.row(row) else { return Ok(None) };
    let g = f.geometry();
    let first = repair::repair_by(g.as_deref(), Rule::ShellsMinusHoles, &web_has_room);
    if first == Outcome::Valid {
        return Ok(None);
    }
    let no_memory = |e: TryReserveError| format!("{TOOL}: not enough memory for the comparison: {e}");
    let smh_names = joined(&repairs_names(&first, Rule::ShellsMinusHoles), ", ").map_err(no_memory)?;
    // The rule decides only what is inside a polygon: a line or point is repaired the same way.
    let rings = matches!(g.as_deref(), Some(Geometry::Polygon(_)));
    // Measured as areas: polygons, and features of a polygon layer without geometry (none).
    let polygon = rings || (g.is_none() && ds.geometry_type == GeometryType::Polygon);
    let second = if rings { Some(repair::repair_by(g.as_deref(), Rule::EvenOdd, &web_has_room)) } else { None };
    let eo_names = match &second {
        Some(o) => joined(&repairs_names(o, Rule::EvenOdd), ", ").map_err(no_memory)?,
        None => smh_names.clone(),
    };
    let smh = Made::of(first, g.as_deref());
    let eo = second.map(|o| Made::of(o, g.as_deref()));
    let eo_shape = match &eo {
        Some(m) => m.shape(),
        None => smh.shape(),
    };
    let smh_shape = smh.shape();

    // No area, as a measure: empty when areas can't be measured on the ground at all.
    let zero = (polygon && to.is_some()).then_some(0.0);
    let mut unmeasured = polygon && to.is_none();
    let mut measure = |g: Option<&Geometry>| -> Option<f64> {
        if !polygon {
            return None;
        }
        let Some(g) = g else { return zero };
        let area = ground_area(g, to);
        unmeasured |= area.is_none();
        area
    };
    let side = |shape: Option<Option<&Geometry>>, repairs: String, measure: &mut dyn FnMut(Option<&Geometry>) -> Option<f64>| match shape {
        None => Side { repairs, area: None, parts: None, holes: None },
        Some(g) => {
            let (parts, holes) = parts_holes(g, polygon);
            Side { repairs, area: measure(g), parts: Some(parts), holes }
        }
    };
    let smh_side = side(smh_shape, smh_names, &mut measure);
    let eo_side = side(eo_shape, eo_names, &mut measure);

    // What Even-Odd's result adds to Shells Minus Holes', and takes from it.
    let mut no_difference = false;
    let (added, removed, differ) = match (smh_shape, eo_shape) {
        (Some(a), Some(b)) if a == b => (zero, zero, Some(false)),
        (Some(a), Some(b)) if polygon => {
            // Whether nothing of `x` lies outside `y`, which the overlay tells without a measure, and
            // the area that does; none when the overlay couldn't find it.
            let mut outside = |x: Option<&Geometry>, y: Option<&Geometry>| -> Option<(bool, Option<f64>)> {
                match (x, y) {
                    (None, _) => Some((true, zero)),
                    (Some(x), None) => Some((false, measure(Some(x)))),
                    (Some(x), Some(y)) => match repair::difference(x, y, has_room) {
                        Ok(rings) if rings.is_empty() => Some((true, zero)),
                        Ok(rings) => Some((false, measure(Some(&Geometry::Polygon(rings))))),
                        Err(_) => None,
                    },
                }
            };
            let added = outside(b, a);
            let removed = outside(a, b);
            no_difference = added.is_none() || removed.is_none();
            // A non-empty result of an overlay that ran is a difference on its own.
            let found = matches!(added, Some((false, _))) || matches!(removed, Some((false, _)));
            let (none_added, added) = added.unwrap_or((false, None));
            let (none_removed, removed) = removed.unwrap_or((false, None));
            // The same area either way, from rings written differently, isn't a difference; a
            // different count of parts or holes is. Without the overlay's answer only the counts
            // tell, and equal counts leave it unknown.
            let shaped = smh_side.parts != eo_side.parts || smh_side.holes != eo_side.holes;
            let differ = if no_difference { (found || shaped).then_some(true) } else { Some(!(none_added && none_removed) || shaped) };
            (added, removed, differ)
        }
        (Some(a), Some(b)) => (None, None, Some(a != b)),
        _ => (None, None, None),
    };
    Ok(Some(Row { id: f.id(), smh: smh_side, eo: eo_side, added, removed, differ, unmeasured, no_difference }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, y: f64, side: f64) -> Vec<Coord> {
        [(x, y), (x + side, y), (x + side, y + side), (x, y + side), (x, y)].iter().map(|&(x, y)| Coord::new(x, y)).collect()
    }

    /// One polygon feature of squares given as parts, held in longitude/latitude or with no place.
    fn layer(parts: Vec<Vec<Coord>>, placed: bool) -> Dataset {
        let mut ds = Dataset::new("input", GeometryType::Polygon, vec![]);
        ds.push_next(Some(Geometry::Polygon(parts.into_iter().map(|r| vec![r]).collect())), vec![]);
        if !placed {
            ds.held_in = rustgis_data::raster::Crs::Engineering;
        }
        ds
    }

    /// When the overlay can't find what one result adds to the other, the areas are empty and
    /// `differ` says only what the counts of parts and holes tell: never a difference assumed.
    #[test]
    fn a_refused_difference_assumes_nothing() {
        // A hole listed as a part: one part without a hole, or one with: the counts differ.
        let ds = layer(vec![square(0.0, 0.0, 0.02), square(0.005, 0.005, 0.01)], true);
        let to = ds.lonlat_conversion().ok();
        let row = compare(&ds, 0, to.as_ref(), &|_| false).unwrap().unwrap();
        assert!(row.no_difference);
        assert_eq!((row.added, row.removed), (None, None));
        assert_eq!(row.differ, Some(true), "the holes differ");
        // Given the overlay, the same feature has its areas.
        let row = compare(&ds, 0, to.as_ref(), &|_| true).unwrap().unwrap();
        assert!(!row.no_difference);
        assert!(row.removed.is_some_and(|a| a > 0.0) && row.added == Some(0.0), "{:?} {:?}", row.added, row.removed);
    }

    /// With no place on the ground, whether the results differ comes from the overlay, not from
    /// areas that can't be measured.
    #[test]
    fn differ_does_not_need_a_place() {
        let overlapping = vec![square(0.0, 0.0, 2.0), square(1.0, 1.0, 2.0)];
        let placed = layer(overlapping.clone(), true);
        let unplaced = layer(overlapping, false);
        assert!(unplaced.lonlat_conversion().is_err());
        let to = placed.lonlat_conversion().ok();
        let a = compare(&placed, 0, to.as_ref(), &|_| true).unwrap().unwrap();
        let b = compare(&unplaced, 0, None, &|_| true).unwrap().unwrap();
        assert_eq!((a.differ, b.differ), (Some(true), Some(true)));
        assert_eq!((b.added, b.removed, b.smh.area), (None, None, None));
        assert!(b.unmeasured && !b.no_difference);
    }
}
