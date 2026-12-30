//! Heights from one vertical coordinate system to another, with the places they are at (#2032
//! phase D).
//!
//! terrio-crs computes them, between the compound systems the horizontal and vertical parts make
//! (`cs2cs EPSG:4326+5773 EPSG:4979`): a change of unit or direction, a transformation between two
//! vertical datums, a geoid model to or from heights above the ellipsoid. Never PROJ's ballpark,
//! which keeps the number and calls it a height in the other system: where no transformation or
//! geoid model applies, or its grid isn't there, the height isn't converted and the caller is told
//! ([`HeightFault::Height`]).
//!
//! A place's x and y are those [`Reprojection`] gives, moved by what its height does to a datum
//! shift, as PROJ takes it: 4 cm at 2,000 m between DHDN and ETRS89. With the same vertical system
//! at both ends a height keeps its number exactly, and where the horizontal systems have only a
//! ballpark between them, or the height would move the place implausibly far, the place is the one
//! [`Reprojection`] gives without it, as for a layer without heights; one above the ellipsoid is above the ellipsoid of
//! the target's datum then. A missing height (NaN) stays missing, its place
//! converted as one without heights.

use super::crs::Crs;
use super::reproject::Reprojection;
use crate::crs_block::CrsBlock;
use crate::{Dataset, Geometry, Zm};
use rustgis_geom::Coord;

/// How far, in metres, a height may move a place from where the conversion of x and y alone puts
/// it: a datum shift of 1 km moves it by about 1.5 m over 10,000 m of height. Farther, terrio-crs
/// read the compound system otherwise than the horizontal one, and what it gives isn't taken.
const HEIGHT_MOVES: f64 = 5.0;

/// Two heights above the ellipsoid closer than this, in metres, are one that no datum shift moved.
const SAME_HEIGHT: f64 = 1e-7;

/// Why a place with a height couldn't be converted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeightFault {
    /// Its x and y have no place in the target system, or are none in the source's.
    Place,
    /// No transformation between the vertical systems applies to its height there.
    Height,
}

/// Converts places with their heights: [`HeightConversion::new`].
pub struct HeightConversion {
    flat: Reprojection,
    /// Whether both ends have the same vertical system, so a height keeps its number.
    keeps: bool,
    /// Whether both ends' heights are above an ellipsoid.
    ellipsoidal: bool,
    /// `None` where nothing is left for it to do: the same systems at both ends, or, with the same
    /// vertical system, horizontal systems terrio-crs has no transformation between but a ballpark.
    op: Option<terrio_crs::Transformer>,
    /// Whether `op` converts the height alone, in the source's horizontal system.
    in_source: bool,
    /// The target's turn of longitude and whether its latitude comes first; `None` for a
    /// projected one.
    turn: Option<(f64, bool)>,
    /// How far, in a projected target's units, a height may move a place ([`HEIGHT_MOVES`]).
    slack: f64,
}

impl std::fmt::Debug for HeightConversion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HeightConversion({:?} to {:?})", self.flat.source(), self.flat.target())
    }
}

/// The system `crs` makes with the vertical one of `heights`, for terrio-crs: for heights above
/// the ellipsoid, `crs` itself, whose heights [`terrio_crs::TransformOptions::promote_to_3d`] then
/// takes as such.
fn with_heights(crs: Crs, heights: &CrsBlock) -> Result<terrio_crs::SpatialRef, String> {
    let mut horizontal = crs.spatial_ref()?;
    // A compound system (`EPSG:7415`) by its horizontal part: its heights are in what `heights` says.
    if horizontal.vertical_axis().is_some() {
        let part = horizontal.compound_parts().and_then(|(code, _)| terrio_crs::SpatialRef::from_epsg(code).ok());
        horizontal = part.ok_or_else(|| format!("{}: its horizontal part can't be told apart", crs.label()))?;
    }
    if !horizontal.is_earth() {
        return Err(format!("{}: heights are converted only on the Earth", crs.label()));
    }
    if heights.is_ellipsoidal() {
        return Ok(horizontal);
    }
    let unknown = || "the vertical coordinate system of its heights isn't known".to_string();
    let vertical = terrio_crs::SpatialRef::from_projjson(&heights.projjson().ok_or_else(unknown)?).map_err(|e| e.to_string())?;
    let unwritable = |what: &str| format!("{what} can't be written with a vertical coordinate system");
    let h = horizontal.to_wkt().ok_or_else(|| unwritable(&crs.label()))?;
    let v = vertical.to_wkt().ok_or_else(|| unwritable(&heights.label()))?;
    let compound = terrio_crs::SpatialRef::from_wkt(&format!("COMPD_CS[\"heights\",{h},{v}]"));
    if compound.vertical_axis().is_none() {
        return Err(unwritable(&crs.label()));
    }
    Ok(compound)
}

/// Whether heights above the ellipsoid of the datum of `crs` can be given above that of WGS 84, with
/// the longitude/latitude that tools, edits and GeoJSON take. Not from a datum with only a ballpark to
/// it (CGCS2000, IGS20), so a reader doesn't record heights as such in one: each of those would be
/// refused, where a layer that says nothing keeps its numbers.
pub(crate) fn ellipsoid_reaches_lonlat(crs: Crs) -> bool {
    let above = CrsBlock::ellipsoidal();
    crs.geographic_code() == Some(4326) || HeightConversion::new(crs, &above, Crs::LonLat, &above).is_ok()
}

/// What the code of `crs` says heights in it are in, for a reader to record ([`CrsBlock::of_code`],
/// [`ellipsoid_reaches_lonlat`]).
pub(crate) fn said_by_code(crs: Crs) -> Option<CrsBlock> {
    CrsBlock::of_code(u32::from(crs.epsg())).filter(|block| !block.is_ellipsoidal() || ellipsoid_reaches_lonlat(crs))
}

/// `vertical`, what a file's definition says its heights are in, as a layer read in `crs` records it.
/// Above an ellipsoid that isn't converted to WGS 84's ([`ellipsoid_reaches_lonlat`]), or of a system
/// that can't be read (`None`), they are in an unknown one, which is said; nothing is recorded where
/// the code of `crs` says it.
pub(crate) fn recordable(vertical: Option<CrsBlock>, crs: Option<Crs>, notes: &mut crate::loss::Notes) -> Option<CrsBlock> {
    if !vertical.as_ref().is_some_and(CrsBlock::is_ellipsoidal) || crs.is_some_and(ellipsoid_reaches_lonlat) {
        return vertical;
    }
    if crs.and_then(|crs| CrsBlock::of_code(u32::from(crs.epsg()))).is_some_and(|block| block.is_ellipsoidal()) {
        return None;
    }
    notes.push(super::wkt::vertical_dropped("heights above the ellipsoid of a datum with no conversion to WGS 84"));
    Some(CrsBlock::unknown())
}

