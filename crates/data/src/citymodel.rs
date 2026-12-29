//! City models (the CityGML data model, whatever its encoding) read as 2D, the part each reader shares:
//! from an object's faces, lines and points to its rows, from the rows to a layer per object type
//! and geometry family, and the notices. A reader turns its own encoding into [`Faces`] and parts
//! ([`ObjectParts`]) and its objects into [`Built`]; see [`crate::cityjson`] and [`crate::citygml`].
//!
//! Surfaces and solids become footprints, from the first source that gives one: LoD 0, the surfaces
//! marked `GroundSurface`, then the union of the faces of the highest LoD (see [`crate::footprint`]).
//! An object's lowest and highest Z, its children's included, are kept in `z_min` and `z_max`, and
//! the difference in `height`, the names File Geodatabase multipatches use, so an extrusion stands
//! both up the same way.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::Value as Json;

use crate::footprint::{Hull, P3, footprint, shows, usable_xy};
use crate::raster::Crs;
use crate::{Coord, DataError, Dataset, Field, Geometry, GeometryType, ReadReport, Result, Shape, Value, Zm};

/// The most layers read: extension types make their number the file's to choose.
pub(crate) const MAX_LAYERS: usize = 64;
/// Most faces of one geometry merged into its footprint; beyond, its outline is its points' hull.
pub(crate) const MAX_FACES: usize = 200_000;
/// Most faces merged for one file, whatever its objects ask: past it, footprints are hulls, so a
/// crafted file can't make loading take hours.
pub(crate) const MAX_FILE_FACES: usize = if cfg!(target_arch = "wasm32") { 500_000 } else { 4_000_000 };
/// The rounds of passing heights up to parents always allowed. The specification has two levels.
pub(crate) const MIN_PARENT_ROUNDS: usize = 8;
/// Most objects and parent links visited passing heights up, and again taking grounds from the
/// topmost objects: past it, a crafted chain stops, with a notice, rather than costing the square of its length. [`MIN_PARENT_ROUNDS`] are run whatever it
/// says, so a file with more links than it pays for eight rounds of costs those eight.
pub(crate) const MAX_PARENT_VISITS: usize = if cfg!(target_arch = "wasm32") { 50_000_000 } else { 200_000_000 };
/// Most characters of an object type shown in a layer's name.
pub(crate) const MAX_TYPE_IN_NAME: usize = 64;
/// The fields every row starts with.
const LEAD: [&str; 4] = ["id", "type", "parent", "lod"];
/// How tall an object is, from its lowest point to its highest.
const HEIGHT: &str = "height";
/// How far an object's lowest point is above the lowest point of the topmost object it is part of.
const BASE_HEIGHT: &str = "base_height";
/// The fields every row ends with.
const HEIGHTS: [&str; 4] = ["z_min", "z_max", HEIGHT, BASE_HEIGHT];
/// Most names listed in one notice.
const MAX_LISTED: usize = 16;
/// The object types that come in extruded: volumes standing above the ground, by their CityJSON
/// names and the CityGML 1.0, 2.0 and 3.0 names where they differ. Surfaces on or below the ground
/// (roads, water, land, tunnels), what lies inside another object (rooms, storeys, furniture) and
/// any other type (an extension's) stay flat: raised by their height range, they would stand as
/// walls across the model or hide what holds them.
const STANDING: &[&str] = &[
    "Building",
    "BuildingPart",
    "BuildingInstallation",
    "BuildingConstructiveElement",
    "Bridge",
    "BridgePart",
    "BridgeInstallation",
    "BridgeConstructiveElement",
    "BridgeConstructionElement",
    "TunnelInstallation",
    "CityFurniture",
    "SolitaryVegetationObject",
    "GenericCityObject",
    "GenericOccupiedSpace",
    "OtherConstruction",
];

/// The parts whose volumes stand for their object's: a building of parts stands in them.
const PARTS: [&str; 2] = ["BuildingPart", "BridgePart"];

/// Whether a layer of objects of type `ty` comes in extruded ([`STANDING`]).
fn stands(ty: &str) -> bool {
    STANDING.contains(&ty)
}

/// Whether an object has a height to stand by: its highest point above its lowest.
fn rises(b: &Built) -> bool {
    b.z.is_some_and(|(lo, hi)| (hi - lo).is_finite() && hi > lo)
}

