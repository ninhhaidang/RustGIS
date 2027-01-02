//! PostGIS: the geometry (and geography) tables of a PostgreSQL database, read live in place
//! (desktop only).
//!
//! RustGIS talks to the server itself (the pure-Rust `postgres` client, TLS through rustls), so
//! nothing else needs installing. Extent queries use the column's GiST index (`&&`); the server
//! converts geometry to longitude/latitude (`ST_Transform`, with the server's own PROJ, so every
//! coordinate system in its `spatial_ref_sys` works) and curves to lines. A capped read returns an
//! evenly spread sample, numbered on the server, so only the rows kept cross the network. The
//! connection is read only.
//!
//! What a server sends is hostile input: geometry is decoded by [`wkb`], reads are bounded by
//! `LIMIT`, and statements time out.

mod export;
pub use export::{
    ExportTarget, Exported, MAX_NAME_BYTES, check_name, export_columns, export_new_table, export_new_table_filtered, plain_name,
};

/// Whether two PostgreSQL connections (saved `Database::label()` values or raw DSNs) address the
/// same database or an ambiguous hostname-vs-IP or Unix-socket-vs-TCP pair on the same database
/// name and port. Distinct DNS names are treated as distinct hosts.
pub fn same_database(a: &str, b: &str) -> bool {
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum HostKind {
        Loopback,
        Ip(std::net::IpAddr),
        Name(String),
        #[cfg(unix)]
        Unix(std::path::PathBuf),
    }
    impl HostKind {
        fn parse_tcp(raw: &str) -> Self {
            let lower = raw.to_ascii_lowercase();
            if lower == "localhost" {
                return Self::Loopback;
            }
            if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
                return if ip.is_loopback() { Self::Loopback } else { Self::Ip(ip) };
            }
            Self::Name(lower)
        }
        fn may_match(&self, other: &Self) -> bool {
            if self == other {
                return true;
            }
            match (self, other) {
                // A hostname may resolve to a literal IP address (including loopback).
                (Self::Name(_), Self::Ip(_) | Self::Loopback) | (Self::Ip(_) | Self::Loopback, Self::Name(_)) => true,
                // A Unix socket may serve the same local PostgreSQL server reached over TCP.
                #[cfg(unix)]
                (Self::Unix(_), _) | (_, Self::Unix(_)) => true,
                _ => false,
            }
        }
    }
    fn dsn(raw: &str) -> &str {
        let t = raw.trim();
        t.get(..9)
            .filter(|p| p.eq_ignore_ascii_case("postgres:"))
            .and_then(|_| t.get(9..))
            .filter(|r| !r.starts_with("//"))
            .map_or(t, str::trim)
    }
    fn dbname(c: &postgres::Config) -> &str {
        c.get_dbname().or_else(|| c.get_user()).unwrap_or("postgres")
    }
    let (a, b) = (dsn(a), dsn(b));
    if a == b {
        return true;
    }
    let (Ok((ca, _)), Ok((cb, _))) = (config(a), config(b)) else { return false };
    if dbname(&ca) != dbname(&cb) {
        return false;
    }
    let endpoints = |c: &postgres::Config| -> Vec<(HostKind, u16)> {
        let ports = c.get_ports();
        let port_for = |i: usize| ports.get(i).or_else(|| ports.first()).copied().unwrap_or(5432);
        if !c.get_hostaddrs().is_empty() {
            return c
                .get_hostaddrs()
                .iter()
                .enumerate()
                .map(|(i, ip)| (if ip.is_loopback() { HostKind::Loopback } else { HostKind::Ip(*ip) }, port_for(i)))
                .collect();
        }
        // No host named: libpq's default local server, the same one either way.
        if c.get_hosts().is_empty() {
            return vec![(HostKind::Loopback, port_for(0))];
        }
        c.get_hosts()
            .iter()
            .enumerate()
            .map(|(i, host)| {
                let h = match host {
                    postgres::config::Host::Tcp(name) => HostKind::parse_tcp(name),
                    #[cfg(unix)]
                    postgres::config::Host::Unix(dir) if !DEFAULT_SOCKET_DIRS.iter().any(|d| dir == std::path::Path::new(d)) => {
                        HostKind::Unix(dir.clone())
                    }
                    #[cfg(unix)]
                    postgres::config::Host::Unix(_) => HostKind::Loopback,
                };
                (h, port_for(i))
            })
            .collect()
    };
    let ea = endpoints(&ca);
    let eb = endpoints(&cb);
    ea.iter().any(|(ha, pa)| eb.iter().any(|(hb, pb)| pa == pb && ha.may_match(hb)))
}

/// Server-side identity of a connected PostgreSQL cluster and database
/// (`<system_identifier>:<datname>`), when `pg_control_system()` is readable.
/// Two distinct connection strings (DNS aliases, LAN IP vs localhost) that reach the same
/// PostgreSQL cluster and database return the same identity.
pub fn server_identity(conn: &Conn) -> Option<String> {
    conn.server_identity()
}

/// Whether a server that answered the identity's query with this error will again: it doesn't let
/// the user ask, or has no such function. A query cancelled or timed out is asked again next time.
fn never_says_identity(code: Option<&postgres::error::SqlState>) -> bool {
    use postgres::error::SqlState;
    [&SqlState::INSUFFICIENT_PRIVILEGE, &SqlState::UNDEFINED_FUNCTION, &SqlState::FEATURE_NOT_SUPPORTED]
        .into_iter()
        .any(|c| code == Some(c))
}

/// Queries the cluster system identifier and current database name on an active client or
/// transaction. Returns `None` if `pg_control_system()` is unavailable or restricted.
/// Queries PostgreSQL's cluster `system_identifier` and `current_database()` on `c`.
/// Returns `Err` on query/transport failure so callers can distinguish transient errors from
/// absence (`Ok(None)`), and never cache a failed probe.
pub(super) fn server_identity_on<C: postgres::GenericClient>(c: &mut C) -> std::result::Result<Option<String>, postgres::Error> {
    let Some(row) = c.query_opt("SELECT system_identifier::text, current_database()::text FROM pg_control_system()", &[])? else {
        return Ok(None);
    };
    let sys: String = row.try_get(0)?;
    let db: String = row.try_get(1)?;
    Ok(Some(format!("{sys}:{db}")))
}

use super::client_pool::{Lease, Pool};
use super::edits::{Conflict, Edits, HeldIn, Saved, StoredChange};
use super::pg_where::{self, Kind, Where};
use super::{Applied, Batch, Family, FeatureSource, Narrowed, Reproject, Request, SourceInfo, clamp_limit, in_request, stride};
use crate::raster::Crs;
use crate::raster::heights::{HEIGHTS_UNTOLD, HeightFault, TableHeights};
use crate::{DataError, Feature, Field, FieldType, GeometryType, Result, Value, Zm, wkb};
use postgres::types::{ToSql, Type};
use rustgis_geom::Extent;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

/// How long a statement may run on the server.
const STATEMENT_TIMEOUT: &str = "120s";

/// How long connecting may take, when the connection doesn't say.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a walk waits for the server's next row before it stops the statement and fails: the
/// statement timeout and half a minute, as a MySQL read waits.
const WALK_IDLE: Duration = Duration::from_secs(150);

/// A shorter [`WALK_IDLE`] for a test, in milliseconds; none when 0.
#[cfg(test)]
static WALK_IDLE_TEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How long a walk waits for the server's next row ([`WALK_IDLE`]).
fn walk_idle() -> Duration {
    #[cfg(test)]
    {
        let ms = WALK_IDLE_TEST.load(Ordering::Relaxed);
        if ms > 0 {
            return Duration::from_millis(ms);
        }
    }
    WALK_IDLE
}

/// Tables with an estimated row count above this aren't counted exactly when opened.
const EXACT_COUNT_BELOW: f64 = 2_000_000.0;

/// The most rows a layer loaded to be edited holds ([`PostgisSource::read_editable`]); a table of
/// several geometry types loads each as its own layer.
pub const MAX_EDITABLE: usize = 100_000;

/// How long, in seconds, counting or measuring a table when it opens may take (one never analyzed
/// has no estimate, and could be large): past it the count or extent is left unknown.
const PROBE_TIMEOUT: u32 = 10;

/// A geometry (or geography) column of a table or view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub schema: String,
    pub name: String,
    pub column: String,
    /// The SRID the column is declared with (0: unconstrained).
    pub srid: i32,
    /// The declared geometry type (`POINT`, `MULTIPOLYGON`, `GEOMETRY`…).
    pub kind: String,
    pub geography: bool,
    /// Whether the table has other geometry columns (its label then names the column).
    pub several: bool,
}

impl Table {
    /// Its name: with its schema unless that is `public`, and `:column` when it has several.
    pub fn label(&self) -> String {
        let base = if self.schema == "public" { self.name.clone() } else { format!("{}.{}", self.schema, self.name) };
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

    /// The column as a geometry.
    fn geom(&self) -> String {
        if self.geography { format!("{}::geometry", ident(&self.column)) } else { ident(&self.column) }
    }

    /// The geometry families a declared type holds; `None` for `GEOMETRY` (any).
    fn declared_family(&self) -> Option<Family> {
        family_of(&self.kind)
    }
}

/// The family of a PostGIS geometry type name (`MULTIPOLYGON`, `POINTM`, `CURVEPOLYGON`…).
fn family_of(kind: &str) -> Option<Family> {
    let k = kind.to_ascii_uppercase();
    let k = k.strip_prefix("MULTI").unwrap_or(&k);
    if k.starts_with("POINT") {
        Some(Family::Points)
    } else if k.starts_with("CURVEPOLYGON") {
        Some(Family::Polygons)
    } else if k.starts_with("LINESTRING") || k.starts_with("CIRCULARSTRING") || k.starts_with("COMPOUNDCURVE") || k.starts_with("CURVE") {
        Some(Family::Lines)
    } else if k.starts_with("POLYGON")
        || k.starts_with("SURFACE")
        || k.starts_with("TRIANGLE")
        || k.starts_with("TIN")
        || k.starts_with("POLYHEDRALSURFACE")
    {
        Some(Family::Polygons)
    } else {
        None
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
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn refused_login(e: &postgres::Error) -> bool {
    // 28000 also covers access-policy and role failures that a password cannot fix.
    matches!(e.code(), Some(&postgres::error::SqlState::INVALID_PASSWORD))
        // tokio-postgres exposes no typed discriminator for this client-side config error.
        // The no-password handshake in the engine regression guards its exact source message.
        || std::error::Error::source(e).is_some_and(|s| s.to_string() == "password missing")
}

fn err(e: postgres::Error) -> DataError {
    // The server's own message (a missing table, a failed password) rather than "db error".
    let message = e.as_db_error().map(|db| db.message().to_string()).unwrap_or_else(|| e.to_string());
    if refused_login(&e) { DataError::Login(message) } else { DataError::Format(message) }
}

// ---------------------------------------------------------------------------------------------
// Connections

/// How the connection is protected (libpq's `sslmode`).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Tls {
    /// No TLS (`disable`).
    Disable,
    /// TLS when the server has it (`prefer`, libpq's default) or always (`require`), without
    /// checking the server's certificate, as libpq does: encrypted, but not proof against a
    /// server in the middle. `verify-full` is.
    Unverified,
    /// TLS with the server's certificate checked (`verify-ca`, `verify-full`): against the
    /// certificates of `sslrootcert` (a private authority), else the web's roots.
    Verified(Option<std::path::PathBuf>),
}

/// Host-scoped passwords from libpq's password file, keyed by the `(host, port)` each configured
/// host is matched by ([`spec_pgpass_key`]), so a multi-host connection never hands one endpoint's
/// password-file entry to another.
type HostPasswords = std::collections::BTreeMap<(String, u16), String>;

/// A connection to a server, shared by every layer read from it (a database of many tables
/// shouldn't take as many of its connections): a small pool of clients
/// ([`Pool::read_size`], one for a connection that saves), each statement or transaction on one
/// of them, so a slow read holds up the other layers only when every client is busy. A walk of a
/// pool of one has a client of its own ([`Conn::walk`]).
pub struct Conn {
    config: postgres::Config,
    host_passwords: HostPasswords,
    tls: Tls,
    /// Whether the connection isn't encrypted (`sslmode=disable`, or `prefer` when the server
    /// offered no TLS). Once one of its clients is encrypted it stays encrypted: it never goes
    /// back, and later clients must be encrypted too ([`Conn::admit`]).
    plain: AtomicBool,
    /// A connection that saves edits ([`connect_writable`]); every other one is read only.
    writable: bool,
    /// Server-side cluster + database identity (`<system_identifier>:<datname>`), invalidated on
    /// reconnect so a failover or proxy switch cannot reuse a stale identity.
    server_id: Mutex<Option<Option<String>>>,
    /// Bumped on every `reconnect_client` so a concurrent identity probe from an older client
    /// cannot overwrite the cleared cache after failover.
    reconnect_gen: std::sync::atomic::AtomicU64,
    clients: Pool<PgClient>,
}

/// A client of the pool, and whether it is unencrypted.
struct PgClient {
    client: postgres::Client,
    plain: bool,
    epoch: u64,
    /// The identity of the server this client is on, once asked; `Some(None)` where it doesn't say.
    server_id: Option<Option<String>>,
}

impl PgClient {
    /// The identity of the server this client is on, asked once: outside a transaction, which a
    /// server that refuses to say would end.
    fn known_server(&mut self) -> Option<String> {
        if self.server_id.is_none() {
            self.server_id = match server_identity_on(&mut self.client) {
                Ok(id) => Some(id),
                // Refused by the server, as it will be again.
                Err(e) if never_says_identity(e.code()) => Some(None),
                Err(_) => None,
            };
        }
        self.server_id.clone().flatten()
    }
}

/// The client a walk runs on ([`Conn::walk`]).
#[derive(Clone, Copy)]
struct WalkedOn<'a> {
    /// Whether it is unencrypted.
    plain: bool,
    /// The identity verified on it, if the server says one.
    server_id: Option<&'a str>,
}

impl super::client_pool::Client for PgClient {
    fn is_closed(&self) -> bool {
        self.client.is_closed()
    }
}

impl Conn {
    /// A connection whose pool starts with `first`: a writable one keeps to that one client.
    fn new(config: postgres::Config, tls: Tls, plain: bool, writable: bool, first: Option<postgres::Client>) -> Self {
        let size = if writable { 1 } else { Pool::<PgClient>::read_size() };
        let first = first.map(|client| PgClient { client, plain, epoch: 0, server_id: None });
        Conn {
            config,
            host_passwords: HostPasswords::new(),
            tls,
            plain: AtomicBool::new(plain),
            writable,
            server_id: Mutex::new(None),
            reconnect_gen: std::sync::atomic::AtomicU64::new(0),
            clients: Pool::new(size, first),
        }
    }

    fn with_host_passwords(mut self, host_passwords: HostPasswords) -> Self {
        self.host_passwords = host_passwords;
        self
    }

    fn redact(&self, error: DataError) -> DataError {
        redacted_with(&self.config, &self.host_passwords, error)
    }

    /// Server-side cluster + database identity (`<system_identifier>:<datname>`), cached on this
    /// connection only when the probe succeeds and cleared on reconnect; a transient error is
    /// never cached as `None`.
    pub fn server_identity(&self) -> Option<String> {
        if let Some(cached) = self.server_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
            return cached;
        }
        let epoch = self.reconnect_gen.load(Ordering::Acquire);
        match self.once(("identify", "identified"), server_identity_on) {
            Ok(id) => {
                let mut slot = self.server_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if self.reconnect_gen.load(Ordering::Acquire) == epoch {
                    *slot = Some(id.clone());
                }
                id
            }
            Err(_) => None,
        }
    }

    /// Non-blocking accessor for an already-probed [`Conn::server_identity`] (safe on the UI thread).
    pub fn cached_server_identity(&self) -> Option<String> {
        self.server_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone().flatten()
    }

    fn is_plain(&self) -> bool {
        self.plain.load(Ordering::Acquire)
    }

    /// Takes a new client's encryption into the connection's: an encrypted one makes the
    /// connection encrypted for good; an unencrypted one is refused once it is. One store, never
    /// back to unencrypted, so clients connecting at once can't undo it.
    fn admit(&self, plain: bool) -> Result<()> {
        if !plain {
            self.plain.store(false, Ordering::Release);
            return Ok(());
        }
        // A connection that was encrypted isn't continued in the clear.
        if !self.is_plain() {
            return Err(DataError::Format(
                "the server no longer offers TLS: connect again with Home › Add › Add Data › Database… to accept that".into(),
            ));
        }
        Ok(())
    }

    /// Whether a client can't be used: closed, unencrypted on a connection since encrypted (made
    /// before another client was), or opened before a reconnect (which may point at a superseded
    /// server behind a proxy).
    fn unusable(&self, c: Option<&PgClient>) -> bool {
        let epoch = self.reconnect_gen.load(Ordering::Acquire);
        c.is_none_or(|c| c.client.is_closed() || (c.plain && !self.is_plain()) || c.epoch != epoch)
    }

    /// Whether it has a client that may be open; one running a query or save counts, without
    /// blocking the global `live()` lock.
    fn has_open_client(&self) -> bool {
        self.clients.has_open()
    }

    fn reconnect_cfg(&self) -> postgres::Config {
        let mut cfg = self.config.clone();
        if !self.is_plain() {
            cfg.ssl_mode(postgres::config::SslMode::Require);
        }
        cfg
    }

    fn reconnect_client(&self) -> Result<PgClient> {
        let cfg = self.reconnect_cfg();
        let (mut client, plain) = open_client(&cfg, &self.host_passwords, &self.tls, self.writable)?;
        self.admit(plain)?;
        let new_id = server_identity_on(&mut client).ok().flatten();
        let mut slot = self.server_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let same_server = new_id.as_deref().is_some_and(|id| slot.as_ref().and_then(|s| s.as_deref()) == Some(id));
        let epoch = if same_server {
            // Healthy pool expansion to the same server: keep existing pooled clients valid.
            self.reconnect_gen.load(Ordering::Acquire)
        } else {
            // Reconnected to a different server or identity probe failed: invalidate pre-reconnect
            // pooled clients and update/clear cached identity.
            let next = self.reconnect_gen.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
            *slot = new_id.clone().map(Some);
            next
        };
        Ok(PgClient { client, plain, epoch, server_id: new_id.map(Some) })
    }

    /// Runs `f` with the client, connecting again when the connection dropped: a drop (a server
    /// restart, an idle timeout) shows only when it is used, so `f` runs once more on a new one.
    /// `f` runs on one client of the pool, taken for it alone.
    fn with<T>(&self, mut f: impl FnMut(&mut postgres::Client) -> std::result::Result<T, postgres::Error>) -> Result<T> {
        self.with_client(|c| f(&mut c.client))
    }

    /// [`Conn::with`], and the identity of the server `f` ran on.
    fn with_known<T>(
        &self,
        mut f: impl FnMut(&mut postgres::Client) -> std::result::Result<T, postgres::Error>,
    ) -> Result<(T, Option<String>)> {
        self.with_client(|c| {
            let id = c.known_server();
            Ok((f(&mut c.client)?, id))
        })
    }

    fn with_client<T>(&self, mut f: impl FnMut(&mut PgClient) -> std::result::Result<T, postgres::Error>) -> Result<T> {
        let mut lease = self.lease()?;
        for attempt in 0..2 {
            let leased = lease.client.as_mut().ok_or_else(|| DataError::Format("not connected".into()))?;
            let r = f(leased);
            let client = &leased.client;
            if !client.is_closed() || attempt == 1 || r.is_ok() {
                return r.map_err(|e| self.redact(err(e)));
            }
            // The closed client isn't given back; the next is taken like any other.
            drop(lease);
            lease = self.lease()?;
        }
        Err(DataError::Format("not connected".into()))
    }

    /// Takes a client that can be used from the pool: one closed, or unencrypted on a connection
    /// since encrypted, is let go and another taken, so a refused connect waits for a busy client
    /// as any other read does. It ends: the clients let go are the idle ones there were, and a new
    /// one is stale only when another made the connection encrypted, which happens once.
    fn lease(&self) -> Result<Lease<'_, PgClient>> {
        loop {
            let mut lease = self.clients.take(|| self.reconnect_client())?;
            if !self.unusable(lease.client.as_ref()) {
                return Ok(lease);
            }
            lease.client = None;
        }
    }

    /// Runs `f` once, without the reconnect of [`Conn::with`]: a write that failed when the connection
    /// dropped may have been committed, so it must not run again on a new one. `during` and `done`
    /// say what the connection dropped in and what may have been done ("save", "saved").
    fn once<T>(
        &self,
        (during, done): (&str, &str),
        f: impl FnOnce(&mut postgres::Client) -> std::result::Result<T, postgres::Error>,
    ) -> Result<T> {
        let mut lease = self.lease()?;
        let client = &mut lease.client.as_mut().ok_or_else(|| DataError::Format("not connected".into()))?.client;
        let r = f(client);
        // A closed client isn't given back.
        let dropped = client.is_closed();
        match r {
            Ok(v) => Ok(v),
            Err(_) if dropped => {
                Err(DataError::Format(format!("the connection dropped during the {during}: it may have been {done}, so check the table")))
            }
            Err(e) => Err(self.redact(err(e))),
        }
    }

    /// Runs `f` in a read-only transaction seeing one snapshot of the database (`REPEATABLE
    /// READ`), its statements timing out after `timeout` seconds when given. The transaction begins and
    /// takes its timeout in one message, one round trip to the server, and is rolled back when `f`
    /// fails.
    fn snapshot<T>(
        &self,
        timeout: Option<u32>,
        f: impl FnMut(&mut postgres::Client) -> std::result::Result<T, postgres::Error>,
    ) -> Result<T> {
        self.snapshot_on(timeout, |_| (), f).map(|(v, ())| v)
    }

    /// [`Conn::snapshot`], and the identity of the server `f` ran on.
    fn snapshot_known<T>(
        &self,
        timeout: Option<u32>,
        f: impl FnMut(&mut postgres::Client) -> std::result::Result<T, postgres::Error>,
    ) -> Result<(T, Option<String>)> {
        self.snapshot_on(timeout, PgClient::known_server, f)
    }

    /// [`Conn::snapshot`], and what `before` gave of its client before the transaction.
    fn snapshot_on<T, B>(
        &self,
        timeout: Option<u32>,
        before: impl Fn(&mut PgClient) -> B,
        mut f: impl FnMut(&mut postgres::Client) -> std::result::Result<T, postgres::Error>,
    ) -> Result<(T, B)> {
        let begin = begin_snapshot(timeout);
        let mut lease = self.lease()?;
        for attempt in 0..2 {
            let first = before(lease.client.as_mut().ok_or_else(|| DataError::Format("not connected".into()))?);
            let r = Snapshot { slot: &mut lease.client, open: true }.run(&begin, &mut f);
            // As in `with`: a client that dropped (or was let go) runs `f` once more on a new one,
            // which is safe for a read-only snapshot.
            let closed = lease.client.as_ref().is_none_or(|c| c.client.is_closed());
            match r {
                Some(Ok(v)) => return Ok((v, first)),
                Some(Err(e)) if attempt == 1 || !closed => return Err(self.redact(err(e))),
                _ => {}
            }
            drop(lease);
            lease = self.lease()?;
        }
        Err(DataError::Format("not connected".into()))
    }

    /// Runs `f` in a read-only transaction seeing one snapshot of the database (`REPEATABLE
    /// READ`), for a walk that hands on rows as it reads them. A connection that dropped while
    /// idle shows when the transaction begins, and only then is `f` run on a new one: once `f`
    /// ran, running it again would hand on rows twice.
    ///
    /// A pool of one (a connection that saves, or one thread) opens another client for the walk,
    /// read only and closed after it, so its other reads and saves go on. When none opens (the
    /// server at its connection limit, say), and on a larger pool, the walk holds its client from
    /// the pool until it ends, as one long read does. Its snapshot holds back vacuum of the rows
    /// it can see until it ends. A client whose walk failed isn't given back: a cancel request
    /// sent for it may still reach its next statement.
    /// `f` is told which client the walk runs on: another can take the connection to another server
    /// ([`Conn::cached_server_identity`]) before it ends.
    fn walk<T>(&self, mut f: impl FnMut(&mut postgres::Transaction<'_>, WalkedOn<'_>) -> Result<T>) -> Result<T> {
        if self.clients.most() == 1 {
            // `open_client` is synchronous and doesn't check Cancel during sign-in:
            // `connect_timeout` bounds TCP connect, not a silent peer that accepts and says
            // nothing (which holds the read until the connection drops). `progress::check()` runs
            // as soon as it returns so no statement is sent if Cancel was pressed meanwhile.
            let own = open_client(&self.reconnect_cfg(), &self.host_passwords, &self.tls, false)
                .and_then(|(client, plain)| self.admit(plain).map(|()| (client, plain)));
            crate::progress::check()?;
            if let Ok((mut client, plain)) = own {
                let expected = self.cached_server_identity();
                match self.walk_on_own(&mut client, plain, expected.as_deref(), &mut f) {
                    Ok(Some(r)) => return r,
                    // Dedicated client reached a different backend or could not verify the cached
                    // server identity: discard it and fall back to the pooled client.
                    Ok(None) => {}
                    Err(e) => return Err(self.redact(err(e))),
                }
            }
        }
        let mut lease = self.lease()?;
        for attempt in 0..2 {
            let ran = {
                let leased = lease.client.as_mut().ok_or_else(|| DataError::Format("not connected".into()))?;
                let id = leased.known_server();
                self.walk_on(&mut leased.client, WalkedOn { plain: leased.plain, server_id: id.as_deref() }, &mut f)
            };
            let e = match ran {
                Ok(r) => {
                    if r.is_err() {
                        lease.client = None;
                    }
                    return r;
                }
                Err(e) => e,
            };
            let closed = lease.client.as_ref().is_none_or(|c| c.client.is_closed());
            if attempt == 1 || !closed {
                return Err(self.redact(err(e)));
            }
            // The closed client isn't given back; the next is taken like any other.
            drop(lease);
            lease = self.lease()?;
        }
        Err(DataError::Format("not connected".into()))
    }

    /// Runs `f` on `client` in one read-only snapshot, for [`Conn::walk`]: the outer error when it
    /// couldn't begin, so `f` never ran.
    fn walk_on<T>(
        &self,
        client: &mut postgres::Client,
        on: WalkedOn<'_>,
        f: &mut impl FnMut(&mut postgres::Transaction<'_>, WalkedOn<'_>) -> Result<T>,
    ) -> std::result::Result<Result<T>, postgres::Error> {
        let mut t = client.build_transaction().isolation_level(postgres::IsolationLevel::RepeatableRead).read_only(true).start()?;
        // A walk that failed is rolled back as `t` goes, before its client is let go.
        Ok(f(&mut t, on).and_then(|r| t.commit().map(|()| r).map_err(|e| self.redact(err(e)))))
    }

    /// Runs `f` on a dedicated walk client in one read-only snapshot, verifying the client's
    /// server identity inside the transaction when the connection has a cached identity. Returns
    /// `Ok(None)` when the identity mismatches or cannot be established, so the caller can discard
    /// the dedicated client and fall back to the pool.
    fn walk_on_own<T>(
        &self,
        client: &mut postgres::Client,
        plain: bool,
        expected_server_id: Option<&str>,
        f: &mut impl FnMut(&mut postgres::Transaction<'_>, WalkedOn<'_>) -> Result<T>,
    ) -> std::result::Result<Option<Result<T>>, postgres::Error> {
        // With none cached there is nothing to match, but the rows are still from one server; asked
        // outside the transaction, which a refusal would end.
        let own_id = if expected_server_id.is_none() { server_identity_on(client).ok().flatten() } else { None };
        let mut t = client.build_transaction().isolation_level(postgres::IsolationLevel::RepeatableRead).read_only(true).start()?;
        if let Some(expected) = expected_server_id
            && server_identity_on(&mut t).ok().flatten().as_deref() != Some(expected)
        {
            return Ok(None);
        }
        // A walk that failed is rolled back as `t` goes, before its client is let go.
        let on = WalkedOn { plain, server_id: expected_server_id.or(own_id.as_deref()) };
        Ok(Some(f(&mut t, on).and_then(|r| t.commit().map(|()| r).map_err(|e| self.redact(err(e))))))
    }
}

/// The message beginning a [`Conn::snapshot`]: a read-only `REPEATABLE READ` transaction, and its
/// statements' timeout in seconds when given (a number, so nothing else can reach the batch).
fn begin_snapshot(timeout: Option<u32>) -> String {
    let begin = "START TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY";
    match timeout {
        Some(secs) => format!("{begin}; SET LOCAL statement_timeout = '{secs}s'"),
        None => begin.to_string(),
    }
}

/// A leased client in a [`Conn::snapshot`]'s transaction, rolled back as it goes unless it was
/// committed, so the client goes back to the pool outside a transaction.
struct Snapshot<'a> {
    slot: &'a mut Option<PgClient>,
    open: bool,
}

impl Snapshot<'_> {
    /// Begins the transaction, runs `f` in it and commits; `None` without a client.
    fn run<T>(
        mut self,
        begin: &str,
        f: &mut impl FnMut(&mut postgres::Client) -> std::result::Result<T, postgres::Error>,
    ) -> Option<std::result::Result<T, postgres::Error>> {
        let c = &mut self.slot.as_mut()?.client;
        let r = (|| {
            c.batch_execute(begin)?;
            let v = f(c)?;
            c.batch_execute("COMMIT")?;
            Ok(v)
        })();
        self.open = r.is_err();
        Some(r)
    }
}

impl Drop for Snapshot<'_> {
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        // A client that can't take the rollback is let go rather than given back, so no client
        // goes back to the pool inside a transaction.
        let ended = self.slot.as_mut().is_some_and(|c| !c.client.is_closed() && c.client.batch_execute("ROLLBACK").is_ok());
        if !ended {
            *self.slot = None;
        }
    }
}

/// Connects, with the password taken out of any error: a server or the client may echo what it was given.
fn open_client(config: &postgres::Config, host_passwords: &HostPasswords, tls: &Tls, writable: bool) -> Result<(postgres::Client, bool)> {
    connect_client(config, host_passwords, tls, writable).map_err(|e| redacted_with(config, host_passwords, e))
}

fn redacted_with(config: &postgres::Config, host_passwords: &HostPasswords, error: DataError) -> DataError {
    let mut secrets: Vec<&str> = Vec::with_capacity(host_passwords.len() + 1);
    if let Some(password) = config.get_password().and_then(|p| std::str::from_utf8(p).ok()) {
        secrets.push(password);
    }
    secrets.extend(host_passwords.values().map(String::as_str));
    error.redact_secrets(&secrets)
}

/// One configured host/address paired with its port, before any DNS resolution.
#[derive(Clone, Debug)]
enum HostSpec<'a> {
    Addr {
        host: Option<&'a str>,
        addr: std::net::IpAddr,
        port: u16,
    },
    Tcp {
        name: &'a str,
        port: u16,
    },
    #[cfg(unix)]
    Unix {
        path: &'a std::path::Path,
        port: u16,
    },
    Raw,
}

/// SplitMix64 Fisher-Yates shuffle so `load_balance_hosts=random` needs no extra dependency.
fn shuffle_with<T>(items: &mut [T], mut state: u64) {
    if items.len() < 2 {
        return;
    }
    for i in (1..items.len()).rev() {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        let j = usize::try_from(z % (i as u64 + 1)).unwrap_or(0);
        items.swap(i, j);
    }
}

fn random_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

/// Configured hosts paired with their ports without resolving DNS yet.
fn host_specs(config: &postgres::Config) -> Vec<HostSpec<'_>> {
    let ports = config.get_ports();
    let port_for = |i: usize| ports.get(i).or_else(|| ports.first()).copied().unwrap_or(5432);
    if !config.get_hostaddrs().is_empty() {
        if (!config.get_hosts().is_empty() && config.get_hosts().len() != config.get_hostaddrs().len())
            || (ports.len() > 1 && ports.len() != config.get_hostaddrs().len())
        {
            return vec![HostSpec::Raw];
        }
        return config
            .get_hostaddrs()
            .iter()
            .enumerate()
            .map(|(i, addr)| {
                let host = match config.get_hosts().get(i) {
                    Some(postgres::config::Host::Tcp(name)) => Some(name.as_str()),
                    #[cfg(unix)]
                    Some(postgres::config::Host::Unix(_)) => None,
                    None => None,
                };
                HostSpec::Addr { host, addr: *addr, port: port_for(i) }
            })
            .collect();
    }
    // No host is the default local socket.
    if config.get_hosts().is_empty() {
        return vec![HostSpec::Raw];
    }
    // A mismatched port list is the driver's error to report, not ours to pick a port for.
    if ports.len() > 1 && ports.len() != config.get_hosts().len() {
        return vec![HostSpec::Raw];
    }
    let specs: Vec<_> = config
        .get_hosts()
        .iter()
        .enumerate()
        .map(|(i, host)| {
            let port = port_for(i);
            match host {
                postgres::config::Host::Tcp(name) => HostSpec::Tcp { name: name.as_str(), port },
                #[cfg(unix)]
                postgres::config::Host::Unix(path) => HostSpec::Unix { path: path.as_path(), port },
            }
        })
        .collect();
    if specs.is_empty() { vec![HostSpec::Raw] } else { specs }
}

fn default_resolve(name: &str, port: u16) -> std::io::Result<Vec<std::net::IpAddr>> {
    use std::net::ToSocketAddrs;
    Ok((name, port).to_socket_addrs()?.map(|addr| addr.ip()).collect())
}

/// Resolve one host entry into per-address `postgres::Config` candidates.
fn resolve_host_candidates(
    config: &postgres::Config,
    spec: &HostSpec<'_>,
    resolve: &mut impl FnMut(&str, u16) -> std::io::Result<Vec<std::net::IpAddr>>,
    shuffle_seed: Option<u64>,
) -> Vec<postgres::Config> {
    match *spec {
        HostSpec::Addr { host, addr, port } => vec![connect_config_at(config, host, Some(addr), None, port)],
        HostSpec::Tcp { name, port } => match resolve(name, port) {
            Ok(mut addrs) if !addrs.is_empty() => {
                if let Some(seed) = shuffle_seed {
                    shuffle_with(&mut addrs, seed);
                }
                addrs.into_iter().map(|addr| connect_config_at(config, Some(name), Some(addr), None, port)).collect()
            }
            Ok(_) | Err(_) => vec![connect_config_at(config, Some(name), None, None, port)],
        },
        #[cfg(unix)]
        HostSpec::Unix { path, port } => vec![connect_config_at(config, None, None, Some(path), port)],
        HostSpec::Raw => vec![config.clone()],
    }
}

fn load_balance_seed(config: &postgres::Config) -> Option<u64> {
    (config.get_load_balance_hosts() == postgres::config::LoadBalanceHosts::Random).then(random_seed)
}

