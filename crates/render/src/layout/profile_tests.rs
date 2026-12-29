use rustgis_data::raster::{Crs, Raster};
use rustgis_map::Projection;
use rustgis_map::layout::{
    FRAME_BORDER_COLOR, FRAME_BORDER_WIDTH, INDICATOR_COLOR, INDICATOR_WIDTH, ProfileFills, ProfileHighlight, ProfileSide,
};

use super::*;
use crate::testing::{grid, mantiqueira};

/// The Mantiqueira frame of #2863: 186 × 112 mm at 1:200,000 round the Agulhas Negras, in UTM 23S.
const CENTER: Coord = Coord::new(-44.715, -22.412);
const AGULHAS_NEGRAS: Coord = Coord::new(-44.6615, -22.3802);
const PEDRA_DA_MINA: Coord = Coord::new(-44.8429, -22.4282);
const UTM: &str = "EPSG:31983";
const FRAME_MM: (f64, f64, f64, f64) = (30.0, 34.0, 186.0, 112.0);

/// A map in UTM 23S with `dem` as its layer "DEM".
fn utm_map(dem: Raster) -> Map {
    let mut map = Map::new("m");
    map.projection = Projection::Custom(UTM.into());
    map.add_raster("DEM", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
    map
}

fn frame_kind(sections: Vec<Section>, bearing: f64, pitch: f64) -> ElementKind {
    ElementKind::MapFrame {
        map: "m".into(),
        center: CENTER,
        scale: 200_000.0,
        shape: FrameShape::Rectangle,
        grid: None,
        grids: Vec::new(),
        sections,
        extent_of: None,
        extent_color: INDICATOR_COLOR,
        extent_width: INDICATOR_WIDTH,
        extent_fill: None,
        more_extents: Vec::new(),
        extent_numbers: false,
        hide_graticule: false,
        theme: None,
        border_color: FRAME_BORDER_COLOR,
        border_width: FRAME_BORDER_WIDTH,
        bearing,
        pitch,
    }
}

/// A page with the Mantiqueira frame, its section line `line` named A, and a profile of "DEM" along
/// it on `side`; the profile's id.
fn page(line: SectionLine, side: ProfileSide, (bearing, pitch): (f64, f64)) -> (Layout, u32) {
    let mut l = Layout::new("L", 297.0, 210.0);
    let frame = l.add("Map", FRAME_MM, frame_kind(vec![Section::new("A".into(), line)], bearing, pitch));
    let p = Profile { title: String::new(), ..Profile::new(frame, "A".into(), "DEM".into(), side) };
    let id = l.add("Profile", p.rect(FRAME_MM), ElementKind::Profile(p));
    (l, id)
}

fn profile_of(l: &Layout, id: u32) -> &Profile {
    match l.element(id).map(|e| &e.kind) {
        Some(ElementKind::Profile(p)) => p,
        _ => panic!("a profile"),
    }
}

/// A profile is read along the page's line through the frame's projection, not along a straight line
/// of longitude and latitude: on a grid whose value is its northing, a horizontal section line of a
/// UTM frame reads one value end to end, and a vertical one on a grid of eastings too. Its samples
/// run from the frame's one edge to the other, a cell of 30 m apart, their distances adding up to
/// the frame's width on the ground.
#[test]
fn a_profile_is_read_along_the_line_on_the_page() {
    let fw = FRAME_MM.2 * PT_PER_MM;
    for (line, z, side) in [
        (SectionLine::Horizontal(AGULHAS_NEGRAS), (|_, n| n - 7_500_000.0) as fn(f64, f64) -> f64, ProfileSide::Bottom),
        (SectionLine::Vertical(PEDRA_DA_MINA), |e, _| e - 500_000.0, ProfileSide::Right),
    ] {
        let maps = vec![utm_map(mantiqueira(z).unwrap())];
        let (l, id) = page(line.clone(), side, (0.0, 0.0));
        let (s, section) = profile_samples(&l, &maps, profile_of(&l, id)).unwrap();
        assert_eq!(section.name, "A");
        let (lo, hi) = s.range().unwrap();
        assert!(hi - lo < 0.05, "{line:?}: {lo} to {hi}");
        let length = if side.is_horizontal() { fw } else { FRAME_MM.3 * PT_PER_MM };
        let (first, last) = (s.along.first().copied().unwrap(), s.along.last().copied().unwrap());
        assert!(first.abs() < 1e-6 && (last - length).abs() < 1e-6, "{first} {last}");
        let ground = length / PT_PER_MM * 200.0;
        let total = s.metres.last().copied().unwrap();
        assert!((total / ground - 1.0).abs() < 0.005, "{total} m for {ground} m");
        let n = s.values.len() as f64;
        assert!((n - ground / 30.0).abs() < 0.02 * n, "{n} samples");
        assert!(s.cells.is_none() && s.values.iter().all(Option::is_some));
    }
    // A turned frame reads the line the page shows: turned a quarter, its horizontal runs north to
    // south, its northings falling a metre a metre of ground where the grid (30 km from north to
    // south) has them.
    let maps = vec![utm_map(mantiqueira(|_, n| n).unwrap())];
    let (l, id) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (90.0, 0.0));
    let (s, _) = profile_samples(&l, &maps, profile_of(&l, id)).unwrap();
    let read: Vec<(f64, f64)> = s.metres.iter().zip(&s.values).filter_map(|(m, v)| Some((*m, (*v)?))).collect();
    assert!(read.len() > 900, "{} read", read.len());
    for w in read.windows(2) {
        let [(m0, v0), (m1, v1)] = w else { continue };
        assert!(((v0 - v1) / (m1 - m0) - 1.0).abs() < 0.01, "{m0}: {v0}, {m1}: {v1}");
    }
}

