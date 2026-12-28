use super::super::tests as pbf;
use super::*;

/// A `.osm.pbf` of these nodes (id, longitude, latitude) and tagged ways, `per_block` of each to a
/// block.
pub(crate) fn file(nodes: &[(i64, f64, f64)], ways: &[(i64, &[i64], &[(&str, &str)])], per_block: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut header = Vec::new();
    pbf::field_bytes(4, b"OsmSchema-V0.6", &mut header);
    pbf::field_bytes(4, b"DenseNodes", &mut header);
    pbf::blob("OSMHeader", &header, false, &mut out);
    let mut write = |strings: &[String], group: &[u8]| {
        let mut table = Vec::new();
        pbf::field_bytes(1, b"", &mut table);
        for s in strings {
            pbf::field_bytes(1, s.as_bytes(), &mut table);
        }
        let mut block = Vec::new();
        pbf::field_bytes(1, &table, &mut block);
        pbf::field_bytes(2, group, &mut block);
        pbf::blob("OSMData", &block, true, &mut out);
    };
    for part in nodes.chunks(per_block) {
        let fixed = |v: f64| (v * 1e7).round() as i64;
        let mut dense = Vec::new();
        pbf::field_bytes(1, &pbf::delta(&part.iter().map(|n| n.0).collect::<Vec<_>>()), &mut dense);
        pbf::field_bytes(8, &pbf::delta(&part.iter().map(|n| fixed(n.2)).collect::<Vec<_>>()), &mut dense);
        pbf::field_bytes(9, &pbf::delta(&part.iter().map(|n| fixed(n.1)).collect::<Vec<_>>()), &mut dense);
        let mut group = Vec::new();
        pbf::field_bytes(2, &dense, &mut group);
        write(&[], &group);
    }
    for part in ways.chunks(per_block) {
        let mut strings: Vec<String> = Vec::new();
        let mut group = Vec::new();
        for (id, refs, tags) in part {
            let mut index = |s: &str| match strings.iter().position(|t| t == s) {
                Some(i) => i as u64 + 1,
                None => {
                    strings.push(s.to_string());
                    strings.len() as u64
                }
            };
            let (keys, vals): (Vec<u64>, Vec<u64>) = tags.iter().map(|(k, v)| (index(k), index(v))).unzip();
            let mut way = Vec::new();
            pbf::field_varint(1, *id as u64, &mut way);
            pbf::field_bytes(2, &pbf::packed_of(&keys), &mut way);
            pbf::field_bytes(3, &pbf::packed_of(&vals), &mut way);
            pbf::field_bytes(8, &pbf::delta(refs), &mut way);
            pbf::field_bytes(3, &way, &mut group);
        }
        write(&strings, &group);
    }
    out
}

const NODES: &[(i64, f64, f64)] = &[
    (1, -90.0, 35.0),
    (2, -89.99, 35.0),
    (3, -89.98, 35.0),
    (5, -89.99, 35.01),
    (6, -89.99, 35.02),
    (900, -88.0, 35.0),
    (901, -88.0, 35.1),
];

fn read(bytes: &[u8], modes: u8, within: Option<Extent>) -> Result<Streets> {
    read_streets(&mut std::io::Cursor::new(bytes), modes, within)
}

fn one(tags: &[(&str, &str)]) -> Option<(u8, u8)> {
    let r = rules(|key| tags.iter().find(|(k, _)| *k == key).map(|(_, v)| *v))?;
    Some((r.forward & !r.private, r.backward & !r.private))
}

