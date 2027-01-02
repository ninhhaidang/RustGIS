//! Clicks on the page `share.webMap` writes, its own script run by Node. Without Node these skip;
//! GitHub's runners have it.

use super::common::{new_session, temp_dir::Dir};
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
use rustgis_engine::Project;
use serde_json::json;

/// What the page's script needs of a browser, in a window of 800 × 600.
const BROWSER: &str = r#"
const made={},node=()=>({style:{},firstChild:{},appendChild(){},setPointerCapture(){},getContext:()=>new Proxy({},{get:()=>()=>{},set:()=>true})});
globalThis.document={getElementById:id=>made[id]=made[id]||node(),createElement:node};
globalThis.innerWidth=800;globalThis.innerHeight=600;
"#;

/// A click at a longitude and latitude, moved down by some pixels: the `name` in the pop-up, or "".
const CLICK: &str = r#"
cx=0;cy=0;res=500;
const click=([lon,lat,down])=>{const [x,y]=merc(lon,lat),e={button:0,pointerId:1,pointerType:'mouse',clientX:sx(x),clientY:sy(y)+down};
cv.onpointerdown(e);cv.onpointerup(e);const pop=made.pop;return pop.style.display==='block'?pop.innerHTML.split('name: ')[1]:''};
"#;

fn ring(x: f64, y: f64, half: f64) -> Vec<Coord> {
    [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0)].map(|(i, j)| Coord::new(x + i * half, y + j * half)).to_vec()
}

fn row(y: f64) -> Vec<Coord> {
    vec![Coord::new(-2.0, y), Coord::new(0.0, y)]
}

#[test]
fn a_click_on_a_shared_web_map_finds_the_feature_drawn_there() {
    match std::process::Command::new("node").arg("--version").output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipped: node isn't installed");
            return;
        }
        node => assert!(node.unwrap().status.success()),
    }
    let mut s = new_session(Project::default());
    let layers = [
        (
            GeometryType::Polygon,
            vec![
                ("zone", Geometry::Polygon(vec![vec![ring(1.0, 0.0, 0.6), ring(1.0, 0.0, 0.3)]])),
                ("zones", Geometry::Polygon(vec![vec![ring(1.0, 1.2, 0.4), ring(1.0, 1.2, 0.2)], vec![ring(1.0, -1.2, 0.4)]])),
                // Parts that overlap, which the page leaves unfilled there.
                ("crossed", Geometry::Polygon(vec![vec![ring(-1.0, -2.2, 0.3)], vec![ring(-0.6, -2.2, 0.3)]])),
                ("grove", Geometry::Polygon(vec![vec![ring(-1.0, 0.0, 0.2)]])),
                ("upper", Geometry::Polygon(vec![vec![ring(1.3, -1.2, 0.3)]])),
            ],
        ),
        (
            GeometryType::Polyline,
            vec![
                ("road", Geometry::Line(vec![row(1.0)])),
                // About 4 pixels from the road, and drawn after it.
                ("track", Geometry::Line(vec![row(1.02)])),
                // The same line drawn twice, the second time from its other end.
                ("out", Geometry::Line(vec![vec![Coord::new(-0.1, 1.999), Coord::new(0.1, 2.003)]])),
                ("back", Geometry::Line(vec![vec![Coord::new(0.1, 2.003), Coord::new(-0.1, 1.999)]])),
                // With a part of one vertex, which draws nothing, over the polygon "zone".
                ("rivers", Geometry::Line(vec![row(-1.0), row(-1.4), vec![Coord::new(1.45, 0.0)]])),
            ],
        ),
        (GeometryType::Point, vec![("trees", Geometry::MultiPoint(vec![Coord::new(-1.0, 0.0), Coord::new(-2.0, 0.0)]))]),
        (GeometryType::Point, vec![("well", Geometry::Point(Coord::new(0.0, 0.0)))]),
    ];
    for (kind, features) in layers {
        let mut ds = Dataset::new("Layer", kind, vec![Field::new("name", FieldType::Text)]);
        for (name, shape) in features {
            ds.push(Some(shape), vec![Cell::Text(name.into())]);
        }
        s.map_mut().add_dataset(ds);
    }
    let dir = Dir::new("web-map-click");
    let out = dir.0.join("map.html");
    s.run("share.webMap", &json!({"path": &out})).unwrap();
    let page = std::fs::read_to_string(&out).unwrap();
    let script = page.split_once("<script>").and_then(|(_, rest)| rest.split_once("</script>")).unwrap().0;

    // Longitude, latitude, pixels down from there, and the feature a click finds.
    let clicks = [
        (0.0, 0.0, 0, "well"),
        (-1.0, 1.0, 0, "road"),
        (-1.0, 1.0, 5, "road"),
        (-1.0, 1.0, 20, ""),
        (-1.0, 1.02, 0, "track"),
        (-1.0, -1.0, 0, "rivers"),
        (-1.0, -1.4, 0, "rivers"),
        // Past the end of the line, on its way.
        (0.2, 1.0, 0, ""),
        (-1.0, 0.0, 0, "trees"),
        (-2.0, 0.0, 0, "trees"),
        (-0.85, 0.0, 0, "grove"),
        // Between the two points.
        (-1.5, 0.0, 0, ""),
        (1.45, 0.0, 0, "zone"),
        // Nearer a polygon, but in reach of the point in the layer over it.
        (-0.97, 0.0, 0, "trees"),
        (1.0, 0.0, 0, ""),
        (1.0, 1.5, 0, "zones"),
        (1.0, 1.2, 0, ""),
        (0.8, -1.2, 0, "zones"),
        (-1.2, -2.2, 0, "crossed"),
        (-0.8, -2.2, 0, ""),
        (0.0, 2.0, 0, "back"),
        // Where two polygons overlap, the one drawn on top.
        (1.2, -1.2, 0, "upper"),
    ];
    let at: Vec<_> = clicks.iter().map(|(lon, lat, down, _)| json!([lon, lat, down])).collect();
    let js = dir.0.join("page.js");
    std::fs::write(&js, format!("{BROWSER}{script}{CLICK}console.log(JSON.stringify({}.map(click)))", json!(at))).unwrap();
    let ran = std::process::Command::new("node").arg(&js).output().unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    let found: Vec<String> = serde_json::from_slice(&ran.stdout).unwrap();
    let wrong: Vec<_> = clicks.iter().zip(&found).filter(|(click, found)| click.3 != found.as_str()).collect();
    assert!(found.len() == clicks.len() && wrong.is_empty(), "click, and what it found: {wrong:?}");
}