/// Configured hosts in attempt order, paired with their per-host address shuffle seed (if any).
fn planned_hosts(config: &postgres::Config, shuffle_seed: Option<u64>) -> Vec<(HostSpec<'_>, Option<u64>)> {
    let mut specs = host_specs(config);
    if let Some(seed) = shuffle_seed {
        shuffle_with(&mut specs, seed);
    }
    specs
        .into_iter()
        .enumerate()
        .map(|(idx, spec)| {
            let host_seed = shuffle_seed.map(|s| s.wrapping_add(idx as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
            (spec, host_seed)
        })
        .collect()
}

/// Every address the configured hosts name, one connection setting each: libpq stops trying a
/// host's addresses once one gives an answer, so a refused login is not hidden by a later
/// address that refuses the connection (#5371).
#[cfg(test)]
fn connect_candidates(config: &postgres::Config) -> Vec<postgres::Config> {
    let seed = load_balance_seed(config);
    let mut resolve = default_resolve;
    planned_hosts(config, seed)
        .iter()
        .flat_map(|(spec, host_seed)| resolve_host_candidates(config, spec, &mut resolve, *host_seed))
        .collect()
}

/// Whether `e` came from TLS negotiation or an unsupported authentication method rather than a
/// transport failure (matches `tokio-postgres` 0.7's `Kind::Tls` / `Kind::Authentication` Display
/// text).
fn is_tls_or_auth_error(e: &postgres::Error) -> bool {
    matches!(e.to_string().as_str(), "error performing TLS handshake" | "authentication error")
}

/// [`resolve_host_candidates`]'s copy of the connection settings for one host address.
fn connect_config_at(
    config: &postgres::Config,
    host: Option<&str>,
    hostaddr: Option<std::net::IpAddr>,
    path: Option<&std::path::Path>,
    port: u16,
) -> postgres::Config {
    let mut one = postgres::Config::new();
    if let Some(v) = config.get_user() {
        one.user(v);
    }
    if let Some(v) = config.get_password() {
        one.password(v);
    }
    if let Some(v) = config.get_dbname() {
        one.dbname(v);
    }
    if let Some(v) = config.get_options() {
        one.options(v);
    }
    if let Some(v) = config.get_application_name() {
        one.application_name(v);
    }
    one.ssl_mode(config.get_ssl_mode());
    one.ssl_negotiation(config.get_ssl_negotiation());
    if let Some(v) = config.get_connect_timeout() {
        one.connect_timeout(*v);
    }
    if let Some(v) = config.get_tcp_user_timeout() {
        one.tcp_user_timeout(*v);
    }
    one.keepalives(config.get_keepalives());
    one.keepalives_idle(config.get_keepalives_idle());
    if let Some(v) = config.get_keepalives_interval() {
        one.keepalives_interval(v);
    }
    if let Some(v) = config.get_keepalives_retries() {
        one.keepalives_retries(v);
    }
    one.target_session_attrs(config.get_target_session_attrs());
    one.channel_binding(config.get_channel_binding());
    one.load_balance_hosts(config.get_load_balance_hosts());
    if let Some(host) = host {
        one.host(host);
    }
    if let Some(addr) = hostaddr {
        one.hostaddr(addr);
    }
    #[cfg(not(unix))]
    let _ = path;
    #[cfg(unix)]
    if let Some(path) = path {
        one.host_path(path);
    }
    one.port(port);
    one
}

/// The error a connection attempt was given, with the server's own message or the transport
/// cause.
fn connect_error(e: postgres::Error) -> DataError {
    let message = match e.as_db_error() {
        Some(db) => db.message().to_string(),
        // The cause ("password authentication failed", "connection refused"), not just
        // "error connecting to server".
        None => std::error::Error::source(&e).map(|s| format!("{e}: {s}")).unwrap_or_else(|| e.to_string()),
    };
    if refused_login(&e) { DataError::Login(message) } else { DataError::Format(message) }
}

/// Connects with `config` over `tls`, setting up the session: read only unless `writable`, the
/// statement timeout, full float precision, and dates as ISO text in UTC. The second value says
/// whether the connection is unencrypted (`sslmode=disable`, or `prefer` when the server offered
/// no TLS).
fn connect_client(
    config: &postgres::Config,
    host_passwords: &HostPasswords,
    tls: &Tls,
    writable: bool,
) -> Result<(postgres::Client, bool)> {
    let seed = load_balance_seed(config);
    connect_client_with(config, host_passwords, tls, writable, default_resolve, seed)
}

/// How `connect_client_with` responds to an error from a connect or session-init step.
enum AttemptFlow {
    Return(DataError),
    NextHost,
    NextAddress,
}

/// Classifies a connect or session-init error. On total failure, precedence is:
/// 1) first login refusal (`DataError::Login`), so credential callers always see a rejected login;
/// 2) first protocol/server error (DB error, TLS handshake, or unsupported auth), kept over later
///    transport or failover errors;
/// 3) last transport error.
fn record_attempt_error(
    e: postgres::Error,
    multi_host: bool,
    login_error: &mut Option<postgres::Error>,
    preferred_error: &mut Option<postgres::Error>,
    last_error: &mut Option<postgres::Error>,
) -> AttemptFlow {
    if refused_login(&e) {
        if !multi_host {
            return AttemptFlow::Return(connect_error(e));
        }
        login_error.get_or_insert(e);
        return AttemptFlow::NextHost;
    }
    if e.as_db_error().is_some() {
        if !multi_host {
            return AttemptFlow::Return(connect_error(e));
        }
        preferred_error.get_or_insert(e);
        return AttemptFlow::NextHost;
    }
    if is_tls_or_auth_error(&e) {
        preferred_error.get_or_insert(e);
        return AttemptFlow::NextAddress;
    }
    *last_error = Some(e);
    AttemptFlow::NextAddress
}

fn connect_client_with(
    config: &postgres::Config,
    host_passwords: &HostPasswords,
    tls: &Tls,
    writable: bool,
    mut resolve: impl FnMut(&str, u16) -> std::io::Result<Vec<std::net::IpAddr>>,
    shuffle_seed: Option<u64>,
) -> Result<(postgres::Client, bool)> {
    let tls_config = match tls {
        Tls::Disable => None,
        Tls::Unverified | Tls::Verified(_) => Some(rustls_config(tls)?),
    };
    let planned = planned_hosts(config, shuffle_seed);
    let multi_host = planned.len() > 1;
    let mut login_error = None;
    let mut preferred_error = None;
    let mut last_error = None;
    for (spec, host_seed) in &planned {
        let host_pw = if !host_passwords.is_empty() { host_passwords.get(&spec_pgpass_key(config, spec)) } else { None };
        for mut candidate in resolve_host_candidates(config, spec, &mut resolve, *host_seed) {
            if candidate.get_password().is_none_or(<[u8]>::is_empty)
                && let Some(pw) = host_pw
            {
                candidate.password(pw);
            }
            let handshake = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let attempt = match &tls_config {
                None => candidate.connect(postgres::NoTls),
                Some(config) => candidate.connect(TrackTls {
                    inner: tokio_postgres_rustls::MakeRustlsConnect::new(config.clone()),
                    handshake: handshake.clone(),
                }),
            };
            let mut client = match attempt {
                Ok(client) => client,
                Err(e) => match record_attempt_error(e, multi_host, &mut login_error, &mut preferred_error, &mut last_error) {
                    AttemptFlow::Return(err) => return Err(err),
                    AttemptFlow::NextHost => break,
                    AttemptFlow::NextAddress => continue,
                },
            };
            let plain = match tls {
                Tls::Disable => true,
                Tls::Unverified => !handshake.load(std::sync::atomic::Ordering::Relaxed),
                Tls::Verified(_) => false,
            };
            let read_only = if writable { "" } else { "SET default_transaction_read_only = on; " };
            // Dates as text in ISO 8601 whatever the server's own settings, and `timestamptz` in UTC
            // (`+00`), so a date-time with a zone reads as that instant.
            if let Err(e) = client.batch_execute(&format!(
                "{read_only}SET statement_timeout = '{STATEMENT_TIMEOUT}'; SET extra_float_digits = 3; SET DateStyle = 'ISO, YMD'; SET TimeZone = 'UTC';"
            )) {
                match record_attempt_error(e, multi_host, &mut login_error, &mut preferred_error, &mut last_error) {
                    AttemptFlow::Return(err) => return Err(err),
                    AttemptFlow::NextHost => break,
                    AttemptFlow::NextAddress => continue,
                }
            }
            return Ok((client, plain));
        }
    }
    Err(login_error
        .or(preferred_error)
        .or(last_error)
        .map(connect_error)
        .unwrap_or_else(|| DataError::Format("no host to connect to".into())))
}

/// Tracks whether the final socket connected by `tokio-postgres` completed a TLS handshake,
/// resetting on each host attempt in a multi-host connection string.
struct TrackTls<M> {
    inner: M,
    handshake: Arc<std::sync::atomic::AtomicBool>,
}

struct TrackTlsConnect<C> {
    inner: C,
    handshake: Arc<std::sync::atomic::AtomicBool>,
}

impl<S, M> postgres::tls::MakeTlsConnect<S> for TrackTls<M>
where
    S: Send + 'static,
    M: postgres::tls::MakeTlsConnect<S>,
    M::TlsConnect: Send + 'static,
    <M::TlsConnect as postgres::tls::TlsConnect<S>>::Future: Send + 'static,
{
    type Stream = M::Stream;
    type TlsConnect = TrackTlsConnect<M::TlsConnect>;
    type Error = M::Error;

    fn make_tls_connect(&mut self, domain: &str) -> std::result::Result<Self::TlsConnect, Self::Error> {
        self.handshake.store(false, std::sync::atomic::Ordering::Relaxed);
        let inner = self.inner.make_tls_connect(domain)?;
        Ok(TrackTlsConnect { inner, handshake: self.handshake.clone() })
    }
}

impl<S, C> postgres::tls::TlsConnect<S> for TrackTlsConnect<C>
where
    S: Send + 'static,
    C: postgres::tls::TlsConnect<S> + Send + 'static,
    C::Future: Send + 'static,
{
    type Stream = C::Stream;
    type Error = C::Error;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = std::result::Result<Self::Stream, Self::Error>> + Send>>;

    fn connect(self, stream: S) -> Self::Future {
        let handshake = self.handshake;
        let fut = self.inner.connect(stream);
        Box::pin(async move {
            let res = fut.await;
            if res.is_ok() {
                handshake.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            res
        })
    }
}

#[expect(
    deprecated,
    reason = "rustls 0.23.48 deprecates ring for lacking post-quantum key exchange; moving every \
              client to aws-lc-rs is a separate change"
)]
fn rustls_config(tls: &Tls) -> Result<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| DataError::Format(format!("TLS: {e}")))?;
    Ok(match tls {
        Tls::Verified(Some(file)) => {
            let roots = super::read_ca_roots("sslrootcert", file, super::CaDer::None)?;
            builder.with_root_certificates(roots).with_no_client_auth()
        }
        Tls::Verified(None) => {
            let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            builder.with_root_certificates(roots).with_no_client_auth()
        }
        _ => builder.dangerous().with_custom_certificate_verifier(Arc::new(Unchecked(provider))).with_no_client_auth(),
    })
}

/// libpq's `sslmode=prefer`/`require`: the connection is encrypted, but the server's certificate
/// isn't checked (its signatures are).
#[derive(Debug)]
struct Unchecked(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for Unchecked {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// What opening a table notes when the connection isn't encrypted or doesn't check the server's
/// certificate.
fn tls_note(tls: &Tls, plain: bool) -> Option<&'static str> {
    match tls {
        Tls::Disable => Some("the connection isn't encrypted (sslmode=disable)"),
        Tls::Unverified if plain => {
            Some("the connection isn't encrypted: the server offers no TLS (sslmode=require refuses such a server)")
        }
        Tls::Unverified => Some("the server's certificate isn't checked (sslmode=verify-full checks it)"),
        Tls::Verified(_) => None,
    }
}

/// Credentials that identify a live connection pool entry.
#[derive(Clone, PartialEq, Eq)]
enum LiveAuth {
    Shared(Option<String>),
    PerHost(HostPasswords),
}

/// A live connection: its connection string, the password it was opened with, and whether it
/// writes.
type Live = (String, LiveAuth, bool, Weak<Conn>);

/// Live connections, so layers of one server share one.
fn live() -> &'static Mutex<Vec<Live>> {
    static L: OnceLock<Mutex<Vec<Live>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// How many clients a server's reads share: the most of its tables read at once that don't wait
/// for one.
pub fn read_clients() -> usize {
    Pool::<PgClient>::read_size()
}

/// Connects to a database (`dsn`: a libpq connection string or `postgresql://` address, as
/// [`super::duckdb::Database::Postgres`] holds it, without its password), or shares a connection
/// already open to it.
///
/// The password is the one remembered for it this session. When `ask` (the user is adding the
/// database), libpq's `PGPASSWORD` and password file serve too; a project opening never hands
/// them to the server it names.
pub fn connect(dsn: &str, ask: bool) -> Result<Arc<Conn>> {
    connect_as(dsn, ask, false)
}

/// Connects to a database to save edits: as [`connect`], but the session isn't read only. Never
/// shared with the connections that read layers, which stay read only.
pub fn connect_writable(dsn: &str, ask: bool) -> Result<Arc<Conn>> {
    connect_as(dsn, ask, true)
}

fn find_live(live: &mut Vec<Live>, dsn: &str, password: &LiveAuth, writable: bool) -> Option<Arc<Conn>> {
    live.retain(|(_, _, _, w)| w.strong_count() > 0);
    live.iter()
        .filter(|(d, p, wr, _)| d == dsn && p == password && *wr == writable)
        .find_map(|(_, _, _, w)| w.upgrade().filter(|c| c.has_open_client()))
}

fn finish_live(live: &mut Vec<Live>, dsn: &str, password: LiveAuth, writable: bool, conn: Arc<Conn>) -> Arc<Conn> {
    let want_plain = conn.is_plain();
    live.retain(|(_, _, _, w)| w.strong_count() > 0);
    if let Some(c) = live
        .iter()
        .filter(|(d, p, wr, _)| d == dsn && *p == password && *wr == writable)
        .find_map(|(_, _, _, w)| w.upgrade().filter(|c| c.has_open_client() && c.is_plain() == want_plain))
    {
        return c;
    }
    live.retain(|(d, p, wr, w)| {
        if d != dsn || *p != password || *wr != writable {
            return true;
        }
        w.upgrade().is_some_and(|c| c.has_open_client() && c.is_plain() == want_plain)
    });
    live.push((dsn.to_string(), password, writable, Arc::downgrade(&conn)));
    conn
}

/// Connects to a database as the user adding it ([`connect`] with `ask`), with `password` when
/// given: one typed for this add, not whatever was remembered for the address since (another
/// add of it may have been asked for meanwhile).
pub fn connect_given(dsn: &str, password: Option<&str>) -> Result<Arc<Conn>> {
    connect_with(dsn, true, false, password)
}

fn connect_as(dsn: &str, ask: bool, writable: bool) -> Result<Arc<Conn>> {
    connect_with(dsn, ask, writable, None)
}

fn connect_with(dsn: &str, ask: bool, writable: bool, given: Option<&str>) -> Result<Arc<Conn>> {
    let (mut config, tls) = config(dsn)?;
    // Precedence matches libpq: an explicit typed/remembered password or DSN `password=` takes
    // priority over ambient `PGPASSWORD` and the password file (which only apply when `ask`).
    let mut host_passwords = HostPasswords::new();
    let password = given.map(str::to_string).or_else(|| super::duckdb::remembered_password(dsn)).or_else(|| {
        if !ask || config.get_password().is_some_and(|p| !p.is_empty()) {
            return None;
        }
        if let Some(p) = super::duckdb::ambient_password("postgres") {
            return Some(p);
        }
        if host_specs(&config).len() <= 1 {
            pgpass(&config)
        } else {
            host_passwords = pgpass_for_hosts(&config);
            None
        }
    });
    let live_auth = if !host_passwords.is_empty() { LiveAuth::PerHost(host_passwords.clone()) } else { LiveAuth::Shared(password.clone()) };
    // A connection opened with another password (one given since) or one whose client already
    // closed isn't shared.
    if let Some(c) = find_live(&mut live().lock().unwrap_or_else(|e| e.into_inner()), dsn, &live_auth, writable) {
        return Ok(c);
    }
    if let Some(p) = &password {
        config.password(p);
    }
    // Connecting can take as long as the timeout: other connections don't wait for it.
    let (client, plain) = open_client(&config, &host_passwords, &tls, writable)?;
    let conn = Arc::new(Conn::new(config, tls, plain, writable, Some(client)).with_host_passwords(host_passwords));
    let mut live = live().lock().unwrap_or_else(|e| e.into_inner());
    // Another layer may have connected meanwhile; stale closed or downgraded slots are replaced.
    Ok(finish_live(&mut live, dsn, live_auth, writable, conn))
}

/// A connection string's client configuration, with libpq's defaults (`PGHOST`, `PGPORT`,
/// `PGUSER`, `PGDATABASE`, the user's own name) for what it leaves out.
fn config(dsn: &str) -> Result<(postgres::Config, Tls)> {
    let bad = |e: postgres::Error| DataError::Format(format!("the connection: {e}"));
    let t = dsn.trim();
    let lower = t.to_ascii_lowercase();
    let mut sslmode = None;
    let mut rootcert = None;
    let mut config = if lower.starts_with("postgresql://") || lower.starts_with("postgres://") {
        // `sslmode=verify-…` is libpq's, not the client's: taken out of the query here.
        let (base, query) = t.split_once('?').unwrap_or((t, ""));
        let mut kept = Vec::new();
        for kv in query.split('&').filter(|kv| !kv.is_empty()) {
            match kv.split_once('=') {
                Some((k, v)) if k.eq_ignore_ascii_case("sslmode") => sslmode = Some(v.to_ascii_lowercase()),
                Some((k, v)) if k.eq_ignore_ascii_case("sslrootcert") => rootcert = Some(super::pgconn::percent_decode(v)),
                // libpq options this client has no use for (certificates are checked against the
                // web's roots).
                Some((k, _)) if IGNORED.iter().any(|i| k.eq_ignore_ascii_case(i)) => {}
                _ => kept.push(kv),
            }
        }
        let uri = if kept.is_empty() { base.to_string() } else { format!("{base}?{}", kept.join("&")) };
        uri.parse::<postgres::Config>().map_err(bad)?
    } else {
        let mut c = postgres::Config::new();
        for (k, v) in super::pgconn::keyword_pairs(t) {
            match k.to_ascii_lowercase().as_str() {
                "host" => {
                    for h in v.split(',').filter(|h| !h.is_empty()) {
                        c.host(h);
                    }
                }
                "hostaddr" => {
                    for h in v.split(',').filter_map(|h| h.trim().parse().ok()) {
                        c.hostaddr(h);
                    }
                }
                "port" => {
                    // An empty one is the default port, as in libpq.
                    for p in v.split(',').map(str::trim) {
                        if p.is_empty() {
                            c.port(5432);
                            continue;
                        }
                        c.port(p.parse().map_err(|_| DataError::Format(format!("the connection: port '{p}'")))?);
                    }
                }
                "dbname" => {
                    c.dbname(&v);
                }
                "user" => {
                    c.user(&v);
                }
                "password" => {
                    c.password(v);
                }
                "options" => {
                    c.options(&v);
                }
                "application_name" => {
                    c.application_name(&v);
                }
                "connect_timeout" => {
                    // As libpq: zero or less is no limit of its own, so the default applies.
                    if let Ok(s) = v.trim().parse::<i64>()
                        && s > 0
                    {
                        c.connect_timeout(Duration::from_secs(s.unsigned_abs()));
                    }
                }
                "load_balance_hosts" => match v.trim().to_ascii_lowercase().as_str() {
                    "disable" => {
                        c.load_balance_hosts(postgres::config::LoadBalanceHosts::Disable);
                    }
                    "random" => {
                        c.load_balance_hosts(postgres::config::LoadBalanceHosts::Random);
                    }
                    other => return Err(DataError::Format(format!("the connection: load_balance_hosts '{other}'"))),
                },
                "sslmode" => sslmode = Some(v.to_ascii_lowercase()),
                "sslrootcert" => rootcert = Some(v),
                _ => {}
            }
        }
        c
    };
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if config.get_hosts().is_empty() && config.get_hostaddrs().is_empty() {
        config.host(&env("PGHOST").unwrap_or_else(|| "localhost".into()));
    }
    if config.get_ports().is_empty()
        && let Some(p) = env("PGPORT").and_then(|p| p.parse().ok())
    {
        config.port(p);
    }
    if config.get_user().is_none() {
        let user = env("PGUSER").or_else(|| env("USER")).or_else(|| env("USERNAME")).unwrap_or_else(|| "postgres".into());
        config.user(&user);
    }
    if config.get_dbname().is_none()
        && let Some(d) = env("PGDATABASE")
    {
        config.dbname(&d);
    }
    if config.get_connect_timeout().is_none() {
        config.connect_timeout(CONNECT_TIMEOUT);
    }
    if config.get_application_name().is_none() {
        config.application_name("RustGIS");
    }
    let mode = sslmode.or_else(|| env("PGSSLMODE").map(|m| m.to_ascii_lowercase()));
    let tls = match mode.as_deref() {
        Some("disable") => Tls::Disable,
        // The certificate unchecked, as libpq. For `allow` libpq tries without TLS first, then
        // with it; here TLS first, then without (`prefer`), so a server that only takes TLS
        // connects too.
        Some("allow" | "require" | "prefer") | None => Tls::Unverified,
        // `verify-ca` checks the host name too, stricter than libpq. libpq's
        // `sslrootcert=system` is the system's roots: the web's, here.
        Some("verify-ca") | Some("verify-full") => Tls::Verified(
            rootcert.or_else(|| env("PGSSLROOTCERT")).filter(|r| !r.is_empty() && r != "system").map(std::path::PathBuf::from),
        ),
        Some(other) => return Err(DataError::Format(format!("the connection: sslmode '{other}'"))),
    };
    config.ssl_mode(match (&tls, mode.as_deref()) {
        (Tls::Disable, _) => postgres::config::SslMode::Disable,
        (_, Some("prefer" | "allow") | None) => postgres::config::SslMode::Prefer,
        _ => postgres::config::SslMode::Require,
    });
    Ok((config, tls))
}

/// libpq connection options a `postgresql://` address may carry that this client leaves out.
const IGNORED: &[&str] = &["sslcert", "sslkey", "sslcrl", "gssencmode", "sslcompression", "passfile", "sslpassword"];

/// Where servers usually put their socket: a password file names a connection through one as
/// `localhost`.
#[cfg(unix)]
const DEFAULT_SOCKET_DIRS: &[&str] = &["/var/run/postgresql", "/run/postgresql", "/tmp"];

fn read_pgpass_file() -> Option<String> {
    let path = std::env::var_os("PGPASSFILE").map(std::path::PathBuf::from).or_else(|| {
        if cfg!(windows) {
            std::env::var_os("APPDATA").map(|a| std::path::Path::new(&a).join("postgresql").join("pgpass.conf"))
        } else {
            std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".pgpass"))
        }
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(&path).ok()?.permissions().mode() & 0o077 != 0 {
            return None;
        }
    }
    std::fs::read_to_string(&path).ok()
}

/// The password for a connection in libpq's password file (`PGPASSFILE`, else `~/.pgpass`, or
/// `%APPDATA%\postgresql\pgpass.conf`), which libpq ignores when others can read it.
fn pgpass(config: &postgres::Config) -> Option<String> {
    let text = read_pgpass_file()?;
    let host = pgpass_host(config);
    let port = config.get_ports().first().copied().unwrap_or(5432).to_string();
    let user = config.get_user().unwrap_or_default().to_string();
    let db = config.get_dbname().map(str::to_string).unwrap_or_else(|| user.clone());
    pgpass_find(&text, &[&host, &port, &db, &user])
}

/// The `(host, port)` key a password file uses for one configured host spec.
fn spec_pgpass_key(config: &postgres::Config, spec: &HostSpec<'_>) -> (String, u16) {
    match *spec {
        HostSpec::Addr { host, addr, port } => (host.map(str::to_string).unwrap_or_else(|| addr.to_string()), port),
        HostSpec::Tcp { name, port } => (name.to_string(), port),
        #[cfg(unix)]
        HostSpec::Unix { path, port } => {
            let host = if DEFAULT_SOCKET_DIRS.iter().any(|d| path == std::path::Path::new(d)) {
                "localhost".into()
            } else {
                path.display().to_string()
            };
            (host, port)
        }
        HostSpec::Raw => (pgpass_host(config), config.get_ports().first().copied().unwrap_or(5432)),
    }
}

/// Host-scoped password-file entries matching the endpoints configured in `config`.
fn pgpass_for_hosts(config: &postgres::Config) -> HostPasswords {
    let Some(text) = read_pgpass_file() else {
        return HostPasswords::new();
    };
    pgpass_for_hosts_in(&text, config)
}

fn pgpass_for_hosts_in(text: &str, config: &postgres::Config) -> HostPasswords {
    let user = config.get_user().unwrap_or_default().to_string();
    let db = config.get_dbname().map(str::to_string).unwrap_or_else(|| user.clone());
    let mut out = HostPasswords::new();
    for spec in host_specs(config) {
        let (host, port) = spec_pgpass_key(config, &spec);
        let port_s = port.to_string();
        if let Some(pw) = pgpass_find(text, &[&host, &port_s, &db, &user]) {
            out.insert((host, port), pw);
        }
    }
    out
}

/// The host a password file names a connection by.
fn pgpass_host(config: &postgres::Config) -> String {
    // As libpq: the host, else the address, else `localhost`; a socket in the default directory
    // is `localhost`, another its directory.
    match config.get_hosts().first() {
        Some(postgres::config::Host::Tcp(h)) => h.clone(),
        #[cfg(unix)]
        Some(postgres::config::Host::Unix(dir)) if !DEFAULT_SOCKET_DIRS.iter().any(|d| dir == std::path::Path::new(d)) => {
            dir.display().to_string()
        }
        #[cfg(unix)]
        Some(postgres::config::Host::Unix(_)) => "localhost".into(),
        None => config.get_hostaddrs().first().map_or_else(|| "localhost".into(), ToString::to_string),
    }
}

