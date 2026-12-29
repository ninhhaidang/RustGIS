//! MySQL and MariaDB: the spatial columns of a database's tables, read live in place (desktop
//! only).
//!
//! RustGIS talks to the server itself (the pure-Rust `mysql` client, TLS through rustls), so
//! nothing else needs installing. Extent queries use the column's spatial index
//! (`MBRIntersects`); geometry comes as WKB, longitude first (MySQL's geographic coordinate
//! systems are latitude first unless asked), kept in the table's own system; RustGIS converts it
//! to longitude/latitude itself where that is needed (a view's box), since MariaDB has no
//! `ST_Transform`. A capped read returns an evenly spread sample,
//! numbered on the server (window functions: MySQL 8 or MariaDB 10.2 and later), so only the rows
//! kept cross the network. The session is read only, and a server asking for a local file
//! (`LOAD DATA LOCAL INFILE`) is refused.
//!
//! What a server sends is hostile input: geometry is decoded by [`wkb`], reads are bounded by
//! `LIMIT`, and statements time out.

use super::pg_where::{self, Dialect, Kind};
use super::{Batch, Family, FeatureSource, Narrowed, Reproject, Request, SourceInfo, clamp_limit, stride};
use crate::{DataError, Feature, Field, FieldType, GeometryType, Result, Value, wkb};
use mysql::prelude::Queryable;
use rustgis_geom::Extent;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

/// How long a statement may run on the server, in seconds.
const STATEMENT_TIMEOUT: u64 = 120;

/// How long counting a table or listing its geometry types when it opens may take, in seconds:
/// past it the count is left unknown.
const PROBE_TIMEOUT: u64 = 10;

/// How long connecting may take, when the connection doesn't say.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Tables with an estimated row count above this aren't counted exactly when opened.
const EXACT_COUNT_BELOW: u64 = 2_000_000;

/// The rows read to measure a table's extent when it opens (an evenly spread sample of a larger
/// table): MySQL has no extent aggregate, and its envelopes fail on geographic coordinates.
const EXTENT_SAMPLE: usize = 20_000;

/// Most geometry columns listed.
const LIST_LIMIT: usize = 10_000;

/// The column types that hold geometry.
const GEOMETRY_TYPES: &[&str] = &[
    "geometry",
    "point",
    "linestring",
    "polygon",
    "multipoint",
    "multilinestring",
    "multipolygon",
    "geometrycollection",
    "geomcollection",
];

/// Schemas of the server's own.
const SYSTEM_SCHEMAS: &[&str] = &["mysql", "information_schema", "performance_schema", "sys"];

// ---------------------------------------------------------------------------------------------
// Connection addresses

pub use super::myconn::{database_name, is_address, split_password};

/// How the connection is protected (the MySQL client's `ssl-mode`).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Tls {
    /// No TLS (`DISABLED`).
    Disable,
    /// TLS when the server has it, else none (`PREFERRED`, the default), the certificate
    /// unchecked as the MySQL client does: encrypted, but not proof against a server in the
    /// middle.
    Prefer,
    /// TLS always, the certificate unchecked (`REQUIRED`).
    Require,
    /// TLS with the server's certificate checked against `ssl-ca` (a private authority) or the
    /// web's roots: its host name too with `VERIFY_IDENTITY`, not with `VERIFY_CA`.
    Verified { ca: Option<std::path::PathBuf>, identity: bool },
}

/// Where and how to connect, from an address.
#[derive(Clone, Debug, PartialEq)]
struct Config {
    host: String,
    port: u16,
    user: String,
    database: Option<String>,
    tls: Tls,
    connect_timeout: Duration,
}

/// An address's configuration (`mysql://[user@]host[:port][/database][?ssl-mode=…&ssl-ca=…]`),
/// with the MySQL client's defaults (`localhost`, port 3306, the login name) for what it leaves
/// out.
fn config(address: &str) -> Result<Config> {
    let bad = |m: &str| DataError::Format(format!("the connection: {m}"));
    let (public, _) = split_password(address).ok_or_else(|| bad("not a mysql:// address"))?;
    let (_, rest) = public.split_once("://").ok_or_else(|| bad("not a mysql:// address"))?;
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (user, hostport) = match super::pgconn::userinfo_end(rest) {
        Some(at) => (rest.get(..at).map(super::pgconn::percent_decode), rest.get(at + 1..).unwrap_or("")),
        None => (None, rest),
    };
    let hostport = hostport.split('/').next().unwrap_or("");
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        let (h, after) = v6.split_once(']').ok_or_else(|| bad("an unterminated [address]"))?;
        (h.to_string(), after.strip_prefix(':'))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (hostport.to_string(), None),
        }
    };
    let port = match port.filter(|p| !p.is_empty()) {
        Some(p) => p.parse().map_err(|_| bad(&format!("port '{p}'")))?,
        None => 3306,
    };
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut mode = None;
    let mut ca = None;
    let mut connect_timeout = CONNECT_TIMEOUT;
    for kv in query.split('&').filter(|kv| !kv.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        let v = super::pgconn::percent_decode(v);
        match k.to_ascii_lowercase().replace('_', "-").as_str() {
            "ssl-mode" | "sslmode" => mode = Some(v.to_ascii_lowercase().replace('-', "_")),
            "ssl-ca" | "sslrootcert" => ca = Some(v),
            "connect-timeout" => {
                // Zero or less is no limit of its own, so the default applies.
                if let Ok(s) = v.trim().parse::<u64>()
                    && s > 0
                {
                    connect_timeout = Duration::from_secs(s);
                }
            }
            _ => {}
        }
    }
    let tls = match mode.as_deref() {
        Some("disabled" | "disable") => Tls::Disable,
        Some("preferred" | "prefer") | None => Tls::Prefer,
        Some("required" | "require") => Tls::Require,
        Some(m @ ("verify_ca" | "verify_identity" | "verify_full")) => {
            Tls::Verified { ca: ca.filter(|c| !c.is_empty() && c != "system").map(std::path::PathBuf::from), identity: m != "verify_ca" }
        }
        Some(other) => return Err(bad(&format!("ssl-mode '{other}'"))),
    };
    Ok(Config {
        host: if host.is_empty() { "localhost".into() } else { host },
        port,
        user: user.filter(|u| !u.is_empty()).or_else(|| env("USER")).or_else(|| env("USERNAME")).unwrap_or_else(|| "root".into()),
        database: database_name(&public),
        tls,
        connect_timeout,
    })
}

// ---------------------------------------------------------------------------------------------
// Connections

/// Which server: their SQL differs in timeouts and axis order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Server {
    mariadb: bool,
    major: u32,
    minor: u32,
}

impl Server {
    fn from_version(v: &str) -> Server {
        let mut parts = v.split(['.', '-']).map(|p| p.trim().parse().unwrap_or(0));
        let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
        Server { mariadb: v.to_ascii_lowercase().contains("mariadb"), major, minor }
    }

    /// Whether it has window functions (MySQL 8, MariaDB 10.2), which number samples and keyless
    /// tables.
    fn windows(self) -> bool {
        if self.mariadb { (self.major, self.minor) >= (10, 2) } else { self.major >= 8 }
    }

    /// MySQL 8 reads and writes geographic coordinates latitude first unless asked otherwise.
    fn axis_option(self) -> &'static str {
        if !self.mariadb && self.major >= 8 { ", 'axis-order=long-lat'" } else { "" }
    }

    /// A `SELECT` that times out after `secs` on the server.
    fn timed(self, select: &str, secs: u64) -> String {
        if self.mariadb {
            format!("SET STATEMENT max_statement_time = {secs} FOR {select}")
        } else {
            let rest = select.strip_prefix("SELECT ").unwrap_or(select);
            format!("SELECT /*+ MAX_EXECUTION_TIME({}) */ {rest}", secs.saturating_mul(1000))
        }
    }

    /// A `SELECT` the server lets run however long it takes, its session's timeout lifted for it
    /// alone: MariaDB's none, MySQL's longest (its hint of none keeps the session's).
    fn untimed(self, select: &str) -> String {
        // Callers pass a `SELECT`, which MySQL's hint follows.
        debug_assert!(select.starts_with("SELECT "), "{select}");
        if self.mariadb {
            format!("SET STATEMENT max_statement_time = 0 FOR {select}")
        } else {
            let rest = select.strip_prefix("SELECT ").unwrap_or(select);
            format!("SELECT /*+ MAX_EXECUTION_TIME({}) */ {rest}", u32::MAX)
        }
    }

    /// Whether an error is a statement timing out.
    fn timed_out(e: &mysql::Error) -> bool {
        // MySQL's ER_QUERY_TIMEOUT, MariaDB's ER_STATEMENT_TIMEOUT.
        matches!(e, mysql::Error::MySqlError(m) if m.code == 3024 || m.code == 1969)
    }
}

/// The shared client, and whether it was opened without TLS.
struct SharedClient {
    conn: mysql::Conn,
    plain: bool,
}

/// A connection to a server, shared by every layer read from it. Its statements run one at a
/// time: a slow read holds up the other layers of that server until it ends or times out. A walk
/// has a client of its own ([`Conn::walk`]).
pub struct Conn {
    config: Config,
    password: Option<String>,
    server: Server,
    /// Whether the connection isn't encrypted (`DISABLED`, or `PREFERRED` when the server offered
    /// no TLS).
    plain: std::sync::atomic::AtomicBool,
    client: Mutex<Option<SharedClient>>,
}

fn err(e: mysql::Error) -> DataError {
    // The server's own message (a missing table, a refused password) rather than its code.
    match e {
        mysql::Error::MySqlError(m) if matches!(m.code, 1045 | 1698) => DataError::Login(m.message),
        mysql::Error::MySqlError(m) => DataError::Format(m.message),
        e => DataError::Format(e.to_string()),
    }
}

/// Whether an error means the connection went away while it was idle (a server restart, its idle
/// timeout, a killed session), so the statement is worth running once more on a new one. A
/// timeout isn't: the statement would only be slow again.
fn dropped(e: &mysql::Error) -> bool {
    use std::io::ErrorKind as K;
    let gone = |io: &std::io::Error| {
        matches!(io.kind(), K::BrokenPipe | K::ConnectionReset | K::ConnectionAborted | K::UnexpectedEof | K::NotConnected)
    };
    match e {
        mysql::Error::IoError(io) => gone(io),
        // The packet codec's own wraps the I/O error.
        mysql::Error::CodecError(c) => std::error::Error::source(c).and_then(|s| s.downcast_ref::<std::io::Error>()).is_some_and(gone),
        // MySQL's idle disconnect (ER_CLIENT_INTERACTION_TIMEOUT), MariaDB's killed connection
        // and a server shutting down.
        mysql::Error::MySqlError(m) => matches!(m.code, 4031 | 1927 | 1053),
        _ => false,
    }
}

/// Whether a connection can't be used after an error: anything but the server's own answer
/// leaves the protocol in an unknown state.
fn broken(e: &mysql::Error) -> bool {
    dropped(e) || !matches!(e, mysql::Error::MySqlError(_) | mysql::Error::FromValueError(_) | mysql::Error::FromRowError(_))
}

impl Conn {
    fn is_plain(&self) -> bool {
        self.plain.load(std::sync::atomic::Ordering::Acquire)
    }

    fn has_open_client(&self) -> bool {
        match self.client.try_lock() {
            Ok(guard) => guard.is_some(),
            // A connection actively running a query holds `client`; treat it as open rather than
            // blocking the global `live()` pool lock.
            Err(std::sync::TryLockError::WouldBlock) => true,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner().is_some(),
        }
    }

    fn reconnect_cfg(&self) -> Config {
        let mut cfg = self.config.clone();
        if !self.is_plain() && cfg.tls == Tls::Prefer {
            cfg.tls = Tls::Require;
        }
        cfg
    }

    /// A new client in place of one that dropped. An encrypted `Prefer` session reconnects as
    /// `Require`, so the driver never falls back to sending the password or session statements
    /// in cleartext; whether it is encrypted is kept for the next one.
    fn reopen(&self) -> Result<(mysql::Conn, bool)> {
        let ((client, _), plain) = open_client(&self.reconnect_cfg(), self.password.as_deref())?;
        if !plain {
            // Never back to unencrypted, so clients opened at once can't undo it.
            self.plain.store(false, std::sync::atomic::Ordering::Release);
        } else if !self.is_plain() {
            return Err(DataError::Format(
                "the server no longer offers TLS: connect again with Home › Add › Add Data › Database… to accept that".into(),
            ));
        }
        Ok((client, plain))
    }