#[test]
fn reads_only_the_streets_and_where_they_meet() {
    let ways: &[(i64, &[i64], &[(&str, &str)])] = &[
        (10, &[1, 2, 3], &[("highway", "residential"), ("name", "Union"), ("oneway", "yes"), ("maxspeed", "30 mph")]),
        (11, &[2, 5, 6], &[("highway", "footway")]),
        (12, &[1, 3], &[("building", "yes")]),
        (13, &[1, 6], &[("highway", "motorway")]),
        (14, &[1, 6], &[("highway", "proposed")]),
    ];
    for per_block in [1, 2, 100] {
        let bytes = file(NODES, ways, per_block);
        let s = read(&bytes, WALK, None).unwrap();
        assert_eq!(s.ways.iter().map(|w| w.id).collect::<Vec<_>>(), [10, 11]);
        let [union, path] = s.ways.as_slice() else { panic!("two ways") };
        assert_eq!((s.class(union), s.name(union)), ("residential", Some("Union")));
        assert_eq!((union.forward, union.backward), (WALK, WALK), "one-way is for vehicles");
        assert_eq!(s.name(path), None);
        assert_eq!(s.skipped.closed_ways, 2);
        assert_eq!(s.nodes.len(), 5, "only the vertices of kept ways are held");
        let junctions: Vec<bool> = s.refs(union).iter().map(|&n| s.is_junction(n)).collect();
        assert_eq!(junctions, [true, true, true]);
        let junctions: Vec<bool> = s.refs(path).iter().map(|&n| s.is_junction(n)).collect();
        assert_eq!(junctions, [true, false, true]);
        assert_eq!(s.place(s.refs(path)[1]).unwrap(), Coord::new(-899_900_000.0 * 1e-7, 350_100_000.0 * 1e-7));

        let s = read(&bytes, DRIVE, None).unwrap();
        assert_eq!(s.ways.iter().map(|w| (w.id, w.forward, w.backward)).collect::<Vec<_>>(), [(10, DRIVE, 0), (13, DRIVE, 0)]);
        assert!((s.ways[0].drive_kmh - 48.28).abs() < 0.01 && s.ways[0].speed_tagged);
    }
}

#[test]
fn nodes_and_ways_at_hand_read_as_a_files() {
    let ways: &[(i64, &[i64], &[(&str, &str)])] = &[(10, &[1, 2, 3], &[("highway", "path")]), (11, &[2, 5, 77], &[("highway", "steps")])];
    let nodes: Vec<(i64, Coord)> = NODES.iter().map(|n| (n.0, Coord::new(n.1, n.2))).collect();
    let a = streets_of(&nodes, ways, WALK).unwrap();
    let b = read(&file(NODES, ways, 3), WALK, None).unwrap();
    assert_eq!((&a.nodes, &a.refs, &a.ways, a.skipped), (&b.nodes, &b.refs, &b.ways, b.skipped));
    assert_eq!(a.skipped.missing_nodes, 1);
}

#[test]
fn ways_cut_at_the_extracts_edge_are_counted() {
    let ways: &[(i64, &[i64], &[(&str, &str)])] = &[(10, &[1, 2, 77], &[("highway", "path")]), (11, &[3, 78], &[("highway", "path")])];
    let s = read(&file(NODES, ways, 10), WALK, None).unwrap();
    assert_eq!(s.ways.len(), 1);
    assert_eq!((s.skipped.missing_nodes, s.skipped.short_ways), (2, 1));
    let clean = read(&file(NODES, &[(10, &[1, 2], &[("highway", "path")])], 10), WALK, None).unwrap();
    assert_eq!(clean.skipped, StreetsSkipped::default());
}

#[test]
fn a_box_keeps_the_ways_that_enter_it_whole() {
    let ways: &[(i64, &[i64], &[(&str, &str)])] = &[(10, &[1, 2, 3], &[("highway", "path")]), (11, &[900, 901], &[("highway", "path")])];
    let bytes = file(NODES, ways, 2);
    let s = read(&bytes, WALK, Some(Extent::new(-90.01, 34.99, -89.995, 35.005))).unwrap();
    assert_eq!(s.ways.len(), 1);
    assert_eq!(s.refs(&s.ways[0]).len(), 3);
    assert!(read(&bytes, WALK, Some(Extent::new(1.0, 1.0, 0.0, 0.0))).is_err());
}