/// Whether a name is one of the fields every row has, which a same-named attribute gives way to.
fn is_reserved(name: &str) -> bool {
    LEAD.iter().chain(&HEIGHTS).any(|r| r.eq_ignore_ascii_case(name))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Family {
    Polygon,
    Line,
    Point,
}

/// A row of a layer: an object has one per geometry family.
pub(crate) struct Row {
    pub(crate) family: Family,
    pub(crate) geometry: Option<Geometry>,
    line_z: Option<Vec<f64>>,
    line_references: LineReferences,
    /// Its object, in [`Built`].
    pub(crate) object: usize,
    /// The level of detail its geometry came from.
    pub(crate) lod: Option<String>,
    /// The shape loses a supplied height.
    pub(crate) z_dropped: bool,
    /// Its geometry couldn't be converted to longitude/latitude: set by [`finish`], never by a reader.
    pub(crate) unconverted: bool,
    /// It draws something: a geometry, and for lines one of two different points.
    pub(crate) draws: bool,
}

impl Row {
    /// The row of an object with no geometry of its own: its attributes stay, and its children, in
    /// their own rows, are where it is drawn.
    pub(crate) fn without_geometry(object: usize) -> Row {
        Row {
            family: Family::Polygon,
            geometry: None,
            line_z: None,
            line_references: LineReferences::default(),
            object,
            lod: None,
            z_dropped: false,
            unconverted: false,
            draws: false,
        }
    }
}

/// An object's values, one per object whatever rows it makes.
pub(crate) struct Built {
    pub(crate) id: String,
    pub(crate) ty: String,
    pub(crate) parent_ids: Vec<String>,
    pub(crate) z: Option<(f64, f64)>,
    /// The lowest Z of the topmost object it is part of, its own when it is part of none ([`set_grounds`]):
    /// its `base_height` is how far above it it starts.
    pub(crate) ground: Option<f64>,
    /// It has solids, so it is 3D however flat its heights.
    pub(crate) solid: bool,
    pub(crate) attributes: Vec<(String, Json)>,
}

/// What was left out or approximated, for one notice per kind.
#[derive(Default)]
pub(crate) struct Counts {
    pub(crate) skipped: usize,
    pub(crate) footprints: usize,
    pub(crate) wall_hulls: usize,
    pub(crate) unmerged: usize,
    /// Hulls because faces past [`MAX_FACES`] were left out, said apart from `unmerged`.
    pub(crate) capped: usize,
    pub(crate) no_footprint: usize,
    pub(crate) no_geometry: usize,
    pub(crate) bad_geometries: usize,
    pub(crate) bad_attributes: usize,
    pub(crate) addresses: usize,
    pub(crate) dropped_rings: usize,
    pub(crate) instances: usize,
    pub(crate) tin_reliefs: usize,
    /// Implicit geometries inside a prototype (CityGML), which place nothing.
    pub(crate) nested_instances: usize,
    /// Objects kept as the file holds them with a place that can't be given in longitude/latitude
    /// from `crs`, which don't draw; `all_unconverted` when no object has one.
    pub(crate) unconverted: usize,
    pub(crate) all_unconverted: bool,
    pub(crate) beyond: Option<String>,
    pub(crate) crs: Option<Crs>,
    pub(crate) bad_heights: usize,
    /// Objects whose lowest and highest Z, or lowest Z and ground, are too far apart for their
    /// difference to be a number.
    pub(crate) height_overflows: usize,
    /// The rounds after which passing heights up to parents stopped, when it did.
    pub(crate) parent_rounds: usize,
    /// The rounds after which taking parts' grounds from their topmost objects stopped, when it did.
    pub(crate) ground_rounds: usize,
    /// Objects naming a parent that isn't among those read: their grounds leave it out.
    pub(crate) unknown_parents: usize,
    pub(crate) unknown: BTreeSet<String>,
    pub(crate) renamed: BTreeSet<String>,
    /// Objects drawn from another geometry or level of detail than one whose X or Y can't be drawn.
    pub(crate) unusable_passed: usize,
    /// Objects whose geometry with X or Y that can't be drawn was left out, the rest drawing nothing.
    pub(crate) unusable_lost: usize,
    /// Attributes renamed because another of their layer has the same name in another case.
    pub(crate) cased: BTreeSet<String>,
}

/// One surface geometry's faces, each its outer ring and then its holes.
#[derive(Default)]
pub(crate) struct Faces {
    pub(crate) faces: Vec<Vec<Vec<P3>>>,
    /// Whether each face is marked `GroundSurface` (beside `faces`, which is what a footprint takes).
    pub(crate) ground: Vec<bool>,
    /// The rings of what isn't in `faces`, whose points count for the outline all the same.
    pub(crate) left_out: Vec<Vec<P3>>,
    /// Faces past [`MAX_FACES`] were left out.
    pub(crate) truncated: bool,
    /// The rings of those marked `GroundSurface`, apart from `left_out`: a footprint from the ground
    /// misses them, and its outline takes their points (walls and roofs left out don't touch it).
    pub(crate) ground_left_out: Vec<Vec<P3>>,
    pub(crate) dropped_rings: usize,
}

/// A surface geometry and its level of detail, as written and as a number to compare.
pub(crate) struct Surface {
    pub(crate) lod: Option<String>,
    pub(crate) rank: f64,
    pub(crate) faces: Faces,
}

/// Whether a ring has at least three different points (real files hold `[6038, 6038, 6038]`).
fn has_area(ring: &[P3]) -> bool {
    let mut distinct: Vec<&P3> = Vec::with_capacity(3);
    for p in ring {
        if !distinct.contains(&p) {
            distinct.push(p);
            if distinct.len() == 3 {
                return true;
            }
        }
    }
    false
}

impl Faces {
    /// Adds a face, its outer ring and then its holes, marked `GroundSurface` or not. A ring of fewer
    /// than three different points is left out and counted; a face whose outer ring is one is left
    /// out whole. Past [`MAX_FACES`], faces are left out, their points kept for the outline.
    pub(crate) fn face(&mut self, rings: Vec<Vec<P3>>, ground: bool) {
        let mut kept = Vec::new();
        let mut outer = true;
        for (k, points) in rings.into_iter().enumerate() {
            if has_area(&points) {
                kept.push(points);
            } else {
                self.dropped_rings += 1;
                outer &= k != 0;
                self.left_out.push(points);
            }
        }
        if !outer || kept.is_empty() {
            self.left_out.append(&mut kept);
            return;
        }
        if self.faces.len() >= MAX_FACES {
            self.truncated = true;
            if ground {
                self.ground_left_out.append(&mut kept)
            } else {
                self.left_out.append(&mut kept)
            }
            return;
        }
        self.faces.push(kept);
        self.ground.push(ground);
    }

    /// All its rings.
    pub(crate) fn rings(&self) -> impl Iterator<Item = &Vec<P3>> {
        self.faces.iter().flatten().chain(&self.left_out).chain(&self.ground_left_out)
    }
}

/// A face that is already its footprint: it needs no union, so the browser keeps its shape too. Not
/// one that shows nothing from above, by the rule [`footprint`] measures a face with, nor one past
/// the coordinates it takes.
fn lone_face(face: &[Vec<P3>]) -> Option<Geometry> {
    if !face.iter().flatten().all(usable_xy) {
        return None;
    }
    let rings: Vec<Vec<Coord>> = face
        .iter()
        .map(|ring| {
            let mut r: Vec<Coord> = ring.iter().map(|p| Coord::new(p[0], p[1])).collect();
            if r.first() != r.last() {
                r.extend(r.first().copied());
            }
            r
        })
        .collect();
    let outer = rings.first()?;
    let span = |of: fn(&Coord) -> f64| {
        let (lo, hi) = outer.iter().map(of).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
        hi - lo
    };
    let size = span(|c| c.x).max(span(|c| c.y));
    shows(face.first()?, size).then(|| Geometry::Polygon(vec![rings]))
}

/// An object's footprint and the level of detail it came from: the first of its LoD 0, the
/// `GroundSurface` of the highest LoD with one (ground faces past the face cap included, which
/// make it the outline of the ground's points), and the union of its highest LoD's faces, those of
/// all its geometries at that level, that gives one. Failing all, the outline of the highest LoD's
/// points, and failing that, none, from the first. Gives too whether a source passed over for the
/// one drawn had X or Y a footprint can't take, for a notice.
fn object_footprint(surfaces: Vec<Surface>, counts: &mut Counts, budget: &mut usize) -> (Option<Geometry>, Option<String>, bool) {
    let highest = |keep: fn(&Surface) -> bool| surfaces.iter().filter(|s| keep(s)).map(|s| s.rank).max_by(f64::total_cmp);
    let lod0 = surfaces.iter().any(|s| s.rank == 0.0 && !s.faces.faces.is_empty());
    let ground = highest(|s| s.faces.ground.contains(&true) || !s.faces.ground_left_out.is_empty());
    let all = highest(|s| !s.faces.faces.is_empty()).or_else(|| highest(|s| !s.faces.left_out.is_empty()));
    // LoD 0 tried whole is the union of its faces too: not tried twice. Its ground alone is, as a
    // wall past the coordinate limit fails the whole and not the ground.
    let all = all.filter(|rank| !(lod0 && *rank == 0.0));
    let sources = [lod0.then_some((0.0, false, true)), ground.map(|rank| (rank, true, true)), all.map(|rank| (rank, false, false))];
    let (mut first_lod, mut passed_unusable) = (None, false);
    for (i, (rank, ground_only, lone)) in sources.into_iter().flatten().enumerate() {
        let attempt = footprint_from(&surfaces, rank, ground_only, lone, budget);
        if i == 0 {
            first_lod = attempt.lod.clone();
        }
        let Some(geometry) = attempt.geometry else {
            passed_unusable |= attempt.unusable;
            continue;
        };
        counts.wall_hulls += usize::from(attempt.hull == Some(Hull::NoFaces));
        // Faces left out past the cap are why it is a hull: said as such, not as faces that
        // couldn't be merged.
        let unmerged = attempt.hull == Some(Hull::Unmerged);
        counts.capped += usize::from(unmerged && attempt.truncated);
        counts.unmerged += usize::from(unmerged && !attempt.truncated);
        return (Some(geometry), attempt.lod, passed_unusable);
    }
    (None, first_lod, false)
}

/// One source's try at a footprint.
struct Attempt {
    geometry: Option<Geometry>,
    lod: Option<String>,
    /// Why it is a hull, if it is.
    hull: Option<Hull>,
    /// Faces past the cap were left out.
    truncated: bool,
    /// Some X or Y is one a footprint can't take.
    unusable: bool,
}

/// The footprint from one source: the faces of the surfaces at `rank`, only those marked
/// `GroundSurface` when `ground_only`. With `lone`, a single face is the footprint as it stands.
fn footprint_from(surfaces: &[Surface], rank: f64, ground_only: bool, lone: bool, budget: &mut usize) -> Attempt {
    let (mut faces, mut left_out): (Vec<&Vec<Vec<P3>>>, Vec<&Vec<P3>>) = (Vec::new(), Vec::new());
    let (mut truncated, mut lod) = (false, None);
    for s in surfaces.iter().filter(|s| s.rank == rank) {
        lod = lod.or_else(|| s.lod.clone());
        if ground_only {
            // The ground's footprint is whole unless ground faces were left out: walls and roofs
            // past the cap don't change it (their points still count for the heights), so they
            // need no notice.
            truncated |= !s.faces.ground_left_out.is_empty();
            faces.extend(s.faces.faces.iter().zip(&s.faces.ground).filter(|(_, ground)| **ground).map(|(face, _)| face));
            left_out.extend(&s.faces.ground_left_out);
        } else {
            truncated |= s.faces.truncated;
            faces.extend(&s.faces.faces);
            left_out.extend(&s.faces.left_out);
            left_out.extend(&s.faces.ground_left_out);
        }
    }
    // From LoD 0 or the ground, one face is the footprint as it stands.
    if lone
        && !truncated
        && let [face] = faces.as_slice()
        && let Some(geometry) = lone_face(face)
    {
        return Attempt { geometry: Some(geometry), lod, hull: None, truncated: false, unusable: false };
    }
    let points: Vec<P3> = faces.iter().flat_map(|f| f.iter()).chain(left_out.iter().copied()).flatten().copied().collect();
    let unusable = !points.iter().all(usable_xy);
    let (geometry, hull) = footprint(&faces, truncated, std::slice::from_ref(&points), budget);
    Attempt { geometry, lod, hull, truncated, unusable }
}

/// The horizontal part of the compound (and 3D) systems city models name, some of whose definitions
/// here are missing or ask for grids: heights are kept as they come, not converted.
pub(crate) fn horizontal_epsg(code: u32) -> u32 {
    match code {
        // Amersfoort / RD New + NAP height.
        7415 => 28992,
        // OSGB36 / British National Grid + ODN height.
        7405 => 27700,
        // ETRS89 / UTM zones 31N, 32N and 33N + DHHN92; 32N and 33N + DVR90.
        5554 => 25831,
        5555 | 7416 => 25832,
        5556 | 7417 => 25833,
        // JGD2011 + JGD2011 (vertical) height.
        6697 => 6668,
        // NAD83 + NAVD88 height.
        5498 => 4269,
        // WGS 84 in 3D, and + EGM2008 height.
        4979 | 9518 => 4326,
        c => c,
    }
}

/// Vertical systems that measure heights, upward, in metres, by EPSG code: no notice.
const METRE_HEIGHTS: [u32; 31] = [
    3855, 3900, 5613, 5621, 5701, 5703, 5705, 5709, 5710, 5711, 5713, 5714, 5717, 5720, 5728, 5729, 5730, 5731, 5732, 5773, 5776, 5783,
    5797, 5799, 5941, 6638, 6647, 6695, 7837, 7839, 9389,
];
/// Vertical systems whose unit isn't the metre or whose axis points down (a depth), by EPSG code: the
/// unit, and whether it measures depth.
const OTHER_VERTICALS: [(u32, &str, bool); 10] = [
    (5702, "US survey feet", false),
    (6360, "US survey feet", false),
    (8052, "US survey feet", false),
    (8228, "feet", false),
    (8050, "feet", false),
    (5715, "metres", true),
    (6357, "metres", true),
    (6358, "US survey feet", true),
    (8051, "feet", true),
    (8053, "US survey feet", true),
];

/// The named vertical system or geographic 3D height axis, independent of horizontal axis order.
pub(crate) fn line_vertical(system: &str) -> Option<crate::crs_block::CrsBlock> {
    vertical_of_code(line_vertical_code(system)?)
}

pub(crate) fn line_vertical_code(system: &str) -> Option<u32> {
    crate::ogc::warp::epsg_of(crate::gml::vertical(system).unwrap_or(system))
}

pub(crate) fn vertical_of_code(code: u32) -> Option<crate::crs_block::CrsBlock> {
    let vertical = crate::crs_block::CrsBlock::of_code(code)?;
    if vertical.is_ellipsoidal() {
        return Crs::from_epsg(code).and_then(crate::raster::heights::said_by_code);
    }
    Some(vertical)
}

fn same_vertical_code(a: u32, b: u32) -> bool {
    if a == b {
        return true;
    }
    let (Some(va), Some(vb)) = (vertical_of_code(a), vertical_of_code(b)) else {
        return false;
    };
    va.same_system(&vb)
        && (!va.is_ellipsoidal() || Crs::from_epsg(a).and_then(Crs::geographic_code) == Crs::from_epsg(b).and_then(Crs::geographic_code))
}

enum VerticalDrop {
    Mixed(usize),
    WrongDatum(usize),
}

/// A layer has room for one vertical system. Track both lines that name one and retained
/// height-bearing lines whose vertical system is unknown, so a mixture resolves to unknown.
#[derive(Default)]
struct LineReferences {
    first: Option<u32>,
    count: usize,
    unknown: usize,
    mixed: bool,
}

impl LineReferences {
    fn known(code: u32) -> Self {
        Self { first: Some(code), count: 1, unknown: 0, mixed: false }
    }

    fn unknown() -> Self {
        Self { first: None, count: 0, unknown: 1, mixed: false }
    }

    fn add(&mut self, other: Self) {
        self.unknown += other.unknown;
        if let Some(code) = other.first {
            let first = *self.first.get_or_insert(code);
            self.mixed |= other.mixed || (!self.mixed && !same_vertical_code(first, code));
            self.count += other.count;
        }
    }

    fn block(self, crs: Crs) -> (Option<crate::crs_block::CrsBlock>, Option<VerticalDrop>) {
        use crate::crs_block::CrsBlock;
        if self.mixed || (self.first.is_some() && self.unknown > 0) {
            return (Some(CrsBlock::unknown()), Some(VerticalDrop::Mixed(self.count + self.unknown)));
        }
        let Some(code) = self.first else { return (None, None) };
        let Some(vertical) = vertical_of_code(code) else { return (None, None) };
        if vertical.is_ellipsoidal() && Crs::from_epsg(code).and_then(Crs::geographic_code) != crs.geographic_code() {
            return (Some(CrsBlock::unknown()), Some(VerticalDrop::WrongDatum(self.count)));
        }
        (Some(vertical), None)
    }
}

/// A file's ellipsoidal heights belong to the named datum. A horizontal override in another
/// datum cannot give the same meaning to the unchanged numbers.
pub(crate) fn line_vertical_in(
    mut vertical: Option<crate::crs_block::CrsBlock>,
    named: Option<&str>,
    crs: Crs,
    rows: &[Row],
    notes: &mut crate::loss::Notes,
) -> Option<crate::crs_block::CrsBlock> {
    if vertical.as_ref().is_some_and(crate::crs_block::CrsBlock::is_ellipsoidal)
        && !named.and_then(known_system).and_then(Crs::geographic_code).is_some_and(|datum| Some(datum) == crs.geographic_code())
    {
        if rows.iter().any(|row| row.line_z.is_some()) {
            notes.push(crate::raster::wkt::vertical_dropped(
                "ellipsoidal heights belong to a different datum than the chosen horizontal system",
            ));
        }
        vertical = Some(crate::crs_block::CrsBlock::unknown());
    }
    vertical
}

/// What a compound system's vertical part (`system`, as a file names it) means for the heights, when
/// it isn't a height in metres: a unit other than the metre, a depth, or a system RustGIS doesn't
/// know. Heights are kept as the file has them, and Style › Extrusion reads metres upward.
pub(crate) fn vertical_note(system: &str) -> Option<String> {
    let code = vertical_code(system)?;
    let shown: String = system.chars().take(80).collect();
    Some(match OTHER_VERTICALS.iter().find(|(c, _, _)| Some(*c) == code) {
        Some((_, unit, false)) => format!(
            "a vertical system the file names ({shown}) measures heights in {unit}: z_min, z_max, height and base_height are kept as the file has them, and Style › Extrusion reads metres, so objects may stand at the wrong height"
        ),
        Some((_, unit, true)) => format!(
            "a vertical system the file names ({shown}) measures depth, downward, in {unit}: z_min and z_max are kept as the file has them, so the lower value is the higher point, and base_height is how far an object's top is below its topmost object's top; Style › Extrusion reads heights in metres"
        ),
        None => format!(
            "a vertical system the file names ({shown}) is one RustGIS doesn't know the unit or direction of: z_min, z_max, height and base_height are kept as the file has them, and Style › Extrusion reads heights in metres"
        ),
    })
}

/// A compound system's vertical part (`system`, as a file names it) by its EPSG code, the name
/// standing for one that names none; none when it is a height in metres, which needs no notice.
pub(crate) fn vertical_code(system: &str) -> Option<Option<u32>> {
    let code = crate::ogc::warp::epsg_of(system);
    (!code.is_some_and(|c| METRE_HEIGHTS.contains(&c))).then_some(code)
}

/// The system a name stands for, by its horizontal part, if RustGIS knows it.
pub(crate) fn known_system(system: &str) -> Option<Crs> {
    crate::ogc::warp::epsg_of(system).and_then(|c| Crs::from_epsg(horizontal_epsg(c)))
}

/// How far a file's X and Y go from 0, taken in as its points are read, so a reader that streams its
/// objects needs no list of every vertex. A coordinate that isn't a number goes past every bound.
#[derive(Clone, Copy, Default)]
pub(crate) struct Reach {
    x: f64,
    y: f64,
}

impl Reach {
    /// Takes in a point's X and Y.
    pub(crate) fn add(&mut self, p: &P3) {
        let far = |reach: f64, v: f64| if v.is_nan() { f64::INFINITY } else { reach.max(v.abs()) };
        (self.x, self.y) = (far(self.x, p[0]), far(self.y, p[1]));
    }

    /// Whether every X is within `x` of 0 and every Y within `y`.
    fn within(&self, x: f64, y: f64) -> bool {
        self.x <= x && self.y <= y
    }
}

/// The coordinate system: the one given, the one the file names (`named`), or longitude/latitude
/// when it names none and every point (`reach`) can be one. Anything else is an error, not a guess.
/// A file only names EPSG codes: what it says is never registered as a new definition. When it
/// names a vertical system (`vertical_named`), that system's unit, said by the reader, is its
/// heights', not the horizontal one's.
pub(crate) fn coordinate_system(
    file_name: &str,
    given: Option<Crs>,
    named: Option<&str>,
    vertical_named: bool,
    reach: &Reach,
    notes: &mut crate::loss::Notes,
) -> Result<Crs> {
    let crs = match (given, named) {
        (Some(crs), named) => {
            // What the file names is said whenever the system given takes its place, known or not.
            match named.map(|system| (system, known_system(system))) {
                Some((_, Some(own))) if own != crs => {
                    notes.push(format!("the file names {}, and is read in {}, the coordinate system given", own.label(), crs.label()));
                }
                Some((system, None)) => {
                    let system: String = system.chars().take(80).collect();
                    notes.push(format!(
                        "the file names a coordinate system RustGIS doesn't know ({system}), and is read in {}, the coordinate system given",
                        crs.label()
                    ));
                }
                _ => {}
            }
            crs
        }
        (None, Some(system)) => known_system(system).ok_or_else(|| {
            let system: String = system.chars().take(80).collect();
            DataError::Format(format!("{file_name}: it names a coordinate system RustGIS doesn't know ({system}); give one with the crs parameter of layer.addData (from the command line, Python or the AI Assistant)"))
        })?,
        (None, None) if reach.within(180.0, 90.0) => {
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::AssumedCrs,
                "the file names no coordinate system: its coordinates are read as longitude/latitude; for a model in local metres give \"crs\": \"ENGINEERING\" when adding it",
            ));
            return Ok(Crs::LonLat);
        }
        (None, None) => {
            return Err(DataError::Format(format!(
                "{file_name}: it names no coordinate system and its coordinates aren't longitude/latitude, so it can't be placed; name one in the file, or give it with the crs parameter of layer.addData (an EPSG code, or ENGINEERING for a model in local metres; from the command line, Python or the AI Assistant)"
            )));
        }
    };
    if crs.is_geocentric() {
        return Err(DataError::Format(format!("{file_name}: {} is a geocentric coordinate system, which isn't a map's", crs.label())));
    }
    if crs == Crs::LonLat && !reach.within(180.5, 90.5) {
        notes.push("coordinates are not longitude/latitude; RustGIS reads them as WGS 84 and they may draw out of place");
    }
    if let Some(unit) = crs.height_unit_not_metre().filter(|_| !vertical_named) {
        notes.push(format!(
            "{} measures in {unit}: z_min, z_max, height and base_height are kept as the file has them, and Style › Extrusion reads metres, so objects may stand at the wrong height",
            crs.label()
        ));
    }
    Ok(crs)
}

