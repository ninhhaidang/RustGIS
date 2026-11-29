use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use rustgis_map::Projection;
use rustgis_map::layout::{FRAME_BORDER_COLOR, FRAME_BORDER_WIDTH, INDICATOR_COLOR, INDICATOR_WIDTH, ProfileSide};

use super::*;

/// The Mantiqueira frame of #2863: 186 × 112 mm at 1:200,000 round the Agulhas Negras, in UTM 23S.
const CENTER: Coord = Coord::new(-44.715, -22.412);
const AGULHAS_NEGRAS: Coord = Coord::new(-44.6615, -22.3802);
const PEDRA_DA_MINA: Coord = Coord::new(-44.8429, -22.4282);
const UTM: &str = "EPSG:31983";
const FRAME_MM: (f64, f64, f64, f64) = (30.0, 34.0, 186.0, 112.0);

/// A 30 m grid in UTM 23S over the frame and round it, each cell `z` of its centre's easting and
/// northing.
fn dem(z: impl Fn(f64, f64) -> f64) -> Raster {
    let crs = Crs::from_epsg(31983).unwrap();
    let mid = crs.transformer().unwrap().from_lonlat(CENTER).unwrap();
    let (cols, rows, cell) = (1600usize, 1000usize, 30.0);
    let (x0, y0) = (((mid.x - 24_000.0) / cell).round() * cell, ((mid.y + 15_000.0) / cell).round() * cell);
    let data = (0..rows * cols).map(|i| z(x0 + ((i % cols) as f64 + 0.5) * cell, y0 - ((i / cols) as f64 + 0.5) * cell) as f32).collect();
    let gt = GeoTransform { origin_x: x0, origin_y: y0, pixel_width: cell, pixel_height: -cell };
    Raster::new("dem", cols as u32, rows as u32, vec![data], gt, crs, None, ColorHint::Gray, "Float32").unwrap()
}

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
        sections,
        extent_of: None,
        extent_color: INDICATOR_COLOR,
        extent_width: INDICATOR_WIDTH,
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
        let maps = vec![utm_map(dem(z))];
        let (l, id) = page(line, side, (0.0, 0.0));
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
    let maps = vec![utm_map(dem(|_, n| n))];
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
    let maps = vec![utm_map(dem(|_, n| n))];
    let (l, id) = page(SectionLine::Horizontal(AGULHAS_NEGRAS), ProfileSide::Bottom, (0.0, 0.0));
    let (s, _) = profile_samples(&l, &maps, profile_of(&l, id)).unwrap();
    let map = maps.first().unwrap();
    let cam = frame_camera(map, CENTER, 200_000.0, 0.0, 0.0);
    let (fw, fh) = (FRAME_MM.2 * PT_PER_MM, FRAME_MM.3 * PT_PER_MM);
    let (_, y) = cam.try_to_screen(map.to_map(AGULHAS_NEGRAS).unwrap(), fw, fh).unwrap();
    let ll = |x: f64| map.to_lonlat(cam.try_to_map(x, y, fw, fh).unwrap()).unwrap();
    let (a, b) = (ll(0.0), ll(fw));
    let r = &map.layers.first().unwrap().raster.as_ref().unwrap().data.clone().unwrap();
    let chord = (0..=100).map(|i| {
        let t = f64::from(i) / 100.0;
        r.bilinear(0, Coord::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)).unwrap()
    });
    let along = s.values.first().copied().flatten().unwrap();
    let off = chord.map(|v| (v - along).abs()).fold(0.0, f64::max);
    assert!(off > 1.0, "the chord strays {off} m");
    assert!(s.values.iter().flatten().all(|v| (v - along).abs() < 0.05));
}