#[test]
fn access_tags_open_and_close_ways() {
    let all = WALK | BIKE | DRIVE;
    assert_eq!(one(&[("highway", "residential")]), Some((all, all)));
    assert_eq!(one(&[("highway", "residential"), ("foot", "no")]), Some((BIKE | DRIVE, BIKE | DRIVE)));
    assert_eq!(one(&[("highway", "service"), ("access", "private")]), Some((0, 0)));
    assert_eq!(one(&[("highway", "service"), ("access", "private"), ("foot", "yes")]), Some((WALK, WALK)));
    assert_eq!(one(&[("highway", "motorway")]), Some((DRIVE, 0)));
    assert_eq!(one(&[("highway", "motorway_link")]), Some((DRIVE, DRIVE)));
    assert_eq!(one(&[("highway", "footway"), ("access", "yes")]), Some((WALK, WALK)));
    assert_eq!(one(&[("highway", "footway"), ("bicycle", "designated")]), Some((WALK | BIKE, WALK | BIKE)));
    assert_eq!(one(&[("highway", "pedestrian"), ("motorcar", "yes")]), Some((WALK | DRIVE, WALK | DRIVE)));
    assert_eq!(one(&[("highway", "construction"), ("foot", "yes")]), Some((0, 0)));
    assert_eq!(one(&[("highway", "tertiary"), ("oneway", "-1")]), Some((WALK, all)));
    assert_eq!(one(&[("highway", "tertiary"), ("junction", "roundabout")]), Some((all, WALK)));
    assert_eq!(one(&[("highway", "residential"), ("oneway", "yes"), ("cycleway", "opposite_lane")]), Some((all, WALK | BIKE)));
    assert_eq!(one(&[("highway", "footway"), ("oneway:foot", "yes")]), Some((WALK, 0)));
    assert_eq!(one(&[("railway", "platform")]), Some((WALK, WALK)));
    assert_eq!(one(&[("building", "yes")]), None);
    let drive = |tags: &'static [(&str, &str)]| {
        let r = rules(|key| tags.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)).unwrap();
        (r.forward, r.private)
    };
    assert_eq!(drive(&[("highway", "service"), ("access", "private")]), (all, all), "open to those who start or end there");
    assert_eq!(drive(&[("highway", "residential"), ("motor_vehicle", "destination")]), (all, DRIVE));
    assert_eq!(drive(&[("highway", "service"), ("access", "customers")]), (all, all));
    assert_eq!(drive(&[("highway", "pedestrian"), ("motor_vehicle", "delivery")]), (WALK | DRIVE, DRIVE));
    let ped_delivery = rules(|key| match key {
        "highway" => Some("pedestrian"),
        "motor_vehicle" => Some("delivery"),
        _ => None,
    })
    .unwrap();
    assert_eq!(ped_delivery.drive_kmh, 16.0);
    assert_eq!(drive(&[("highway", "service"), ("access", "no")]), (0, 0));
}

#[test]
fn speeds_are_read_with_their_units() {
    assert_eq!(read_speed("50"), Some(50.0));
    assert!((read_speed("35 mph").unwrap() - 56.327).abs() < 0.001);
    assert_eq!(read_speed("signals"), None);
    assert_eq!(read_speed(""), None);
    assert_eq!(read_speed("-5"), None);
    let ways: &[(i64, &[i64], &[(&str, &str)])] = &[(10, &[1, 2], &[("highway", "primary"), ("maxspeed", "signals")])];
    let s = read(&file(NODES, ways, 10), DRIVE, None).unwrap();
    assert_eq!((s.skipped.unread_speeds, s.ways[0].speed_tagged), (1, false));
}

#[test]
fn crossings_with_signals_are_known() {
    // The sample file's dense node 1 has tags; here a block whose second node is a signalled crossing.
    let mut table = Vec::new();
    for t in ["", "highway", "crossing", "traffic_signals", "footway"] {
        pbf::field_bytes(1, t.as_bytes(), &mut table);
    }
    let mut dense = Vec::new();
    pbf::field_bytes(1, &pbf::delta(&[1, 2, 3]), &mut dense);
    pbf::field_bytes(8, &pbf::delta(&[0, 0, 0]), &mut dense);
    pbf::field_bytes(9, &pbf::delta(&[0, 1, 2]), &mut dense);
    pbf::field_bytes(10, &pbf::packed_of(&[1, 3, 0, 1, 2, 2, 3, 0, 0]), &mut dense);
    let (mut group, mut block) = (Vec::new(), Vec::new());
    pbf::field_bytes(2, &dense, &mut group);
    pbf::field_bytes(1, &table, &mut block);
    pbf::field_bytes(2, &group, &mut block);
    assert_eq!(signals_in(&open(&block).unwrap()).unwrap(), [2]);

    // Mixed data blocks must participate in both later passes, even after a
    // whole batch containing only nodes.
    let mut way = Vec::new();
    pbf::field_varint(1, 11, &mut way);
    pbf::field_bytes(2, &pbf::packed_of(&[1]), &mut way);
    pbf::field_bytes(3, &pbf::packed_of(&[4]), &mut way);
    pbf::field_bytes(8, &pbf::delta(&[1, 2, 3]), &mut way);
    let mut ways = Vec::new();
    pbf::field_bytes(3, &way, &mut ways);
    pbf::field_bytes(2, &ways, &mut block);
    let mut bytes = file(&(10..90).map(|id| (id, 1.0, 1.0)).collect::<Vec<_>>(), &[], 1);
    pbf::blob("OSMData", &block, true, &mut bytes);
    let streets = read(&bytes, WALK, Some(Extent::new(-0.1, -0.1, 0.1, 0.1))).unwrap();
    assert_eq!(streets.ways.len(), 1);
    assert_eq!(streets.signals, [1]);
}