    /// Runs `f` with the client, connecting again when the connection dropped: a drop shows only
    /// when it is used, so `f` runs once more on a new one.
    fn with<T>(&self, mut f: impl FnMut(&mut mysql::Conn) -> std::result::Result<T, mysql::Error>) -> Result<T> {
        let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
        for attempt in 0..2 {
            // A shared client opened in cleartext is retired once another client upgraded this
            // connection to TLS, so later reads don't reuse plaintext while `is_plain()` is false.
            if guard.as_ref().is_some_and(|c| c.plain && !self.is_plain()) {
                *guard = None;
            }
            if guard.is_none() {
                let (conn, plain) = self.reopen()?;
                *guard = Some(SharedClient { conn, plain });
            }
            let client = &mut guard.as_mut().ok_or_else(|| DataError::Format("not connected".into()))?.conn;
            match f(client) {
                Ok(v) => return Ok(v),
                Err(e) if attempt == 0 && dropped(&e) => *guard = None,
                Err(e) => {
                    if broken(&e) {
                        *guard = None;
                    }
                    return Err(err(e).redact_secret(self.password.as_deref().unwrap_or("")));
                }
            }
        }
        Err(DataError::Format("not connected".into()))
    }
}

impl Conn {
    /// Runs `f` once, for a walk that hands on rows as it reads them and so can't run again, on a
    /// client of its own, opened for it and closed after, so the server's other layers read
    /// meanwhile. When none opens (the server at its connection limit, say), `f` runs on the
    /// shared client, which those reads then wait for: a shared client that dropped while idle is
    /// found by a ping first and opened again, and one that fails is let go, the next statement
    /// connecting again.
    fn walk<T>(&self, f: impl FnOnce(&mut mysql::Conn) -> Result<T>) -> Result<T> {
        let redact = |e: DataError| e.redact_secret(self.password.as_deref().unwrap_or(""));
        // `progress::check()` runs right after the sign-in, so no statement is sent if Cancel was
        // pressed as it ended.
        if let Ok((mut own, _)) = self.reopen() {
            crate::progress::check()?;
            return f(&mut own).map_err(redact);
        }
        crate::progress::check()?;
        let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_some_and(|c| c.plain && !self.is_plain()) || guard.as_mut().is_some_and(|c| c.conn.ping().is_err()) {
            *guard = None;
        }
        if guard.is_none() {
            let (conn, plain) = self.reopen()?;
            *guard = Some(SharedClient { conn, plain });
        }
        let client = &mut guard.as_mut().ok_or_else(|| DataError::Format("not connected".into()))?.conn;
        let r = f(client).map_err(redact);
        if r.is_err() {
            *guard = None;
        }
        r
    }

    /// Stops the statement connection `id` is running (`KILL QUERY`, which a connection's own
    /// user may run), from a connection of its own, opened for it and closed after, the
    /// connection's connect timeout bounding each step (connecting, and the server's answer).
    /// When none opens (the server at its connection limit, say), the shared client sends it, if
    /// it is open and no statement holds it, waiting for the answer as for any statement (up to
    /// the 150 s read timeout). Returns true if the kill succeeded, so a walk lets go of its
    /// result after it, and the rest of that result reads only until the statement stops.
    /// Otherwise nothing is stopped: that result is read to its end before the walk returns.
    fn kill_query(&self, id: u32) -> bool {
        let cfg = self.reconnect_cfg();
        let kill = format!("KILL QUERY {id}");
        if let Ok((mut own, _)) = connect_tls(&cfg, self.password.as_deref(), cfg.connect_timeout) {
            return own.query_drop(kill).is_ok();
        }
        // Never waited for: a walk on the shared client holds it itself.
        let mut guard = match self.client.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return false,
        };
        if guard.as_ref().is_some_and(|c| c.plain && !self.is_plain()) {
            // Don't send a query over a plaintext shared client once the connection upgraded to TLS.
            *guard = None;
            return false;
        }
        let Some(shared) = guard.as_mut() else { return false };
        let sent = shared.conn.query_drop(kill);
        // As in `with`: a client left in an unknown state is let go.
        if sent.as_ref().is_err_and(broken) {
            *guard = None;
        }
        sent.is_ok()
    }
}

/// Connects, with TLS as the configuration says (`Prefer`: TLS, and without only when the server
/// offers none, said in the second value), and sets the session read only with a statement
/// timeout.
fn open_client(config: &Config, password: Option<&str>) -> Result<((mysql::Conn, Server), bool)> {
    connect_client(config, password).map_err(|e| e.redact_secret(password.unwrap_or("")))
}

/// [`sign_in`], on a thread of its own: the driver doesn't look at Cancel, which is looked at here
/// every 100 ms meanwhile. A sign-in given up ends by itself, at its read timeout at the latest,
/// and its connection is closed then. Without a thread it is waited for here.
fn connect_client(config: &Config, password: Option<&str>) -> Result<((mysql::Conn, Server), bool)> {
    crate::progress::check()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let (own, secret) = (config.clone(), password.map(str::to_string));
    let started = std::thread::Builder::new().name("mysql sign-in".into()).spawn(move || {
        let _ = tx.send(sign_in(&own, secret.as_deref()));
    });
    if started.is_err() {
        return sign_in(config, password);
    }
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(signed_in) => return signed_in,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => crate::progress::check()?,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(DataError::Format("the sign-in ended without an answer".into()));
            }
        }
    }
}

fn sign_in(config: &Config, password: Option<&str>) -> Result<((mysql::Conn, Server), bool)> {
    let (c, plain) = connect_tls(config, password, Duration::from_secs(STATEMENT_TIMEOUT + 30))?;
    Ok((session(c)?, plain))
}

/// Connects, with TLS as the configuration says, without setting up the session, waiting at most
/// `waits` for the server to answer or take what is sent.
fn connect_tls(config: &Config, password: Option<&str>, waits: Duration) -> Result<(mysql::Conn, bool)> {
    super::tls_provider();
    let base = mysql::OptsBuilder::new()
        .ip_or_hostname(Some(config.host.clone()))
        .tcp_port(config.port)
        .user(Some(config.user.clone()))
        .pass(password.map(str::to_string))
        .db_name(config.database.clone())
        .tcp_connect_timeout(Some(config.connect_timeout))
        .read_timeout(Some(waits))
        .write_timeout(Some(waits))
        // A host named `localhost` would otherwise be reached through the server's socket.
        .prefer_socket(false)
        // A server asking for a local file (`LOAD DATA LOCAL INFILE`) is refused, whatever the
        // client's default.
        .local_infile_handler(Some(mysql::LocalInfileHandler::new(|_, _| {
            Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "RustGIS sends the server no local file"))
        })));
    let unchecked = mysql::SslOpts::default().with_danger_accept_invalid_certs(true);
    let attempts: Vec<Option<mysql::SslOpts>> = match &config.tls {
        Tls::Disable => vec![None],
        Tls::Prefer => vec![Some(unchecked), None],
        Tls::Require => vec![Some(unchecked)],
        Tls::Verified { ca, identity } => {
            if let Some(file) = ca {
                super::read_ca_roots("ssl-ca", file, super::CaDer::Fallback)?;
            }
            let ssl = mysql::SslOpts::default().with_danger_skip_domain_validation(!identity);
            vec![Some(match ca {
                Some(file) => ssl.with_root_cert_path(Some(file.clone())),
                None => ssl,
            })]
        }
    };
    let mut last = None;
    for ssl in attempts {
        let plain = ssl.is_none();
        match mysql::Conn::new(base.clone().ssl_opts(ssl)) {
            Ok(c) => return Ok((c, plain)),
            // Without TLS only when the server says it has none: any other failure (a refused or
            // broken handshake, which someone in the middle could cause) doesn't fall back to
            // sending the password in the clear.
            Err(e @ mysql::Error::DriverError(mysql::DriverError::TlsNotSupported)) => last = Some(e),
            Err(e) => return Err(err(e)),
        }
    }
    Err(last.map(err).unwrap_or_else(|| DataError::Format("not connected".into())))
}

/// What opening a table notes when the connection isn't encrypted or doesn't check the server's
/// certificate.
fn tls_note(tls: &Tls, plain: bool) -> Option<&'static str> {
    match tls {
        Tls::Disable => Some("the connection isn't encrypted (ssl-mode=DISABLED)"),
        Tls::Prefer if plain => Some("the connection isn't encrypted: the server offers no TLS (ssl-mode=REQUIRED refuses such a server)"),
        Tls::Prefer | Tls::Require => Some("the server's certificate isn't checked (ssl-mode=VERIFY_IDENTITY checks it)"),
        Tls::Verified { identity: true, .. } => None,
        Tls::Verified { identity: false, .. } => {
            Some("the server's host name isn't checked against its certificate (ssl-mode=VERIFY_IDENTITY checks it)")
        }
    }
}

/// Sets up a new connection's session: read only, `TIMESTAMP` values in UTC, and a statement
/// timeout where the server has one; with which server it is.
fn session(mut c: mysql::Conn) -> Result<(mysql::Conn, Server)> {
    let version: Option<String> = c.query_first("SELECT VERSION()").map_err(err)?;
    let server = Server::from_version(version.as_deref().unwrap_or(""));
    let timeout = if server.mariadb {
        format!("SET SESSION max_statement_time = {STATEMENT_TIMEOUT}")
    } else {
        format!("SET SESSION max_execution_time = {}", STATEMENT_TIMEOUT * 1000)
    };
    c.query_drop("SET SESSION TRANSACTION READ ONLY").map_err(err)?;
    // `TIMESTAMP` values in UTC, so they read as instants whatever the server's zone. Unlike the
    // timeout, required: without it they'd be read in the server's zone and labelled UTC.
    c.query_drop("SET SESSION time_zone = '+00:00'").map_err(err)?;
    // MySQL 5.7 and older MariaDB have neither: their statements end with the read timeout.
    let _ = c.query_drop(timeout);
    Ok((c, server))
}

/// A live connection: its address and the password it was opened with.
type Live = (String, Option<String>, Weak<Conn>);

/// Live connections, so layers of one server share one.
fn live() -> &'static Mutex<Vec<Live>> {
    static L: OnceLock<Mutex<Vec<Live>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

fn find_live(live: &mut Vec<Live>, address: &str, password: &Option<String>) -> Option<Arc<Conn>> {
    live.retain(|(_, _, w)| w.strong_count() > 0);
    live.iter().filter(|(a, p, _)| a == address && p == password).find_map(|(_, _, w)| w.upgrade().filter(|c| c.has_open_client()))
}

fn finish_live(live: &mut Vec<Live>, address: &str, password: Option<String>, conn: Arc<Conn>) -> Arc<Conn> {
    let want_plain = conn.is_plain();
    live.retain(|(_, _, w)| w.strong_count() > 0);
    if let Some(c) = live
        .iter()
        .filter(|(a, p, _)| a == address && *p == password)
        .find_map(|(_, _, w)| w.upgrade().filter(|c| c.has_open_client() && c.is_plain() == want_plain))
    {
        return c;
    }
    live.retain(|(a, p, w)| {
        if a != address || *p != password {
            return true;
        }
        w.upgrade().is_some_and(|c| c.has_open_client() && c.is_plain() == want_plain)
    });
    live.push((address.to_string(), password, Arc::downgrade(&conn)));
    conn
}

/// Connects to a database (`address`: a `mysql://` or `mariadb://` address as
/// [`super::duckdb::Database::Mysql`] holds it, without its password), or shares a connection
/// already open to it.
///
/// The password is the one remembered for it this session. When `ask` (the user is adding the
/// database), the MySQL client's `MYSQL_PWD` serves too; a project opening never hands it to the
/// server it names.
pub fn connect(address: &str, ask: bool) -> Result<Arc<Conn>> {
    connect_with(address, ask, None)
}

/// Connects to a database as the user adding it ([`connect`] with `ask`), with `password` when
/// given: one typed for this add, not whatever was remembered for the address since (another
/// add of it may have been asked for meanwhile).
pub fn connect_given(address: &str, password: Option<&str>) -> Result<Arc<Conn>> {
    connect_with(address, true, password)
}

fn connect_with(address: &str, ask: bool, given: Option<&str>) -> Result<Arc<Conn>> {
    let config = config(address)?;
    let password = super::duckdb::password_for("mysql", address, ask, given);
    if let Some(c) = find_live(&mut live().lock().unwrap_or_else(|e| e.into_inner()), address, &password) {
        return Ok(c);
    }
    // Connecting can take as long as the timeout: other connections don't wait for it.
    let ((client, server), plain) = open_client(&config, password.as_deref())?;
    let conn = Arc::new(Conn {
        config,
        password: password.clone(),
        server,
        plain: std::sync::atomic::AtomicBool::new(plain),
        client: Mutex::new(Some(SharedClient { conn: client, plain })),
    });
    let mut live = live().lock().unwrap_or_else(|e| e.into_inner());
    Ok(finish_live(&mut live, address, password, conn))
}

// ---------------------------------------------------------------------------------------------
// Tables

/// A geometry column of a table or view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    /// Its database (MySQL's schema).
    pub schema: String,
    pub name: String,
    pub column: String,
    /// The column's type (`point`, `multipolygon`, `geometry`…).
    pub kind: String,
    /// Whether the schema is the one the connection names (its label then leaves it out).
    pub current: bool,
    /// Whether the table has other geometry columns (its label then names the column).
    pub several: bool,
}