/// The page's line, not a straight line between its ends' longitudes and latitudes: between the
/// ends of the horizontal section line of the Mantiqueira, a straight line of longitude and
/// latitude strays metres off the line on the page, which a profile doesn't (#2863).
#[test]
fn the_page_line_is_not_a_straight_line_of_longitude_and_latitude() {
    let maps = vec![utm_map(mantiqueira(|_, n| n).unwrap())];
    let (l, id) = page(SectionLine::Horizontal(AGULHAS_NEGRAS), ProfileSide::Bottom, (0.0, 0.0));
    let (s, _) = profile_samples(&l, &maps, profile_of(&l, id)).unwrap();
    let map = maps.first().unwrap();
    let cam = frame_camera(map, CENTER, 200_000.0, 0.0, 0.0);
    let (fw, fh) = (FRAME_MM.2 * PT_PER_MM, FRAME_MM.3 * PT_PER_MM);
    let (_, y) = cam.try_to_screen(map.to_map(AGULHAS_NEGRAS).unwrap(), fw, fh).unwrap();
    let ll = |x: f64| map.to_lonlat(cam.try_to_map(x, y, fw, fh).unwrap()).unwrap();
    let (a, b) = (ll(0.0), ll(fw));
    let r = &map.layers.first().unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    let chord = (0..=100).map(|i| {
        let t = f64::from(i) / 100.0;
        r.bilinear(0, Coord::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)).unwrap()
    });
    let along = s.values.first().copied().flatten().unwrap();
    let off = chord.map(|v| (v - along).abs()).fold(0.0, f64::max);
    assert!(off > 1.0, "the chord strays {off} m");
    assert!(s.values.iter().flatten().all(|v| (v - along).abs() < 0.05));
}

/// The middle of the pixels `at` (a run along the profile, its curve flat at its top), at their
/// centres.
fn middle(at: impl Iterator<Item = u32>) -> f64 {
    let at: Vec<u32> = at.collect();
    at.iter().map(|v| f64::from(*v) + 0.5).sum::<f64>() / at.len().max(1) as f64
}

/// A profile's highest point is drawn straight under the place it comes from, and straight beside it
/// for a vertical section line, whichever way the frame is turned.
#[test]
fn a_profiles_peak_is_drawn_straight_across_from_its_place() {
    let crs = Crs::from_epsg(31983).unwrap();
    let peak_at = crs.transformer().unwrap().from_lonlat(AGULHAS_NEGRAS).unwrap();
    let peak =
        move |e: f64, n: f64| 1000.0 + 1500.0 * (-((e - peak_at.x).powi(2) + (n - peak_at.y).powi(2)) / (2.0 * 900.0f64.powi(2))).exp();
    for (line, side, bearing) in [
        (SectionLine::Horizontal(AGULHAS_NEGRAS), ProfileSide::Bottom, 0.0),
        (SectionLine::Horizontal(AGULHAS_NEGRAS), ProfileSide::Top, 25.0),
        (SectionLine::Vertical(AGULHAS_NEGRAS), ProfileSide::Right, 0.0),
        (SectionLine::Vertical(AGULHAS_NEGRAS), ProfileSide::Left, -15.0),
    ] {
        let mut maps = vec![utm_map(mantiqueira(peak).unwrap())];
        let (mut l, id) = page(line, side, (bearing, 0.0));
        if let Some(ElementKind::Profile(p)) = l.element_mut(id).map(|e| &mut e.kind) {
            (p.guides, p.fill) = (false, None);
        }
        // Where the frame shows the peak, in the page's pixels at 2 a point.
        let map = maps.first().unwrap();
        let (fw, fh) = (FRAME_MM.2 * PT_PER_MM, FRAME_MM.3 * PT_PER_MM);
        let cam = frame_camera(map, CENTER, 200_000.0, bearing, 0.0);
        let (px, py) = cam.try_to_screen(map.to_map(AGULHAS_NEGRAS).unwrap(), fw, fh).unwrap();
        let dpi = 192.0;
        let pm = render(&l, &mut maps, dpi, &PageInfo::default()).unwrap();
        let (_, _, k) = page_geometry(&l, dpi);
        let ppp = k / PT_PER_MM;
        let e = l.element(id).unwrap();
        let (x0, y0, x1, y1) = ((e.x * k) as u32, (e.y * k) as u32, ((e.x + e.w) * k) as u32, ((e.y + e.h) * k) as u32);
        let dark = |x: u32, y: u32| pm.pixel(x, y).is_some_and(|p| p.red() < 90 && p.green() < 90 && p.blue() < 90 && p.alpha() > 200);
        // The curve's point farthest from its base, in the middle of the profile (its numbers and
        // names are at its ends).
        let found = if side.is_horizontal() {
            let (lo, hi) = (x0 + (x1 - x0) / 5, x1 - (x1 - x0) / 5);
            let top = |x: u32| (y0..y1).find(|y| dark(x, *y)).unwrap_or(y1);
            let highest = (lo..hi).map(top).min().unwrap();
            middle((lo..hi).filter(|x| top(*x) == highest)) - FRAME_MM.0 * k - px * ppp
        } else {
            let (lo, hi) = (y0 + (y1 - y0) / 5, y1 - (y1 - y0) / 5);
            let reach = |y: u32| match side {
                ProfileSide::Right => (x0..x1).rev().find(|x| dark(*x, y)).map_or(0, |x| x - x0),
                _ => (x0..x1).find(|x| dark(*x, y)).map_or(0, |x| x1 - x),
            };
            let farthest = (lo..hi).map(reach).max().unwrap();
            middle((lo..hi).filter(|y| reach(*y) == farthest)) - FRAME_MM.1 * k - py * ppp
        };
        assert!(found.abs() <= 3.0, "{side:?} turned {bearing}: {found} pixels off");
    }
}

/// What keeps a profile from being drawn is said, one notice with each profile and why: a tilted
/// frame, a section line running the other way, a band the raster hasn't, a raster read in place, a
/// section line that isn't there, and no data along the line. A drawable one says nothing.
#[test]
fn a_profile_not_drawn_says_why() {
    let notes = |l: &Layout, maps: &[Map]| {
        let n = profiles_not_drawn(l, maps);
        texts(profiles_notice(&n.into_iter().map(|n| (n, 1)).collect(), 1))
    };
    let maps = vec![utm_map(mantiqueira(|_, n| n).unwrap())];
    let (l, _) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 0.0));
    assert!(notes(&l, &maps).is_empty(), "{:?}", notes(&l, &maps));
    let (tilted, _) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 40.0));
    let said = notes(&tilted, &maps);
    assert!(said.len() == 1 && said[0].starts_with("1 profile(s) not drawn: 'Profile' (2): its frame is tilted"), "{said:?}");
    let (across, _) = page(SectionLine::Horizontal(CENTER), ProfileSide::Right, (0.0, 0.0));
    assert!(notes(&across, &maps)[0].contains("a horizontal section line's profile goes under or over its frame, not right"));
    let change = |f: &dyn Fn(&mut Profile)| {
        let (mut l, id) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 0.0));
        if let Some(ElementKind::Profile(p)) = l.element_mut(id).map(|e| &mut e.kind) {
            f(p);
        }
        notes(&l, &maps).join(" | ")
    };
    assert!(change(&|p| p.band = 2).contains("its layer 'DEM' has no band 2 (it has 1)"));
    assert!(change(&|p| p.section = "B".into()).contains("its frame has no section line 'B'"));
    assert!(change(&|p| p.layer = "Other".into()).contains("the frame's map has no raster layer 'Other'"));
    let mut in_place = utm_map(mantiqueira(|_, n| n).unwrap());
    if let Some(r) = in_place.layers.first_mut().and_then(|l| l.raster.as_mut()) {
        r.in_place = true;
    }
    assert!(notes(&l, &[in_place]).join("").contains("is read in place, a part at a time, not held whole"));
    let empty = vec![utm_map(mantiqueira(|_, _| f64::NAN).unwrap())];
    assert!(notes(&l, &empty).join("").contains("has no data along section line 'A'"));
    // Drawn, it draws its placeholder otherwise.
    let mut maps = maps;
    assert!(render(&tilted, &mut maps, 96.0, &PageInfo::default()).is_ok());
}