/// What keeps a profile from being drawn is said, one notice with each profile and why: a tilted
/// frame, a section line running the other way, a band the raster hasn't, a raster read in place, a
/// section line that isn't there, and no data along the line. A drawable one says nothing.
#[test]
fn a_profile_not_drawn_says_why() {
    let notes = |l: &Layout, maps: &[Map]| {
        let n = profiles_not_drawn(l, maps);
        profiles_notice(&n.into_iter().map(|n| (n, 1)).collect(), 1)
    };
    let maps = vec![utm_map(dem(|_, n| n))];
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
    let mut in_place = utm_map(dem(|_, n| n));
    if let Some(r) = in_place.layers.first_mut().and_then(|l| l.raster.as_mut()) {
        r.in_place = true;
    }
    assert!(notes(&l, &[in_place]).join("").contains("is read in place, a part at a time, not held whole"));
    let empty = vec![utm_map(dem(|_, _| f64::NAN))];
    assert!(notes(&l, &empty).join("").contains("has no data along section line 'A'"));
    // Drawn, it draws its placeholder otherwise.
    let mut maps = maps;
    assert!(render(&tilted, &mut maps, 96.0, &PageInfo::default()).is_ok());
}

/// A gap of no data along the line leaves a gap in the samples, which breaks the curve: two runs,
/// each drawn.
#[test]
fn a_gap_in_the_data_is_a_gap_in_the_samples() {
    let mid = Crs::from_epsg(31983).unwrap().transformer().unwrap().from_lonlat(CENTER).unwrap().x;
    let maps = vec![utm_map(dem(move |e, _| if (e - mid).abs() < 2_000.0 { f64::NAN } else { 100.0 }))];
    let (l, id) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 0.0));
    let (s, _) = profile_samples(&l, &maps, profile_of(&l, id)).unwrap();
    let runs = s.values.windows(2).filter(|w| w[0].is_some() != w[1].is_some()).count();
    assert_eq!(runs, 2, "a gap in the middle");
}

/// A band of 0 is no band: refused, not read as the first (#2863).
#[test]
fn a_band_of_0_is_refused() {
    let maps = vec![utm_map(dem(|_, n| n))];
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
    let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 1.0, pixel_height: -1.0 };
    let world = Raster::new("w", 360, 180, vec![vec![1.0; 360 * 180]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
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
    let gt = GeoTransform { origin_x: 179.0, origin_y: -16.0, pixel_width: 0.05, pixel_height: -0.05 };
    let fiji = Raster::new("f", 40, 40, vec![vec![1.0; 40 * 40]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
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
    let gap = vec![utm_map(dem(move |e, _| if (e - mid).abs() < 2_000.0 { f64::NAN } else { 100.0 }))];
    let (l, id) = page(SectionLine::Horizontal(CENTER), ProfileSide::Bottom, (0.0, 0.0));
    let said = |maps: &[Map]| profiles_notice(&profiles_not_drawn(&l, maps).into_iter().map(|n| (n, 1)).collect(), 1);
    let (s, _) = profile_samples(&l, &gap, profile_of(&l, id)).unwrap();
    let blank = s.values.iter().filter(|v| v.is_none()).count();
    assert!(blank > 100, "{blank} of {}", s.values.len());
    let want = format!("1 profile(s) drawn with gaps, where the line has no data: 'Profile' ({id}), {blank} of {} samples", s.values.len());
    assert_eq!(said(&gap), vec![want]);
    // A line read whole says nothing.
    assert!(said(&[utm_map(dem(|_, _| 100.0))]).is_empty());
}

/// Over several pages, a profile read thinned or with gaps says on how many of them, as one not
/// drawn does; on one page it says nothing of pages (#2863).
#[test]
fn a_thinned_or_gapped_profile_says_on_how_many_pages() {
    let note = |cells, blank| ProfileNote { layout: String::new(), element: 2, name: "Profile".into(), why: None, cells, blank };
    let notes: BTreeMap<ProfileNote, usize> = [(note(12_000, (0, 10_000)), 2), (note(0, (133, 1242)), 1)].into_iter().collect();
    assert_eq!(
        profiles_notice(&notes, 3),
        [
            format!(
                "1 profile(s) read at {MAX_PROFILE_SAMPLES} samples, fewer than their raster's cells along the line: 'Profile' (2), across 12000 cells on 2 of 3 pages"
            ),
            "1 profile(s) drawn with gaps, where the line has no data: 'Profile' (2), 133 of 1242 samples on 1 of 3 pages".to_string(),
        ]
    );
    let one: BTreeMap<ProfileNote, usize> = [(note(0, (133, 1242)), 1)].into_iter().collect();
    assert_eq!(profiles_notice(&one, 1), ["1 profile(s) drawn with gaps, where the line has no data: 'Profile' (2), 133 of 1242 samples"]);
}