impl Table {
    /// Its name: with its schema unless that is the connection's, and `:column` when it has
    /// several.
    pub fn label(&self) -> String {
        let base = if self.current { self.name.clone() } else { format!("{}.{}", self.schema, self.name) };
        if self.several { format!("{base}:{}", self.column) } else { base }
    }

    /// Whether `name` (`table`, `schema.table`, either with `:column`, any case) names it.
    pub fn is_named(&self, name: &str) -> bool {
        let (table, column) = match name.rsplit_once(':') {
            Some((t, c)) => (t, Some(c)),
            None => (name, None),
        };
        let full = format!("{}.{}", self.schema, self.name);
        let table_ok = table.eq_ignore_ascii_case(&self.name) || table.eq_ignore_ascii_case(&full);
        table_ok && column.is_none_or(|c| c.eq_ignore_ascii_case(&self.column))
    }

    fn sql_from(&self) -> String {
        format!("{}.{}", ident(&self.schema), ident(&self.name))
    }

    /// The geometry families its type holds; `None` for `geometry` and collections (any).
    fn declared_family(&self) -> Option<Family> {
        family_of(&self.kind)
    }
}

/// The family of a column type (`multipolygon`, `point`…).
fn family_of(kind: &str) -> Option<Family> {
    let k = kind.to_ascii_lowercase();
    match k.strip_prefix("multi").unwrap_or(&k) {
        "point" => Some(Family::Points),
        "linestring" => Some(Family::Lines),
        "polygon" => Some(Family::Polygons),
        _ => None,
    }
}

fn geometry_type(f: Option<Family>) -> GeometryType {
    match f {
        Some(Family::Points) => GeometryType::Point,
        Some(Family::Lines) => GeometryType::Polyline,
        Some(Family::Polygons) => GeometryType::Polygon,
        None => GeometryType::None,
    }
}

/// An SQL identifier.
fn ident(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}

/// Text of a value as the text protocol sends it (or a number, as the binary one does).
fn text_of(v: &mysql::Value) -> Option<String> {
    match v {
        mysql::Value::NULL => None,
        mysql::Value::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
        mysql::Value::Int(i) => Some(i.to_string()),
        mysql::Value::UInt(u) => Some(u.to_string()),
        mysql::Value::Float(f) => Some(f.to_string()),
        mysql::Value::Double(f) => Some(f.to_string()),
        other => Some(other.as_sql(true).trim_matches('\'').to_string()),
    }
}

fn int_of(v: &mysql::Value) -> Option<i64> {
    match v {
        mysql::Value::Int(i) => Some(*i),
        mysql::Value::UInt(u) => i64::try_from(*u).ok(),
        mysql::Value::Double(f) if f.fract() == 0.0 && f.abs() < 9.0e18 => Some(*f as i64),
        other => text_of(other)?.trim().parse().ok(),
    }
}

/// A row's id: a key's bits, unsigned (a negative key and one past `i64::MAX` alike).
fn id_of(v: &mysql::Value) -> Option<u64> {
    match v {
        mysql::Value::Int(i) => Some(i.cast_unsigned()),
        mysql::Value::UInt(u) => Some(*u),
        other => {
            let t = text_of(other)?;
            let t = t.trim();
            t.parse::<u64>().ok().or_else(|| t.parse::<i64>().ok().map(i64::cast_unsigned))
        }
    }
}

fn float_of(v: &mysql::Value) -> Option<f64> {
    match v {
        mysql::Value::Float(f) => Some(f64::from(*f)),
        mysql::Value::Double(f) => Some(*f),
        mysql::Value::Int(i) => Some(*i as f64),
        mysql::Value::UInt(u) => Some(*u as f64),
        other => text_of(other)?.trim().parse().ok(),
    }
    .filter(|f: &f64| f.is_finite())
}

fn at(r: &mysql::Row, i: usize) -> &mysql::Value {
    r.as_ref(i).unwrap_or(&mysql::Value::NULL)
}

fn cell_wkb(value: &mysql::Value) -> Option<&[u8]> {
    match value {
        mysql::Value::Bytes(body) => Some(body),
        _ => None,
    }
}

/// The geometry columns of the connection's database (of every database but the server's own
/// when it names none).
pub fn tables(conn: &Conn) -> Result<Vec<Table>> {
    let types: Vec<String> = GEOMETRY_TYPES.iter().map(|t| format!("'{t}'")).collect();
    let system: Vec<String> = SYSTEM_SCHEMAS.iter().map(|t| format!("'{t}'")).collect();
    let sql = format!(
        "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, DATA_TYPE, TABLE_SCHEMA = DATABASE() FROM information_schema.COLUMNS \
         WHERE LOWER(DATA_TYPE) IN ({}) AND TABLE_SCHEMA NOT IN ({}) AND (DATABASE() IS NULL OR TABLE_SCHEMA = DATABASE()) \
         ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION LIMIT {LIST_LIMIT}",
        types.join(", "),
        system.join(", ")
    );
    let rows: Vec<mysql::Row> = conn.with(|c| c.query(sql.as_str()))?;
    let mut out: Vec<Table> = rows
        .iter()
        .filter_map(|r| {
            Some(Table {
                schema: text_of(at(r, 0))?,
                name: text_of(at(r, 1))?,
                column: text_of(at(r, 2))?,
                kind: text_of(at(r, 3))?.to_ascii_lowercase(),
                current: int_of(at(r, 4)) == Some(1),
                several: false,
            })
        })
        .collect();
    let mut columns: std::collections::HashMap<(String, String), usize> = std::collections::HashMap::new();
    for t in &out {
        *columns.entry((t.schema.clone(), t.name.clone())).or_default() += 1;
    }
    for t in &mut out {
        t.several = columns.get(&(t.schema.clone(), t.name.clone())).is_some_and(|n| *n > 1);
    }
    Ok(out)
}

/// The table named `name` (`table`, `schema.table`, `…:column`).
pub fn find_table(conn: &Conn, name: &str) -> Result<Table> {
    let all = tables(conn)?;
    all.iter()
        .find(|t| t.label().eq_ignore_ascii_case(name))
        .or_else(|| all.iter().find(|t| t.is_named(name)))
        .cloned()
        .ok_or_else(|| DataError::Format(format!("no table '{name}' with a geometry column")))
}

/// The geometry families a table holds: its column type's, or for a `geometry` column those its
/// rows have (a layer each).
pub fn families(conn: &Conn, table: &Table) -> Result<Vec<Family>> {
    if let Some(f) = table.declared_family() {
        return Ok(vec![f]);
    }
    let g = ident(&table.column);
    let sql =
        conn.server.timed(&format!("SELECT DISTINCT ST_Dimension({g}) FROM {} WHERE {g} IS NOT NULL", table.sql_from()), PROBE_TIMEOUT);
    // A scan of the table, bounded like the other probes. Past that, the rows may hold any type:
    // a layer each, those without rows left out when they open (by their count).
    let rows: Option<Vec<mysql::Row>> = conn.with(|c| match c.query(sql.as_str()) {
        Err(e) if Server::timed_out(&e) => Ok(None),
        r => r.map(Some),
    })?;
    let Some(rows) = rows else {
        return Ok(vec![Family::Points, Family::Lines, Family::Polygons]);
    };
    let mut out: Vec<Family> = rows
        .iter()
        .filter_map(|r| match int_of(at(r, 0))? {
            0 => Some(Family::Points),
            1 => Some(Family::Lines),
            2 => Some(Family::Polygons),
            _ => None,
        })
        .collect();
    out.sort_by_key(|f| *f as u8);
    out.dedup();
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// The source

/// One geometry column of a table (one family of it, for a column of mixed types), read live.
#[derive(Clone)]
pub struct MysqlSource {
    info: SourceInfo,
    conn: Arc<Conn>,
    table: Table,
    /// The family read, for a column of mixed types.
    family: Option<Family>,
    /// The SRID the column's values carry.
    raw_srid: u32,
    /// Whether the column fixes its SRID (else only rows in `raw_srid` are read).
    constrained: bool,
    /// The expression of each column read: the id, the geometry (as WKB), then the fields.
    select: Vec<String>,
    /// Whether the id is the rows' number as read (no key).
    numbered: bool,
    /// The order rows are numbered in for a sample: the key's, so a sample keeps the same rows
    /// from one read to the next (none without one).
    order: String,
    /// The table's columns a sample numbers and reads (`t.`-qualified): the geometry and the
    /// fields, not every column of every matching row.
    numbered_cols: String,
    /// What sets the names a read adds (the row number and the count) apart from the table's
    /// columns ([`internal_tag`]).
    tag: String,
    reproject: Reproject,
    /// How each field is compared on the server, `None` for one that isn't ([`compared`]).
    columns: Vec<Option<pg_where::Column>>,
    /// The part of a definition query this source applies as it reads ([`FeatureSource::narrowed`]).
    pushed: Option<Arc<pg_where::Where>>,
}

impl std::fmt::Debug for MysqlSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MysqlSource").field("table", &self.table).field("family", &self.family).finish_non_exhaustive()
    }
}

/// How a column of a MySQL type is read: as itself or cast. `None` leaves it out (geometry,
/// binary).
fn field_cast(data_type: &str, column_type: &str, col: &str) -> Option<(FieldType, String)> {
    let t = data_type.to_ascii_lowercase();
    if GEOMETRY_TYPES.contains(&t.as_str()) || t.contains("blob") || t.contains("binary") {
        return None;
    }
    Some(match t.as_str() {
        // MySQL's `BOOLEAN` is `tinyint(1)`.
        "tinyint" if column_type.to_ascii_lowercase().starts_with("tinyint(1)") => (FieldType::Boolean, col.to_string()),
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint" | "year" => (FieldType::Integer, col.to_string()),
        "bit" => (FieldType::Integer, format!("CAST({col} AS UNSIGNED)")),
        "float" | "double" | "real" | "decimal" | "numeric" => (FieldType::Double, col.to_string()),
        // As ISO text, which a date field parses: a `DATETIME` is a wall-clock time, a
        // `TIMESTAMP` an instant, given in UTC (the session's zone).
        "date" => (FieldType::Date, format!("CAST({col} AS CHAR)")),
        "datetime" => (FieldType::DateTime, format!("CAST({col} AS CHAR)")),
        "timestamp" => (FieldType::DateTime, format!("CONCAT(CAST({col} AS CHAR), 'Z')")),
        _ => (FieldType::Text, format!("CAST({col} AS CHAR)")),
    })
}

/// How a field of a MySQL type, read as `read` ([`field_cast`]), is compared on the server by a
/// definition query, exactly as the layer compares the value it reads; `None` for one that isn't.
/// Whole numbers as themselves, but for a `BIGINT UNSIGNED`, whose largest values are read as
/// floats. Decimals as the number their text gives, which is what the layer reads (the text
/// protocol). Not a `FLOAT` or `DOUBLE`: whether the server writes its text for `CAST` as it sends
/// it can't be checked here, and a term sent is never checked again. Text as read.
fn compared(data_type: &str, column_type: &str, read: &str) -> Option<pg_where::Column> {
    let t = data_type.to_ascii_lowercase();
    let column_type = column_type.to_ascii_lowercase();
    let (sql, kind) = match t.as_str() {
        "tinyint" if column_type.starts_with("tinyint(1)") => return None,
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" => (read.to_string(), Kind::Int),
        "bigint" if !column_type.contains("unsigned") => (read.to_string(), Kind::Int),
        "decimal" | "numeric" => (format!("(CAST({read} AS CHAR) + 0e0)"), Kind::Float),
        "bigint" | "float" | "double" | "real" | "year" | "bit" | "date" | "datetime" | "timestamp" => return None,
        _ => (read.to_string(), Kind::Text),
    };
    Some(pg_where::Column { sql, kind })
}