/// A value axis given keeps to it: the samples' own ends otherwise, out to round numbers.
#[test]
fn a_profiles_value_axis_is_round_or_given() {
    let base = Profile::new(1, "A".into(), "DEM".into(), ProfileSide::Bottom);
    assert_eq!(value_axis(&base, (412.0, 2_791.0)), (0.0, 3_000.0, 1_000.0));
    let (lo, hi, step) = value_axis(&base, (12.3, 12.9));
    assert!((lo - 12.2).abs() < 1e-9 && (hi - 13.0).abs() < 1e-9 && (step - 0.2).abs() < 1e-12, "{lo} {hi} {step}");
    let given = Profile { min: Some(400.0), max: Some(2_900.0), ..base.clone() };
    assert_eq!(value_axis(&given, (412.0, 2_791.0)).0, 400.0);
    assert_eq!(value_axis(&given, (412.0, 2_791.0)).1, 2_900.0);
    // Given the wrong way round, they make no axis: the samples' own ends again.
    let wrong = Profile { min: Some(2_900.0), max: Some(400.0), ..base.clone() };
    assert_eq!(value_axis(&wrong, (412.0, 2_791.0)), (0.0, 3_000.0, 1_000.0));
    // Flat, it still has a span.
    let (lo, hi, _) = value_axis(&base, (5.0, 5.0));
    assert!(lo < 5.0 && hi > 5.0);
}

/// A gap of no data along the line leaves a gap in the samples, which breaks the curve: two runs,
/// each drawn.
#[test]
fn a_gap_in_the_data_is_a_gap_in_the_samples() {
    let mid = Crs::from_epsg(31983).unwrap().transformer().unwrap().from_lonlat(CENTER).unwrap().x;
    let maps = vec![utm_map(mantiqueira(move |e, _| if (e - mid).abs() < 2_000.0 { f64::NAN } else { 100.0 }).unwrap())];
    let (l, id) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 0.0));
    let (s, _) = profile_samples(&l, &maps, profile_of(&l, id)).unwrap();
    let runs = s.values.windows(2).filter(|w| w[0].is_some() != w[1].is_some()).count();
    assert_eq!(runs, 2, "a gap in the middle");
}

/// A band of 0 is no band: refused, not read as the first (#2863).
#[test]
fn a_band_of_0_is_refused() {
    let maps = vec![utm_map(mantiqueira(|_, n| n).unwrap())];
    let (l, id) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 0.0));
    let p = Profile { band: 0, ..profile_of(&l, id).clone() };
    let why = profile_samples(&l, &maps, &p).err().unwrap_or_default();
    assert!(why.contains("no band 0"), "{why}");
}

/// A section line running off the ground of the frame's projection, as past the edge of a
/// sinusoidal world, has no distance from its end A there: refused with that reason, not measured
/// from wherever the ground begins (#2863).
#[test]
fn a_line_off_the_ground_is_refused() {
    let world = grid(Crs::LonLat, (-180.0, 90.0), 1.0, (360, 180), |_, _| 1.0).unwrap();
    let mut map = Map::new("m");
    map.projection = Projection::Custom("ESRI:54008".into());
    map.add_raster("DEM", rustgis_map::RasterLayer::from_path(world, "w.tif"));
    let maps = vec![map];
    let (mut l, id) = page(SectionLine::Horizontal(Coord::new(0.0, 60.0)), ProfileSide::Bottom, (0.0, 0.0));
    let frame = profile_of(&l, id).frame;
    if let Some(ElementKind::MapFrame { center, scale, .. }) = l.element_mut(frame).map(|e| &mut e.kind) {
        (*center, *scale) = (Coord::new(0.0, 45.0), 200_000_000.0);
    }
    let why = profile_samples(&l, &maps, profile_of(&l, id)).err().unwrap_or_default();
    assert!(why.contains("off the ground"), "{why}");
}

/// A line across the antimeridian counts the cells it crosses, not a turn of the grid between its
/// columns on either side of 180°: over Fiji, a frame of UTM 60S at 1:200,000 on a 0.05° grid
/// stored from 179° to 181° crosses about eight cells, read one a cell (#2863).
#[test]
fn a_line_across_the_antimeridian_counts_the_cells_it_crosses() {
    let fiji = grid(Crs::LonLat, (179.0, -16.0), 0.05, (40, 40), |_, _| 1.0).unwrap();
    let mut map = Map::new("m");
    map.projection = Projection::Custom("EPSG:32760".into());
    map.add_raster("DEM", rustgis_map::RasterLayer::from_path(fiji, "f.tif"));
    let maps = vec![map];
    let at = Coord::new(180.0, -17.0);
    let (mut l, id) = page(SectionLine::Horizontal(at), ProfileSide::Bottom, (0.0, 0.0));
    let frame = profile_of(&l, id).frame;
    if let Some(ElementKind::MapFrame { center, .. }) = l.element_mut(frame).map(|e| &mut e.kind) {
        *center = at;
    }
    let (s, _) = profile_samples(&l, &maps, profile_of(&l, id)).unwrap();
    assert!(s.cells.is_none() && (5..=20).contains(&s.values.len()), "{} samples, {:?} cells", s.values.len(), s.cells);
    assert!(s.values.iter().all(|v| v.is_some_and(|v| (v - 1.0).abs() < 1e-9)), "{:?}", s.values);
}