/// The names a layer's attributes go by, as the file spells them, decided from all its objects so a
/// column holds one source attribute: one named as a field every row has, or the same as another
/// of the layer but for case, takes the first number that leaves it apart from every other.
fn attribute_names<'a>(objects: impl Iterator<Item = &'a Built>, counts: &mut Counts) -> HashMap<String, String> {
    let mut spellings: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for b in objects {
        for (name, _) in &b.attributes {
            if seen.insert(name.as_str()) {
                spellings.push(name.as_str());
            }
        }
    }
    let mut used: HashSet<String> = spellings.iter().map(|n| n.to_ascii_lowercase()).collect();
    // The first spelling of each name not a field's keeps it.
    let mut first: HashMap<String, &str> = HashMap::new();
    // The number each name goes on from, whatever its case: `used` is finite, so one is always
    // free, and the spellings of a name don't each search again past the same numbers.
    let mut next: HashMap<String, usize> = HashMap::new();
    let mut names = HashMap::new();
    for name in spellings {
        let lower = name.to_ascii_lowercase();
        if is_reserved(name) {
            counts.renamed.insert(name.chars().take(64).collect());
        } else if *first.entry(lower.clone()).or_insert(name) != name {
            counts.cased.insert(name.chars().take(64).collect());
        } else {
            continue;
        }
        let k = next.entry(lower).or_insert(1);
        let free = loop {
            let candidate = format!("{name}_{k}");
            *k += 1;
            if used.insert(candidate.to_ascii_lowercase()) {
                break candidate;
            }
        };
        names.insert(name.to_string(), free);
    }
    names
}