#[test]
fn damaged_files_are_refused() {
    let bytes = file(NODES, &[(10, &[1, 2, 3], &[("highway", "path")])], 2);
    // Cut or changed anywhere, it reads or fails; it never panics.
    for cut in 0..bytes.len() {
        let _ = read(&bytes[..cut], WALK, None);
        let mut changed = bytes.clone();
        changed[cut] ^= 0x55;
        let _ = read(&changed, WALK, None);
    }
    assert!(read(b"", WALK, None).is_err());
    assert!(read(b"not a pbf file at all", WALK, None).is_err());
    let mut huge = bytes.clone();
    huge.extend_from_slice(&[0, 0, 0, 12, 10, 7, b'O', b'S', b'M', b'D', b'a', b't', b'a', 24, 0xff, 0x7f]);
    assert!(read(&huge, WALK, None).is_err());
}

#[test]
fn missing_nodes_do_not_shift_crossings_or_duplicate_junctions() {
    let mut found = Collected::new();
    let r = rules(|k| (k == "highway").then_some("path")).unwrap();
    found
        .add(
            BlockWays {
                ways: vec![RawWay {
                    id: 1,
                    rules: WayRules {
                        class: 0,
                        forward: r.forward,
                        backward: r.backward,
                        private: r.private,
                        drive_kmh: r.drive_kmh,
                        speed_tagged: r.speed_tagged,
                        speed_unread: r.speed_unread,
                        steps: r.steps,
                        area: r.area,
                    },
                    name: None,
                    refs: vec![1, 2, 3, 2, 4, 5],
                }],
                strings: vec![r.class.to_string()],
                closed: 0,
                dropped_tags: 0,
                text_bytes: 0,
            },
            WALK,
        )
        .unwrap();
    let ids = found.node_ids().unwrap();
    let s = found.placed(ids, vec![NOWHERE, (2, 2), NOWHERE, (4, 4), NOWHERE], &[1, 3, 4, 5]).unwrap();
    assert_eq!(s.nodes, [(2, 2), (4, 4)]);
    assert_eq!(s.refs, [0, 1]);
    assert_eq!(s.signals, [1]);
    assert_eq!(s.skipped.missing_nodes, 3);
}

#[test]
fn missing_interior_nodes_split_ways_without_bridging() {
    let ways: &[(i64, &[i64], &[(&str, &str)])] =
        &[(10, &[1, 2, 99, 3, 5], &[("highway", "path")]), (11, &[1, 98, 6], &[("highway", "path")])];
    let s = read(&file(NODES, ways, 10), WALK, None).unwrap();
    assert_eq!(s.ways.len(), 2, "way 10 splits into two chains; way 11 leaves no chain of two vertices");
    assert_eq!(s.ways.iter().map(|w| w.id).collect::<Vec<_>>(), [10, 10]);
    let chains: Vec<Vec<(i32, i32)>> = s.ways.iter().map(|w| s.refs(w).iter().map(|&n| s.nodes[n as usize]).collect()).collect();
    assert_eq!(chains[0].len(), 2);
    assert_eq!(chains[1].len(), 2);
    assert_ne!(chains[0][1], chains[1][0]);
    assert_eq!((s.skipped.missing_nodes, s.skipped.short_ways), (2, 1));
}