/// A profile drawn with gaps, where its line runs off its raster or over no data, says so, with how
/// many of its samples have no value: a broken curve is not left unexplained (#2863).
#[test]
fn a_profile_with_gaps_says_how_many_samples_have_no_value() {
    let mid = Crs::from_epsg(31983).unwrap().transformer().unwrap().from_lonlat(CENTER).unwrap().x;
    let gap = vec![utm_map(mantiqueira(move |e, _| if (e - mid).abs() < 2_000.0 { f64::NAN } else { 100.0 }).unwrap())];
    let (l, id) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 0.0));
    let said = |maps: &[Map]| texts(profiles_notice(&profiles_not_drawn(&l, maps).into_iter().map(|n| (n, 1)).collect(), 1));
    let (s, _) = profile_samples(&l, &gap, profile_of(&l, id)).unwrap();
    let blank = s.values.iter().filter(|v| v.is_none()).count();
    assert!(blank > 100, "{blank} of {}", s.values.len());
    let want = format!(
        "1 profile(s) drawn with gaps, where the line has no data or runs off its raster: 'Profile' ({id}), {blank} of {} samples",
        s.values.len()
    );
    assert_eq!(said(&gap), vec![want]);
    // A line read whole says nothing.
    assert!(said(&[utm_map(mantiqueira(|_, _| 100.0).unwrap())]).is_empty());
}

/// Over several pages, a profile read thinned or with gaps says on how many of them, as one not
/// drawn does; on one page it says nothing of pages (#2863).
#[test]
fn a_thinned_or_gapped_profile_says_on_how_many_pages() {
    let note = |cells, blank| ProfileNote {
        layout: String::new(),
        element: 2,
        name: "Profile".into(),
        why: None,
        cells,
        blank,
        cut: 0,
        over: 0,
        unfilled: None,
        unpatterned: false,
        unlabelled: (0, 0),
        missing_field: None,
        cut_labels: 0,
        cleaned_chars: 0,
        unprojected: 0,
        unscaled: None,
        unticked: 0,
        highlight: None,
    };
    let notes: BTreeMap<ProfileNote, usize> = [(note(12_000, (0, 10_000)), 2), (note(0, (133, 1242)), 1)].into_iter().collect();
    assert_eq!(
        texts(profiles_notice(&notes, 3)),
        [
            format!(
                "1 profile(s) read at {MAX_PROFILE_SAMPLES} samples, fewer than their raster's cells along the line: 'Profile' (2), across 12000 cells on 2 of 3 pages"
            ),
            "1 profile(s) drawn with gaps, where the line has no data or runs off its raster: 'Profile' (2), 133 of 1242 samples on 1 of 3 pages".to_string(),
        ]
    );
    let one: BTreeMap<ProfileNote, usize> = [(note(0, (133, 1242)), 1)].into_iter().collect();
    assert_eq!(
        texts(profiles_notice(&one, 1)),
        ["1 profile(s) drawn with gaps, where the line has no data or runs off its raster: 'Profile' (2), 133 of 1242 samples"]
    );
}

/// The page the Layout view draws says what its profiles read as they were drawn, as
/// [`profiles_not_drawn`] would, so the view doesn't read each one again to say it (#2863).
#[test]
fn a_drawn_page_says_what_its_profiles_read() {
    let mid = Crs::from_epsg(31983).unwrap().transformer().unwrap().from_lonlat(CENTER).unwrap().x;
    // Drawn with a gap, and not drawn on a tilted frame.
    let mut maps = vec![utm_map(mantiqueira(move |e, n| if (e - mid).abs() < 2_000.0 { f64::NAN } else { n }).unwrap())];
    for (bearing, pitch) in [(0.0, 0.0), (0.0, 40.0)] {
        let (l, _) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (bearing, pitch));
        let (_, pending) = render_pending(&l, &mut maps, 30.0, &PageInfo::default()).unwrap();
        let read = profiles_not_drawn(&l, &maps);
        assert!(read.len() == 1 && pending.profiles == read, "{:?} drawn, {read:?} read", pending.profiles);
    }
}

/// A profile whose given value ends cut its samples says how many fall past them, drawn flat at the
/// axis' edge: a clipped curve is not left unexplained (#2863).
#[test]
fn a_profile_cut_by_its_given_ends_says_how_many_samples_are_past_them() {
    let mid = Crs::from_epsg(31983).unwrap().transformer().unwrap().from_lonlat(CENTER).unwrap().x;
    let maps = vec![utm_map(mantiqueira(move |e, _| e - mid).unwrap())];
    let (mut l, id) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 0.0));
    let said = |l: &Layout| texts(profiles_notice(&profiles_not_drawn(l, &maps).into_iter().map(|n| (n, 1)).collect(), 1));
    assert!(said(&l).is_empty(), "{:?}", said(&l));
    if let Some(ElementKind::Profile(p)) = l.element_mut(id).map(|e| &mut e.kind) {
        p.max = Some(0.0);
    }
    let (s, _) = profile_samples(&l, &maps, profile_of(&l, id)).unwrap();
    let past = s.values.iter().flatten().filter(|v| **v > 0.0).count();
    assert!(past > 0 && past < s.values.len(), "{past} of {}", s.values.len());
    let want =
        format!("1 profile(s) drawn cut at their axis' given ends: 'Profile' ({id}), {past} of {} samples past them", s.values.len());
    assert_eq!(said(&l), [want]);
}

/// One end given past the samples' other end keeps its place, the other a span away on its own side:
/// no axis taken over by the end worked out (#2863).
#[test]
fn an_end_given_past_the_samples_keeps_its_place() {
    let base = Profile::new(1, "A".into(), "DEM".into(), ProfileSide::Bottom);
    let (lo, hi, _) = value_axis(&Profile { max: Some(0.0), ..base.clone() }, (100.0, 200.0));
    assert!(hi == 0.0 && lo < 0.0, "{lo} to {hi}");
    let (lo, hi, _) = value_axis(&Profile { min: Some(300.0), ..base }, (100.0, 200.0));
    assert!(lo == 300.0 && hi > 300.0 + 1e-3, "{lo} to {hi}");
}