/// The rows, heights and solids of a file's objects as layers, with the file's notes and one notice
/// per kind of what was left out. `stem` names the layers. The rows' geometries come in `crs` and
/// are converted to longitude/latitude here.
pub(crate) fn finish(
    file_name: &str,
    stem: &str,
    mut rows: Vec<Row>,
    mut built: Vec<Built>,
    mut counts: Counts,
    notes: crate::loss::Notes,
    crs: Crs,
    vertical: Option<crate::crs_block::CrsBlock>,
) -> Result<Vec<(Dataset, ReadReport)>> {
    // Converted once every object is in: a reader that streams its objects knows its system, and
    // whether the coordinates fit it, only then.
    if crs != Crs::LonLat {
        let to_lonlat = crs.transformer().map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
        let mut objects = HashSet::new();
        let mut beyond = HashSet::new();
        for row in &mut rows {
            // Kept as the file holds it, in its system; marked, as it doesn't draw, when it has no
            // place in longitude/latitude.
            if let Some(g) = &row.geometry {
                match crate::io::places_lonlat_extent(g, &to_lonlat) {
                    Some(e) => {
                        if e.beyond_lonlat() {
                            beyond.insert(row.object);
                        }
                    }
                    None => {
                        (row.unconverted, row.draws) = (true, false);
                        objects.insert(row.object);
                    }
                }
            }
        }
        counts.unconverted += objects.len();
        // Those that convert, beyond longitude/latitude: they draw out of place, said.
        counts.beyond = crate::io::beyond_lonlat_note("city objects", beyond.len(), crs);
    }
    counts.parent_rounds = raise_parents(&mut built, MAX_PARENT_VISITS).unwrap_or(0);
    counts.ground_rounds = set_grounds(&mut built, MAX_PARENT_VISITS).unwrap_or(0);
    counts.unknown_parents = {
        let ids: HashSet<&str> = built.iter().map(|b| b.id.as_str()).collect();
        built.iter().filter(|b| b.parent_ids.iter().any(|p| !ids.contains(p.as_str()))).count()
    };
    let overflows = |b: &Built| b.z.is_some_and(|(lo, hi)| !(hi - lo).is_finite() || b.ground.is_some_and(|g| !(lo - g).is_finite()));
    counts.height_overflows = built.iter().filter(|b| overflows(b)).count();
    let is_3d = |b: &Built| b.solid || b.z.is_some_and(|(lo, hi)| hi > lo);
    counts.footprints = rows
        .iter()
        .filter(|r| r.family == Family::Polygon && r.geometry.is_some() && !r.unconverted)
        .filter(|r| built.get(r.object).is_some_and(is_3d))
        .count();
    // None of them has a place there: its system doesn't seem to match the coordinates, said so,
    // and the objects kept, so Define Projection can set the one that does.
    counts.all_unconverted = counts.unconverted > 0 && rows.iter().all(|r| r.geometry.is_none() || r.unconverted);
    counts.crs = Some(crs);

    let mut out = layers(stem, rows, &built, crs, vertical, &mut counts)?;
    if out.is_empty() {
        let mut why = String::new();
        if counts.tin_reliefs > 0 {
            why = format!(": it holds {} TINRelief objects, which aren't drawn", counts.tin_reliefs);
        } else if counts.skipped > 0 {
            why = format!(": {} city objects couldn't be read", counts.skipped);
        }
        return Err(DataError::Format(format!("{file_name}: nothing to draw{why}")));
    }
    if let Some((_, report)) = out.first_mut() {
        report.skipped += counts.skipped;
        report.messages.extend(notes);
        report.messages.extend(messages(&counts));
    }
    Ok(out)
}