impl MysqlSource {
    /// Opens a table's geometry column (`family`: the one family to read of a column of mixed
    /// types). `crs` (`EPSG:…`) is the coordinate system of a geometry whose SRID is 0.
    pub fn open(conn: Arc<Conn>, table: Table, family: Option<Family>, crs: Option<&str>) -> Result<Self> {
        let mut notes = crate::loss::Notes::new();
        let g = ident(&table.column);
        let from = table.sql_from();
        let server = conn.server;
        // Samples and keyless tables are numbered with window functions.
        if !server.windows() {
            return Err(DataError::Unsupported("MySQL tables are read from MySQL 8 or MariaDB 10.2 and later".into()));
        }
        // The SRID: the column's (MySQL 8's per column; MariaDB's `REF_SYSTEM_ID`, its 0 for
        // none), else its rows'.
        let declared_sql = if server.mariadb {
            "SELECT NULLIF(SRID, 0) FROM information_schema.GEOMETRY_COLUMNS WHERE G_TABLE_SCHEMA = ? AND G_TABLE_NAME = ? AND G_GEOMETRY_COLUMN = ?"
        } else {
            "SELECT SRS_ID FROM information_schema.ST_GEOMETRY_COLUMNS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND COLUMN_NAME = ?"
        };
        // (MySQL 5.7 has neither: the rows' then.)
        let declared: Option<u32> =
            match conn.with(|c| c.exec_first::<Option<u32>, _, _>(declared_sql, (&table.schema, &table.name, &table.column))) {
                Ok(d) => d.flatten(),
                Err(e) => {
                    notes.push(format!("the column's coordinate system couldn't be read ({e}): the first row's is used"));
                    None
                }
            };
        let raw_srid = match declared {
            Some(s) => s,
            None => {
                let base = format!("SELECT ST_SRID({g}) FROM {from} WHERE {g} IS NOT NULL");
                let scoped = family.filter(|_| table.declared_family().is_none()).map(|family| {
                    let dimension = match family {
                        Family::Points => 0,
                        Family::Lines => 1,
                        Family::Polygons => 2,
                    };
                    server.timed(&format!("{base} AND ST_Dimension({g}) = {dimension} LIMIT 1"), PROBE_TIMEOUT)
                });
                let row = if let Some(sql) = scoped {
                    // Bounded like the other opening probes: when `families()` timed out on a
                    // large table and guessed all three families, an absent family falls back to
                    // the first non-null row instead of failing open.
                    let first: Option<Option<Option<u32>>> = conn.with(|c| match c.query_first(sql.as_str()) {
                        Err(e) if Server::timed_out(&e) => Ok(None),
                        result => result.map(Some),
                    })?;
                    match first {
                        Some(row) => row,
                        None => conn.with(|c| c.query_first::<Option<u32>, _>(format!("{base} LIMIT 1")))?,
                    }
                } else {
                    conn.with(|c| c.query_first::<Option<u32>, _>(format!("{base} LIMIT 1")))?
                };
                row.flatten().unwrap_or(0)
            }
        };
        let constrained = declared.is_some();
        let mut srid = raw_srid;
        if srid == 0 {
            match crs.map(str::trim).filter(|c| !c.is_empty()) {
                Some(given) => {
                    let (code, note) = super::given_epsg(given)?;
                    srid = u32::from(code);
                    notes.extend(note);
                }
                None => notes.push(crate::loss::Note::loss(
                    crate::loss::LossCode::AssumedCrs,
                    "the geometry doesn't say its coordinate system; read as longitude/latitude (add it again with \"crs\", such as EPSG:2263)",
                )),
            }
        }
        if let Some(note) = tls_note(&conn.config.tls, conn.is_plain()) {
            notes.push(note);
        }
        let reproject = Reproject::from_epsg(Some(srid), &mut notes);
        let wkb = format!("ST_AsBinary({g}{})", server.axis_option());

        // The columns: a single integer primary key gives the ids.
        let cols: Vec<mysql::Row> = conn.with(|c| {
            c.exec(
                "SELECT COLUMN_NAME, DATA_TYPE, COLUMN_TYPE, COLUMN_KEY FROM information_schema.COLUMNS \
                 WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION",
                (&table.schema, &table.name),
            )
        })?;
        let mut fields = Vec::new();
        let mut casts = Vec::new();
        let mut columns = Vec::new();
        let mut left_out = Vec::new();
        // (The key, an integer, is among the fields.)
        let mut raw = vec![format!("t.{}", ident(&table.column))];
        let mut keys = Vec::new();
        for r in &cols {
            let (Some(name), Some(ty), Some(column_type), key) =
                (text_of(at(r, 0)), text_of(at(r, 1)), text_of(at(r, 2)), text_of(at(r, 3)))
            else {
                continue;
            };
            if key.as_deref() == Some("PRI") {
                keys.push((name.clone(), ty.to_ascii_lowercase()));
            }
            if name == table.column {
                continue;
            }
            if let Some((ft, cast)) = field_cast(&ty, &column_type, &ident(&name)) {
                columns.push(compared(&ty, &column_type, &cast));
                casts.push(cast);
                raw.push(format!("t.{}", ident(&name)));
                fields.push(Field::new(name, ft));
            } else {
                left_out.push((name, ty));
            }
        }
        notes.extend(super::columns_note(&left_out, super::NO_FIELD_FOR));
        let pk = match keys.as_slice() {
            [(k, ty)] if matches!(ty.as_str(), "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint") => Some(k.clone()),
            _ => None,
        };
        // Ids stable between reads: the key; without one, the rows are numbered as read.
        let numbered = pk.is_none();
        if numbered {
            notes.push("no single-column integer key: features are numbered as read, so their ids can change from one read to the next");
        }
        let order = pk.as_deref().map(|k| format!("ORDER BY t.{}", ident(k))).unwrap_or_default();
        let tag = internal_tag(&cols.iter().filter_map(|r| text_of(at(r, 0))).collect::<Vec<_>>());
        let id = pk.map(|k| ident(&k)).unwrap_or_else(|| format!("`rustgis rn{tag}`"));
        let mut select = vec![id, wkb];
        select.extend(casts);

        let family = family.or(table.declared_family());
        let mut src = MysqlSource {
            info: SourceInfo {
                name: table.label(),
                format: if server.mariadb { "MariaDB" } else { "MySQL" },
                geometry_type: geometry_type(family),
                fields,
                extent: Extent::EMPTY,
                count: None,
                crs: if srid == 0 { "EPSG:4326".into() } else { format!("EPSG:{srid}") },
                indexed: false,
                notes,
                zm_dropped: false,
                crs_block: None,
            },
            conn,
            table,
            family,
            raw_srid,
            constrained,
            select,
            numbered,
            order,
            numbered_cols: raw.join(", "),
            tag,
            reproject,
            columns,
            pushed: None,
        };
        src.info.indexed = src.has_index();
        let estimate = src.row_estimate();
        src.info.count = src.count_rows(estimate);
        src.check_other_srid(estimate);
        if src.info.count != Some(0) {
            src.info.extent = src.measure();
            if src.info.extent.is_empty() {
                src.info.notes.push("the table's extent couldn't be measured in time: zooming to the layer does nothing");
            }
        }
        crate::progress::check()?;
        Ok(src)
    }

    /// The table's spatial index on the column, if it has one (a view has none of its own).
    fn has_index(&self) -> bool {
        let t = &self.table;
        self.conn
            .with(|c| {
                c.exec_first::<u8, _, _>(
                    "SELECT 1 FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND COLUMN_NAME = ? \
                     AND INDEX_TYPE = 'SPATIAL' LIMIT 1",
                    (&t.schema, &t.name, &t.column),
                )
            })
            .ok()
            .flatten()
            .is_some()
    }

    /// The catalog's row estimate for the table (`None` for a view).
    fn row_estimate(&self) -> Option<u64> {
        let t = &self.table;
        self.conn
            .with(|c| {
                c.exec_first::<Option<u64>, _, _>(
                    "SELECT TABLE_ROWS FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
                    (&t.schema, &t.name),
                )
            })
            .ok()
            .flatten()
            .flatten()
    }

    /// Counts rows omitted only because an unconstrained column carries another SRID. Large tables
    /// (at or above [`EXACT_COUNT_BELOW`]) and tables whose row count already timed out skip the
    /// scan and say only that rows in another SRID are left out; a completed zero is silent.
    fn check_other_srid(&mut self, estimate: Option<u64>) {
        if self.constrained || self.raw_srid == 0 {
            return;
        }
        let srid = i64::from(self.raw_srid);
        if estimate.is_some_and(|n| n >= EXACT_COUNT_BELOW) {
            self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::LargeTable));
            return;
        }
        if self.info.count.is_none() {
            self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::NoCount));
            return;
        }
        let g = ident(&self.table.column);
        let mut filter = format!("{g} IS NOT NULL AND ST_SRID({g}) <> {}", self.raw_srid);
        if let Some(f) = self.family.filter(|_| self.table.declared_family().is_none()) {
            let dimension = match f {
                Family::Points => 0,
                Family::Lines => 1,
                Family::Polygons => 2,
            };
            filter.push_str(&format!(" AND ST_Dimension({g}) = {dimension}"));
        }
        let sql = self.conn.server.timed(&format!("SELECT COUNT(*) FROM {} WHERE {filter}", self.table.sql_from()), PROBE_TIMEOUT);
        let probe: Result<Option<Option<Option<u64>>>> = self.conn.with(|c| match c.query_first(sql.as_str()) {
            Err(e) if Server::timed_out(&e) => Ok(None),
            result => result.map(Some),
        });
        match probe {
            Ok(Some(Some(Some(rows)))) => {
                if let Some(note) = super::other_srid_note(srid, rows) {
                    self.info.notes.push(note);
                }
            }
            Ok(Some(_)) => {
                self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::NoCount));
            }
            Ok(None) => {
                self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::TimedOut(PROBE_TIMEOUT)));
            }
            Err(e) => {
                self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::Error(&e.to_string())));
            }
        }
    }

    /// The rows with a geometry (of the family read), exactly unless the table is large.
    fn count_rows(&self, estimate: Option<u64>) -> Option<u64> {
        let t = &self.table;
        match estimate {
            Some(n) if n >= EXACT_COUNT_BELOW => Some(n),
            // No estimate (a view) or a small one: counted, within the probe's time.
            _ => {
                let sql =
                    self.conn.server.timed(&format!("SELECT COUNT(*) FROM {} WHERE {}", t.sql_from(), self.filter(None)), PROBE_TIMEOUT);
                self.conn.with(|c| c.query_first::<Option<u64>, _>(sql.as_str())).ok().flatten().flatten()
            }
        }
    }

    /// The table's extent in longitude/latitude, from an evenly spread sample of its rows (all of
    /// them for a table that isn't large).
    fn measure(&self) -> Extent {
        let Ok(b) = self.read_within(&Request { extent: None, limit: EXTENT_SAMPLE, own: None }, Some(PROBE_TIMEOUT)) else {
            return Extent::EMPTY;
        };
        // Read in the table's own system: each placed in longitude/latitude, vertex by vertex.
        b.features
            .into_iter()
            .filter_map(|f| f.geometry)
            .filter_map(|g| self.reproject.read(g))
            .filter_map(|p| p.lonlat)
            .fold(Extent::EMPTY, |e, l| e.union(&l))
    }

    /// The `WHERE` condition: a geometry, of the family read, in `window` (a polygon's text from
    /// [`box_text`], in the column's coordinates) when given, and the part of the definition query
    /// this source applies ([`FeatureSource::narrowed`]), its values written in.
    fn filter(&self, window: Option<&str>) -> String {
        let g = ident(&self.table.column);
        let mut w = format!("{g} IS NOT NULL");
        // A column of no fixed SRID: only the rows in the one read (others would fail the read).
        if !self.constrained && self.raw_srid != 0 {
            w.push_str(&format!(" AND ST_SRID({g}) = {}", self.raw_srid));
        }
        if let Some(window) = window {
            // The column itself, so its spatial index serves. The polygon is a literal (numbers
            // RustGIS wrote): as a statement parameter, MySQL parses it again for every row,
            // several times slower.
            w.push_str(&format!(
                " AND MBRIntersects({g}, ST_GeomFromText('{window}', {}{}))",
                self.raw_srid,
                self.conn.server.axis_option()
            ));
        }
        if let Some(f) = self.family.filter(|_| self.table.declared_family().is_none()) {
            let dim = match f {
                Family::Points => 0,
                Family::Lines => 1,
                Family::Polygons => 2,
            };
            w.push_str(&format!(" AND ST_Dimension({g}) = {dim}"));
        }
        if let Some(pushed) = &self.pushed {
            w.push_str(&format!(" AND ({})", pushed.sql(1)));
        }
        w
    }

    /// A row read as a feature: the id, the geometry (as the table holds it, in its own system)
    /// and the fields, in the order of the select, with the geometry's box in longitude/latitude
    /// (`None` for one with no place there, [`Reproject::read`]). `None` without an id or a
    /// geometry RustGIS reads. A value of a date field that isn't a date RustGIS holds is null, counted in `unread` ([`Batch::unread_dates`]).
    /// Last, whether the geometry kept only some of its parts ([`wkb::decode_parts`]).
    fn row_feature(&self, r: &mysql::Row, unread: &mut Vec<usize>) -> Option<(Feature, Option<Extent>, bool)> {
        let id = id_of(at(r, 0))?;
        let (geometry, part) = wkb::decode_parts(cell_wkb(at(r, 1))?)?;
        let super::Placed { geometry, lonlat } = self.reproject.read(geometry)?;
        let attrs = self
            .info
            .fields
            .iter()
            .enumerate()
            .map(|(k, f)| {
                let v = at(r, k + 2);
                match f.ty {
                    // An unsigned value past `i64::MAX` as a number still, if inexact.
                    FieldType::Integer => int_of(v).map(Value::Int).or_else(|| float_of(v).map(Value::Float)),
                    FieldType::Double => float_of(v).map(Value::Float),
                    FieldType::Boolean => int_of(v).map(|i| Value::Bool(i != 0)),
                    FieldType::Text => text_of(v).map(Value::Text),
                    FieldType::Date | FieldType::DateTime => Some(super::server_date(text_of(v).as_deref(), f.ty, unread, k)),
                }
                .unwrap_or(Value::Null)
            })
            .collect();
        // A negative key keeps its bits: still one id per row, and the same on every read.
        Some((Feature::new(id, Some(geometry), attrs), lonlat, part))
    }
}