/// The password of the first line of a password file matching `want` (host, port, database,
/// user; `*` matches anything, `\:` and `\\` escape).
fn pgpass_find(text: &str, want: &[&str; 4]) -> Option<String> {
    for line in text.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let mut fields = Vec::new();
        let mut cur = String::new();
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => cur.extend(chars.next()),
                ':' if fields.len() < 4 => fields.push(std::mem::take(&mut cur)),
                c => cur.push(c),
            }
        }
        fields.push(cur);
        if fields.len() != 5 {
            continue;
        }
        if fields.iter().zip(want).all(|(f, w)| f == "*" || f == w) {
            return fields.pop();
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Tables

/// The geometry and geography columns of a database's tables and views.
pub fn tables(conn: &Conn) -> Result<Vec<Table>> {
    let sql = "SELECT f_table_schema::text, f_table_name::text, f_geometry_column::text, srid, type::text, false \
               FROM geometry_columns \
               UNION ALL \
               SELECT f_table_schema::text, f_table_name::text, f_geography_column::text, srid, type::text, true \
               FROM geography_columns \
               ORDER BY 1, 2, 3";
    let rows = conn.with(|c| c.query_typed(sql, &[])).map_err(|e| match e {
        DataError::Format(m) if m.contains("geometry_columns") => {
            DataError::Format("the database has no PostGIS (CREATE EXTENSION postgis adds it)".into())
        }
        e => e,
    })?;
    let mut out: Vec<Table> = rows
        .iter()
        .filter_map(|r| {
            Some(Table {
                schema: r.try_get(0).ok()?,
                name: r.try_get(1).ok()?,
                column: r.try_get(2).ok()?,
                srid: r.try_get(3).ok()?,
                kind: r.try_get(4).ok()?,
                geography: r.try_get(5).ok()?,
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

/// How many tables and views [`tables`] has nothing of, as they have no geometry or geography
/// column: those the user may read, without the system's, an extension's (as `spatial_ref_sys`) and
/// the partitions of a table the user may read, which is counted itself. `None` when the catalog takes too long to say.
pub fn non_spatial(conn: &Conn) -> Result<Option<usize>> {
    let sql = "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
               WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') \
               AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema' \
               AND has_schema_privilege(n.oid, 'USAGE') AND has_table_privilege(c.oid, 'SELECT') \
               AND NOT (c.relispartition AND EXISTS (SELECT 1 FROM pg_inherits i JOIN pg_class p ON p.oid = i.inhparent \
               WHERE i.inhrelid = c.oid AND has_schema_privilege(p.relnamespace, 'USAGE') AND has_table_privilege(p.oid, 'SELECT'))) \
               AND NOT EXISTS (SELECT 1 FROM pg_depend d \
               WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e') \
               AND NOT EXISTS (SELECT 1 FROM pg_attribute a JOIN pg_type t ON t.oid = a.atttypid \
               WHERE a.attrelid = c.oid AND NOT a.attisdropped AND t.typname IN ('geometry', 'geography'))";
    let count: Option<i64> = conn.snapshot(Some(PROBE_TIMEOUT), |c| match c.query_typed_one(sql, &[]) {
        Err(e) if e.code() == Some(&postgres::error::SqlState::QUERY_CANCELED) => Ok(None),
        r => r?.try_get(0).map(Some),
    })?;
    Ok(count.and_then(|n| usize::try_from(n).ok()))
}

/// The table named `name` (`table`, `schema.table`, `…:column`).
pub fn find_table(conn: &Conn, name: &str) -> Result<Table> {
    let all = tables(conn)?;
    // A name exactly as listed first, then by its parts.
    all.iter()
        .find(|t| t.label().eq_ignore_ascii_case(name))
        .or_else(|| all.iter().find(|t| t.is_named(name)))
        .cloned()
        .ok_or_else(|| DataError::Format(format!("no table '{name}' with a geometry column")))
}

/// A row for each spatial index (GiST, SP-GiST or BRIN) on the column `$2` of the table `$1`: one
/// definition for [`columns`] and its fallback [`PostgisSource::has_index`].
const SPATIAL_INDEX: &str = "SELECT 1 FROM pg_index x JOIN pg_class xc ON xc.oid = x.indexrelid JOIN pg_am am ON am.oid = xc.relam \
     JOIN pg_attribute xa ON xa.attrelid = x.indrelid AND xa.attnum = ANY(x.indkey) \
     WHERE x.indrelid = $1::text::regclass AND am.amname IN ('gist', 'spgist', 'brin') AND xa.attname = $2";

/// The planner's estimate of the rows of the table `$1`: one definition for [`columns`] and its
/// fallback [`PostgisSource::row_estimate`].
const ROW_ESTIMATE: &str = "SELECT reltuples::float8 FROM pg_class WHERE oid = $1::text::regclass";

/// What the catalog says of a table as it opens ([`PostgisSource::open`]).
struct Catalog {
    /// Whether it has a spatial index on the column (a view has none of its own).
    indexed: bool,
    /// The planner's estimate of its rows (`-1` for a table never analyzed).
    estimate: Option<f64>,
    /// The planner's estimate of its extent, in its own system (none for a geography column).
    extent: Option<Extent>,
}

/// The table's columns in order (name, type, whether it is the single-column primary key, the
/// table's kind, whether the server's encoding is UTF-8), with what the catalog says of the table,
/// in one statement. When that fails, as on a server whose PostGIS refuses an estimate without
/// statistics, the columns alone, the rest left for [`PostgisSource::open`] to ask separately.
fn columns(conn: &Conn, table: &Table) -> Result<(Vec<postgres::Row>, Option<Catalog>)> {
    const COLUMNS: &str = "SELECT a.attname::text, t.typname::text, COALESCE(i.indisprimary, false), c.relkind::text, \
         current_setting('server_encoding') = 'UTF8'";
    const FROM: &str = " FROM pg_attribute a \
         JOIN pg_class c ON c.oid = a.attrelid \
         JOIN pg_type t ON t.oid = a.atttypid \
         LEFT JOIN pg_index i ON i.indrelid = a.attrelid AND i.indisprimary AND i.indnatts = 1 AND a.attnum = i.indkey[0]";
    const WHERE: &str = " WHERE a.attrelid = $1::text::regclass AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum";
    let rel = format!("{}.{}", ident(&table.schema), ident(&table.name));
    let estimated = if table.geography { "NULL::box2d" } else { "ST_EstimatedExtent($3, $4, $2)" };
    let sql = format!(
        "{COLUMNS}, k.indexed, k.estimate, ST_XMin(k.b), ST_YMin(k.b), ST_XMax(k.b), ST_YMax(k.b){FROM} \
         CROSS JOIN (SELECT EXISTS ({SPATIAL_INDEX}) AS indexed, ({ROW_ESTIMATE}) AS estimate, {estimated} AS b OFFSET 0) k{WHERE}"
    );
    let mut params: Vec<(&(dyn ToSql + Sync), Type)> = vec![(&rel, Type::TEXT), (&table.column, Type::TEXT)];
    if !table.geography {
        params.extend([(&table.schema as &(dyn ToSql + Sync), Type::TEXT), (&table.name, Type::TEXT)]);
    }
    // Fenced (`OFFSET 0`), the estimate is asked once, not for each use on each row.
    if let Ok(rows) = conn.with(|c| c.query_typed(sql.as_str(), &params))
        && let Some(r) = rows.first()
    {
        let catalog = Catalog {
            indexed: r.try_get::<_, bool>(5).unwrap_or(false),
            estimate: r.try_get::<_, Option<f64>>(6).ok().flatten(),
            extent: row_extent(r, 7),
        };
        return Ok((rows, Some(catalog)));
    }
    let rows = conn.with(|c| c.query_typed(format!("{COLUMNS}{FROM}{WHERE}").as_str(), &[(&rel, Type::TEXT)]))?;
    Ok((rows, None))
}

/// The geometry families a table holds: its declared type's, or for a `GEOMETRY` column those its
/// rows have (a layer each).
pub fn families(conn: &Conn, table: &Table) -> Result<Vec<Family>> {
    if let Some(f) = table.declared_family() {
        return Ok(vec![f]);
    }
    let g = table.geom();
    let from = table.sql_from();
    let filter = format!("{g} IS NOT NULL AND NOT ST_IsEmpty({g})");
    let sql = format!("SELECT DISTINCT ST_Dimension({g}) FROM {from} WHERE {filter}");
    // A scan of the table, bounded like the other probes. Past that, the rows may hold any type:
    // a layer each, those without rows left out when they open (by their count). Other errors
    // (no permission, a dropped connection) are the table's.
    let rows = conn.snapshot(Some(PROBE_TIMEOUT), |t| match t.query_typed(sql.as_str(), &[]) {
        Err(e) if e.code() == Some(&postgres::error::SqlState::QUERY_CANCELED) => Ok(None),
        r => r.map(Some),
    })?;
    let Some(rows) = rows else {
        return Ok(vec![Family::Points, Family::Lines, Family::Polygons]);
    };
    let mut out: Vec<Family> = rows
        .iter()
        .filter_map(|r| r.try_get::<_, Option<i32>>(0).ok().flatten())
        .filter_map(|d| match d {
            0 => Some(Family::Points),
            1 => Some(Family::Lines),
            2 | 3 => Some(Family::Polygons),
            _ => None,
        })
        .collect();
    out.sort_by_key(|f| *f as u8);
    out.dedup();
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// The source

/// A table's rows read to be edited ([`PostgisSource::read_editable`]).
#[derive(Debug, Default)]
pub struct Editable {
    /// The rows, in key order; each feature's id is its key.
    pub features: Vec<Feature>,
    /// Each row's key and version (`xmin`), as read.
    pub versions: Vec<(u64, i64)>,
    /// The rows the condition keeps, of which `features` holds the first.
    pub matched: u64,
    /// Rows skipped because their key, version or WKB geometry couldn't be read.
    pub skipped: u64,
    /// Whether this connection's user may insert, update and delete the table's rows.
    pub writable: bool,
    /// Values in date fields that weren't dates RustGIS holds (`infinity`, a year BC or past
    /// 9999), read as empty: their count for each field ([`super::unread_dates_note`]).
    pub unread_dates: Vec<usize>,
    /// Rows whose geometry kept only some of its parts ([`super::part_kept_note`]).
    pub part_kept: usize,
    /// What else the read lost, each kind counted.
    pub notes: crate::loss::Notes,
    /// Rows the condition keeps that are left out for their SRID, in a column that doesn't fix it
    /// ([`PostgisSource::other_srid_note`]); `None` when the server couldn't count them.
    pub other_srid: Option<u64>,
    /// The identity ([`server_identity`]) of the server the rows were read from, which the connection
    /// may have left since.
    pub server_id: Option<String>,
}

impl Editable {
    /// Records one decoded row from [`PostgisSource::read_editable`], counting it in `skipped`
    /// when its key, version or geometry could not be read.
    fn push_decoded(&mut self, decoded: Option<(Feature, Lost)>, version: Option<i64>, unread: &[usize]) {
        let (Some((f, lost)), Some(v)) = (decoded, version) else {
            self.skipped += 1;
            return;
        };
        super::add_unread_dates(&mut self.unread_dates, unread);
        self.part_kept += usize::from(lost.part);
        self.notes.count_infinite_zm(lost.infinite.into());
        self.versions.push((f.id, v));
        self.features.push(f);
    }
}

/// Coded loss notice for rows skipped while loading a PostGIS table for editing or discarding
/// edits; `None` when every row read cleanly.
pub fn skipped_editable_note(skipped: u64) -> Option<crate::loss::Note> {
    (skipped > 0).then(|| {
        let text = if skipped == 1 {
            "1 row with a missing key, version or unreadable geometry wasn't loaded; saving leaves it as it is".to_string()
        } else {
            format!("{skipped} rows with a missing key, version or unreadable geometry weren't loaded; saving leaves them as they are")
        };
        crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, text)
    })
}

/// One geometry column of a table (one family of it, for a column of mixed types), read live.
#[derive(Clone)]
pub struct PostgisSource {
    info: SourceInfo,
    conn: Arc<Conn>,
    table: Table,
    /// The family read, for a column of mixed types.
    family: Option<Family>,
    /// The SRID the geometry is in (the column's, the rows', or the one given).
    srid: i32,
    /// The SRID the column's values carry (0 when they say none).
    raw_srid: i32,
    /// The geometry, in its own coordinates.
    native: String,
    /// The table's single-column integer primary key, which gives the ids: rows can be told
    /// apart to be edited only with one.
    key: Option<String>,
    /// The expression of each column read: the id, the geometry (as WKB, in [`Self::held`]),
    /// then the fields and whether an arc became segments.
    select: Vec<String>,
    /// Converts a request's extent to the table's coordinates, when RustGIS knows the coordinate
    /// system itself; else the server does.
    reproject: Option<Reproject>,
    /// The system its geometry is read and written in: the table's own when RustGIS knows it (as
    /// a file's is kept), else longitude/latitude, which the server converts to and from.
    held: Crs,
    /// The geometry's WKB in longitude/latitude, converted by the server as releases before
    /// RustGIS kept a table's own coordinates read it: what [`Self::save`] compares the rows of
    /// a layer held so with.
    lonlat_wkb: String,
    /// How each field's column is compared on the server, for a definition query sent with a
    /// read; `None` for one that can't be ([`pg_where`]).
    columns: Vec<Option<pg_where::Column>>,
    /// The part of the layer's definition query every read adds to its condition
    /// ([`FeatureSource::narrowed`]).
    pushed: Option<Arc<Where>>,
    /// Whether its ids are the rows' numbers as read: a view or partitioned table without a key.
    numbered: bool,
    /// Ends the names a read gives its own columns, so they name none of the table's
    /// ([`internal_tag`]).
    tag: String,
    /// The table's columns the expressions after the id in [`Self::select`] read
    /// (`t."geom", t."name"`): a view's read takes only these, which the user may be allowed to
    /// read where not every column.
    raw: Vec<String>,
    /// The server its rows were read from.
    rows_server: super::RowsServer,
}

impl std::fmt::Debug for PostgisSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgisSource").field("table", &self.table).field("family", &self.family).finish_non_exhaustive()
    }
}

/// How a column of a PostgreSQL type is read: cast to a type RustGIS has, or as text. `None`
/// leaves it out (other geometry, rasters, binary).
fn field_cast(ty: &str) -> Option<(FieldType, &'static str)> {
    match ty {
        "int2" | "int4" | "int8" | "oid" => Some((FieldType::Integer, "int8")),
        "float4" | "float8" | "numeric" => Some((FieldType::Double, "float8")),
        // `money` has no cast to a number; as text it keeps its currency's format.
        "bool" => Some((FieldType::Boolean, "bool")),
        // Read as ISO text (the session's `DateStyle`), which a date field parses: a `timestamp`
        // without a zone stays its wall-clock time, a `timestamptz` comes in UTC.
        "date" => Some((FieldType::Date, "text")),
        "timestamp" | "timestamptz" => Some((FieldType::DateTime, "text")),
        "geometry" | "geography" | "raster" | "bytea" | "box2d" | "box3d" | "tsvector" => None,
        _ => Some((FieldType::Text, "text")),
    }
}

/// How a column of a PostgreSQL type read as `ft` is compared on the server: as the number or text
/// it is read as. Integer and floating-point columns compare as they are (the server compares
/// across their widths exactly), so an integer column's index serves; `numeric` and `oid` as their
/// cast.
///
/// Text only on a server whose text is UTF-8 (`utf8`), for the letters it is lowered by.
fn compared(name: &str, ty: &str, ft: FieldType, utf8: bool) -> Option<pg_where::Column> {
    let (sql, kind) = match (ft, ty) {
        (FieldType::Integer, "int2" | "int4" | "int8") => (ident(name), Kind::Int),
        (FieldType::Integer, _) => (format!("{}::int8", ident(name)), Kind::Int),
        (FieldType::Double, "float4" | "float8") => (ident(name), Kind::Float),
        (FieldType::Double, _) => (format!("{}::float8", ident(name)), Kind::Float),
        (FieldType::Text, _) if utf8 => (format!("{}::text", ident(name)), Kind::Text),
        _ => return None,
    };
    Some(pg_where::Column { sql, kind })
}

impl PostgisSource {
    /// Opens a table's geometry column (`family`: the one family to read of a column of mixed
    /// types). `crs` (`EPSG:…`) is the coordinate system of a geometry that doesn't say its own.
    pub fn open(conn: Arc<Conn>, table: Table, family: Option<Family>, crs: Option<&str>) -> Result<Self> {
        Self::open_with(conn, table, family, crs, true)
    }

    /// Opens a table's geometry column for editing (`pg.addLayer`, `pg.discardEdits`, `pg.save`):
    /// skips the open-time other-SRID scan because [`Self::read_editable`] counts other-SRID rows
    /// under the layer's condition and [`Self::notes_beside_rows`] omits open-time SRID notes.
    pub fn open_for_editing(conn: Arc<Conn>, table: Table, family: Option<Family>, crs: Option<&str>) -> Result<Self> {
        Self::open_with(conn, table, family, crs, false)
    }

    fn open_with(conn: Arc<Conn>, table: Table, family: Option<Family>, crs: Option<&str>, check_other_srid: bool) -> Result<Self> {
        // Probe and cache server identity while opening off the UI thread so reopened project and
        // layer-file PostGIS sources participate in the server-identity replace guard (#4975).
        let _ = conn.server_identity();
        let mut notes = crate::loss::Notes::new();
        let g = table.geom();
        // The SRID: the column's, else its rows', else the one given.
        let mut srid = if table.geography && table.srid == 0 { 4326 } else { table.srid };
        if srid == 0 {
            let from = table.sql_from();
            let base = format!("SELECT ST_SRID({g}) FROM {from} WHERE {g} IS NOT NULL AND NOT ST_IsEmpty({g})");
            let scoped = family.filter(|_| table.declared_family().is_none()).map(|family| {
                let dimensions = match family {
                    Family::Points => "0",
                    Family::Lines => "1",
                    Family::Polygons => "2, 3",
                };
                format!("{base} AND ST_Dimension({g}) IN ({dimensions}) LIMIT 1")
            });
            let row = if let Some(sql) = scoped {
                // Bounded like the other opening probes: when `families()` timed out on a large
                // table and guessed all three families, an absent family would otherwise scan the
                // whole table until the session timeout. Fall back to the first non-empty row.
                match conn.snapshot(Some(PROBE_TIMEOUT), |c| match c.query_typed_opt(sql.as_str(), &[]) {
                    Err(e) if e.code() == Some(&postgres::error::SqlState::QUERY_CANCELED) => Ok(None),
                    r => r.map(Some),
                })? {
                    Some(row) => row,
                    None => conn.with(|c| c.query_typed_opt(format!("{base} LIMIT 1").as_str(), &[]))?,
                }
            } else {
                conn.with(|c| c.query_typed_opt(format!("{base} LIMIT 1").as_str(), &[]))?
            };
            srid = row.and_then(|r| r.try_get::<_, i32>(0).ok()).unwrap_or(0);
        }
        let raw_srid = srid;
        let given = crs.map(str::trim).filter(|c| !c.is_empty());
        let mut native = g.clone();
        if srid == 0 {
            match given {
                Some(given) => {
                    let (code, note) = super::given_epsg(given)?;
                    srid = i32::from(code);
                    native = format!("ST_SetSRID({g}, {srid})");
                    notes.extend(note);
                }
                None => notes.push(crate::loss::Note::loss(
                    crate::loss::LossCode::AssumedCrs,
                    "the geometry doesn't say its coordinate system; read as longitude/latitude (add it again with \"crs\", such as EPSG:2263)",
                )),
            }
        }
        if let Some(note) = tls_note(&conn.tls, conn.is_plain()) {
            notes.push(note);
        }
        let reproject = match srid {
            0 | 4326 => Some(Reproject::from_crs(Crs::LonLat, &mut crate::loss::Notes::new())),
            // A coordinate system RustGIS can't convert itself is left to the server.
            s => u32::try_from(s)
                .ok()
                .and_then(Crs::from_epsg)
                .map(|c| Reproject::from_crs(c, &mut crate::loss::Notes::new()))
                .filter(|r| !r.is_lonlat()),
        };
        // Read as the table holds it in a system RustGIS converts itself; otherwise the server
        // gives it in longitude/latitude.
        // A geography column is written as longitude/latitude, so it stays on the server's path.
        let held = if table.geography { Crs::LonLat } else { reproject.as_ref().map_or(Crs::LonLat, Reproject::crs) };
        let read_in =
            if held != Crs::LonLat || srid == 0 || srid == 4326 { native.clone() } else { format!("ST_Transform({native}, 4326)") };
        // Curves become lines, with the heights and measures of their vertices.
        let wkb = format!("ST_AsBinary(ST_CurveToLine({read_in}))");
        let lonlat_wkb =
            if srid == 0 || srid == 4326 { wkb.clone() } else { format!("ST_AsBinary(ST_CurveToLine(ST_Transform({native}, 4326)))") };

        // The columns: a single integer primary key gives the ids.
        let (cols, catalog) = columns(&conn, &table)?;
        let mut fields = Vec::new();
        let mut casts = Vec::new();
        let mut columns = Vec::new();
        let mut left_out = Vec::new();
        let mut raw = vec![format!("t.{}", ident(&table.column))];
        let mut pk = None;
        let mut relkind = String::new();
        let tag = internal_tag(&cols.iter().filter_map(|r| r.try_get::<_, String>(0).ok()).collect::<Vec<_>>());
        for r in &cols {
            let (Ok(name), Ok(ty), Ok(is_pk), Ok(kind)) =
                (r.try_get::<_, String>(0), r.try_get::<_, String>(1), r.try_get::<_, bool>(2), r.try_get::<_, String>(3))
            else {
                continue;
            };
            let utf8 = r.try_get::<_, bool>(4).unwrap_or(false);
            relkind = kind;
            if is_pk && matches!(ty.as_str(), "int2" | "int4" | "int8") {
                pk = Some(name.clone());
            }
            if name == table.column {
                continue;
            }
            if let Some((ft, cast)) = field_cast(&ty) {
                casts.push(format!("{}::{cast}", ident(&name)));
                raw.push(format!("t.{}", ident(&name)));
                columns.push(compared(&name, &ty, ft, utf8));
                fields.push(Field::new(name, ft));
            } else {
                left_out.push((name, ty));
            }
        }
        notes.extend(super::columns_note(&left_out, super::NO_FIELD_FOR));
        // Ids stable between reads: the key, else the row's place in the table (`ctid`, which an
        // `UPDATE`, `VACUUM FULL` or `CLUSTER` changes); a view has neither, and a partitioned table's `ctid`s repeat across its partitions, so their
        // rows are numbered as read.
        let numbered = pk.is_none() && !matches!(relkind.as_str(), "r" | "m");
        let id = match (&pk, relkind.as_str()) {
            (Some(k), _) => format!("{}::int8", ident(k)),
            (None, "r" | "m") => "(((ctid::text::point)[0])::int8 * 65536 + ((ctid::text::point)[1])::int8)".to_string(),
            _ => "(row_number() OVER ())::int8".to_string(),
        };
        if pk.is_none() && !matches!(relkind.as_str(), "r" | "m") {
            notes.push("a view or partitioned table without a single-column key: its features are numbered as read, so their ids can change from one read to the next");
        } else if pk.is_none() {
            notes.push(
                "no single-column integer key: features are numbered by their place in the table, which changes when rows are updated",
            );
        }
        let mut select = vec![id, wkb];
        select.extend(casts);
        select.push(approximated_arc_sql(&native, &read_in));
        let key = pk;

        let family = family.or(table.declared_family());
        let mut src = PostgisSource {
            info: SourceInfo {
                name: table.label(),
                format: "PostGIS",
                geometry_type: geometry_type(family),
                fields,
                extent: Extent::EMPTY,
                count: None,
                crs: if srid == 0 { "EPSG:4326".into() } else { format!("EPSG:{srid}") },
                indexed: false,
                notes,
                zm_dropped: false,
                // A table says what its heights are in by its SRID alone.
                crs_block: crate::raster::heights::said_by_code(held),
            },
            conn,
            table,
            family,
            srid,
            raw_srid,
            native,
            key,
            select,
            reproject,
            held,
            lonlat_wkb,
            columns,
            pushed: None,
            numbered,
            tag,
            raw,
            rows_server: super::RowsServer::default(),
        };
        let catalog =
            catalog.unwrap_or_else(|| Catalog { indexed: src.has_index(), estimate: src.row_estimate(), extent: src.estimated_extent() });
        src.info.indexed = catalog.indexed;
        src.probe(&catalog);
        if check_other_srid {
            src.check_other_srid(catalog.estimate);
        }
        Ok(src)
    }

    /// What opening the table noted, for rows read to be edited: without what [`Editable`] counts
    /// in those rows, the ones in another coordinate system.
    pub fn notes_beside_rows(&self) -> impl Iterator<Item = &crate::loss::Note> {
        self.info.notes.iter().filter(|note| !note.text.starts_with(super::ANY_SRID))
    }

    /// What a read to edit says of the rows it left out for their SRID ([`Editable::other_srid`]).
    pub fn other_srid_note(&self, rows: Option<u64>) -> Option<crate::loss::Note> {
        if !self.any_srid() {
            return None;
        }
        let other = format!("in one other than EPSG:{}", self.raw_srid);
        let text = match rows {
            Some(0) => return None,
            Some(1) => format!("{}: 1 row {other} is left out", super::ANY_SRID),
            Some(n) => format!("{}: {n} rows {other} are left out", super::ANY_SRID),
            None => format!("{}: rows {other} are left out, and couldn't be counted", super::ANY_SRID),
        };
        Some(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, text))
    }

    /// The table's single-column integer primary key, if it has one.
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// The SRID of the geometry read (0 when it says none).
    pub fn srid(&self) -> i32 {
        self.srid
    }

    /// The table and geometry column read.
    pub fn table(&self) -> &Table {
        &self.table
    }

    /// Reads the rows to edit: at most `limit` of them (and [`MAX_EDITABLE`]) in key order, those
    /// `condition` (an SQL expression on the table's columns) keeps, each with its version
    /// (`xmin`), which saving checks the database against. One snapshot, read only: the
    /// condition can't change anything. Needs the table's integer primary key.
    pub fn read_editable(&self, condition: Option<&str>, limit: usize) -> Result<Editable> {
        let key = self.key.as_deref().ok_or_else(|| {
            DataError::Format(format!(
                "{}: no single-column integer primary key, so its rows can't be told apart to edit",
                self.table.label()
            ))
        })?;
        let limit = limit.clamp(1, MAX_EDITABLE);
        let from = self.table.sql_from();
        let condition = condition.map(str::trim).filter(|c| !c.is_empty());
        if condition.is_some_and(|c| c.contains(';')) {
            return Err(DataError::Format("the condition: one SQL expression, without ';'".into()));
        }
        let and = condition.map(|c| format!(" AND ({c})")).unwrap_or_default();
        let filter = self.filter(false) + &and;
        let others = self.any_srid().then(|| format!("SELECT count(*) FROM {from} WHERE {}{and}", self.filter_srid(false, "<>")));
        let version = self.select.len();
        let mut cols: Vec<String> = self.select.iter().enumerate().map(|(i, e)| format!("{e} AS c{i}")).collect();
        cols.push(format!("xmin::text::int8 AS c{version}"));
        let sql = format!("SELECT {} FROM {from} WHERE {filter} ORDER BY {} LIMIT {limit}", cols.join(", "), ident(key));
        let rel = format!("{}.{}", ident(&self.table.schema), ident(&self.table.name));
        let ((matched, rows, writable, other_srid), server_id) = self.conn.snapshot_known(None, |t| {
            let n: i64 = t.query_typed_one(format!("SELECT count(*) FROM {from} WHERE {filter}").as_str(), &[])?.try_get(0)?;
            let writable: bool = t
                .query_typed_one(
                    "SELECT has_table_privilege($1::text::regclass, 'INSERT') AND has_table_privilege($1::text::regclass, 'UPDATE')                      AND has_table_privilege($1::text::regclass, 'DELETE')",
                    &[(&rel, Type::TEXT)],
                )?
                .try_get(0)?;
            let rows = t.query_typed(sql.as_str(), &[])?;
            // Last, as an error ends the transaction, and the rows read stand without this count: a
            // condition that compares the geometry with one in the SRID read fails on the rows in
            // another, and the count may time out (Cancel sends no request to a snapshot).
            let other = match &others {
                None => Some(0),
                Some(sql) => match t.query_typed_one(sql.as_str(), &[]).and_then(|r| r.try_get::<_, i64>(0)) {
                    Ok(n) => u64::try_from(n).ok(),
                    Err(e) if e.code().is_some() && !t.is_closed() => None,
                    Err(e) => return Err(e),
                },
            };
            Ok((u64::try_from(n).unwrap_or(0), rows, writable, other))
        })?;
        let mut out = Editable {
            features: Vec::with_capacity(rows.len()),
            versions: Vec::with_capacity(rows.len()),
            matched,
            skipped: 0,
            writable,
            unread_dates: Vec::new(),
            part_kept: 0,
            notes: Default::default(),
            other_srid,
            server_id,
        };
        let mut curves = 0;
        for r in &rows {
            // Dates that aren't ones are counted in the rows kept.
            let mut unread = Vec::new();
            let decoded = self.feature(r, &mut unread)?;
            let row_version = r.try_get::<_, Option<i64>>(version).ok().flatten();
            if row_version.is_some() && decoded.as_ref().is_some_and(|(_, lost)| lost.curve) {
                curves += 1;
            }
            out.push_decoded(decoded, row_version, &unread);
        }
        out.notes.extend(curve_note(curves));
        Ok(out)
    }

    /// A row read as a feature: the id, the geometry (WKB) with its heights and measures, and the
    /// fields, in the order of `select`, and what the geometry lost. `None` without an id or a
    /// geometry RustGIS reads; no memory for its heights is an error, not a row to skip. A value of
    /// a date field that isn't a date RustGIS holds is null, counted in `unread`
    /// ([`Batch::unread_dates`]).
    fn feature(&self, r: &postgres::Row, unread: &mut Vec<usize>) -> Result<Option<(Feature, Lost)>> {
        let Some(id) = r.try_get::<_, Option<i64>>(0).ok().flatten() else { return Ok(None) };
        let Some(body) = row_wkb(r) else { return Ok(None) };
        let Some((geometry, part)) = wkb::decode_parts(body) else { return Ok(None) };
        let (shape, infinite) = wkb::shape(geometry, body)?;
        let attrs = self.row_attrs(r, unread);
        // A negative key keeps its bits: still one id per row, and the same on every read.
        Ok(Some((Feature::with_shape(id.cast_unsigned(), Some(shape), attrs), Lost { part, infinite, curve: self.approximated_arc(r)? })))
    }

    /// Reads back a saved row, allowing a NULL geometry so attribute-only inserts into a nullable
    /// column and triggers that clear a geometry decode cleanly instead of rolling back.
    fn readback_feature(&self, r: &postgres::Row, unread: &mut Vec<usize>) -> Result<Option<(Feature, Lost)>> {
        let Some(id) = r.try_get::<_, Option<i64>>(0).ok().flatten() else { return Ok(None) };
        let (shape, lost) = match row_wkb(r) {
            Some(body) => {
                let Some((geometry, part)) = wkb::decode_parts(body) else { return Ok(None) };
                let (shape, infinite) = wkb::shape(geometry, body)?;
                (Some(shape), Lost { part, infinite, curve: self.approximated_arc(r)? })
            }
            None => (None, Lost::default()),
        };
        Ok(Some((Feature::with_shape(id.cast_unsigned(), shape, self.row_attrs(r, unread)), lost)))
    }

    /// `open_with` selects the id and WKB, one column per field, then the approximation flag.
    /// Any version or count columns follow that list, including on readback.
    fn approximated_arc(&self, row: &postgres::Row) -> Result<bool> {
        row.try_get(self.info.fields.len() + 2)
            .map_err(|e| DataError::Format(format!("{}: cannot tell whether an arc became segments: {e}", self.table.label())))
    }

    fn row_attrs(&self, r: &postgres::Row, unread: &mut Vec<usize>) -> Vec<Value> {
        self.info
            .fields
            .iter()
            .enumerate()
            .map(|(k, f)| {
                let i = k + 2;
                match f.ty {
                    FieldType::Integer => r.try_get::<_, Option<i64>>(i).ok().flatten().map(Value::Int),
                    FieldType::Double => r.try_get::<_, Option<f64>>(i).ok().flatten().map(Value::Float),
                    FieldType::Boolean => r.try_get::<_, Option<bool>>(i).ok().flatten().map(Value::Bool),
                    FieldType::Text => r.try_get::<_, Option<String>>(i).ok().flatten().map(Value::Text),
                    FieldType::Date | FieldType::DateTime => {
                        let text = r.try_get::<_, Option<String>>(i).ok().flatten();
                        Some(super::server_date(text.as_deref(), f.ty, unread, k))
                    }
                }
                .unwrap_or(Value::Null)
            })
            .collect()
    }

    /// The table's spatial index on the column, if it has one (a view has none of its own).
    fn has_index(&self) -> bool {
        let rel = format!("{}.{}", ident(&self.table.schema), ident(&self.table.name));
        self.conn
            .with(|c| {
                c.query_typed_opt(format!("{SPATIAL_INDEX} LIMIT 1").as_str(), &[(&rel, Type::TEXT), (&self.table.column, Type::TEXT)])
            })
            .ok()
            .flatten()
            .is_some()
    }

    /// The planner's estimate of the table's rows (`-1` for a table never analyzed).
    fn row_estimate(&self) -> Option<f64> {
        let rel = format!("{}.{}", ident(&self.table.schema), ident(&self.table.name));
        self.conn.with(|c| c.query_typed_opt(ROW_ESTIMATE, &[(&rel, Type::TEXT)])).ok().flatten().and_then(|r| r.try_get::<_, f64>(0).ok())
    }

    /// The planner's estimate of the table's extent, in its own system (none for a geography
    /// column).
    fn estimated_extent(&self) -> Option<Extent> {
        let t = &self.table;
        if t.geography {
            return None;
        }
        self.conn
            .with(|c| {
                c.query_typed_opt(
                    "SELECT ST_XMin(b), ST_YMin(b), ST_XMax(b), ST_YMax(b) FROM (SELECT ST_EstimatedExtent($1, $2, $3) AS b) s WHERE b IS NOT NULL",
                    &[(&t.schema, Type::TEXT), (&t.name, Type::TEXT), (&t.column, Type::TEXT)],
                )
            })
            .ok()
            .flatten()
            .and_then(|r| row_extent(&r, 0))
    }

    /// Counts the rows with a geometry (of the family read), exactly unless the catalog estimates
    /// the table large, and finds its extent in longitude/latitude, the planner's estimate when it
    /// has one, else measured (only for a table that isn't large). One statement in one snapshot,
    /// within the probe's time. When it fails (or times out), the count and the extent are each
    /// asked alone, within their own probe time.
    fn probe(&mut self, catalog: &Catalog) {
        let t = &self.table;
        let (from, filter) = (t.sql_from(), self.filter(false));
        let estimate = catalog.estimate.filter(|n| *n >= EXACT_COUNT_BELOW);
        let count = if estimate.is_none() { format!("(SELECT count(*) FROM {from} WHERE {filter})") } else { "NULL::int8".into() };
        let extent = if catalog.extent.is_none() && estimate.is_none() {
            format!("CASE WHEN c < {EXACT_COUNT_BELOW} THEN (SELECT ST_Extent({}) FROM {from} WHERE {filter}) END", self.native)
        } else {
            "NULL::box2d".into()
        };
        // Each level fenced (`OFFSET 0`), so the count isn't run again for each use of it.
        let sql = format!(
            "SELECT c, ST_XMin(b), ST_YMin(b), ST_XMax(b), ST_YMax(b) \
             FROM (SELECT c, {extent} AS b FROM (SELECT {count} AS c OFFSET 0) n OFFSET 0) s"
        );
        // A test makes the statement fail, for the separate statements below to answer.
        #[cfg(test)]
        let sql = if tests::FAIL_PROBE.get() { "SELECT no_such_column".to_string() } else { sql };
        let row = self.conn.snapshot(Some(PROBE_TIMEOUT), |c| c.query_typed_one(sql.as_str(), &[]));
        let (count, measured) = match row {
            Ok(r) => (r.try_get::<_, Option<i64>>(0).ok().flatten().map(|n| n.max(0) as u64), row_extent(&r, 1)),
            Err(_) => {
                // A slow extent costs only itself: the count is asked alone, within its own probe
                // time, as it was before the two were asked together.
                let count = if estimate.is_none() {
                    let sql = format!("SELECT count(*) FROM {from} WHERE {filter}");
                    let row = self.conn.snapshot(Some(PROBE_TIMEOUT), |c| c.query_typed_one(sql.as_str(), &[]));
                    row.ok().and_then(|r| r.try_get::<_, i64>(0).ok()).map(|n| n.max(0) as u64)
                } else {
                    None
                };
                // The extent is asked alone too, under the probe's own rule (no catalog extent,
                // and a count below the threshold): it costs only itself.
                let measured = match count {
                    Some(n) if catalog.extent.is_none() && (n as f64) < EXACT_COUNT_BELOW => {
                        let sql = format!(
                            "SELECT ST_XMin(b), ST_YMin(b), ST_XMax(b), ST_YMax(b) FROM (SELECT ST_Extent({}) AS b FROM {from} WHERE {filter}) s WHERE b IS NOT NULL",
                            self.native
                        );
                        let row = self.conn.snapshot(Some(PROBE_TIMEOUT), |c| c.query_typed_opt(sql.as_str(), &[]));
                        row.ok().flatten().and_then(|r| row_extent(&r, 0))
                    }
                    _ => None,
                };
                (count, measured)
            }
        };
        self.info.count = estimate.map(|n| n as u64).or(count);
        self.info.extent = catalog.extent.or(measured).map(|e| self.to_lonlat(&e)).unwrap_or(Extent::EMPTY);
    }

    /// A native extent in longitude/latitude.
    fn to_lonlat(&self, e: &Extent) -> Extent {
        if let Some(r) = &self.reproject {
            return r.extent_to_lonlat(e);
        }
        // The layer's extent is only shown: a box the server can't give, or a lost connection
        // (which the next read reports), leaves it empty.
        self.server_transform(e, self.srid, 4326).ok().flatten().unwrap_or(Extent::EMPTY)
    }

    /// The feature row `r` gives, when it is within `req`: `None` for one outside it, and for one
    /// whose shape can't be read or placed, which is counted in `out.skipped`. Its dates that
    /// aren't ones, and an infinite height or measure, are counted in `out` when it is kept. Returns the
    /// losses for the caller to count across the rows it keeps.
    fn kept(&self, r: &postgres::Row, req: &Request, out: &mut Batch) -> Result<Option<(Feature, Lost)>> {
        let mut unread = Vec::new();
        let Some((mut feature, lost)) = self.feature(r, &mut unread)? else {
            out.skipped += 1;
            return Ok(None);
        };
        // The index matched the request's box in the table's coordinates, which holds more
        // than the request when they are projected. Held in its own system, a geometry is
        // compared in the request's box there when it gives one, else placed in
        // longitude/latitude to be compared, and kept as the table holds it.
        if self.held != Crs::LonLat {
            let placed = feature.geometry.take().and_then(|g| self.reproject.as_ref().and_then(|r| r.place(g, req)));
            let Some(placed) = placed else {
                out.skipped += 1;
                return Ok(None);
            };
            if !placed.inside {
                return Ok(None);
            }
            feature.geometry = Some(placed.geometry);
        } else if let Some(geometry) = &feature.geometry
            && !in_request(geometry, req)
        {
            return Ok(None);
        }
        super::add_unread_dates(&mut out.unread_dates, &unread);
        out.notes.count_infinite_zm(lost.infinite.into());
        Ok(Some((feature, lost)))
    }

    /// A longitude/latitude extent in the table's coordinates; a refused box is an error,
    /// so sampling cannot discard view matches before local filtering.
    fn lonlat_to_native(&self, e: &Extent) -> Result<Extent> {
        if let Some(r) = &self.reproject {
            return r.database_extent(e);
        }
        let c = Extent::new(e.min_x.max(-180.0), e.min_y.max(-89.9), e.max_x.min(180.0), e.max_y.min(89.9));
        self.server_transform(&c, 4326, self.srid)?.ok_or_else(super::unbounded_database_view)
    }

    /// An extent converted by the server: its edges, densified, transformed. `Ok(None)` when it
    /// has none there: empty, or a box the server refuses to transform; a lost connection or
    /// another failure to reach the server is an error, not a box that can't be bounded.
    fn server_transform(&self, e: &Extent, from: i32, to: i32) -> Result<Option<Extent>> {
        if e.is_empty() {
            return Ok(None);
        }
        let step = (e.width().max(e.height()) / 16.0).max(1e-9);
        let row = self.conn.with(|c| {
            match c.query_typed_opt(
                "SELECT ST_XMin(b), ST_YMin(b), ST_XMax(b), ST_YMax(b) FROM \
                 (SELECT ST_Transform(ST_Segmentize(ST_MakeEnvelope($1, $2, $3, $4, $5), $6), $7)::box2d AS b) s",
                &[
                    (&e.min_x, Type::FLOAT8),
                    (&e.min_y, Type::FLOAT8),
                    (&e.max_x, Type::FLOAT8),
                    (&e.max_y, Type::FLOAT8),
                    (&from, Type::INT4),
                    (&step, Type::FLOAT8),
                    (&to, Type::INT4),
                ],
            ) {
                // The server's own refusal of the box: PostGIS raises a projection's failure as an
                // internal error (XX000), and a value out of range is a data exception (22).
                // Anything else (permissions, a lost connection) stays an error.
                Err(e) if e.as_db_error().is_some_and(|d| matches!(d.code().code().get(..2), Some("XX" | "22"))) => Ok(None),
                r => r,
            }
        })?;
        Ok(row.and_then(|r| row_extent(&r, 0)))
    }

    /// [`FeatureSource::narrowed`], as this type: a field is compared on the server only when it
    /// is the source's field of that place, name and type.
    fn narrowed_by(&self, query: &crate::query::Expr, fields: &[Field]) -> Option<(PostgisSource, Applied)> {
        let columns = pg_where::matched(&self.info.fields, &self.columns, fields);
        let (w, applied) = pg_where::translate(query, &columns, pg_where::Dialect::Postgres)?;
        let mut source = self.clone();
        source.pushed = Some(Arc::new(w));
        Some((source, applied))
    }

    /// The `WHERE` condition of a read and its parameters: [`Self::filter`], in the box `native`
    /// (in the column's coordinates) when given, and the part of the definition query this source
    /// applies ([`FeatureSource::narrowed`]).
    fn condition(&self, native: Option<Extent>) -> (String, Vec<Typed>) {
        let mut filter = self.filter(native.is_some());
        let mut params: Vec<Typed> =
            native.map(|e| [e.min_x, e.min_y, e.max_x, e.max_y].map(|a| (Box::new(a) as Param, Type::FLOAT8)).into()).unwrap_or_default();
        if let Some(w) = &self.pushed {
            filter.push_str(&format!(" AND ({})", w.sql(params.len() + 1)));
            params.extend(w.params.iter().map(|p| match p {
                pg_where::Param::Int(i) => (Box::new(*i) as Param, Type::INT8),
                pg_where::Param::Float(x) => (Box::new(*x) as Param, Type::FLOAT8),
                pg_where::Param::Text(t) => (Box::new(t.clone()) as Param, Type::TEXT),
            }));
        }
        (filter, params)
    }

    /// The `WHERE` condition: a geometry, of the family read, and with `in_extent`, in the extent
    /// given as `$1`–`$4` (in the column's coordinates).
    fn filter(&self, in_extent: bool) -> String {
        self.filter_srid(in_extent, "=")
    }

    /// Whether the column fixes no SRID, so only its rows in [`Self::raw_srid`] are read.
    fn any_srid(&self) -> bool {
        self.table.srid == 0 && !self.table.geography && self.raw_srid != 0
    }

    /// [`Self::filter`] with how the SRID compares with the one read: `=`, or `<>` for the rows
    /// left out.
    fn filter_srid(&self, in_extent: bool, compare: &str) -> String {
        let g = self.table.geom();
        let mut w = format!("{g} IS NOT NULL AND NOT ST_IsEmpty({g})");
        // A column of no fixed SRID: only the rows in the one read (others would fail the read).
        if self.any_srid() {
            w.push_str(&format!(" AND ST_SRID({g}) {compare} {}", self.raw_srid));
        }
        if in_extent {
            let col = ident(&self.table.column);
            // The column itself, so its index serves (a geography's in longitude/latitude).
            if self.table.geography {
                w.push_str(&format!(" AND {col} && ST_MakeEnvelope($1, $2, $3, $4, 4326)::geography"));
            } else {
                w.push_str(&format!(" AND {col} && ST_MakeEnvelope($1, $2, $3, $4, {})", self.raw_srid));
            }
        }
        if let Some(f) = self.family.filter(|_| self.table.declared_family().is_none()) {
            let dims = match f {
                Family::Points => "0",
                Family::Lines => "1",
                Family::Polygons => "2, 3",
            };
            w.push_str(&format!(" AND ST_Dimension({g}) IN ({dims})"));
        }
        w
    }

    /// Counts other-SRID rows within the same bound as the other opening probes. Large tables
    /// (at or above [`EXACT_COUNT_BELOW`]) and tables whose row count already timed out skip the
    /// scan and say only that rows in another SRID are left out; a completed zero is silent.
    fn check_other_srid(&mut self, estimate: Option<f64>) {
        if !self.any_srid() {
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
        let sql = format!("SELECT count(*) FROM {} WHERE {}", self.table.sql_from(), self.filter_srid(false, "<>"));
        let probe = self.conn.snapshot(Some(PROBE_TIMEOUT), |c| match c.query_typed_one(sql.as_str(), &[]) {
            Err(e) if e.code() == Some(&postgres::error::SqlState::QUERY_CANCELED) => Ok(None),
            r => r.map(Some),
        });
        match probe {
            Ok(Some(row)) => match row.try_get::<_, i64>(0).ok().and_then(|n| u64::try_from(n).ok()) {
                Some(rows) => {
                    if let Some(note) = super::other_srid_note(srid, rows) {
                        self.info.notes.push(note);
                    }
                }
                None => self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::NoCount)),
            },
            Ok(None) => {
                self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::TimedOut(u64::from(PROBE_TIMEOUT))));
            }
            Err(e) => {
                self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::Error(&e.to_string())));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Saving edits

/// A column a value is written to: the layer's field, its type in the table, and the field of
/// the rows as read that holds its value.
struct Target<'a> {
    field: usize,
    /// The field itself, whose zone its date-times without one are in.
    zoned: &'a Field,
    name: String,
    ty: String,
    read: usize,
}

/// A parameter of a statement.
type Param = Box<dyn ToSql + Sync>;

fn refs(params: &[Param]) -> Vec<&(dyn ToSql + Sync)> {
    params.iter().map(|p| p.as_ref() as &(dyn ToSql + Sync)).collect()
}

/// A parameter of a read's statement with its type, so the statement runs as sent, without first
/// being prepared: one round trip to the server rather than two. Every column such a statement
/// selects must be cast to a built-in type (a geometry read as WKB): for any other type the client
/// would run a query of its own to look the type up while the rows still come, and wait on them.
type Typed = (Param, Type);

fn typed(params: &[Typed]) -> Vec<(&(dyn ToSql + Sync), Type)> {
    params.iter().map(|(p, t)| (p.as_ref() as &(dyn ToSql + Sync), t.clone())).collect()
}

/// [`text_value`] of a value of `field`, for a column of type `column`: a date-time without a zone
/// going into a `timestamptz` says the offset its field's zone has then, where one is set. Without
/// it the session's zone (UTC) would be read into it.
fn text_in_zone(v: crate::ValueRef<'_>, field: &Field, column: &str) -> Option<String> {
    let text = text_value(v)?;
    let Some((zone, wall)) = field.zone.filter(|_| holds_moments(column)).zip(unzoned(v)) else { return Some(text) };
    let (secs, _) = zone.offset(wall.micros());
    let (sign, off) = (if secs < 0 { '-' } else { '+' }, secs.unsigned_abs());
    Some(format!("{wall}{sign}{:02}:{:02}:{:02}", off / 3600, off / 60 % 60, off % 60))
}

/// Whether `v`, a date-time without a zone, is held as a moment by a column of type `column`: the
/// save then takes back what the column holds ([`Saved::moments`]).
fn becomes_a_moment(v: &Value, column: &str) -> bool {
    holds_moments(column) && matches!(v, Value::DateTime(t) if t.offset().is_none())
}

/// The stored date-time value that PostgreSQL produces without a trigger when `v` is written to a
/// timestamp column (`timestamptz` normalizes unzoned and non-UTC-offset values to UTC; `timestamp`
/// strips any offset to keep wall-clock time). Returns `None` when no offset/zone normalization
/// occurs so normal equality applies.
fn expected_date_time(v: crate::ValueRef<'_>, field: &Field, column: &str) -> Option<crate::date::DateTime> {
    let crate::ValueRef::DateTime(t) = v else { return None };
    if holds_moments(column) {
        match t.offset() {
            None => {
                let secs = field.zone.map_or(0, |z| z.offset(t.micros()).0);
                let utc = t.micros().checked_sub(secs.checked_mul(1_000_000)?)?;
                crate::date::DateTime::with_offset(utc, 0)
            }
            Some(0) => None,
            Some(_) => crate::date::DateTime::with_offset(t.micros(), 0),
        }
    } else if column.starts_with("timestamp") {
        let off = t.offset()?;
        let wall = t.micros().checked_add(i64::from(off).checked_mul(60_000_000)?)?;
        crate::date::DateTime::local(wall)
    } else {
        None
    }
}

/// What the columns of `asked` (the layer's fields) hold, from a row that returns each as text in
/// their order, starting at `first`; the field of one RustGIS can't read back, if any.
fn moments_held(r: &postgres::Row, first: usize, asked: &[usize]) -> std::result::Result<Vec<(usize, crate::date::DateTime)>, usize> {
    let mut held = Vec::with_capacity(asked.len());
    for (n, &field) in asked.iter().enumerate() {
        let Some(text) = r.try_get::<_, Option<String>>(first + n).ok().flatten() else { continue };
        match super::server_date(Some(&text), FieldType::DateTime, &mut Vec::new(), 0) {
            Value::DateTime(t) => held.push((field, t)),
            _ => return Err(field),
        }
    }
    Ok(held)
}

/// Whether a column of this type (as `format_type` names it) holds moments: `timestamp with time
/// zone`, or `timestamptz` as an export names it.
fn holds_moments(column: &str) -> bool {
    column.starts_with("timestamp") && !column.ends_with("without time zone")
}

/// The clock time of a value that is a date-time without a zone, a date (its midnight) or text
/// that reads as one.
fn unzoned(v: crate::ValueRef<'_>) -> Option<crate::date::DateTime> {
    date_time(v).filter(|t| t.offset().is_none())
}

fn date_time(v: crate::ValueRef<'_>) -> Option<crate::date::DateTime> {
    match v {
        crate::ValueRef::DateTime(t) => Some(t),
        // A date is stored at its midnight, without a zone.
        crate::ValueRef::Date(d) => Some(crate::date::DateTime::from_date(d)),
        crate::ValueRef::Text(s) => crate::date::DateTime::parse(s),
        _ => None,
    }
}

/// A value as text for the server to cast to its column's type (`NULL` for none).
fn text_value(v: crate::ValueRef<'_>) -> Option<String> {
    match v {
        crate::ValueRef::Null => None,
        crate::ValueRef::Int(i) => Some(i.to_string()),
        crate::ValueRef::Float(x) if x.is_nan() => Some("NaN".into()),
        crate::ValueRef::Float(x) if x.is_infinite() => Some(if x > 0.0 { "Infinity" } else { "-Infinity" }.into()),
        crate::ValueRef::Float(x) => Some(x.to_string()),
        crate::ValueRef::Text(t) => Some(t.to_string()),
        crate::ValueRef::Bool(b) => Some(b.to_string()),
        crate::ValueRef::Date(_) | crate::ValueRef::DateTime(_) => Some(v.to_string()),
    }
}

/// Counts a date-time written to a column (`column`, its type as `format_type` names it) that
/// doesn't keep what it says: a `timestamptz` holds the instant in UTC, so an offset isn't kept
/// ([`Saved::utc_dates`]) and a time without a zone is taken in `zone`, its field's
/// ([`Saved::in_zone`]), or as UTC when none is set ([`Saved::assumed_utc`]); a
/// `timestamp` keeps the clock time, without the offset ([`Saved::zoneless_dates`]) or the zone
/// set on the field ([`Saved::zone_left_out`]). Text in the
/// field counts when it reads as such a date-time.
fn count_offset(saved: &mut Saved, field: usize, zone: Option<crate::Zone>, column: &str, v: crate::ValueRef<'_>) {
    if !column.starts_with("timestamp") {
        return;
    }
    let Some(t) = date_time(v) else { return };
    let counts = match (holds_moments(column), t.offset(), zone) {
        (false, Some(_), _) => &mut saved.zoneless_dates,
        (true, Some(o), _) if o != 0 => &mut saved.utc_dates,
        (true, None, Some(zone)) => {
            let shown = zone.offset(t.micros()).1;
            if saved.unclear.len() <= field {
                saved.unclear.resize(field + 1, crate::zone::Unclear::default());
            }
            if let Some(n) = saved.unclear.get_mut(field) {
                n.count(shown);
            }
            &mut saved.in_zone
        }
        (true, None, None) => &mut saved.assumed_utc,
        (false, None, Some(_)) => &mut saved.zone_left_out,
        _ => return,
    };
    if counts.len() <= field {
        counts.resize(field + 1, 0);
    }
    if let Some(n) = counts.get_mut(field) {
        *n = n.saturating_add(1);
    }
}

/// What saving to `table` says of the date-times its columns didn't keep as they were
/// ([`Saved::utc_dates`], [`Saved::zoneless_dates`], [`Saved::assumed_utc`]), naming the fields
/// of `fields` they were in.
pub fn saved_dates_notes(fields: &[Field], saved: &Saved, table: &str) -> Vec<crate::loss::Note> {
    let table: String = table.chars().map(crate::io::dbf_notice_char).collect();
    // An offset left out is a value lost; a date-time without one saved as UTC keeps its clock time.
    // The one a time zone set on the field would settle comes last.
    let zoned = in_zones(fields, saved, &table);
    let kinds: [(&[usize], &str, &str, bool); 3] = [
        (&saved.utc_dates, "1 date-time was saved in UTC, without its offset", "date-times were saved in UTC, without their offsets", true),
        (
            &saved.zoneless_dates,
            "1 date-time was saved at the clock time shown, without its offset",
            "date-times were saved at the clock time shown, without their offsets",
            true,
        ),
        (&saved.assumed_utc, "1 date-time without a time zone was saved as UTC", "date-times without a time zone were saved as UTC", false),
    ];
    let why =
        ["(a timestamptz column holds only the moment)", "(a timestamp column has no time zone)", "(a timestamptz column holds a moment)"];
    let mut notes: Vec<_> = kinds
        .iter()
        .zip(why)
        .filter_map(|((counts, one, many, lost), why)| {
            let total: usize = counts.iter().sum();
            let what = if total == 1 { (*one).to_string() } else { format!("{total} {many}") };
            (total > 0).then(|| {
                let text = format!("{table}: {what} {why}, in {}", crate::io::named_fields(fields, counts));
                if *lost { crate::loss::Note::loss(crate::loss::LossCode::DroppedValue, text) } else { crate::loss::Note::plain(text) }
            })
        })
        .collect();
    let at = notes.len().saturating_sub(usize::from(saved.assumed_utc.iter().any(|n| *n > 0)));
    notes.splice(at..at, zoned);
    notes
}

/// Of the date-times saved in the zone their field has set: how many, and which clock times
/// weren't one moment there.
fn in_zones(fields: &[Field], saved: &Saved, table: &str) -> Vec<crate::loss::Note> {
    let mut notes = Vec::new();
    for (field, &n) in fields.iter().zip(&saved.zone_left_out).filter(|(_, n)| **n > 0) {
        let Some(zone) = field.zone else { continue };
        let what = if n == 1 { "1 date-time was".into() } else { format!("{n} date-times were") };
        notes.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedTimeZone,
            format!(
                "{table}: {what} saved at the clock time shown, without {zone}, the time zone set on '{}' (a timestamp column has no time zone)",
                crate::io::dbf_notice_name(&field.name)
            ),
        ));
    }
    for (i, field) in fields.iter().enumerate() {
        let (Some(zone), Some(&n)) = (field.zone, saved.in_zone.get(i).filter(|n| **n > 0)) else { continue };
        let what = if n == 1 { "1 date-time without a time zone was".into() } else { format!("{n} date-times without a time zone were") };
        let name = crate::io::dbf_notice_name(&field.name);
        notes.push(crate::loss::Note::plain(format!(
            "{table}: {what} saved as {zone} time, set on '{name}' (a timestamptz column holds a moment)"
        )));
        if let Some(unclear) = saved.unclear.get(i) {
            notes.extend(unclear.notes(&format!("{table}: '{name}'"), zone));
        }
    }
    notes
}