impl HeightConversion {
    /// The conversion of places in `source` with heights in `from` to `target` with heights in
    /// `to`. Refused, saying why, when a vertical system isn't known, either horizontal system
    /// can't be converted ([`Crs::to`]) or takes no heights (another body's, a local drawing's), or
    /// there is no transformation between them. One whose grid is missing is refused place by place
    /// ([`HeightConversion::point`]), as it may be needed in only some.
    pub fn new(source: Crs, from: &CrsBlock, target: Crs, to: &CrsBlock) -> Result<Self, String> {
        let flat = source.to(target)?;
        let keeps = from.same_system(to) && !from.is_unknown() && (!from.is_ellipsoidal() || flat.is_identity());
        let (a, b) = (with_heights(source, from)?, with_heights(target, to)?);
        let ellipsoidal = from.is_ellipsoidal() && to.is_ellipsoidal();
        let turn = target.turn();
        // Web Mercator's metres are up to 12 to one on the ground, at 85.05°.
        let slack = if target == Crs::WebMercator { 12.0 } else { 1.0 } * HEIGHT_MOVES / target.metres_per_unit();
        if keeps && flat.is_identity() {
            return Ok(Self { flat, keeps, ellipsoidal, op: None, in_source: false, turn, slack });
        }
        let options = terrio_crs::TransformOptions {
            allow_ballpark: Some(false),
            promote_to_3d: from.is_ellipsoidal() || to.is_ellipsoidal(),
            ..Default::default()
        };
        // What it has to say of a missing grid is the places it refuses, and the horizontal
        // conversion's own note.
        let build = |a: &terrio_crs::SpatialRef, b: &terrio_crs::SpatialRef| {
            terrio_crs::Transformer::with_options(a, b, &options).map(|op| op.with_warning_handler(|_| {}))
        };
        let (op, in_source) = match build(&a, &b) {
            Ok(op) => (Some(op), false),
            // The place is then the one the conversion of x and y gives, centimetres from it.
            Err(_) if keeps => (None, false),
            // Horizontal systems with only a ballpark between their datums, which the conversion of
            // x and y takes: the height is converted in the source's. Not one above the target's
            // ellipsoid, which the source's datum doesn't tell.
            Err(e) => match with_heights(source, to).ok().filter(|_| !to.is_ellipsoidal()).and_then(|b| build(&a, &b).ok()) {
                Some(op) => (Some(op), true),
                None => return Err(format!("{} can't be converted to {}: {e}", from.label(), to.label())),
            },
        };
        Ok(Self { flat, keeps, ellipsoidal, op, in_source, turn, slack })
    }

    /// Whether heights change their numbers with it.
    pub fn moves_heights(&self) -> bool {
        !self.keeps
    }

    /// Its horizontal conversion.
    pub fn flat(&self) -> &Reprojection {
        &self.flat
    }

    /// The place `c` with the height `z` in the target's systems. A missing height (NaN) stays
    /// missing, and its place is converted alone.
    pub fn point(&self, c: Coord, z: f64) -> Result<(Coord, f64), HeightFault> {
        let same = self.flat.is_identity();
        let via = if same { c } else { self.flat.point(c).ok_or(HeightFault::Place)? };
        let Some(op) = self.op.as_ref().filter(|_| !z.is_nan()) else { return Ok((via, z)) };
        let (x, y, height) = match op.transform_3d(c.x, c.y, z) {
            Ok(out) => out,
            Err(_) if self.keeps => return Ok((via, z)),
            Err(_) => return Err(HeightFault::Height),
        };
        let place = self.near(Coord::new(x, y), via);
        if self.keeps {
            return Ok((if same { via } else { place.unwrap_or(via) }, z));
        }
        if self.in_source {
            return if height.is_finite() { Ok((via, height)) } else { Err(HeightFault::Height) };
        }
        // Somewhere else than the place it is: terrio-crs took the compound system's coordinates
        // otherwise, and the height is another place's.
        let place = place.filter(|_| height.is_finite()).ok_or(HeightFault::Height)?;
        // Above one ellipsoid at both ends, as when only the projection changes, it comes back
        // within a rounding: the number it was.
        let height = if self.ellipsoidal && (height - z).abs() < SAME_HEIGHT { z } else { height };
        Ok((if same { via } else { place }, height))
    }

    /// `out`, on the turn of longitude `via` is on, when it is within [`HEIGHT_MOVES`] of it.
    fn near(&self, mut out: Coord, via: Coord) -> Option<Coord> {
        if !out.is_finite() {
            return None;
        }
        let (mut x, mut y) = (self.slack, self.slack);
        if let Some((turn, lat_first)) = self.turn {
            let (lon, lon_via, lat_via) = if lat_first { (&mut out.y, via.y, via.x) } else { (&mut out.x, via.x, via.y) };
            *lon += turn * ((lon_via - *lon) / turn).round();
            // A quarter turn of latitude is about 10,000 km.
            let lat = HEIGHT_MOVES / 1.0e7 * turn / 4.0;
            let wide = lat / (lat_via / turn * std::f64::consts::TAU).cos().abs().max(1e-9);
            (x, y) = if lat_first { (lat, wide) } else { (wide, lat) };
        }
        ((out.x - via.x).abs() <= x && (out.y - via.y).abs() <= y).then_some(out)
    }
}

impl HeightConversion {
    /// `g`, whose vertices are at the heights `z`, in the target's systems: its places, and their
    /// heights. A missing coordinate (NaN, infinite) stays as it is, with its height.
    pub fn geometry(&self, g: &Geometry, z: &[f64]) -> Result<(Geometry, Vec<f64>), HeightFault> {
        let heights = std::cell::RefCell::new(Vec::with_capacity(z.len()));
        let fault = std::cell::Cell::new(None);
        let out = g.map_coords(&|c| {
            let mut heights = heights.borrow_mut();
            let height = z.get(heights.len()).copied().unwrap_or(f64::NAN);
            let (place, height) = if c.is_finite() && fault.get().is_none() {
                self.point(c, height).unwrap_or_else(|e| {
                    fault.set(Some(e));
                    (c, height)
                })
            } else {
                (c, height)
            };
            heights.push(height);
            place
        });
        match fault.get() {
            Some(e) => Err(e),
            None => Ok((out, heights.into_inner())),
        }
    }
}

impl HeightConversion {
    /// [`HeightConversion::geometry`]'s heights alone, for a caller that has or keeps the places.
    fn heights(&self, g: &Geometry, z: &[f64]) -> Result<Vec<f64>, HeightFault> {
        let mut heights = Vec::with_capacity(z.len());
        let mut fault = None;
        g.for_each_coord(|c| {
            let height = z.get(heights.len()).copied().unwrap_or(f64::NAN);
            let there = if c.is_finite() && fault.is_none() { self.point(c, height).map(|(_, z)| z) } else { Ok(height) };
            heights.push(there.unwrap_or_else(|e| {
                fault = Some(e);
                height
            }));
        });
        fault.map_or(Ok(heights), Err)
    }
}

