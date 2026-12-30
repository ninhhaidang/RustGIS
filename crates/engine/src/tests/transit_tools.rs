use crate::Session;
use rustgis_analysis::control;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
use rustgis_geom::Coord;
use serde_json::Value as Json;
use serde_json::json;

/// A folder with a small extract and feed, removed with it. The extract is a street grid 1 km
/// a side around 35° N, 90° W; one route crosses it every ten minutes.
pub(super) struct Files(std::path::PathBuf);
impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
impl Files {
    pub(super) fn new(name: &str) -> Files {
        let dir = std::env::temp_dir().join(format!("rustgis-transit-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("town.osm.pbf"), town()).unwrap();
        let mut times = String::from("trip_id,arrival_time,departure_time,stop_id,stop_sequence\n");
        let mut trips = String::from("route_id,service_id,trip_id\n");
        for k in 0..18 {
            trips += &format!("R,W,t{k}\n");
            let (h, m) = (7 + k / 6, k % 6 * 10);
            times += &format!("t{k},{h}:{m:02}:00,{h}:{m:02}:00,A,1\nt{k},{h}:{:02}:00,{h}:{:02}:00,B,2\n", m + 4, m + 4);
        }
        let tables: Vec<(String, Vec<u8>)> = [
                ("agency.txt", "agency_name,agency_timezone\nTown,America/Chicago\n"),
                ("stops.txt", "stop_id,stop_name,stop_lat,stop_lon\nA,West,35.0,-90.0\nB,East,35.0,-89.96\n"),
                ("routes.txt", "route_id,route_short_name,route_type\nR,1,3\n"),
                ("calendar.txt", "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date\nW,1,1,1,1,1,0,0,20250201,20250331\n"),
                ("trips.txt", &trips),
                ("stop_times.txt", &times),
            ]
            .map(|(n, t)| (n.to_string(), t.as_bytes().to_vec()))
            .into();
        std::fs::write(dir.join("feed.zip"), rustgis_data::zip::write(&tables).unwrap()).unwrap();
        Files(dir)
    }
    pub(super) fn path(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
    pub(super) fn params(&self, more: Json) -> Json {
        let mut p = json!({"streets": self.path("town.osm.pbf"), "timetable": self.path("feed.zip"), "date": "2025-02-18"});
        for (k, v) in more.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    }
}

fn varint(mut v: u64, out: &mut Vec<u8>) {
    while v > 127 {
        out.push(v as u8 | 128);
        v >>= 7;
    }
    out.push(v as u8);
}
fn field(n: u64, b: &[u8], out: &mut Vec<u8>) {
    varint(n << 3 | 2, out);
    varint(b.len() as u64, out);
    out.extend_from_slice(b);
}
fn deltas(v: &[i64]) -> Vec<u8> {
    let (mut out, mut last) = (Vec::new(), 0);
    for &x in v {
        let d = x - last;
        varint(((d << 1) ^ (d >> 63)) as u64, &mut out);
        last = x;
    }
    out
}

/// Five streets each way, about 910 by 1,110 m apart, the first one-way for vehicles.
fn town() -> Vec<u8> {
    town_with(false)
}

/// [`town`], with a private drive across its first block when asked.
fn town_with(drive: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut blob = |kind: &str, data: &[u8]| {
        let (mut b, mut h) = (Vec::new(), Vec::new());
        field(1, data, &mut b);
        field(1, kind.as_bytes(), &mut h);
        varint(3 << 3, &mut h);
        varint(b.len() as u64, &mut h);
        out.extend_from_slice(&(h.len() as u32).to_be_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(&b);
    };
    let mut header = Vec::new();
    field(4, b"OsmSchema-V0.6", &mut header);
    field(4, b"DenseNodes", &mut header);
    blob("OSMHeader", &header);
    let nodes: Vec<(i64, i64, i64)> = (0..25).map(|i| (i + 1, -900_000_000 + i % 5 * 100_000, 350_000_000 + i / 5 * 100_000)).collect();
    let column = |f: fn(&(i64, i64, i64)) -> i64| deltas(&nodes.iter().map(f).collect::<Vec<_>>());
    let mut dense = Vec::new();
    field(1, &column(|n| n.0), &mut dense);
    field(8, &column(|n| n.2), &mut dense);
    field(9, &column(|n| n.1), &mut dense);
    let mut table = Vec::new();
    for s in ["", "highway", "residential", "oneway", "yes", "access", "private"] {
        field(1, s.as_bytes(), &mut table);
    }
    let (mut group, mut ways) = (Vec::new(), Vec::new());
    field(2, &dense, &mut group);
    for k in 0..10 + i64::from(drive) {
        let refs: Vec<i64> = if k == 10 { vec![1, 7] } else { (0..5).map(|j| if k < 5 { k * 5 + j + 1 } else { j * 5 + k - 4 }).collect() };
        let mut w = Vec::new();
        varint(1 << 3, &mut w);
        varint(100 + k as u64, &mut w);
        let (keys, values): (&[u8], &[u8]) = match k {
            0 => (&[1, 3], &[2, 4]),
            10 => (&[1, 5], &[2, 6]),
            _ => (&[1], &[2]),
        };
        field(2, keys, &mut w);
        field(3, values, &mut w);
        field(8, &deltas(&refs), &mut w);
        field(3, &w, &mut ways);
    }
    for g in [group, ways] {
        let mut block = Vec::new();
        field(1, &table, &mut block);
        field(2, &g, &mut block);
        blob("OSMData", &block);
    }
    out
}

pub(super) fn points(name: &str, at: &[(f64, f64)]) -> Dataset {
    let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("jobs", FieldType::Integer)]);
    for (i, &(x, y)) in at.iter().enumerate() {
        ds.push(Some(Geometry::Point(Coord::new(x, y))), vec![Value::Int(10 * (i as i64 + 1))]);
    }
    ds
}

pub(super) fn session(layers: Vec<Dataset>) -> Session {
    let mut s = Session::new(crate::Project::default());
    for ds in layers {
        s.map_mut().add_dataset(ds);
    }
    s
}

fn made(s: &Session, name: &str) -> Dataset {
    let layer = s.map().layers.iter().find(|l| l.name == name).unwrap_or_else(|| panic!("no layer '{name}'"));
    layer.dataset.clone()
}

#[test]
fn streets_from_an_extract_are_routed_by_the_network_tools() {
    let files = Files::new("streets");
    let mut s = session(vec![points("ends", &[(-90.0, 35.0), (-89.96, 35.0)])]);
    let run = |s: &mut Session, tool: &str, params: Json| s.run("gp.run", &json!({"tool": tool, "params": params}));
    run(&mut s, "streetsFromOsm", json!({"streets": files.path("town.osm.pbf"), "mode": "Driving", "output": "roads"})).unwrap();
    let roads = made(&s, "roads");
    assert_eq!(roads.features.len(), 10);
    let one = roads.field_index("oneway").unwrap();
    assert_eq!((0..10).filter(|r| roads.value(*r, one).as_f64() == Some(1.0)).count(), 1);
    run(
            &mut s,
            "serviceArea",
            json!({"network": "roads", "point": "-90.0, 35.0", "breaks": "2, 4", "units": "Minutes", "speedField": "speed_kmh", "onewayField": "oneway", "outputType": "Polygons", "output": "drive"}),
        )
        .unwrap();
    let areas = made(&s, "drive");
    assert_eq!((areas.features.len(), areas.geometry_type), (2, GeometryType::Polygon));
    assert!(run(&mut s, "streetsFromOsm", json!({"streets": files.path("none.osm.pbf")})).is_err());
    assert!(run(&mut s, "streetsFromOsm", json!({"streets": files.path("feed.zip")})).is_err());
}

#[test]
fn private_ways_left_out_of_the_streets_are_counted() {
    let files = Files::new("private");
    std::fs::write(files.path("drive.osm.pbf"), town_with(true)).unwrap();
    for (extract, dropped) in [("town.osm.pbf", None), ("drive.osm.pbf", Some("1 way(s) with private access"))] {
        let mut s = session(Vec::new());
        let params = json!({"streets": files.path(extract), "mode": "Driving", "output": "roads"});
        s.run("gp.run", &json!({"tool": "streetsFromOsm", "params": params})).unwrap();
        assert_eq!(made(&s, "roads").features.len(), 10, "{extract}");
        let said: Vec<_> = s.notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature)).collect();
        assert_eq!(said.len(), usize::from(dropped.is_some()), "{extract}");
        assert!(dropped.is_none_or(|d| said[0].text.contains(d)), "{extract}");
    }
}