/// What one object makes.
pub(crate) struct ObjectRows {
    /// One per geometry family.
    pub(crate) rows: Vec<Row>,
    pub(crate) z: Option<(f64, f64)>,
    pub(crate) solid: bool,
}

/// A family's parts at the highest level of detail an object has: its other levels are other
/// pictures of it, not more of it, as for its surfaces. Parts that draw something go before any
/// level: a line of one point at LoD 2 doesn't take the place of a road drawn at LoD 1, nor do
/// points that a transform took past the numbers [`usable_xy`] takes take the place of good ones.
pub(crate) struct Highest<T> {
    drawable: bool,
    /// Its parts' X and Y are all ones [`usable_xy`] takes: the parts kept share it, as they share
    /// `drawable` and `rank`.
    usable: bool,
    rank: f64,
    lod: Option<String>,
    parts: Vec<T>,
    /// The highest level of detail with a geometry whose X or Y can't be drawn ([`usable_xy`]).
    unusable: Option<f64>,
    /// One of those would draw something but for its X or Y.
    would_draw: bool,
}

impl<T> Default for Highest<T> {
    fn default() -> Self {
        Highest { drawable: false, usable: false, rank: f64::NEG_INFINITY, lod: None, parts: Vec::new(), unusable: None, would_draw: false }
    }
}

impl<T> Highest<T> {
    /// Adds a geometry's parts at the level of detail `rank` (a number to compare), written `lod`.
    fn add(&mut self, rank: f64, lod: impl FnOnce() -> Option<String>, parts: Vec<T>, usable: bool, drawable: bool) {
        if !usable {
            self.unusable = Some(self.unusable.map_or(rank, |r| r.max(rank)));
            self.would_draw |= drawable;
        }
        let drawable = usable && drawable;
        // Usable parts go before others at a higher level too: a line of one point kept is a row
        // with geometry, and the one left out is said.
        let key = |d: bool, u: bool, r: f64| (d, u, r);
        if key(drawable, usable, rank) > key(self.drawable, self.usable, self.rank) {
            *self = Highest { drawable, usable, rank, lod: lod(), parts: Vec::new(), ..*self };
        }
        if drawable == self.drawable && usable == self.usable && rank == self.rank {
            self.parts.extend(parts);
        }
    }

    /// A geometry whose X or Y can't be drawn was left out, at this level or above, though
    /// the family draws: no notice says so otherwise.
    fn left_unusable(&self) -> bool {
        self.drawable && self.unusable.is_some_and(|r| r >= self.rank)
    }

    /// A geometry that would draw but for its X or Y was left out, and the family keeps one that
    /// draws nothing (a line of one point).
    fn lost_unusable(&self) -> bool {
        !self.drawable && self.would_draw
    }
}

impl Highest<(Vec<P3>, Option<u32>)> {
    /// Adds a geometry's lines, which the caller has found aren't empty. They draw when one has two
    /// different points.
    pub(crate) fn add_lines(&mut self, rank: f64, lod: impl FnOnce() -> Option<String>, lines: Vec<Vec<P3>>) {
        self.add_named_lines(rank, lod, lines.into_iter().map(|line| (line, None)).collect());
    }

    pub(crate) fn add_named_lines(&mut self, rank: f64, lod: impl FnOnce() -> Option<String>, lines: Vec<(Vec<P3>, Option<u32>)>) {
        let usable = lines.iter().flat_map(|(line, _)| line).all(usable_xy);
        // Two points that differ, told apart only by X and Y that are numbers: NaN differs from itself.
        let drawable = lines.iter().any(|(line, _)| {
            let mut points = line.iter().filter(|p| !p[0].is_nan() && !p[1].is_nan());
            points.next().is_some_and(|first| points.any(|p| first[..2] != p[..2]))
        });
        self.add(rank, lod, lines, usable, drawable);
    }
}

impl Highest<(P3, bool)> {
    /// Adds a geometry's points, which the caller has found aren't empty, each with whether it is
    /// a geometry instance's.
    pub(crate) fn add_points(&mut self, rank: f64, lod: impl FnOnce() -> Option<String>, points: Vec<(P3, bool)>) {
        let usable = points.iter().all(|(p, _)| usable_xy(p));
        self.add(rank, lod, points, usable, true);
    }
}

/// The fewest bytes a 3D point written out takes (`1 2 3 `), as a city model's points are: the points implicit geometries place, all
/// their instances together, are at most a file's size over it, as many as it could write out, so a
/// large prototype placed many times can't make reading grow as their product.
pub(crate) const POINT_BYTES: usize = 6;

/// Where an implicit geometry (CityGML's `ImplicitGeometry`, CityJSON's `GeometryInstance`) puts its
/// prototype: a 4×4 matrix written row by row, multiplied with each point of the prototype in
/// homogeneous coordinates `(x, y, z, 1)`, and the reference point added to the result (OGC 12-019
/// §8.3; CityJSON 1.1 §3.4). The prototype's points are in its own local system; the reference point
/// is in the file's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placement {
    /// The first three rows; the fourth is `0 0 0 1`.
    rows: [[f64; 4]; 3],
    at: P3,
}

impl Placement {
    /// A placement from the matrix's 16 numbers, row by row. None unless they are 16 finite numbers
    /// whose last row is `0 0 0 1`: a matrix that projects (one the standard allows) isn't read.
    pub(crate) fn new(matrix: &[f64], at: P3) -> Option<Placement> {
        if matrix.len() != 16 || !matrix.iter().chain(&at).all(|v| v.is_finite()) || matrix.get(12..) != Some(&[0.0, 0.0, 0.0, 1.0][..]) {
            return None;
        }
        let row = |k: usize| -> Option<[f64; 4]> { matrix.get(k * 4..k * 4 + 4)?.try_into().ok() };
        Some(Placement { rows: [row(0)?, row(1)?, row(2)?], at })
    }

    /// The reference point.
    pub(crate) fn reference(&self) -> P3 {
        self.at
    }

    fn placed(&self, [x, y, z]: P3) -> P3 {
        let out = self.rows.map(|r| r[0] * x + r[1] * y + r[2] * z + r[3]);
        [out[0] + self.at[0], out[1] + self.at[1], out[2] + self.at[2]]
    }

    /// A prototype's point where it is placed; None when that isn't a finite number.
    pub(crate) fn place(&self, p: &P3) -> Option<P3> {
        let placed = self.placed(*p);
        placed.iter().all(|v| v.is_finite()).then_some(placed)
    }

    /// Places a line's XY even when its Z is absent or unusable, provided the matrix takes no Z
    /// into X or Y. Keeps an infinite Z until the output layer counts it and leaves its slot empty.
    pub(crate) fn place_line_vertex(&self, &[x, y, z]: &P3) -> Option<P3> {
        let [px, py, height] = self.placed([x, y, if z.is_finite() { z } else { 0.0 }]);
        // Without a finite Z, X and Y are known only where the matrix takes no Z into them.
        let px = if z.is_finite() || self.rows[0][2] == 0.0 { px } else { f64::NAN };
        let py = if z.is_finite() || self.rows[1][2] == 0.0 { py } else { f64::NAN };
        (px.is_finite() && py.is_finite()).then_some([px, py, if z.is_finite() { height } else { z }])
    }
}

/// An object's lowest and highest Z, and whether some height wasn't a finite number.
#[derive(Default)]
pub(crate) struct Heights {
    z: Option<(f64, f64)>,
    bad: bool,
}

impl Heights {
    /// Takes in some points' heights.
    pub(crate) fn add(&mut self, points: &[P3]) {
        for h in points.iter().map(|p| p[2]) {
            if h.is_finite() {
                self.z = Some(self.z.map_or((h, h), |(lo, hi): (f64, f64)| (lo.min(h), hi.max(h))));
            } else {
                self.bad = true;
            }
        }
    }
}