impl PostgisSource {
    /// Whether the server converts a geometry saved ([`Self::geometry_in`]) to the column's system:
    /// one in longitude/latitude, in a column of a system neither that nor unknown.
    fn converted_on_server(&self, own: bool) -> bool {
        !self.table.geography && !(own && self.held != Crs::LonLat) && self.srid != 0 && self.srid != 4326
    }

    /// The geometry of parameter `$n` (WKB in [`Self::held`], or in longitude/latitude when not
    /// `own`) as the column holds it: in its coordinate system and its single or multi type, with
    /// the heights and measures it has.
    fn geometry_in(&self, n: usize, own: bool) -> String {
        let t = &self.table;
        let convert = self.converted_on_server(own);
        let mut e = if own && self.held != Crs::LonLat && !t.geography {
            format!("ST_SetSRID(ST_GeomFromWKB(${n}::bytea), {})", self.srid)
        } else {
            format!("ST_SetSRID(ST_GeomFromWKB(${n}::bytea), 4326)")
        };
        if !t.geography {
            if convert {
                e = format!("ST_Transform({e}, {})", self.srid);
            }
            // A column without a coordinate system of its own: the rows' (or none).
            if self.raw_srid != self.srid || self.srid == 0 {
                e = format!("ST_SetSRID({e}, {})", self.raw_srid);
            }
        }
        let kind = t.kind.to_ascii_uppercase();
        let base = kind.trim_end_matches(['Z', 'M']);
        // RustGIS holds lines and polygons as multi-part: one part goes in a single-type column as
        // that type, more fail there as the server says. A column of any type keeps what it holds.
        if base.starts_with("MULTI") {
            e = format!("ST_Multi({e})");
        } else if base != "GEOMETRYCOLLECTION" && base != "GEOMETRY" {
            e = format!("(SELECT CASE WHEN ST_NumGeometries(g) = 1 THEN ST_GeometryN(g, 1) ELSE g END FROM (SELECT {e} AS g) s)");
        }
        if t.geography { format!("({e})::geography") } else { e }
    }

    /// Saves edits to the table in one transaction: every row changed or deleted is locked and
    /// must be at the version it was read at, and every new row's key free; otherwise nothing is
    /// saved and the conflicts are the answer. Only the columns whose values changed are
    /// written (a value read through a cast, such as a `numeric` as a number, is left as it is
    /// unless it changed). `fields` are the layer's, matched to the table's columns by name.
    /// `held` is the system the edits' geometry is in: the one the table is read in
    /// ([`FeatureSource::coord_crs`]), or longitude/latitude, as a layer a project saved before
    /// RustGIS kept a table's own coordinates holds it, which the server converts; or another (a
    /// table whose column was given another SRID since the layer was loaded), converted here
    /// straight to the one the table is read in. A geometry is written only when it differs from
    /// the stored one in `held`, so an attribute edit leaves it as stored. Its heights are converted
    /// with it when the layer and the table say they are in two vertical systems, or above the
    /// ellipsoids of two datums; otherwise they keep their numbers. It is written with its
    /// heights and measures: those the column has no place for are left out and counted
    /// ([`Saved::zm_left_out`]), and one without those the column needs, or the stored shape has,
    /// refuses the save ([`Self::heights_refused`]). Needs a connection from [`connect_writable`].
    pub fn save<'h>(
        &self,
        edits: &Edits,
        fields: &[Field],
        held: impl Into<HeldIn<'h>>,
    ) -> Result<std::result::Result<Saved, Vec<Conflict>>> {
        let given = held.into();
        let held = given.crs;
        let table_heights = self.info.crs_block.clone().or_else(|| crate::raster::heights::said_by_code(self.held));
        let heights = TableHeights::between(given, self.held, table_heights.as_ref());
        // Heights that change with it aren't left to the server, which knows only x and y's system.
        let other = held != self.held && (held != Crs::LonLat || heights.is_some());
        // Read and written as the table is read: in its own system, or in another converted here.
        let own = held == self.held || other;
        let failed = |e: String| {
            DataError::Format(format!(
                "{}: the edits are in {}, which can't be converted to {}: {e}",
                self.table.label(),
                held.label(),
                self.held.label()
            ))
        };
        let (to_held, to_table) =
            if other { (Some(self.held.to(held).map_err(failed)?), Some(held.to(self.held).map_err(failed)?)) } else { (None, None) };
        // Each edited geometry checked before anything is written, in every system: one with a
        // coordinate that isn't a number, or one that can't be converted to the system the table
        // is read in, refuses the save. Nothing is kept: it is converted again as it is written.
        // Longitude/latitude goes to the server as before.
        let what = |n: usize, update: bool, f: &Feature| {
            if update { format!("row {}", f.id.cast_signed()) } else { format!("new feature {}", n + 1) }
        };
        {
            let updates = edits.updates.iter().map(|(f, _)| f).enumerate().map(|(n, f)| (true, n, f));
            for (update, n, f) in updates.chain(edits.inserts.iter().enumerate().map(|(n, f)| (false, n, f))) {
                crate::progress::check()?;
                let Some(g) = &f.geometry else { continue };
                // Checked before converting: an infinite coordinate could convert to a pole.
                let mut finite = true;
                g.for_each_coord(|c| finite &= c.is_finite());
                if !finite {
                    return Err(DataError::Format(format!(
                        "{}: its geometry has a coordinate that isn't a number, so it can't be saved",
                        what(n, update, f)
                    )));
                }
                if to_table.as_ref().is_some_and(|to| to.whole_geometry(g).is_none()) {
                    return Err(DataError::Format(format!(
                        "{}: its geometry can't be converted to {}",
                        what(n, update, f),
                        self.held.label()
                    )));
                }
            }
        }
        let key = self.key.as_deref().ok_or_else(|| {
            DataError::Format(format!(
                "{}: no single-column integer primary key, so its rows can't be told apart to save",
                self.table.label()
            ))
        })?;
        if !self.conn.writable {
            return Err(DataError::Format("this connection only reads".into()));
        }
        let k = ident(key);
        let from = self.table.sql_from();
        let rel = format!("{}.{}", ident(&self.table.schema), ident(&self.table.name));
        let column = ident(&self.table.column);
        let key_field = fields.iter().position(|f| f.name == key);
        let outcome = self.conn.once(("save", "saved"), |c| {
            let mut t = c.build_transaction().isolation_level(postgres::IsolationLevel::ReadCommitted).start()?;
            // The table's columns: their types, whether they are computed, and whether they have
            // a default.
            let columns: std::collections::HashMap<String, (String, bool, bool)> = t
                .query(
                    "SELECT a.attname::text, format_type(a.atttypid, a.atttypmod), \
                     COALESCE(to_jsonb(a) ->> 'attgenerated', '') <> '', \
                     a.atthasdef OR COALESCE(to_jsonb(a) ->> 'attidentity', '') <> '' \
                     FROM pg_attribute a WHERE a.attrelid = $1::text::regclass AND a.attnum > 0 AND NOT a.attisdropped",
                    &[&rel],
                )?
                .iter()
                .filter_map(|r| Some((r.try_get(0).ok()?, (r.try_get(1).ok()?, r.try_get(2).ok()?, r.try_get(3).ok()?))))
                .collect();
            let key_default = columns.get(key).is_some_and(|c| c.2);
            let mut saved = Saved::default();
            let mut targets = Vec::new();
            for (i, f) in fields.iter().enumerate() {
                if f.name == key || f.name == self.table.column {
                    continue;
                }
                match (columns.get(&f.name), self.info.fields.iter().position(|g| g.name == f.name)) {
                    (Some((ty, false, _)), Some(read)) => {
                        targets.push(Target { field: i, zoned: f, name: f.name.clone(), ty: ty.clone(), read })
                    }
                    // Computed by the database.
                    (Some((_, true, _)), _) => {}
                    _ => saved.skipped_fields.push(f.name.clone()),
                }
            }
            let holds = match columns.get(&self.table.column).and_then(|(ty, ..)| declared_dims(ty)) {
                Some(holds) => Held::Fixed(holds),
                // A column of no declared type can have a check of its own.
                None => t
                    .query_opt(
                        "SELECT postgis_constraint_dims($1::text, $2::text, $3::text)::int4, \
                         postgis_constraint_type($1::text, $2::text, $3::text)::text",
                        &[&self.table.schema, &self.table.name, &self.table.column],
                    )?
                    .and_then(|r| {
                        let ty = r.try_get::<_, Option<String>>(1).ok().flatten().unwrap_or_default();
                        Some(checked_dims(r.try_get::<_, Option<i32>>(0).ok().flatten()?, &ty))
                    })
                    .unwrap_or(Held::Any),
            };
            saved.zm_held = holds.of((false, false), None).unwrap_or((true, true));
            if holds == Held::Either {
                saved.zm_held = (true, true);
            }

            // The rows read: locked, and still as they were.
            let read: Vec<i64> =
                edits.updates.iter().map(|(f, _)| f.id.cast_signed()).chain(edits.deletes.iter().map(|(k, _)| k.cast_signed())).collect();
            let now: std::collections::HashMap<i64, i64> = t
                .query(format!("SELECT {k}::int8, xmin::text::int8 FROM {from} WHERE {k} = ANY($1::int8[]) FOR UPDATE").as_str(), &[&read])?
                .iter()
                .map(|r| Ok((r.try_get(0)?, r.try_get(1)?)))
                .collect::<std::result::Result<_, postgres::Error>>()?;
            let mut conflicts = Vec::new();
            for (id, version) in edits.updates.iter().map(|(f, v)| (f.id, *v)).chain(edits.deletes.iter().copied()) {
                match now.get(&id.cast_signed()) {
                    None => conflicts.push(Conflict::Deleted(id)),
                    Some(v) if *v != version => conflicts.push(Conflict::Changed(id)),
                    Some(_) => {}
                }
            }
            // New rows' keys: free, and each once.
            let new_key = |f: &Feature| -> Option<i64> {
                match key_field.and_then(|i| f.attrs.get(i)) {
                    Some(Value::Int(v)) => Some(*v),
                    _ if key_default => None,
                    _ => Some(f.id.cast_signed()),
                }
            };
            let given: Vec<i64> = edits.inserts.iter().filter_map(new_key).collect();
            let mut seen = std::collections::HashSet::new();
            for g in &given {
                if !seen.insert(*g) {
                    conflicts.push(Conflict::Exists(g.cast_unsigned()));
                }
            }
            for r in t.query(format!("SELECT {k}::int8 FROM {from} WHERE {k} = ANY($1::int8[])").as_str(), &[&given])? {
                if let Ok(g) = r.try_get::<_, i64>(0) {
                    conflicts.push(Conflict::Exists(g.cast_unsigned()));
                }
            }
            if !conflicts.is_empty() {
                // Dropped unsaved: rolled back, the locks let go.
                return Ok(Ok(Err(conflicts)));
            }

            // Updates: the columns whose values differ from the rows as they are (as they were
            // read, since their versions match).
            struct Written<'a> {
                sent: &'a Feature,
                row: super::edits::SavedRow,
                left_out: Option<(bool, bool)>,
                wrote_geom: bool,
                prior_wkb: Option<Option<(usize, u64)>>,
                prior_zm: (bool, bool),
                storable_dims: (bool, bool),
                normalized_dates: Vec<(usize, crate::date::DateTime)>,
            }
            let mut written: std::collections::HashMap<i64, Written<'_>> = std::collections::HashMap::new();
            // As checked above, so it converts; were it not to, nothing is saved (rolled back),
            // the row given as a conflict, rather than writing it unconverted.
            // Counted from none: a save tried again on a new connection comes here again.
            if let Some(heights) = &heights {
                heights.restart();
            }
            // `Err(true)` for one whose heights can't be told ([`HeightFault::Untold`]).
            let encode = |g: &crate::Geometry, zm: Option<&Zm>| {
                if let Some(written) = heights.as_ref().and_then(|heights| heights.wrote(g, zm)) {
                    let (g, zm) = written.map_err(|fault| fault == HeightFault::Untold)?;
                    return Ok(wkb::encode_with(&g, Some(&zm)));
                }
                let (placed, placed_zm) = place_for_table(None, to_table.as_ref(), g, zm).ok_or(false)?;
                Ok(wkb::encode_with(&placed, placed_zm.as_deref()))
            };
            let mut ids: Vec<i64> = edits.updates.iter().map(|(f, _)| f.id.cast_signed()).collect();
            // In the system the edits are in, so an unchanged geometry compares equal.
            let cols: Vec<String> = self
                .select
                .iter()
                .enumerate()
                .map(|(i, e)| if i == 1 && !own { format!("{} AS c{i}", self.lonlat_wkb) } else { format!("{e} AS c{i}") })
                .collect();
            // What of a row's heights and measures the column has a place for.
            fn storable(zm: Option<&Zm>, (z, m): (bool, bool)) -> std::result::Result<Option<std::borrow::Cow<'_, Zm>>, String> {
                zm.map_or(Ok(None), |zm| zm.only(z, m)).map_err(|_| wkb::no_memory_for_zm().to_string())
            }
            let edited: std::collections::HashMap<u64, &Feature> = edits.updates.iter().map(|(f, _)| (f.id, f)).collect();
            let current: Result<std::collections::HashMap<u64, Stored>> = t
                .query(format!("SELECT {} FROM {from} WHERE {k} = ANY($1::int8[])", cols.join(", ")).as_str(), &[&ids])?
                .iter()
                .filter_map(|r| {
                    let wkb = wkb_fingerprint(row_wkb(r));
                    // Retain NULL-geometry rows so drawing a shape on one later can save cleanly,
                    // while still refusing genuinely undecodable WKB.
                    self.readback_feature(r, &mut Vec::new()).transpose().map(|read| read.map(|decoded| (decoded, wkb)))
                })
                .map(|read| {
                    let ((mut f, lost), wkb) = read?;
                    // In the edits' system; one that can't be converted there differs, and the
                    // edit's is written.
                    let has = has_zm(f.zm());
                    let at_heights = f.geometry.as_ref().and_then(|g| heights.as_ref()?.to_held(g, f.zm()));
                    let mut as_flat = false;
                    if let Some(both) = at_heights {
                        // What it holds can't be told from the edit's, so nothing is written over it.
                        let (g, zm) = both.map_err(|_| {
                            DataError::Format(format!(
                                "{}: row {}: its stored geometry can't be converted to {} with its heights, so nothing was saved",
                                self.table.label(),
                                f.id.cast_signed(),
                                held.label()
                            ))
                        })?;
                        // Only where a height has one number in both, and only when the edited
                        // shape differs from the height-aware placement, check whether it matches
                        // the legacy x/y-only placement without storing a second copy of the geometry.
                        if heights.as_ref().is_some_and(|heights| !heights.moves_heights())
                            && let Some(edit) = edited.get(&f.id)
                        {
                            let given = edit.zm();
                            let edit_zm =
                                storable(given, holds.of(has, given).unwrap_or((true, true))).map_err(DataError::Format)?;
                            let differs = edit.geometry.as_ref().is_some_and(|eg| eg != &g)
                                || edit_zm.is_some() && edit_zm.as_deref() != Some(&zm);
                            if differs
                                && let Some(placed) = f.geometry.as_ref().and_then(|raw| match &to_held {
                                    Some(to) => to.whole_geometry(raw),
                                    None => Some(raw.clone()),
                                })
                            {
                                as_flat = edit.geometry.as_ref() == Some(&placed)
                                    && (edit_zm.is_none() || f.zm() == edit_zm.as_deref());
                            }
                        }
                        (f.geometry, f.zm) = (Some(g), Some(Box::new(zm)));
                    } else if let Some(to) = &to_held {
                        f.geometry = f.geometry.as_ref().and_then(|g| to.whole_geometry(g));
                    }
                    Ok((f.id, Stored { row: f, as_flat, part: lost.part, has, wkb }))
                })
                .collect();
            let current = match current {
                Ok(current) => current,
                Err(e) => return Ok(Err(e.to_string())),
            };
            // Validate heights that the column will actually store, before any write runs.
            if let Some(heights) = &heights {
                let updates = edits.updates.iter().map(|(f, _)| f).enumerate().map(|(n, f)| (true, n, f));
                for (update, n, f) in updates.chain(edits.inserts.iter().enumerate().map(|(n, f)| (false, n, f))) {
                    if let Err(e) = crate::progress::check() {
                        return Ok(Err(e.to_string()));
                    }
                    let Some(g) = &f.geometry else { continue };
                    let stored = if update { current.get(&f.id).map_or((false, false), |w| w.has) } else { (false, false) };
                    let dims = holds.of(stored, f.zm());
                    let zm = match storable(f.zm(), dims.unwrap_or((true, true))) {
                        Ok(zm) => zm,
                        Err(e) => return Ok(Err(e)),
                    };
                    if let Some(Err(fault)) = heights.to_table(g, zm.as_deref()) {
                        return Ok(Err(match fault {
                            HeightFault::Height => format!(
                                "{}: it has a height that can't be converted to those of {}: no transformation or geoid model RustGIS has applies there",
                                what(n, update, f),
                                self.table.label()
                            ),
                            HeightFault::Place => format!("{}: its geometry can't be converted to {}", what(n, update, f), self.held.label()),
                            HeightFault::Untold => format!("{}: {HEIGHTS_UNTOLD}", what(n, update, f)),
                        }));
                    }
                }
            }
            // The rows are locked. Check the stored types together before writing anything.
            // Inspecting a collection can cost a second encoding of the whole shape, so leave
            // out deletes and attribute-only edits. Reuse the update keys and the comparison.
            // An absent shape might be a removal unless the original geometry was NULL too.
            ids.clear();
            let mut shape_changes = Vec::with_capacity(edits.updates.len());
            for (f, _) in &edits.updates {
                if let Err(e) = crate::progress::check() {
                    return Ok(Err(e.to_string()));
                }
                let was = current.get(&f.id);
                let stored = was.map_or((false, false), |w| w.has);
                let zm = match storable(f.zm(), holds.of(stored, f.zm()).unwrap_or((true, true))) {
                    Ok(zm) => zm,
                    Err(e) => return Ok(Err(e)),
                };
                let as_flat = was.is_some_and(|w| w.as_flat);
                let reshaped = !as_flat
                    && (f.geometry.as_ref().is_some_and(|g| was.and_then(|w| w.row.geometry.as_ref()) != Some(g))
                        || zm.is_some() && was.and_then(|w| w.row.zm()) != zm.as_deref());
                shape_changes.push(reshaped);
                if reshaped || (f.geometry.is_none() && was.is_none_or(|w| w.wkb.is_some())) {
                    ids.push(f.id.cast_signed());
                }
            }
            if !ids.is_empty() {
                let curve = stored_curve_type(&self.table.geom());
                let sql = format!("SELECT {k}::int8 FROM {from} WHERE {k} = ANY($1::int8[]) AND ({curve}) LIMIT 1");
                if let Some(row) = t.query_opt(sql.as_str(), &[&ids])? {
                    let id: i64 = row.try_get(0)?;
                    return Ok(Err(format!(
                        "{}: row {id} has an edited shape, but its stored shape uses a curve type. Nothing was saved. Undo the shape edit to save the other changes",
                        self.table.label()
                    )));
                }
            }
            let mut zm_left_out = 0usize;
            // The server's conversion of a vertex whose height isn't a number gives it no place.
            let unplaced =
                |zm: Option<&Zm>| self.converted_on_server(own) && zm.and_then(Zm::z).is_some_and(|z| z.iter().any(|z| z.is_nan()));
            for ((f, _), reshaped) in edits.updates.iter().zip(shape_changes) {
                let was = current.get(&f.id);
                let given = f.zm();
                let stored = was.map_or((false, false), |w| w.has);
                let dims = holds.of(stored, given);
                let storable_dims = dims.unwrap_or((true, true));
                let zm = match storable(given, storable_dims) {
                    Ok(zm) => zm,
                    Err(e) => return Ok(Err(e)),
                };
                let left_out = super::edits::left_out(given, zm.as_deref());
                let mut sets = Vec::new();
                // The columns whose moments are taken back, as text, and their fields.
                let (mut back, mut asked): (Vec<String>, Vec<usize>) = Default::default();
                let mut normalized_dates = Vec::new();
                let mut params: Vec<Param> = Vec::new();
                for tg in &targets {
                    let value = f.attrs.get(tg.field).unwrap_or(&Value::Null);
                    if was.and_then(|w| w.row.attrs.get(tg.read)).is_some_and(|old| super::edits::same_value(old.view(), value.view())) {
                        continue;
                    }
                    count_offset(&mut saved, tg.field, tg.zoned.zone, &tg.ty, value.view());
                    if becomes_a_moment(value, &tg.ty) {
                        back.push(format!("{}::text", ident(&tg.name)));
                        asked.push(tg.field);
                    }
                    if let Some(expected) = expected_date_time(value.view(), tg.zoned, &tg.ty) {
                        normalized_dates.push((tg.field, expected));
                    }
                    params.push(Box::new(text_in_zone(value.view(), tg.zoned, &tg.ty)));
                    sets.push(format!("{} = CAST(${}::text AS {})", ident(&tg.name), params.len(), tg.ty));
                }
                // A removed shape isn't written, so nothing of a row read in part is lost, but the
                // edit can't be kept either.
                if f.geometry.is_none() && was.is_some_and(|w| w.part && w.row.geometry.is_some()) {
                    return Ok(Err(format!("{}: {}", self.table.label(), super::edits::parts_refused(&what(0, true, f)))));
                }
                let mut wrote_geom = false;
                if let Some(g) = &f.geometry
                    && reshaped
                {
                    // Not read back as it was loaded, so what it holds can't be told.
                    let Some(was) = was else {
                        return Ok(Err(format!(
                            "{}: {} has an edited shape, but its stored one can't be read, so it isn't written over. Nothing was saved. \
                             Discard Edits loads the rows as they are now",
                            self.table.label(),
                            what(0, true, f)
                        )));
                    };
                    if unplaced(zm.as_deref()) {
                        return Ok(Err(self.height_missing(&what(0, true, f))));
                    }
                    if lacks(dims, was.has, zm.as_deref()) {
                        return Ok(Err(self.heights_refused(&what(0, true, f))));
                    }
                    if was.part {
                        return Ok(Err(format!("{}: {}", self.table.label(), super::edits::parts_refused(&what(0, true, f)))));
                    }
                    let bytes = match encode(g, zm.as_deref()) {
                        Ok(bytes) => bytes,
                        Err(true) => return Ok(Err(format!("{}: {HEIGHTS_UNTOLD}", what(0, true, f)))),
                        Err(false) => return Ok(Ok(Err(vec![Conflict::Changed(f.id)]))),
                    };
                    params.push(Box::new(bytes));
                    sets.push(format!("{column} = {}", self.geometry_in(params.len(), own)));
                    wrote_geom = true;
                }
                if sets.is_empty() {
                    // Nothing written to the database, so the stored Z/M and local left-out Z/M stay as they are.
                    if f.geometry.is_some() && given.is_none() && stored != (false, false) {
                        saved.zm_kept += 1;
                    }
                    zm_left_out += usize::from(left_out.is_some());
                    saved.unchanged += 1;
                    continue;
                }
                params.push(Box::new(f.id.cast_signed()));
                let sql = format!("UPDATE {from} SET {} WHERE {k} = ${}::int8", sets.join(", "), params.len());
                let wrote = if back.is_empty() {
                    t.execute(sql.as_str(), &refs(&params))?
                } else {
                    let rows = t.query(format!("{sql} RETURNING {}", back.join(", ")).as_str(), &refs(&params))?;
                    if let Some(Err(field)) = rows.first().map(|r| moments_held(r, 0, &asked)) {
                        return Ok(Err(self.moment_refused(&what(0, true, f), fields.get(field))));
                    }
                    rows.len() as u64
                };
                // Counted here too, as the read below leaves out rows the layer doesn't show.
                if wrote > 1 {
                    return Ok(Err(self.key_twice(f.id.cast_signed())));
                }
                if let Some(heights) = &heights {
                    heights.settle(wrote > 0);
                }
                saved.updated += 1;
                written.insert(
                    f.id.cast_signed(),
                    Written {
                        sent: f,
                        row: super::edits::SavedRow::Updated(f.id),
                        left_out,
                        wrote_geom,
                        prior_wkb: Some(was.and_then(|w| w.wkb)),
                        prior_zm: stored,
                        storable_dims,
                        normalized_dates,
                    },
                );
            }

            // Free the pre-update row map before inserts and readback so we do not hold a second
            // copy of updated features alongside the readback differences.
            drop(current);

            // New rows: their values, the defaults for the rest.
            for (n, f) in edits.inserts.iter().enumerate() {
                let (mut names, mut values, mut params): (Vec<String>, Vec<String>, Vec<Param>) = Default::default();
                let (mut back, mut asked) = (format!("{k}::int8"), Vec::new());
                let mut normalized_dates = Vec::new();
                if let Some(v) = new_key(f) {
                    params.push(Box::new(v));
                    names.push(k.clone());
                    values.push(format!("${}::int8", params.len()));
                }
                for tg in &targets {
                    let value = f.attrs.get(tg.field).unwrap_or(&Value::Null);
                    if *value == Value::Null {
                        continue;
                    }
                    count_offset(&mut saved, tg.field, tg.zoned.zone, &tg.ty, value.view());
                    if becomes_a_moment(value, &tg.ty) {
                        back.push_str(&format!(", {}::text", ident(&tg.name)));
                        asked.push(tg.field);
                    }
                    if let Some(expected) = expected_date_time(value.view(), tg.zoned, &tg.ty) {
                        normalized_dates.push((tg.field, expected));
                    }
                    params.push(Box::new(text_in_zone(value.view(), tg.zoned, &tg.ty)));
                    names.push(ident(&tg.name));
                    values.push(format!("CAST(${}::text AS {})", params.len(), tg.ty));
                }
                let mut left_out = None;
                let mut storable_dims = (true, true);
                let mut wrote_geom = false;
                if let Some(g) = &f.geometry {
                    let given = f.zm();
                    let dims = holds.of((false, false), given);
                    storable_dims = dims.unwrap_or((true, true));
                    let zm = match storable(given, storable_dims) {
                        Ok(zm) => zm,
                        Err(e) => return Ok(Err(e)),
                    };
                    left_out = super::edits::left_out(given, zm.as_deref());
                    if unplaced(zm.as_deref()) {
                        return Ok(Err(self.height_missing(&what(n, false, f))));
                    }
                    if lacks(dims, (false, false), zm.as_deref()) {
                        return Ok(Err(self.heights_refused(&what(n, false, f))));
                    }
                    let bytes = match encode(g, zm.as_deref()) {
                        Ok(bytes) => bytes,
                        Err(true) => return Ok(Err(format!("{}: {HEIGHTS_UNTOLD}", what(n, false, f)))),
                        Err(false) => return Ok(Ok(Err(vec![Conflict::Changed(f.id)]))),
                    };
                    params.push(Box::new(bytes));
                    names.push(column.clone());
                    values.push(self.geometry_in(params.len(), own));
                    wrote_geom = true;
                }
                let sql = if names.is_empty() {
                    format!("INSERT INTO {from} DEFAULT VALUES RETURNING {back}")
                } else {
                    format!("INSERT INTO {from} ({}) VALUES ({}) RETURNING {back}", names.join(", "), values.join(", "))
                };
                let r = t.query_one(sql.as_str(), &refs(&params))?;
                let id: i64 = r.try_get(0)?;
                if let Some(heights) = &heights {
                    heights.settle(true);
                }
                if let Err(field) = moments_held(&r, 1, &asked) {
                    return Ok(Err(self.moment_refused(&what(n, false, f), fields.get(field))));
                }
                saved.inserted.push((f.id, id.cast_unsigned()));
                written.insert(
                    id,
                    Written {
                        sent: f,
                        row: super::edits::SavedRow::Inserted(n),
                        left_out,
                        wrote_geom,
                        prior_wkb: None,
                        prior_zm: (false, false),
                        storable_dims,
                        normalized_dates,
                    },
                );
            }

            let gone: Vec<i64> = edits.deletes.iter().map(|(k, _)| k.cast_signed()).collect();
            if !gone.is_empty() {
                use postgres::fallible_iterator::FallibleIterator;
                // By key: a trigger can keep one row while another key takes two.
                let mut left: std::collections::HashSet<i64> = gone.iter().copied().collect();
                let sql = format!("DELETE FROM {from} WHERE {k} = ANY($1::int8[]) RETURNING {k}::int8");
                let mut rows = t.query_raw(sql.as_str(), [&gone])?;
                while let Some(r) = rows.next()? {
                    let id = r.try_get(0)?;
                    if !left.remove(&id) {
                        return Ok(Err(self.key_twice(id)));
                    }
                    saved.deleted += 1;
                }
            }
            // A trigger can give a new row's key to a second one, which the read below may leave out.
            if !saved.inserted.is_empty() {
                let new: Vec<i64> = saved.inserted.iter().map(|(_, id)| id.cast_signed()).collect();
                let sql = format!("SELECT {k}::int8 FROM {from} WHERE {k} = ANY($1::int8[]) GROUP BY 1 HAVING count(*) > 1 LIMIT 1");
                if let Some(r) = t.query_opt(sql.as_str(), &[&new])? {
                    return Ok(Err(self.key_twice(r.try_get(0)?)));
                }
            }
            // Read the final rows with their versions, after all write statements and their
            // immediate triggers (BEFORE and non-deferred AFTER triggers), so that one that can't be
            // read rolls the save back. Deferred constraint triggers run at commit, without forcing
            // unrelated deferred constraints immediate; the rows they write are read again after it.
            // Stream the rows and keep only differences until commit.
            let keys: Vec<i64> = written.keys().copied().collect();
            let mapped: Vec<_> = self.info.fields.iter().map(|col| fields.iter().position(|f| f.name == col.name)).collect();
            let g = self.table.geom();
            let read_sql = format!(
                "SELECT {}, xmin::text::int8, {ROW_PLACE} FROM {from} WHERE {k} = ANY($1::int8[]) AND ({g} IS NULL OR ({}))",
                cols.join(", "),
                self.filter(false)
            );
            let read_row = |r: &postgres::Row, id: i64, w: &Written<'_>| -> std::result::Result<ReadBack, String> {
                let version = r.try_get(cols.len()).map_err(|e| e.to_string())?;
                let place = place_hash(r.try_get(cols.len() + 1).map_err(|e| e.to_string())?);
                let mut unread = Vec::new();
                let after_wkb = wkb_fingerprint(row_wkb(r));
                // Skip decoding WKB on attribute-only updates when the geometry fingerprint is unchanged.
                let unchanged_geom = !w.wrote_geom && w.prior_wkb == Some(after_wkb);
                let (mut row, lost) = if unchanged_geom {
                    (Feature::new(id.cast_unsigned(), None, self.row_attrs(r, &mut unread)), Lost::default())
                } else {
                    match self.readback_feature(r, &mut unread) {
                        Ok(Some(decoded)) => decoded,
                        Ok(None) => return Err(format!("{}: can't read row {id} back. Nothing was saved", self.table.label())),
                        Err(e) => return Err(e.to_string()),
                    }
                };
                // Keep date-time normalization readback only when the final stored value matches
                // the expected UTC instant or wall-clock time (already covered by time-zone
                // notices), so trigger or column changes still report `changed.database`.
                let mut moments = Vec::new();
                for &(field, expected) in &w.normalized_dates {
                    if mapped.iter().position(|i| *i == Some(field)).and_then(|i| row.attrs.get(i)) == Some(&Value::DateTime(expected)) {
                        moments.push((field, expected));
                    }
                }
                let (mut kept, mut left_out) = (false, false);
                // Compare in the table's coordinate/height system before converting back to
                // `held`, avoiding false `changed.database` notices from projection round trips
                // or unchanged stored Z/M on attribute-only updates.
                let moved = if unchanged_geom {
                    kept = w.sent.geometry.is_some() && w.sent.zm().is_none() && w.prior_zm != (false, false);
                    left_out = w.left_out.is_some();
                    false
                } else if !w.wrote_geom {
                    if w.prior_wkb.is_some() { true } else { row.geometry.is_some() }
                } else {
                    let storable_zm = storable(w.sent.zm(), w.storable_dims)?;
                    let same = if own {
                        w.sent
                            .geometry
                            .as_ref()
                            .and_then(|g| place_for_table(heights.as_ref(), to_table.as_ref(), g, storable_zm.as_deref()))
                            .is_some_and(|(exp_g, exp_zm)| {
                                row.geometry.as_ref() == Some(exp_g.as_ref()) && row.zm() == exp_zm.as_deref()
                            })
                    } else {
                        matches!((&row.geometry, &w.sent.geometry), (Some(a), Some(b)) if crate::row_access::same_places(a, b))
                            && row.zm() == storable_zm.as_deref()
                    };
                    left_out = same && w.left_out.is_some();
                    !same
                };
                if moved {
                    // Convert changed geometries into the layer's coordinate and height
                    // systems; a failed conversion rolls the save back.
                    let at_heights = row.geometry.as_ref().and_then(|g| heights.as_ref()?.to_held(g, row.zm()));
                    if let Some(both) = at_heights {
                        let Ok((g, zm)) = both else {
                            return Err(format!(
                                "row {id}: can't convert the saved geometry to {} with its heights. Nothing was saved",
                                held.label()
                            ));
                        };
                        (row.geometry, row.zm) = (Some(g), Some(Box::new(zm)));
                    } else if let Some(to) = &to_held
                        && let Some(g) = row.geometry.as_ref()
                    {
                        let Some(converted) = to.whole_geometry(g) else {
                            return Err(format!("row {id}: can't convert the saved geometry to {}. Nothing was saved", held.label()));
                        };
                        row.geometry = Some(converted);
                    }
                }
                // A new feature already takes its saved key, including a sequence default.
                let assigned = matches!(w.row, super::edits::SavedRow::Inserted(_)).then_some(key_field).flatten();
                Ok(ReadBack {
                    version,
                    place,
                    change: stored_change(row, w.sent, &mapped, assigned, moved),
                    moments,
                    unread: unread.into_iter().enumerate().filter(|(_, n)| *n > 0).collect(),
                    lost: if w.wrote_geom || moved { lost } else { Lost::default() },
                    kept,
                    left_out,
                })
            };
            let mut finals: std::collections::HashMap<i64, ReadBack> = std::collections::HashMap::with_capacity(keys.len());
            let mut remaining = super::read_budget::bytes();
            if !keys.is_empty() {
                use postgres::fallible_iterator::FallibleIterator;
                let mut rows = t.query_raw(read_sql.as_str(), [&keys])?;
                while let Some(r) = rows.next()? {
                    if let Err(e) = crate::progress::check() {
                        return Ok(Err(e.to_string()));
                    }
                    let id: i64 = r.try_get(0)?;
                    let Some(w) = written.get(&id) else {
                        return Ok(Err(format!("{}: unexpected row {id} after writing. Nothing was saved", self.table.label())));
                    };
                    let read = match read_row(&r, id, w) {
                        Ok(read) => read,
                        Err(e) => return Ok(Err(e)),
                    };
                    let Some(left) = remaining.checked_sub(read.bytes()) else {
                        return Ok(Err("The changes read back need too much memory. Nothing was saved. Save fewer edits at a time".into()));
                    };
                    remaining = left;
                    if finals.insert(id, read).is_some() {
                        return Ok(Err(self.key_twice(id)));
                    }
                }
                if let Some(id) = keys.iter().find(|id| !finals.contains_key(id)) {
                    return Ok(Err(format!("{}: can't read row {id} back after writing. Nothing was saved", self.table.label())));
                }
            }
            t.commit()?;

            // Committed: from here on nothing fails the save. A deferred constraint trigger that
            // wrote one of the rows as the transaction committed left it at another place, with the
            // same version when the trigger has no exception block. Only such rows are read again,
            // along with any that another connection changed since: the layer then holds each as it
            // is now, at its version. A row that can't be read, or checked, keeps what was read
            // before the commit, at a version no row has, so a later save finds a conflict instead of
            // writing over what the database holds. Cancel ends the check the same way: the save is
            // done.
            if !keys.is_empty() {
                match rows_moved(c, &format!("SELECT {k}::int8, xmin::text::int8, {ROW_PLACE} FROM {from} WHERE {k} = ANY($1::int8[])"), &keys, &finals) {
                    None => {
                        saved.unchecked = finals.len();
                        for was in finals.values_mut() {
                            was.version = NO_VERSION;
                        }
                    }
                    Some((late, twice)) if late.is_empty() && twice.is_empty() => {}
                    Some((late, twice)) => {
                        use postgres::fallible_iterator::FallibleIterator;
                        let mut missing: std::collections::HashSet<i64> = late.iter().copied().collect();
                        let (mut seen, mut twice) = (std::collections::HashSet::new(), twice);
                        if let Ok(mut rows) = c.query_raw(read_sql.as_str(), [&late]) {
                            // An error ends the read: the rows not yet read stay missing.
                            while let Ok(Some(r)) = rows.next() {
                                if crate::progress::check().is_err() {
                                    break;
                                }
                                let Ok(id) = r.try_get::<_, i64>(0) else { continue };
                                // (A second row with the key can come since `rows_moved` too.)
                                if !seen.insert(id) {
                                    twice.push(id);
                                    continue;
                                }
                                let (Some(w), Some(was)) = (written.get(&id), finals.get_mut(&id)) else { continue };
                                let Ok(read) = read_row(&r, id, w) else { continue };
                                let Some(left) = remaining.saturating_add(was.bytes()).checked_sub(read.bytes()) else { continue };
                                remaining = left;
                                *was = read;
                                missing.remove(&id);
                            }
                        }
                        // Which of two rows with one key is the layer's can't be said.
                        missing.extend(twice);
                        saved.changed_unread = missing.len();
                        for id in missing {
                            if let Some(was) = finals.get_mut(&id) {
                                was.version = NO_VERSION;
                            }
                        }
                    }
                }
            }

            let mut unread = Vec::new();
            let mut parts = 0;
            let mut curves = 0;
            for (id, read) in finals {
                let Some(w) = written.get(&id) else { continue };
                saved.versions.push((id.cast_unsigned(), read.version));
                saved.moments.extend(read.moments.into_iter().map(|(field, moment)| (w.row, field, moment)));
                saved.zm_kept += usize::from(read.kept);
                zm_left_out += usize::from(read.left_out);
                parts += usize::from(read.lost.part);
                curves += usize::from(read.lost.curve);
                saved.read_notes.count_infinite_zm(read.lost.infinite.into());
                for (field, n) in read.unread {
                    super::unread_dates_by(&mut unread, field, n);
                }
                if let Some(change) = read.change {
                    saved.read_back.insert(w.row, change);
                }
            }
            saved.read_notes.extend(super::unread_dates_note(&self.info.fields, &unread));
            saved.read_notes.extend(super::part_kept_note(parts));
            saved.read_notes.extend(curve_note(curves));
            saved.zm_left_out = zm_left_out;
            Ok(Ok(Ok(saved)))
        })?;
        if let (Some(heights), Ok(Ok(_))) = (&heights, &outcome) {
            heights.note(&self.table.name);
        }
        // Refused: rolled back, nothing saved.
        outcome.map_err(DataError::Format)
    }

    /// Why [`Self::save`] refuses a key that more than one row has: a table that inherits from the
    /// layer's can hold it too, in a row that was neither loaded nor checked for conflicts.
    fn key_twice(&self, id: i64) -> String {
        format!("{}: more than one row has the key {id} (in a table that inherits from it, say). Nothing was saved", self.table.label())
    }

    /// Why [`Self::save`] refuses a date-time of `what`: in its field's zone it is a moment past the
    /// years RustGIS reads (the end of 9999 in Chicago is in 10000 in UTC), so it would be lost.
    fn moment_refused(&self, what: &str, field: Option<&Field>) -> String {
        let name = field.map(|f| crate::io::dbf_notice_name(&f.name)).unwrap_or_default();
        let zone = field.and_then(|f| f.zone).map_or("UTC", |z| z.name());
        format!(
            "{}: a date-time in '{name}' of {what}, taken as {zone} time, is outside the years 1 to 9999 in UTC, which RustGIS can't read back. \
             Nothing was saved. Give it a time further inside those years, or a zone of its own (Z)",
            self.table.label()
        )
    }

    /// Why [`Self::save`] refuses a shape the server would convert, one of whose vertices has no
    /// height.
    fn height_missing(&self, what: &str) -> String {
        format!(
            "{}: {what} has a vertex without a height, which the database can't convert to EPSG:{}. Nothing was saved. \
             Give each vertex a height, or export the layer to a new table",
            self.table.label(),
            self.srid
        )
    }

    /// Why [`Self::save`] refuses to write `what`'s edited shape: the column needs heights or
    /// measures, or the stored shape has them, and the edited one lacks them. Writing it would lose
    /// them or put made-up ones (0) in their place.
    fn heights_refused(&self, what: &str) -> String {
        format!(
            "{}: {what} has an edited shape without the Z or M values (heights or measures) the table holds there, \
             so saving it would lose them or write made-up ones. Nothing was saved. Undo the shape edits to save the other changes, \
             or export the layer to a new table or file",
            self.table.label()
        )
    }
}