#[test]
fn an_empty_layer_of_places_gives_an_empty_result() {
    let files = Files::new("empty");
    let mut s = session(vec![points("homes", &[(-90.0, 35.0)]), points("none", &[]), points("far", &[(0.0, 0.0)])]);
    let run = |s: &mut Session, tool: &str, params: Json| s.run("gp.run", &json!({"tool": tool, "params": files.params(params)}));
    for (origins, destinations) in [("none", "homes"), ("homes", "none"), ("none", "none")] {
        run(&mut s, "transitTravelTimes", json!({"origins": origins, "destinations": destinations})).unwrap();
        assert!(s.project.tables.last().unwrap().dataset.features.is_empty(), "{origins} to {destinations}");
    }
    run(&mut s, "transitAccess", json!({"origins": "none", "destinations": "homes", "output": "empty"})).unwrap();
    assert!(made(&s, "empty").features.is_empty());
    // Places that are all too far away are still a mistake.
    assert!(run(&mut s, "transitTravelTimes", json!({"origins": "far", "destinations": "homes"})).unwrap_err().contains("near a street"));
}

#[test]
fn transit_tools_ride_the_timetable() {
    for id in ["streetsFromOsm", "transitTravelTimes", "transitIsochrone", "transitAccess"] {
        assert!(!rustgis_analysis::is_external(rustgis_analysis::tool(id).unwrap()));
    }
    let files = Files::new("ride");
    let mut homes = points("homes", &[(-90.0, 35.0), (-89.96, 35.04)]);
    for (i, (z, m)) in [(-2.0, 10.0), (0.0, 5.0)].into_iter().enumerate() {
        let g = homes.features.geometry(i).unwrap().into_owned();
        let zm = rustgis_data::Zm::new(Some(vec![z]), Some(vec![m])).unwrap();
        let shape = rustgis_data::Shape::with_zm(g, zm).unwrap();
        homes.features.set_shape(i, Some(shape), &mut rustgis_data::ZmDrops::default());
    }
    let mut s = session(vec![homes, points("work", &[(-89.96, 35.0), (-90.0, 35.02)])]);
    let run = |s: &mut Session, tool: &str, params: Json| s.run("gp.run", &json!({"tool": tool, "params": params}));
    run(
        &mut s,
        "transitTravelTimes",
        files.params(json!({"origins": "homes", "destinations": "work", "time": "08:06", "output": "times"})),
    )
    .unwrap();
    let table = s.project.tables.iter().find(|t| t.dataset.name == "times").expect("a table").dataset.clone();
    // Four minutes' wait and four aboard; on foot the 3.6 km take 45.
    assert_eq!(table.value(0, 2).as_f64(), Some(8.0));
    assert_eq!(table.features.len(), 4);
    run(&mut s, "transitIsochrone", files.params(json!({"point": "-90.0, 35.0", "minutes": "10, 20", "output": "reach"}))).unwrap();
    assert_eq!(made(&s, "reach").features.len(), 2);
    run(
        &mut s,
        "transitAccess",
        files.params(
            json!({"origins": "homes", "destinations": "work", "weightField": "jobs", "time": "08:06", "minutes": 10, "output": "count"}),
        ),
    )
    .unwrap();
    let count = made(&s, "count");
    for (i, (z, m)) in [(-2.0, 10.0), (0.0, 5.0)].into_iter().enumerate() {
        let zm = count.features.zm(i).unwrap();
        assert_eq!(zm.z().unwrap(), [z]);
        assert_eq!(zm.m().unwrap(), [m]);
    }
    assert_eq!((count.value(0, 1).as_f64(), count.value(1, 1).as_f64()), (Some(10.0), Some(0.0)));
    // Jobs from the Census Bureau's files.
    std::fs::write(files.path("wac.csv"), "w_geocode,C000\n471570001001000,12\n471570001001001,5\n").unwrap();
    std::fs::write(files.path("xwalk.csv"), "tabblk2020,blklatdd,blklondd\n471570001001000,35.0,-89.96\n471570001001001,35.03,-90.0\n")
        .unwrap();
    let lodes = json!({"origins": "homes", "workplaces": files.path("wac.csv"), "crosswalk": files.path("xwalk.csv"), "time": "08:06", "minutes": 10, "output": "jobs"});
    run(&mut s, "transitAccess", files.params(lodes.clone())).unwrap();
    assert_eq!(made(&s, "jobs").value(0, 1).as_f64(), Some(12.0));
    let excluded = |s: &Session| {
        s.notices
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature) && n.text.contains("LODES"))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    assert!(excluded(&s).is_empty());
    std::fs::write(files.path("wac.csv"), "w_geocode,C000\n471570001001000,12\n471570001001002,7\n").unwrap();
    std::fs::write(files.path("xwalk.csv"), "tabblk2020,blklatdd,blklondd\n471570001001000,35.0,-89.96\n471570001001002,36,-90.0\n")
        .unwrap();
    let mut mixed = lodes;
    mixed["output"] = json!("mixed");
    run(&mut s, "transitAccess", files.params(mixed)).unwrap();
    assert_eq!(made(&s, "mixed").value(0, 1).as_f64(), Some(12.0));
    let losses = excluded(&s);
    assert_eq!(losses.len(), 1);
    assert!(losses[0].contains("7 jobs") && losses[0].contains("1 block"));

    for (tool, bad) in [
        ("transitIsochrone", json!({"point": "-90.0, 35.0", "date": "2025-06-01"})),
        ("transitIsochrone", json!({"point": "-90.0, 35.0", "date": "soon"})),
        ("transitIsochrone", json!({"point": "-90.0"})),
        ("transitIsochrone", json!({"point": "0, 0"})),
        ("transitIsochrone", json!({"point": "-90.0, 35.0", "minutes": "0"})),
        ("transitIsochrone", json!({"point": "-90.0, 35.0", "time": "25:00"})),
        ("transitIsochrone", json!({"point": "-90.0, 35.0", "walkSpeed": 0})),
        ("transitTravelTimes", json!({"origins": "homes", "destinations": "nowhere"})),
        ("transitTravelTimes", json!({"origins": "homes", "destinations": "work", "window": 1.5})),
        ("transitAccess", json!({"origins": "homes"})),
    ] {
        assert!(run(&mut s, tool, files.params(bad.clone())).is_err(), "{tool} {bad}");
    }
}