/// A request's native query polygon, or no predicate for an intentional whole-table read.
/// Refuse a box the projection cannot bound before considering the whole-table shortcut.
fn native_window(req: &Request, all: Extent, reproject: &Reproject) -> Result<Option<String>> {
    let Some(e) = req.extent else { return Ok(None) };
    let native = reproject.database_extent(&e)?;
    // The table extent can be sampled; retain the existing shortcut for a view containing it.
    if !all.is_empty() && e.min_x <= all.min_x && e.min_y <= all.min_y && e.max_x >= all.max_x && e.max_y >= all.max_y {
        return Ok(None);
    }
    Ok(box_text(&native, reproject.is_lonlat()))
}

/// A box in a column's coordinates as a polygon's text, only finite numbers (it goes into the SQL
/// as a literal; `lonlat`: geographic, held in range and kept from MySQL's geodesic edges);
/// `None` for an empty or unbounded one.
fn box_text(n: &Extent, lonlat: bool) -> Option<String> {
    if n.is_empty() || ![n.min_x, n.min_y, n.max_x, n.max_y].iter().all(|v| v.is_finite()) {
        return None;
    }
    // MySQL takes a geographic polygon's edges as geodesics, which leave a parallel toward
    // its pole, into the box on one side: a point every 10 degrees keeps them within a
    // tenth of a degree (the sagitta, at most Δλ²/16 radians), and the box is padded by
    // that. (A point every degree is ten times slower to query.)
    let steps = if lonlat { ((n.width() / 10.0).ceil() as usize).clamp(1, 36) } else { 1 };
    let pad = if lonlat { (n.width() / steps as f64).to_radians().powi(2).to_degrees() / 16.0 } else { 0.0 };
    // Geographic coordinates out of range fail on MySQL.
    let (a, b, c, d) = if lonlat {
        (n.min_x.max(-180.0), (n.min_y - pad).max(-90.0), n.max_x.min(180.0), (n.max_y + pad).min(90.0))
    } else {
        (n.min_x, n.min_y, n.max_x, n.max_y)
    };
    // A box clamped to nothing (wholly past ±180°) has no ring; one of no width or height is
    // given a little, so its ring is a polygon.
    if a > c || b > d {
        return None;
    }
    let (c, d) = (if c > a { c } else { a + 1e-9 }, if d > b { d } else { b + 1e-9 });
    let x = |i: usize| a + (c - a) * i as f64 / steps as f64;
    let mut ring: Vec<String> = (0..=steps).map(|i| format!("{} {b}", x(i))).collect();
    ring.extend((0..=steps).map(|i| format!("{} {d}", x(steps - i))));
    ring.push(format!("{a} {b}"));
    Some(format!("POLYGON(({}))", ring.join(", ")))
}

impl MysqlSource {
    /// Reads what a request asks for, each statement timing out after `timeout` seconds when
    /// given (else the session's). Refuses unbounded views before sampling on the server.
    fn read_within(&self, req: &Request, timeout: Option<u64>) -> Result<Batch> {
        let timed = |sql: String| match timeout {
            Some(secs) => self.conn.server.timed(&sql, secs),
            None => sql,
        };
        let limit = clamp_limit(req.limit);
        let mut out = Batch::default();
        // A geographic table has nothing past ±180°/±90° (a view panned off the world).
        if self.reproject.is_lonlat()
            && let Some(e) = req.extent
            && !e.intersects(&Extent::new(-180.0, -90.0, 180.0, 90.0))
        {
            return Ok(out);
        }
        let window = native_window(req, self.info.extent, &self.reproject)?;
        if limit == 0 {
            return Ok(out);
        }
        let filter = self.filter(window.as_deref());
        let from = self.table.sql_from();
        let cols: Vec<String> = self.select.iter().enumerate().map(|(i, e)| format!("{e} AS c{i}")).collect();
        // A sample keeps every `step`-th row, numbered on the server, so only those are converted
        // (the expressions name the table's columns, which the numbered rows carry) and cross the
        // network.
        let (rn, total) = (format!("`rustgis rn{}`", self.tag), format!("`rustgis total{}`", self.tag));
        let numbered = |every: &str| {
            format!(
                "SELECT {}, {total} FROM (SELECT {}, ROW_NUMBER() OVER ({}) AS {rn}, {} AS {total} \
                 FROM {from} t WHERE {filter}) s WHERE MOD({rn} - 1, {every}) = 0 LIMIT {limit}",
                cols.join(", "),
                self.numbered_cols,
                self.order,
                if window.is_some() { "COUNT(*) OVER ()" } else { "0" },
            )
        };
        let (matched, rows) = if window.is_some() {
            // A view: counted and numbered in one pass (counting first would scan the view twice,
            // which doubles its time on MySQL's geographic columns).
            let sql = numbered(&format!("GREATEST(CEIL({total} / {limit}), 1)"));
            let sql = timed(sql);
            let rows: Vec<mysql::Row> = self.conn.with(|c| c.query(sql.as_str()))?;
            let total = rows.first().and_then(|r| int_of(at(r, self.select.len()))).and_then(|n| u64::try_from(n).ok());
            (total.unwrap_or(0), rows)
        } else {
            // The whole table: its count is cheap, and a read that keeps every row needs no
            // numbering. Both in one snapshot, so the count is of the rows read.
            self.conn.with(|c| {
                let opts = mysql::TxOpts::default().set_with_consistent_snapshot(true).set_access_mode(Some(mysql::AccessMode::ReadOnly));
                let mut t = c.start_transaction(opts)?;
                let n: Option<u64> = t.query_first(timed(format!("SELECT COUNT(*) FROM {from} WHERE {filter}")))?;
                let matched = n.unwrap_or(0);
                let step = stride(matched, limit);
                let sql = if step <= 1 && !self.numbered {
                    format!("SELECT {} FROM {from} WHERE {filter} LIMIT {limit}", cols.join(", "))
                } else {
                    numbered(&step.to_string())
                };
                let rows: Vec<mysql::Row> = t.query(timed(sql))?;
                t.commit()?;
                Ok((matched, rows))
            })?
        };
        let step = stride(matched, limit);
        out.matched = matched;
        let mut part_kept = 0usize;
        for r in &rows {
            if let Some((f, part)) = self.kept(r, req, &mut out) {
                part_kept += usize::from(part);
                out.features.push(f);
            }
        }
        out.complete = step <= 1 && (rows.len() as u64) >= out.matched;
        out.notes.extend(super::part_kept_note(part_kept));
        Ok(out)
    }

    /// The feature row `r` gives, when it is within `req`: `None` for one outside it, and for one
    /// RustGIS can't read, which is counted in `out.skipped`. Its dates that aren't ones are
    /// counted in `out` when it is kept. Returns whether its shape kept only some of its parts.
    fn kept(&self, r: &mysql::Row, req: &Request, out: &mut Batch) -> Option<(Feature, bool)> {
        let mut unread = Vec::new();
        let Some((f, lonlat, part)) = self.row_feature(r, &mut unread) else {
            out.skipped += 1;
            return None;
        };
        // The index matched the request's box in the table's coordinates, which holds more
        // than the request when they are projected: placed in longitude/latitude to compare.
        if !Reproject::within(lonlat.as_ref(), req.extent.as_ref()) {
            return None;
        }
        super::add_unread_dates(&mut out.unread_dates, &unread);
        Some((f, part))
    }

    /// The statement a walk reads: every row matching `filter`, numbered as a complete read
    /// numbers them for a table without a key, the session's timeout lifted for it alone.
    fn walk_sql(&self, filter: &str) -> String {
        let from = self.table.sql_from();
        let cols: Vec<String> = self.select.iter().enumerate().map(|(i, e)| format!("{e} AS c{i}")).collect();
        let sql = if self.numbered {
            format!(
                "SELECT {} FROM (SELECT {}, ROW_NUMBER() OVER ({}) AS `rustgis rn{}` FROM {from} t WHERE {filter}) s",
                cols.join(", "),
                self.numbered_cols,
                self.order,
                self.tag,
            )
        } else {
            format!("SELECT {} FROM {from} WHERE {filter}", cols.join(", "))
        };
        self.conn.server.untimed(&sql)
    }
}

/// What sets the names a read adds beside a table's columns (`rustgis rn`, `rustgis total`)
/// apart from those columns, `names`: nothing, or the first number that makes neither name one of
/// them. Compared as MySQL compares column names, case aside, since a derived table can't hold
/// two columns of one name.
fn internal_tag(names: &[String]) -> String {
    let clashes = |tag: &str| {
        names.iter().any(|n| n.eq_ignore_ascii_case(&format!("rustgis rn{tag}")) || n.eq_ignore_ascii_case(&format!("rustgis total{tag}")))
    };
    // Each name clashes with at most one number: one past them all is free.
    (0..=names.len()).map(|i| if i == 0 { String::new() } else { format!(" {i}") }).find(|tag| !clashes(tag)).unwrap_or_default()
}

impl FeatureSource for MysqlSource {
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    fn numbers_rows(&self) -> bool {
        self.numbered
    }

    /// The query's AND-terms that the server applies exactly ([`pg_where`]), added to every read's
    /// condition. A field is matched to its column by name and type.
    fn narrowed(&self, query: &crate::query::Expr, fields: &[Field]) -> Option<Narrowed> {
        let columns = pg_where::matched(&self.info.fields, &self.columns, fields);
        let (w, applied) = pg_where::translate(query, &columns, Dialect::Mysql)?;
        let mut source = self.clone();
        source.pushed = Some(Arc::new(w));
        Some(Narrowed { source: Box::new(source), applied })
    }

    /// The table's own system, which its rows are read in (as a file's are kept).
    fn coord_crs(&self) -> crate::raster::Crs {
        self.reproject.crs()
    }

    fn read(&self, req: &Request) -> Result<Batch> {
        self.read_within(req, None)
    }

    /// Load whole, tools and exports walk the table rather than read it at once.
    fn visits_chunks(&self) -> bool {
        true
    }

    /// A view keeps its sample: its walk would go on after the view moved on.
    fn walks_views(&self) -> bool {
        false
    }

    fn visit_chunks(&self, extent: Option<Extent>, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        let chunks = super::chunk_memory::Chunker::new(bytes, visit)?;
        self.walk_rows(extent, super::chunk_memory::ReadRows::Chunks(chunks))
    }

    fn splits_kinds(&self) -> bool {
        true
    }

    fn splits_in_one_read(&self) -> bool {
        true
    }

    fn visit_every_kind(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        workspace_left: &dyn Fn() -> usize,
        split: &super::split::SplitProgress,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        Some(self.walk_rows(
            None,
            super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: Some(workspace_left), visit, split: Some(split) },
        ))
    }
}