#[test]
fn coordinates_carried_on_ways_are_street_nodes() {
    let (mut table, mut way, mut group, mut block, mut header, mut bytes) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for t in ["", "highway", "footway"] {
        pbf::field_bytes(1, t.as_bytes(), &mut table);
    }
    pbf::field_varint(1, 42, &mut way);
    pbf::field_varint(2, 1, &mut way);
    pbf::field_varint(3, 2, &mut way);
    for (f, vals) in [(8, [1, 2]), (9, [100, 200]), (10, [200, 300])] {
        pbf::field_bytes(f, &pbf::delta(&vals), &mut way);
    }
    pbf::field_bytes(3, &way, &mut group);
    pbf::field_bytes(1, &table, &mut block);
    pbf::field_bytes(2, &group, &mut block);
    pbf::field_bytes(4, b"OsmSchema-V0.6", &mut header);
    pbf::field_bytes(4, b"LocationsOnWays", &mut header);
    pbf::blob("OSMHeader", &header, false, &mut bytes);
    pbf::blob("OSMData", &block, false, &mut bytes);
    let streets = read(&bytes, WALK, None).unwrap();
    assert_eq!(streets.nodes, [(200, 100), (300, 200)]);
    assert_eq!(streets.ways.len(), 1);
}

#[test]
fn repeated_split_protobuf_fields_are_concatenated() {
    let mut table = Vec::new();
    for t in ["", "highway", "footway", "crossing", "traffic_signals"] {
        pbf::field_bytes(1, t.as_bytes(), &mut table);
    }
    // Dense nodes with split packed and unpacked occurrences for ids, lats, lons and keys_vals.
    let mut dense = Vec::new();
    pbf::field_bytes(1, &pbf::delta(&[1]), &mut dense);
    pbf::field_varint(1, 2, &mut dense); // zigzag(+1) => node id 2
    pbf::field_bytes(8, &pbf::delta(&[0]), &mut dense);
    pbf::field_varint(8, 2, &mut dense);
    pbf::field_bytes(9, &pbf::delta(&[0]), &mut dense);
    pbf::field_varint(9, 2, &mut dense);
    pbf::field_bytes(10, &pbf::packed_of(&[0]), &mut dense);
    pbf::field_bytes(10, &pbf::packed_of(&[3, 4, 0]), &mut dense);

    // Way with split field-8 ref payloads and split key/val payloads.
    let mut way = Vec::new();
    pbf::field_varint(1, 42, &mut way);
    pbf::field_varint(2, 1, &mut way);
    pbf::field_varint(3, 2, &mut way);
    pbf::field_bytes(8, &pbf::packed_of(&[2]), &mut way); // zigzag(+1) => 1
    pbf::field_bytes(8, &pbf::packed_of(&[2]), &mut way); // delta +1 => 2

    let (mut ng, mut wg, mut block) = (Vec::new(), Vec::new(), Vec::new());
    pbf::field_bytes(2, &dense, &mut ng);
    pbf::field_bytes(3, &way, &mut wg);
    pbf::field_bytes(1, &table, &mut block);
    pbf::field_bytes(2, &ng, &mut block);
    pbf::field_bytes(2, &wg, &mut block);

    let mut bytes = Vec::new();
    let mut header = Vec::new();
    pbf::field_bytes(4, b"OsmSchema-V0.6", &mut header);
    pbf::field_bytes(4, b"DenseNodes", &mut header);
    pbf::blob("OSMHeader", &header, false, &mut bytes);
    pbf::blob("OSMData", &block, true, &mut bytes);

    let s = read(&bytes, WALK, None).unwrap();
    assert_eq!(s.ways.len(), 1);
    assert_eq!(s.refs(&s.ways[0]), [0, 1]);
    assert_eq!(s.signals, [1]);
}