#[test]
fn replacing_a_timetable_with_the_same_length_and_timestamp_reads_the_replacement() {
    let files = Files::new("replacement");
    let mut s = session(Vec::new());
    let run = |s: &mut Session| s.run("gp.run", &json!({"tool":"transitIsochrone","params":files.params(json!({"point":"-90.0, 35.0"}))}));
    run(&mut s).unwrap();
    let path = files.path("feed.zip");
    let before = std::fs::metadata(&path).unwrap();
    let replacement = std::fs::File::create(&path).unwrap();
    replacement.set_len(before.len()).unwrap();
    replacement.set_modified(before.modified().unwrap()).unwrap();
    drop(replacement);
    assert!(run(&mut s).is_err_and(|e| e.contains("GTFS")), "the previous network must not be reused");
}

#[test]
fn a_run_can_be_cancelled() {
    let files = Files::new("cancel");
    let mut s = session(Vec::new());
    // Stopped at its first looks, while it reads, builds and searches.
    for look in 1..20 {
        let run = crate::cmd::gp::tool_start(&mut s, "transitIsochrone", &files.params(json!({"point": "-90.0, 35.0"}))).unwrap();
        let control = control::Control::cancelled_at_look(look);
        let done = run.run(&control);
        assert!(control.is_cancelled(), "look {look} was never made");
        assert!(done.result.is_err_and(|e| e.contains("cancelled")), "look {look}");
    }
}

