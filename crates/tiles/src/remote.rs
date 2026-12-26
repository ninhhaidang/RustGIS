//! Fetches parts of files read in place by their web address (FlatGeobuf and GeoParquet, see
//! [`rustgis_data::source::remote`]) through the tile cache's fetchers: threads natively, the
//! browser's fetch on the web. Every address is checked first.

use rustgis_data::source::remote::{self, Failed, Transport, Want};

use crate::cache::{DOWNLOAD, DROPPED, NO_RANGES, RANGE, TAIL};

/// Installs the fetcher (once; later calls do nothing).
pub fn install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        remote::set_fetcher(|url, want, done| {
            if let Err(e) = crate::address::check_reach(url, crate::cache::ceiling_for(url)) {
                done(Err(Failed::Other(e)));
                return;
            }
            // A data download's size limit, not a tile's: a column chunk can be large.
            let marked = match want {
                Want::Range(a, b) if b > a => format!("{DOWNLOAD}{url}{RANGE}{a}-{}", b - 1),
                Want::Range(..) => {
                    done(Ok(Vec::new()));
                    return;
                }
                Want::Tail(n) => format!("{DOWNLOAD}{url}{TAIL}{n}"),
                // Up to the download limit, like a file added by its address.
                Want::Whole => format!("{DOWNLOAD}{url}"),
                // A query's answer, up to its own limit.
                Want::Upto(n) => crate::cache::download_address(url, usize::try_from(n).unwrap_or(usize::MAX)),
            };
            let ceiling = crate::cache::ceiling_for(&marked);
            crate::cache::fetch_counted_caused(
                marked,
                ceiling,
                Box::new(move |r| done(r.map(|f| f.bytes).map_err(|(e, cause)| failed_with(&e, cause)))),
            );
        });
    });
}

/// Why a fetch failed: [`failed`], or else the network cause its transport gave it, with its message.
fn failed_with(e: &str, cause: Option<Transport>) -> Failed {
    match (failed(e), cause) {
        (Failed::Other(e), Some(cause)) => Failed::Network(cause, e),
        (failed, _) => failed,
    }
}

/// Why a fetch failed, from the fetcher's error: its exact message, never a word found inside
/// another (an address can hold "416" or "dropped").
fn failed(e: &str) -> Failed {
    // Told apart by the error's own words, not a refusing server's (#3938); kept whole.
    let told = crate::cache::own_words(e);
    if e == DROPPED {
        Failed::Dropped
    } else if crate::cache::http_status(e) == Some(416) {
        Failed::PastEnd
    } else if told.ends_with(&format!(": {NO_RANGES}")) {
        Failed::NoRanges
    } else if is_larger_than(told) {
        Failed::TooLarge(e.to_string())
    } else {
        Failed::Other(e.to_string())
    }
}

/// Whether a fetch failed because the download passed its limit: the cache's exact message
/// (`larger than N bytes`), alone or after its address.
pub(crate) fn is_larger_than(e: &str) -> bool {
    let tail = e.rsplit_once(": ").map_or(e, |(_, t)| t);
    tail.strip_prefix("larger than ")
        .and_then(|t| t.strip_suffix(" bytes"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_errors_are_told_apart_exactly() {
        assert_eq!(failed(DROPPED), Failed::Dropped);
        assert_eq!(failed("HTTP 416"), Failed::PastEnd);
        assert_eq!(failed("http status: 416"), Failed::PastEnd);
        assert_eq!(failed(&format!("https://x.org/a.parquet: {NO_RANGES}")), Failed::NoRanges);
        // Its message is kept, for a file's error.
        for e in ["larger than 8388608 bytes", "https://x.org/query?f=pbf: larger than 3 bytes"] {
            assert_eq!(failed(e), Failed::TooLarge(e.into()), "{e}");
        }
        for e in ["larger than many bytes", "https://x.org/larger than 3 bytes/a.fgb: timed out", "larger than  bytes"] {
            assert_eq!(failed(e), Failed::Other(e.into()), "{e}");
        }
        // Words inside an address or another message are not the error.
        for e in ["https://x.org/data416.fgb: timed out", "https://x.org/dropped/a.fgb: timed out", "HTTP 404"] {
            assert_eq!(failed(e), Failed::Other(e.into()), "{e}");
        }
        // A transport's network cause names only a failure nothing else told apart.
        assert_eq!(failed_with("timeout: global", Some(Transport::Timeout)), Failed::Network(Transport::Timeout, "timeout: global".into()));
        assert_eq!(failed_with("timed out", None), Failed::Other("timed out".into()));
        assert_eq!(failed_with(DROPPED, Some(Transport::Unreachable)), Failed::Dropped);
        assert_eq!(failed_with("HTTP 416", Some(Transport::Timeout)), Failed::PastEnd);
    }

    /// A remote read, and a whole download, that can't connect ends with the network's code before
    /// its message; a server's refusal (an HTTP status) has none.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_read_that_cannot_connect_says_the_network_code() {
        use rustgis_data::error::ErrorCode;
        use std::sync::Arc;
        let _turn = crate::cache::turn();
        install();
        let read = |url: &str| {
            let file = remote::file(url);
            let reading = file.clone();
            let work: Arc<dyn Fn() -> rustgis_data::Result<()> + Send + Sync> =
                Arc::new(move || reading.bytes(0, 8).map(|_| ()).ok_or_else(remote::need));
            let error = remote::drive_blocking(file, work).err();
            remote::forget_file(url);
            error
        };
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let url = format!("http://{closed}/unreachable-4972.fgb");
        let error = read(&url).unwrap();
        assert_eq!(error.code(), Some(ErrorCode::NetworkUnreachable));
        let said = error.with_context("Add Data");
        assert!(said.starts_with(&format!("[error.network-unreachable] Add Data: http://{closed}/unreachable-4972.fgb: ")), "{said}");
        let (tx, rx) = std::sync::mpsc::channel();
        remote::fetch_whole(&url, Box::new(move |r| tx.send(r).unwrap()));
        let whole = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        assert!(matches!(whole, Err(Failed::Network(Transport::Unreachable, _))), "{whole:?}");

        // A server that answers 404 to everything.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = std::thread::Builder::new()
            .spawn(move || {
                use std::io::{Read, Write};
                for stream in listener.incoming().take(1) {
                    let Ok(mut stream) = stream else { return };
                    let mut request = [0u8; 4096];
                    let _ = stream.read(&mut request);
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            })
            .unwrap();
        let url = format!("http://{addr}/missing-4972.fgb");
        let error = read(&url).unwrap();
        assert_eq!(error.code(), None);
        assert_eq!(error.with_context("Add Data"), format!("Add Data: http://{addr}/missing-4972.fgb: http status: 404"));
    }
}