/// Converts a feature's geometry and heights/measures into the table's coordinate and height
/// systems for writing and exact pre-`to_held` readback comparison.
fn place_for_table<'a>(
    heights: Option<&TableHeights>,
    to_table: Option<&crate::raster::Reprojection>,
    g: &'a crate::Geometry,
    zm: Option<&'a Zm>,
) -> Option<(std::borrow::Cow<'a, crate::Geometry>, Option<std::borrow::Cow<'a, Zm>>)> {
    if let Some(both) = heights.and_then(|heights| heights.to_table(g, zm)) {
        let (g, zm) = both.ok()?;
        return Some((std::borrow::Cow::Owned(g), Some(std::borrow::Cow::Owned(zm))));
    }
    let placed = match to_table {
        Some(to) => std::borrow::Cow::Owned(to.whole_geometry(g)?),
        None => std::borrow::Cow::Borrowed(g),
    };
    // Converted vertex by vertex: its heights and measures are still one for each.
    zm.is_none_or(|zm| zm.vertices() == placed.coord_count()).then_some((placed, zm.map(std::borrow::Cow::Borrowed)))
}

/// Compact fingerprint of a row's WKB bytes so attribute-only updates can tell whether a trigger
/// altered the geometry without retaining a second copy of the geometry.
fn wkb_fingerprint(body: Option<&[u8]>) -> Option<(usize, u64)> {
    use std::hash::{Hash, Hasher};
    let body = body?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    body.hash(&mut h);
    Some((body.len(), h.finish()))
}

/// Match by name through `mapped`, including computed columns. Fields found only in the layer stay as they are.
fn stored_change(row: Feature, sent: &Feature, mapped: &[Option<usize>], assigned: Option<usize>, moved: bool) -> Option<StoredChange> {
    let (_, shape, attrs) = row.into_shape_parts();
    let shape = moved.then_some(shape);
    let mut values = Vec::new();
    for (field, value) in mapped.iter().zip(attrs) {
        let Some(i) = *field else { continue };
        let sent_value = sent.attrs.get(i).unwrap_or(&Value::Null);
        if Some(i) != assigned && !super::edits::same_value(sent_value.view(), value.view()) {
            values.push((i, value));
        }
    }
    (shape.is_some() || !values.is_empty()).then_some(StoredChange { shape, values })
}

impl StoredChange {
    fn bytes(&self) -> usize {
        let bytes = size_of::<Self>()
            .saturating_add(self.shape.as_ref().and_then(Option::as_ref).map_or(0, crate::Shape::held_bytes))
            .saturating_add(self.values.capacity().saturating_mul(size_of::<(usize, Value)>()));
        self.values.iter().fold(bytes, |n, (_, v)| match v {
            Value::Text(s) => n.saturating_add(s.capacity()),
            _ => n,
        })
    }
}

/// Where a row's version is stored, its `tableoid` and `ctid`. Every write moves it, including a
/// trigger's in the transaction that wrote the row, which leaves `xmin` as it was.
const ROW_PLACE: &str = "tableoid::text || ctid::text";

/// A [`ROW_PLACE`] as a number, which takes no allocation for each row held.
fn place_hash(place: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    place.hash(&mut h);
    h.finish()
}

/// A version no row has (`xmin` is never negative): the next save of the row is a conflict.
const NO_VERSION: i64 = -1;

/// A saved row, read back.
struct ReadBack {
    version: i64,
    /// Its [`place_hash`].
    place: u64,
    change: Option<StoredChange>,
    /// The date-times stored as the moments expected, by field.
    moments: Vec<(usize, crate::date::DateTime)>,
    /// The date fields with a value read as empty, and how many: only those, as one is held a row.
    unread: Vec<(usize, usize)>,
    lost: Lost,
    /// Whether the table keeps heights or measures the layer's shape lacks ([`Saved::zm_kept`]).
    kept: bool,
    /// Whether some of the layer's weren't stored ([`Saved::zm_left_out`]).
    left_out: bool,
}

impl ReadBack {
    /// What it takes while the save holds it, with its key.
    fn bytes(&self) -> u64 {
        size_of::<(i64, Self)>()
            .saturating_add(self.moments.capacity().saturating_mul(size_of::<(usize, crate::date::DateTime)>()))
            .saturating_add(self.unread.capacity().saturating_mul(size_of::<(usize, usize)>()))
            .saturating_add(self.change.as_ref().map_or(0, StoredChange::bytes)) as u64
    }
}

/// The keys of the rows of `finals` that `sql` (key, version, place) no longer finds as they were
/// read (written since, or gone), and those more than one row has. `None` when they couldn't all be
/// looked at (an error, or Cancel).
fn rows_moved(
    c: &mut postgres::Client,
    sql: &str,
    keys: &[i64],
    finals: &std::collections::HashMap<i64, ReadBack>,
) -> Option<(Vec<i64>, Vec<i64>)> {
    use postgres::fallible_iterator::FallibleIterator;
    // Those not found yet; found, whether as they were.
    let mut left: std::collections::HashSet<i64> = keys.iter().copied().collect();
    let (mut moved, mut twice) = (Vec::new(), std::collections::HashSet::new());
    let mut rows = c.query_raw(sql, [&keys]).ok()?;
    while let Some(r) = rows.next().ok()? {
        crate::progress::check().ok()?;
        let (id, version, place): (i64, i64, &str) = (r.try_get(0).ok()?, r.try_get(1).ok()?, r.try_get(2).ok()?);
        if !left.remove(&id) {
            twice.insert(id);
        } else if finals.get(&id).is_none_or(|was| was.version != version || was.place != place_hash(place)) {
            moved.push(id);
        }
    }
    moved.extend(left);
    moved.retain(|id| !twice.contains(id));
    Some((moved, twice.into_iter().collect()))
}

/// Even when all its segments are straight, writing the decoded shape would replace a curve
/// type. In a collection the outer type stays the same, so check the members too. Compare WKB
/// only for collections without arcs, where linearization cannot expand the point count.
fn stored_curve_type(g: &str) -> String {
    format!(
        "CASE WHEN ST_GeometryType({g}) = 'ST_GeometryCollection' THEN \
            CASE WHEN ST_HasArc({g}) THEN true ELSE ST_AsBinary({g}) <> ST_AsBinary(ST_CurveToLine({g})) END \
         ELSE COALESCE(ST_GeometryType({g}) IN \
            ('ST_CircularString','ST_CompoundCurve','ST_CurvePolygon','ST_MultiCurve','ST_MultiSurface'), false) END"
    )
}

/// ST_HasArc also finds circular strings with collinear points. Only inspect those rows,
/// one circular string at a time. Each even point is the middle of an arc. Three non-collinear
/// points describe a bend, and matching ends with a distinct middle describe a full circle.
/// A shallow arc can still have just three vertices after ST_CurveToLine.
/// Test the type before reprojection. Only circular strings need the points in the system in
/// which ST_CurveToLine runs.
fn approximated_arc_sql(native: &str, read_in: &str) -> String {
    format!(
        "CASE WHEN ST_HasArc({native}) THEN EXISTS (
            SELECT 1 FROM ST_Dump({read_in}) AS part WHERE ST_HasArc(part.geom) AND EXISTS (
                SELECT 1 FROM (
                    SELECT p.path[1] AS i, lag(p.geom) OVER pts AS a, p.geom AS b, lead(p.geom) OVER pts AS c
                    FROM ST_DumpPoints(part.geom) AS p WINDOW pts AS (ORDER BY p.path)
                ) AS triples WHERE i % 2 = 0 AND (
                    (ST_X(a) = ST_X(c) AND ST_Y(a) = ST_Y(c) AND (ST_X(a) <> ST_X(b) OR ST_Y(a) <> ST_Y(b)))
                    OR (ST_X(b)-ST_X(a))*(ST_Y(c)-ST_Y(a)) <> (ST_Y(b)-ST_Y(a))*(ST_X(c)-ST_X(a))
                )
            )
        ) ELSE false END"
    )
}

/// Count only rows the read kept, once each even when a shape has several arcs.
fn curve_note(count: usize) -> Option<crate::loss::Note> {
    let features = match count {
        0 => return None,
        1 => "feature",
        _ => "features",
    };
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::ApproximatedCurve,
        format!("{count} {features} had curves read as straight segments"),
    ))
}

/// What a row's geometry lost as it was read.
#[derive(Clone, Copy, Default)]
struct Lost {
    /// Whether it kept only some of its parts ([`wkb::decode_parts`]).
    part: bool,
    /// The straight segments in the WKB stand for a curve in the table.
    curve: bool,
    /// Whether it had an infinite height or measure, read as missing.
    infinite: bool,
}

/// A row as the table holds it when its edits are saved.
struct Stored {
    /// In the system the edits are in; without geometry when it can't be converted there.
    row: Feature,
    /// Whether the edited shape matches the row's legacy x/y-only placement (without height),
    /// computed on demand without holding a second copy of the geometry.
    as_flat: bool,
    /// Read with only some of its parts.
    part: bool,
    /// Whether it has heights, and whether it has measures.
    has: (bool, bool),
    /// Fingerprint of the pre-update WKB bytes read from the table.
    wkb: Option<(usize, u64)>,
}

/// Whether `zm` has heights, and whether it has measures.
fn has_zm(zm: Option<&Zm>) -> (bool, bool) {
    zm.map_or((false, false), |zm| (zm.z().is_some(), zm.m().is_some()))
}

/// Whether `zm` has a height, and whether it has a measure: a list with no value in it reads back as
/// none.
fn has_values(zm: Option<&Zm>) -> (bool, bool) {
    let valued = |list: Option<&[f64]>| list.is_some_and(|v| v.iter().any(|v| !v.is_nan()));
    (valued(zm.and_then(Zm::z)), valued(zm.and_then(Zm::m)))
}

/// What a table's geometry column has a place for beside x and y.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    /// Whatever each shape has.
    Any,
    /// Heights, measures, both or neither, the same in every row.
    Fixed((bool, bool)),
    /// One of the two in each row, either one: a check of three numbers a vertex alone.
    Either,
}

impl Held {
    /// Whether a row has a place for heights, and for measures, and needs them: the row's `stored`
    /// shape has the ones it says, and the one to write is `given`. `None` where it takes any.
    fn of(self, stored: (bool, bool), given: Option<&Zm>) -> Option<(bool, bool)> {
        match self {
            Held::Any => None,
            Held::Fixed(dims) => Some(dims),
            Held::Either if stored.0 != stored.1 => Some(stored),
            Held::Either => Some(if has_values(given) == (false, true) { (false, true) } else { (true, false) }),
        }
    }
}

/// Whether `zm` lacks heights or measures that are needed: a value of each its column is `declared`
/// with, as a list without one reads back as none, or, in a column of no fixed dimensions, a list of
/// each the row's `stored` shape has.
fn lacks(declared: Option<(bool, bool)>, stored: (bool, bool), zm: Option<&Zm>) -> bool {
    let ((z, m), (has_z, has_m)) = match declared {
        Some(needs) => (needs, has_values(zm)),
        None => (stored, has_zm(zm)),
    };
    (z && !has_z) || (m && !has_m)
}

/// Whether a geometry type's name (`PointZ`, `GEOMETRYM`) has heights, and whether it has measures.
fn dims_of_type(name: &str) -> (bool, bool) {
    let name = name.trim().to_ascii_uppercase();
    let without_m = name.strip_suffix('M');
    (without_m.unwrap_or(&name).ends_with('Z'), without_m.is_some())
}

/// Whether each geometry of a column declared `ty` (`geometry(PointZ,4326)`, as `format_type` names
/// it) has heights, and whether it has measures; `None` for one declared without a type
/// (`geometry`), whose rows differ.
fn declared_dims(ty: &str) -> Option<(bool, bool)> {
    let (_, inner) = ty.split_once('(')?;
    inner.split([',', ')']).next().map(dims_of_type)
}

/// What a column has a place for whose check says how many numbers a vertex has, and maybe its type.
fn checked_dims(dims: i32, ty: &str) -> Held {
    match dims {
        2 => Held::Fixed((false, false)),
        3 if dims_of_type(ty).1 => Held::Fixed((false, true)),
        // PostGIS names a type with heights without a Z, and one with measures alone with an M.
        3 if ty.trim().is_empty() || ty.trim().eq_ignore_ascii_case("geometry") => Held::Either,
        3 => Held::Fixed((true, false)),
        4 => Held::Fixed((true, true)),
        _ => Held::Any,
    }
}

fn row_extent(r: &postgres::Row, from: usize) -> Option<Extent> {
    let v: Vec<f64> = (from..from + 4).filter_map(|i| r.try_get::<_, Option<f64>>(i).ok().flatten()).collect();
    match v.as_slice() {
        [a, b, c, d] if v.iter().all(|x| x.is_finite()) => Some(Extent::new(*a, *b, *c, *d)),
        _ => None,
    }
}

/// What ends a read's own column names, `rustgis id` and `rustgis rn` ([`PostgisSource::read_sql`]),
/// so neither is one of the table's column `names`: nothing, else the first number (` 1`, ` 2`…)
/// that does. The names stay short, far within the server's 63 bytes, so it never cuts them.
fn internal_tag(names: &[String]) -> String {
    let clashes = |tag: &str| names.iter().any(|n| *n == format!("rustgis id{tag}") || *n == format!("rustgis rn{tag}"));
    // Each name clashes with at most one number: one past them all is free.
    (0..=names.len()).map(|i| if i == 0 { String::new() } else { format!(" {i}") }).find(|tag| !clashes(tag)).unwrap_or_default()
}

/// The box a read narrows its query by when the request gives it in the table's own system
/// ([`Request::own`], [`Reproject::own_box`]); `None` otherwise, for the extent to be converted.
fn own_query_box(reproject: Option<&Reproject>, req: &Request) -> Option<Extent> {
    reproject.and_then(|r| r.own_box(req))
}

impl PostgisSource {
    /// The rows matching `filter`, counted in the same statement: every one when no more than
    /// `limit` match, else an evenly spread sample of at most `limit` of them, every `step`-th
    /// row, `step` being the count over `limit` rounded up as [`stride`] gives it. Each row ends
    /// with the count. Rows are numbered as they are, and only those kept are converted (the
    /// geometry, the casts): the expressions name the table's columns, which the sample carries
    /// ([`Self::raw`]).
    fn read_sql(&self, from: &str, filter: &str, limit: usize) -> String {
        let id = self.select.first().map(String::as_str).unwrap_or("0");
        let rest: Vec<String> = self.select.iter().enumerate().skip(1).map(|(i, e)| format!("{e} AS c{i}")).collect();
        let n = "(SELECT n FROM \"rustgis n\")";
        // The sample carries the table's columns beside its own two, named so they clash with none.
        let (key, rn) = (format!("\"rustgis id{}\"", self.tag), format!("\"rustgis rn{}\"", self.tag));
        let inner: Vec<String> =
            self.raw.iter().cloned().chain([format!("{id} AS {key}"), format!("row_number() OVER () AS {rn}")]).collect();
        // The step is `stride(n, limit)`: the count over the limit rounded up, at least 1. The two
        // must agree, as `read` gives the batch's step from `stride`.
        format!(
            "WITH \"rustgis n\" AS (SELECT count(*) AS n FROM {from} WHERE {filter}) \
             SELECT {key} AS c0, {}, {n} AS c{} FROM (SELECT {} \
             FROM {from} t WHERE {filter}) s WHERE ({rn} - 1) % GREATEST(({n} + {limit} - 1) / {limit}, 1) = 0 LIMIT {limit}",
            rest.join(", "),
            self.select.len(),
            inner.join(", ")
        )
    }
}

/// The server's bytea storage is already owned by the row.
fn row_wkb(row: &postgres::Row) -> Option<&[u8]> {
    row.try_get::<_, Option<&[u8]>>(1).ok().flatten()
}

impl FeatureSource for PostgisSource {
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    fn numbers_rows(&self) -> bool {
        self.numbered
    }

    fn postgis_server_id(&self) -> Option<String> {
        self.conn.cached_server_identity()
    }

    fn postgis_rows_server(&self) -> Option<super::RowsServer> {
        Some(self.rows_server.clone())
    }

    /// The query's AND-terms that the server applies exactly ([`pg_where`]), added to every read's
    /// condition.
    fn narrowed(&self, query: &crate::query::Expr, fields: &[Field]) -> Option<Narrowed> {
        let (source, applied) = self.narrowed_by(query, fields)?;
        Some(Narrowed { source: Box::new(source), applied })
    }

    /// `ST_Extent` of the rows a read keeps (with the part of a definition query it applies),
    /// within the probe's time: a server that can't answer in time gives the error. One request,
    /// which Cancel doesn't stop.
    fn measured_extent(&self) -> Option<Result<Extent>> {
        let (filter, params) = self.condition(None);
        // Where the server converts the features to longitude/latitude, as it does to draw them,
        // the extent is of the converted features: a box converted at its edges can miss a pole
        // or a bend its features reach.
        let server = self.reproject.is_none() && self.srid != 0 && self.srid != 4326;
        let measured_geometry = if server { format!("ST_Transform({}, 4326)", self.native) } else { self.native.clone() };
        let sql = format!(
            "SELECT ST_XMin(b), ST_YMin(b), ST_XMax(b), ST_YMax(b) FROM (SELECT ST_Extent({measured_geometry}) AS b FROM {} WHERE {filter}) s WHERE b IS NOT NULL",
            self.table.sql_from()
        );
        let params = typed(&params);
        let measured = self.conn.snapshot(Some(PROBE_TIMEOUT), |t| t.query_typed_opt(sql.as_str(), &params)).and_then(|row| {
            let Some(native) = row.as_ref().and_then(|r| row_extent(r, 0)) else { return Ok(Extent::EMPTY) };
            let lonlat = match &self.reproject {
                // Converted by RustGIS: its box, converted along its edges as the table's extent is.
                Some(r) => Some(r.extent_to_lonlat(&native)).filter(|e| !e.is_empty()),
                None if server => Some(native),
                None => self.server_transform(&native, self.srid, 4326)?,
            };
            lonlat.ok_or_else(|| DataError::Format("the server can't give the features' extent in longitude/latitude".into()))
        });
        Some(measured)
    }

    fn reads_own_box(&self) -> bool {
        true
    }

    /// The table's own system when RustGIS converts it itself, else longitude/latitude, which
    /// the server gives.
    fn coord_crs(&self) -> Crs {
        self.held
    }

