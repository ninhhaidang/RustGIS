//! What a refused download says (#3892): the status and the start of the server's answer, through
//! the redaction every command's error goes through.

use super::*;

/// A server on this computer that answers every request with `400` and `body`.
fn refusing(body: &'static str) -> String {
    answering("400 Bad Request", body)
}

/// A server on this computer that answers every request with `status` and `body`.
fn answering(status: &'static str, body: &'static str) -> String {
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
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    base
}

const REASON: &str = r#"{"code":"harmony.RequestValidationError","description":"subset lat is outside the coverage"}"#;

/// `layer.addUrl` of an address with no file extension, or with `whole`, and `host.fetch`, give the
/// reason the server did, whole: not `[structured content omitted]`, which a JSON answer becomes
/// when the diagnostic redaction sees its braces.
#[test]
fn a_refused_download_says_why_through_commands() {
    let base = refusing(REASON);
    let mut s = Session::new(Project::default());
    for url in [format!("{base}/coverage/rangeset?subset=lat(-34:6)&average=time"), format!("{base}/bad.tif?x=1")] {
        let e = s.run("layer.addUrl", &json!({"url": url, "whole": true})).unwrap_err();
        assert!(e.contains("http status: 400: ") && e.contains("harmony.RequestValidationError"), "{e}");
        assert!(e.contains("subset lat is outside the coverage"), "{e}");
        assert!(!e.contains("structured content omitted"), "{e}");
        assert!(!e.contains("average=time") && !e.contains("subset=lat"), "the query stays out of the error: {e}");
    }
    let mut w = world();
    plugin("eng-refused", &["network"]);
    fetch_mode(true, true);
    let e = forward(&mut w, "eng-refused", "host.fetch", json!({"url": format!("{base}/x.json")})).unwrap_err();
    assert!(e.contains("http status: 400: ") && e.contains("subset lat is outside the coverage"), "{e}");
    assert!(!e.contains("structured content omitted"), "{e}");
    rustgis_plugins::unload("eng-refused");
}

/// An answer that repeats the key in the address says nothing but the status.
#[test]
fn a_refused_download_that_repeats_the_key_says_only_the_status() {
    let base = refusing(r#"{"description":"api_key SEKRET-42 is not allowed"}"#);
    let mut s = Session::new(Project::default());
    let e = s.run("layer.addUrl", &json!({"url": format!("{base}/data.csv?api_key=SEKRET-42"), "whole": true})).unwrap_err();
    assert!(e.contains("http status: 400"), "{e}");
    assert!(!e.contains("SEKRET") && !e.contains("is not allowed"), "{e}");
}

/// `layer.addUrl` of a file whose server can't be reached leads with the network code, before the
/// address, whether the file is read in place (a FlatGeobuf) or downloaded whole;
/// a server's refusal has no code (#4972).
#[test]
fn an_unreachable_download_leads_with_the_network_code() {
    use rustgis_data::error::ErrorCode;
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let mut s = Session::new(Project::default());
    for (file, whole) in [("parcels.fgb", false), ("parcels.fgb", true), ("parcels.csv", true)] {
        let url = format!("http://{closed}/{file}");
        let e = s.run("layer.addUrl", &json!({"url": url, "whole": whole})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&e), Some(ErrorCode::NetworkUnreachable), "{file} whole {whole}: {e}");
        let after = format!("[error.network-unreachable] {url}: ");
        assert!(e.starts_with(&after) && e.len() > after.len(), "{file} whole {whole}: {e}");
    }
    let base = answering("404 Not Found", "");
    for (file, whole) in [("missing.fgb", false), ("missing.csv", true)] {
        let url = format!("{base}/{file}");
        let e = s.run("layer.addUrl", &json!({"url": url, "whole": whole})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&e), None, "{file}: {e}");
        assert!(e.contains("http status: 404") && !e.contains("[error."), "{file}: {e}");
    }
}