impl Dataset {
    /// Converts its heights to those `to` names, another vertical system or the ellipsoid of its
    /// own datum, and records it ([`Dataset::crs_block`]). Its x and y, its measures and its
    /// missing heights stay as they are. Refused, naming the first feature, when a height can't be
    /// converted: its vertical system isn't known, or no transformation or geoid model RustGIS has
    /// applies there. Nothing changes then, nor on a Cancel. Holds the new heights, 8 bytes a
    /// vertex, beside the layer until all are converted.
    pub fn convert_heights(&mut self, to: &CrsBlock) -> Result<(), String> {
        if self.windowed {
            return Err(format!("{}: the heights of a layer read in place are its source's", self.name));
        }
        let from = self.crs_block.clone().unwrap_or_else(CrsBlock::unknown);
        let held = self.held_in;
        let convert = HeightConversion::new(held, &from, held, to).map_err(|e| format!("{}: {e}", self.name))?;
        let mut converted = Vec::new();
        for (i, f) in self.features.rows().enumerate() {
            crate::stop_when_asked(i)?;
            let (Some(g), Some(zm)) = (f.geometry(), f.zm()) else { continue };
            let Some(z) = zm.z() else { continue };
            let refused = |_| {
                format!(
                    "{}: feature {} has a height that can't be converted from {} to {}: no transformation or geoid model RustGIS has applies there",
                    self.name,
                    f.id(),
                    from.label(),
                    to.label()
                )
            };
            let z = convert.heights(&g, z).map_err(refused)?;
            converted.push((i, zm.with_heights(z).ok_or_else(|| refused(HeightFault::Height))?));
        }
        if converted.is_empty() {
            return Err(format!("{}: it has no heights to convert", self.name));
        }
        // By row, in order: each run takes the heights of its own rows.
        let mut converted = converted.into_iter().peekable();
        let Ok(()) = self.features.try_geometry_runs(|rows, start| {
            while let Some((i, zm)) = converted.next_if(|(i, _)| *i < start.saturating_add(rows.len())) {
                if let Some(f) = i.checked_sub(start).and_then(|i| rows.get_mut(i)) {
                    f.zm = Some(Box::new(zm));
                }
            }
            Ok::<(), std::convert::Infallible>(())
        });
        self.crs_block = Some(to.clone());
        Ok(())
    }

    /// The conversion of its rows into `crs` ([`Crs::to`]), their places at their heights when it
    /// says what those are in: a datum shift moves by centimetres with the height. Heights in a
    /// vertical system keep their numbers. Those above the ellipsoid are above the ellipsoid of
    /// `crs`'s datum then, as PROJ converts them: tens of metres apart between two datums. Refused
    /// when these can't be, as the datums have no transformation between them.
    pub(crate) fn conversion_to(&self, crs: Crs) -> Result<Reprojection, String> {
        Ok(self.held_in.to(crs)?.at_heights(self.height_conversion_to(crs)?))
    }

    /// The part of [`Dataset::conversion_to`] that takes heights: `None` when it has none, or
    /// doesn't say what they are in, or they and `crs` are as they are.
    pub(crate) fn height_conversion_to(&self, crs: Crs) -> Result<Option<HeightConversion>, String> {
        if !self.features.rows().any(crate::has_height) {
            return Ok(None);
        }
        self.height_conversion_of_rows(crs)
    }

    /// [`Dataset::height_conversion_to`] for rows it says the systems of but doesn't hold: those of a
    /// source exported in pieces, whether or not any has a height.
    pub(crate) fn height_conversion_of_rows(&self, crs: Crs) -> Result<Option<HeightConversion>, String> {
        let Some(block) = self.crs_block.as_ref().filter(|b| !b.is_unknown() && crs != self.held_in) else { return Ok(None) };
        match HeightConversion::new(self.held_in, block, crs, block) {
            Ok(to) => Ok(Some(to)),
            // The heights keep their numbers either way: x and y are converted alone.
            Err(_) if !block.is_ellipsoidal() => Ok(None),
            Err(e) => Err(format!("{}: {e}", self.name)),
        }
    }

    /// What converting its places to `crs` does to its heights, for a caller that converts x and y
    /// shape by shape: those above the ellipsoid of its datum are above that of `crs`'s then, the
    /// others stay as they are.
    pub fn heights_to(&self, crs: Crs) -> HeightsTo {
        if self.heights_move_to(crs) { HeightsTo::above_ellipsoids(self.held_in, crs) } else { HeightsTo(None) }
    }

    /// [`Dataset::heights_to`] for a shape given in longitude/latitude to be written in its own
    /// system, its heights above WGS 84's ellipsoid where the layer's are above its datum's.
    pub fn heights_from_lonlat(&self) -> HeightsTo {
        let ellipsoidal = self.crs_block.as_ref().is_some_and(CrsBlock::is_ellipsoidal);
        if ellipsoidal { HeightsTo::above_ellipsoids(Crs::LonLat, self.held_in) } else { HeightsTo(None) }
    }

    /// Whether converting it to `crs` changes its heights' numbers: only those above the ellipsoid.
    pub(crate) fn heights_move_to(&self, crs: Crs) -> bool {
        crs != self.held_in && self.crs_block.as_ref().is_some_and(CrsBlock::is_ellipsoidal) && self.features.rows().any(crate::has_height)
    }
}

impl HeightConversion {
    /// The heights and measures `zm` of `g`, in the source's systems, as they are in the target's:
    /// for a geometry whose x and y are converted without them. `None` when they stay as they are.
    pub(crate) fn heights_of(&self, g: &Geometry, zm: Option<&Zm>) -> Result<Option<Zm>, HeightFault> {
        let Some((zm, z)) = zm.filter(|_| !self.keeps).and_then(|zm| Some((zm, zm.z()?))) else { return Ok(None) };
        let z = self.heights(g, z)?;
        zm.with_heights(z).map(Some).ok_or(HeightFault::Height)
    }
}

/// The heights of shapes given places in another system by a conversion of x and y alone: those above
/// the ellipsoid of one datum are above the other's then ([`Dataset::heights_to`]). The conversion is
/// made at the first shape with a height, so shapes without any are never refused for want of one.
pub struct HeightsTo(Option<Ellipsoids>);

struct Ellipsoids {
    from: Crs,
    to: Crs,
    made: std::sync::OnceLock<Result<HeightConversion, String>>,
}

impl Ellipsoids {
    fn conversion(&self) -> Result<&HeightConversion, String> {
        let block = CrsBlock::ellipsoidal();
        self.made.get_or_init(|| HeightConversion::new(self.from, &block, self.to, &block)).as_ref().map_err(String::clone)
    }
}