/// What a reader finds in one object's geometries: its surfaces, its lines and points at their
/// highest level of detail (points with whether each is a geometry instance's), its heights, and
/// whether it has solids. The heights are those of every point, line and ring the reader keeps, but
/// not the reference point of a geometry instance whose shape isn't placed (a point flagged so).
#[derive(Default)]
pub(crate) struct ObjectParts {
    pub(crate) surfaces: Vec<Surface>,
    pub(crate) lines: Highest<(Vec<P3>, Option<u32>)>,
    pub(crate) points: Highest<(P3, bool)>,
    pub(crate) heights: Heights,
    pub(crate) solid: bool,
}

/// Whether the heights of some points differ.
fn heights_differ<'a>(mut points: impl Iterator<Item = &'a P3>) -> bool {
    let finite = points.by_ref().map(|p| p[2]).find(|h| h.is_finite());
    finite.is_some_and(|first| points.any(|p| p[2].is_finite() && p[2] != first))
}

/// An object's rows, its heights, and whether it has solids, from its parts.
pub(crate) fn object_rows(parts: ObjectParts, object: usize, counts: &mut Counts, budget: &mut usize) -> Result<ObjectRows> {
    let ObjectParts { surfaces, lines, points, heights, solid } = parts;
    counts.bad_heights += usize::from(heights.bad);
    let mut rows = Vec::new();
    // Counted once for the object, whichever of its families are lost.
    let mut shapeless = false;
    // A geometry with X or Y that can't be drawn was passed over for another: counted once too.
    let mut unusable = lines.left_unusable() || points.left_unusable();
    // One that would have drawn was left out, and what is kept draws nothing: not shapeless, so said
    // apart.
    let mut lost = false;
    let mut push = |family: Family,
                    lod: Option<String>,
                    geometry: Option<Geometry>,
                    line_z: Option<Vec<f64>>,
                    line_references: LineReferences,
                    z_dropped: bool,
                    drawable: bool| {
        shapeless |= geometry.is_none();
        let draws = drawable && geometry.is_some();
        rows.push(Row { family, geometry, line_z, line_references, object, lod, z_dropped, unconverted: false, draws });
    };
    if !surfaces.is_empty() {
        let (geometry, lod, passed_unusable) = object_footprint(surfaces, counts, budget);
        unusable |= passed_unusable;
        push(Family::Polygon, lod, geometry, None, LineReferences::default(), false, true);
    }
    let coords = |p: &[P3]| p.iter().map(|p| Coord::new(p[0], p[1])).collect::<Vec<_>>();
    let lines_lost = lines.lost_unusable();
    let Highest { lod: line_lod, parts: lines, drawable: lines_draw, usable: lines_usable, .. } = lines;
    if !lines.is_empty() {
        let geometry = lines_usable.then(|| Geometry::Line(lines.iter().map(|(line, _)| coords(line)).collect()));
        lost |= lines_lost && geometry.is_some();
        let mut z = None;
        if lines_usable && lines.iter().flat_map(|(line, _)| line).any(|p| p[2].is_finite()) {
            let mut values = Vec::new();
            values
                .try_reserve_exact(lines.iter().map(|(line, _)| line.len()).sum())
                .map_err(|_| DataError::Format("not enough memory for city model line heights".into()))?;
            for (i, &[_, _, h]) in lines.iter().flat_map(|(line, _)| line).enumerate() {
                if i.is_multiple_of(4096) {
                    crate::progress::check()?;
                }
                values.push(if h.is_finite() { h } else { f64::NAN });
            }
            z = Some(values);
        }
        let dropped = lines_usable && lines.iter().flat_map(|(line, _)| line).any(|p| p[2].is_infinite());
        let mut references = LineReferences::default();
        if z.is_some() {
            for (line, code) in &lines {
                if !line.iter().any(|p| p[2].is_finite()) {
                    continue;
                }
                match code {
                    Some(code) => references.add(LineReferences::known(*code)),
                    None => references.add(LineReferences::unknown()),
                }
            }
        }
        push(Family::Line, line_lod, geometry, z, references, dropped, lines_draw);
    }
    let Highest { lod: point_lod, parts: points, usable: points_usable, .. } = points;
    // Only those drawn: a point row kept without geometry draws no instance.
    if points_usable {
        counts.instances += points.iter().filter(|(_, instance)| *instance).count();
    }
    let points: Vec<P3> = points.into_iter().map(|(p, _)| p).collect();
    if !points.is_empty() {
        let geometry = points_usable.then(|| match points.as_slice() {
            [p] => Geometry::Point(Coord::new(p[0], p[1])),
            many => Geometry::MultiPoint(coords(many)),
        });
        push(Family::Point, point_lod, geometry, None, LineReferences::default(), heights_differ(points.iter()), true);
    }
    counts.no_footprint += usize::from(shapeless);
    counts.unusable_passed += usize::from(unusable);
    counts.unusable_lost += usize::from(lost);
    Ok(ObjectRows { rows, z: heights.z, solid })
}

/// An object's heights take in its children's: a building whose solids are all in its parts stands
/// as tall as they do, though its own geometry is a flat outline or nothing. As many rounds as there
/// are objects settle any chain or cycle, but only as many as `visits` pays for, and never fewer than
/// [`MIN_PARENT_ROUNDS`], so a crafted chain's cost is bounded. Gives the rounds it stopped after,
/// when heights were still moving.
pub(crate) fn raise_parents(built: &mut [Built], visits: usize) -> Option<usize> {
    let links: Vec<Vec<usize>> = {
        let index: HashMap<&str, usize> = built.iter().enumerate().map(|(i, b)| (b.id.as_str(), i)).collect();
        built.iter().map(|b| b.parent_ids.iter().filter_map(|p| index.get(p.as_str()).copied()).collect()).collect()
    };
    let per_round = links.iter().map(|l| l.len() + 1).sum::<usize>().max(1);
    let rounds = built.len().min(visits / per_round).max(MIN_PARENT_ROUNDS);
    for _ in 0..rounds {
        let mut changed = false;
        for (i, parents) in links.iter().enumerate() {
            let Some((lo, hi)) = built.get(i).and_then(|b| b.z) else { continue };
            for &p in parents {
                if let Some(parent) = built.get_mut(p) {
                    let raised = parent.z.map_or((lo, hi), |(a, b)| (a.min(lo), b.max(hi)));
                    changed |= parent.z != Some(raised);
                    parent.z = Some(raised);
                }
            }
        }
        if !changed {
            return None;
        }
    }
    // The last round may have been the one that settled it: that says too much, never too little.
    Some(rounds)
}

/// Each object's ground: the lowest Z of the topmost object it is part of (of the lowest, when it is
/// part of several), so a part over a building's roof starts at its lowest point's height above the
/// building's lowest point (its basement's, when it has one), and a building at 0. A group's
/// members aren't parts of the group: their ground is their own. Heights are passed up first
/// ([`raise_parents`]), so each object's lowest Z is at most its parts', and the ground is the
/// least of its own and its parents'. Run in as many rounds as passing heights up, and bounded the
/// same way; gives the rounds it stopped after, when grounds were still moving. Not looking at
/// Cancel: like passing heights up, a pass over objects already read.
pub(crate) fn set_grounds(built: &mut [Built], visits: usize) -> Option<usize> {
    let links: Vec<Vec<usize>> = {
        let index: HashMap<&str, usize> = built.iter().enumerate().map(|(i, b)| (b.id.as_str(), i)).collect();
        let group = |p: &usize| built.get(*p).is_some_and(|b| b.ty == "CityObjectGroup");
        built.iter().map(|b| b.parent_ids.iter().filter_map(|p| index.get(p.as_str()).copied()).filter(|p| !group(p)).collect()).collect()
    };
    for b in built.iter_mut() {
        b.ground = b.z.map(|(lo, _)| lo);
    }
    let per_round = links.iter().map(|l| l.len() + 1).sum::<usize>().max(1);
    let rounds = built.len().min(visits / per_round).max(MIN_PARENT_ROUNDS);
    for _ in 0..rounds {
        let mut changed = false;
        for (i, parents) in links.iter().enumerate() {
            let lowest = parents.iter().filter_map(|&p| built.get(p).and_then(|b| b.ground)).fold(f64::INFINITY, f64::min);
            if let Some(b) = built.get_mut(i)
                && let Some(ground) = b.ground
                && lowest < ground
            {
                b.ground = Some(lowest);
                changed = true;
            }
        }
        if !changed {
            return None;
        }
    }
    Some(rounds)
}

