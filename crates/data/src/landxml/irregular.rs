//! An `IrregularLine` (a river bank, say): the points of its list, and what is left out of them.

use std::borrow::Cow;

use roxmltree::Node;
use rustgis_geom::Coord;

use super::local;
use crate::loss::{LossCode, Note};
use crate::{DataError, Result};

/// What is left out of a shape's CoordGeom, or of a layer's shapes together.
#[derive(Default)]
pub(super) struct Lost {
    /// Point references (a Start or End) that can't be read.
    pub(super) references: usize,
    /// Individual points of an IrregularLine's list that can't be read.
    pub(super) listed: usize,
    /// Points left out because an IrregularLine list's numbers don't make whole points.
    pub(super) incomplete: usize,
    /// Features with an infinite elevation.
    pub(super) heights: usize,
}

/// One endpoint (`Start` or `End`) of a segment.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Endpoint {
    /// The element was present and read as this coordinate.
    Present(Coord, Option<f64>),
    /// The element was present, but its text or `pntRef` couldn't be read.
    Unreadable,
    /// The element was not present.
    Absent,
}

impl Endpoint {
    pub(super) fn point(self) -> Option<(Coord, Option<f64>)> {
        match self {
            Endpoint::Present(c, z) => Some((c, z)),
            Endpoint::Unreadable | Endpoint::Absent => None,
        }
    }
}

impl Lost {
    /// Adds what one more shape lost.
    pub(super) fn add(&mut self, shape: &Lost) {
        self.references += shape.references;
        self.listed += shape.listed;
        self.incomplete += shape.incomplete;
        self.heights += shape.heights;
    }

    /// What `layer` says of the geometry lost from its shapes, in one notice.
    pub(super) fn notes(&self, layer: &str) -> Vec<Note> {
        let mut notes = Vec::new();
        let kinds = usize::from(self.references > 0) + usize::from(self.listed > 0) + usize::from(self.incomplete > 0);
        if kinds == 1 {
            if self.references > 0 {
                let what = if self.references == 1 {
                    "point reference (a Start or End) couldn't be read and was left out of its shape"
                } else {
                    "point references (a Start or End) couldn't be read and were left out of their shapes"
                };
                notes.push(Note::loss(LossCode::DroppedGeometry, format!("{layer}: {} LandXML {what}", self.references)));
            } else if self.listed > 0 {
                let what = if self.listed == 1 {
                    "IrregularLine point couldn't be read and was left out of its shape"
                } else {
                    "IrregularLine points couldn't be read and were left out of their shapes"
                };
                notes.push(Note::loss(LossCode::DroppedGeometry, format!("{layer}: {} LandXML {what}", self.listed)));
            } else {
                let what = if self.incomplete == 1 {
                    "IrregularLine point was left out of its shape because its list's numbers don't make whole points"
                } else {
                    "IrregularLine points were left out of their shapes because their lists' numbers don't make whole points"
                };
                notes.push(Note::loss(LossCode::DroppedGeometry, format!("{layer}: {} LandXML {what}", self.incomplete)));
            }
        } else if kinds > 1 {
            let total = self.references + self.listed + self.incomplete;
            let mut parts = Vec::new();
            if self.references > 0 {
                let noun = if self.references == 1 { "point reference" } else { "point references" };
                parts.push(format!("{} {noun} (Start or End) couldn't be read", self.references));
            }
            if self.listed > 0 {
                let noun = if self.listed == 1 { "IrregularLine point" } else { "IrregularLine points" };
                parts.push(format!("{} {noun} couldn't be read", self.listed));
            }
            if self.incomplete > 0 {
                let noun = if self.incomplete == 1 { "IrregularLine point" } else { "IrregularLine points" };
                parts.push(format!("{} {noun} in lists whose numbers don't make whole points", self.incomplete));
            }
            notes.push(Note::loss(
                LossCode::DroppedGeometry,
                format!("{layer}: {total} LandXML shape points were left out ({})", parts.join(", ")),
            ));
        }
        notes
    }
}

