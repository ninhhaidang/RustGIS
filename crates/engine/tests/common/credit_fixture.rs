//! A sample layout and a credited tile layer.

use super::{Session, four_layer_world};
use serde_json::json;

const CREDIT: &str = "© A tile provider whose credit is longer than a small map frame holds";

/// A temporary directory of this thread's, removed however the test ends.
pub struct Dir(pub std::path::PathBuf);

impl Dir {
    pub fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rustgis-3474-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// The world with a one-tile MBTiles layer crediting `CREDIT`, and a blank layout "Credits".
pub fn credited(dir: &Dir) -> Session {
    credited_with(dir, CREDIT)
}

/// [`credited`] with a credit of its own.
pub fn credited_with(dir: &Dir, credit: &str) -> Session {
    let path = dir.0.join("tiles.mbtiles");
    let mut tile = tiny_skia::Pixmap::new(256, 256).unwrap();
    tile.fill(tiny_skia::Color::from_rgba8(200, 220, 240, 255));
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
         INSERT INTO metadata VALUES ('name', 'Blue'), ('format', 'png'), ('minzoom', '0'), ('maxzoom', '0');",
    )
    .unwrap();
    db.execute("INSERT INTO metadata VALUES ('attribution', ?1)", [credit]).unwrap();
    db.execute("INSERT INTO tiles VALUES (0, 0, 0, ?1)", [tile.encode_png().unwrap()]).unwrap();
    drop(db);
    let mut s = four_layer_world();
    s.run("layer.addData", &json!({"path": path})).unwrap();
    s.run("layout.new", &json!({"name": "Credits", "template": "blank"})).unwrap();
    s
}