#[test]
fn shared_block_names_stay_deduplicated_and_text_budget_is_enforced() {
    let big_name = "Main ".repeat(20_000);
    let ways: Vec<(i64, &[i64], Vec<(&str, &str)>)> =
        (10..110).map(|id| (id, &[1, 2][..], vec![("highway", "residential"), ("name", big_name.as_str())])).collect();
    let way_slices: Vec<(i64, &[i64], &[(&str, &str)])> = ways.iter().map(|(id, r, t)| (*id, *r, t.as_slice())).collect();
    let bytes = file(NODES, &way_slices, 200);
    let s = read(&bytes, WALK, None).unwrap();
    assert_eq!(s.ways.len(), 100);
    assert_eq!(s.names.len(), 1);

    // Distinct names past the configured text budget (charging both retained copies) are refused.
    let err = read_streets_with_limits(&mut std::io::Cursor::new(&bytes), WALK, None, 1_000, big_name.len() + 64);
    assert!(err.is_err());

    // Early ref_limit and in-flight text_limit guards refuse inside ways_of before decoding all
    // 100 ways (200 refs) or landing the batch.
    let mut cursor = std::io::Cursor::new(&bytes);
    let mut blobs = Blobs::new(&mut cursor, bytes.len() as u64).unwrap();
    let raw_blobs = blobs.batch().unwrap();
    let way_block = super::super::inflate(raw_blobs.last().unwrap()).unwrap();

    let used_refs = AtomicUsize::new(0);
    let in_flight_text = AtomicUsize::new(0);
    assert!(ways_of(&way_block, WALK, None, &used_refs, 10, &in_flight_text, 1 << 20).is_err());
    assert!(used_refs.load(Ordering::Relaxed) <= 12, "ways_of should stop right after passing ref_limit");
    assert_eq!(in_flight_text.load(Ordering::Relaxed), 0, "failed ways_of must release in-flight text");

    let used_refs = AtomicUsize::new(0);
    let in_flight_text = AtomicUsize::new(0);
    assert!(ways_of(&way_block, WALK, None, &used_refs, 1_000, &in_flight_text, 1_024).is_err());
    assert_eq!(in_flight_text.load(Ordering::Relaxed), 0, "failed ways_of must release in-flight text");
}

#[test]
fn non_numeric_maxspeed_none_is_reported_accurately() {
    let ways: &[(i64, &[i64], &[(&str, &str)])] = &[(10, &[1, 2], &[("highway", "motorway"), ("maxspeed", "none")])];
    let s = read(&file(NODES, ways, 10), DRIVE, None).unwrap();
    assert_eq!((s.skipped.unread_speeds, s.ways[0].speed_tagged), (1, false));
    let notes = s.notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].loss, Some(LossCode::DroppedValue));
    assert!(notes[0].contains("had no numeric speed limit"), "{}", notes[0].as_str());

    // A walking-only read does not report maxspeed losses on ways whose driving speed is unused.
    let walk_ways: &[(i64, &[i64], &[(&str, &str)])] = &[(10, &[1, 2], &[("highway", "residential"), ("maxspeed", "signals")])];
    let walk = read(&file(NODES, walk_ways, 10), WALK, None).unwrap();
    assert_eq!(walk.skipped.unread_speeds, 0);
    assert!(walk.notes().is_empty());
}

#[test]
fn undecodable_and_mismatched_way_tags_are_reported() {
    let make_block = |strings: &[&[u8]], keys: &[u64], vals: &[u64]| -> Vec<u8> {
        let mut table = Vec::new();
        for s in strings {
            pbf::field_bytes(1, s, &mut table);
        }
        let mut way = Vec::new();
        pbf::field_varint(1, 10, &mut way);
        pbf::field_bytes(2, &pbf::packed_of(keys), &mut way);
        pbf::field_bytes(3, &pbf::packed_of(vals), &mut way);
        pbf::field_bytes(8, &pbf::delta(&[1, 2]), &mut way);
        let (mut group, mut block) = (Vec::new(), Vec::new());
        pbf::field_bytes(3, &way, &mut group);
        pbf::field_bytes(1, &table, &mut block);
        pbf::field_bytes(2, &group, &mut block);
        let mut bytes = file(NODES, &[], 10);
        pbf::blob("OSMData", &block, true, &mut bytes);
        bytes
    };

    // Non-UTF-8 street name is counted and reported with a LossCode.
    let bad_utf8 = make_block(&[b"", b"highway", b"path", b"name", b"\xff\xfe"], &[1, 3], &[2, 4]);
    let s = read(&bad_utf8, WALK, None).unwrap();
    assert_eq!(s.skipped.dropped_tags, 1);
    assert!(s.notes().iter().any(|n| n.loss == Some(LossCode::DroppedValue) && n.contains("1 OSM way tag")));

    // Mismatched key/value counts are counted and reported with a LossCode.
    let mismatched = make_block(&[b"", b"highway", b"path", b"name"], &[1, 3], &[2]);
    let s = read(&mismatched, WALK, None).unwrap();
    assert_eq!(s.skipped.dropped_tags, 1);
    assert!(s.notes().iter().any(|n| n.loss == Some(LossCode::DroppedValue) && n.contains("1 OSM way tag")));
}