impl HeightsTo {
    /// For heights above the ellipsoid of `from`'s datum, given above that of `to`'s.
    pub fn above_ellipsoids(from: Crs, to: Crs) -> Self {
        Self((from != to).then(|| Ellipsoids { from, to, made: std::sync::OnceLock::new() }))
    }

    /// Why no height can be converted: the datums have no transformation between them. For a caller
    /// that has one, before it takes a failure as the shape's own.
    pub fn check(&self) -> Result<(), String> {
        self.0.as_ref().map_or(Ok(()), |to| to.conversion().map(drop))
    }

    /// This, [checked](HeightsTo::check): for a layer known to have heights.
    pub(crate) fn checked(self) -> Result<Self, String> {
        self.check()?;
        Ok(self)
    }

    /// The heights and measures `zm` of `g`, in the first system, as they are in the second: `None`
    /// where they stay as they are. Fails, saying why, when one can't be converted.
    pub(crate) fn of(&self, g: &Geometry, zm: Option<&Zm>) -> Result<Option<Zm>, String> {
        let Some(to) = self.0.as_ref().filter(|_| zm.and_then(Zm::z).is_some_and(|z| z.iter().any(|z| !z.is_nan()))) else {
            return Ok(None);
        };
        to.conversion()?.heights_of(g, zm).map_err(|fault| match fault {
            HeightFault::Place => format!("it has a place {} can't hold", to.to.label()),
            HeightFault::Height => {
                format!("it has a height that can't be converted between the ellipsoids of {} and {}", to.from.label(), to.to.label())
            }
        })
    }

    /// [`crate::Shape::moved_by`] for a `by` that gives its places in the second system: its heights
    /// are given there too. Fails as `by` does, or when a height can't be converted.
    pub fn moved_by(
        &self,
        shape: crate::Shape,
        by: impl FnOnce(Geometry) -> Result<Geometry, String>,
        drops: &mut crate::ZmDrops,
    ) -> Result<crate::Shape, String> {
        let zm = self.of(shape.geometry(), shape.zm())?;
        let moved = shape.moved_by(by, drops)?;
        match zm {
            Some(zm) => crate::Shape::with_zm(moved.into_parts().0, zm).map_err(|e| e.to_string()),
            None => Ok(moved),
        }
    }
}

/// Places shapes copied from a layer in another ([`Dataset::placed_in`]).
pub struct PlacedIn {
    conversion: Result<Option<HeightConversion>, String>,
    /// Whether the heights are above the ellipsoid in both, so they change with the datum.
    moves: bool,
}

impl PlacedIn {
    /// `shape` in the other layer, where `by` puts its places without their heights: taken at them, as
    /// [`Dataset::hold_in`] takes them, where the layer copied from says what they are in. Fails as `by`
    /// does, or when a height that changes can't be converted.
    pub fn place(
        &self,
        shape: crate::Shape,
        by: impl FnOnce(Geometry) -> Result<Geometry, String>,
        drops: &mut crate::ZmDrops,
    ) -> Result<crate::Shape, String> {
        let raised = shape.zm().and_then(|zm| Some((zm, zm.z().filter(|z| z.iter().any(|z| !z.is_nan()))?)));
        let at = match (raised, &self.conversion) {
            (None, _) | (_, Ok(None)) => None,
            (Some(_), Err(e)) if self.moves => return Err(e.clone()),
            (Some(_), Err(_)) => None,
            (Some((zm, z)), Ok(Some(to))) => match to.geometry(shape.geometry(), z) {
                Ok((g, z)) => {
                    let zm = if self.moves { zm.with_heights(z) } else { Some(zm.clone()) };
                    zm.map(|zm| (g, zm))
                }
                Err(_) if self.moves => return Err("it has a height that can't be converted".into()),
                Err(_) => None,
            },
        };
        // First, as it judges the places.
        let flat = shape.moved_by(by, drops)?;
        match at {
            Some((g, zm)) => crate::Shape::with_zm(g, zm).map_err(|e| e.to_string()),
            None => Ok(flat),
        }
    }
}

impl Dataset {
    /// What places its shapes in a layer held in `crs`, whose heights are above the ellipsoid of its
    /// datum when `ellipsoidal`. Those of two vertical systems keep their numbers.
    pub fn placed_in(&self, crs: Crs, ellipsoidal: bool) -> PlacedIn {
        let own = self.crs_block.as_ref().is_some_and(CrsBlock::is_ellipsoidal);
        PlacedIn { conversion: self.height_conversion_to(crs), moves: own && ellipsoidal }
    }
}