/// A row's properties, its attributes under their layer's `names` (unique, as [`attribute_names`]
/// makes them), sorted by name as a GeoJSON feature's are. Attributes are borrowed, not copied.
fn properties<'a>(b: &'a Built, lod: Option<&'a str>, names: &'a HashMap<String, String>) -> BTreeMap<&'a str, Cow<'a, Json>> {
    let (lo, hi) = (b.z.map(|z| z.0), b.z.map(|z| z.1));
    let parent = (!b.parent_ids.is_empty()).then(|| b.parent_ids.join(", "));
    let fixed = [
        ("id", Json::from(b.id.as_str())),
        ("type", Json::from(b.ty.as_str())),
        ("parent", parent.map_or(Json::Null, Json::from)),
        ("lod", lod.map_or(Json::Null, Json::from)),
    ];
    let heights = [
        ("z_min", number(lo)),
        ("z_max", number(hi)),
        (HEIGHT, number(lo.zip(hi).map(|(l, h)| h - l))),
        (BASE_HEIGHT, number(lo.zip(b.ground).map(|(l, g)| l - g))),
    ];
    let own = b.attributes.iter().map(|(k, v)| (names.get(k).map_or(k.as_str(), String::as_str), Cow::Borrowed(v)));
    fixed.into_iter().map(|(k, v)| (k, Cow::Owned(v))).chain(own).chain(heights.into_iter().map(|(k, v)| (k, Cow::Owned(v)))).collect()
}

/// A height as JSON: null when there is none, or it isn't a finite number.
fn number(v: Option<f64>) -> Json {
    v.and_then(serde_json::Number::from_f64).map_or(Json::Null, Json::Number)
}

/// A layer's fields in the order they show: the reader's own, the object's attributes (which GeoJSON's
/// reader gives sorted by name), then the heights.
fn field_order(fields: &[Field]) -> Vec<usize> {
    let rank = |f: &Field| {
        let lead = LEAD.iter().position(|r| *r == f.name);
        lead.or_else(|| HEIGHTS.iter().position(|r| *r == f.name).map(|at| LEAD.len() + 1 + at)).unwrap_or(LEAD.len())
    };
    let mut order: Vec<usize> = (0..fields.len()).collect();
    order.sort_by_key(|&i| fields.get(i).map_or(LEAD.len(), rank));
    order
}

/// Layer names made distinct, in order and ignoring case (as a `layer` pick reads them): types cut
/// to [`MAX_TYPE_IN_NAME`] may share a name, as may a type's lines and a type named so. A name
/// already given becomes the first `name (n)` no layer has.
pub(crate) fn unique_names(names: Vec<String>) -> Vec<String> {
    let mut taken: HashSet<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    let mut given: HashSet<String> = HashSet::new();
    names
        .into_iter()
        .map(|name| {
            if given.insert(name.to_ascii_lowercase()) {
                return name;
            }
            // `taken` is finite (a name and a suffixed one per layer, at most 64), so a free
            // number turns up; the fallback is never reached.
            let free = (2u32..).map(|n| format!("{name} ({n})")).find(|c| !taken.contains(&c.to_ascii_lowercase()));
            let free = free.unwrap_or(name);
            taken.insert(free.to_ascii_lowercase());
            given.insert(free.to_ascii_lowercase());
            free
        })
        .collect()
}

/// The rows as layers: their fields typed as GeoJSON's are, so a city model's attribute reads like
/// any. Those that draw something come first: a file named `.json` adds only the first layer, and
/// the cap leaves out the last.
fn layers(
    stem: &str,
    rows: Vec<Row>,
    built: &[Built],
    crs: Crs,
    vertical: Option<crate::crs_block::CrsBlock>,
    counts: &mut Counts,
) -> Result<Vec<(Dataset, ReadReport)>> {
    // The objects whose parts stand with polygons of their own: their heights take in the parts'
    // (`raise_parents`), so standing too they would cover the lower parts with the tallest one.
    let carried: HashSet<&str> = rows
        .iter()
        .filter(|r| r.family == Family::Polygon && r.geometry.is_some() && !r.unconverted)
        .filter_map(|r| built.get(r.object))
        .filter(|b| PARTS.contains(&b.ty.as_str()) && rises(b))
        .flat_map(|b| b.parent_ids.iter().map(String::as_str))
        .filter(|id| !id.is_empty())
        .collect();
    let mut groups: BTreeMap<(String, Family), Vec<(Row, &Built)>> = BTreeMap::new();
    for row in rows {
        let Some(b) = built.get(row.object) else { continue };
        groups.entry((b.ty.clone(), row.family)).or_default().push((row, b));
    }
    let total = groups.len();
    let mut families: HashMap<String, usize> = HashMap::new();
    for (ty, _) in groups.keys() {
        *families.entry(ty.clone()).or_default() += 1;
    }
    let mut sorted: Vec<_> = groups.into_iter().collect();
    // Layers that draw go first, and then those with some geometry: a `.json` file adds the first.
    sorted.sort_by_cached_key(|(_, rows)| (!rows.iter().any(|(r, _)| r.draws), !rows.iter().any(|(r, _)| r.geometry.is_some())));
    sorted.truncate(MAX_LAYERS);
    let names = unique_names(
        sorted
            .iter()
            .map(|((ty, family), _)| {
                let suffix = match family {
                    Family::Line if families.get(ty).is_some_and(|n| *n > 1) => " lines",
                    Family::Point if families.get(ty).is_some_and(|n| *n > 1) => " points",
                    _ => "",
                };
                let shown: String = ty.chars().take(MAX_TYPE_IN_NAME).collect();
                if total == 1 { stem.to_string() } else { format!("{stem} {shown}{suffix}") }
            })
            .collect(),
    );
    let mut out = Vec::with_capacity(total.min(MAX_LAYERS));
    let (mut mixed_lines, mut datum_lines) = (0usize, 0usize);
    for (((ty, family), rows), name) in sorted.into_iter().zip(names) {
        // A layer of volumes stands on its base, when one of them has a height to stand by, unless
        // every one of them stands in its parts.
        // An object kept with no place in longitude/latitude draws nothing, so doesn't count.
        let drawn = || rows.iter().filter(|(r, _)| r.geometry.is_some() && !r.unconverted);
        let standing = family == Family::Polygon
            && stands(&ty)
            && drawn().any(|(_, b)| rises(b))
            && !drawn().all(|(_, b)| carried.contains(b.id.as_str()));
        let renames = attribute_names(rows.iter().map(|(_, b)| *b), counts);
        // Typed as the GeoJSON reader types properties, without writing them out and reading them
        // back: first every value for the types, then each row's, one row at a time.
        let mut schema = crate::io::Schema::default();
        for (r, b) in &rows {
            for (k, v) in &properties(b, r.lod.as_deref(), &renames) {
                schema.see(k, v);
            }
        }
        let fields = schema.fields();
        let any = rows.iter().any(|(r, _)| r.geometry.is_some());
        let kind = match family {
            _ if !any => GeometryType::None,
            Family::Polygon => GeometryType::Polygon,
            Family::Line => GeometryType::Polyline,
            Family::Point => GeometryType::Point,
        };
        let order = field_order(&fields);
        // Where each field goes among the layer's, in `order`.
        let mut at = vec![0; fields.len()];
        for (to, &from) in order.iter().enumerate() {
            if let Some(slot) = at.get_mut(from) {
                *slot = to;
            }
        }
        let mut ds = Dataset::new(&name, kind, order.iter().filter_map(|&i| fields.get(i).cloned()).collect());
        let z_dropped = rows.iter().filter(|(r, _)| r.z_dropped && r.family != Family::Line).count();
        let infinite_z = rows.iter().filter(|(r, _)| r.z_dropped && r.family == Family::Line).count();
        let mut references = LineReferences::default();
        for (row, b) in rows {
            references.add(row.line_references);
            let mut attrs = vec![Value::Null; fields.len()];
            for (k, v) in &properties(b, row.lod.as_deref(), &renames) {
                let i = schema.index(k);
                if let Some(field) = i.and_then(|i| fields.get(i))
                    && let Some(slot) = i.and_then(|i| at.get(i)).and_then(|&to| attrs.get_mut(to))
                {
                    *slot = crate::io::coerce(Value::from_json(v), field.ty);
                }
            }
            let shape = match (row.geometry, row.line_z) {
                (Some(g), Some(z)) => {
                    let zm = Zm::new(Some(z), None).map_err(|e| DataError::Format(e.to_string()))?;
                    Some(Shape::with_zm(g, zm).map_err(|e| DataError::Format(e.to_string()))?)
                }
                (g, None) => g.map(Shape::flat),
                (None, Some(_)) => return Err(DataError::Format("city model line heights have no geometry".into())),
            };
            ds.push_next_shape(shape, attrs);
        }
        let mut report = ReadReport::default();
        if standing {
            report.extrusion = Some(crate::SuggestedExtrusion { height_field: HEIGHT.into(), base_field: BASE_HEIGHT.into() });
        }
        ds.crs = (crs != Crs::LonLat).then_some(crs);
        ds.held_in = crs;
        let (line_vertical, drop) = references.block(crs);
        match drop {
            Some(VerticalDrop::Mixed(n)) => mixed_lines += n,
            Some(VerticalDrop::WrongDatum(n)) => datum_lines += n,
            None => {}
        }
        ds.record_vertical(line_vertical.or_else(|| vertical.clone()));
        ds.drop_zm(&mut report, z_dropped);
        ds.zm_dropped |= infinite_z > 0;
        report.messages.count_infinite_zm(infinite_z as u64);
        out.push((ds, report));
    }
    if let Some((_, report)) = out.first_mut() {
        let mut parts = Vec::new();
        if mixed_lines > 0 {
            parts.push(format!("{mixed_lines} retained lines name different or unrecognised vertical systems"));
        }
        if datum_lines > 0 {
            parts.push(format!(
                "{datum_lines} retained lines have ellipsoidal heights in a different datum than the chosen horizontal system"
            ));
        }
        if !parts.is_empty() {
            report.messages.push(crate::raster::wkt::vertical_dropped(&parts.join("; ")));
        }
    }
    if total > MAX_LAYERS
        && let Some((_, report)) = out.first_mut()
    {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedOverLimit,
            format!("{} of {total} layers are left out: only the first {MAX_LAYERS} are read", total - MAX_LAYERS),
        ));
    }
    Ok(out)
}