    /// Refuses an unbounded view before it reaches the server. The read is one plain statement,
    /// in no transaction of its own: it is read-only because the source's connection is (a reader
    /// connection sets `default_transaction_read_only`), so it is for a source opened to read,
    /// never one from `connect_writable`.
    fn read(&self, req: &Request) -> Result<Batch> {
        let limit = clamp_limit(req.limit);
        let mut out = Batch::default();
        // In the table's own system: the box the request gives there ([`Request::own`]), which
        // a feature reaching past where longitude/latitude goes meets too, else its extent
        // converted (refused when it can't be bounded).
        let native = match own_query_box(self.reproject.as_ref(), req) {
            Some(own) => Some(own),
            None => req.extent.map(|e| self.lonlat_to_native(&e)).transpose()?,
        };
        if limit == 0 {
            return Ok(out);
        }
        let (filter, params) = self.condition(native);
        let params = typed(&params);
        let from = self.table.sql_from();
        // Counted and read in one statement, which sees one snapshot, so the count is of the rows
        // read: one round trip to the server, with no transaction around it.
        let ((matched, rows), server_id) = self.conn.with_known(|c| {
            let rows = c.query_typed(self.read_sql(&from, &filter, limit).as_str(), &params)?;
            // Every read keeps the first match, so one of none is empty.
            let n = match rows.first() {
                Some(r) => r.try_get::<_, i64>(self.select.len())?,
                None => 0,
            };
            Ok((u64::try_from(n).unwrap_or(0), rows))
        })?;
        self.rows_server.note(server_id);
        let step = stride(matched, limit);
        out.matched = matched;
        let mut part_kept = 0usize;
        let mut curves = 0;
        for r in &rows {
            if let Some((feature, lost)) = self.kept(r, req, &mut out)? {
                part_kept += usize::from(lost.part);
                curves += usize::from(lost.curve);
                out.features.push(feature);
            }
        }
        out.complete = step <= 1 && (rows.len() as u64) >= out.matched;
        out.notes.extend(super::part_kept_note(part_kept));
        out.notes.extend(curve_note(curves));
        Ok(out)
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

impl PostgisSource {
    /// Every row a complete read gives (in `extent`, when given), streamed in one statement and so
    /// one snapshot, a row at a time, and handed to `sink`: in chunks as they fill, holding one row
    /// and one chunk, or row by row, each type of a collection as a row, for a whole read.
    /// A table without a key is numbered in that statement, as a complete read numbers it. Counts
    /// the rows read.
    ///
    /// The statement's timeout is lifted for the walk's own transaction, which runs only it, so a
    /// walk takes as long as its rows do; if the system refuses the watcher, the timeout
    /// ([`STATEMENT_TIMEOUT`]) stays and bounds the whole walk instead. Instead, a watcher on a thread of its own ends a walk
    /// whose server sends nothing for [`WALK_IDLE`] (150 seconds) with an error, as a MySQL
    /// read ends: a table or view the server takes longer than that to start sending, as one
    /// numbered or sorted before its first row, fails so. The watcher stops the statement with a
    /// cancel request then, once Cancel is set (also while the walk waits for a row) or when the
    /// walk fails, and sends it again about once a second until the walk is over, its rollback
    /// included, so one request lost doesn't leave the rest of the result to be read. A walk that
    /// sent one ends as cancelled or failed, and its client isn't given back, as a late request
    /// could stop its next statement. When no request could be sent, the walk's error says so: the
    /// statement then ran to its end.
    ///
    /// A connection that died without closing (a half-open socket) ends neither by Cancel nor by
    /// the wait for a row: the walk waits on its own socket, which the server no longer answers.
    /// Nor does a cancel connection the server accepts but never answers (its TLS handshake has
    /// no deadline): the walk's end waits for the watcher sending on it.
    /// While the visitor works on the last chunk, after the last row, the transaction is idle, so
    /// a server's `idle_in_transaction_session_timeout` shorter than that visit fails the walk.
    fn walk_rows(&self, extent: Option<Extent>, mut sink: super::chunk_memory::ReadRows<'_>) -> Result<Batch> {
        use postgres::fallible_iterator::FallibleIterator;
        use std::sync::atomic::AtomicU64;
        use std::sync::mpsc::RecvTimeoutError;
        /// What the walk says to its watcher.
        enum Say {
            /// The walk failed: stop its statement.
            Failed,
            /// The walk read to its end: stop watching, and answer once no request can be sent.
            Done(std::sync::mpsc::Sender<()>),
        }
        let req = Request { extent, limit: usize::MAX, own: None };
        let native = extent.map(|e| self.lonlat_to_native(&e)).transpose()?;
        let (filter, params) = self.condition(native);
        let params = typed(&params);
        let cols: Vec<String> = self.select.iter().enumerate().map(|(i, e)| format!("{e} AS c{i}")).collect();
        let sql = format!("SELECT {} FROM {} WHERE {filter}", cols.join(", "), self.table.sql_from());
        let mut out = Batch { complete: true, ..Batch::default() };
        let mut part_kept = 0usize;
        let mut curves = 0;
        let probe = crate::progress::current();
        let cancelled = || probe.as_ref().is_some_and(|p| p.cancelled());
        crate::progress::check()?;
        let (idle_for, connect) = (walk_idle(), self.conn.config.get_connect_timeout().copied().unwrap_or(CONNECT_TIMEOUT));
        // The walk's cancel token and whether its client is unencrypted, once its transaction
        // began; the cancel connection's TLS, made once.
        let token = std::sync::Mutex::new(None::<(postgres::CancelToken, bool)>);
        let tls = std::sync::OnceLock::<std::result::Result<Option<tokio_postgres_rustls::MakeRustlsConnect>, String>>::new();
        // Whether a request was tried, and whether one was sent, with why the last one failed.
        let sends = std::sync::Mutex::new((false, false, None::<String>));
        let send = |token: &postgres::CancelToken, plain: bool| {
            let made = tls.get_or_init(|| {
                if plain {
                    Ok(None)
                } else {
                    rustls_config(&self.conn.tls).map(|c| Some(tokio_postgres_rustls::MakeRustlsConnect::new(c))).map_err(|e| e.to_string())
                }
            });
            let sent = match made {
                Ok(None) => token.cancel_query(postgres::NoTls).map_err(|e| self.conn.redact(err(e)).to_string()),
                Ok(Some(c)) => token.cancel_query(c.clone()).map_err(|e| self.conn.redact(err(e)).to_string()),
                Err(e) => Err(e.clone()),
            };
            let mut s = sends.lock().unwrap_or_else(|e| e.into_inner());
            s.0 = true;
            match sent {
                Ok(()) => s.1 = true,
                Err(e) => s.2 = Some(e),
            }
        };
        // Since when, in milliseconds from `started` and one more, the walk waits on the server for
        // its next row (none when 0); and whether it waited too long.
        let started = std::time::Instant::now();
        let since = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX).saturating_add(1);
        let (waiting, idle) = (AtomicU64::new(0), AtomicBool::new(false));
        // Whether the statement failed as stopped by a cancel request (SQLSTATE 57014).
        let stopped = std::cell::Cell::new(false);
        let pg = |e: postgres::Error| {
            if e.code() == Some(&postgres::error::SqlState::QUERY_CANCELED) {
                stopped.set(true);
            }
            self.conn.redact(err(e))
        };
        let (say, listen) = std::sync::mpsc::channel::<Say>();
        let walked = std::thread::scope(|scope| {
            let (token, cancelled, send, since, waiting, idle) = (&token, &cancelled, &send, &since, &waiting, &idle);
            let watching = std::thread::Builder::new()
                .name("rustgis-postgis-cancel".into())
                .spawn_scoped(scope, move || {
                    let (mut wanted, mut next) = (false, std::time::Instant::now());
                    loop {
                        match listen.recv_timeout(Duration::from_millis(100)) {
                            Ok(Say::Failed) => wanted = true,
                            Ok(Say::Done(answer)) => {
                                let _ = answer.send(());
                                return;
                            }
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                        let from = waiting.load(Ordering::Acquire);
                        // Only while the same wait still runs: a row that came as the time was
                        // read ended it.
                        if from != 0
                            && since().saturating_sub(from) >= u64::try_from(idle_for.as_millis()).unwrap_or(u64::MAX)
                            && waiting.load(Ordering::Acquire) == from
                        {
                            idle.store(true, Ordering::Relaxed);
                        }
                        wanted = wanted || cancelled() || idle.load(Ordering::Relaxed);
                        let now = std::time::Instant::now();
                        if wanted && now >= next {
                            let held = token.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            if let Some((t, plain)) = held {
                                send(&t, plain);
                            }
                            next = now + Duration::from_secs(1);
                        }
                    }
                })
                .is_ok();
            let walked = self.conn.walk(|t, on| {
                let plain = on.plain;
                self.rows_server.note(on.server_id.map(str::to_string));
                // Without a watcher nothing ends a stalled wait, so the statement timeout stays.
                if watching {
                    t.batch_execute("SET LOCAL statement_timeout = 0").map_err(pg)?;
                }
                *token.lock().unwrap_or_else(|e| e.into_inner()) = Some((t.cancel_token(), plain));
                let read = (|| -> Result<()> {
                    waiting.store(since(), Ordering::Release);
                    let mut rows = t.query_typed_raw(sql.as_str(), params.iter().cloned()).map_err(pg)?;
                    while let Some(r) = rows.next().map_err(pg)? {
                        waiting.store(0, Ordering::Release);
                        out.matched += 1;
                        let body = row_wkb(&r);
                        let held = super::split::check_server_wkb(&sink, body)?;
                        if let Some((feature, lost)) = self.kept(&r, &req, &mut out)? {
                            curves += usize::from(lost.curve);
                            part_kept += usize::from(super::split::push(&mut sink, feature, lost.part, body, held, true)?);
                        }
                        crate::progress::step(1)?;
                        waiting.store(since(), Ordering::Release);
                    }
                    Ok(())
                })();
                waiting.store(0, Ordering::Relaxed);
                if let Err(e) = read {
                    // The watcher stops the statement, the rest of whose result the rollback
                    // would read; without one, it is asked once here.
                    if watching {
                        let _ = say.send(Say::Failed);
                    } else {
                        send(&t.cancel_token(), plain);
                    }
                    return Err(e);
                }
                // No request is sent past here; one sent before, or one the watcher may still be
                // sending (it answers within a connect timeout otherwise), means the walk was
                // cancelled.
                let (answer, answered) = std::sync::mpsc::channel();
                let unanswered = say.send(Say::Done(answer)).is_ok() && answered.recv_timeout(connect.saturating_mul(2)).is_err();
                if unanswered || sends.lock().unwrap_or_else(|e| e.into_inner()).0 {
                    return Err(DataError::Cancelled);
                }
                sink.finish()
            });
            drop(say);
            walked
        });
        let (tried, sent, why) = sends.into_inner().unwrap_or_else(|e| e.into_inner());
        let unsent = if tried && !sent {
            if let Some(split) = sink.split() {
                split.note_stop_failed();
            }
            format!(", and the server couldn't be asked to stop the statement ({}), so it ran to its end", why.unwrap_or_default())
        } else {
            String::new()
        };
        match walked {
            Ok(()) => {
                out.notes.extend(super::split::lost_note(&sink, part_kept));
                out.notes.extend(curve_note(curves));
                Ok(out)
            }
            Err(_) if idle.load(Ordering::Relaxed) => Err(DataError::Format(format!(
                "the server sent nothing for {} seconds, so the read was stopped{unsent}",
                idle_for.as_secs()
            ))),
            // Cancelled, or stopped by the cancel request the watcher sent for Cancel.
            Err(e) if matches!(e, DataError::Cancelled) || (stopped.get() && cancelled()) => {
                if unsent.is_empty() {
                    Err(DataError::Cancelled)
                } else {
                    Err(DataError::Format(format!("cancelled{unsent}")))
                }
            }
            Err(e) if !unsent.is_empty() => Err(DataError::Format(format!("{e}{unsent}"))),
            Err(e) => Err(e),
        }
    }
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
mod tests {
    use super::*;

    /// Begins the name of each table these tests create (in `public`), which the tests reading every
    /// table skip: another test may drop one as they read it.
    const SCRATCH: &str = "rustgis_scratch_";

    /// Drops the role a test made to read `table`, when there is one: its grant on the schema
    /// first, which would keep it (dropping the table takes the table's grants). Dropping the role
    /// takes the test login's membership in it too.
    fn drop_reader(table: &str) -> String {
        format!(
            "DO $$ BEGIN IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{table}_reader') THEN \
             REVOKE ALL ON SCHEMA public FROM {table}_reader; DROP ROLE {table}_reader; \
             END IF; END $$;"
        )
    }

    /// Whether `t` is one of the tables these tests create ([`SCRATCH`]).
    fn scratch(t: &Table) -> bool {
        t.schema == "public" && t.name.starts_with(SCRATCH)
    }

    /// A read given its box in the table's own system narrows the query by it, not by its
    /// longitude/latitude extent converted; one in another system, or a table in
    /// longitude/latitude, goes by the extent as before.
    #[test]
    fn a_read_in_the_tables_own_system_queries_by_its_box() {
        let utm = Crs::from_epsg(32631).unwrap();
        let own = Extent::new(440_000.0, 5_400_000.0, 470_000.0, 5_420_000.0);
        let lonlat = Some(Extent::new(2.2, 48.75, 2.5, 48.95));
        let table = Reproject::from_crs(utm, &mut crate::loss::Notes::new());
        assert_eq!(own_query_box(Some(&table), &Request { extent: lonlat, limit: 10, own: Some((utm, own)) }), Some(own));
        let swiss = Crs::from_epsg(2056).unwrap();
        assert_eq!(own_query_box(Some(&table), &Request { extent: lonlat, limit: 10, own: Some((swiss, own)) }), None);
        assert_eq!(own_query_box(Some(&table), &Request { extent: lonlat, limit: 10, own: None }), None);
        let geographic = Reproject::from_crs(Crs::LonLat, &mut crate::loss::Notes::new());
        assert_eq!(own_query_box(Some(&geographic), &Request { extent: lonlat, limit: 10, own: Some((Crs::LonLat, own)) }), None);
        assert_eq!(own_query_box(None, &Request { extent: lonlat, limit: 10, own: Some((utm, own)) }), None);
    }

    #[test]
    fn families_of_declared_types() {
        assert_eq!(family_of("MULTIPOLYGON"), Some(Family::Polygons));
        assert_eq!(family_of("POINTM"), Some(Family::Points));
        assert_eq!(family_of("COMPOUNDCURVE"), Some(Family::Lines));
        assert_eq!(family_of("MULTICURVE"), Some(Family::Lines));
        assert_eq!(family_of("CURVEPOLYGON"), Some(Family::Polygons));
        assert_eq!(family_of("GEOMETRY"), None);
        assert_eq!(family_of("GEOMETRYCOLLECTION"), None);
    }

    /// A disconnected source for geometry metadata and local query-bound validation.
    fn source(kind: &str) -> PostgisSource {
        PostgisSource {
            info: SourceInfo {
                name: "t".into(),
                format: "PostGIS",
                geometry_type: GeometryType::Polygon,
                fields: Vec::new(),
                extent: Extent::EMPTY,
                count: None,
                crs: "EPSG:4326".into(),
                indexed: false,
                notes: Default::default(),
                zm_dropped: false,
                crs_block: None,
            },
            conn: Arc::new(Conn::new(postgres::Config::new(), Tls::Disable, true, false, None)),
            table: Table {
                schema: "public".into(),
                name: "t".into(),
                column: "geom".into(),
                srid: 0,
                kind: kind.into(),
                geography: false,
                several: false,
            },
            family: None,
            srid: 0,
            raw_srid: 0,
            native: String::new(),
            key: None,
            select: Vec::new(),
            reproject: None,
            held: Crs::LonLat,
            lonlat_wkb: String::new(),
            columns: Vec::new(),
            pushed: None,
            numbered: false,
            tag: String::new(),
            raw: Vec::new(),
            rows_server: Default::default(),
        }
    }

    /// A definition query narrows a read by the terms the server compares exactly, numbered after
    /// the box's four parameters; a field the source doesn't hold at that place isn't compared.
    #[test]
    fn a_narrowed_read_adds_the_query_to_its_condition() {
        let mut src = source("POINT");
        src.info.fields = vec![Field::new("week", FieldType::Integer), Field::new("site", FieldType::Text)];
        src.columns = vec![compared("week", "int4", FieldType::Integer, true), compared("site", "varchar", FieldType::Text, true)];
        let ds = crate::Dataset::new("t", GeometryType::Point, src.info.fields.clone());
        let query = crate::query::parse("week = 49 AND site = 'North' AND week + 1 > 2", &ds).unwrap();
        let (narrowed_src, applied) = src.narrowed_by(&query, &ds.fields).unwrap();
        assert_eq!(applied, Applied::Part);
        let (sql, params) = narrowed_src.condition(Some(Extent::new(0.0, 0.0, 1.0, 1.0)));
        assert!(sql.ends_with(" AND ((\"week\" = $5::int8) AND (translate(replace(\"site\"::text, '\u{130}', 'i\u{307}'), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ\u{212A}\u{17F}', 'abcdefghijklmnopqrstuvwxyzks') COLLATE \"C\" = $6::text))"), "{sql}");
        // Each with the type its cast gives it, so the read runs without being prepared first.
        let types: Vec<Type> = params.iter().map(|(_, t)| t.clone()).collect();
        assert_eq!(types, [Type::FLOAT8, Type::FLOAT8, Type::FLOAT8, Type::FLOAT8, Type::INT8, Type::TEXT]);
        let (sql, params) = narrowed_src.condition(None);
        assert!(sql.contains("$1::int8") && sql.contains("$2::text") && params.len() == 2, "{sql}");
        // Text isn't compared on a server whose text isn't UTF-8, nor a field of another name.
        assert_eq!(compared("site", "text", FieldType::Text, false), None);
        let renamed = [Field::new("wk", FieldType::Integer), Field::new("site", FieldType::Text)];
        let query = crate::query::parse("wk = 49", &crate::Dataset::new("t", GeometryType::Point, renamed.to_vec())).unwrap();
        assert!(src.narrowed(&query, &renamed).is_none());
    }

    thread_local! {
        /// Makes [`PostgisSource::probe`]'s one statement fail ([`postgis_live_one_catalog_statement_says_what_the_separate_ones_do`]).
        pub(super) static FAIL_PROBE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// What the catalog says of a table and of a view as they open, asked in one statement
    /// ([`columns`]), is what the separate statements of its fallback say, and the count and extent
    /// the probe finds are the table's. `RUSTGIS_TEST_POSTGIS` must allow creating a table.
    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_one_catalog_statement_says_what_the_separate_ones_do() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let writer = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}catalog_{}", std::process::id());
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                // Best effort, in a drop: one left behind is dropped by the setup of the next run.
                let _ = self.0.with(|c| c.batch_execute(&format!("DROP VIEW IF EXISTS {0}_v; DROP TABLE IF EXISTS {0}", self.1)));
            }
        }
        let _dropped = Dropped(&writer, &name);
        let setup = format!(
            "DROP VIEW IF EXISTS {name}_v; DROP TABLE IF EXISTS {name}; \
             CREATE TABLE {name} (id integer PRIMARY KEY, geom geometry(Point, 4326)); \
             INSERT INTO {name} SELECT i, ST_SetSRID(ST_MakePoint(i, i), 4326) FROM generate_series(1, 50) i; \
             CREATE INDEX ON {name} USING gist (geom); ANALYZE {name}; \
             CREATE VIEW {name}_v AS SELECT * FROM {name};"
        );
        writer.with(|c| c.batch_execute(&setup)).unwrap_or_else(|e| panic!("{e}"));
        // The view twice: the second time the probe's one statement fails, and the count and
        // the measured extent are asked alone.
        for (relation, indexed, failing) in
            [(name.clone(), true, false), (format!("{name}_v"), false, false), (format!("{name}_v"), false, true)]
        {
            FAIL_PROBE.set(failing);
            let conn = connect(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
            let table = find_table(&conn, &relation).unwrap_or_else(|e| panic!("{e}"));
            let (_, catalog) = columns(&conn, &table).unwrap_or_else(|e| panic!("{relation}: {e}"));
            let src = PostgisSource::open(conn, table, None, None).unwrap_or_else(|e| panic!("{relation}: {e}"));
            if let Some(catalog) = catalog {
                assert_eq!(catalog.indexed, src.has_index(), "{relation}");
                assert_eq!(catalog.estimate, src.row_estimate(), "{relation}");
                assert_eq!(catalog.extent, src.estimated_extent(), "{relation}");
            }
            assert_eq!(src.info.indexed, indexed, "{relation}");
            assert_eq!(src.info.count, Some(50), "{relation}");
            let e = src.info.extent;
            // An estimated extent may be padded a little; a measured one is exact.
            assert!(e.min_x <= 1.0 && e.min_x > 0.0 && e.max_x >= 50.0 && e.max_x < 51.0, "{relation} failing {failing}: {e:?}");
        }
        FAIL_PROBE.set(false);
    }

    /// A view holding no more rows than the limit is read whole, its count the rows read, at the
    /// limit too; one holding a row more is an evenly spread sample, counted. The same for a box,
    /// and an empty one is complete. `RUSTGIS_TEST_POSTGIS` must allow creating a table and a role
    /// (`CREATEROLE`): a role allowed only some columns reads it too.
    #[test]
    #[ignore = "needs a live PostGIS database with table creation and CREATEROLE rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_reads_a_view_whole_up_to_its_limit() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let writer = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}limit_{}", std::process::id());
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                // Best effort, in a drop: one left behind is dropped by the setup of the next run.
                let _ = self.0.with(|c| c.batch_execute(&format!("DROP TABLE IF EXISTS {}; {}", self.1, drop_reader(self.1))));
            }
        }
        let _dropped = Dropped(&writer, &name);
        let setup = format!(
            "DROP TABLE IF EXISTS {name}; \
             CREATE TABLE {name} (id integer PRIMARY KEY, geom geometry(Point, 4326), \"rustgis id\" text, \"rustgis rn\" integer, hidden bytea); \
             INSERT INTO {name} SELECT i, ST_SetSRID(ST_MakePoint(i, i), 4326), 'row ' || i, -i FROM generate_series(1, 50) i; \
             {} CREATE ROLE {name}_reader NOLOGIN; GRANT {name}_reader TO CURRENT_USER; GRANT USAGE ON SCHEMA public TO {name}_reader; \
             GRANT SELECT (id, geom, \"rustgis id\", \"rustgis rn\") ON {name} TO {name}_reader;",
            drop_reader(&name)
        );
        writer.with(|c| c.batch_execute(&setup)).unwrap_or_else(|e| panic!("{e}"));
        let conn = connect(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let table = find_table(&conn, &name).unwrap_or_else(|e| panic!("{e}"));
        let src = PostgisSource::open(conn, table, None, None).unwrap_or_else(|e| panic!("{e}"));
        let ten = Some(Extent::new(0.5, 0.5, 10.5, 10.5));
        for (extent, limit, features, matched, complete) in [
            (None, 51, 50, 50, true),
            (None, 50, 50, 50, true),
            (None, 49, 25, 50, false),
            (None, 1, 1, 50, false),
            (ten, 10, 10, 10, true),
            (ten, 9, 5, 10, false),
            (Some(Extent::new(60.0, 60.0, 70.0, 70.0)), 10, 0, 0, true),
        ] {
            let read = src.read(&Request { extent, limit, own: None }).unwrap_or_else(|e| panic!("{e}"));
            let got = (read.features.len(), read.matched, read.complete);
            assert_eq!(got, (features, matched, complete), "{extent:?}, limit {limit}");
        }
        // Columns named as the read names its own are read as the table holds them.
        let read = src.read(&Request { extent: None, limit: 50, own: None }).unwrap_or_else(|e| panic!("{e}"));
        let first = read.features.iter().find(|f| f.id == 1).unwrap_or_else(|| panic!("no row 1"));
        let field = |name: &str| src.info.fields.iter().position(|f| f.name == name).unwrap_or_else(|| panic!("no {name}"));
        assert_eq!(first.attrs.get(field("rustgis id")), Some(&Value::Text("row 1".into())));
        assert_eq!(first.attrs.get(field("rustgis rn")), Some(&Value::Int(-1)));
        // A read takes only the columns it reads: one allowed only those reads, as a sample too.
        let (filter, params) = src.condition(None);
        let read_as_reader = |limit| {
            src.conn.with(|c| {
                c.batch_execute(&format!("SET ROLE {name}_reader"))?;
                let rows = c.query_typed(src.read_sql(&src.table.sql_from(), &filter, limit).as_str(), &typed(&params));
                c.batch_execute("RESET ROLE")?;
                Ok(rows?.len())
            })
        };
        assert_eq!(read_as_reader(50).unwrap_or_else(|e| panic!("{e}")), 50);
        assert_eq!(read_as_reader(10).unwrap_or_else(|e| panic!("{e}")), 10);
        // The role goes with the table, its grant on the schema too.
        let left = writer
            .with(|c| {
                c.batch_execute(&format!("DROP TABLE {name}; {}", drop_reader(&name)))?;
                c.query_one("SELECT count(*) FROM pg_roles WHERE rolname = $1", &[&format!("{name}_reader")])?.try_get::<_, i64>(0)
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(left, 0);
    }

    /// A read's own column names clash with none of the table's.
    #[test]
    fn a_read_names_its_columns_apart_from_the_tables() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(internal_tag(&names(&["id", "geom"])), "");
        assert_eq!(internal_tag(&names(&["rustgis rn"])), " 1");
        assert_eq!(internal_tag(&names(&["rustgis id", "rustgis rn 1", "rustgis id 2"])), " 3");
        // However many columns take the names, the read's stay short (the server cuts past 63 bytes).
        let many: Vec<String> = (0..60).map(|i| if i == 0 { "rustgis id".to_string() } else { format!("rustgis id {i}") }).collect();
        let tag = internal_tag(&many);
        assert_eq!(tag, " 60");
        assert!(format!("rustgis id{tag}").len() <= 63);
    }

    /// A walk of a table or a view without a key hands on every row a complete read gives, with
    /// the same ids, in chunks within its budget; by area, those in the area; and loads the
    /// table whole. Cancelled, it stops, also partway through a large result and while it waits
    /// on the server before its first row, and the connection reads on.
    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_walks_a_table_in_chunks() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let writer = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}walk_{}", std::process::id());
        let setup = format!(
            "DROP VIEW IF EXISTS {name}_v; DROP TABLE IF EXISTS {name}, {name}_big; \
             CREATE TABLE {name} (id integer PRIMARY KEY, label text, geom geometry(Point, 4326)); \
             INSERT INTO {name} SELECT i, repeat('x', i % 50), ST_SetSRID(ST_MakePoint(i % 100, i / 100), 4326) \
             FROM generate_series(1, 5000) i; \
             CREATE VIEW {name}_v AS SELECT label, geom FROM {name}; \
             CREATE TABLE {name}_big (id integer PRIMARY KEY, geom geometry(Point, 4326)); \
             INSERT INTO {name}_big SELECT i, ST_SetSRID(ST_MakePoint(i % 360 - 180, (i / 360) % 180 - 90), 4326) \
             FROM generate_series(1, 500000) i;"
        );
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                // A failed drop leaves a table behind, which the next run drops first.
                let _ = self.0.with(|c| c.batch_execute(&format!("DROP VIEW IF EXISTS {0}_v; DROP TABLE IF EXISTS {0}, {0}_big", self.1)));
            }
        }
        let _dropped = Dropped(&writer, &name);
        writer.with(|c| c.batch_execute(&setup)).unwrap_or_else(|e| panic!("{e}"));
        let conn = connect(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        for relation in [name.clone(), format!("{name}_v")] {
            let table = find_table(&conn, &relation).unwrap_or_else(|e| panic!("{e}"));
            let src = PostgisSource::open(conn.clone(), table, None, None).unwrap_or_else(|e| panic!("{e}"));
            let mut whole: Vec<u64> = src.read(&Request::all()).unwrap_or_else(|e| panic!("{e}")).features.iter().map(|f| f.id).collect();
            whole.sort_unstable();
            assert_eq!(whole.len(), 5000, "{relation}");
            let (mut ids, mut chunks) = (Vec::new(), 0);
            let batch = src
                .visit_chunks(None, 64 * 1024, &mut |chunk| {
                    chunks += 1;
                    ids.extend(chunk.iter().map(|f| f.id));
                    Ok(())
                })
                .unwrap_or_else(|e| panic!("{e}"));
            assert!(chunks > 1, "{relation}: {chunks} chunks");
            assert_eq!((batch.matched, batch.skipped, batch.complete), (5000, 0, true), "{relation}");
            ids.sort_unstable();
            assert_eq!(ids, whole, "{relation}");
            // Rows 1–2,499 lie below y = 25.
            let mut below = 0;
            src.visit_chunks(Some(Extent::new(-0.5, -0.5, 99.5, 24.5)), 64 * 1024, &mut |chunk| {
                below += chunk.len();
                Ok(())
            })
            .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(below, 2499, "{relation}");
            let (ds, _) = crate::source::materialize(&src).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(ds.features.len(), 5000, "{relation}");
            // Cancelled partway, it stops, and the connection reads on.
            let cancelled = {
                let _progress = crate::progress::install(Some(crate::progress::tests::Counted::cancelling_after(1000)));
                src.visit_chunks(None, 64 * 1024, &mut |_| Ok(()))
            };
            assert!(matches!(cancelled, Err(DataError::Cancelled)), "{relation}: {cancelled:?}");
            assert_eq!(src.read(&Request::all()).unwrap_or_else(|e| panic!("{e}")).features.len(), 5000, "{relation}");
        }

        // A connection that saves has one client in its pool: its walk has another, and it reads
        // beside the walk. Check non-blockingly first so a fallback to the sole pooled client
        // fails instead of deadlocking inside the callback.
        let src = find_table(&writer, &name).unwrap_or_else(|e| panic!("{e}"));
        let src = PostgisSource::open(writer.clone(), src, None, None).unwrap_or_else(|e| panic!("{e}"));
        src.visit_chunks(None, 64 * 1024, &mut |_| {
            assert_eq!(writer.clients.out(), 0, "walk fell back to the pool's sole client");
            writer.with(|c| c.batch_execute("SELECT 1"))
        })
        .unwrap_or_else(|e| panic!("{e}"));

        // Walked whole, then cancelled after its first rows, which stops the walk there and the
        // statement on the server.
        let big = find_table(&conn, &format!("{name}_big")).unwrap_or_else(|e| panic!("{e}"));
        let big = PostgisSource::open(conn.clone(), big, None, None).unwrap_or_else(|e| panic!("{e}"));
        let started = std::time::Instant::now();
        let mut rows = 0;
        let walked = {
            let _progress = crate::progress::install(Some(Arc::new(crate::progress::tests::Counted::default())));
            big.visit_chunks(None, 1 << 20, &mut |chunk| {
                rows += chunk.len();
                Ok(())
            })
        };
        let took = started.elapsed();
        assert_eq!((walked.map(|b| b.matched).unwrap_or_else(|e| panic!("{e}")), rows), (500_000, 500_000));
        let (probe, started, mut handed) = (crate::progress::tests::Counted::cancelling_after(1000), std::time::Instant::now(), 0);
        let cancelled = {
            let _progress = crate::progress::install(Some(probe.clone()));
            big.visit_chunks(None, 1 << 20, &mut |chunk| {
                handed += chunk.len();
                Ok(())
            })
        };
        let stopped = started.elapsed();
        assert!(matches!(cancelled, Err(DataError::Cancelled)), "{cancelled:?}");
        let read = probe.done.load(std::sync::atomic::Ordering::Relaxed);
        assert!(read <= 1001 && handed <= 1001, "read {read} rows, handed on {handed}");
        // How soon the server stopped sending the rest: timed, which a busy machine varies.
        eprintln!("cancelled in {stopped:?}, whole in {took:?}");

        // Waiting on a lock another session holds, before its first row and without a statement
        // timeout, a walk stops once cancelled: the cancel request reaches the server.
        let table = find_table(&conn, &name).unwrap_or_else(|e| panic!("{e}"));
        let src = PostgisSource::open(conn.clone(), table, None, None).unwrap_or_else(|e| panic!("{e}"));
        let started = std::time::Instant::now();
        let waited = writer.with(|c| {
            let mut held = c.transaction()?;
            // Should the cancel fail, the lock goes after 30 s, and the time below fails the test.
            held.batch_execute(&format!(
                "SET LOCAL idle_in_transaction_session_timeout = '30s'; LOCK TABLE {name} IN ACCESS EXCLUSIVE MODE"
            ))?;
            let probe = Arc::new(crate::progress::tests::Counted::default());
            let waited = std::thread::scope(|s| {
                let cancel = probe.clone();
                s.spawn(move || {
                    // The walk is waiting on the lock by the time Cancel is set.
                    std::thread::sleep(std::time::Duration::from_secs(1)); // test-wait: Cancel must come while the walk waits on the lock
                    cancel.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                });
                let _progress = crate::progress::install(Some(probe.clone()));
                src.visit_chunks(None, 64 * 1024, &mut |_| Ok(()))
            });
            held.rollback()?;
            Ok(waited)
        });
        let waited = waited.unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(waited, Err(DataError::Cancelled)), "{waited:?}");
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "cancelled in {:?}", started.elapsed());
        assert_eq!(src.read(&Request::all()).unwrap_or_else(|e| panic!("{e}")).features.len(), 5000);

        // So waiting, with nothing to cancel it, a walk fails once the server has sent nothing for
        // its wait (here 2 s rather than 150).
        WALK_IDLE_TEST.store(2000, std::sync::atomic::Ordering::Relaxed);
        let started = std::time::Instant::now();
        let waited = writer.with(|c| {
            let mut held = c.transaction()?;
            held.batch_execute(&format!(
                "SET LOCAL idle_in_transaction_session_timeout = '30s'; LOCK TABLE {name} IN ACCESS EXCLUSIVE MODE"
            ))?;
            let waited = src.visit_chunks(None, 64 * 1024, &mut |_| Ok(()));
            held.rollback()?;
            Ok(waited)
        });
        WALK_IDLE_TEST.store(0, std::sync::atomic::Ordering::Relaxed);
        let waited = waited.unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(&waited, Err(DataError::Format(m)) if m.contains("sent nothing for 2 seconds")), "{waited:?}");
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "stopped in {:?}", started.elapsed());
        assert_eq!(src.read(&Request::all()).unwrap_or_else(|e| panic!("{e}")).features.len(), 5000);
    }

    /// A definition query sent to a live server keeps the rows the expression keeps, no more and no
    /// fewer, for each kind of term sent: nulls, NaN, letters that fold past ASCII, LIKE's
    /// wildcards and a backslash. `RUSTGIS_TEST_POSTGIS` must allow creating a table.
    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_definition_query() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let writer = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}where_{}", std::process::id());
        let setup = format!(
            "DROP TABLE IF EXISTS {name}; \
             CREATE TABLE {name} (id integer PRIMARY KEY, week int4, big int8, area numeric, depth float4, site varchar(40), code char(6), geom geometry(Point, 4326)); \
             INSERT INTO {name} VALUES \
             (1, 49, 9007199254740993, 1.5, 0.25, 'North', 'a', 'SRID=4326;POINT(1 1)'), \
             (2, 49, NULL, 'NaN', 'NaN', 'NORTH', 'B', 'SRID=4326;POINT(2 2)'), \
             (3, 50, -1, NULL, NULL, 'Mine \u{212A}ilo', NULL, 'SRID=4326;POINT(3 3)'), \
             (4, NULL, 0, 2, 1e30, '\u{130}stanbul', 'c_d', 'SRID=4326;POINT(4 4)'), \
             (5, 7, 5, -3.5, -2, 'MÜNCHEN', 'x\\y', 'SRID=4326;POINT(5 5)'), \
             (6, 49, 6, 0, 0, 'mine kilo', '', 'SRID=4326;POINT(6 6)'), \
             (7, 1, 7, 2.5, 3, NULL, 'CD', 'SRID=4326;POINT(7 7)'), \
             (8, 2, 8, 'Infinity', '-Infinity', 'ſouth', 'abc', 'SRID=4326;POINT(8 8)');"
        );
        // Dropped however the test ends.
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                let _ = self.0.with(|c| c.batch_execute(&format!("DROP TABLE IF EXISTS {}", self.1)));
            }
        }
        let _dropped = Dropped(&writer, &name);
        writer.with(|c| c.batch_execute(&setup)).unwrap_or_else(|e| panic!("{e}"));
        let conn = connect(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let table = find_table(&conn, &name).unwrap_or_else(|e| panic!("{e}"));
        let src = PostgisSource::open(conn, table, None, None).unwrap_or_else(|e| panic!("{e}"));
        let mut ds = crate::Dataset::new(name.clone(), src.info().geometry_type, src.info().fields.clone());
        let whole = src.read(&Request::all()).unwrap_or_else(|e| panic!("{e}"));
        ds.features = whole.features.into();
        for text in [
            "week = 49",
            "week <> 49",
            "NOT (week = 49)",
            "week IS NULL OR week > 7",
            "week IN (49, NULL, 1)",
            "week NOT IN (49, NULL)",
            "week BETWEEN 2 AND 49",
            "week NOT BETWEEN 2 AND 49",
            "big = 9007199254740993",
            "big < 5.0",
            "area > 1",
            "area >= 0",
            "NOT (area > 1)",
            "area <> 2",
            "depth > 0.2",
            "depth < 2",
            "depth > -5",
            "depth <= -5",
            "area BETWEEN -1 AND 2",
            "site = 'north'",
            "site <> 'NORTH'",
            "NOT (site = 'North')",
            "site = 'mine kilo'",
            "site LIKE 'mine k%'",
            "site LIKE 'i%'",
            "site LIKE '__stanbul'",
            "site LIKE 'south'",
            "site NOT LIKE '%n%'",
            "site IN ('NORTH', 'south')",
            "area IN (1e308)",
            "depth NOT IN (-1e308, 3)",
            "code LIKE 'c_d'",
            "code LIKE 'x\\y'",
            "code = ''",
            "code IS NULL",
            "site = 'north' AND week = 49 AND area IS NOT NULL",
        ] {
            let expr = crate::query::parse(text, &ds).unwrap_or_else(|e| panic!("{text}: {e}"));
            let (narrowed, applied) = src.narrowed_by(&expr, &ds.fields).unwrap_or_else(|| panic!("{text}: not sent"));
            // A LIKE isn't counted as exact (the expression may give up on one).
            let like = if text.contains("LIKE") { Applied::Rechecked } else { Applied::Exactly };
            assert_eq!(applied, like, "{text}");
            let read = narrowed.read(&Request::all()).unwrap_or_else(|e| panic!("{text}: {e}"));
            let mut server: Vec<u64> = read.features.iter().map(|f| f.id).collect();
            server.sort_unstable();
            let local: Vec<u64> = (0..ds.features.len())
                .filter(|&r| crate::query::eval(&expr, &ds, r))
                .filter_map(|r| ds.features.row(r).map(|f| f.id()))
                .collect();
            assert_eq!(server, local, "{text}");
            assert_eq!(read.matched, local.len() as u64, "{text}");
        }
        // A part sent: the server keeps the rows of the terms it can compare.
        let expr = crate::query::parse("week = 49 AND upper(site) = 'NORTH'", &ds).unwrap();
        let (narrowed, applied) = src.narrowed_by(&expr, &ds.fields).unwrap();
        assert_eq!(applied, Applied::Part);
        assert_eq!(narrowed.read(&Request::all()).unwrap().matched, 3);
        // The server's extent of the rows a narrowed read keeps (#4301): weeks 49 at 1, 2 and 6.
        let expr = crate::query::parse("week = 49", &ds).unwrap();
        let (narrowed, _) = src.narrowed_by(&expr, &ds.fields).unwrap();
        let e = narrowed.measured_extent().unwrap().unwrap_or_else(|e| panic!("{e}"));
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(near(e.min_x, 1.0) && near(e.min_y, 1.0) && near(e.max_x, 6.0) && near(e.max_y, 6.0), "{e:?}");
    }

    #[test]
    fn refused_database_view_does_not_reach_the_connection() {
        let mut source = source("POINT");
        source.reproject = Some(Reproject::from_crs(Crs::from_epsg(32617).unwrap(), &mut crate::loss::Notes::new()));
        for limit in [0, 10] {
            let req = Request { extent: Some(Extent::new(-120.0, -30.0, 10.0, 30.0)), limit, own: None };
            let error = source.read(&req).unwrap_err().to_string();
            assert!(error.contains("can't be bounded in the database"), "{error}");
        }
        let clean = Request { extent: Some(Extent::new(-84.0, 30.0, -78.0, 40.0)), limit: 0, own: None };
        assert!(source.read(&clean).unwrap().features.is_empty());
        assert!(source.read(&Request { extent: None, limit: 0, own: None }).is_ok());
    }

    /// A table in a system RustGIS converts itself is written as the layer holds it, in that
    /// system; a layer held in longitude/latitude (saved by an older release) is converted by the
    /// server as before; edits in another system are converted to the table's as they are
    /// written, and refused when one can't be converted or has a coordinate that isn't a number.
    #[test]
    fn edits_are_written_in_the_system_the_layer_holds_them_in() {
        let mut held = source("GEOMETRY");
        let lv95 = Crs::from_epsg(2056).unwrap();
        (held.srid, held.raw_srid, held.held) = (2056, 2056, lv95);
        held.table.srid = 2056;
        assert_eq!(held.geometry_in(1, true), "ST_SetSRID(ST_GeomFromWKB($1::bytea), 2056)");
        assert_eq!(held.geometry_in(1, false), "ST_Transform(ST_SetSRID(ST_GeomFromWKB($1::bytea), 4326), 2056)");
        assert_eq!(held.coord_crs(), lv95);
        // A system RustGIS leaves to the server: longitude/latitude both ways, as before.
        let mut server = source("GEOMETRY");
        (server.srid, server.raw_srid) = (2056, 2056);
        server.table.srid = 2056;
        assert_eq!(server.geometry_in(1, true), "ST_Transform(ST_SetSRID(ST_GeomFromWKB($1::bytea), 4326), 2056)");
        assert_eq!(server.coord_crs(), Crs::LonLat);
        // Checked before anything is written: in another system, each geometry converted to the
        // table's, a new feature named by its place, not its id; in the table's own, a coordinate
        // that isn't a number refused.
        let point = |x, y| Some(crate::Geometry::Point(rustgis_geom::Coord::new(x, y)));
        let far = Edits { inserts: vec![Feature::new(7, point(1e20, 1e20), Vec::new())], ..Edits::default() };
        let e = held.save(&far, &[], Crs::from_epsg(32632).unwrap()).unwrap_err().to_string();
        assert!(e.starts_with("new feature 1:") && e.contains("EPSG:2056"), "{e}");
        // A coordinate that isn't a number, in the table's system or another (where an infinite
        // one could convert to a pole), refused before converting.
        let bad = Edits { inserts: vec![Feature::new(7, point(0.0, f64::INFINITY), Vec::new())], ..Edits::default() };
        for crs in [lv95, Crs::WebMercator, Crs::LonLat] {
            let e = held.save(&bad, &[], crs).unwrap_err().to_string();
            assert!(e.starts_with("new feature 1:") && e.contains("isn't a number"), "{crs:?}: {e}");
        }
    }

    #[test]
    fn unconstrained_geometry_keeps_its_parts() {
        // A typed column takes one part as its type; an unconstrained one keeps the geometry as it is.
        assert!(source("POLYGON").geometry_in(1, true).contains("ST_NumGeometries"));
        assert!(!source("GEOMETRY").geometry_in(1, true).contains("ST_NumGeometries"));
    }

    #[test]
    fn other_srid_filter_keeps_the_layer_family_and_clean_counts_are_silent() {
        let mut src = source("GEOMETRY");
        src.raw_srid = 4326;
        src.srid = 4326;
        src.family = Some(Family::Points);
        assert!(src.any_srid());
        assert_eq!(
            src.filter_srid(false, "<>"),
            "\"geom\" IS NOT NULL AND NOT ST_IsEmpty(\"geom\") AND ST_SRID(\"geom\") <> 4326 AND ST_Dimension(\"geom\") IN (0)"
        );
        assert!(src.other_srid_note(Some(0)).is_none());
        let loss = src.other_srid_note(Some(3)).unwrap();
        assert_eq!(loss.loss, Some(crate::loss::LossCode::DroppedFeature));
        assert!(loss.text.contains("3 rows in one other than EPSG:4326"), "{}", loss.text);
        src.table.srid = 4326;
        assert!(!src.any_srid() && src.other_srid_note(Some(3)).is_none());
    }

    /// Both ordinary live opening and editable loading count rows excluded by another row-level
    /// SRID, while an unconstrained column whose rows share one SRID says nothing.
    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_other_srids_are_counted_and_clean_tables_are_silent() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let conn = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}srid_{}", std::process::id());
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                let _ = self.0.with(|c| c.batch_execute(&format!("DROP TABLE IF EXISTS {0}_mixed, {0}_clean", self.1)));
            }
        }
        let _dropped = Dropped(&conn, &name);
        conn.with(|c| {
            c.batch_execute(&format!(
                "DROP TABLE IF EXISTS {name}_mixed, {name}_clean; \
                 CREATE TABLE {name}_mixed (id integer PRIMARY KEY, geom geometry); \
                 INSERT INTO {name}_mixed VALUES (1, ST_SetSRID(ST_Point(1, 2), 4326)), (2, ST_SetSRID(ST_Point(3, 4), 3857)); \
                 CREATE TABLE {name}_clean (id integer PRIMARY KEY, geom geometry); \
                 INSERT INTO {name}_clean VALUES (1, ST_SetSRID(ST_Point(1, 2), 4326)), (2, ST_SetSRID(ST_Point(3, 4), 4326));"
            ))
        })
        .unwrap_or_else(|e| panic!("{e}"));
        let open = |suffix: &str| {
            let table = find_table(&conn, &format!("{name}_{suffix}")).unwrap_or_else(|e| panic!("{e}"));
            PostgisSource::open(conn.clone(), table, Some(Family::Points), None).unwrap_or_else(|e| panic!("{e}"))
        };
        let mixed = open("mixed");
        let losses: Vec<_> = mixed.info().notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedFeature)).collect();
        assert_eq!(losses.len(), 1, "{:?}", mixed.info().notes);
        assert!(losses[0].contains("1 row was left out") && losses[0].contains("EPSG:"), "{}", losses[0].text);
        let editable = mixed.read_editable(None, 10).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((editable.features.len(), editable.other_srid), (1, Some(1)));
        assert_eq!(mixed.other_srid_note(editable.other_srid).and_then(|n| n.loss), Some(crate::loss::LossCode::DroppedFeature));

        let clean = open("clean");
        assert!(!clean.info().notes.iter().any(|n| n.contains("doesn't fix a coordinate system")), "{:?}", clean.info().notes);
        assert_eq!(clean.read_editable(None, 10).map(|e| e.other_srid).ok(), Some(Some(0)));
    }

    #[test]
    fn table_names() {
        let t = |schema: &str, several| Table {
            schema: schema.into(),
            name: "Roads".into(),
            column: "geom".into(),
            srid: 4326,
            kind: "LINESTRING".into(),
            geography: false,
            several,
        };
        assert_eq!(t("public", false).label(), "Roads");
        assert_eq!(t("osm", false).label(), "osm.Roads");
        assert_eq!(t("osm", true).label(), "osm.Roads:geom");
        assert!(t("osm", false).is_named("roads"));
        assert!(t("osm", false).is_named("OSM.roads"));
        assert!(t("osm", true).is_named("osm.roads:GEOM"));
        assert!(!t("osm", true).is_named("osm.roads:other"));
        assert!(!t("osm", false).is_named("other.roads"));
        assert_eq!(ident("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn connection_strings_take_libpq_defaults_and_modes() {
        let (c, tls) = config("host=db.example port=6543 dbname=gis user=me sslmode=verify-full").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(tls, Tls::Verified(None));
        assert_eq!(c.get_ports(), &[6543]);
        assert_eq!(c.get_dbname(), Some("gis"));
        assert_eq!(c.get_user(), Some("me"));
        let (_, tls) = config("host=h dbname=g sslmode=disable").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(tls, Tls::Disable);
        let (c, tls) = config("postgresql://me@h:5433/gis?sslmode=verify-ca&sslrootcert=/x%20y").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(tls, Tls::Verified(Some("/x y".into())));
        let (_, tls) = config("host=h sslmode=verify-full sslrootcert=system").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(tls, Tls::Verified(None));
        // A private authority's file that isn't there fails, rather than falling back.
        let (_, tls) = config("host=h sslmode=verify-full sslrootcert=/nonexistent.pem").unwrap_or_else(|e| panic!("{e}"));
        assert!(rustls_config(&tls).is_err());
        assert_eq!(c.get_ports(), &[5433]);
        assert_eq!(c.get_dbname(), Some("gis"));
        assert!(config("host=h sslmode=bogus").is_err());
        assert!(config("host=h port=x").is_err());
        let (c, _) = config("host=a,b port=,6000").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(c.get_ports(), &[5432, 6000]);
        // A user is always set (libpq's default is the login name).
        let (c, _) = config("host=h").unwrap_or_else(|e| panic!("{e}"));
        assert!(c.get_user().is_some());
        assert!(c.get_connect_timeout().is_some());
        // As libpq, a timeout of zero or less is no limit of its own: the default applies.
        for t in ["0", "-5"] {
            let (c, _) = config(&format!("host=h connect_timeout={t}")).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(c.get_connect_timeout(), Some(&CONNECT_TIMEOUT));
        }
        let (c, _) = config("host=h connect_timeout=30").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(c.get_connect_timeout(), Some(&Duration::from_secs(30)));
    }

    #[test]
    fn tls_notes_and_ca_certificates() {
        use postgres::tls::{MakeTlsConnect, TlsConnect};
        use std::sync::atomic::{AtomicBool, Ordering};

        struct DummyStream;
        impl tokio::io::AsyncRead for DummyStream {
            fn poll_read(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                _: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }
        impl tokio::io::AsyncWrite for DummyStream {
            fn poll_write(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                buf: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                std::task::Poll::Ready(Ok(buf.len()))
            }
            fn poll_flush(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
            fn poll_shutdown(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }
        impl postgres::tls::TlsStream for DummyStream {
            fn channel_binding(&self) -> postgres::tls::ChannelBinding {
                postgres::tls::ChannelBinding::none()
            }
        }

        #[derive(Clone, Copy)]
        struct FakeTls(bool);
        impl MakeTlsConnect<()> for FakeTls {
            type Stream = DummyStream;
            type TlsConnect = FakeTls;
            type Error = std::io::Error;
            fn make_tls_connect(&mut self, _: &str) -> std::io::Result<FakeTls> {
                Ok(*self)
            }
        }
        impl TlsConnect<()> for FakeTls {
            type Stream = DummyStream;
            type Error = std::io::Error;
            type Future = std::future::Ready<std::io::Result<DummyStream>>;
            fn connect(self, _: ()) -> Self::Future {
                std::future::ready(if self.0 { Ok(DummyStream) } else { Err(std::io::Error::other("tls failed")) })
            }
        }

        assert_eq!(tls_note(&Tls::Disable, true), Some("the connection isn't encrypted (sslmode=disable)"));
        assert_eq!(
            tls_note(&Tls::Unverified, true),
            Some("the connection isn't encrypted: the server offers no TLS (sslmode=require refuses such a server)")
        );
        assert_eq!(tls_note(&Tls::Unverified, false), Some("the server's certificate isn't checked (sslmode=verify-full checks it)"));
        assert_eq!(tls_note(&Tls::Verified(None), false), None);

        // `TrackTls` records per-socket handshake completion and resets on each `make_tls_connect`
        // so a prior host's TLS handshake doesn't mask a subsequent host's cleartext fallback.
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let handshake = Arc::new(AtomicBool::new(false));
        let mut tracked = TrackTls { inner: FakeTls(true), handshake: handshake.clone() };
        let c1 = MakeTlsConnect::<()>::make_tls_connect(&mut tracked, "a.example").unwrap();
        assert!(!handshake.load(Ordering::Relaxed));
        assert!(rt.block_on(c1.connect(())).is_ok());
        assert!(handshake.load(Ordering::Relaxed));

        // Second host: `make_tls_connect` resets immediately even if `connect` is never called
        // (`sslmode=prefer` server replying `'N'`), and stays false when `connect` fails.
        let _unused = MakeTlsConnect::<()>::make_tls_connect(&mut tracked, "b.example").unwrap();
        assert!(!handshake.load(Ordering::Relaxed));
        tracked.inner = FakeTls(false);
        let c2 = MakeTlsConnect::<()>::make_tls_connect(&mut tracked, "c.example").unwrap();
        assert!(rt.block_on(c2.connect(())).is_err());
        assert!(!handshake.load(Ordering::Relaxed));

        // Pre-handshake reconnect upgrades encrypted `sslmode=prefer` to `Require`, and closed
        // `Conn` entries in `Live` don't block a fresh connection or linger in the pool.
        let (base_cfg, _) = config("host=db.example dbname=gis user=me sslmode=prefer").unwrap();
        assert_eq!(base_cfg.get_ssl_mode(), postgres::config::SslMode::Prefer);
        let dropped_tls = Arc::new(Conn::new(base_cfg.clone(), Tls::Unverified, false, false, None));
        assert!(!dropped_tls.has_open_client());
        assert_eq!(dropped_tls.reconnect_cfg().get_ssl_mode(), postgres::config::SslMode::Require);
        let dropped_plain = Arc::new(Conn::new(base_cfg, Tls::Unverified, true, false, None));
        assert_eq!(dropped_plain.reconnect_cfg().get_ssl_mode(), postgres::config::SslMode::Prefer);

        let dsn = "host=db.example dbname=gis user=me";
        let pw = LiveAuth::Shared(None);
        let mut pool: Vec<Live> = vec![(dsn.to_string(), pw.clone(), false, Arc::downgrade(&dropped_tls))];
        assert!(find_live(&mut pool, dsn, &pw, false).is_none());
        let replaced = finish_live(&mut pool, dsn, pw.clone(), false, dropped_plain.clone());
        assert!(Arc::ptr_eq(&replaced, &dropped_plain));
        assert_eq!(pool.len(), 1);
        assert!(Arc::ptr_eq(&pool[0].3.upgrade().unwrap(), &dropped_plain));

        // `find_live` never blocks on a `Conn`'s pool lock while another thread holds it:
        // a blocking lock inside `has_open_client` would deadlock before `done.wait()`.
        let ready = std::sync::Barrier::new(2);
        let done = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            s.spawn(|| {
                let _held = dropped_plain.clients.lock();
                ready.wait();
                done.wait();
            });
            ready.wait();
            assert!(dropped_plain.has_open_client());
            let found = find_live(&mut pool, dsn, &pw, false).expect("busy connection treated as open");
            assert!(Arc::ptr_eq(&found, &dropped_plain));
            assert!(find_live(&mut pool, "host=other.example dbname=gis user=me", &pw, false).is_none());
            done.wait();
        });

        // Custom CA loader: accepts valid PEM <= 1 MiB, rejects folders, oversized files and
        // invalid files without echoing their contents.
        let dir = tempfile::tempdir().unwrap();
        let (_, pem) = super::super::tests::synthetic_ca_cert();
        let good = dir.path().join("ca.pem");
        std::fs::write(&good, &pem).unwrap();
        assert!(rustls_config(&Tls::Verified(Some(good))).is_ok());

        assert!(rustls_config(&Tls::Verified(Some(dir.path().to_path_buf()))).is_err());

        let huge = dir.path().join("huge.pem");
        std::fs::write(&huge, vec![b'A'; (super::super::MAX_CA_BYTES as usize) + 1]).unwrap();
        let err = rustls_config(&Tls::Verified(Some(huge))).unwrap_err().to_string();
        assert!(err.contains("larger than 1 MB"), "{err}");

        let marker = concat!("SENTINEL_CA_", "LINE_8472");
        for (name, body) in [
            ("plain.pem", format!("{marker}\nnot a certificate\n")),
            ("broken.pem", format!("-----BEGIN CERTIFICATE-----\n{marker}\n-----END CERTIFICATE-----\n")),
        ] {
            let p = dir.path().join(name);
            std::fs::write(&p, body).unwrap();
            let err = rustls_config(&Tls::Verified(Some(p))).unwrap_err().to_string();
            assert!(!err.contains(marker), "error leaked file contents: {err}");
        }
    }

    #[test]
    fn password_files() {
        let text = "# comment\nother:5432:*:me:nope\ndb.example:*:gis:me:p\\:w\\\\d\n*:*:*:*:fallback\n";
        assert_eq!(pgpass_find(text, &["db.example", "5432", "gis", "me"]).as_deref(), Some("p:w\\d"));
        assert_eq!(pgpass_find(text, &["x", "1", "y", "z"]).as_deref(), Some("fallback"));
        assert_eq!(pgpass_find("a:b:c", &["a", "b", "c", "d"]), None);
        // The host it names: the host, else the address, else `localhost`.
        let host = |dsn: &str| pgpass_host(&config(dsn).unwrap_or_else(|e| panic!("{e}")).0);
        assert_eq!(host("host=db.example hostaddr=10.0.0.1"), "db.example");
        assert_eq!(host("hostaddr=10.0.0.1"), "10.0.0.1");
        #[cfg(unix)]
        {
            assert_eq!(host("host=/var/run/postgresql"), "localhost");
            assert_eq!(host("host=/srv/pg"), "/srv/pg");
        }
    }

    #[test]
    fn field_casts() {
        assert_eq!(field_cast("int4"), Some((FieldType::Integer, "int8")));
        assert_eq!(field_cast("numeric"), Some((FieldType::Double, "float8")));
        assert_eq!(field_cast("date"), Some((FieldType::Date, "text")));
        assert_eq!(field_cast("timestamp"), Some((FieldType::DateTime, "text")));
        assert_eq!(field_cast("timestamptz"), Some((FieldType::DateTime, "text")));
        assert_eq!(field_cast("time"), Some((FieldType::Text, "text")));
        assert_eq!(field_cast("geometry"), None);
    }

    /// Saving counts what a column doesn't keep: a `timestamptz` keeps an offset's instant in UTC
    /// and takes a time without a zone as UTC, a `timestamp` keeps the clock time; UTC in a
    /// `timestamptz`, a time without a zone in a `timestamp` and other columns lose nothing.
    #[test]
    fn saved_offsets_are_counted() {
        let at = |s: &str| Value::parse(s, FieldType::DateTime);
        let mut saved = Saved::default();
        for (column, v) in [
            ("timestamp with time zone", at("2026-03-05T14:30:00+02:00")),
            ("timestamp(3) with time zone", at("2026-03-05T14:30:00Z")),
            ("timestamp with time zone", at("2026-03-05T14:30:00")),
            ("timestamp without time zone", at("2026-03-05T14:30:00Z")),
            ("timestamp(0) without time zone", Value::Text("2026-03-05 14:30+05:30".into())),
            ("timestamp without time zone", at("2026-03-05T14:30:00")),
            ("text", at("2026-03-05T14:30:00+02:00")),
            ("date", Value::parse("2026-03-05", FieldType::Date)),
            ("timestamp with time zone", Value::parse("2026-03-05", FieldType::Date)),
        ] {
            count_offset(&mut saved, 1, None, column, v.view());
        }
        assert_eq!(
            (saved.utc_dates.as_slice(), saved.zoneless_dates.as_slice(), saved.assumed_utc.as_slice()),
            (&[0, 1][..], &[0, 2][..], &[0, 2][..])
        );
        let fields = [Field::new("id", FieldType::Integer), Field::new("seen", FieldType::DateTime)];
        use crate::loss::LossCode::DroppedValue;
        let notes = saved_dates_notes(&fields, &saved, "wells");
        assert_eq!(
            notes.iter().map(|n| (n.text.as_str(), n.loss)).collect::<Vec<_>>(),
            [
                (
                    "wells: 1 date-time was saved in UTC, without its offset (a timestamptz column holds only the moment), in 'seen'",
                    Some(DroppedValue)
                ),
                (
                    "wells: 2 date-times were saved at the clock time shown, without their offsets (a timestamp column has no time zone), in 'seen'",
                    Some(DroppedValue)
                ),
                // Its clock time is kept, read as UTC.
                ("wells: 2 date-times without a time zone were saved as UTC (a timestamptz column holds a moment), in 'seen'", None)
            ]
        );
        assert!(saved_dates_notes(&fields, &Saved::default(), "wells").is_empty());
    }

    /// A date-time without a zone goes into a `timestamptz` at the offset its field's zone has
    /// then, in summer and in winter, and one that isn't one moment there is said; one with its own
    /// offset, or going into a column without a zone, is written as it is.
    #[test]
    fn unzoned_date_times_are_saved_in_their_fields_zone() {
        let zone = crate::Zone::find("America/Chicago");
        let field = Field { zone, ..Field::new("seen", FieldType::DateTime) };
        let at = |s: &str| Value::parse(s, FieldType::DateTime);
        let mut saved = Saved::default();
        for (column, v, want) in [
            ("timestamp with time zone", at("2026-01-05T14:30:00"), "2026-01-05T14:30:00-06:00:00"),
            ("timestamptz", at("2026-07-05T14:30:00.25"), "2026-07-05T14:30:00.250-05:00:00"),
            ("timestamptz", at("2026-03-08T02:30:00"), "2026-03-08T02:30:00-06:00:00"),
            ("timestamptz", at("2026-11-01T01:30:00"), "2026-11-01T01:30:00-05:00:00"),
            ("timestamptz", Value::parse("2026-01-05", FieldType::Date), "2026-01-05T00:00:00-06:00:00"),
            ("timestamptz", at("2026-01-05T14:30:00Z"), "2026-01-05T14:30:00Z"),
            ("timestamp without time zone", at("2026-01-05T14:30:00"), "2026-01-05T14:30:00"),
            ("text", at("2026-01-05T14:30:00"), "2026-01-05T14:30:00"),
        ] {
            assert_eq!(text_in_zone(v.view(), &field, column).as_deref(), Some(want), "{column}");
            count_offset(&mut saved, 0, field.zone, column, v.view());
        }
        assert_eq!(text_in_zone(crate::ValueRef::Null, &field, "timestamptz"), None);
        assert!(saved.assumed_utc.is_empty());
        let clock_time = Some(crate::loss::LossCode::AssumedClockTime);
        assert_eq!(
            saved_dates_notes(&[field], &saved, "wells").iter().map(|n| (n.text.as_str(), n.loss)).collect::<Vec<_>>(),
            [
                (
                    "wells: 1 date-time was saved at the clock time shown, without America/Chicago, the time zone set on 'seen' (a timestamp column has no time zone)",
                    Some(crate::loss::LossCode::DroppedTimeZone)
                ),
                (
                    "wells: 5 date-times without a time zone were saved as America/Chicago time, set on 'seen' (a timestamptz column holds a moment)",
                    None
                ),
                (
                    "wells: 'seen': 1 date-time doesn't exist in America/Chicago, as clocks go forward past it there: taken as the later moment",
                    clock_time
                ),
                (
                    "wells: 'seen': 1 date-time happens twice in America/Chicago, as clocks go back there: taken as the earlier moment",
                    clock_time
                ),
            ]
        );
    }

    /// Once a client of a connection is encrypted, the connection is: later reconnects require
    /// TLS and an unencrypted client is refused, however clients connect at once.
    #[test]
    fn encryption_only_goes_one_way() {
        let c = Conn::new(postgres::Config::new(), Tls::Unverified, true, false, None);
        assert!(c.admit(true).is_ok() && c.is_plain());
        assert_eq!(c.reconnect_cfg().get_ssl_mode(), postgres::config::SslMode::Prefer);
        // Plain, then encrypted, then plain again: refused.
        assert!(c.admit(false).is_ok() && !c.is_plain());
        assert!(c.admit(true).is_err());
        assert_eq!(c.reconnect_cfg().get_ssl_mode(), postgres::config::SslMode::Require);
        // Clients admitted at once: an encrypted one is never undone by a plain one.
        let c = Conn::new(postgres::Config::new(), Tls::Unverified, true, false, None);
        std::thread::scope(|s| {
            for k in 0..8 {
                let c = &c;
                std::thread::Builder::new()
                    .spawn_scoped(s, move || {
                        for _ in 0..1000 {
                            let _ = c.admit(k % 2 == 0);
                        }
                    })
                    .unwrap();
            }
        });
        assert!(!c.is_plain());
        assert!(c.admit(true).is_err());
    }

    #[test]
    fn a_columns_type_says_whether_its_geometries_have_heights_and_measures() {
        for (ty, dims) in [
            ("geometry", None),
            ("geography", None),
            ("geometry(Point,4326)", Some((false, false))),
            ("geometry(PointZ,4326)", Some((true, false))),
            ("geometry(GeometryM,4326)", Some((false, true))),
            ("geometry(PointZM)", Some((true, true))),
            ("geography(MultiPolygonZ,4326)", Some((true, false))),
        ] {
            assert_eq!(declared_dims(ty), dims, "{ty}");
        }
        assert_eq!(checked_dims(2, ""), Held::Fixed((false, false)));
        assert_eq!((checked_dims(3, "POINT"), checked_dims(3, "POINTM")), (Held::Fixed((true, false)), Held::Fixed((false, true))));
        assert_eq!((checked_dims(4, "POINT"), checked_dims(0, "")), (Held::Fixed((true, true)), Held::Any));
        let (z, m) = (Zm::new(Some(vec![1.0]), None).unwrap(), Zm::new(None, Some(vec![1.0])).unwrap());
        // A check of the count alone takes either: what the stored shape has, else the new one's.
        let either = checked_dims(3, "");
        assert_eq!((either, checked_dims(3, "GEOMETRY")), (Held::Either, Held::Either));
        assert_eq!((either.of((false, true), Some(&z)), either.of((true, false), Some(&m))), (Some((false, true)), Some((true, false))));
        assert_eq!((either.of((false, false), Some(&m)), either.of((false, false), None)), (Some((false, true)), Some((true, false))));
        assert!(
            lacks(Some((true, false)), (false, false), None)
                && lacks(Some((true, false)), (false, false), Some(&m))
                && lacks(Some((true, true)), (false, false), Some(&z))
        );
        assert!(!lacks(Some((false, false)), (false, false), None) && !lacks(Some((true, false)), (false, false), Some(&z)));
        // Heights all missing read back as none: too few for a column declared with them, and as the
        // row has them in one of no fixed dimensions.
        let missing = Zm::new(Some(vec![f64::NAN]), None).unwrap();
        assert!(lacks(Some((true, false)), (false, false), Some(&missing)) && !lacks(None, (true, false), Some(&missing)));
        assert!(lacks(None, (true, false), None) && !lacks(None, (false, false), None));
    }

    /// Heights and measures (#726) are read with their rows and saved with an edit; a dimension the
    /// column has no place for is left out and counted; a shape without those the column needs, or
    /// the row has, is refused and nothing is written, never padded with 0.
    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_heights_and_measures_are_read_and_saved() {
        use crate::{Geometry, Shape};
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let writer = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}heights_{}", std::process::id());
        let tables = ["z", "any", "flat", "check", "three", "infinite", "server", "gps"].map(|t| format!("{name}_{t}")).join(", ");
        let setup = format!(
            "DROP TABLE IF EXISTS {tables}; \
             CREATE TABLE {name}_z (id integer PRIMARY KEY, geom geometry(PointZ, 4326)); \
             INSERT INTO {name}_z VALUES (1, ST_SetSRID(ST_MakePoint(1, 2, 7), 4326)); \
             CREATE TABLE {name}_any (id integer PRIMARY KEY, geom geometry); \
             INSERT INTO {name}_any VALUES (1, ST_SetSRID(ST_MakePoint(1, 2, 7, 8), 4326)), (2, ST_SetSRID(ST_MakePoint(3, 4), 4326)); \
             CREATE TABLE {name}_flat (id integer PRIMARY KEY, geom geometry(Point, 4326)); \
             INSERT INTO {name}_flat VALUES (1, ST_SetSRID(ST_MakePoint(1, 2), 4326)); \
             CREATE FUNCTION pg_temp.snap() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN NEW.geom := ST_SnapToGrid(NEW.geom, 1); RETURN NEW; END $$; \
             CREATE TRIGGER snap BEFORE UPDATE ON {name}_flat FOR EACH ROW EXECUTE FUNCTION pg_temp.snap(); \
             CREATE TABLE {name}_check (id integer PRIMARY KEY, geom geometry CHECK (ST_NDims(geom) = 2)); \
             INSERT INTO {name}_check VALUES (1, ST_SetSRID(ST_MakePoint(1, 2), 4326)); \
             CREATE TABLE {name}_three (id integer PRIMARY KEY, geom geometry CHECK (ST_NDims(geom) = 3)); \
             INSERT INTO {name}_three VALUES (1, ST_SetSRID(ST_MakePointM(1, 2, 7), 4326)), (2, ST_SetSRID(ST_MakePoint(1, 2, 7), 4326)); \
             CREATE TABLE {name}_infinite (id integer PRIMARY KEY, geom geometry(PointZ, 4326)); \
             INSERT INTO {name}_infinite VALUES (1, ST_SetSRID(ST_MakePoint(1, 2, 'Infinity'), 4326)), \
             (2, ST_SetSRID(ST_MakePoint(3, 4, 5), 4326)); \
             CREATE TABLE {name}_server (id integer PRIMARY KEY, geom geometry(PointZ, 32632)); \
             INSERT INTO {name}_server VALUES (1, ST_SetSRID(ST_MakePoint(500000, 5000000, 7), 32632)); \
             CREATE TABLE {name}_gps (id integer PRIMARY KEY, geom geometry(PointZ, 4979)); \
             INSERT INTO {name}_gps VALUES (1, ST_SetSRID(ST_MakePoint(1, 2, 7), 4979));"
        );
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                // A failed drop leaves tables behind, which the next run drops first.
                let _ = self.0.with(|c| c.batch_execute(&format!("DROP TABLE IF EXISTS {}", self.1)));
            }
        }
        let _dropped = Dropped(&writer, &tables);
        writer.with(|c| c.batch_execute(&setup)).unwrap_or_else(|e| panic!("{e}"));
        let open = |suffix: &str| {
            let table = find_table(&writer, &format!("{name}_{suffix}")).unwrap_or_else(|e| panic!("{e}"));
            PostgisSource::open(writer.clone(), table, None, None).unwrap_or_else(|e| panic!("{e}"))
        };
        let version = |suffix: &str, id: i32| -> i64 {
            let sql = format!("SELECT xmin::text::int8 FROM {name}_{suffix} WHERE id = $1");
            writer.with(|c| c.query_one(sql.as_str(), &[&id])?.try_get(0)).unwrap_or_else(|e| panic!("{e}"))
        };
        // The stored row as text, to show what a save left.
        let stored = |suffix: &str, id: i32| -> String {
            let sql = format!("SELECT ST_AsText(geom) FROM {name}_{suffix} WHERE id = $1");
            writer.with(|c| c.query_one(sql.as_str(), &[&id])?.try_get(0)).unwrap_or_else(|e| panic!("{e}"))
        };
        let at = |id: u64, x: f64, y: f64, z: Option<f64>, m: Option<f64>| {
            let g = Geometry::Point(rustgis_geom::Coord::new(x, y));
            let shape = match Zm::new(z.map(|z| vec![z]), m.map(|m| vec![m])) {
                Ok(zm) => Shape::with_zm(g, zm).unwrap(),
                Err(_) => Shape::flat(g),
            };
            Feature::with_shape(id, Some(shape), Vec::new())
        };
        // A table in a geographic 3D system has its heights above the ellipsoid, before any is read too.
        let gps = open("gps");
        let ellipsoidal = Some(crate::crs_block::CrsBlock::ellipsoidal());
        assert_eq!(gps.info().crs_block, ellipsoidal);
        assert_eq!(crate::source::materialize(&gps).unwrap().0.crs_block, ellipsoidal);
        assert_eq!(open("z").info().crs_block, None);
        let moved = |id: u64| at(id, 5.0, 6.0, None, None);
        let update = |suffix: &str, id: i32, f: Feature| Edits { updates: vec![(f, version(suffix, id))], ..Edits::default() };
        let insert = |f: Feature| Edits { inserts: vec![f], ..Edits::default() };
        let refused = |src: &PostgisSource, edits: &Edits, held: Crs, what: &str| {
            let e = src.save(edits, &[], held).map(|_| ()).unwrap_err().to_string();
            assert!(e.contains(what) && e.contains("Nothing was saved"), "{e}");
        };
        let save = |src: &PostgisSource, edits: &Edits| src.save(edits, &[], src.coord_crs()).unwrap_or_else(|e| panic!("{e}")).unwrap();

        // Read whole, a view at a time and to edit, nothing said.
        let any = open("any");
        let both = Zm::new(Some(vec![7.0]), Some(vec![8.0])).unwrap();
        assert!(!any.info().zm_dropped && any.info().notes.iter().all(|n| n.loss.is_none()), "{:?}", any.info().notes);
        let mut rows = any.read_editable(None, 10).unwrap().features;
        rows.extend(any.read(&Request::all()).unwrap().features);
        rows.extend(super::super::materialize(&any).unwrap().0.features.iter().cloned());
        assert_eq!(rows.iter().map(|f| f.zm()).collect::<Vec<_>>(), [Some(&both), None].repeat(3));

        // An infinite height is read as missing, and each read says how many rows had one.
        let infinite = open("infinite");
        for notes in [
            infinite.read(&Request::all()).unwrap().notes,
            infinite.read_editable(None, 10).unwrap().notes,
            super::super::materialize(&infinite).unwrap().1.messages,
        ] {
            let said: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).collect();
            assert!(said.len() == 1 && said[0].contains("1 feature had infinite Z or M values"), "{notes:?}");
        }

        // A column declared with Z: a shape without is refused, the row kept; one with is saved,
        // its measure left out and counted.
        let z = open("z");
        refused(&z, &update("z", 1, moved(1)), z.coord_crs(), "row 1");
        refused(&z, &insert(moved(9)), z.coord_crs(), "new feature 1");
        // Nor is one whose every height is missing, which would read back as having none.
        refused(&z, &update("z", 1, at(1, 5.0, 6.0, Some(f64::NAN), None)), z.coord_crs(), "row 1");
        assert_eq!(stored("z", 1), "POINT Z (1 2 7)");
        // As a project saved by a RustGIS that read no heights holds the row: they stay, counted.
        let saved = save(&z, &update("z", 1, at(1, 1.0, 2.0, None, None)));
        assert_eq!((saved.unchanged, saved.zm_kept), (1, 1));
        assert_eq!(stored("z", 1), "POINT Z (1 2 7)");
        // The height alone, corrected to 0.
        let saved = save(&z, &update("z", 1, at(1, 1.0, 2.0, Some(0.0), None)));
        assert_eq!((saved.updated, saved.zm_left_out, saved.zm_kept), (1, 0, 0));
        assert_eq!(stored("z", 1), "POINT Z (1 2 0)");
        let saved = save(&z, &insert(at(9, 5.0, 6.0, Some(3.0), Some(4.0))));
        assert_eq!((saved.zm_left_out, saved.zm_held), (1, (true, false)));
        assert_eq!(stored("z", 9), "POINT Z (5 6 3)");

        // Refused whole: a row in x and y isn't written beside one that would lose its heights.
        let two = Edits { updates: vec![(moved(2), version("any", 2)), (moved(1), version("any", 1))], ..Edits::default() };
        refused(&any, &two, any.coord_crs(), "row 1");
        refused(&any, &update("any", 1, at(1, 5.0, 6.0, Some(7.0), None)), any.coord_crs(), "row 1");
        assert_eq!((stored("any", 1), stored("any", 2)), ("POINT ZM (1 2 7 8)".to_string(), "POINT(3 4)".to_string()));
        // Each row of a column of no fixed dimensions has its own.
        save(&any, &Edits { inserts: vec![moved(9)], ..update("any", 1, at(1, 5.0, 6.0, Some(1.0), Some(2.0))) });
        save(&any, &update("any", 2, at(2, 3.0, 4.0, Some(-1.0), None)));
        assert_eq!([1, 2, 9].map(|id| stored("any", id)), ["POINT ZM (5 6 1 2)", "POINT Z (3 4 -1)", "POINT(5 6)"]);

        // Tables in x and y, by type and by check: the place is saved, the height counted.
        for suffix in ["flat", "check"] {
            let saved = save(&open(suffix), &update(suffix, 1, at(1, 5.0, 6.0, Some(3.0), None)));
            assert_eq!((saved.updated, saved.zm_left_out, saved.zm_held), (1, 1, (false, false)), "{suffix}");
            assert_eq!(stored(suffix, 1), "POINT(5 6)");
        }

        // The trigger moved this vertex. Its local height can't stay on the new one.
        let saved = save(&open("flat"), &update("flat", 1, at(1, 7.25, 6.25, Some(3.0), None)));
        assert_eq!(stored("flat", 1), "POINT(7 6)");
        assert_eq!(saved.zm_left_out, 0);
        assert!(saved.read_back[&crate::source::edits::SavedRow::Updated(1)].shape.as_ref().unwrap().as_ref().unwrap().zm().is_none());

        // A check of three numbers a vertex: each row keeps the kind it has, and a new one takes its own.
        let three = open("three");
        save(&three, &update("three", 1, at(1, 5.0, 6.0, None, Some(3.0))));
        save(&three, &update("three", 2, at(2, 5.0, 6.0, Some(4.0), None)));
        save(&three, &insert(at(9, 5.0, 6.0, None, Some(5.0))));
        assert_eq!([1, 2, 9].map(|id| stored("three", id)), ["POINT M (5 6 3)", "POINT Z (5 6 4)", "POINT M (5 6 5)"]);
        refused(&three, &update("three", 1, at(1, 7.0, 8.0, Some(3.0), None)), three.coord_crs(), "row 1");

        // Held in longitude/latitude, as an old project holds it, the server converts it: the height
        // goes with it, and a vertex without one is refused rather than given no place.
        let server = open("server");
        refused(&server, &update("server", 1, at(1, 9.0, 45.0, Some(f64::NAN), None)), Crs::LonLat, "a vertex without a height");
        let edits = update("server", 1, at(1, 9.0, 45.0, Some(12.5), None));
        server.save(&edits, &[], Crs::LonLat).unwrap_or_else(|e| panic!("{e}")).unwrap();
        let text = stored("server", 1);
        assert!(text.starts_with("POINT Z (500000 49") && text.ends_with(" 12.5)"), "{text}");
    }

    /// A layer whose heights are in another vertical system than its table's, or above another
    /// datum's ellipsoid, is saved in the table's, in longitude/latitude too, where the server
    /// would keep the number; an attribute edit writes no geometry. The heights are PROJ 9.9.1's
    /// (`raster::heights::tests`).
    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_heights_held_in_another_system_are_saved_in_the_tables() {
        use crate::{Geometry, Shape, crs_block::CrsBlock};
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let writer = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}held_heights_{}", std::process::id());
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                // A failed drop leaves the table behind, which the next run replaces.
                let _ = self.0.with(|c| c.batch_execute(&format!("DROP TABLE IF EXISTS {}", self.1)));
            }
        }
        let _dropped = Dropped(&writer, &name);
        let navd = |code| CrsBlock::of_epsg(code).unwrap();
        let at = |x: f64, y: f64, z: f64| {
            let g = Geometry::Point(rustgis_geom::Coord::new(x, y));
            Feature::with_shape(1, Some(Shape::with_zm(g, Zm::new(Some(vec![z]), None).unwrap()).unwrap()), Vec::new())
        };
        for (srid, place, z, theirs, held, own, held_z, up) in [
            (4269, (-120.0, 38.0), 3000.0, navd(5703), Crs::Epsg(4269), navd(6360), 9842.5, 3937.0 / 1200.0),
            (2056, (2_600_000.0, 1_200_000.0), 550.377863, CrsBlock::ellipsoidal(), Crs::LonLat, CrsBlock::ellipsoidal(), 600.0, 1.0),
        ] {
            let setup = format!(
                "DROP TABLE IF EXISTS {name}; CREATE TABLE {name} (id integer PRIMARY KEY, geom geometry(PointZ, {srid})); \
                 INSERT INTO {name} VALUES (1, ST_SetSRID(ST_MakePoint({}, {}, {z}), {srid}));",
                place.0, place.1
            );
            writer.with(|c| c.batch_execute(&setup)).unwrap_or_else(|e| panic!("{e}"));
            let table = find_table(&writer, &name).unwrap_or_else(|e| panic!("{e}"));
            let mut src = PostgisSource::open_for_editing(writer.clone(), table, None, None).unwrap_or_else(|e| panic!("{e}"));
            // Its own SRID doesn't say them, and no reader records heights above the ellipsoid yet.
            src.info.crs_block = Some(theirs.clone());
            let version = || -> i64 {
                let sql = format!("SELECT xmin::text::int8 FROM {name} WHERE id = 1");
                writer.with(|c| c.query_one(sql.as_str(), &[])?.try_get(0)).unwrap_or_else(|e| panic!("{e}"))
            };
            let mut layer = crate::Dataset::new("wells", GeometryType::Point, vec![]);
            (layer.held_in, layer.crs_block) = (src.coord_crs(), Some(theirs));
            layer.features = src.read_editable(None, 10).unwrap().features.into();
            if held == layer.held_in {
                layer.convert_heights(&own).unwrap()
            } else {
                layer.hold_in(held).unwrap()
            }
            let row = layer.features.iter().next().unwrap().clone();
            let height = |f: &Feature| f.zm().unwrap().z().unwrap()[0];
            assert!((height(&row) - held_z).abs() < 1e-5, "{}", height(&row));
            let save = |f: Feature| {
                let edits = Edits { updates: vec![(f, version())], ..Edits::default() };
                src.save(&edits, &[], HeldIn::of(&layer)).unwrap_or_else(|e| panic!("{e}")).unwrap()
            };
            assert_eq!(save(row.clone()).unchanged, 1);
            let Some(Geometry::Point(c)) = row.geometry else { panic!() };
            let plain = save(at(c.x, c.y, height(&row) + 10.0));
            assert_eq!(plain.updated, 1);
            assert!(plain.read_back.is_empty(), "{:?}", plain.read_back);
            let stored = height(&src.read_editable(None, 10).unwrap().features[0]);
            assert!((stored - z - 10.0 / up).abs() < 1e-3, "{stored}");
            // Edited to the number the table holds, which is another height there.
            let plain2 = save(at(c.x, c.y, stored));
            assert_eq!(plain2.updated, 1);
            assert!(plain2.read_back.is_empty(), "{:?}", plain2.read_back);
            let edited = height(&src.read_editable(None, 10).unwrap().features[0]);
            assert!((edited - z - (stored - held_z) / up).abs() < 1e-3, "{edited}");
            // One it can't convert refuses the save.
            let egm2008 = navd(3855);
            let edits = Edits { updates: vec![(row, version())], ..Edits::default() };
            let given = HeldIn { crs: held, heights: Some(&egm2008) };
            let e = src.save(&edits, &[], given).map(|_| ()).unwrap_err().to_string();
            // The row's height, or in the second, between two datums, every height.
            assert!(e.contains("height") && e.contains("can't be converted"), "{e}");
            // A new feature's heights are converted too.
            let mut added = layer.features.iter().next().unwrap().clone();
            added.id = 2;
            let inserted = src
                .save(&Edits { inserts: vec![added], ..Edits::default() }, &[], HeldIn::of(&layer))
                .unwrap_or_else(|e| panic!("{e}"))
                .unwrap();
            assert!(inserted.read_back.is_empty(), "{:?}", inserted.read_back);
            let new = src.read_editable(None, 10).unwrap().features.into_iter().find(|f| f.id == 2).unwrap();
            assert!((height(&new) - z).abs() < 1e-5, "{}", height(&new));
            // A trigger adjusts the height in the table's units. The final readback belongs
            // to the layer's vertical system, not the table's.
            writer
                .with(|c| {
                    c.batch_execute(&format!(
                        "CREATE OR REPLACE FUNCTION pg_temp.raise_height() RETURNS trigger LANGUAGE plpgsql AS $$ \
                         BEGIN NEW.geom := ST_Translate(NEW.geom, 0, 0, 1); RETURN NEW; END $$; \
                         CREATE TRIGGER raise_height BEFORE UPDATE ON {name} FOR EACH ROW EXECUTE FUNCTION pg_temp.raise_height()"
                    ))
                })
                .unwrap();
            let saved = save(at(c.x, c.y, held_z + 20.0));
            let actual = height(&src.read_editable(None, 10).unwrap().features.into_iter().find(|f| f.id == 1).unwrap());
            assert!((actual - z - 20.0 / up - 1.0).abs() < 1e-3, "{actual}");
            let shape = saved.read_back[&crate::source::edits::SavedRow::Updated(1)].shape.as_ref().unwrap().as_ref().unwrap();
            let readback = shape.zm().unwrap().z().unwrap()[0];
            assert!((readback - held_z - 20.0 - up).abs() < 1e-3, "{readback}");
        }
    }

    /// A layer exported to a new table keeps its heights and measures: a column declared with them
    /// when every shape has them, one of no declared type when some do. Read back, they are the same.
    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_an_export_keeps_heights_and_measures() {
        use crate::{Dataset, Geometry, Shape, ZmDrops};
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let writer = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}export_zm_{}", std::process::id());
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                // A failed drop leaves the table behind, which the next run replaces.
                let _ = self.0.with(|c| c.batch_execute(&format!("DROP TABLE IF EXISTS {}", self.1)));
            }
        }
        let _dropped = Dropped(&writer, &name);
        let c = rustgis_geom::Coord::new;
        let line = |x: f64| Geometry::Line(vec![vec![c(x, 0.0), c(x, 0.0)], vec![c(x + 1.0, 1.0), c(x + 2.0, 1.0)]]);
        let zm = Zm::new(Some(vec![0.0, -7.5, f64::NAN, 3.0]), Some(vec![1.0, 2.0, 3.0, 4.0])).unwrap();
        // A list with no value in it is as none: the column doesn't need what a row read back lacks.
        let empty = Zm::new(Some(vec![f64::NAN; 4]), None).unwrap();
        let flat = "geometry(MultiLineString,3857)";
        for (first, second, column) in [
            (&zm, Some(&zm), "geometry(MultiLineStringZM,3857)"),
            (&zm, None, "geometry"),
            (&zm, Some(&empty), "geometry"),
            (&empty, Some(&empty), flat),
        ] {
            let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![]);
            for (i, x) in [10.0, 20.0].into_iter().enumerate() {
                ds.push(Some(line(x)), vec![]);
                if let Some(zm) = if i == 0 { Some(first) } else { second } {
                    ds.features.set_shape(i, Some(Shape::with_zm(line(x), zm.clone()).unwrap()), &mut ZmDrops::default());
                }
            }
            let target = ExportTarget { schema: "public", table: &name, replace: true, srid: 3857 };
            export_new_table(&writer, &ds, &target).unwrap_or_else(|e| panic!("{e}"));
            let sql = "SELECT format_type(atttypid, atttypmod) FROM pg_attribute WHERE attrelid = $1::text::regclass AND attname = 'geom'";
            let declared: String = writer.with(|c| c.query_one(sql, &[&name])?.try_get(0)).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(declared, column);
            let src =
                PostgisSource::open(writer.clone(), find_table(&writer, &name).unwrap(), None, None).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(src.srid(), 3857);
            let read = src.read_editable(None, 10).unwrap().features;
            let found: Vec<_> = read.iter().map(|f| (f.geometry.clone(), f.zm().cloned())).collect();
            let expected: Vec<_> = ds
                .features
                .rows()
                .map(|r| {
                    (r.geometry().map(std::borrow::Cow::into_owned), r.zm().filter(|zm| **zm != empty).map(std::borrow::Cow::into_owned))
                })
                .collect();
            assert_eq!(found, expected, "{column}");
        }
    }

    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_curve_edits_protect_the_stored_shape() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let writer = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}curves_{}", std::process::id());
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                // A failed drop leaves the table behind, which the next run drops first.
                let _ = self.0.with(|c| c.batch_execute(&format!("DROP TABLE IF EXISTS {}", self.1)));
            }
        }
        let _dropped = Dropped(&writer, &name);
        let setup = format!(
            "CREATE TABLE {name} (id integer PRIMARY KEY, note text, geom geometry(Geometry, 4326)); \
             INSERT INTO {name} VALUES (1, 'old', 'SRID=4326;CIRCULARSTRING(0 0,1 1,2 0)'), \
             (2, 'line', 'SRID=4326;LINESTRING(0 1,1 2)'), (3, 'arc', 'SRID=4326;CIRCULARSTRING(3 0,4 1,5 0)')"
        );
        writer.with(|c| c.batch_execute(&setup)).unwrap();
        let src = PostgisSource::open(writer.clone(), find_table(&writer, &name).unwrap(), None, None).unwrap();
        let note = src.info().fields.iter().position(|f| f.name == "note").unwrap();
        let read = src.read_editable(None, 10).unwrap();
        let edit = |id| {
            let i = read.features.iter().position(|f| f.id == id).unwrap();
            (read.features[i].clone(), read.versions[i].1)
        };
        let mut changed = edit(1);
        let Some(crate::Geometry::Line(lines)) = &mut changed.0.geometry else { panic!("expected a line") };
        lines[0][0].x = -0.1;
        let mut straight = edit(2);
        straight.0.attrs[note] = Value::Text("rolled back".into());
        let edits = Edits { updates: vec![straight, changed], ..Edits::default() };
        let save = |edits: &Edits| src.save(edits, &src.info().fields, src.coord_crs());
        let error = save(&edits).map(|_| ()).unwrap_err().to_string();
        assert!(error.contains("row 1") && error.contains("curve") && error.contains("Nothing was saved"), "{error}");

        let mut attributes = edit(1);
        attributes.0.attrs[note] = Value::Text("renamed".into());
        assert_eq!(save(&Edits { updates: vec![attributes], ..Edits::default() }).unwrap().unwrap().updated, 1);
        let sql = format!("SELECT ST_AsText(geom), note, (SELECT note FROM {name} WHERE id=2) FROM {name} WHERE id=1");
        let stored: (String, String, String) =
            writer.with(|c| c.query_one(sql.as_str(), &[]).and_then(|r| Ok((r.try_get(0)?, r.try_get(1)?, r.try_get(2)?)))).unwrap();
        assert_eq!(stored, ("CIRCULARSTRING(0 0,1 1,2 0)".into(), "renamed".into(), "line".into()));

        let check = |notes: &crate::loss::Notes| {
            let curves: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::ApproximatedCurve)).collect();
            assert_eq!(curves.len(), 1);
            assert!(curves[0].text.starts_with("2 "), "{curves:?}");
        };
        check(&read.notes);
        check(&src.read(&Request::all()).unwrap().notes);
        check(&src.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap().notes);
        let clean = src.read_editable(Some("id = 2"), 10).unwrap();
        assert_eq!(clean.features.len(), 1);
        assert!(clean.notes.is_empty());
    }

    /// A collection of a point and a line loads with the parts of its first type, which every read
    /// says, but a whole read gives each type a layer. A save refuses its edited shape, which would
    /// replace the line, but not its attributes.
    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_collection_parts_are_said_and_never_overwritten() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let writer = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}parts_{}", std::process::id());
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                // A failed drop leaves the table behind, which the next run drops first.
                let _ = self.0.with(|c| c.batch_execute(&format!("DROP TABLE IF EXISTS {}", self.1)));
            }
        }
        let _dropped = Dropped(&writer, &name);
        let text = "GEOMETRYCOLLECTION(POINT(1 2),LINESTRING(3 4,5 6))";
        let setup = format!(
            "DROP TABLE IF EXISTS {name}; CREATE TABLE {name} (id integer PRIMARY KEY, note text, geom geometry); \
             INSERT INTO {name} VALUES (1, 'old', ST_GeomFromText('{text}', 4326))"
        );
        writer.with(|c| c.batch_execute(&setup)).unwrap_or_else(|e| panic!("{e}"));
        let src = PostgisSource::open(writer.clone(), find_table(&writer, &name).unwrap(), None, None).unwrap_or_else(|e| panic!("{e}"));
        let said = |notes: &crate::loss::Notes| notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedGeometry)).count();
        assert_eq!(said(&src.read(&Request::all()).unwrap().notes), 1);
        assert_eq!(said(&src.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap().notes), 1);
        // Loaded whole, each type has a layer, the row's id and attributes in both, and none is lost.
        let (kept, report) = super::super::split::materialize(&src).unwrap();
        assert_eq!(said(&report.messages), 0);
        let layers: Vec<_> = std::iter::once(&kept).chain(&report.split).collect();
        let mut kinds: Vec<_> = layers.iter().map(|ds| format!("{:?}", ds.geometry_type)).collect();
        kinds.sort();
        assert_eq!(kinds, ["Point", "Polyline"]);
        for ds in layers {
            assert_eq!(ds.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1]);
        }
        let edits = || {
            let read = src.read_editable(None, 10).unwrap();
            assert_eq!(read.part_kept, 1);
            Edits { updates: vec![(read.features[0].clone(), read.versions[0].1)], ..Edits::default() }
        };
        for geometry in [Some(crate::Geometry::Point(rustgis_geom::Coord::new(9.0, 9.0))), None] {
            let mut shape = edits();
            shape.updates[0].0.geometry = geometry;
            let error = src.save(&shape, &src.info().fields, src.coord_crs()).map(|_| ()).unwrap_err().to_string();
            assert!(error.contains("row 1 has an edited shape") && error.contains("Nothing was saved"), "{error}");
        }
        let mut attributes = edits();
        let note = src.info().fields.iter().position(|f| f.name == "note").unwrap();
        attributes.updates[0].0.attrs[note] = Value::Text("new".into());
        assert_eq!(src.save(&attributes, &src.info().fields, src.coord_crs()).unwrap().unwrap().updated, 1);
        let sql = format!("SELECT ST_AsText(geom), note FROM {name}");
        let stored: (String, String) =
            writer.with(|c| c.query_one(sql.as_str(), &[]).and_then(|r| Ok((r.try_get(0)?, r.try_get(1)?)))).unwrap();
        assert_eq!(stored, (text.to_string(), "new".to_string()));
    }

    /// The rows read to edit stand when counting those left out for their SRID times out.
    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_rows_stand_when_the_others_cannot_be_counted() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let conn = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("{SCRATCH}other_srid_{}", std::process::id());
        let setup = format!(
            "DROP TABLE IF EXISTS {name}; CREATE TABLE {name} (id integer PRIMARY KEY, geom geometry); \
             INSERT INTO {name} VALUES (1, 'SRID=4326;POINT(1 2)'), (2, 'SRID=3857;POINT(3 4)'); SET statement_timeout = '500ms'"
        );
        conn.with(|c| c.batch_execute(&setup)).unwrap_or_else(|e| panic!("{e}"));
        let src = PostgisSource::open(conn.clone(), find_table(&conn, &name).unwrap(), None, None).unwrap_or_else(|e| panic!("{e}"));
        let counted = src.read_editable(None, 10);
        // Slow only on the row in the other system.
        let timed_out = src.read_editable(Some("ST_SRID(geom) = 4326 OR pg_sleep(60)::text IS NULL"), 10);
        conn.with(|c| c.batch_execute(&format!("DROP TABLE {name}"))).unwrap_or_else(|e| panic!("{e}"));
        for (read, others) in [(counted, Some(1)), (timed_out, None)] {
            let read = read.unwrap_or_else(|e| panic!("{others:?}: {e}"));
            assert_eq!((read.features.len(), read.matched, read.other_srid), (1, 1, others));
        }
    }

    /// Layers of one server read side by side, each statement on a client of its own, up to the
    /// pool's size; a layer read alongside others reads what it reads alone.
    #[test]
    #[ignore = "needs a live PostGIS database in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_layers_read_side_by_side() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        let conn = connect(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let size = Pool::<PgClient>::read_size();
        assert!(size > 1, "reading side by side needs more than one thread (the threads setting or the computer's cores)");
        // Each holds its client for a moment: as many backends as the pool holds serve them.
        let pids: Vec<i32> = std::thread::scope(|s| {
            let jobs: Vec<_> = (0..size)
                .map(|_| {
                    std::thread::Builder::new()
                        .spawn_scoped(s, || conn.with(|c| c.query_one("SELECT pg_backend_pid(), pg_sleep(0.5)", &[])?.try_get::<_, i32>(0)))
                        .unwrap()
                })
                .collect();
            jobs.into_iter().map(|j| j.join().unwrap().unwrap()).collect()
        });
        let mut distinct = pids.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), size, "{pids:?}");
        // Every table read at once reads as it does alone, but for those other tests make and drop.
        let tables: Vec<Table> = tables(&conn).unwrap().into_iter().filter(|t| !scratch(t)).collect();
        let open = |t: &Table| PostgisSource::open(conn.clone(), t.clone(), None, None).ok();
        let read = |src: &PostgisSource| {
            let mut ids: Vec<u64> =
                src.read(&Request { extent: None, limit: 10_000, own: None }).unwrap().features.iter().map(|f| f.id).collect();
            ids.sort_unstable();
            ids
        };
        let sources: Vec<PostgisSource> = tables.iter().filter_map(open).collect();
        assert!(sources.len() > 1, "the database has fewer than two tables to read");
        let alone: Vec<Vec<u64>> = sources.iter().map(read).collect();
        let together: Vec<Vec<u64>> = std::thread::scope(|s| {
            let jobs: Vec<_> = sources.iter().map(|src| std::thread::Builder::new().spawn_scoped(s, move || read(src)).unwrap()).collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect()
        });
        assert_eq!(together, alone);
    }

    /// A snapshot runs in a read-only `REPEATABLE READ` transaction with its timeout, which ends
    /// with it, failed or not: its client goes back outside a transaction, with the session's own
    /// timeout.
    #[test]
    #[ignore = "needs a live PostGIS database in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live_a_snapshot_ends_its_transaction() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let super::super::duckdb::Database::Postgres(dsn) = super::super::duckdb::Database::parse(&dsn) else { panic!("not a connection") };
        // A connection of one client, so each statement runs on the one the snapshot ran on.
        let conn = connect_writable(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        let settings = "SELECT current_setting('statement_timeout'), current_setting('transaction_isolation'), current_setting('transaction_read_only')";
        let row = |r: postgres::Row| -> std::result::Result<(String, String, String), postgres::Error> {
            Ok((r.try_get(0)?, r.try_get(1)?, r.try_get(2)?))
        };
        let session = || conn.with(|c| row(c.query_typed_one(settings, &[])?)).unwrap_or_else(|e| panic!("{e}"));
        // The session's own timeout, whatever the server's default.
        conn.with(|c| c.batch_execute("SET statement_timeout = '0'")).unwrap_or_else(|e| panic!("{e}"));
        let outside = session();
        assert_ne!(outside, ("10s".to_string(), "repeatable read".to_string(), "on".to_string()));
        let inside = conn.snapshot(Some(PROBE_TIMEOUT), |c| row(c.query_typed_one(settings, &[])?)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(inside, ("10s".to_string(), "repeatable read".to_string(), "on".to_string()));
        assert_eq!(session(), outside);
        // A statement that fails rolls the transaction back.
        assert!(conn.snapshot(Some(PROBE_TIMEOUT), |c| c.query_typed_one("SELECT 1 / 0", &[])).is_err());
        assert_eq!(session(), outside);
    }

    /// Reads every table of a live database: `RUSTGIS_TEST_POSTGIS="host=… dbname=… user=…
    /// password=…" cargo test -p rustgis-data -- --ignored postgis_live --nocapture`.
    #[test]
    #[ignore = "needs a live PostGIS database in RUSTGIS_TEST_POSTGIS"]
    fn postgis_live() {
        let Ok(dsn) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let db = super::super::duckdb::Database::parse(&dsn);
        let super::super::duckdb::Database::Postgres(dsn) = db else { panic!("not a connection") };
        let conn = connect(&dsn, true).unwrap_or_else(|e| panic!("{e}"));
        // A connection the server drops is opened again on the next use, which still works.
        let _ = conn.with(|c| c.batch_execute("SELECT pg_terminate_backend(pg_backend_pid())"));
        let all = tables(&conn).unwrap_or_else(|e| panic!("after a dropped connection: {e}"));
        // Not the tables other tests make and drop as this one runs.
        for t in all.iter().filter(|t| t.schema != "tiger" && !scratch(t)) {
            let fams = families(&conn, t).unwrap_or_else(|e| panic!("{}: {e}", t.label()));
            for f in fams.iter().copied().map(Some).chain(fams.is_empty().then_some(None)) {
                let start = std::time::Instant::now();
                let src = match PostgisSource::open(conn.clone(), t.clone(), f, None) {
                    Ok(s) => s,
                    Err(e) => {
                        println!("{:<28} open failed: {e}", t.label());
                        continue;
                    }
                };
                let opened = start.elapsed();
                let i = src.info();
                let all = src.read(&Request { extent: None, limit: 250_000, own: None }).unwrap_or_else(|e| panic!("{}: {e}", t.label()));
                let read = start.elapsed() - opened;
                // A view of a quarter of the extent, which an empty table has none of.
                let e = i.extent;
                if e.is_empty() {
                    println!("{:<28} no extent: {} rows read", t.label(), all.features.len());
                    continue;
                }
                let q = Extent::new(e.min_x, e.min_y, e.min_x + e.width() / 2.0, e.min_y + e.height() / 2.0);
                let part = src.read(&Request { extent: Some(q), limit: 1000, own: None }).unwrap_or_else(|e| panic!("{}: {e}", t.label()));
                // Features come in the table's own system when RustGIS converts it: their boxes
                // are compared in longitude/latitude, as the request is.
                let to = src.coord_crs().to(Crs::LonLat).unwrap_or_else(|e| panic!("{e}"));
                for ft in &part.features {
                    let g = ft.geometry.as_ref().map(|g| to.geometry(g).extent()).unwrap_or(Extent::EMPTY);
                    assert!(g.intersects(&q.padded(0.01, 0.0)), "{}: feature {} outside the request", t.label(), ft.id);
                }
                let mut ids: Vec<u64> = all.features.iter().map(|f| f.id).collect();
                ids.sort_unstable();
                ids.dedup();
                assert_eq!(ids.len(), all.features.len(), "{}: ids repeat", t.label());
                println!(
                    "{:<28} {:<9} {:?} {:>9} rows ({:?}) idx={} crs={} extent=[{:.2} {:.2} {:.2} {:.2}] fields={} all: {} of {} complete={} skipped={} | quarter: {} of {} | open {:?} read {:?} notes={:?}",
                    t.label(),
                    f.map(|f| f.label()).unwrap_or("-"),
                    i.geometry_type,
                    i.count.unwrap_or(0),
                    t.kind,
                    i.indexed,
                    i.crs,
                    e.min_x,
                    e.min_y,
                    e.max_x,
                    e.max_y,
                    i.fields.len(),
                    all.features.len(),
                    all.matched,
                    all.complete,
                    all.skipped,
                    part.features.len(),
                    part.matched,
                    opened,
                    read,
                    i.notes
                );
            }
        }
    }

    #[test]
    fn editable_counts_skipped_rows_and_builds_dropped_feature_notice() {
        let mut out = Editable::default();
        let good = Feature::new(1, Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), vec![Value::Text("ok".into())]);
        out.push_decoded(Some((good.clone(), Lost::default())), Some(42), &[]);
        assert_eq!((out.features.len(), out.versions.len(), out.skipped), (1, 1, 0));
        assert!(skipped_editable_note(out.skipped).is_none());

        // Undecodable feature (missing key or WKB geometry) increments `skipped`.
        out.push_decoded(None, Some(43), &[1]);
        assert_eq!((out.features.len(), out.versions.len(), out.skipped), (1, 1, 1));
        assert!(out.unread_dates.is_empty(), "unread dates on skipped rows are not counted");
        let one = skipped_editable_note(out.skipped).unwrap();
        assert_eq!(one.loss, Some(crate::loss::LossCode::DroppedFeature));
        assert!(one.text.contains("1 row") && one.text.contains("wasn't loaded"), "{}", one.text);

        // Missing xmin version also increments `skipped`.
        out.push_decoded(Some((good, Lost { part: true, infinite: true, curve: true })), None, &[1]);
        assert!(out.notes.is_empty(), "a skipped row's heights are not counted");
        assert_eq!((out.features.len(), out.versions.len(), out.skipped, out.part_kept), (1, 1, 2, 0));
        let two = skipped_editable_note(out.skipped).unwrap();
        assert_eq!(two.loss, Some(crate::loss::LossCode::DroppedFeature));
        assert!(two.text.contains("2 rows") && two.text.contains("weren't loaded"), "{}", two.text);
    }

    #[test]
    fn connect_candidates_give_each_address_of_a_host_one_attempt() {
        use std::net::ToSocketAddrs;
        let (config, _) = config("host=localhost port=5432 user=me sslmode=verify-full").unwrap();
        let addresses: Vec<_> = ("localhost", 5432).to_socket_addrs().unwrap().map(|addr| addr.ip()).collect();
        let candidates = connect_candidates(&config);
        assert_eq!(candidates.len(), addresses.len().max(1));
        for (candidate, addr) in candidates.iter().zip(&addresses) {
            assert_eq!(candidate.get_ssl_mode(), postgres::config::SslMode::Require);
            assert_eq!(candidate.get_ports().first(), Some(&5432));
            assert_eq!(candidate.get_hosts().len(), 1);
            assert_eq!(candidate.get_hostaddrs(), std::slice::from_ref(addr));
        }
    }

    fn read_startup(stream: &mut std::net::TcpStream) {
        use std::io::Read;
        let mut hdr = [0u8; 4];
        if stream.read_exact(&mut hdr).is_ok() {
            let len = u32::from_be_bytes(hdr) as usize;
            let mut rest = vec![0u8; len.saturating_sub(4)];
            let _ = stream.read_exact(&mut rest);
        }
    }

    fn pg_error_response(sqlstate: &str, message: &str) -> Vec<u8> {
        let mut body = Vec::new();
        body.push(b'S');
        body.extend_from_slice(b"FATAL\0");
        body.push(b'C');
        body.extend_from_slice(sqlstate.as_bytes());
        body.push(0);
        body.push(b'M');
        body.extend_from_slice(message.as_bytes());
        body.push(0);
        body.push(0);
        let mut msg = vec![b'E'];
        msg.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes());
        msg.extend_from_slice(&body);
        msg
    }

    fn accept_within(listener: &std::net::TcpListener, timeout: Duration) -> std::net::TcpStream {
        listener.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(timeout)).unwrap();
                    return stream;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(std::time::Instant::now() < deadline, "timed out waiting for test connection");
                    std::thread::sleep(Duration::from_millis(5)); // test-wait: poll nonblocking accept until deadline
                }
                Err(e) => panic!("accept failed: {e}"),
            }
        }
    }

    fn closed_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    #[test]
    fn tls_handshake_error_survives_later_connection_refused() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::Builder::new()
            .spawn(move || {
                let mut stream = accept_within(&listener, Duration::from_secs(5));
                let mut req = [0u8; 8];
                let _ = stream.read_exact(&mut req);
                let _ = stream.write_all(b"S");
                let _ = stream.write_all(b"not-tls\r\n");
            })
            .unwrap();
        let dead = closed_port();
        let (cfg, tls) = config(&format!("hostaddr=127.0.0.1,127.0.0.1 port={port},{dead} user=me sslmode=require")).unwrap();
        let err = connect_client_with(&cfg, &HostPasswords::new(), &tls, false, default_resolve, None).err().unwrap();
        server.join().unwrap();
        assert!(err.to_string().contains("TLS handshake"), "expected TLS error, got: {err}");
    }

    #[test]
    fn single_host_tls_error_tries_next_address_and_preserves_login_or_tls() {
        use std::io::{Read, Write};
        // Single host resolving to two addresses: address 1 fails TLS handshake, address 2
        // completes startup and session initialization -> connection succeeds instead of stopping
        // after address 1.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::Builder::new()
            .spawn(move || {
                // Attempt 1: advertise TLS ('S') then send invalid TLS bytes.
                let mut s1 = accept_within(&listener, Duration::from_secs(5));
                let mut req = [0u8; 8];
                let _ = s1.read_exact(&mut req);
                let _ = s1.write_all(b"S");
                let _ = s1.write_all(b"not-tls\r\n");
                drop(s1);
                // Attempt 2: decline TLS ('N') under sslmode=prefer, accept startup and session init.
                let mut s2 = accept_within(&listener, Duration::from_secs(5));
                let _ = s2.read_exact(&mut req);
                let _ = s2.write_all(b"N");
                read_startup(&mut s2);
                let _ = s2.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 0, b'Z', 0, 0, 0, 5, b'I']);
                // Read simple query message from `batch_execute` ('Q' + 4-byte length + SQL).
                let mut qhdr = [0u8; 5];
                if s2.read_exact(&mut qhdr).is_ok() {
                    let len = u32::from_be_bytes([qhdr[1], qhdr[2], qhdr[3], qhdr[4]]) as usize;
                    let mut rest = vec![0u8; len.saturating_sub(4)];
                    let _ = s2.read_exact(&mut rest);
                }
                let _ = s2.write_all(&[b'C', 0, 0, 0, 8, b'S', b'E', b'T', 0, b'Z', 0, 0, 0, 5, b'I']);
                let mut drain = [0u8; 16];
                let _ = s2.read(&mut drain);
            })
            .unwrap();
        let (cfg, tls) = config(&format!("host=dual.invalid port={port} user=me sslmode=prefer")).unwrap();
        let (client, plain) = connect_client_with(
            &cfg,
            &HostPasswords::new(),
            &tls,
            false,
            |_, _| Ok(vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)]),
            None,
        )
        .unwrap();
        assert!(plain);
        drop(client);
        server.join().unwrap();

        // Multi-host: host 1 fails TLS handshake, host 2 rejects password (`28P01`). The login
        // refusal (`DataError::Login`) must not be hidden by the earlier TLS error.
        let tls_reject = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let tls_port = tls_reject.local_addr().unwrap().port();
        let t1 = std::thread::Builder::new()
            .spawn(move || {
                let mut stream = accept_within(&tls_reject, Duration::from_secs(5));
                let mut req = [0u8; 8];
                let _ = stream.read_exact(&mut req);
                let _ = stream.write_all(b"S");
                let _ = stream.write_all(b"not-tls\r\n");
            })
            .unwrap();
        let login_reject = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let login_port = login_reject.local_addr().unwrap().port();
        let t2 = std::thread::Builder::new()
            .spawn(move || {
                let mut stream = accept_within(&login_reject, Duration::from_secs(5));
                let mut req = [0u8; 8];
                let _ = stream.read_exact(&mut req);
                let _ = stream.write_all(b"N");
                read_startup(&mut stream);
                let _ = stream.write_all(&pg_error_response("28P01", "password authentication failed"));
            })
            .unwrap();
        let (cfg, tls) = config(&format!("hostaddr=127.0.0.1,127.0.0.1 port={tls_port},{login_port} user=me sslmode=prefer")).unwrap();
        let err = connect_client_with(&cfg, &HostPasswords::new(), &tls, false, default_resolve, None).err().unwrap();
        t1.join().unwrap();
        t2.join().unwrap();
        assert!(matches!(err, DataError::Login(_)), "expected DataError::Login, got: {err:?}");
    }

    #[test]
    fn login_error_survives_later_session_init_disconnect() {
        use std::io::{Read, Write};
        let auth_fail = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port1 = auth_fail.local_addr().unwrap().port();
        let s1 = std::thread::Builder::new()
            .spawn(move || {
                let mut stream = accept_within(&auth_fail, Duration::from_secs(5));
                read_startup(&mut stream);
                let _ = stream.write_all(&pg_error_response("28P01", "password authentication failed"));
            })
            .unwrap();
        let init_drop = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port2 = init_drop.local_addr().unwrap().port();
        let s2 = std::thread::Builder::new()
            .spawn(move || {
                let mut stream = accept_within(&init_drop, Duration::from_secs(5));
                read_startup(&mut stream);
                // AuthenticationOk + ReadyForQuery, then disconnect when session init query arrives.
                let _ = stream.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 0, b'Z', 0, 0, 0, 5, b'I']);
                let mut q = [0u8; 1];
                let _ = stream.read(&mut q);
            })
            .unwrap();
        let (cfg, tls) = config(&format!("hostaddr=127.0.0.1,127.0.0.1 port={port1},{port2} user=me sslmode=disable")).unwrap();
        let err = connect_client_with(&cfg, &HostPasswords::new(), &tls, false, default_resolve, None).err().unwrap();
        s1.join().unwrap();
        s2.join().unwrap();
        assert!(matches!(err, DataError::Login(_)), "expected DataError::Login, got: {err:?}");
    }

    #[test]
    fn unsupported_auth_error_survives_later_connection_refused() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::Builder::new()
            .spawn(move || {
                let mut stream = accept_within(&listener, Duration::from_secs(5));
                read_startup(&mut stream);
                // AuthenticationKerberosV5 ('R', len=8, code=2)
                let _ = stream.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 2]);
            })
            .unwrap();
        let dead = closed_port();
        let (cfg, tls) = config(&format!("hostaddr=127.0.0.1,127.0.0.1 port={port},{dead} user=me sslmode=disable")).unwrap();
        let err = connect_client_with(&cfg, &HostPasswords::new(), &tls, false, default_resolve, None).err().unwrap();
        server.join().unwrap();
        let msg = err.to_string();
        assert!(msg.contains("authentication error"), "expected auth error, got: {msg}");
    }

    #[test]
    fn a_walk_on_a_one_client_connection_opens_a_read_only_one() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (cfg, tls) = config(&format!("host=127.0.0.1 port={port} user=me dbname=gis sslmode=disable connect_timeout=5")).unwrap();
        // A connection that saves: a pool of one client.
        let conn = Conn::new(cfg, tls, true, true, None);
        std::thread::scope(|s| {
            // The closure's own, so a panic drops it and the walk isn't left connecting.
            let listener = listener;
            let conn = &conn;
            let (held, holding) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel::<()>();
            // Takes the pool's one slot and keeps it until released, as a busy client would.
            let holder = std::thread::Builder::new()
                .spawn_scoped(s, move || {
                    let taken = conn.clients.take(|| {
                        let _ = held.send(());
                        let _ = released.recv();
                        Err(DataError::Format("released".into()))
                    });
                    taken.is_err()
                })
                .unwrap();
            holding.recv().unwrap();
            let walk = std::thread::Builder::new().spawn_scoped(s, move || conn.walk(|_, _| Ok(()))).unwrap();
            // The walk's own connection: what it sends to set up its session.
            let session = super::super::client_pool::accepted_within(&listener, Duration::from_secs(10)).map(|mut stream| {
                read_startup(&mut stream);
                let _ = stream.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 0, b'Z', 0, 0, 0, 5, b'I']);
                let mut header = [0u8; 5];
                let _ = stream.read_exact(&mut header);
                let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
                let mut sql = vec![0u8; len.saturating_sub(4).min(4096)];
                let _ = stream.read_exact(&mut sql);
                String::from_utf8_lossy(&sql).into_owned()
            });
            // That connection is closed, which refuses it. The slot is freed before anything can
            // panic: the scope waits for the walk.
            drop(release);
            assert!(holder.join().unwrap());
            // The pool's client, which connects in turn: refused too.
            let pooled = super::super::client_pool::accepted_within(&listener, Duration::from_secs(10)).map(drop).is_some();
            drop(listener);
            let walked = walk.join().unwrap();
            let session = session.expect("the walk waited for the pool's one client without connecting on its own");
            assert!(session.contains("SET default_transaction_read_only = on"), "{session}");
            assert!(pooled, "refused a client of its own, the walk didn't go on to the pool's");
            assert!(walked.is_err());
        });
    }

    /// Writes a PostgreSQL wire message with type `tag` and `body`.
    fn pg_msg(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(5 + body.len());
        out.push(tag);
        out.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    /// Reads the next PostgreSQL frontend message `(tag, payload)` from `stream`.
    fn pg_read_msg(stream: &mut std::net::TcpStream) -> Option<(u8, Vec<u8>)> {
        use std::io::Read;
        let mut hdr = [0u8; 5];
        stream.read_exact(&mut hdr).ok()?;
        let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
        let mut body = vec![0u8; len.saturating_sub(4)];
        stream.read_exact(&mut body).ok()?;
        Some((hdr[0], body))
    }

    /// Serves a fake PostgreSQL session that answers session setup, transactions,
    /// `pg_control_system()` with `(sys_id, db_name)`, and extended-query cleanup.
    fn serve_pg_identity(stream: &mut std::net::TcpStream, sys_id: &str, db_name: &str) {
        use std::io::Write;
        read_startup(stream);
        let _ = stream.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 0, b'Z', 0, 0, 0, 5, b'I']);
        let mut in_tx = false;
        while let Some((tag, body)) = pg_read_msg(stream) {
            match tag {
                b'Q' => {
                    let sql = String::from_utf8_lossy(&body);
                    let reply = if sql.contains("START TRANSACTION") || sql.contains("BEGIN") {
                        in_tx = true;
                        b"START TRANSACTION\0".as_slice()
                    } else if sql.contains("COMMIT") {
                        in_tx = false;
                        b"COMMIT\0".as_slice()
                    } else if sql.contains("ROLLBACK") {
                        in_tx = false;
                        b"ROLLBACK\0".as_slice()
                    } else {
                        b"SET\0".as_slice()
                    };
                    let mut out = pg_msg(b'C', reply);
                    out.extend_from_slice(&pg_msg(b'Z', &[if in_tx { b'T' } else { b'I' }]));
                    let _ = stream.write_all(&out);
                }
                b'P' => {
                    let _ = stream.write_all(&pg_msg(b'1', &[]));
                }
                b'D' => {
                    let mut row_desc = 2u16.to_be_bytes().to_vec();
                    for name in [b"system_identifier\0".as_slice(), b"current_database\0".as_slice()] {
                        row_desc.extend_from_slice(name);
                        row_desc.extend_from_slice(&0u32.to_be_bytes()); // table oid
                        row_desc.extend_from_slice(&0u16.to_be_bytes()); // column attr
                        row_desc.extend_from_slice(&25u32.to_be_bytes()); // TEXT oid
                        row_desc.extend_from_slice(&(-1i16).to_be_bytes()); // typlen
                        row_desc.extend_from_slice(&(-1i32).to_be_bytes()); // typmod
                        row_desc.extend_from_slice(&0u16.to_be_bytes()); // text format
                    }
                    let mut out = pg_msg(b't', &0u16.to_be_bytes());
                    out.extend_from_slice(&pg_msg(b'T', &row_desc));
                    let _ = stream.write_all(&out);
                }
                b'B' => {
                    let _ = stream.write_all(&pg_msg(b'2', &[]));
                }
                b'E' => {
                    let mut row = 2u16.to_be_bytes().to_vec();
                    for val in [sys_id.as_bytes(), db_name.as_bytes()] {
                        row.extend_from_slice(&(val.len() as i32).to_be_bytes());
                        row.extend_from_slice(val);
                    }
                    let mut out = pg_msg(b'D', &row);
                    out.extend_from_slice(&pg_msg(b'C', b"SELECT 1\0"));
                    let _ = stream.write_all(&out);
                }
                b'C' => {
                    let _ = stream.write_all(&pg_msg(b'3', &[]));
                }
                b'S' => {
                    let _ = stream.write_all(&pg_msg(b'Z', &[if in_tx { b'T' } else { b'I' }]));
                }
                b'X' => break,
                _ => {}
            }
        }
    }

    #[test]
    fn a_walk_client_on_another_server_falls_back_to_the_pool() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (cfg, tls) = config(&format!("host=127.0.0.1 port={port} user=me dbname=gis sslmode=disable connect_timeout=5")).unwrap();
        let conn = Conn::new(cfg, tls, true, true, None);
        *conn.server_id.lock().unwrap() = Some(Some("111:gis".into()));

        // Mismatch: dedicated client lands on cluster 222 while cached identity is 111.
        // The walk must not invoke `f` on cluster 222 and must fall back to the pool.
        let called = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            let listener = &listener;
            let conn = &conn;
            let called = &called;
            let server = std::thread::Builder::new()
                .spawn_scoped(s, move || {
                    let mut own = super::super::client_pool::accepted_within(listener, Duration::from_secs(10)).unwrap();
                    serve_pg_identity(&mut own, "222", "gis");
                    drop(own);
                    // Fallback pooled client connects next; refuse it to confirm fallback happened.
                    super::super::client_pool::accepted_within(listener, Duration::from_secs(10)).map(drop).is_some()
                })
                .unwrap();
            let res = conn.walk(|_, _| {
                called.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
            assert!(server.join().unwrap(), "mismatched dedicated client did not fall back to the pool");
            assert_eq!(called.load(Ordering::SeqCst), 0, "callback must not run on a mismatched server");
            assert!(res.is_err());
        });

        // Match: dedicated client reports 111:gis and runs `f` without touching the pool.
        std::thread::scope(|s| {
            let listener = &listener;
            let conn = &conn;
            let called = &called;
            let server = std::thread::Builder::new()
                .spawn_scoped(s, move || {
                    let mut own = super::super::client_pool::accepted_within(listener, Duration::from_secs(10)).unwrap();
                    serve_pg_identity(&mut own, "111", "gis");
                    drop(own);
                })
                .unwrap();
            let res = conn.walk(|_, _| {
                called.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
            server.join().unwrap();
            assert!(res.is_ok(), "{res:?}");
            assert_eq!(called.load(Ordering::SeqCst), 1);
            assert_eq!(conn.clients.out(), 0);
        });
    }

    #[test]
    fn only_a_lasting_refusal_of_the_identity_is_kept() {
        use postgres::error::SqlState;
        assert!(never_says_identity(Some(&SqlState::INSUFFICIENT_PRIVILEGE)) && never_says_identity(Some(&SqlState::UNDEFINED_FUNCTION)));
        assert!(!never_says_identity(Some(&SqlState::QUERY_CANCELED)) && !never_says_identity(None));
    }

    /// Another client taking the connection to another server while a walk hands on rows, or after a
    /// read, doesn't change where those rows are said to come from.
    #[test]
    fn rows_keep_the_server_they_were_read_from() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (cfg, tls) = config(&format!("host=127.0.0.1 port={port} user=me dbname=gis sslmode=disable connect_timeout=5")).unwrap();
        // A pool of two whatever the machine, which first reaches cluster 111, then 222.
        let mut conn = Conn::new(cfg, tls, true, false, None);
        conn.clients = Pool::new(2, None);
        let src = PostgisSource { conn: Arc::new(conn), ..source("POINT") };
        let listener = &listener;
        std::thread::scope(|s| {
            // Taken in, so that its clients close at the end of this block, which ends their servers.
            let src = src;
            let conn = src.conn.clone();
            let _server = std::thread::Builder::new()
                .spawn_scoped(s, move || {
                    for id in ["111", "222"] {
                        let Some(mut client) = super::super::client_pool::accepted_within(listener, Duration::from_secs(10)) else {
                            return;
                        };
                        std::thread::Builder::new().spawn_scoped(s, move || serve_pg_identity(&mut client, id, "gis")).unwrap();
                    }
                })
                .unwrap();
            let walked = conn.walk(|_, on| {
                let before = on.server_id.map(str::to_string);
                drop(conn.lease()?);
                Ok((before, on.server_id.map(str::to_string), conn.cached_server_identity()))
            });
            let id = |id: &str| Some(id.to_string());
            assert_eq!(walked.unwrap(), (id("111:gis"), id("111:gis"), id("222:gis")));
            // The source's own walk, now on 222, and the connection gone elsewhere since.
            let narrowed = src.clone();
            let rows = src.postgis_rows_server().unwrap();
            assert_eq!(rows.read_from(), None);
            narrowed.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap();
            *conn.server_id.lock().unwrap() = Some(Some("333:gis".into()));
            assert_eq!(rows.read_from(), Some(id("222:gis")));
            assert_eq!(src.postgis_server_id(), id("333:gis"));
            // Rows from two servers are from none that can be named.
            rows.note(id("222:gis"));
            assert_eq!(rows.read_from(), Some(id("222:gis")));
            rows.note(id("111:gis"));
            rows.note(id("111:gis"));
            assert_eq!(rows.read_from(), Some(None));
        });
    }

    #[test]
    fn connect_client_resolves_hosts_lazily() {
        use std::io::Write;
        // Multi-host: host 1 is attempted before host 2 is resolved (an eager implementation
        // would log resolve:two.invalid before attempt:one.invalid).
        let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port1 = listener.local_addr().unwrap().port();
        let server_events = events.clone();
        let server = std::thread::Builder::new()
            .spawn(move || {
                let mut stream = accept_within(&listener, Duration::from_secs(5));
                read_startup(&mut stream);
                server_events.lock().unwrap().push("attempt:one.invalid".into());
                // Drop stream so client receives EOF and moves on to host 2.
            })
            .unwrap();
        let dead = closed_port();
        let (multi_cfg, multi_tls) = config(&format!("host=one.invalid,two.invalid port={port1},{dead} user=me sslmode=disable")).unwrap();
        let _ = connect_client_with(
            &multi_cfg,
            &HostPasswords::new(),
            &multi_tls,
            false,
            |name, _| {
                events.lock().unwrap().push(format!("resolve:{name}"));
                Ok(vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)])
            },
            None,
        );
        server.join().unwrap();
        assert_eq!(*events.lock().unwrap(), vec!["resolve:one.invalid", "attempt:one.invalid", "resolve:two.invalid"]);

        // Single-host: only the configured host is resolved.
        let listener2 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port2 = listener2.local_addr().unwrap().port();
        let server2 = std::thread::Builder::new()
            .spawn(move || {
                let mut stream = accept_within(&listener2, Duration::from_secs(5));
                read_startup(&mut stream);
                let _ = stream.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 2]);
            })
            .unwrap();
        let (single_cfg, single_tls) = config(&format!("host=first.invalid port={port2} user=me sslmode=disable")).unwrap();
        let mut seen_single = Vec::new();
        let _ = connect_client_with(
            &single_cfg,
            &HostPasswords::new(),
            &single_tls,
            false,
            |name, p| {
                seen_single.push((name.to_string(), p));
                Ok(vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)])
            },
            None,
        );
        server2.join().unwrap();
        assert_eq!(seen_single, vec![("first.invalid".to_string(), port2)]);
    }

    #[test]
    fn multi_host_pgpass_scopes_passwords_to_matching_host() {
        use std::io::{Read, Write};
        let host_a = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port_a = host_a.local_addr().unwrap().port();
        let host_b = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port_b = host_b.local_addr().unwrap().port();
        let pgpass_text = format!("a.invalid:{port_a}:gis:me:secret-for-a\n");

        let (cfg, tls) = config(&format!("host=a.invalid,b.invalid port={port_a},{port_b} dbname=gis user=me sslmode=disable")).unwrap();
        let host_passwords = pgpass_for_hosts_in(&pgpass_text, &cfg);
        assert_eq!(host_passwords.get(&("a.invalid".into(), port_a)).map(String::as_str), Some("secret-for-a"));
        assert!(!host_passwords.contains_key(&("b.invalid".into(), port_b)));

        let saw_a_pw = Arc::new(Mutex::new(None::<String>));
        let saw_b_pw = Arc::new(Mutex::new(None::<String>));
        let saw_a_clone = saw_a_pw.clone();
        let s_a = std::thread::Builder::new()
            .spawn(move || {
                let mut stream = accept_within(&host_a, Duration::from_secs(5));
                read_startup(&mut stream);
                // AuthenticationCleartextPassword ('R', len=8, code=3)
                let _ = stream.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 3]);
                let mut tag = [0u8; 5];
                if stream.read_exact(&mut tag).is_ok() && tag[0] == b'p' {
                    let len = u32::from_be_bytes([tag[1], tag[2], tag[3], tag[4]]) as usize;
                    let mut pw = vec![0u8; len.saturating_sub(4)];
                    if stream.read_exact(&mut pw).is_ok() {
                        *saw_a_clone.lock().unwrap() = Some(String::from_utf8_lossy(&pw).trim_end_matches('\0').to_string());
                    }
                }
                let _ = stream.write_all(&pg_error_response("28P01", "password authentication failed"));
            })
            .unwrap();
        let saw_b_clone = saw_b_pw.clone();
        let s_b = std::thread::Builder::new()
            .spawn(move || {
                let mut stream = accept_within(&host_b, Duration::from_secs(5));
                read_startup(&mut stream);
                // Request cleartext password: client has no password for host B, so it must fail
                // with password missing instead of sending host A's secret.
                let _ = stream.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 3]);
                let mut buf = [0u8; 64];
                if let Ok(n) = stream.read(&mut buf)
                    && n > 0
                {
                    *saw_b_clone.lock().unwrap() = Some(String::from_utf8_lossy(&buf[..n]).to_string());
                }
            })
            .unwrap();

        let err = connect_client_with(
            &cfg,
            &host_passwords,
            &tls,
            false,
            |_, _| Ok(vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)]),
            None,
        )
        .err()
        .unwrap();
        s_a.join().unwrap();
        s_b.join().unwrap();
        assert_eq!(saw_a_pw.lock().unwrap().as_deref(), Some("secret-for-a"));
        assert!(saw_b_pw.lock().unwrap().is_none(), "host B must never receive host A's password");
        assert!(matches!(err, DataError::Login(_)), "expected DataError::Login, got: {err:?}");

        // Overlapping host passwords redact against the original message so a shorter prefix
        // cannot expose a longer password's tail.
        let mut overlapping = HostPasswords::new();
        overlapping.insert(("a.invalid".into(), 5432), "prefix-".into());
        overlapping.insert(("b.invalid".into(), 5432), "prefix-sensitive-tail".into());
        let masked = redacted_with(&cfg, &overlapping, DataError::Login("rejected prefix-sensitive-tail for user".into()));
        assert!(matches!(masked, DataError::Login(_)));
        assert_eq!(masked.to_string(), "rejected ******** for user");

        // Self-overlapping secrets are also masked across every overlapping match.
        let self_overlap = DataError::Format("echo ababababa end".into()).redact_secrets(&["ababa"]);
        assert_eq!(self_overlap.to_string(), "echo ******** end");

        // An explicit non-empty password in the DSN is kept over host_passwords, while an empty
        // `password=''` falls back to host_passwords as in libpq.
        for (dsn_pw, expected) in [("from-dsn", "from-dsn"), ("''", "from-pgpass")] {
            let host_c = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port_c = host_c.local_addr().unwrap().port();
            let saw_c_pw = Arc::new(Mutex::new(None::<String>));
            let saw_c_clone = saw_c_pw.clone();
            let s_c = std::thread::Builder::new()
                .spawn(move || {
                    let mut stream = accept_within(&host_c, Duration::from_secs(5));
                    read_startup(&mut stream);
                    let _ = stream.write_all(&[b'R', 0, 0, 0, 8, 0, 0, 0, 3]);
                    let mut tag = [0u8; 5];
                    if stream.read_exact(&mut tag).is_ok() && tag[0] == b'p' {
                        let len = u32::from_be_bytes([tag[1], tag[2], tag[3], tag[4]]) as usize;
                        let mut pw = vec![0u8; len.saturating_sub(4)];
                        if stream.read_exact(&mut pw).is_ok() {
                            *saw_c_clone.lock().unwrap() = Some(String::from_utf8_lossy(&pw).trim_end_matches('\0').to_string());
                        }
                    }
                    let _ = stream.write_all(&pg_error_response("28P01", "password authentication failed"));
                })
                .unwrap();
            let (dsn_pw_cfg, dsn_pw_tls) =
                config(&format!("host=c.invalid port={port_c} dbname=gis user=me password={dsn_pw} sslmode=disable")).unwrap();
            let mut pgpass_for_c = HostPasswords::new();
            pgpass_for_c.insert(("c.invalid".into(), port_c), "from-pgpass".into());
            let _ = connect_client_with(
                &dsn_pw_cfg,
                &pgpass_for_c,
                &dsn_pw_tls,
                false,
                |_, _| Ok(vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)]),
                None,
            );
            s_c.join().unwrap();
            assert_eq!(saw_c_pw.lock().unwrap().as_deref(), Some(expected));
        }
    }

    #[test]
    fn load_balance_hosts_random_shuffles_and_preserves_host_port_pairs() {
        let dsn = "postgresql://me@a:5433,b:5434,c:5435,d:5436/db?sslmode=disable&load_balance_hosts=disable";
        let (disabled, _) = config(dsn).unwrap();
        let specs = host_specs(&disabled);
        let pairs: Vec<_> = specs
            .iter()
            .filter_map(|s| match s {
                HostSpec::Tcp { name, port } => Some((*name, *port)),
                _ => None,
            })
            .collect();
        assert_eq!(pairs, vec![("a", 5433), ("b", 5434), ("c", 5435), ("d", 5436)]);

        // Keyword connection string honors load_balance_hosts=disable, random, and rejects invalid values.
        let (kw_default, _) = config("host=a,b port=5433,5434 user=me sslmode=disable").unwrap();
        assert_eq!(kw_default.get_load_balance_hosts(), postgres::config::LoadBalanceHosts::Disable);
        let (kw_disable, _) = config("host=a,b port=5433,5434 user=me sslmode=disable load_balance_hosts=disable").unwrap();
        assert_eq!(kw_disable.get_load_balance_hosts(), postgres::config::LoadBalanceHosts::Disable);
        let (kw_random, _) = config("host=a,b,c,d port=5433,5434,5435,5436 user=me sslmode=disable load_balance_hosts=random").unwrap();
        assert_eq!(kw_random.get_load_balance_hosts(), postgres::config::LoadBalanceHosts::Random);
        assert!(config("host=a,b user=me load_balance_hosts=bogus").is_err());

        let (randomized, _) = config(&dsn.replace("load_balance_hosts=disable", "load_balance_hosts=random")).unwrap();
        assert_eq!(randomized.get_load_balance_hosts(), postgres::config::LoadBalanceHosts::Random);
        let expected_set: std::collections::BTreeSet<_> = pairs.into_iter().collect();
        for cfg in [&randomized, &kw_random] {
            let mut distinct_orders = std::collections::BTreeSet::new();
            for seed in 0..8u64 {
                let got: Vec<_> = planned_hosts(cfg, Some(seed))
                    .iter()
                    .filter_map(|(item, _)| match item {
                        HostSpec::Tcp { name, port } => Some((*name, *port)),
                        _ => None,
                    })
                    .collect();
                assert_eq!(got.iter().copied().collect::<std::collections::BTreeSet<_>>(), expected_set);
                distinct_orders.insert(got);
            }
            assert!(distinct_orders.len() > 1, "expected random shuffling across seeds");
        }

        // Per-host resolved addresses also shuffle under Random.
        let spec = HostSpec::Tcp { name: "multi", port: 5432 };
        let mut ip_orders = std::collections::BTreeSet::new();
        for seed in 0..8u64 {
            let got: Vec<_> = resolve_host_candidates(
                &randomized,
                &spec,
                &mut |_, _| {
                    Ok(vec![
                        "127.0.0.1".parse().unwrap(),
                        "127.0.0.2".parse().unwrap(),
                        "127.0.0.3".parse().unwrap(),
                        "127.0.0.4".parse().unwrap(),
                    ])
                },
                Some(seed),
            )
            .into_iter()
            .map(|c| c.get_hostaddrs()[0])
            .collect();
            ip_orders.insert(got);
        }
        assert!(ip_orders.len() > 1, "expected per-host address shuffling across seeds");
    }

    #[test]
    fn stored_change_handles_nan_and_cleared_geometry() {
        let sent = Feature::new(1, None, vec![Value::Float(f64::NAN), Value::Text("a".into())]);
        let same = Feature::new(1, None, vec![Value::Float(f64::NAN), Value::Text("a".into())]);
        assert!(stored_change(same, &sent, &[Some(0), Some(1)], None, false).is_none());

        let cleared = Feature::new(1, None, vec![Value::Float(f64::NAN), Value::Text("a".into())]);
        let change = stored_change(cleared, &sent, &[Some(0), Some(1)], None, true).unwrap();
        assert_eq!(change.shape, Some(None));
        assert!(change.values.is_empty());

        let mut field = Field::new("seen", FieldType::DateTime);
        let wall = Value::DateTime(crate::date::DateTime::parse("2026-01-05T08:00:00").unwrap());
        assert_eq!(expected_date_time(wall.view(), &field, "timestamp with time zone").unwrap().to_string(), "2026-01-05T08:00:00Z");
        field.zone = crate::Zone::find("America/Chicago");
        assert_eq!(expected_date_time(wall.view(), &field, "timestamp with time zone").unwrap().to_string(), "2026-01-05T14:00:00Z");
        let offset = Value::DateTime(crate::date::DateTime::parse("2026-01-05T10:00:00+02:00").unwrap());
        assert_eq!(expected_date_time(offset.view(), &field, "timestamp with time zone").unwrap().to_string(), "2026-01-05T08:00:00Z");
        assert_eq!(expected_date_time(offset.view(), &field, "timestamp without time zone").unwrap().to_string(), "2026-01-05T10:00:00");
    }
}
