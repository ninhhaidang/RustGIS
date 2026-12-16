//! A refused first read of a file opened by address says what the server answered (#3938).
#![expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
use super::world;
use serde_json::json;

/// What the server says.
const SAID: &str = "Coverage refused: bbox outside the collection";

/// A server on this computer that answers every request with HTTP 400 and [`SAID`]: however
/// many reads opening the file makes, each is refused the same way.
fn refusing() -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = write!(
                s,
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SAID}",
                SAID.len()
            );
        }
    });
    base
}

#[test]
fn a_refused_cog_says_what_the_server_answered() {
    let mut s = world();
    let base = refusing();
    let e = s.run("layer.addUrl", &json!({"url": format!("{base}/bad.tif")})).unwrap_err();
    assert!(e.ends_with(&format!("/bad.tif: http status: 400: {SAID}")), "{e}");
}

/// A GeoParquet's first read asks for its last bytes, not its first (#3892): opened in place or
/// read by a `bbox`, a refusal says why too.
#[test]
fn a_refused_geoparquet_says_what_the_server_answered() {
    let mut s = world();
    let base = refusing();
    for p in [json!({"url": format!("{base}/bad.parquet")}), json!({"url": format!("{base}/bad.parquet"), "bbox": [-50, -20, -49, -19]})] {
        let e = s.run("layer.addUrl", &p).unwrap_err();
        assert!(e.ends_with(&format!("/bad.parquet: http status: 400: {SAID}")), "{p}: {e}");
    }
}