/// Between a layer's rows and those of the table they are saved to, each with its heights
/// ([`crate::source::edits::HeldIn`]). Conversions are built lazily at the first row with a
/// non-missing height, so edits to rows without heights are never refused for want of one.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct TableHeights {
    held: Crs,
    own: CrsBlock,
    table: Crs,
    theirs: CrsBlock,
    moves: bool,
    made: std::sync::OnceLock<Result<Option<(HeightConversion, HeightConversion)>, String>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl TableHeights {
    /// `None` where heights keep their numbers and don't move a place: the same systems in both, or
    /// one that doesn't say what its heights are in.
    pub(crate) fn between(held: crate::source::edits::HeldIn<'_>, table: Crs, table_heights: Option<&CrsBlock>) -> Option<Self> {
        let (Some(own), Some(theirs)) = (held.heights.filter(|b| !b.is_unknown()), table_heights.filter(|b| !b.is_unknown())) else {
            return None;
        };
        let same = own.same_system(theirs);
        if same && held.crs == table {
            return None;
        }
        let moves = !same || (own.is_ellipsoidal() && held.crs != table);
        Some(Self { held: held.crs, own: own.clone(), table, theirs: theirs.clone(), moves, made: std::sync::OnceLock::new() })
    }

    /// Whether heights change their numbers between the two.
    pub(crate) fn moves_heights(&self) -> bool {
        self.moves
    }

    fn conversions(&self) -> Result<Option<&(HeightConversion, HeightConversion)>, HeightFault> {
        let built = self.made.get_or_init(|| {
            let both = HeightConversion::new(self.table, &self.theirs, self.held, &self.own)
                .and_then(|to_held| Ok((to_held, HeightConversion::new(self.held, &self.own, self.table, &self.theirs)?)));
            match both {
                Ok(both) => Ok(Some(both)),
                // The heights keep their numbers either way: x and y are converted alone.
                Err(_) if !self.moves => Ok(None),
                Err(e) => Err(e),
            }
        });
        match built {
            Ok(pair) => Ok(pair.as_ref()),
            Err(_) => Err(HeightFault::Height),
        }
    }

    /// A stored geometry in the layer's systems: `None` for one without non-missing heights,
    /// converted as without this, and an error for one with a place or a height that can't be given
    /// there.
    pub(crate) fn to_held(&self, g: &Geometry, zm: Option<&Zm>) -> Option<Result<(Geometry, Zm), HeightFault>> {
        if !zm.and_then(Zm::z).is_some_and(|z| z.iter().any(|z| !z.is_nan())) {
            return None;
        }
        match self.conversions() {
            Ok(Some((to_held, _))) => to_held.whole_shape(g, zm),
            Ok(None) => None,
            Err(fault) => Some(Err(fault)),
        }
    }

    /// An edited geometry in the table's systems, as [`Self::to_held`].
    pub(crate) fn to_table(&self, g: &Geometry, zm: Option<&Zm>) -> Option<Result<(Geometry, Zm), HeightFault>> {
        if !zm.and_then(Zm::z).is_some_and(|z| z.iter().any(|z| !z.is_nan())) {
            return None;
        }
        match self.conversions() {
            Ok(Some((_, to_table))) => to_table.whole_shape(g, zm),
            Ok(None) => None,
            Err(fault) => Some(Err(fault)),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl HeightConversion {
    fn whole_shape(&self, g: &Geometry, zm: Option<&Zm>) -> Option<Result<(Geometry, Zm), HeightFault>> {
        let (zm, z) = zm.and_then(|zm| Some((zm, zm.z()?)))?;
        Some(self.geometry(g, z).and_then(|(out, z)| {
            let mut finite = true;
            out.for_each_coord(|c| finite &= c.is_finite());
            if !finite && !self.flat.is_identity() {
                return Err(HeightFault::Place);
            }
            Ok((out, zm.with_heights(z).ok_or(HeightFault::Height)?))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Shape, ZmDrops};

    fn vertical(code: u32) -> CrsBlock {
        CrsBlock::vertical(&terrio_crs::SpatialRef::from_epsg(code).unwrap().to_projjson().unwrap()).unwrap()
    }

    fn convert(from: (u16, &CrsBlock), to: (u16, &CrsBlock), c: (f64, f64), z: f64) -> Result<(Coord, f64), HeightFault> {
        let of = |code: u16| Crs::from_epsg(u32::from(code)).unwrap();
        HeightConversion::new(of(from.0), from.1, of(to.0), to.1).unwrap().point(Coord::new(c.0, c.1), z)
    }

    #[track_caller]
    fn near(got: Result<(Coord, f64), HeightFault>, x: f64, y: f64, z: f64, tol: f64) {
        let (c, h) = got.unwrap();
        assert!((c.x - x).abs() < tol && (c.y - y).abs() < tol && (h - z).abs() < 1e-6, "{c:?} {h}, not {x} {y} {z}");
    }

    /// A geoid model over 7 to 9 degrees east and 46 to 48 north, 1 degree apart, in place of
    /// EGM96's: 50, 51, 52 m from west to east in the south, 2 m less each degree north. The file
    /// PROJ was given for the values below.
    fn register_geoid() {
        let mut b = Vec::new();
        for v in [46.0f64, 7.0, 1.0, 1.0] {
            b.extend(v.to_be_bytes());
        }
        for v in [3i32, 3] {
            b.extend(v.to_be_bytes());
        }
        for v in [50.0f32, 51.0, 52.0, 48.0, 49.0, 50.0, 46.0, 47.0, 48.0] {
            b.extend(v.to_be_bytes());
        }
        super::super::crs::register_grid("egm96_15.gtx", b);
    }

    /// PROJ 9.9.1, network off (`cs2cs -d 9 EPSG:4269+5703 EPSG:4269+6360 <<< "38 -120 3000"`,
    /// 9842.5; `EPSG:4326+5714 EPSG:4326+5715 <<< "46 7 100"`, -100): NAVD88 in metres to US
    /// survey feet, heights to depths. The place stays the one it is, to the bit.
    #[test]
    fn a_unit_and_a_direction_are_converted() {
        let got = convert((4269, &vertical(5703)), (4269, &vertical(6360)), (-120.0, 38.0), 3000.0).unwrap();
        assert!(got.0 == Coord::new(-120.0, 38.0) && (got.1 - 9842.5).abs() < 1e-9, "{got:?}");
        let depth = convert((4326, &vertical(5714)), (4326, &vertical(5715)), (7.0, 46.0), 100.0).unwrap();
        assert_eq!(depth, (Coord::new(7.0, 46.0), -100.0));
    }

    /// PROJ 9.9.1, network off (`cs2cs -d 9`): a datum shift is taken at the height, which keeps
    /// its number. `EPSG:4267+5703 EPSG:4269+5703 <<< "38 -120 3000"`: 37.999905956 -120.000983552.
    /// `EPSG:31467+5783 EPSG:25832+5783 <<< "5400000 3500000 2000"` (its input northing first):
    /// 499924.550757 5398279.580678; at 0 m, 499924.543645 5398279.544875.
    #[test]
    fn a_datum_shift_is_taken_at_the_height() {
        let navd = vertical(5703);
        near(convert((4267, &navd), (4269, &navd), (-120.0, 38.0), 3000.0), -120.000_983_552, 37.999_905_956, 3000.0, 1e-9);
        let flat = Crs::Epsg(4267).to(Crs::Epsg(4269)).unwrap().point(Coord::new(-120.0, 38.0)).unwrap();
        let low = convert((4267, &navd), (4269, &navd), (-120.0, 38.0), 0.0).unwrap().0;
        assert!((low.x - flat.x).abs() < 1e-10 && (low.y - flat.y).abs() < 1e-10, "{low:?} {flat:?}");
        let dhhn = vertical(5783);
        let gk = |z: f64| convert((31467, &dhhn), (25832, &dhhn), (3_500_000.0, 5_400_000.0), z);
        near(gk(2000.0), 499_924.550_757, 5_398_279.580_678, 2000.0, 1e-5);
        near(gk(0.0), 499_924.543_645, 5_398_279.544_875, 0.0, 1e-5);
        near(
            convert((26711, &navd), (26911, &vertical(6360)), (300_000.0, 4_200_000.0), 3000.0),
            299_920.173_078,
            4_200_197.897_156,
            9842.5,
            1e-5,
        );
    }

    /// Without its grid a geoid conversion is refused, never kept as it was; so is one PROJ has only
    /// a ballpark for (EGM96 to EGM2008 without theirs). With it, PROJ 9.9.1 given the same file:
    /// `cs2cs -d 9 EPSG:4326+5773 EPSG:4979 <<< "47.25 8.5 100"`: 149; the way back, 51;
    /// `EPSG:32632+5773 EPSG:4979 <<< "500000 5200000 100"`: 46.953529202 9 150.092941595.
    #[test]
    fn a_geoid_needs_its_grid() {
        let (egm96, ellipsoid) = (vertical(5773), CrsBlock::ellipsoidal());
        assert_eq!(convert((4326, &egm96), (4326, &vertical(3855)), (8.5, 47.25), 100.0), Err(HeightFault::Height));
        register_geoid();
        near(convert((4326, &egm96), (4326, &ellipsoid), (8.5, 47.25), 100.0), 8.5, 47.25, 149.0, 1e-12);
        near(convert((4326, &ellipsoid), (4326, &egm96), (8.5, 47.25), 100.0), 8.5, 47.25, 51.0, 1e-12);
        near(convert((32632, &egm96), (4326, &ellipsoid), (500_000.0, 5_200_000.0), 100.0), 9.0, 46.953_529_202, 150.092_941_595, 1e-9);
        // Outside it, refused.
        assert_eq!(convert((4326, &egm96), (4326, &ellipsoid), (20.0, 47.0), 100.0), Err(HeightFault::Height));
    }

    /// An unknown vertical system is refused, and a missing height stays missing, its place
    /// converted as one without heights.
    #[test]
    fn unknown_heights_are_refused_and_missing_ones_stay() {
        let (navd, unknown) = (vertical(5703), CrsBlock::unknown());
        for (a, b) in [(&unknown, &navd), (&navd, &unknown), (&unknown, &unknown)] {
            let e = HeightConversion::new(Crs::Epsg(4269), a, Crs::Epsg(4269), b).unwrap_err();
            assert!(e.contains("isn't known"), "{e}");
        }
        assert!(HeightConversion::new(Crs::Engineering, &navd, Crs::Engineering, &vertical(6360)).is_err());
        let c = Coord::new(-120.0, 38.0);
        let (at, z) = convert((4267, &navd), (4269, &vertical(6360)), (c.x, c.y), f64::NAN).unwrap();
        assert!(z.is_nan());
        assert_eq!(Some(at), Crs::Epsg(4267).to(Crs::Epsg(4269)).unwrap().point(c));
    }

    /// The compound system is read as its horizontal one is, whatever that was read from: at height
    /// 0 a place is where the conversion without heights puts it, in degrees, feet, a north-first or
    /// south-pointing system, one with its own datum shift, and Web Mercator.
    #[test]
    fn a_compound_system_places_as_its_horizontal_part() {
        let msl = vertical(5714);
        let custom = |def: &str| Crs::parse(def).unwrap();
        for (crs, at) in [
            (Crs::Epsg(2056), (8.0, 47.0)),
            (Crs::Epsg(31467), (9.0, 50.0)),
            (Crs::Epsg(2274), (-86.0, 35.5)),
            (Crs::Epsg(22275), (15.0, -30.0)),
            (Crs::Epsg(4807), (2.0, 47.0)),
            (Crs::WebMercator, (8.0, 80.0)),
            (custom("+proj=laea +lat_0=50 +lon_0=9 +ellps=bessel +towgs84=1,2,3 +units=m"), (8.0, 47.0)),
            (custom("+proj=tmerc +lat_0=0 +lon_0=9 +ellps=GRS80 +axis=neu +units=m"), (8.0, 47.0)),
        ] {
            let c = Coord::new(at.0, at.1);
            let there = HeightConversion::new(Crs::LonLat, &msl, crs, &vertical(5715)).unwrap();
            let flat = there.flat().point(c).unwrap();
            let (p, z) = there.point(c, 0.0).unwrap();
            let unit = crs.turn().map_or(1e-3, |_| 1e-8);
            assert!((p.x - flat.x).abs() < unit && (p.y - flat.y).abs() < unit && z == 0.0, "{crs:?}: {p:?} {flat:?} {z}");
            let back = HeightConversion::new(crs, &vertical(5715), Crs::LonLat, &msl).unwrap().point(p, -250.0).unwrap();
            assert!((back.0.x - c.x).abs() < 1e-5 && (back.0.y - c.y).abs() < 1e-5 && (back.1 - 250.0).abs() < 1e-9, "{crs:?}: {back:?}");
        }
    }

    /// A layer held in a compound code (`EPSG:7415`, RD New with NAP heights) is converted by its
    /// horizontal part, as one held in that (`EPSG:28992`) is.
    #[test]
    fn a_compound_code_is_its_horizontal_part() {
        let nap = CrsBlock::of_epsg(7415).unwrap();
        let place = |code: u16| convert((code, &nap), (25832, &nap), (155_000.0, 463_000.0), 300.0).unwrap();
        assert_eq!(place(7415), place(28992));
        let flat = Crs::Epsg(28992).to(Crs::Epsg(25832)).unwrap().point(Coord::new(155_000.0, 463_000.0)).unwrap();
        assert_ne!(place(7415).0, flat, "the datum shift is taken at the height");
        let own = CrsBlock::of_epsg(5709).unwrap();
        assert!(own.same_system(&nap));
        let mut ds = Dataset::new("t", crate::GeometryType::Point, vec![]);
        (ds.held_in, ds.crs_block) = (Crs::Epsg(7415), Some(nap));
        assert!(HeightConversion::new(ds.held_in, ds.crs_block.as_ref().unwrap(), Crs::Epsg(28992), &own).is_ok());
    }

    fn tall_layer(crs: Crs, block: Option<CrsBlock>) -> Dataset {
        let line = Geometry::Line(vec![
            vec![Coord::new(-120.0, 38.0), Coord::new(-119.0, 38.0)],
            vec![Coord::new(-118.0, 39.0), Coord::new(f64::NAN, f64::NAN), Coord::new(-117.0, 39.0)],
        ]);
        let mut ds = Dataset::new("tall", crate::GeometryType::Polyline, vec![]);
        ds.held_in = crs;
        ds.crs_block = block;
        ds.push(Some(line.clone()), vec![]);
        ds.push(Some(line.clone()), vec![]);
        ds.push(None, vec![]);
        let zm = Zm::new(Some(vec![3000.0, f64::NAN, 0.0, 5.0, 100.0]), Some(vec![1.0, 2.0, 3.0, 4.0, 5.0])).unwrap();
        ds.features.set_shape(0, Some(Shape::with_zm(line, zm).unwrap()), &mut ZmDrops::default());
        ds
    }

    /// A layer's heights are converted in place, and nothing else is: its places, measures, missing
    /// heights and a row without heights stay. Refused, it stays as it was.
    #[test]
    fn a_layers_heights_are_converted_in_place() {
        let before = tall_layer(Crs::Epsg(4269), Some(vertical(5703)));
        let mut ds = before.clone();
        ds.convert_heights(&vertical(6360)).unwrap();
        assert_eq!(ds.crs_block, Some(vertical(6360)));
        let zm = ds.features.row(0).unwrap().zm().unwrap().into_owned();
        let z = zm.z().unwrap();
        assert!((z[0] - 9842.5).abs() < 1e-9 && z[1].is_nan() && z[2] == 0.0 && z[3] == 5.0 && (z[4] - 328.083_333).abs() < 1e-6, "{z:?}");
        assert_eq!(zm.m(), Some(&[1.0, 2.0, 3.0, 4.0, 5.0][..]));
        for i in 0..3 {
            assert_eq!(format!("{:?}", ds.features.geometry(i)), format!("{:?}", before.features.geometry(i)));
        }
        assert!(ds.features.row(1).unwrap().zm().is_none());
        for (block, to, why) in [
            (None, vertical(6360), "isn't known"),
            (Some(CrsBlock::unknown()), vertical(6360), "isn't known"),
            (Some(vertical(5703)), vertical(3855), "tall: feature 1 has a height that can't be converted"),
        ] {
            let mut ds = tall_layer(Crs::Epsg(4269), block.clone());
            let e = ds.convert_heights(&to).unwrap_err();
            assert!(e.contains(why), "{e}");
            assert_eq!(ds.crs_block, block);
            assert_eq!(ds.features.row(0).unwrap().zm(), before.features.row(0).unwrap().zm());
        }
        let mut flat = before.clone();
        flat.features.set_geometry(0, None, &mut ZmDrops::default());
        assert!(flat.convert_heights(&vertical(6360)).unwrap_err().contains("no heights"));
    }

    /// Held in another system, a layer with heights in a known vertical system has its places shifted
    /// at their heights, which keep their numbers; with an unknown one, or none, as without heights.
    #[test]
    fn a_layer_is_held_in_another_system_at_its_heights() {
        let first = |ds: &Dataset| match ds.features.geometry(0).as_deref() {
            Some(Geometry::Line(l)) => l[0][0],
            g => panic!("{g:?}"),
        };
        let mut known = tall_layer(Crs::Epsg(4267), Some(vertical(5703)));
        let zm = known.features.row(0).unwrap().zm().map(std::borrow::Cow::into_owned);
        known.hold_in(Crs::Epsg(4269)).unwrap();
        let at = first(&known);
        assert!((at.x + 120.000_983_552).abs() < 1e-9 && (at.y - 37.999_905_956).abs() < 1e-9, "{at:?}");
        assert_eq!(known.features.row(0).unwrap().zm().map(std::borrow::Cow::into_owned), zm);
        assert_eq!(known.crs_block, Some(vertical(5703)));
        let flat = Crs::Epsg(4267).to(Crs::Epsg(4269)).unwrap().point(Coord::new(-120.0, 38.0)).unwrap();
        assert!((at.x - flat.x).abs() > 1e-7);
        for block in [None, Some(CrsBlock::unknown())] {
            let mut ds = tall_layer(Crs::Epsg(4267), block);
            ds.hold_in(Crs::Epsg(4269)).unwrap();
            assert_eq!(first(&ds), flat);
        }
    }

    /// Heights above the ellipsoid are above that of the datum a layer is converted to, whatever
    /// converts it: held there, copied into longitude/latitude, exported; and back as they were.
    /// PROJ 9.9.1, network off: `cs2cs --3d -d 6 EPSG:4326 EPSG:2056 <<< "46.951082877 7.438632495 600"`
    /// (WGS 84 to LV95, both with heights above their ellipsoids): 550.377863.
    #[test]
    fn heights_above_the_ellipsoid_move_with_the_datum() {
        let bern = Geometry::Point(Coord::new(7.438_632_495, 46.951_082_877));
        let layer = |z: f64| {
            let mut ds = Dataset::new("gps", crate::GeometryType::Point, vec![]);
            ds.crs_block = Some(CrsBlock::ellipsoidal());
            ds.push(Some(bern.clone()), vec![]);
            let zm = Zm::new(Some(vec![z]), Some(vec![4.0])).unwrap();
            ds.features.set_shape(0, Some(Shape::with_zm(bern.clone(), zm).unwrap()), &mut ZmDrops::default());
            ds
        };
        let z = |ds: &Dataset| ds.features.row(0).unwrap().zm().unwrap().z().unwrap()[0];
        let gps = layer(600.0);
        let lv95 = Crs::Epsg(2056);
        let mut held = gps.clone();
        held.hold_in(lv95).unwrap();
        let want = 550.377863;
        assert!((z(&held) - want).abs() < 1e-5, "{}", z(&held));
        assert_eq!(held.features.row(0).unwrap().zm().unwrap().m(), Some(&[4.0][..]));
        assert_eq!(held.crs_block, Some(CrsBlock::ellipsoidal()));
        for out in [crate::io::project(&gps, lv95).unwrap(), crate::io::project_leaving_out(&gps, lv95).unwrap().0] {
            assert!((z(&out) - want).abs() < 1e-5, "{}", z(&out));
        }
        let lonlat = held.in_lonlat().unwrap().into_owned();
        assert!((z(&lonlat) - 600.0).abs() < 1e-5 && (z(&held.in_lonlat_leaving_out().unwrap().0) - 600.0).abs() < 1e-5);
        // An export as text: GeoJSON's heights are above WGS 84's ellipsoid.
        let text = String::from_utf8(crate::io::write_bytes(&held, "geojson").unwrap().0).unwrap();
        assert!(text.contains(",600") || text.contains(",599.99"), "{text}");
        // And written without a copy of the layer, or for a plugin, in the system it asks for.
        let first = |text: &[u8]| {
            let json: serde_json::Value = serde_json::from_slice(text).unwrap();
            json["features"][0]["geometry"]["coordinates"][2].as_f64().unwrap()
        };
        let walked = crate::io::text_bytes_in_lonlat_within(&held, "geojson", None, &crate::capped::Limit::new(1 << 20)).unwrap().bytes;
        let mut items = Vec::new();
        crate::io::write_geojson_in_lonlat(&held, &mut items).unwrap();
        for text in [&walked, &items] {
            assert!((first(text) - 600.0).abs() < 1e-5, "{}", first(text));
        }
        for (asked, z_there) in [(None, 600.0), (Some(Crs::Epsg(32632)), 600.0), (Some(lv95), z(&held))] {
            let given = crate::asked_crs::features_in(&held, &[0], asked).unwrap().0;
            assert!((z(&given) - z_there).abs() < 1e-5, "{asked:?}: {}", z(&given));
        }
        // Written back untouched, to the bit; changed, converted.
        assert_eq!(held.results_from_lonlat(lonlat.clone()).unwrap().features.row(0).unwrap().zm(), held.features.row(0).unwrap().zm());
        let mut raised = lonlat;
        let zm = Zm::new(Some(vec![z(&raised) + 10.0]), Some(vec![4.0])).unwrap();
        let shape = Shape::with_zm(raised.features.geometry(0).unwrap().into_owned(), zm).unwrap();
        raised.features.set_shape(0, Some(shape), &mut ZmDrops::default());
        for back in [held.results_from_lonlat(raised.clone()).unwrap(), held.merged_from_lonlat(raised, &[1].into()).unwrap()] {
            assert!((z(&back) - want - 10.0).abs() < 1e-3, "{}", z(&back));
        }
        // A measure edited by less than the heights' rounding is kept, and so is the stored height.
        let mut measured = held.in_lonlat().unwrap().into_owned();
        let zm = Zm::new(Some(vec![z(&measured)]), Some(vec![4.000_001])).unwrap();
        let shape = Shape::with_zm(measured.features.geometry(0).unwrap().into_owned(), zm).unwrap();
        measured.features.set_shape(0, Some(shape), &mut ZmDrops::default());
        let back = held.results_from_lonlat(measured.clone()).unwrap();
        assert_eq!((z(&back), back.features.row(0).unwrap().zm().unwrap().m()), (z(&held), Some(&[4.000_001][..])));
        // Heights given to a layer that has none yet are converted as well.
        let mut flat = held.clone();
        flat.features.set_shape(0, Some(Shape::flat(held.features.geometry(0).unwrap().into_owned())), &mut ZmDrops::default());
        for back in [flat.results_from_lonlat(measured.clone()).unwrap(), flat.merged_from_lonlat(measured, &[1].into()).unwrap()] {
            assert!((z(&back) - want).abs() < 1e-5, "{}", z(&back));
        }
        // A height too large to convert leaves its shape out of the copy, and what comes back without it
        // is left as stored.
        let mut far = held.clone();
        let place = held.features.geometry(0).unwrap().into_owned();
        let zm = Zm::new(Some(vec![1.0e9]), None).unwrap();
        far.features.set_shape(0, Some(Shape::with_zm(place.clone(), zm).unwrap()), &mut ZmDrops::default());
        let (without, n) = far.in_lonlat_leaving_out().unwrap();
        assert!(n == 1 && without.features.geometry(0).is_none());
        let back = far.results_from_lonlat(without.into_owned()).unwrap();
        assert_eq!((back.features.geometry(0).as_deref(), z(&back)), (Some(&place), 1.0e9));
        // On one datum they keep their numbers, to the bit.
        for same in [Crs::WebMercator, Crs::Epsg(32632)] {
            let mut ds = gps.clone();
            ds.hold_in(same).unwrap();
            assert_eq!(z(&ds), 600.0, "{same:?}");
        }
        // An unknown vertical system, or none said, keeps them on any datum.
        for block in [None, Some(CrsBlock::unknown()), Some(vertical(5703))] {
            let mut ds = gps.clone();
            ds.crs_block = block;
            assert_eq!(z(&crate::io::project(&ds, lv95).unwrap()), 600.0);
            ds.hold_in(lv95).unwrap();
            assert_eq!(z(&ds), 600.0);
        }
    }

    /// A shape without heights isn't refused where heights have no conversion, one with them is.
    #[test]
    fn shapes_without_heights_need_no_conversion() {
        let moon = Crs::parse("+proj=longlat +R=1737400 +no_defs").unwrap();
        let to = HeightsTo::above_ellipsoids(moon, Crs::LonLat);
        let at = Geometry::Point(Coord::new(1.0, 2.0));
        assert_eq!(to.of(&at, None), Ok(None));
        let missing = Zm::new(Some(vec![f64::NAN]), Some(vec![1.0])).unwrap();
        assert_eq!(to.of(&at, Some(&missing)), Ok(None), "a missing one");
        let high = Zm::new(Some(vec![1.0]), None).unwrap();
        assert!(to.of(&at, Some(&high)).unwrap_err().contains("only on the Earth"));
        let mut ds = Dataset::new("moon", crate::GeometryType::Point, vec![]);
        (ds.held_in, ds.crs_block) = (moon, Some(CrsBlock::ellipsoidal()));
        ds.push(Some(at.clone()), vec![]);
        ds.push(Some(at.clone()), vec![]);
        ds.features.set_shape(1, Some(Shape::with_zm(at.clone(), high).unwrap()), &mut ZmDrops::default());
        assert!(crate::asked_crs::features_in(&ds, &[0], None).is_ok());
        assert!(crate::asked_crs::features_in(&ds, &[1], None).is_err());
        // Write-back with only missing (NaN) heights doesn't build a height conversion either.
        let mut incoming = Dataset::new("moon", crate::GeometryType::Point, vec![]);
        incoming.push(Some(at.clone()), vec![]);
        incoming.features.set_shape(0, Some(Shape::with_zm(at.clone(), missing).unwrap()), &mut ZmDrops::default());
        let mut flat = ds.clone();
        flat.features.set_shape(1, Some(Shape::flat(at)), &mut ZmDrops::default());
        assert!(flat.results_from_lonlat(incoming.clone()).is_ok());
        assert!(flat.merged_from_lonlat(incoming, &[1].into()).is_ok());
    }

    /// A shape copied into another layer is placed as its own layer converted there would place it.
    #[test]
    fn a_copied_shape_is_placed_at_its_heights() {
        let ds = tall_layer(Crs::Epsg(4267), Some(vertical(5703)));
        let nad83 = Crs::Epsg(4269);
        let mut held = ds.clone();
        held.hold_in(nad83).unwrap();
        let flat = Crs::Epsg(4267).to(nad83).unwrap();
        for ellipsoidal in [false, true] {
            let shape = ds.features.row(0).unwrap().shape().unwrap();
            let by = |g: Geometry| Ok(flat.geometry(&g));
            let placed = ds.placed_in(nad83, ellipsoidal).place(shape, by, &mut ZmDrops::default()).unwrap();
            assert_eq!(format!("{:?}", placed.geometry()), format!("{:?}", held.features.geometry(0).unwrap()));
            assert_eq!(placed.zm(), ds.features.row(0).unwrap().zm().as_deref());
        }
    }

    /// An export takes a datum shift at the heights, as holding the layer there does, in every way it
    /// is written: a copy, and rows converted as they are written.
    #[test]
    fn an_export_takes_a_datum_shift_at_the_heights() {
        let mut ds = tall_layer(Crs::Epsg(4267), Some(vertical(5703)));
        ds.features.set_geometry(1, None, &mut ZmDrops::default());
        let first = |ds: &Dataset| match ds.features.geometry(0).as_deref() {
            Some(Geometry::Line(l)) => l[0][0],
            g => panic!("{g:?}"),
        };
        let nad83 = Crs::Epsg(4269);
        let (copy, lost) = crate::io::project_leaving_out(&ds, nad83).unwrap();
        let mut held = ds.clone();
        held.hold_in(nad83).unwrap();
        assert_eq!((first(&copy), lost), (first(&held), 0));
        assert!((first(&copy).x + 120.000_983_552).abs() < 1e-9);
        let to = ds.conversion_to(nad83).unwrap();
        let mut seen = Vec::new();
        crate::io::Placing::converting(&to, true)
            .visit(&ds, &mut |rows| {
                seen.extend(rows.iter().map(|f| f.geometry.clone()));
                Ok(())
            })
            .unwrap();
        assert_eq!(format!("{:?}", seen[0]), format!("{:?}", copy.features.geometry(0)));
    }
}