/// A tiny step's numbers keep their decimals: the ticks of an axis from 0 to 0.0000004 read apart.
#[test]
fn a_tiny_steps_numbers_read_apart() {
    let given = Profile { min: Some(0.0), max: Some(4e-7), ..Profile::new(1, "A".into(), "DEM".into(), ProfileSide::Bottom) };
    let (lo, hi, step) = value_axis(&given, (0.0, 4e-7));
    let ticks: Vec<String> =
        (0..).map(|i| lo + f64::from(i) * step).take_while(|v| *v <= hi + step * 1e-9).map(|v| number(v, step, false)).collect();
    assert!(ticks.len() > 2 && ticks.windows(2).all(|w| w[0] != w[1]), "{ticks:?}");
    // Past the decimals a number can carry, too.
    let given = Profile { min: Some(0.0), max: Some(4e-17), ..given };
    let (lo, hi, step) = value_axis(&given, (0.0, 4e-17));
    let ticks: Vec<String> =
        (0..).map(|i| lo + f64::from(i) * step).take_while(|v| *v <= hi + step * 1e-9).map(|v| number(v, step, false)).collect();
    assert!(ticks.len() > 2 && ticks.windows(2).all(|w| w[0] != w[1]), "{ticks:?}");
}

/// A sample with a value between two gaps leaves its mark: a dot where a run of one point has no
/// line to draw (#2863).
#[test]
fn a_lone_sample_between_gaps_is_drawn() {
    let red = Rgba::rgb(0xFF, 0, 0);
    let p = Profile {
        guides: false,
        fill: None,
        line_color: red,
        line_width: 1.0,
        ..Profile::new(1, "A".into(), "DEM".into(), ProfileSide::Bottom)
    };
    let n = 41;
    // Values at both ends make the axis; the one in the middle stands alone between gaps.
    let values = (0..n).map(|i| match i {
        0 | 1 => Some(0.0),
        20 => Some(50.0),
        39 | 40 => Some(100.0),
        _ => None,
    });
    let samples = ProfileSamples {
        free: false,
        along: (0..n).map(|i| f64::from(i) * 10.0).collect(),
        metres: (0..n).map(|i| f64::from(i) * 100.0).collect(),
        values: values.collect(),
        cells: None,
        fills: None,
        unscaled: None,
        ..ProfileSamples::default()
    };
    let section = Section::new("A".into(), SectionLine::Horizontal(CENTER));
    let ppp = 2.0;
    let (w, h) = ((400.0 * ppp) as u32, (120.0 * ppp) as u32);
    let mut pm = Canvas::new(w, h).unwrap();
    draw_profile(
        &mut pm,
        Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap(),
        &p,
        (&samples, &section),
        false,
        Rgba::rgb(255, 255, 255),
        ppp,
    );
    let pm = pm.into_pixmap();
    // Around the lone sample's place, 200 points along.
    let x = (200.0 * ppp) as u32;
    let reddish = (x - 6..x + 6)
        .flat_map(|x| (0..h).map(move |y| (x, y)))
        .filter(|(x, y)| pm.pixel(*x, *y).is_some_and(|c| c.red() > 150 && c.green() < 80))
        .count();
    assert!(reddish > 0, "no mark where the lone sample is");
    // In a highlighted stretch it takes the stretch's colour.
    let blue = Rgba::rgb(0, 0, 0xFF);
    let marked = Profile { highlight: Some(ProfileHighlight { from: 1.5, to: 2.5, color: blue, label: String::new() }), ..p.clone() };
    let mut lit = Canvas::new(w, h).unwrap();
    let box_ = Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap();
    draw_profile(&mut lit, box_, &marked, (&samples, &section), false, Rgba::rgb(255, 255, 255), ppp);
    let lit = lit.into_pixmap();
    assert!((x - 6..x + 6).any(|x| (0..h).any(|y| lit.pixel(x, y).is_some_and(|c| c.blue() > 150 && c.red() < 80))), "not highlighted");
    // As wide as the line (1 point, 2 pixels), give or take a pixel of antialiasing.
    let columns = (x - 6..x + 6).filter(|x| (0..h).any(|y| pm.pixel(*x, y).is_some_and(|c| c.red() > 150 && c.green() < 80))).count();
    assert!(columns <= 3, "a dot {columns} pixels wide for a line of 2");
}

/// A profile whose box is too thin to hold its axes and names, drawn as the placeholder, says so;
/// one that fits says nothing (#2863).
#[test]
fn a_profile_too_thin_for_its_axes_says_so() {
    let maps = vec![utm_map(mantiqueira(|_, n| n).unwrap())];
    let (mut l, id) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 0.0));
    let said = |l: &Layout| texts(profiles_notice(&profiles_not_drawn(l, &maps).into_iter().map(|n| (n, 1)).collect(), 1));
    assert!(said(&l).is_empty(), "{:?}", said(&l));
    if let Some(e) = l.element_mut(id) {
        e.h = 6.0;
    }
    let said = said(&l);
    assert!(said.len() == 1 && said[0].contains("not drawn") && said[0].contains("too thin"), "{said:?}");
}