/// The list of an IrregularLine: its text, and how many numbers of it make a point. One element can
/// hold as many points as the file has room for, so the text stays in the document.
pub(super) struct Listed<'a> {
    text: Cow<'a, str>,
    numbers_per_point: usize,
    count: usize,
}

impl<'a> Listed<'a> {
    /// Finds the list of `line` and counts its numbers, looking at Cancel.
    pub(super) fn of(line: &Node<'a, '_>) -> Result<Option<Listed<'a>>> {
        let list = line.children().filter(|c| c.is_element()).find_map(|c| match local(&c) {
            "PntList2D" => Some((c, 2)),
            "PntList3D" => Some((c, 3)),
            _ => None,
        });
        let Some((list, numbers_per_point)) = list else { return Ok(None) };
        let pieces = || list.children().filter(|t| t.is_text()).filter_map(|t| t.text());
        let mut texts = pieces();
        let text = match (texts.next(), texts.next()) {
            (None, _) => Cow::Borrowed(""),
            (Some(whole), None) => Cow::Borrowed(whole),
            // A comment splits the text, maybe inside a number, so its pieces are joined.
            _ => {
                let mut joined = String::new();
                joined.try_reserve_exact(pieces().map(str::len).sum::<usize>()).map_err(|_| no_memory())?;
                for piece in pieces() {
                    crate::progress::check()?;
                    joined.push_str(piece);
                }
                Cow::Owned(joined)
            }
        };
        let mut count = 0;
        for (k, _) in text.split_whitespace().enumerate() {
            if k.is_multiple_of(1 << 16) {
                crate::progress::check()?;
            }
            count = k + 1;
        }
        Ok(Some(Listed { text, numbers_per_point, count }))
    }

    /// The most points the list adds to a path: none when its numbers don't make whole points.
    pub(super) fn points(&self) -> usize {
        if self.count.is_multiple_of(self.numbers_per_point) { self.count / self.numbers_per_point } else { 0 }
    }
}

/// Floor for shape-point count across one LandXML file (64 MiB in the browser, 256 MiB on desktop).
const POINTS_FLOOR: usize = if cfg!(target_arch = "wasm32") { 4_000_000 } else { 16_000_000 };
/// Ceiling for shape-point count across one LandXML file (1 GiB at 16 bytes per `Coord`).
const POINTS_CEILING: usize = 64_000_000;

/// Maximum shape points a LandXML read may hold in memory for this machine.
pub(super) fn max_shape_points() -> usize {
    crate::memory::planned(POINTS_FLOOR, POINTS_CEILING, size_of::<Coord>() as u64)
}

pub(super) fn too_many_points(file_name: &str, max_points: usize) -> DataError {
    DataError::Format(format!(
        "{file_name}: too many shape points for the available memory (limit {max_points}): split or clip the LandXML file first"
    ))
}

pub(super) fn no_memory() -> DataError {
    DataError::Format("not enough memory for the points of a LandXML shape".into())
}

/// A path and its optional elevations, in the same vertex order.
pub(super) struct Path {
    pub(super) xy: Vec<Coord>,
    pub(super) z: Vec<f64>,
    capacity: usize,
    height_room: usize,
}

impl Path {
    pub(super) fn reserve(capacity: usize, height_room: usize) -> Result<Self> {
        let mut xy = Vec::new();
        xy.try_reserve_exact(capacity).map_err(|_| no_memory())?;
        Ok(Self { xy, z: Vec::new(), capacity, height_room })
    }

    pub(super) fn same(&self, a: usize, b: usize) -> bool {
        let z = |i: usize| self.z.get(i).copied().filter(|z| z.is_finite());
        self.xy.get(a) == self.xy.get(b) && z(a) == z(b)
    }