#[test]
fn worker_threads_observe_cancellation_within_a_batch() {
    struct FlipProbe(AtomicBool);
    impl crate::progress::Probe for FlipProbe {
        fn cancelled(&self) -> bool {
            self.0.load(Ordering::Acquire)
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }

    let main_id = std::thread::current().id();
    let probe = std::sync::Arc::new(FlipProbe(AtomicBool::new(false)));
    let _guard = crate::progress::install(Some(probe.clone()));
    let spawned_without_probe = AtomicBool::new(false);
    let items: Vec<usize> = (0..64).collect();
    let err = on_threads(&items, |&i| {
        if i == 0 {
            probe.0.store(true, Ordering::Release);
        }
        if std::thread::current().id() != main_id && crate::progress::current().is_none() {
            spawned_without_probe.store(true, Ordering::Relaxed);
        }
        if probe.0.load(Ordering::Acquire) {
            crate::progress::check()?;
        }
        Ok(i)
    })
    .unwrap_err();
    assert!(matches!(err, DataError::Cancelled));
    assert!(!spawned_without_probe.load(Ordering::Relaxed));
}

#[test]
fn losses_produce_coded_notices_and_clean_input_produces_none() {
    let clean = read(&file(NODES, &[(10, &[1, 2], &[("highway", "residential"), ("maxspeed", "50")])], 10), DRIVE, None).unwrap();
    assert!(clean.notes().is_empty());

    let ways: &[(i64, &[i64], &[(&str, &str)])] = &[
        (10, &[1, 2, 77], &[("highway", "primary"), ("maxspeed", "signals")]),
        (11, &[3, 78], &[("highway", "path")]),
        (12, &[1, 2, 5, 1], &[("highway", "pedestrian"), ("area", "yes")]),
    ];
    let lossy = read(&file(NODES, ways, 10), WALK | DRIVE, None).unwrap();
    let notes = lossy.notes();
    assert_eq!(notes.len(), 4);
    assert!(notes.iter().any(|n| n.loss == Some(LossCode::DroppedGeometry) && n.contains("2 street vertices")));
    assert!(notes.iter().any(|n| n.loss == Some(LossCode::DroppedFeature) && n.contains("1 street way")));
    assert!(notes.iter().any(|n| n.loss == Some(LossCode::DroppedValue) && n.contains("1 maxspeed value")));
    assert!(notes.iter().any(|n| n.loss == Some(LossCode::DroppedGeometry) && n.contains("1 walkable area")));
}

#[test]
fn placement_stops_immediately_on_cancel() {
    let mut found = Collected::new();
    let r = rules(|k| (k == "highway").then_some("path")).unwrap();
    let long_refs: Vec<i64> = (1..=10_000).collect();
    found
        .add(
            BlockWays {
                ways: vec![RawWay {
                    id: 1,
                    rules: WayRules {
                        class: 0,
                        forward: r.forward,
                        backward: r.backward,
                        private: r.private,
                        drive_kmh: r.drive_kmh,
                        speed_tagged: r.speed_tagged,
                        speed_unread: r.speed_unread,
                        steps: r.steps,
                        area: r.area,
                    },
                    name: None,
                    refs: long_refs,
                }],
                strings: vec![r.class.to_string()],
                closed: 0,
                dropped_tags: 0,
                text_bytes: 0,
            },
            WALK,
        )
        .unwrap();
    let ids = found.node_ids().unwrap();
    let places = vec![(0, 0); ids.len()];
    let probe = std::sync::Arc::new(crate::progress::tests::Counted { after: Some(0), ..Default::default() });
    let _guard = crate::progress::install(Some(probe));
    let err = found.placed(ids, places, &[]).unwrap_err();
    assert!(matches!(err, DataError::Cancelled));
}