/// A horizontal profile's title too long for the room between its section's names is shortened
/// with an ellipsis, clear of the second name, and the page says it is cut; a title that fits is
/// drawn whole and says nothing (#3316).
#[test]
fn a_horizontal_profiles_long_title_stops_short_of_its_second_name() {
    let title = "Perfil topográfico da Serra da Mantiqueira, do Pico das Agulhas Negras à Pedra da Mina";
    let n = 41;
    let samples = ProfileSamples {
        free: false,
        along: (0..n).map(|i| f64::from(i) * 3.0).collect(),
        metres: (0..n).map(|i| f64::from(i) * 100.0).collect(),
        values: (0..n).map(|i| Some(f64::from(i))).collect(),
        cells: None,
        fills: None,
        unscaled: None,
        ..ProfileSamples::default()
    };
    let section = Section::new("A".into(), SectionLine::Horizontal(CENTER));
    let ppp = 2.0;
    let (w, h) = ((120.0 * ppp) as u32, (120.0 * ppp) as u32);
    let drawn = |title: &str| {
        let p = Profile { title: title.into(), ..Profile::new(1, "A".into(), "DEM".into(), ProfileSide::Bottom) };
        let mut pm = Canvas::new(w, h).unwrap();
        draw_profile(
            &mut pm,
            Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap(),
            &p,
            (&samples, &section),
            false,
            Rgba::rgb(255, 255, 255),
            ppp,
        );
        pm.into_pixmap()
    };
    let (long, none) = (drawn(title), drawn(""));
    // From the second name's start to the end, the head strip is as without a title.
    let k = ppp as f32;
    let second = w as f32 - 2.0 * k - text::measure("A'", PROFILE_NAME_PT * 1.33 * k / 1.33, true);
    let head = (PROFILE_NAME_PT * 1.33 * k * 1.5) as u32;
    for x in (second.floor() as u32).saturating_sub(1)..w {
        for y in 0..head {
            assert_eq!(long.pixel(x, y), none.pixel(x, y), "title ink at {x}, {y}, past the second name at {second}");
        }
    }
    // The title is drawn, shortened, before it.
    let differs = (0..second as u32).any(|x| (0..head).any(|y| long.pixel(x, y) != none.pixel(x, y)));
    assert!(differs, "the shortened title is drawn");
    let fit = profile_title_fit(title, ["A", "A'"], 0.0, w as f32, k).1.expect("some of it fits");
    assert!(fit.ends_with('…') && fit.chars().count() < title.chars().count(), "{fit}");
    // The page says it: cut on a narrow profile, whole on a wide one with a short title.
    let maps = vec![utm_map(mantiqueira(|_, n| n).unwrap())];
    let (mut l, id) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 0.0));
    let info = PageInfo::default();
    if let Some(ElementKind::Profile(p)) = l.element_mut(id).map(|e| &mut e.kind) {
        p.title = "Mantiqueira".into();
    }
    assert!(text_losses(&l, &maps, 96.0, &info).is_empty(), "{:?}", text_losses(&l, &maps, 96.0, &info));
    if let Some(e) = l.element_mut(id) {
        e.w = 40.0;
        if let ElementKind::Profile(p) = &mut e.kind {
            p.title = title.into();
        }
    }
    let losses = text_losses(&l, &maps, 96.0, &info);
    assert!(losses.iter().any(|loss| loss.id == id && loss.below_box && loss.left_out == 0), "{losses:?}");
    let notice = clipped_text_notice(&l, &clipped_text(&l, &maps, 96.0, &info)).expect("said");
    assert!(notice.contains("make the profile longer or its title shorter"), "{notice}");
    // In a transparent ink it draws nothing, and nothing is said cut.
    if let Some(ElementKind::Profile(p)) = l.element_mut(id).map(|e| &mut e.kind) {
        p.color = Some(Rgba::new(0, 0, 0, 0));
    }
    assert!(text_losses(&l, &maps, 96.0, &info).is_empty(), "{:?}", text_losses(&l, &maps, 96.0, &info));
}

/// An exaggeration sets the axis' top, so a `max` kept beside it cuts nothing and isn't said to; and
/// an axis whose span is lost beside its values still runs up (#5194).
#[test]
fn an_exaggerated_profile_is_not_said_cut_at_its_max() {
    let maps = vec![utm_map(mantiqueira(|e, _| e - 500_000.0).unwrap())];
    let (mut l, id) = page(SectionLine::Line([AGULHAS_NEGRAS, PEDRA_DA_MINA]), ProfileSide::Bottom, (0.0, 0.0));
    let set = |l: &mut Layout, exaggeration| {
        let Some(ElementKind::Profile(p)) = l.element_mut(id).map(|e| &mut e.kind) else { panic!("a profile") };
        (p.max, p.exaggeration) = (Some(1.0), exaggeration);
    };
    set(&mut l, None);
    assert!(profiles_not_drawn(&l, &maps).iter().any(|n| n.cut > 0));
    set(&mut l, Some(0.01));
    assert_eq!(profiles_not_drawn(&l, &maps), []);
    let samples = ProfileSamples { free: true, metres: vec![0.0, 1e-3], values: vec![Some(1e15); 2], ..ProfileSamples::default() };
    let (lo, hi, _) = scaled_axis(profile_of(&l, id), (1e15, 1e15), 1e4, &samples, 100.0, 50.0);
    assert!(hi > lo, "{lo} {hi}");
}

/// A profile of a section over the ground is measured as it is drawn, along its box, whatever side
/// is saved for it (#5194).
#[test]
fn a_ground_sections_profile_is_measured_as_drawn_whatever_side_is_saved() {
    let section = Section::new("A".into(), SectionLine::Line([AGULHAS_NEGRAS, PEDRA_DA_MINA]));
    let samples = ProfileSamples {
        free: true,
        along: vec![0.0, 100.0],
        metres: vec![0.0, 20_000.0],
        values: vec![Some(1.0), Some(2.0)],
        ..ProfileSamples::default()
    };
    let strips = |side| {
        let p = Profile { title: "A long title".into(), ..Profile::new(1, "A".into(), "DEM".into(), side) };
        profile_strips(&p, (&samples, &section), 60.0, 1.0, false).2
    };
    assert_eq!(strips(ProfileSide::Right), strips(ProfileSide::Bottom));
}

/// The area under the curve takes each polygon's colour between the places it is crossed, the
/// profile's `fill` elsewhere; labels are written where their part holds them, the others counted.
#[test]
fn the_area_under_the_curve_is_filled_part_by_part() {
    let (red, blue) = (Rgba::rgb(220, 20, 20), Rgba::rgb(20, 20, 220));
    let n = 101;
    let band = |from, to, colour, label: &str| Band { from, to, colour, label: label.into() };
    let samples = ProfileSamples {
        free: false,
        along: (0..n).map(|i| f64::from(i) * 4.0).collect(),
        metres: (0..n).map(|i| f64::from(i) * 100.0).collect(),
        values: (0..n).map(|i| Some(if i < 50 { 100.0 } else { 101.0 })).collect(),
        cells: None,
        fills: Some(Split { bands: vec![band(1000.0, 5000.0, red, "Gneiss"), band(5000.0, 9000.0, blue, "")], ..Split::default() }),
        ..ProfileSamples::default()
    };
    let section = Section::new("A".into(), SectionLine::Horizontal(CENTER));
    let p = Profile {
        fill: Some(Rgba::rgb(20, 200, 20)),
        min: Some(0.0),
        max: Some(120.0),
        guides: false,
        fills: Some(ProfileFills { layer: "Geology".into(), field: None, labels: true }),
        ..Profile::new(1, "A".into(), "DEM".into(), ProfileSide::Bottom)
    };
    let (w, h) = (400, 120);
    let mut pm = Canvas::new(w, h).unwrap();
    draw_profile(
        &mut pm,
        Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap(),
        &p,
        (&samples, &section),
        false,
        Rgba::rgb(255, 255, 255),
        1.0,
    );
    let pm = pm.into_pixmap();
    let at = |x: u32| pm.pixel(x, h - 30).map(|c| (c.red(), c.green(), c.blue())).unwrap();
    for (x, colour) in [(20, (20, 200, 20)), (60, (220, 20, 20)), (198, (220, 20, 20)), (202, (20, 20, 220)), (380, (20, 200, 20))] {
        assert_eq!(at(x), colour, "at {x}");
    }
    let curve = Curve::of(&p, &samples, (400.0, 80.0), 1.0).unwrap();
    let (places, left_out) = curve.labels(&p, &samples, 1.0);
    assert!(places.len() == 1 && places[0].2 == "Gneiss" && places[0].0 > 40.0 && places[0].0 < 200.0 && left_out == 0, "{places:?}");
    // A part narrower than its label has none, and is counted.
    let mut narrow = samples.clone();
    narrow.fills = Some(Split { bands: vec![band(1000.0, 1200.0, red, "Gneiss")], ..Split::default() });
    assert_eq!(curve.labels(&p, &narrow, 1.0), (Vec::new(), 1));
}