#[test]
fn picked_transit_files_are_scoped_to_the_run() {
    let fixture = Files::new("picked");
    use crate::cmd::gp::{self, worker};
    let feed = std::fs::read(fixture.path("feed.zip")).unwrap();
    let open = |key: &str, name: &str| -> Option<(u64, Box<dyn rustgis_analysis::FileReader>)> {
        match (key, name) {
            ("streets", "town.osm.pbf") => Some((1, Box::new(std::io::Cursor::new(town())))),
            ("timetable", "feed.zip") => Some((2, Box::new(std::io::Cursor::new(feed.clone())))),
            _ => None,
        }
    };
    let mut s = session(vec![points("homes", &[(-90.0, 35.0)]), points("work", &[(-89.96, 35.0)])]);
    let run = |s: &mut Session, tool: &str, mut params: Json| {
        params["streets"] = json!("town.osm.pbf");
        if tool != "streetsFromOsm" {
            params["timetable"] = json!("feed.zip");
            params["date"] = json!("2025-02-18");
            params["time"] = json!("08:06");
        }
        let (id, packet) = worker::start(s, tool, &params).unwrap();
        let bytes = worker::execute(&packet, open).unwrap();
        gp::plugin_complete(s, id, worker::decode(&bytes)).unwrap();
        s.finish_gp(id).unwrap();
    };
    run(&mut s, "streetsFromOsm", json!({"mode":"Driving","output":"roads"}));
    assert_eq!(made(&s, "roads").features.len(), 10);
    run(&mut s, "transitIsochrone", json!({"point":"-90.0, 35.0","minutes":"10, 20","output":"reach"}));
    assert_eq!(made(&s, "reach").features.len(), 2);
    run(&mut s, "transitAccess", json!({"origins":"homes","destinations":"work","weightField":"jobs","minutes":10,"output":"count"}));
    assert_eq!(made(&s, "count").value(0, 1).as_f64(), Some(10.0));
    run(&mut s, "transitTravelTimes", json!({"origins":"homes","destinations":"work","output":"times"}));
    assert_eq!(s.project.tables.last().unwrap().dataset.value(0, 2).as_f64(), Some(8.0));
    let params = &s.project.gp_history.last().unwrap().params;
    assert_eq!(params["timetable"], "feed.zip");
    assert_eq!(params["streets"], "town.osm.pbf");
    let replay = json!({"tool":"transitTravelTimes","params":params});
    assert!(s.run("gp.run", &replay).is_err());
    // Replacing a selected file with a namesake must invalidate the old network.
    let (id, packet) = worker::start(&mut s, "transitTravelTimes", &replay["params"]).unwrap();
    assert!(
        worker::execute(&packet, |key, name| if key == "timetable" {
            Some((3, Box::new(std::io::Cursor::new(vec![0]))))
        } else {
            open(key, name)
        })
        .is_err()
    );
    gp::plugin_abandon(&mut s, id);
    assert!(!gp::plugin_waiting(&s, id));
    assert!(worker::decode(b"broken").is_err());
}
