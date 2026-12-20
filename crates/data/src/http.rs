//! The certificate trust of RustGIS's native HTTPS clients (desktop and command line).
//!
//! Clients verify servers with the operating system's trust (Windows and macOS: their own
//! verifiers, which honour what the system distrusts; Linux and the BSDs: the system bundle, or
//! the `SSL_CERT_FILE` and `SSL_CERT_DIR` the platform verifier reads). The browser uses its own.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use ureq::tls::{RootCerts, TlsConfig};

/// The TLS settings every native `ureq` agent takes: platform verification, except on a Linux or
/// BSD system with no CA certificates at all (a slim container; a store it can't read still
/// counts) and no `SSL_CERT_FILE` or `SSL_CERT_DIR`, where the bundled Mozilla roots keep public
/// HTTPS working. An explicitly chosen trust source is never widened with them.
///
/// The platform verifier reads the system's certificates each time an agent sets up TLS, so an
/// agent should be made once and kept, its requests leaving its TLS settings alone.
pub fn tls_config() -> TlsConfig {
    static ROOTS: LazyLock<RootCerts> = LazyLock::new(|| {
        let roots = system_roots();
        BUNDLED.store(matches!(roots, RootCerts::WebPki), Ordering::Relaxed);
        roots
    });
    TlsConfig::builder().root_certs(ROOTS.clone()).build()
}

/// Set once the first native client's trust fell back to the bundled roots.
static BUNDLED: AtomicBool = AtomicBool::new(false);

/// Whether native clients trust the bundled Mozilla roots because the system has none (see
/// [`tls_config`]). False until the first client is made, so a session asks again after each
/// command and says it once (`Session` in the engine): an assumed trust source isn't silent.
pub fn bundled_roots() -> bool {
    BUNDLED.load(Ordering::Relaxed)
}

/// The fatal alert a server ended the TLS handshake with, when it refused every version or cipher
/// suite this client offers (#3891): `handshake_failure` or `protocol_version`.
fn refused_alert(e: &ureq::Error) -> Option<rustls::AlertDescription> {
    use rustls::AlertDescription::{HandshakeFailure, ProtocolVersion};
    // ureq gives rustls's handshake errors inside an I/O error (`complete_io`), others as its own.
    let error = match e {
        ureq::Error::Rustls(r) => Some(r),
        ureq::Error::Io(io) => io.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()),
        _ => None,
    };
    match error {
        Some(rustls::Error::AlertReceived(alert @ (HandshakeFailure | ProtocolVersion))) => Some(*alert),
        _ => None,
    }
}

/// Whether `e` is a server ending the TLS handshake with a fatal `handshake_failure` or
/// `protocol_version` alert (#3891). Some servers accept only TLS 1.2 with RSA key exchange, which
/// rustls doesn't implement; others only TLS 1.1 or older.
pub fn handshake_refused(e: &ureq::Error) -> bool {
    refused_alert(e).is_some()
}

/// A native request's error `e` as the user reads it, `host` (`host[:port]`) being the server
/// asked: a refused handshake ([`handshake_refused`]) says who refused and the likely reasons,
/// ending with ureq's own text; any other error is ureq's text as is.
pub fn error_text(e: &ureq::Error, host: &str) -> String {
    let detail = e.to_string();
    let host = if host.is_empty() { "The server" } else { host };
    match refused_alert(e) {
        // This client offers TLS 1.3 and 1.2, so the server speaks neither.
        Some(rustls::AlertDescription::ProtocolVersion) => {
            format!("{host} accepts only TLS 1.1 or older, which RustGIS and current web browsers refuse. Details: {detail}")
        }
        Some(rustls::AlertDescription::HandshakeFailure) => format!(
            "{host} refused the secure connection RustGIS offers. It may accept only older TLS settings, such as RSA key \
             exchange, which RustGIS's TLS doesn't support, or it may require a client certificate; the web app, which \
             connects through the browser's TLS, may reach it. Details: {detail}"
        ),
        _ => detail,
    }
}

#[cfg(all(unix, not(target_vendor = "apple"), not(target_os = "android")))]
fn system_roots() -> RootCerts {
    roots(std::env::var_os("SSL_CERT_FILE"), std::env::var_os("SSL_CERT_DIR"), || {
        // Only paths that exist are probed, so an error is a store that failed to load.
        let loaded = rustls_native_certs::load_native_certs();
        loaded.certs.is_empty() && loaded.errors.is_empty()
    })
}

#[cfg(not(any(all(unix, not(target_vendor = "apple")), target_os = "android")))]
fn system_roots() -> RootCerts {
    RootCerts::PlatformVerifier
}

/// Android: the bundled Mozilla roots. The platform verifier there calls Android's trust manager
/// through a Java class the app must ship and hand to it at start-up; the spike's `NativeActivity`
/// has no Java (#1902). The session says the trust source was assumed, as on a Linux without
/// certificates.
#[cfg(target_os = "android")]
fn system_roots() -> RootCerts {
    RootCerts::WebPki
}