#[test]
fn a_labels_ink_follows_the_colour_as_the_page_shows_it() {
    let white = Rgba::rgb(255, 255, 255);
    let black = Rgba::rgb(0, 0, 0);
    let blue = Rgba::rgb(60, 130, 220);
    assert_eq!(label_ink(blue, white), white);
    assert_eq!(label_ink(blue.with_alpha(170), white), INK);
    assert_eq!(label_ink(black.with_alpha(40), white), INK);
    // On a black page, a translucent black fill stays dark so white ink keeps contrast.
    assert_eq!(label_ink(black.with_alpha(40), black), white);
    assert_eq!(label_ink(white.with_alpha(200), black), INK);
}

/// What the notices say.
fn texts(notes: Vec<rustgis_data::loss::Note>) -> Vec<String> {
    notes.into_iter().map(|n| n.text).collect()
}

/// Every kind of notice a profile gives carries its loss code (#6163): what was left out as
/// `dropped.profile`, what was drawn otherwise than given as `approximated.profile`.
#[test]
fn each_profile_notice_carries_its_code() {
    let all = ProfileNote {
        layout: String::new(),
        element: 2,
        name: "Profile".into(),
        why: None,
        cells: 12_000,
        blank: (1, 10),
        cut: 1,
        over: 1,
        unfilled: Some("why".into()),
        unpatterned: true,
        unlabelled: (1, 3),
        missing_field: Some("rock".into()),
        cut_labels: 2,
        cleaned_chars: 4,
        unprojected: 3,
        unscaled: Some("why".into()),
        unticked: 5,
        highlight: Some("why".into()),
    };
    let undrawn = ProfileNote { element: 3, why: Some("why".into()), ..all.clone() };
    let notes: BTreeMap<ProfileNote, usize> = [(all, 1), (undrawn, 1)].into_iter().collect();
    let said: Vec<(String, Option<&str>)> = profiles_notice(&notes, 1).into_iter().map(|n| (n.text, n.loss.map(|c| c.spec().id))).collect();
    let (dropped, approximated) = (Some("dropped.profile"), Some("approximated.profile"));
    let want = [
        ("not drawn", dropped),
        ("fewer than their raster's cells", approximated),
        ("drawn with gaps", dropped),
        ("cut at their axis' given ends", approximated),
        ("cut at the top", approximated),
        ("without their polygons' colours", dropped),
        ("without their patterns", dropped),
        ("labels left out", dropped),
        ("fill field missing", approximated),
        ("cut to 100 characters", approximated),
        ("control characters replaced", approximated),
        ("not at their map's scale", approximated),
        ("section ticks past", dropped),
        ("highlighted stretch", dropped),
        ("skipped polygons", dropped),
    ];
    assert_eq!(said.len(), want.len(), "{said:?}");
    for ((text, code), (words, expected)) in said.iter().zip(want) {
        assert!(text.contains(words) && *code == expected, "{words}: {text} {code:?}");
    }
}

/// Lossy fill notices (`unpatterned`, `unlabelled`, `missing_field`, `cut_labels`, `cleaned_chars`)
/// are reported when present and absent when clean.
#[test]
fn fill_loss_notices_say_each_loss_and_none_when_clean() {
    let clean = ProfileNote {
        layout: String::new(),
        element: 2,
        name: "Profile".into(),
        why: None,
        cells: 0,
        blank: (0, 0),
        cut: 0,
        over: 0,
        unfilled: None,
        unpatterned: false,
        unlabelled: (0, 0),
        missing_field: None,
        cut_labels: 0,
        cleaned_chars: 0,
        unprojected: 0,
        unscaled: None,
        unticked: 0,
        highlight: None,
    };
    let clean_notes: BTreeMap<ProfileNote, usize> = [(clean.clone(), 1)].into_iter().collect();
    assert!(profiles_notice(&clean_notes, 1).is_empty());

    let lossy = ProfileNote {
        unpatterned: true,
        unlabelled: (1, 3),
        missing_field: Some("rock".into()),
        cut_labels: 2,
        cleaned_chars: 4,
        unprojected: 3,
        unscaled: None,
        ..clean
    };
    let lossy_notes: BTreeMap<ProfileNote, usize> = [(lossy, 1)].into_iter().collect();
    let said = texts(profiles_notice(&lossy_notes, 1));
    assert!(said.iter().any(|s| s.contains("without their patterns")), "{said:?}");
    assert!(said.iter().any(|s| s.contains("1 of 3 labels")), "{said:?}");
    assert!(said.iter().any(|s| s.contains("fill field missing") && s.contains("no field 'rock'")), "{said:?}");
    assert!(said.iter().any(|s| s.contains("cut to 100 characters") && s.contains("2 label(s)")), "{said:?}");
    assert!(said.iter().any(|s| s.contains("control characters replaced") && s.contains("4 character(s)")), "{said:?}");
    assert!(said.iter().any(|s| s.contains("could not be converted") && s.contains("3 polygon(s)")), "{said:?}");
}

