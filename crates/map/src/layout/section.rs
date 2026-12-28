//! A map frame's section lines (#2863): where each runs, its name at both ends and its look.

use std::cell::RefCell;
use std::rc::Rc;

use super::*;

/// A section line over a map frame (#2863): the trace of a cross-section, its name at both ends
/// (A and A').
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Section {
    /// 1 to [`MAX_SECTION_NAME`] characters, its frame's only one of that name (any case).
    pub name: String,
    pub line: SectionLine,
    pub color: Rgba,
    /// Points.
    pub width: f64,
    /// Dashed: the pattern along the line, in points ([`Dash`]); `None` is solid.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::symbology::de_dash")]
    pub dash: Option<Dash>,
    /// Tick marks every so many km of ground along it, from its A end (#5194); none without.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticks: Option<f64>,
    /// Tells this line from the frame's other lines in this session (#4353). Never saved: a loaded
    /// line gets a new one.
    #[serde(skip)]
    pub instance: Instance,
}

/// The least and most km between a section's ticks, and the most ticks one draws.
pub const SECTION_TICKS_KM: (f64, f64) = (0.001, 10_000.0);
pub const MAX_SECTION_TICKS: usize = 100;

/// Where a section line runs, in longitude/latitude: across the frame, straight on the page,
/// through a place it keeps to when the frame is moved or rescaled; or over the ground (#5194),
/// straight in longitude/latitude from one place to another, or along a line feature's vertices,
/// copied when it was added.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SectionLine {
    Horizontal(Coord),
    Vertical(Coord),
    Line([Coord; 2]),
    Path(Vec<Coord>),
}

/// The section lines a map frame holds at most (one a letter), and their longest name (characters).
pub const MAX_SECTIONS: usize = 26;
pub const MAX_SECTION_NAME: usize = 20;
/// The vertices a path section holds at most.
pub const MAX_SECTION_VERTICES: usize = 10_000;
/// A new section line's colour and width (points), and the least and most its width may be.
pub const SECTION_COLOR: Rgba = Rgba::rgb(0xA8, 0x43, 0x1F);
pub const SECTION_WIDTH: f64 = 1.5;
pub const SECTION_WIDTHS: (f64, f64) = (MIN_INDICATOR_WIDTH, MAX_INDICATOR_WIDTH);

impl SectionLine {
    /// The place it runs through: its A end, over the ground.
    pub fn at(&self) -> Coord {
        match self {
            SectionLine::Horizontal(at) | SectionLine::Vertical(at) => *at,
            SectionLine::Line([a, _]) => *a,
            SectionLine::Path(path) => path.first().copied().unwrap_or_default(),
        }
    }

    /// The same line through another place; one over the ground keeps its own places.
    pub fn through(&self, at: Coord) -> SectionLine {
        match self {
            SectionLine::Horizontal(_) => SectionLine::Horizontal(at),
            SectionLine::Vertical(_) => SectionLine::Vertical(at),
            other => other.clone(),
        }
    }

    /// The places of a line over the ground, from its A end; `None` for one straight on the page.
    pub fn path(&self) -> Option<&[Coord]> {
        match self {
            SectionLine::Horizontal(_) | SectionLine::Vertical(_) => None,
            SectionLine::Line(ends) => Some(ends),
            SectionLine::Path(path) => Some(path),
        }
    }

    /// The ground length in metres of a line over the ground, on the WGS 84 ellipsoid; `None` for
    /// one straight on the page.
    pub fn ground_length_m(&self) -> Option<f64> {
        path_metres(self.path()?).last().copied()
    }

    /// A line through `at` by its direction's name, `horizontal` or `vertical`.
    pub fn from_name(direction: &str, at: Coord) -> Option<SectionLine> {
        match direction.trim().to_ascii_lowercase().as_str() {
            "horizontal" => Some(SectionLine::Horizontal(at)),
            "vertical" => Some(SectionLine::Vertical(at)),
            _ => None,
        }
    }

    /// Its direction's name in commands.
    pub fn code(&self) -> &'static str {
        match self {
            SectionLine::Horizontal(_) => "horizontal",
            SectionLine::Vertical(_) => "vertical",
            SectionLine::Line(_) => "line",
            SectionLine::Path(_) => "path",
        }
    }
}

impl Section {
    /// A section line named `name`, in the default look.
    pub fn new(name: String, line: SectionLine) -> Section {
        Section { name, line, color: SECTION_COLOR, width: SECTION_WIDTH, dash: None, ticks: None, instance: Instance::default() }
    }

    /// The first letter from A to Z that no section of `sections` is named, or `None` when all 26 are.
    pub fn free_name(sections: &[Section]) -> Option<String> {
        ('A'..='Z').map(String::from).find(|n| Section::find(sections, n).is_none())
    }

    /// The index of the section of `sections` named `name` (any case).
    pub fn find(sections: &[Section], name: &str) -> Option<usize> {
        let name = name.trim().to_lowercase();
        sections.iter().position(|s| s.name.to_lowercase() == name)
    }