/// The roots on Linux and the BSDs: the bundled ones only when neither `SSL_CERT_FILE` nor
/// `SSL_CERT_DIR` chooses the trust source and the system has no certificates (`no_system_roots`,
/// asked only then). The variables count as `rustls-native-certs` reads them: any `SSL_CERT_FILE`
/// (even empty), or an `SSL_CERT_DIR` with a non-empty entry.
// Only Linux and the BSDs fall back; the rule is tested on every platform.
#[cfg_attr(
    not(any(test, all(unix, not(target_vendor = "apple"), not(target_os = "android")))),
    expect(dead_code, reason = "only Linux and the BSDs fall back")
)]
fn roots(file: Option<std::ffi::OsString>, dirs: Option<std::ffi::OsString>, no_system_roots: impl FnOnce() -> bool) -> RootCerts {
    let named = file.is_some() || dirs.is_some_and(|d| std::env::split_paths(&d).any(|p| !p.as_os_str().is_empty()));
    if !named && no_system_roots() { RootCerts::WebPki } else { RootCerts::PlatformVerifier }
}

#[cfg(test)]
mod tests {
    use super::{RootCerts, error_text, handshake_refused, roots};

    /// The error ureq gives when the server answers the handshake with `alert`.
    fn alerted(alert: rustls::AlertDescription) -> ureq::Error {
        std::io::Error::new(std::io::ErrorKind::InvalidData, rustls::Error::AlertReceived(alert)).into()
    }

    #[test]
    fn a_refused_handshake_names_the_host_and_keeps_the_cause() {
        let e = alerted(rustls::AlertDescription::HandshakeFailure);
        assert!(handshake_refused(&e));
        assert_eq!(
            error_text(&e, "geoserver.car.gov.br"),
            "geoserver.car.gov.br refused the secure connection RustGIS offers. It may accept only older TLS \
             settings, such as RSA key exchange, which RustGIS's TLS doesn't support, or it may require a client \
             certificate; the web app, which connects through the browser's TLS, may reach it. Details: io: \
             received fatal alert: HandshakeFailure"
        );
        // A server speaking neither TLS 1.3 nor 1.2: browsers refuse it too, so the web app isn't offered.
        let e = alerted(rustls::AlertDescription::ProtocolVersion);
        assert!(handshake_refused(&e));
        assert_eq!(
            error_text(&e, "old.example:8443"),
            "old.example:8443 accepts only TLS 1.1 or older, which RustGIS and current web browsers refuse. \
             Details: io: received fatal alert: ProtocolVersion"
        );
        // As ureq's own variant too, and with no host known.
        let own = ureq::Error::Rustls(rustls::Error::AlertReceived(rustls::AlertDescription::HandshakeFailure));
        let text = error_text(&own, "");
        assert!(
            text.starts_with("The server refused the secure connection RustGIS offers.")
                && text.ends_with("Details: rustls: received fatal alert: HandshakeFailure"),
            "{text}"
        );
    }

    #[test]
    fn other_errors_keep_their_text() {
        use rustls::{AlertDescription, CertificateError, Error as Tls};
        let io = ureq::Error::Io;
        let others = [
            io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused)),
            io(std::io::Error::new(std::io::ErrorKind::InvalidData, Tls::InvalidCertificate(CertificateError::UnknownIssuer))),
            io(std::io::Error::new(std::io::ErrorKind::InvalidData, Tls::AlertReceived(AlertDescription::BadCertificate))),
            io(std::io::Error::other("received fatal alert: HandshakeFailure")),
            ureq::Error::HostNotFound,
            ureq::Error::StatusCode(525),
        ];
        for e in others {
            assert!(!handshake_refused(&e), "{e}");
            let expected = e.to_string();
            assert_eq!(error_text(&e, "example.com"), expected);
        }
    }

    #[test]
    fn bundled_roots_only_without_a_named_source_or_system_roots() {
        let s = |v: &str| Some(std::ffi::OsString::from(v));
        let bundled = |file, dirs| matches!(roots(file, dirs, || true), RootCerts::WebPki);
        assert!(bundled(None, None));
        assert!(matches!(roots(None, None, || false), RootCerts::PlatformVerifier));
        // An empty directory list is no list: the system's defaults (or the fallback) apply.
        assert!(bundled(None, s("")));
        // `:` separates directories only on Unix; on Windows the string is one directory.
        #[cfg(unix)]
        assert!(bundled(None, s("::")));
        assert!(!bundled(None, s("/etc/ssl/certs")));
        // An empty file is still a file the verifier is told to read.
        assert!(!bundled(s(""), None));
        // A named source is never widened, so the system isn't even asked.
        let asked = std::cell::Cell::new(false);
        let r = roots(s("ca.pem"), None, || {
            asked.set(true);
            true
        });
        assert!(matches!(r, RootCerts::PlatformVerifier) && !asked.get());
    }
}