/// Some of a set's names, for a notice, and how many more there are.
fn listed(names: &BTreeSet<String>) -> String {
    let mut text = names.iter().take(MAX_LISTED).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > MAX_LISTED {
        text.push_str(&format!(" and {} more", names.len() - MAX_LISTED));
    }
    text
}

/// One notice per kind, with a count.
pub(crate) fn messages(c: &Counts) -> Vec<crate::loss::Note> {
    use crate::loss::{LossCode as L, Note};
    let mut out = Vec::new();
    // Each a loss with its code, so --strict, Python and MCP see it; `None` for what isn't one.
    let mut say = |n: usize, code: Option<L>, text: String| {
        if n > 0 {
            out.push(match code {
                Some(code) => Note::loss(code, text),
                None => text.into(),
            });
        }
    };
    say(c.skipped, Some(L::DroppedFeature), format!("{} city objects couldn't be read and are left out", c.skipped));
    say(
        c.footprints,
        Some(L::ApproximatedMultipatch),
        format!(
            "{} 3D city objects are drawn as their footprints, with their lowest and highest Z in z_min and z_max, the difference in height, and in base_height how far their lowest point is above the lowest point of the topmost object they are part of (0 for that object)",
            c.footprints
        ),
    );
    say(
        c.wall_hulls,
        Some(L::ApproximatedMultipatch),
        format!("{} city objects with no faces seen from above are drawn as the outline of their points", c.wall_hulls),
    );
    say(
        c.unmerged,
        Some(L::ApproximatedMultipatch),
        if cfg!(target_arch = "wasm32") {
            format!("{} city objects are drawn as the outline of their points (the desktop app draws their footprints)", c.unmerged)
        } else {
            format!("{} city objects whose faces couldn't be merged are drawn as the outline of their points", c.unmerged)
        },
    );
    say(
        c.capped,
        Some(L::ApproximatedMultipatch),
        format!(
            "{} city objects have a geometry of more than {MAX_FACES} faces, past which faces aren't merged: they are drawn as the outline of their points",
            c.capped
        ),
    );
    say(
        c.no_footprint,
        Some(L::DroppedGeometry),
        format!(
            "{} city objects have a shape that can't be drawn (a footprint whose points don't outline an area, fewer than three or all on one line, or points whose X or Y isn't a finite number or is too large): the shape is kept without geometry",
            c.no_footprint
        ),
    );
    say(
        c.unusable_passed,
        Some(L::DroppedGeometry),
        format!(
            "{} city objects have a geometry whose X or Y can't be drawn (not a finite number, or too large), left out: they are drawn from another of their geometries or levels of detail",
            c.unusable_passed
        ),
    );
    say(
        c.unusable_lost,
        Some(L::DroppedGeometry),
        format!(
            "{} city objects have a line whose X or Y can't be drawn (not a finite number, or too large), left out: what is kept of their lines draws nothing",
            c.unusable_lost
        ),
    );
    say(c.no_geometry, None, format!("{} city objects have no geometry of their own: they are kept without geometry", c.no_geometry));
    say(
        c.bad_geometries,
        Some(L::DroppedGeometry),
        format!("{} geometries of city objects have vertex indexes that can't be read and are left out", c.bad_geometries),
    );
    say(
        c.bad_attributes,
        Some(L::DroppedValue),
        format!("{} city objects have attributes that aren't names and values, which are left out", c.bad_attributes),
    );
    say(c.addresses, Some(L::DroppedValue), format!("the addresses of {} city objects are left out", c.addresses));
    say(c.dropped_rings, Some(L::DroppedRing), format!("{} rings with fewer than three different points are left out", c.dropped_rings));
    say(
        c.instances,
        Some(L::ApproximatedMultipatch),
        format!(
            "{} geometry instances are drawn as a point at their reference point, with no height: their shape isn't placed (its template or prototype is missing, in another file, can't be read or draws nothing; its matrix is missing or can't be read; its placed point isn't a finite number; or placing every instance would cost many times the file)",
            c.instances
        ),
    );
    say(
        c.nested_instances,
        Some(L::DroppedGeometry),
        format!("{} implicit geometries inside a prototype aren't placed", c.nested_instances),
    );
    say(c.tin_reliefs, Some(L::DroppedFeature), format!("{} TINRelief objects aren't drawn and are left out", c.tin_reliefs));
    if let Some(note) = c.beyond.clone() {
        say(1, None, note);
    }
    say(
        c.bad_heights,
        Some(L::DroppedValue),
        format!("{} city objects have heights that aren't finite numbers, which z_min, z_max and height leave out", c.bad_heights),
    );
    say(
        c.height_overflows,
        Some(L::DroppedValue),
        format!(
            "{} city objects have Z values too far apart for their difference to be a number: their height or base_height is left empty",
            c.height_overflows
        ),
    );
    say(
        c.parent_rounds,
        Some(L::ApproximatedMultipatch),
        format!(
            "parent chains go deeper than {} levels: the heights of some parents don't take in all their descendants'",
            c.parent_rounds
        ),
    );
    say(
        c.ground_rounds,
        Some(L::ApproximatedMultipatch),
        format!(
            "parent chains go deeper than {} levels: some parts' base_height is measured from a parent, not from the topmost object they are part of",
            c.ground_rounds
        ),
    );
    say(
        c.unknown_parents,
        Some(L::ApproximatedMultipatch),
        format!(
            "{} city objects name a parent that isn't in the file or couldn't be read: their base_height leaves it out",
            c.unknown_parents
        ),
    );
    // A loss, as the places are kept but don't draw.
    out.extend(c.crs.and_then(|crs| crate::io::kept_unplaced_note("city objects", c.unconverted, c.all_unconverted, crs)));
    if !c.unknown.is_empty() {
        out.push(Note::loss(L::DroppedGeometry, format!("geometries of unknown types are left out: {}", listed(&c.unknown))));
    }
    if !c.renamed.is_empty() {
        out.push(Note::loss(
            L::ChangedFieldName,
            format!("attributes renamed with a number, as these fields are the reader's own: {}", listed(&c.renamed)),
        ));
    }
    if !c.cased.is_empty() {
        out.push(Note::loss(
            L::ChangedFieldName,
            format!("attributes renamed with a number, as another of their layer has the same name in another case: {}", listed(&c.cased)),
        ));
    }
    out
}
