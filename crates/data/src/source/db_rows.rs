//! Table discovery and row selection shared by MySQL and SQL Server.
use super::{Batch, DataError, Extent, Family, Feature, GeometryType, OtherSridUnchecked, Reproject, Request, Result};
use crate::loss::Note;

pub(super) const EXACT_COUNT_BELOW: u64 = 2_000_000;

pub(super) struct TableName<'a> {
    pub schema: &'a str,
    pub table: &'a str,
    pub column: &'a str,
    pub current: bool,
    pub several: bool,
}

impl TableName<'_> {
    pub fn label(&self) -> String {
        let base = if self.current { self.table.to_owned() } else { format!("{}.{}", self.schema, self.table) };
        if self.several { format!("{base}:{}", self.column) } else { base }
    }

    pub fn is_named(&self, name: &str) -> bool {
        let (table, column) = match name.rsplit_once(':') {
            Some((t, c)) => (t, Some(c)),
            None => (name, None),
        };
        let full = format!("{}.{}", self.schema, self.table);
        (table.eq_ignore_ascii_case(self.table) || table.eq_ignore_ascii_case(&full))
            && column.is_none_or(|c| c.eq_ignore_ascii_case(self.column))
    }
}

/// Prefer the displayed label even when an earlier table matches by short name.
pub(super) fn find<T: Clone>(tables: &[T], name: &str, parts: fn(&T) -> TableName<'_>) -> Result<T> {
    tables
        .iter()
        .find(|t| parts(t).label().eq_ignore_ascii_case(name))
        .or_else(|| tables.iter().find(|t| parts(t).is_named(name)))
        .cloned()
        .ok_or_else(|| DataError::Format(format!("no table '{name}' with a geometry column")))
}

pub(super) fn families(dimensions: impl Iterator<Item = i64>) -> Vec<Family> {
    let mut out: Vec<_> = dimensions
        .filter_map(|d| match d {
            0 => Some(Family::Points),
            1 => Some(Family::Lines),
            2 => Some(Family::Polygons),
            _ => None,
        })
        .collect();
    out.sort_by_key(|f| *f as u8);
    out.dedup();
    out
}

pub(super) fn geometry_type(f: Family) -> GeometryType {
    match f {
        Family::Points => GeometryType::Point,
        Family::Lines => GeometryType::Polyline,
        Family::Polygons => GeometryType::Polygon,
    }
}

pub(super) enum Probe {
    Count(u64),
    NoCount,
    TimedOut,
}

/// Avoid a second scan when even the initial count was too expensive.
/// Only a confirmed zero can suppress the notice for an unchecked column.
pub(super) fn other_srid(
    srid: i64,
    estimate: Option<u64>,
    count: Option<u64>,
    timeout: u64,
    probe: impl FnOnce() -> Result<Probe>,
) -> Option<Note> {
    let unchecked = |reason| Some(super::other_srid_unchecked_note(srid, reason).into());
    if estimate.is_some_and(|n| n >= EXACT_COUNT_BELOW) {
        return unchecked(OtherSridUnchecked::LargeTable);
    }
    if count.is_none() {
        return unchecked(OtherSridUnchecked::NoCount);
    }
    match probe() {
        Ok(Probe::Count(n)) => super::other_srid_note(srid, n),
        Ok(Probe::NoCount) => unchecked(OtherSridUnchecked::NoCount),
        Ok(Probe::TimedOut) => unchecked(OtherSridUnchecked::TimedOut(timeout)),
        Err(e) => unchecked(OtherSridUnchecked::Error(&e.to_string())),
    }
}

/// A decoded row. An unplaceable geometry has no longitude/latitude box.
/// `part` records that only some geometry parts survived decoding, and
/// `infinite` records an infinite height or measure.
pub(super) struct Decoded {
    pub feature: Feature,
    pub lonlat: Option<Extent>,
    pub part: bool,
    pub infinite: bool,
}

/// The server box can overselect projected rows. Count unreadable rows as
/// skipped, but count attribute and ordinate losses only inside the view.
pub(super) fn kept(row: Option<Decoded>, unread: &[usize], req: &Request, out: &mut Batch) -> Option<(Feature, bool)> {
    let Some(row) = row else {
        out.skipped += 1;
        return None;
    };
    if !Reproject::within(row.lonlat.as_ref(), req.extent.as_ref()) {
        return None;
    }
    super::add_unread_dates(&mut out.unread_dates, unread);
    out.notes.count_infinite_zm(row.infinite.into());
    Some((row.feature, row.part))
}