impl MysqlSource {
    /// Every row a complete read gives (in `extent`, when given) in one statement, streamed from
    /// the server a row at a time and handed to `sink`: in chunks as they fill, or row by row,
    /// each type of a collection as a row, for a whole read. The ids are those a complete read
    /// gives (a table without a key is numbered in that statement). The session's statement
    /// timeout is lifted for it. Counts rows and checks Cancel as each arrives; on Cancel, or a
    /// visit that fails, the statement is stopped on the server ([`Conn::kill_query`]) before its
    /// result is let go. It runs on a client of its own ([`Conn::walk`]). A server that waits for
    /// RustGIS longer than its `net_write_timeout` (a visit that stalls), or that sends nothing for
    /// the client's read timeout (150 seconds, as a large table without a key or a view is
    /// numbered before its first row), ends the walk with an error,
    /// never with rows left out. Cancel is looked at before the statement is sent, but not while it
    /// waits for its first row: a Cancel pressed while the server numbers a table without a key or
    /// a view waits for that row (up to the read timeout) before the statement is stopped.
    fn walk_rows(&self, extent: Option<Extent>, mut sink: super::chunk_memory::ReadRows<'_>) -> Result<Batch> {
        // First, before the client is taken: a walk cancelled before it starts sends nothing, and
        // a Cancel neither waits for a reconnect nor lets go of a healthy client, as an error
        // from inside the walk would.
        crate::progress::check()?;
        let req = Request { extent, limit: usize::MAX, own: None };
        let mut out = Batch { complete: true, ..Batch::default() };
        // A geographic table has nothing past ±180°/±90°.
        if self.reproject.is_lonlat()
            && let Some(e) = extent
            && !e.intersects(&Extent::new(-180.0, -90.0, 180.0, 90.0))
        {
            return Ok(out);
        }
        let window = native_window(&req, self.info.extent, &self.reproject)?;
        let sql = self.walk_sql(&self.filter(window.as_deref()));
        let mut part_kept = 0usize;
        self.conn.walk(|c| {
            let id = c.connection_id();
            let mut result = c.query_iter(sql.as_str()).map_err(err)?;
            if let Some(set) = result.iter() {
                // The rows left are read to their end as `set` is let go, so the statement is
                // stopped before then.
                for row in set {
                    // A row the server failed to send ended its statement.
                    let row = row.map_err(err)?;
                    out.matched += 1;
                    let visited = (|| -> Result<()> {
                        let body = cell_wkb(at(&row, 1));
                        let held = super::split::check_server_wkb(&sink, body)?;
                        if let Some((f, part)) = self.kept(&row, &req, &mut out) {
                            part_kept += usize::from(super::split::push(&mut sink, f, part, body, held, false)?);
                        }
                        crate::progress::step(1)
                    })();
                    if let Err(e) = visited {
                        if !self.conn.kill_query(id)
                            && let Some(split) = sink.split()
                        {
                            split.note_stop_failed();
                        }
                        return Err(e);
                    }
                }
            }
            sink.finish()
        })?;
        out.notes.extend(super::split::lost_note(&sink, part_kept));
        Ok(out)
    }
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn added_names_keep_clear_of_the_columns() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(internal_tag(&names(&["id", "geom"])), "");
        assert_eq!(internal_tag(&names(&["Rustgis RN"])), " 1");
        assert_eq!(internal_tag(&names(&["rustgis total", "rustgis rn 1", "RUSTGIS TOTAL 2"])), " 3");
    }

    #[test]
    fn refused_login_is_not_a_missing_table() {
        for code in [1045, 1698, 1146] {
            let e = err(mysql::Error::MySqlError(mysql::MySqlError { state: "28000".into(), message: "Access denied".into(), code }));
            if code == 1146 {
                assert!(matches!(e, DataError::Format(_)));
            } else {
                assert!(matches!(e, DataError::Login(_)));
            }
        }
    }

    #[test]
    fn addresses_take_client_defaults_and_modes() {
        let c = config("mysql://me:pw@db.example:3307/gis?ssl-mode=VERIFY_IDENTITY").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((c.host.as_str(), c.port, c.user.as_str(), c.database.as_deref()), ("db.example", 3307, "me", Some("gis")));
        assert_eq!(c.tls, Tls::Verified { ca: None, identity: true });
        let c = config("mariadb://h?ssl_mode=verify_ca&ssl-ca=/x%20y.pem").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(c.tls, Tls::Verified { ca: Some("/x y.pem".into()), identity: false });
        assert_eq!((c.port, c.database), (3306, None));
        assert_eq!(config("mysql://h?ssl-mode=DISABLED").map(|c| c.tls).ok(), Some(Tls::Disable));
        assert_eq!(config("mysql://h").map(|c| c.tls).ok(), Some(Tls::Prefer));
        assert_eq!(config("mysql://").map(|c| c.host).ok().as_deref(), Some("localhost"));
        let c = config("mysql://u@[::1]:3310/g").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((c.host.as_str(), c.port), ("::1", 3310));
        assert!(config("mysql://h?ssl-mode=bogus").is_err());
        assert!(config("mysql://h:port/g").is_err());
        assert!(config("mysql://[::1/g").is_err());
        assert!(config("postgres:host=h").is_err());
        let c = config("mysql://h?connect-timeout=0").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(c.connect_timeout, CONNECT_TIMEOUT);
        // A user is always set (the client's default is the login name).
        assert!(!config("mysql://h").map(|c| c.user).unwrap_or_default().is_empty());
    }

    #[test]
    fn a_walk_connects_on_its_own_while_the_shared_client_is_busy() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let conn = Conn {
            config: config(&format!("mysql://me@127.0.0.1:{port}/gis?ssl-mode=DISABLED&connect-timeout=5")).unwrap(),
            password: None,
            server: Server::from_version("8.4.11"),
            plain: std::sync::atomic::AtomicBool::new(true),
            client: Mutex::new(None),
        };
        std::thread::scope(|s| {
            // The closure's own, so a panic drops it and the walk isn't left connecting.
            let listener = listener;
            let held = conn.client.lock().unwrap();
            let walk = std::thread::Builder::new().spawn_scoped(s, || conn.walk(|_| Ok(()))).unwrap();
            // Each connection is closed as it comes, which refuses it.
            let next = || super::super::client_pool::accepted_within(&listener, Duration::from_secs(10)).map(drop).is_some();
            let own = next();
            // Let go before anything can panic: the scope waits for the walk.
            drop(held);
            let shared = next();
            drop(listener);
            let walked = walk.join().unwrap();
            assert!(own, "the walk waited for the shared client without connecting on its own");
            assert!(shared, "refused a client of its own, the walk didn't go on to the shared one");
            assert!(walked.is_err());
        });
    }

    /// Cancel ends the wait for a server that takes a connection and says nothing (#6214).
    #[test]
    fn cancel_ends_a_sign_in() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = config(&format!("mysql://me@127.0.0.1:{port}/gis?ssl-mode=DISABLED")).unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        std::thread::scope(|s| {
            let stop = cancel.clone();
            let asked = std::thread::Builder::new()
                .spawn_scoped(s, || {
                    let _run = crate::progress::also_stop_when(stop);
                    let started = std::time::Instant::now();
                    (connect_client(&config, None).err().map(|e| e.to_string()).unwrap_or_default(), started.elapsed())
                })
                .unwrap();
            let _silent = super::super::client_pool::accepted_within(&listener, Duration::from_secs(10)).unwrap();
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            let (why, took) = asked.join().unwrap();
            assert!(why.contains("cancelled"), "{why}");
            assert!(took < Duration::from_secs(20), "{took:?}");
        });
        // Already cancelled: returns immediately without opening a connection.
        let _run = crate::progress::also_stop_when(cancel);
        let why = connect_client(&config, None).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(why.contains("cancelled"), "{why}");
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err(), "no connection should be opened after Cancel");
    }

    /// Sends `payload` as packet `seq` of the MySQL protocol.
    fn send_packet(stream: &mut std::net::TcpStream, seq: u8, payload: &[u8]) {
        use std::io::Write;
        let len = u32::try_from(payload.len()).unwrap().to_le_bytes();
        stream.write_all(&[&[len[0], len[1], len[2], seq], payload].concat()).unwrap();
    }

    /// The next packet's payload.
    fn read_packet(stream: &mut std::net::TcpStream) -> Vec<u8> {
        use std::io::Read;
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).unwrap();
        let mut payload = vec![0; u32::from_le_bytes([header[0], header[1], header[2], 0]) as usize];
        stream.read_exact(&mut payload).unwrap();
        payload
    }

    /// Signs a client in as a server with no password would, and answers the one question the
    /// driver then asks, the largest packet.
    fn greet(stream: &mut std::net::TcpStream) {
        // Protocol 10: version, thread, scramble, capabilities (protocol 4.1, secure connection,
        // plugin auth), character set, status, the rest of the scramble and the plugin's name.
        let greeting =
            b"\x0a8.4.0\0\x01\0\0\0abcdefgh\0\x01\xa2\x21\x02\0\x08\0\x15\0\0\0\0\0\0\0\0\0\0ijklmnopqrst\0mysql_native_password\0";
        send_packet(stream, 0, greeting);
        read_packet(stream);
        send_packet(stream, 2, &[0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(read_packet(stream), b"\x03SELECT @@max_allowed_packet");
        let end = [0xfe, 0, 0, 2, 0];
        send_packet(stream, 1, &[1]);
        send_packet(stream, 2, b"\x03def\0\0\0\x01m\0\x0c\x3f\0\x14\0\0\0\x08\0\0\0\0\0");
        send_packet(stream, 3, &end);
        send_packet(stream, 4, b"\x074194304");
        send_packet(stream, 5, &end);
    }

    #[test]
    fn a_kill_refused_a_connection_of_its_own_goes_on_the_idle_shared_client() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::Builder::new()
            .spawn(move || {
                let next = || super::super::client_pool::accepted_within(&listener, Duration::from_secs(10)).unwrap();
                let mut shared = next();
                greet(&mut shared);
                // The kill's own connection, refused as at the server's connection limit.
                drop(next());
                let statement = read_packet(&mut shared);
                send_packet(&mut shared, 1, &[0, 0, 0, 2, 0, 0, 0]);
                statement
            })
            .unwrap();
        let config = config(&format!("mysql://me@127.0.0.1:{port}/gis?ssl-mode=DISABLED&connect-timeout=5")).unwrap();
        let (client, _) = connect_tls(&config, None, Duration::from_secs(10)).unwrap();
        let conn = Conn {
            config,
            password: None,
            server: Server::from_version("8.4.11"),
            plain: std::sync::atomic::AtomicBool::new(true),
            client: Mutex::new(Some(SharedClient { conn: client, plain: true })),
        };
        assert!(conn.kill_query(7), "no kill was sent");
        assert_eq!(server.join().unwrap(), b"\x03KILL QUERY 7");
        // Busy, the shared client is left alone (and nothing listens for a kill's own).
        let _held = conn.client.lock().unwrap();
        assert!(!conn.kill_query(7));
    }

    #[test]
    fn a_plaintext_shared_client_is_dropped_after_tls_upgrade() {
        let open_plain = || {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::Builder::new()
                .spawn(move || {
                    let mut shared = super::super::client_pool::accepted_within(&listener, Duration::from_secs(10)).unwrap();
                    // Stop listening immediately so any TLS reconnect gets ECONNREFUSED without waiting.
                    drop(listener);
                    greet(&mut shared);
                    let mut rest = Vec::new();
                    let _ = std::io::Read::read_to_end(&mut shared, &mut rest);
                    rest
                })
                .unwrap();
            let plain_cfg = config(&format!("mysql://me@127.0.0.1:{port}/gis?ssl-mode=DISABLED&connect-timeout=5")).unwrap();
            let (client, plain) = connect_tls(&plain_cfg, None, Duration::from_secs(10)).unwrap();
            assert!(plain);
            let pref_cfg = config(&format!("mysql://me@127.0.0.1:{port}/gis?ssl-mode=PREFERRED&connect-timeout=5")).unwrap();
            let conn = Conn {
                config: pref_cfg,
                password: None,
                server: Server::from_version("8.4.11"),
                plain: std::sync::atomic::AtomicBool::new(false),
                client: Mutex::new(Some(SharedClient { conn: client, plain: true })),
            };
            (conn, server)
        };
        // Neither `kill_query` nor `with` may reuse a plaintext shared client once `plain` is false.
        let (conn, server) = open_plain();
        assert!(!conn.kill_query(7), "kill_query must not reuse a plaintext shared client after TLS upgrade");
        assert!(conn.client.lock().unwrap().is_none(), "stale plaintext shared client should be dropped by kill_query");
        let sent = server.join().unwrap();
        assert!(sent.is_empty() || sent == [1, 0, 0, 0, 1], "unexpected packets on retired plaintext client: {sent:?}");

        let (conn, server) = open_plain();
        assert!(conn.with(|c| c.query_drop("SELECT 1")).is_err());
        assert!(conn.client.lock().unwrap().is_none(), "stale plaintext shared client should be dropped by with");
        let sent = server.join().unwrap();
        assert!(sent.is_empty() || sent == [1, 0, 0, 0, 1], "unexpected packets on retired plaintext client: {sent:?}");
    }

    #[test]
    fn tls_notes_and_ca_certificates() {
        assert_eq!(tls_note(&Tls::Disable, true), Some("the connection isn't encrypted (ssl-mode=DISABLED)"));
        assert_eq!(
            tls_note(&Tls::Prefer, true),
            Some("the connection isn't encrypted: the server offers no TLS (ssl-mode=REQUIRED refuses such a server)")
        );
        assert_eq!(tls_note(&Tls::Prefer, false), Some("the server's certificate isn't checked (ssl-mode=VERIFY_IDENTITY checks it)"));
        assert_eq!(tls_note(&Tls::Require, false), Some("the server's certificate isn't checked (ssl-mode=VERIFY_IDENTITY checks it)"));
        assert_eq!(tls_note(&Tls::Verified { ca: None, identity: true }, false), None);
        assert_eq!(
            tls_note(&Tls::Verified { ca: None, identity: false }, false),
            Some("the server's host name isn't checked against its certificate (ssl-mode=VERIFY_IDENTITY checks it)")
        );

        let base_cfg = config("mysql://me@db.example:3306/gis?ssl-mode=PREFERRED").unwrap();
        assert_eq!(base_cfg.tls, Tls::Prefer);
        let dropped_tls = Arc::new(Conn {
            config: base_cfg.clone(),
            password: None,
            server: Server::from_version("8.4.11"),
            plain: std::sync::atomic::AtomicBool::new(false),
            client: Mutex::new(None),
        });
        assert!(!dropped_tls.has_open_client());
        assert_eq!(dropped_tls.reconnect_cfg().tls, Tls::Require);
        let dropped_plain = Arc::new(Conn {
            config: base_cfg,
            password: None,
            server: Server::from_version("8.4.11"),
            plain: std::sync::atomic::AtomicBool::new(true),
            client: Mutex::new(None),
        });
        assert_eq!(dropped_plain.reconnect_cfg().tls, Tls::Prefer);

        let addr = "mysql://me@db.example:3306/gis";
        let pw = None;
        let mut pool: Vec<Live> = vec![(addr.to_string(), pw.clone(), Arc::downgrade(&dropped_tls))];
        assert!(find_live(&mut pool, addr, &pw).is_none());
        let replaced = finish_live(&mut pool, addr, pw.clone(), dropped_plain.clone());
        assert!(Arc::ptr_eq(&replaced, &dropped_plain));
        assert_eq!(pool.len(), 1);

        let ready = std::sync::Barrier::new(2);
        let done = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            s.spawn(|| {
                let _held = dropped_plain.client.lock().unwrap();
                ready.wait();
                done.wait();
            });
            ready.wait();
            assert!(dropped_plain.has_open_client());
            let found = find_live(&mut pool, addr, &pw).expect("busy connection treated as open");
            assert!(Arc::ptr_eq(&found, &dropped_plain));
            done.wait();
        });

        let dir = tempfile::tempdir().unwrap();
        let bad_cfg = |p: &std::path::Path| {
            let mut c = config("mysql://me@127.0.0.1:1/gis?ssl-mode=VERIFY_IDENTITY").unwrap();
            c.tls = Tls::Verified { ca: Some(p.to_path_buf()), identity: true };
            c.connect_timeout = Duration::from_millis(50);
            c
        };
        assert!(connect_client(&bad_cfg(&dir.path().join("missing.pem")), None).is_err());
        assert!(connect_client(&bad_cfg(dir.path()), None).is_err());

        let huge = dir.path().join("huge.pem");
        std::fs::write(&huge, vec![b'A'; (super::super::MAX_CA_BYTES as usize) + 1]).unwrap();
        let err = connect_client(&bad_cfg(&huge), None).unwrap_err().to_string();
        assert!(err.contains("larger than 1 MB"), "{err}");

        let (der, pem) = super::super::tests::synthetic_ca_cert();
        let pem_path = dir.path().join("ca.pem");
        std::fs::write(&pem_path, &pem).unwrap();
        let der_path = dir.path().join("ca.crt");
        std::fs::write(&der_path, &der).unwrap();
        for valid in [&pem_path, &der_path] {
            assert!(super::super::read_ca_roots("ssl-ca", valid, super::super::CaDer::Fallback).is_ok());
            let err = connect_client(&bad_cfg(valid), None).unwrap_err().to_string();
            assert!(!err.contains("no certificates") && !err.contains("invalid certificate"), "{err}");
        }

        let marker = concat!("SENTINEL_MYSQL_CA_", "LINE_9921");
        for (name, body) in [
            ("broken.pem", format!("-----BEGIN CERTIFICATE-----\n{marker}\n-----END CERTIFICATE-----\n")),
            ("plain.crt", format!("{marker}\nnot a certificate\n")),
        ] {
            let p = dir.path().join(name);
            std::fs::write(&p, body).unwrap();
            let err = connect_client(&bad_cfg(&p), None).unwrap_err().to_string();
            assert!(!err.contains(marker), "error leaked file contents: {err}");
        }
    }

    #[test]
    fn servers_and_their_sql() {
        let my = Server::from_version("8.4.11");
        let maria = Server::from_version("11.8.9-MariaDB-ubu2404");
        assert_eq!((my.mariadb, my.major, maria.mariadb, maria.major), (false, 8, true, 11));
        assert_eq!(my.axis_option(), ", 'axis-order=long-lat'");
        assert_eq!(maria.axis_option(), "");
        assert_eq!(Server::from_version("5.7.44").axis_option(), "");
        assert!(my.windows() && maria.windows() && Server::from_version("10.2.44-MariaDB").windows());
        assert!(!Server::from_version("5.7.44").windows() && !Server::from_version("10.1.48-MariaDB").windows());
        assert_eq!(my.timed("SELECT 1", 10), "SELECT /*+ MAX_EXECUTION_TIME(10000) */ 1");
        assert_eq!(maria.timed("SELECT 1", 10), "SET STATEMENT max_statement_time = 10 FOR SELECT 1");
        // A walk's statement: MariaDB's limit lifted, MySQL's longest (its hint of 0 keeps the session's).
        assert_eq!(maria.untimed("SELECT a FROM t"), "SET STATEMENT max_statement_time = 0 FOR SELECT a FROM t");
        assert_eq!(my.untimed("SELECT a FROM t"), "SELECT /*+ MAX_EXECUTION_TIME(4294967295) */ a FROM t");
    }

    #[test]
    fn tables_and_types() {
        let t = |current, several| Table {
            schema: "gis".into(),
            name: "Roads".into(),
            column: "geom".into(),
            kind: "linestring".into(),
            current,
            several,
        };
        assert_eq!(t(true, false).label(), "Roads");
        assert_eq!(t(false, false).label(), "gis.Roads");
        assert_eq!(t(true, true).label(), "Roads:geom");
        assert!(t(true, false).is_named("GIS.roads"));
        assert!(t(true, true).is_named("roads:GEOM"));
        assert!(!t(true, true).is_named("roads:other"));
        assert_eq!(ident("a`b"), "`a``b`");
        assert_eq!(family_of("multipolygon"), Some(Family::Polygons));
        assert_eq!(family_of("POINT"), Some(Family::Points));
        assert_eq!(family_of("geometry"), None);
        assert_eq!(family_of("geomcollection"), None);
        assert_eq!(field_cast("tinyint", "tinyint(1)", "`b`"), Some((FieldType::Boolean, "`b`".into())));
        assert_eq!(field_cast("bigint", "bigint unsigned", "`n`"), Some((FieldType::Integer, "`n`".into())));
        assert_eq!(field_cast("decimal", "decimal(10,2)", "`d`"), Some((FieldType::Double, "`d`".into())));
        assert_eq!(field_cast("date", "date", "`d`"), Some((FieldType::Date, "CAST(`d` AS CHAR)".into())));
        assert_eq!(field_cast("datetime", "datetime(6)", "`t`"), Some((FieldType::DateTime, "CAST(`t` AS CHAR)".into())));
        assert_eq!(field_cast("timestamp", "timestamp", "`t`"), Some((FieldType::DateTime, "CONCAT(CAST(`t` AS CHAR), 'Z')".into())));
        assert_eq!(field_cast("time", "time", "`t`"), Some((FieldType::Text, "CAST(`t` AS CHAR)".into())));
        assert_eq!(field_cast("longblob", "longblob", "`b`"), None);
        assert_eq!(field_cast("point", "point", "`p`"), None);
    }

    /// A definition query compares whole numbers as they are, decimals as the number their text
    /// gives (as the layer reads them), and text as read; not a yes/no, a date, a `BIGINT UNSIGNED`
    /// past what a whole number holds, a float or double, a year or a bit.
    #[test]
    fn fields_compare_on_the_server_as_they_are_read() {
        let column = |ty: &str, column_type: &str| {
            let (_, read) = field_cast(ty, column_type, "`c`").unwrap();
            compared(ty, column_type, &read).map(|c| (c.sql, c.kind))
        };
        for (ty, column_type) in
            [("int", "int(11)"), ("int", "int unsigned"), ("bigint", "bigint(20)"), ("smallint", "smallint"), ("tinyint", "tinyint(4)")]
        {
            assert_eq!(column(ty, column_type), Some(("`c`".into(), Kind::Int)), "{column_type}");
        }
        for (ty, column_type) in [("decimal", "decimal(10,2)"), ("numeric", "numeric(12,3)")] {
            assert_eq!(column(ty, column_type), Some(("(CAST(`c` AS CHAR) + 0e0)".into(), Kind::Float)), "{column_type}");
        }
        for (ty, column_type) in [("varchar", "varchar(20)"), ("enum", "enum('a','b')"), ("time", "time")] {
            assert_eq!(column(ty, column_type), Some(("CAST(`c` AS CHAR)".into(), Kind::Text)), "{column_type}");
        }
        for (ty, column_type) in [
            ("tinyint", "tinyint(1)"),
            ("bigint", "bigint unsigned"),
            ("float", "float"),
            ("double", "double"),
            ("year", "year"),
            ("bit", "bit(8)"),
            ("date", "date"),
            ("datetime", "datetime"),
            ("timestamp", "timestamp"),
        ] {
            assert_eq!(column(ty, column_type), None, "{column_type}");
        }
    }

    #[test]
    fn values_convert() {
        use mysql::Value as V;
        assert_eq!(int_of(&V::Bytes(b"42".to_vec())), Some(42));
        assert_eq!(int_of(&V::UInt(u64::MAX)), None);
        // Ids keep a key's bits, unsigned past `i64::MAX` or negative.
        assert_eq!(id_of(&V::UInt(u64::MAX)), Some(u64::MAX));
        assert_eq!(id_of(&V::Int(-1)), Some(u64::MAX));
        assert_eq!(id_of(&V::Bytes(b"18446744073709551615".to_vec())), Some(u64::MAX));
        assert_eq!(id_of(&V::Bytes(b"-2".to_vec())), Some(u64::MAX - 1));
        assert_eq!(float_of(&V::Bytes(b"12.50".to_vec())), Some(12.5));
        assert_eq!(float_of(&V::Bytes(b"nan".to_vec())), None);
        assert_eq!(text_of(&V::NULL), None);
        assert_eq!(text_of(&V::Bytes(vec![0xff, b'a'])).as_deref(), Some("\u{fffd}a"));
    }

    #[test]
    fn refused_database_view_is_not_a_whole_table_sample() {
        let r = Reproject::from_crs(crate::raster::Crs::from_epsg(32617).unwrap(), &mut crate::loss::Notes::new());
        let req = Request { extent: Some(Extent::new(-120.0, -30.0, 10.0, 30.0)), limit: 10, own: None };
        let all = Extent::new(-84.0, 0.0, -78.0, 25.0);
        assert!(native_window(&req, all, &r).unwrap_err().to_string().contains("can't be bounded"));
        let clean = Request { extent: Some(Extent::new(-84.0, 30.0, -78.0, 40.0)), limit: 10, own: None };
        assert!(native_window(&clean, Extent::EMPTY, &r).unwrap().is_some());
        assert!(native_window(&Request::all(), all, &r).unwrap().is_none());
    }

    #[test]
    fn boxes_keep_clear_of_geodesic_edges() {
        let projected = box_text(&Extent::new(0.0, 0.0, 1000.0, 500.0), false);
        assert_eq!(projected.as_deref(), Some("POLYGON((0 0, 1000 0, 1000 500, 0 500, 0 0))"));
        // A quarter of the world: a point every 10 degrees, padded north and south, in range.
        let quarter = box_text(&Extent::new(-180.0, -60.0, 0.0, 0.0), true).unwrap_or_default();
        let points: Vec<(f64, f64)> = quarter
            .trim_start_matches("POLYGON((")
            .trim_end_matches("))")
            .split(", ")
            .filter_map(|p| p.split_once(' ').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?))))
            .collect();
        assert_eq!(points.len(), 2 * 19 + 1, "{quarter}");
        assert_eq!(points.first(), points.last());
        let (min_y, max_y) = points.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
        assert!(min_y < -60.0 && min_y > -60.2 && max_y > 0.0 && max_y < 0.2, "{min_y} {max_y}");
        let polar = box_text(&Extent::new(-200.0, -95.0, 10.0, 95.0), true).unwrap_or_default();
        assert!(polar.starts_with("POLYGON((-180 -90,") && polar.contains(" 90,"), "{polar}");
        assert_eq!(box_text(&Extent::EMPTY, true), None);
        assert_eq!(box_text(&Extent::new(190.0, 0.0, 200.0, 10.0), true), None);
        let point = box_text(&Extent::new(5.0, 5.0, 5.0, 5.0), false).unwrap_or_default();
        assert!(point.starts_with("POLYGON((5 5, 5.000000001 5,"), "{point}");
        assert_eq!(box_text(&Extent::new(0.0, 0.0, f64::INFINITY, 1.0), false), None);
    }

    /// Held by a live test for its run: one reads every table of the database, another makes and
    /// drops tables in it.
    fn live_alone() -> std::sync::MutexGuard<'static, ()> {
        static LIVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LIVE.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    #[ignore = "needs a live MySQL or MariaDB database with table creation rights in RUSTGIS_TEST_MYSQL"]
    fn mysql_live_other_srids_are_counted_and_clean_tables_are_silent() {
        let Ok(given) = std::env::var("RUSTGIS_TEST_MYSQL") else { return };
        let _alone = live_alone();
        let super::super::duckdb::Database::Mysql(address) = super::super::duckdb::Database::parse(&given) else {
            panic!("not a connection")
        };
        let cfg = config(&address).unwrap_or_else(|e| panic!("{e}"));
        let password = super::super::duckdb::remembered_password(&address);
        let (mut writer, _) = connect_tls(&cfg, password.as_deref(), Duration::from_secs(60)).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("rustgis_srid_{}", std::process::id());
        for sql in [
            format!("DROP TABLE IF EXISTS {name}_mixed, {name}_clean"),
            format!("CREATE TABLE {name}_mixed (id INT PRIMARY KEY, geom GEOMETRY NOT NULL)"),
            format!("INSERT INTO {name}_mixed VALUES (1, ST_GeomFromText('POINT(1 2)', 4326)), (2, ST_GeomFromText('POINT(3 4)', 3857))"),
            format!("CREATE TABLE {name}_clean (id INT PRIMARY KEY, geom GEOMETRY NOT NULL)"),
            format!("INSERT INTO {name}_clean VALUES (1, ST_GeomFromText('POINT(1 2)', 4326)), (2, ST_GeomFromText('POINT(3 4)', 4326))"),
        ] {
            writer.query_drop(sql).unwrap_or_else(|e| panic!("{e}"));
        }
        struct Dropped(mysql::Conn, String);
        impl Drop for Dropped {
            fn drop(&mut self) {
                let _ = self.0.query_drop(format!("DROP TABLE IF EXISTS {0}_mixed, {0}_clean", self.1));
            }
        }
        let _dropped = Dropped(writer, name.clone());
        let conn = connect(&address, true).unwrap_or_else(|e| panic!("{e}"));
        let open = |suffix: &str| {
            let table = find_table(&conn, &format!("{name}_{suffix}")).unwrap_or_else(|e| panic!("{e}"));
            MysqlSource::open(conn.clone(), table, Some(Family::Points), None).unwrap_or_else(|e| panic!("{e}"))
        };
        let mixed = open("mixed");
        let losses: Vec<_> = mixed.info().notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedFeature)).collect();
        assert_eq!(losses.len(), 1, "{:?}", mixed.info().notes);
        assert!(losses[0].contains("1 row was left out") && losses[0].contains("EPSG:"), "{}", losses[0].text);
        let clean = open("clean");
        assert!(!clean.info().notes.iter().any(|n| n.contains("doesn't fix a coordinate system")), "{:?}", clean.info().notes);
    }

    /// A walk hands on every row a complete read gives, with the same ids, for a table with a key
    /// and a view without one, in chunks; by area, those in the area; and loads the table whole.
    /// Cancelled partway through a large result, it stops the statement on the server rather
    /// than reading the rest, and the connection reads on. `RUSTGIS_TEST_MYSQL` must allow
    /// creating a table.
    #[test]
    #[ignore = "needs a live MySQL or MariaDB database with table creation rights in RUSTGIS_TEST_MYSQL"]
    fn mysql_live_walks_a_table_in_chunks() {
        let Ok(given) = std::env::var("RUSTGIS_TEST_MYSQL") else { return };
        let _alone = live_alone();
        let super::super::duckdb::Database::Mysql(address) = super::super::duckdb::Database::parse(&given) else {
            panic!("not a connection")
        };
        // Connected as the app connects, but with a session that may write, for the tables made here.
        let cfg = config(&address).unwrap_or_else(|e| panic!("{e}"));
        let password = super::super::duckdb::remembered_password(&address);
        let (mut writer, _) = connect_tls(&cfg, password.as_deref(), Duration::from_secs(60)).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("rustgis_walk_{}", std::process::id());
        let digits = (0..10).map(|d| format!("SELECT {d} AS d")).collect::<Vec<_>>().join(" UNION ALL ");
        let digits = format!("({digits})");
        for sql in [
            format!("DROP VIEW IF EXISTS {name}_v"),
            format!("DROP TABLE IF EXISTS {name}, {name}_big"),
            // No SRID: read as longitude/latitude, x first, on either server (latitudes 0–49.5).
            format!("CREATE TABLE {name} (id INT PRIMARY KEY, label VARCHAR(60), geom POINT NOT NULL)"),
            format!(
                "INSERT INTO {name} SELECT i, REPEAT('x', i % 50), POINT(FLOOR(i / 100), (i % 100) / 2) FROM \
                 (SELECT a.d * 1000 + b.d * 100 + c.d * 10 + e.d + 1 AS i FROM {digits} a, {digits} b, {digits} c, {digits} e) n \
                 WHERE i <= 5000"
            ),
            // Without a key, and with a column of the name a read numbers rows by.
            format!("CREATE VIEW {name}_v AS SELECT label, geom, id AS `rustgis rn` FROM {name}"),
            // Two million rows with a key, sent as they are read, for a walk cancelled partway.
            format!("CREATE TABLE {name}_big (id INT PRIMARY KEY, label VARCHAR(60), geom POINT NOT NULL)"),
            format!("INSERT INTO {name}_big SELECT (b.id - 1) * 5000 + a.id, a.label, a.geom FROM {name} a JOIN {name} b ON b.id <= 400"),
        ] {
            writer.query_drop(sql).unwrap_or_else(|e| panic!("{e}"));
        }
        struct Dropped(mysql::Conn, String);
        impl Drop for Dropped {
            fn drop(&mut self) {
                // A failed drop leaves the tables behind, which the next run drops first.
                let _ = self.0.query_drop(format!("DROP VIEW IF EXISTS {}_v", self.1));
                let _ = self.0.query_drop(format!("DROP TABLE IF EXISTS {0}, {0}_big", self.1));
            }
        }
        let _dropped = Dropped(writer, name.clone());
        let conn = connect(&address, true).unwrap_or_else(|e| panic!("{e}"));
        let open = |relation: &str| {
            let table = find_table(&conn, relation).unwrap_or_else(|e| panic!("{e}"));
            MysqlSource::open(conn.clone(), table, None, None).unwrap_or_else(|e| panic!("{e}"))
        };
        for relation in [name.clone(), format!("{name}_v")] {
            let src = open(&relation);
            let whole = src.read(&Request { extent: None, limit: 250_000, own: None }).unwrap_or_else(|e| panic!("{e}"));
            assert!(whole.complete, "{relation}");
            let mut expected: Vec<u64> = whole.features.iter().map(|f| f.id).collect();
            expected.sort_unstable();
            assert_eq!(expected.len(), 5000, "{relation}");
            let (mut ids, mut chunks) = (Vec::new(), 0);
            let batch = src
                .visit_chunks(None, 64 * 1024, &mut |chunk| {
                    // The walk has a client of its own: the connection reads beside it. Check
                    // non-blockingly first so a fallback to the shared client fails instead of
                    // deadlocking inside the callback.
                    assert!(conn.client.try_lock().is_ok(), "{relation}: walk fell back to the shared client");
                    conn.with(|c| c.query_drop("SELECT 1"))?;
                    chunks += 1;
                    ids.extend(chunk.iter().map(|f| f.id));
                    Ok(())
                })
                .unwrap_or_else(|e| panic!("{e}"));
            assert!(chunks > 1, "{relation}: {chunks} chunks");
            assert_eq!((batch.matched, batch.skipped, batch.complete), (5000, 0, true), "{relation}");
            ids.sort_unstable();
            assert_eq!(ids, expected, "{relation}");
            // Rows 1–2,499 lie west of x = 25.
            let mut west = 0;
            src.visit_chunks(Some(Extent::new(-0.5, -0.5, 24.5, 50.0)), 64 * 1024, &mut |chunk| {
                west += chunk.len();
                Ok(())
            })
            .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(west, 2499, "{relation}");
            let (ds, _) = crate::source::materialize(&src).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(ds.features.len(), 5000, "{relation}");
        }
        // The large table walked whole, then cancelled after its first rows, which stops the walk
        // there and the statement on the server.
        let big = open(&format!("{name}_big"));
        let started = std::time::Instant::now();
        let mut rows = 0;
        big.visit_chunks(None, 1 << 20, &mut |chunk| {
            rows += chunk.len();
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{e}"));
        let whole = started.elapsed();
        assert_eq!(rows, 2_000_000);
        let probe = Arc::new(crate::progress::tests::Counted { after: Some(1000), ..Default::default() });
        let (started, mut handed) = (std::time::Instant::now(), 0);
        let cancelled = {
            let _progress = crate::progress::install(Some(probe.clone()));
            big.visit_chunks(None, 1 << 20, &mut |chunk| {
                handed += chunk.len();
                Ok(())
            })
        };
        let stopped = started.elapsed();
        assert!(matches!(cancelled, Err(DataError::Cancelled)), "{cancelled:?}");
        // It read and handed on rows only until Cancel, well short of the table.
        let read = probe.done.load(std::sync::atomic::Ordering::Relaxed);
        assert!(read <= 1001 && handed <= 1001, "read {read} rows, handed on {handed}");
        // How soon the server stopped sending the rest: timed, which a busy machine varies.
        eprintln!("cancelled in {stopped:?}, whole in {whole:?}");
        // Cancelled before it starts, a walk ends Cancelled even in an area with no rows, where a
        // statement sent before Cancel is looked at would end without a row to look at it on.
        let probe = Arc::new(crate::progress::tests::Counted { cancel: true.into(), ..Default::default() });
        let before = {
            let _progress = crate::progress::install(Some(probe));
            big.visit_chunks(Some(Extent::new(100.0, 0.0, 110.0, 10.0)), 1 << 20, &mut |_| Ok(()))
        };
        assert!(matches!(before, Err(DataError::Cancelled)), "{before:?}");
        // The connection reads on.
        assert_eq!(open(&name).read(&Request { extent: None, limit: 250_000, own: None }).map(|b| b.features.len()).ok(), Some(5000));
    }

    /// Reads every table of a live database: `RUSTGIS_TEST_MYSQL="mysql://user:password@host/db"
    /// cargo test -p rustgis-data -- --ignored mysql_live --nocapture`.
    #[test]
    #[ignore = "needs a live MySQL or MariaDB database in RUSTGIS_TEST_MYSQL"]
    fn mysql_live() {
        let Ok(address) = std::env::var("RUSTGIS_TEST_MYSQL") else { return };
        // Not while another test makes and drops tables it would find.
        let _alone = live_alone();
        let super::super::duckdb::Database::Mysql(address) = super::super::duckdb::Database::parse(&address) else {
            panic!("not a connection")
        };
        let conn = connect(&address, true).unwrap_or_else(|e| panic!("{e}"));
        // A connection the server drops is opened again on the next use, which still works.
        let _ = conn.with(|c| c.query_drop("KILL CONNECTION CONNECTION_ID()"));
        let all = tables(&conn).unwrap_or_else(|e| panic!("after a dropped connection: {e}"));
        assert!(!all.is_empty());
        for t in &all {
            let fams = families(&conn, t).unwrap_or_else(|e| panic!("{}: {e}", t.label()));
            for f in fams {
                let start = std::time::Instant::now();
                let src = MysqlSource::open(conn.clone(), t.clone(), Some(f), None).unwrap_or_else(|e| panic!("{}: {e}", t.label()));
                let opened = start.elapsed();
                let i = src.info();
                let whole = src.read(&Request { extent: None, limit: 250_000, own: None }).unwrap_or_else(|e| panic!("{}: {e}", t.label()));
                let read = start.elapsed() - opened;
                let e = i.extent;
                let q = Extent::new(e.min_x, e.min_y, e.min_x + e.width() / 2.0, e.min_y + e.height() / 2.0);
                let started = std::time::Instant::now();
                let part = src.read(&Request { extent: Some(q), limit: 1000, own: None }).unwrap_or_else(|e| panic!("{}: {e}", t.label()));
                let quarter = started.elapsed();
                // In the table's own system: compared in longitude/latitude, as the request is.
                let to = src.coord_crs().to(crate::raster::Crs::LonLat).unwrap_or_else(|e| panic!("{e}"));
                for ft in &part.features {
                    let g = ft.geometry.as_ref().map(|g| to.geometry(g).extent()).unwrap_or(Extent::EMPTY);
                    assert!(g.intersects(&q.padded(0.01, 0.0)), "{}: feature {} outside the request", t.label(), ft.id);
                }
                let mut ids: Vec<u64> = whole.features.iter().map(|f| f.id).collect();
                ids.sort_unstable();
                ids.dedup();
                assert_eq!(ids.len(), whole.features.len(), "{}: ids repeat", t.label());
                println!(
                    "{:<12} {:<9} {:?} {:>9} rows idx={} crs={} extent=[{:.2} {:.2} {:.2} {:.2}] fields={} all: {} of {} complete={} skipped={} | quarter: {} of {} in {:?} | open {:?} read {:?} notes={:?}",
                    t.label(),
                    f.label(),
                    i.geometry_type,
                    i.count.unwrap_or(0),
                    i.indexed,
                    i.crs,
                    e.min_x,
                    e.min_y,
                    e.max_x,
                    e.max_y,
                    i.fields.len(),
                    whole.features.len(),
                    whole.matched,
                    whole.complete,
                    whole.skipped,
                    part.features.len(),
                    part.matched,
                    quarter,
                    opened,
                    read,
                    i.notes
                );
            }
        }
    }
}