/// A section's ticks go on the curve where the frame marks them, however few cells its raster has:
/// along 60° N a raster of two columns is read at a few places, whose straight distances are far
/// shorter than the line's (#5194).
#[test]
fn a_curves_ticks_are_the_frames_whatever_the_rasters_cells() {
    let world = grid(Crs::LonLat, (-180.0, 90.0), 180.0, (2, 1), |_, _| 1.0).unwrap();
    let mut map = Map::new("m");
    map.projection = Projection::Custom("EPSG:3857".into());
    map.add_raster("DEM", rustgis_map::RasterLayer::from_path(world, "w.tif"));
    let maps = vec![map];
    let at = Coord::new(0.0, 60.0);
    let (mut l, id) = page(SectionLine::Horizontal(at), ProfileSide::Bottom, (0.0, 0.0));
    let frame = profile_of(&l, id).frame;
    if let Some(ElementKind::MapFrame { center, scale, sections, .. }) = l.element_mut(frame).map(|e| &mut e.kind) {
        (*center, *scale) = (at, 40_000_000.0);
        sections[0].ticks = Some(1000.0);
    }
    let (s, section) = profile_samples(&l, &maps, profile_of(&l, id)).unwrap();
    let ElementKind::MapFrame { center, scale, .. } = &l.element(frame).unwrap().kind else { panic!("a frame") };
    let cam = frame_camera(&maps[0], *center, *scale, 0.0, 0.0);
    let size = (FRAME_MM.2 * PT_PER_MM, FRAME_MM.3 * PT_PER_MM);
    let trace = section_trace(&maps[0], &cam, size, Drawn::Shape(&FrameShape::Rectangle), &section.line).unwrap();
    let (marks, past) = section_ticks(&maps[0], &cam, size, &section, &trace).unwrap();
    assert!(marks.len() > 3 && s.values.len() < 10, "{} marks, {} samples", marks.len(), s.values.len());
    assert_eq!((s.ticks, s.unticked), (marks.iter().map(|((x, _), _)| *x).collect::<Vec<_>>(), past));
}

/// A highlight's label needs room both ways, and a stretch between two samples with a gap at one
/// is said (#5194).
#[test]
fn a_highlight_says_a_label_with_no_height_and_a_gap_between_samples() {
    for (size, horizontal, fits) in
        [((500.0, 20.0), true, true), ((500.0, 3.0), true, false), ((20.0, 500.0), false, true), ((3.0, 500.0), false, false)]
    {
        assert_eq!(highlight_label_fits("Fault", 1.0, size, horizontal), fits, "{size:?}");
    }
    let samples = ProfileSamples {
        metres: (0..5).map(|i| f64::from(i) * 1000.0).collect(),
        values: vec![Some(1.0), None, Some(2.0), Some(3.0), Some(4.0)],
        ..ProfileSamples::default()
    };
    let gap = |from, to| {
        let highlight = Some(ProfileHighlight { from, to, color: Rgba::rgb(0, 0, 0), label: String::new() });
        let p = Profile { highlight, ..Profile::new(1, "A".into(), "DEM".into(), ProfileSide::Bottom) };
        highlight_gap(&p, &samples, (500.0, 100.0), true)
    };
    assert!(gap(1.1, 1.5).is_some_and(|why| why.contains("gap in the data")));
    assert_eq!(gap(2.0, 3.5), None);
}

/// A highlighted stretch is drawn in its colour over its part of the curve, its label over it, and
/// one past the section's end is said (#5194).
#[test]
fn a_highlighted_stretch_is_drawn_between_its_kilometres() {
    let mut maps = vec![utm_map(mantiqueira(|_, n| n - 7_500_000.0).unwrap())];
    let line = SectionLine::Line([Coord::new(-44.8, -22.4), Coord::new(-44.6, -22.4)]);
    let (mut l, id) = page(line, ProfileSide::Bottom, (0.0, 0.0));
    if let Some(e) = l.element_mut(id) {
        (e.x, e.y, e.w, e.h) = (30.0, 155.0, 186.0, 40.0);
    }
    let magenta = |l: &Layout, maps: &mut Vec<Map>| {
        let (page, _) = render_pending(l, maps, 100.0, &PageInfo::default()).unwrap();
        let dots = page.pixels().iter().enumerate().filter(|(_, p)| p.red() > 240 && p.green() < 20 && p.blue() > 240);
        dots.map(|(i, _)| i % page.width() as usize)
            .fold(None, |r: Option<(usize, usize)>, x| Some(r.map_or((x, x), |(a, b)| (a.min(x), b.max(x)))))
    };
    assert_eq!(magenta(&l, &mut maps), None);
    let set = |l: &mut Layout, from: f64, to: f64, label: &str| {
        if let Some(ElementKind::Profile(p)) = l.element_mut(id).map(|e| &mut e.kind) {
            p.highlight = Some(ProfileHighlight { from, to, color: Rgba::rgb(255, 0, 255), label: label.into() });
        }
    };
    set(&mut l, 5.0, 10.0, "");
    let (s, _) = profile_samples(&l, &maps, profile_of(&l, id)).unwrap();
    let total = s.metres.last().copied().unwrap() / 1000.0;
    // Its pixels span the share of the box its kilometres are of the section's.
    let (a, b) = magenta(&l, &mut maps).unwrap();
    let px = |mm: f64| mm / 25.4 * 100.0;
    for (got, km) in [(a, 5.0), (b, 10.0)] {
        let want = px(30.0 + 186.0 * km / total);
        assert!((got as f64 - want).abs() < 5.0, "{got} for {km} km, wanted {want}");
    }
    let said = |l: &Layout, maps: &[Map]| texts(profiles_notice(&profiles_not_drawn(l, maps).into_iter().map(|n| (n, 1)).collect(), 1));
    assert!(said(&l, &maps).is_empty(), "{:?}", said(&l, &maps));
    set(&mut l, 5.0, 100.0, &"wide ".repeat(19));
    let told = said(&l, &maps).join(" ");
    assert!(told.contains("drawn to the section's end"), "{told}");
    if let Some(e) = l.element_mut(id) {
        e.w = 40.0;
    }
    let told = said(&l, &maps).join(" ");
    assert!(told.contains("label doesn't fit"), "{told}");
    set(&mut l, 100.0, 200.0, "");
    let told = said(&l, &maps).join(" ");
    assert!(told.contains("not drawn") && told.contains("past its section's"), "{told}");
    assert_eq!(magenta(&l, &mut maps), None);
}