    /// `sections` brought into range (a layout file is hostile input): places and widths in range,
    /// a blank or repeated name given a free letter. Whether any was cut: a name past its limit, or
    /// the sections past theirs.
    pub(super) fn clamp_all(sections: &mut Vec<Section>) -> bool {
        let mut cut = sections.len() > MAX_SECTIONS;
        sections.truncate(MAX_SECTIONS);
        for s in sections.iter_mut() {
            cut |= s.name.trim().chars().nth(MAX_SECTION_NAME).is_some();
            s.name = s.name.trim().chars().take(MAX_SECTION_NAME).collect::<String>().trim_end().to_string();
            s.width = finite_or(s.width, SECTION_WIDTH).clamp(SECTION_WIDTHS.0, SECTION_WIDTHS.1);
            s.ticks = s.ticks.filter(|t| t.is_finite() && *t > 0.0).map(|t| t.clamp(SECTION_TICKS_KM.0, SECTION_TICKS_KM.1));
            match &mut s.line {
                SectionLine::Horizontal(at) | SectionLine::Vertical(at) => *at = section_place(*at),
                SectionLine::Line(ends) => ends.iter_mut().for_each(|c| *c = section_place(*c)),
                SectionLine::Path(path) => {
                    cut |= path.len() > MAX_SECTION_VERTICES;
                    path.truncate(MAX_SECTION_VERTICES);
                    path.iter_mut().for_each(|c| *c = section_place(*c));
                }
            }
        }
        for i in 0..sections.len() {
            let free = Section::free_name(sections);
            let (before, rest) = sections.split_at_mut(i);
            if let (Some(s), Some(free)) = (rest.first_mut(), free)
                && (s.name.is_empty() || Section::find(before, &s.name).is_some())
            {
                s.name = free;
            }
        }
        cut
    }
}

/// A section's place brought into range (a layout file is hostile input). One brought into range as
/// it is added reads back the same.
pub fn section_place(at: Coord) -> Coord {
    let x = finite_or(at.x, 0.0).clamp(-540.0, 540.0);
    // (A longitude past ±180° is the same place a turn nearer.)
    let x = if x.abs() > 180.0 { (x + 180.0).rem_euclid(360.0) - 180.0 } else { x };
    Coord::new(x, finite_or(at.y, 0.0).clamp(-90.0, 90.0))
}

/// About how many pieces a section over the ground is cut into, so that it bends with the frame's
/// projection, besides its own vertices.
const PATH_PIECES: f64 = 256.0;

/// A section's places over the ground, with points between them, evenly in longitude/latitude
/// (as `profile.create` runs a line): each leg the short way round, its longitudes running on
/// from the one before.
pub fn path_points(path: &[Coord]) -> Vec<Coord> {
    let step = |a: Coord, b: Coord| Coord::new(rustgis_geom::fold_lon(b.x - a.x), b.y - a.y);
    let total: f64 = path.windows(2).filter_map(|w| if let [a, b] = w { Some(step(*a, *b)) } else { None }).map(|d| d.x.hypot(d.y)).sum();
    let mut out: Vec<Coord> = path.first().copied().into_iter().collect();
    for w in path.windows(2) {
        let ([a, b], Some(from)) = (w, out.last().copied()) else { continue };
        let d = step(*a, *b);
        let pieces = if total > 0.0 { (d.x.hypot(d.y) / total * PATH_PIECES).ceil().max(1.0) as usize } else { 1 };
        out.extend((1..=pieces).map(|i| {
            let t = i as f64 / pieces as f64;
            Coord::new(from.x + d.x * t, from.y + d.y * t)
        }));
    }
    out
}

/// How many paths' distances [`path_metres`] keeps.
const KEPT_PATHS: usize = 32;

/// A path and the metres to each of its [`path_points`].
type Measured = (Vec<Coord>, Rc<[f64]>);

/// The ground metres from a path's start to each of its [`path_points`], on the WGS 84 ellipsoid.
/// The last paths asked are kept: a page asks on every screen frame, and a long path takes
/// thousands of geodesics. At most [`KEPT_PATHS`] on a thread, each up to `MAX_SECTION_VERTICES`
/// places and about as many distances: 8 MB at worst, a few kB for usual lines.
pub fn path_metres(path: &[Coord]) -> Rc<[f64]> {
    thread_local!(static KEPT: RefCell<Vec<Measured>> = const { RefCell::new(Vec::new()) });
    KEPT.with_borrow_mut(|kept| {
        if let Some((_, metres)) = kept.iter().find(|(p, _)| p == path) {
            return metres.clone();
        }
        let points = path_points(path);
        let pieces = points.iter().zip(points.iter().skip(1)).scan(0.0, |total, (a, b)| {
            *total += rustgis_geom::wgs84_distance_m(*a, *b);
            Some(*total)
        });
        let metres: Rc<[f64]> = points.first().map(|_| 0.0).into_iter().chain(pieces).collect();
        if kept.len() >= KEPT_PATHS {
            kept.remove(0);
        }
        kept.push((path.to_vec(), metres.clone()));
        metres
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path's distances are worked out once, and again when the path changes (#5194).
    #[test]
    fn a_paths_distances_are_kept_until_it_changes() {
        let mut path = [Coord::new(179.0, 0.0), Coord::new(-179.0, 0.0)];
        let first = path_metres(&path);
        assert!(Rc::ptr_eq(&first, &path_metres(&path)));
        // Across ±180° the short way: two degrees of the equator.
        assert!((first.last().unwrap() - 222_639.0).abs() < 1.0, "{first:?}");
        assert_eq!(first.len(), path_points(&path).len());
        path[1].x = -178.0;
        assert!((path_metres(&path).last().unwrap() - 333_958.5).abs() < 1.0);
    }
}