    /// Shared endpoints are removed only if their retained ordinates also agree. An infinite
    /// source height stays marked until the path is assembled, so a shared vertex counts once.
    pub(super) fn push_apart(&mut self, c: Coord, z: Option<f64>) -> Result<()> {
        if self.xy.last() != Some(&c) || self.z.last().copied().filter(|z| z.is_finite()) != z.filter(|z| z.is_finite()) {
            return self.push(c, z);
        }
        if let Some(z) = z.filter(|z| z.is_infinite()) {
            self.reserve_heights()?;
            if let Some(last) = self.z.last_mut() {
                *last = z;
            }
        }
        Ok(())
    }

    pub(super) fn push(&mut self, c: Coord, z: Option<f64>) -> Result<()> {
        if z.is_some() {
            self.reserve_heights()?;
        }
        if !self.z.is_empty() || z.is_some() {
            self.z.push(z.unwrap_or(f64::NAN));
        }
        self.xy.push(c);
        Ok(())
    }

    fn reserve_heights(&mut self) -> Result<()> {
        if self.z.is_empty() {
            if self.capacity > self.height_room {
                return Err(DataError::Format(format!(
                    "the LandXML path needs room for {} elevations but {} fit in the available memory: split or clip the LandXML file first",
                    self.capacity, self.height_room,
                )));
            }
            self.z.try_reserve_exact(self.capacity).map_err(|_| no_memory())?;
            self.z.resize(self.xy.len(), f64::NAN);
        }
        Ok(())
    }

    /// Converts unusable retained heights to missing values before a parcel adds its closing copy.
    pub(super) fn finish_heights(&mut self, lost: &mut Lost) -> Result<()> {
        let mut has_height = false;
        let mut infinite = false;
        for (i, z) in self.z.iter_mut().enumerate() {
            if i.is_multiple_of(4096) {
                crate::progress::check()?;
            }
            if z.is_finite() {
                has_height = true;
            } else {
                infinite |= z.is_infinite();
                *z = f64::NAN;
            }
        }
        lost.heights += usize::from(infinite);
        if !has_height {
            self.z = Vec::new();
        }
        Ok(())
    }
}

type Vertex = (Coord, Option<f64>);

/// Whether an `IrregularLine`'s point list runs from `End` back to `Start`.
fn is_reversed(
    start: Endpoint,
    end: Endpoint,
    first_entry: Option<Vertex>,
    last_entry: Option<Vertex>,
    first_read: Option<Vertex>,
    last_read: Option<Vertex>,
    points: usize,
) -> bool {
    if points < 2 {
        return false;
    }
    let kept = |(xy, z): Vertex| (xy, z.filter(|z| z.is_finite()));
    if let (Some(s), Some(e)) = (start.point().map(kept), end.point().map(kept))
        && s.0 == e.0
        && s.1 != e.1
    {
        let (first, last) = (first_entry.map(kept), last_entry.map(kept));
        return (first == Some(e) && (last == Some(s) || (last.is_none() && last_read.map(kept) != Some(e))))
            || (first.is_none() && first_read.map(kept) != Some(s) && last == Some(s))
            || (first.is_none() && last.is_none() && first_read.map(kept) == Some(e) && last_read.map(kept) == Some(s));
    }
    let [first_entry, last_entry, first_read, last_read] = [first_entry, last_entry, first_read, last_read].map(|p| p.map(|p| p.0));
    match (start, end) {
        (Endpoint::Present(s, _), Endpoint::Present(e, _)) if s != e => {
            (first_entry == Some(e) && (last_entry == Some(s) || (last_entry.is_none() && last_read != Some(e))))
                || (first_entry.is_none() && first_read != Some(s) && last_entry == Some(s))
                || (first_entry.is_none() && last_entry.is_none() && first_read == Some(e) && last_read == Some(s))
        }
        (Endpoint::Present(s, _), Endpoint::Unreadable) => first_entry != Some(s) && first_read != Some(s) && last_entry == Some(s),
        (Endpoint::Unreadable, Endpoint::Present(e, _)) => first_entry == Some(e) && last_entry != Some(e) && last_read != Some(e),
        _ => false,
    }
}

/// Adds the points of an IrregularLine's list to a path its Start was just added to:
/// `northing easting` pairs (`PntList2D`), or triples with an elevation (`PntList3D`). A nonfinite
/// elevation is left empty, as for a Start or End. The schema says the list should repeat the
/// Start and End; one with only the
/// points between them reads the same, and a list written from End to Start is turned round even
/// when one endpoint or its copy in the list can't be read. A list whose numbers don't make whole
/// points is left out whole: one missing from it would put every point after it in the wrong place.
/// The caller makes the path's room.
pub(super) fn push_listed(list: &Listed, start: Endpoint, end: Endpoint, path: &mut Path, lost: &mut Lost) -> Result<()> {
    if !list.count.is_multiple_of(list.numbers_per_point) {
        lost.incomplete += list.count.div_ceil(list.numbers_per_point);
        return Ok(());
    }
    let points = list.points();
    let from = path.xy.len();
    let (mut first_entry, mut last_entry) = (None, None);
    let (mut first_read, mut last_read) = (None, None);
    let mut numbers = list.text.split_whitespace().map(|t| t.parse::<f64>().ok());
    for k in 0..points {
        if k.is_multiple_of(1 << 16) {
            crate::progress::check()?;
        }
        let (n, e) = (numbers.next().flatten(), numbers.next().flatten());
        // A pair has no elevation, which reads as one that is `NaN`.
        let z = if list.numbers_per_point == 3 { numbers.next().flatten() } else { Some(f64::NAN) };
        let parsed = match (n, e, z) {
            (Some(n), Some(e), Some(z)) if n.is_finite() && e.is_finite() => {
                let point = (Coord::new(e, n), (!z.is_nan()).then_some(z));
                first_read.get_or_insert(point);
                last_read = Some(point);
                path.push_apart(point.0, point.1)?;
                Some(point)
            }
            _ => {
                lost.listed += 1;
                None
            }
        };
        if k == 0 {
            first_entry = parsed;
        }
        if k + 1 == points {
            last_entry = parsed;
        }
    }
    // A list from the End to the Start is the same line written backwards. If its last point matches
    // the point already before the list (Start, or a preceding segment's End), drop the duplicate
    // before reversing in place.
    if is_reversed(start, end, first_entry, last_entry, first_read, last_read, points) {
        if path.xy.len() > from && from > 0 && path.same(path.xy.len() - 1, from - 1) {
            if let Some(z) = path.z.last().copied().filter(|z| z.is_infinite())
                && let Some(start) = path.z.get_mut(from - 1)
            {
                *start = z;
            }
            path.xy.pop();
            path.z.pop();
        }
        if let Some(listed) = path.xy.get_mut(from..) {
            listed.reverse();
        }
        if let Some(listed) = path.z.get_mut(from..) {
            listed.reverse();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rustgis_geom::Coord;

    use crate::landxml::read;
    use crate::loss::LossCode;
    use crate::{Dataset, Geometry, ReadReport};

    type Said = Vec<(String, Option<LossCode>)>;

    /// A file of one parcel and one alignment, each a Line and then `river`, read.
    fn river_layers(river: &str) -> Vec<(Dataset, ReadReport)> {
        let geom = format!("<CoordGeom><Line><Start>0 0</Start><End>0 100</End></Line>{river}</CoordGeom>");
        let xml = format!(
            r#"<LandXML><CoordinateSystem epsgCode="2193"/><Parcels><Parcel name="Lot">{geom}</Parcel></Parcels><Alignments><Alignment name="Bank">{geom}</Alignment></Alignments></LandXML>"#
        );
        read("r.xml", xml.as_bytes(), None).unwrap()
    }

    /// The two shapes of [`river_layers`] and what the layers say of them.
    fn river_bank(river: &str) -> (Vec<Coord>, Vec<Coord>, Said) {
        let layers = river_layers(river);
        let Some(Geometry::Polygon(lot)) = &layers[0].0.features[0].geometry else { panic!("{:?}", layers[0].0) };
        let Some(Geometry::Line(bank)) = &layers[1].0.features[0].geometry else { panic!("{:?}", layers[1].0) };
        let said = layers.iter().flat_map(|(_, r)| r.messages.iter().map(|m| (m.as_str().to_string(), m.loss)));
        // Where a place falls outside the system's area isn't asked here.
        let said = said.filter(|(m, code)| m.contains("LandXML") || *code == Some(LossCode::DroppedZm)).collect();
        (lot[0][0].clone(), bank[0].clone(), said)
    }

    /// An IrregularLine (a river bank) is read through the points of its list, whether or not the
    /// list repeats the Start and End, as the same bank drawn in Lines is.
    #[test]
    fn an_irregular_line_keeps_the_points_of_its_list() {
        let at = |n: f64, e: f64| Coord::new(e, n);
        let bank = vec![at(0.0, 0.0), at(0.0, 100.0), at(40.0, 110.0), at(90.0, 60.0), at(80.0, 0.0)];
        let lot: Vec<Coord> = bank.iter().copied().chain([at(0.0, 0.0)]).collect();
        let lines = "<Line><Start>0 100</Start><End>40 110</End></Line><Line><Start>40 110</Start><End>90 60</End></Line><Line><Start>90 60</Start><End>80 0</End></Line>";
        assert_eq!(river_bank(lines), (lot.clone(), bank.clone(), Vec::new()));
        for list in [
            "0 100 40 110 90 60 80 0",
            "40 110 90 60",
            "0 100 40 110 90 60",
            "\n 40.0 110.0\n 90.0 60.0 80.0 0.0\n",
            "80 0 90 60 40 110 0 100",
        ] {
            let river = format!("<IrregularLine><Start>0 100</Start><End>80 0</End><PntList2D>{list}</PntList2D></IrregularLine>");
            assert_eq!(river_bank(&river), (lot.clone(), bank.clone(), Vec::new()), "{list}");
        }
        // A list that ends elsewhere loses nothing: the line runs from the Start, through it, to the End.
        let river = "<IrregularLine><Start>0 100</Start><End>80 0</End><PntList2D>1 101 40 110 81 1</PntList2D></IrregularLine>";
        let (_, line, said) = river_bank(river);
        assert_eq!(line, [at(0.0, 0.0), at(0.0, 100.0), at(1.0, 101.0), at(40.0, 110.0), at(81.0, 1.0), at(80.0, 0.0)]);
        assert_eq!(said, []);
        // Nor does one that goes back through the End, or a line without an End.
        for (ends, list, rest) in [
            (
                "<Start>0 100</Start><End>80 0</End>",
                "0 100 80 0 40 110 0 100",
                vec![at(80.0, 0.0), at(40.0, 110.0), at(0.0, 100.0), at(80.0, 0.0)],
            ),
            ("<Start>0 100</Start>", "0 100 40 110 0 100", vec![at(40.0, 110.0), at(0.0, 100.0)]),
        ] {
            let (_, line, said) = river_bank(&format!("<IrregularLine>{ends}<PntList2D>{list}</PntList2D></IrregularLine>"));
            assert_eq!(line, [vec![at(0.0, 0.0), at(0.0, 100.0)], rest].concat(), "{list}");
            assert_eq!(said, []);
        }
        let river =
            "<IrregularLine><Start>0 100 5</Start><End>80 0 8</End><PntList3D>0 100 5 40 110 6 90 60 7 80 0 8</PntList3D></IrregularLine>";
        let layers = river_layers(river);
        let z = layers[1].0.features.zm(0).unwrap();
        assert!(z.z().unwrap()[0].is_nan());
        assert_eq!(z.z().unwrap().iter().copied().filter(|v| v.is_finite()).collect::<Vec<_>>(), [5.0, 6.0, 7.0, 8.0]);
        assert!(layers.iter().all(|(ds, _)| !ds.zm_dropped));
        // Infinite elevations are left empty and counted.
        let river = "<IrregularLine><Start>0 100</Start><End>80 0</End><PntList3D>40 110 INF 90 60 -INF</PntList3D></IrregularLine>";
        let heights: (String, Option<LossCode>) =
            ("1 feature had infinite Z or M values (heights or measures), which are read as missing".into(), Some(LossCode::DroppedZm));
        assert_eq!(river_bank(river), (lot.clone(), bank.clone(), vec![heights.clone(), heights]));
        // `NaN` is no elevation, as in every other point of the file.
        let river = "<IrregularLine><Start>0 100</Start><End>80 0</End><PntList3D>40 110 NaN 90 60 NaN</PntList3D></IrregularLine>";
        assert_eq!(river_bank(river), (lot, bank, Vec::new()));
    }

    /// A point of the list that can't be read is left out alone; numbers that don't make whole
    /// points leave out the list, as any of them could be the one missing. Both are said, with each
    /// layer, so a layer read alone says its own.
    #[test]
    fn irregular_line_points_that_cant_be_read_are_said() {
        let at = |n: f64, e: f64| Coord::new(e, n);
        let river = |list: &str| {
            format!(
                "<Line><Start>0 100</Start><End>50 100</End></Line><IrregularLine><Start>50 100</Start><End>80 0</End>{list}</IrregularLine>"
            )
        };
        let said =
            |what: &str| ["r parcels", "r alignments"].map(|layer| (format!("{layer}: {what}"), Some(LossCode::DroppedGeometry))).to_vec();
        let one = said("1 LandXML IrregularLine point couldn't be read and was left out of its shape");
        let two_incomplete =
            said("2 LandXML IrregularLine points were left out of their shapes because their lists' numbers don't make whole points");
        let straight = [at(0.0, 0.0), at(0.0, 100.0), at(50.0, 100.0), at(80.0, 0.0)];
        for list in
            ["<PntList2D>x 110 90 60</PntList2D>", "<PntList2D>NaN 110 90 60</PntList2D>", "<PntList3D>40 110 x 90 60 NaN</PntList3D>"]
        {
            let (_, line, notes) = river_bank(&river(list));
            assert_eq!((line, notes), (vec![straight[0], straight[1], straight[2], at(90.0, 60.0), straight[3]], one.clone()), "{list}");
        }
        for list in ["<PntList2D>40 110 90</PntList2D>", "<PntList3D>40 110 5 90</PntList3D>"] {
            let (_, line, notes) = river_bank(&river(list));
            assert_eq!((line, notes), (straight.to_vec(), two_incomplete.clone()), "{list}");
        }
    }

    /// Reversed lists still orient properly when an endpoint element or the list's own copy of an
    /// endpoint is unreadable, without reversing forward closed loops.
    #[test]
    fn reversed_lists_handle_unreadable_endpoints_and_copies() {
        let at = |n: f64, e: f64| Coord::new(e, n);
        let bank = vec![at(0.0, 0.0), at(0.0, 100.0), at(40.0, 110.0), at(90.0, 60.0), at(80.0, 0.0)];
        // Readable Start and End, reversed list with its Start copy unreadable: `E P2 P1 x`.
        let (_, line, said) =
            river_bank("<IrregularLine><Start>0 100</Start><End>80 0</End><PntList2D>80 0 90 60 40 110 x y</PntList2D></IrregularLine>");
        assert_eq!(line, bank);
        assert_eq!(said.len(), 2);
        // Readable Start and End, reversed list with its End copy unreadable: `x P2 P1 S`.
        let (_, line, said) =
            river_bank("<IrregularLine><Start>0 100</Start><End>80 0</End><PntList2D>x y 90 60 40 110 0 100</PntList2D></IrregularLine>");
        assert_eq!(line, bank);
        assert_eq!(said.len(), 2);
        // Readable Start, unreadable End, reversed list `E P2 P1 S`: does not double back.
        let (_, line, said) =
            river_bank("<IrregularLine><Start>0 100</Start><End>bad</End><PntList2D>80 0 90 60 40 110 0 100</PntList2D></IrregularLine>");
        assert_eq!(line, bank);
        assert_eq!(said.len(), 2);
        // Unreadable Start, readable End, reversed list `E P2 P1 S` after a segment ending at S.
        let (_, line, said) =
            river_bank("<IrregularLine><Start>bad</Start><End>80 0</End><PntList2D>80 0 90 60 40 110 0 100</PntList2D></IrregularLine>");
        assert_eq!(line, bank);
        assert_eq!(said.len(), 2);
        // Unreadable Start on the first segment of an alignment (no preceding segment).
        let xml = r#"<LandXML><CoordinateSystem epsgCode="2193"/><Alignments><Alignment name="Bank"><CoordGeom>
            <IrregularLine><Start>bad</Start><End>80 0</End><PntList2D>80 0 90 60 40 110 0 100</PntList2D></IrregularLine>
        </CoordGeom></Alignment></Alignments></LandXML>"#;
        let layers = read("first.xml", xml.as_bytes(), None).unwrap();
        let Some(Geometry::Line(first_line)) = &layers[0].0.features[0].geometry else { panic!("{:?}", layers[0].0) };
        assert_eq!(first_line[0], vec![at(0.0, 100.0), at(40.0, 110.0), at(90.0, 60.0), at(80.0, 0.0)]);
        // Forward closed loop with unreadable End is not reversed.
        let (_, line, _) =
            river_bank("<IrregularLine><Start>0 100</Start><End>bad</End><PntList2D>0 100 40 110 0 100</PntList2D></IrregularLine>");
        assert_eq!(line, vec![at(0.0, 0.0), at(0.0, 100.0), at(40.0, 110.0), at(0.0, 100.0)]);
    }

    /// Unreadable endpoint references and unreadable list points on the same layer combine into
    /// one `DroppedGeometry` notice instead of emitting duplicates.
    #[test]
    fn unreadable_reference_and_list_point_emit_one_dropped_geometry_notice() {
        let xml = r#"<LandXML><CoordinateSystem epsgCode="2193"/><Alignments><Alignment name="Bank"><CoordGeom>
            <Line><Start>0 0</Start><End>0 100</End></Line>
            <IrregularLine><Start>bad</Start><End>80 0</End><PntList2D>40 110 x y 90 60</PntList2D></IrregularLine>
        </CoordGeom></Alignment></Alignments></LandXML>"#;
        let layers = read("both.xml", xml.as_bytes(), None).unwrap();
        let dropped: Vec<_> = layers[0].1.messages.iter().filter(|m| m.loss == Some(LossCode::DroppedGeometry)).collect();
        assert_eq!(dropped.len(), 1, "expected one DroppedGeometry notice, got: {dropped:?}");
        assert!(dropped[0].as_str().contains("2 LandXML shape points were left out"), "got: {}", dropped[0].as_str());
    }

    /// Shape point counts past the planned memory limit are refused with a way out.
    #[test]
    fn shape_points_past_limit_are_refused() {
        let xml = r#"<LandXML><CoordinateSystem epsgCode="2193"/><Alignments><Alignment name="Bank"><CoordGeom>
            <IrregularLine><Start>0 0</Start><End>10 10</End><PntList2D>1 1 2 2 3 3 4 4 5 5 6 6 7 7 8 8</PntList2D></IrregularLine>
        </CoordGeom></Alignment></Alignments></LandXML>"#;
        let err = crate::landxml::read_with_limits("big.xml", xml.as_bytes(), None, crate::landxml::MAX_FACES, 5)
            .expect_err("must refuse past point limit");
        let msg = err.to_string();
        assert!(msg.contains("too many shape points") && msg.contains("split or clip"), "unexpected error: {msg}");
        assert!(crate::landxml::read_with_limits("big.xml", xml.as_bytes(), None, crate::landxml::MAX_FACES, 20).is_ok());
    }

    /// Room is made for every point of a list and every end of a segment, and what points repeated
    /// and ends shared leave unused is given back.
    #[test]
    fn a_shape_keeps_little_spare_room() {
        let list = "40 110 ".repeat(1000);
        let river = format!("<IrregularLine><Start>0 100</Start><End>80 0</End><PntList2D>{list}</PntList2D></IrregularLine>");
        let layers = river_layers(&river);
        // The shapes as they are stored: `features[0]` is a copy, which never has room to spare.
        let (lot, bank) = (layers[0].0.features.geometry(0), layers[1].0.features.geometry(0));
        let Some(Geometry::Polygon(lot)) = lot.as_deref() else { panic!("{:?}", layers[0].0) };
        let Some(Geometry::Line(bank)) = bank.as_deref() else { panic!("{:?}", layers[1].0) };
        for (shape, len) in [(&lot[0][0], 5), (&bank[0], 4)] {
            assert_eq!(shape.len(), len);
            // An allocator may round the room up, so the test is of the thousand, not of one.
            assert!(shape.capacity() < 100, "room for {} points, {len} kept", shape.capacity());
        }
        // Lines end to end share their ends: 100 of them are 102 points with the Line before them.
        let lines: String = (0..100).map(|k| format!("<Line><Start>{k} 100</Start><End>{} 100</End></Line>", k + 1)).collect();
        let layers = river_layers(&lines);
        let (lot, bank) = (layers[0].0.features.geometry(0), layers[1].0.features.geometry(0));
        let Some(Geometry::Polygon(lot)) = lot.as_deref() else { panic!("{:?}", layers[0].0) };
        let Some(Geometry::Line(bank)) = bank.as_deref() else { panic!("{:?}", layers[1].0) };
        for (shape, len) in [(&lot[0][0], 103), (&bank[0], 102)] {
            assert_eq!(shape.len(), len);
            assert!(shape.capacity() < 120, "room for {} points, {len} kept", shape.capacity());
        }
    }

    #[test]
    fn irregular_lines_and_a_line_in_one_shape_keep_their_points_in_order() {
        let at = |n: f64, e: f64| Coord::new(e, n);
        let river = [
            "<IrregularLine><Start>0 100</Start><End>80 0</End><PntList2D>40 110 90 60</PntList2D></IrregularLine>",
            "<IrregularLine><Start>80 0</Start><End>60 -40</End><PntList2D>75 -10 70 -30</PntList2D></IrregularLine>",
            "<Line><Start>60 -40</Start><End>20 -50</End></Line>",
        ];
        let bank = vec![
            at(0.0, 0.0),
            at(0.0, 100.0),
            at(40.0, 110.0),
            at(90.0, 60.0),
            at(80.0, 0.0),
            at(75.0, -10.0),
            at(70.0, -30.0),
            at(60.0, -40.0),
            at(20.0, -50.0),
        ];
        let lot = [bank.clone(), vec![at(0.0, 0.0)]].concat();
        assert_eq!(river_bank(&river.concat()), (lot, bank, Vec::new()));
    }

    #[test]
    fn an_empty_list_is_a_straight_line() {
        let at = |n: f64, e: f64| Coord::new(e, n);
        let (_, line, said) = river_bank("<IrregularLine><Start>0 100</Start><End>80 0</End><PntList2D/></IrregularLine>");
        assert_eq!(line, [at(0.0, 0.0), at(0.0, 100.0), at(80.0, 0.0)]);
        assert_eq!(said, []);
    }

    #[test]
    fn listed_numbers_with_an_exponent_are_read() {
        let at = |n: f64, e: f64| Coord::new(e, n);
        let river = "<IrregularLine><Start>0 100</Start><End>80 0</End><PntList2D>1e2 5E1</PntList2D></IrregularLine>";
        let (_, line, said) = river_bank(river);
        assert_eq!(line, [at(0.0, 0.0), at(0.0, 100.0), at(100.0, 50.0), at(80.0, 0.0)]);
        assert_eq!(said, []);
    }
}
