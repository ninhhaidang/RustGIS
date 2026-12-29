//! SQL Server and Azure SQL spatial tables and views, read live on the desktop.
//!
//! The pure-Rust TDS client uses verified TLS by default. A small private runtime serializes
//! bounded reads; geometry and geography arrive as linearized WKB, longitude first. Sampling
//! and keyless ids use server-side row numbers, so only the kept rows cross the network.

use super::pg_where::{self, Dialect, Kind};
use super::{Batch, Family, FeatureSource, Narrowed, Reproject, Request, SourceInfo, clamp_limit, stride};
use crate::{DataError, Feature, Field, FieldType, GeometryType, Result, Value, wkb};
use rustgis_geom::Extent;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::time::Duration;
use tiberius::{ColumnData, Row};
use tokio_util::compat::TokioAsyncWriteCompatExt;

const STATEMENT_TIMEOUT: u64 = 120;
const PROBE_TIMEOUT: u64 = 10;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a walk waits for the server's next row ([`Conn::walk`]): the statement timeout. The
/// client also bounds each wait for the server's next response by it (`command_timeout` in
/// [`open_client`]), so a longer wait here would never be reached.
const WALK_IDLE: Duration = Duration::from_secs(STATEMENT_TIMEOUT);
const MAX_CONNECT_TIMEOUT_SECS: u64 = 300;
const EXACT_COUNT_BELOW: u64 = 2_000_000;
const EXTENT_SAMPLE: usize = 20_000;
const LIST_LIMIT: usize = 10_000;
const DEFAULT_PORT: u16 = 1433;

// The enterprise geodatabase catalog, read with this module's private connection helpers.
#[path = "sqlserver_gdb.rs"]
mod gdb;
pub use gdb::{GdbListing, geodatabase_tables, read_table};

/// The most rows of a registered table [`read_table`] is asked for when the table is added whole.
pub const MAX_EDITABLE: usize = 100_000;

// ---------------------------------------------------------------------------------------------
// Connection addresses

pub use super::msconn::{database_name, is_address, split_password};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Login {
    Sql(String),
    Windows(String),
    Integrated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encrypt {
    Required,
    Strict,
    Off,
}

#[derive(Clone, Debug, PartialEq)]
struct Config {
    host: String,
    port: Option<u16>,
    instance: Option<String>,
    login: Login,
    database: Option<String>,
    encrypt: Encrypt,
    trust_cert: bool,
    ca: Option<PathBuf>,
    hostname_in_certificate: Option<String>,
    connect_timeout: Duration,
}

fn config(address: &str) -> Result<Config> {
    let bad = |m: &str| DataError::Format(format!("the connection: {m}"));
    let (public, _) = split_password(address).ok_or_else(|| bad("not a mssql:// address"))?;
    let (_, rest) = public.split_once("://").ok_or_else(|| bad("not a mssql:// address"))?;
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (user, hostport) = match super::pgconn::userinfo_end(rest) {
        Some(at) => (super::pgconn::percent_decode(rest.get(..at).unwrap_or("")), rest.get(at + 1..).unwrap_or("")),
        None => (String::new(), rest),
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
    let port = port.filter(|p| !p.is_empty()).map(|p| p.parse::<u16>().map_err(|_| bad(&format!("port '{p}'")))).transpose()?;
    let mut c = Config {
        host: if host.is_empty() { "localhost".into() } else { host },
        port,
        instance: None,
        login: if user.is_empty() {
            Login::Integrated
        } else if user.contains('\\') {
            Login::Windows(user)
        } else {
            Login::Sql(user)
        },
        database: database_name(&public),
        encrypt: Encrypt::Required,
        trust_cert: false,
        ca: None,
        hostname_in_certificate: None,
        connect_timeout: CONNECT_TIMEOUT,
    };
    for kv in query.split('&').filter(|kv| !kv.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        let v = super::pgconn::percent_decode(v);
        match k.to_ascii_lowercase().replace('_', "-").as_str() {
            "encrypt" => {
                c.encrypt = match v.to_ascii_lowercase().as_str() {
                    "true" | "yes" | "mandatory" | "required" => Encrypt::Required,
                    "strict" => Encrypt::Strict,
                    "false" | "no" | "optional" => Encrypt::Off,
                    _ => return Err(bad(&format!("encrypt '{v}'"))),
                }
            }
            "trust-server-certificate" | "trustservercertificate" => {
                c.trust_cert = match v.to_ascii_lowercase().as_str() {
                    "true" | "yes" | "1" => true,
                    "false" | "no" | "0" => false,
                    _ => return Err(bad(&format!("trust-server-certificate '{v}'"))),
                }
            }
            "ca" | "ssl-ca" | "trust-server-certificate-ca" => c.ca = Some(v.into()),
            "hostname-in-certificate" => c.hostname_in_certificate = Some(v),
            "instance" => c.instance = Some(v),
            "connect-timeout" => {
                if let Ok(s) = v.trim().parse::<u64>()
                    && s > 0
                {
                    c.connect_timeout = Duration::from_secs(s.min(MAX_CONNECT_TIMEOUT_SECS));
                }
            }
            _ => {}
        }
    }
    if c.port.is_none() && c.instance.is_none() {
        c.port = Some(DEFAULT_PORT);
    }
    Ok(c)
}

// ---------------------------------------------------------------------------------------------
// Connections

type Client = tiberius::Client<tokio_util::compat::Compat<tokio::net::TcpStream>>;

/// A shared connection; statements run one at a time on its private runtime, but for a walk's,
/// which has a client of its own ([`Conn::walk`]).
pub struct Conn {
    config: Config,
    password: Option<String>,
    major: u32,
    schema: String,
    compatibility: u32,
    rt: tokio::runtime::Runtime,
    client: Mutex<Option<Client>>,
    /// The database's geodatabase catalog, read on first use.
    geodatabase: OnceLock<Option<Arc<super::geodatabase::Catalog>>>,
    /// Why the geodatabase's catalog couldn't be read, last time it was tried.
    geodatabase_problem: Mutex<Option<String>>,
}

fn err(e: tiberius::error::Error) -> DataError {
    match e {
        tiberius::error::Error::Server(t) if t.code() == 18456 => DataError::Login(t.message().to_string()),
        tiberius::error::Error::Server(t) => DataError::Format(t.message().to_string()),
        tiberius::error::Error::Tls(m) if untrusted_certificate(&m) => DataError::Format(UNTRUSTED_CERTIFICATE.into()),
        e => DataError::Format(e.to_string()),
    }
}

/// Why a server whose certificate this computer doesn't trust can't be reached, and what to do.
pub const UNTRUSTED_CERTIFICATE: &str = "the server's certificate isn't from an authority this computer trusts (SQL Server's own self-signed certificate is the usual reason). If this is your organisation's server, add trust-server-certificate=true to the connection's address and connect again";

/// Whether a TLS error says the server's certificate wasn't trusted (rather than, say, a protocol
/// mismatch): tiberius words it "the server's certificate was rejected", rustls "UnknownIssuer".
fn untrusted_certificate(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("unknownissuer") || m.contains("certificate was rejected") || m.contains("invalid peer certificate")
}

fn dropped(e: &tiberius::error::Error) -> bool {
    use std::io::ErrorKind as K;
    match e {
        tiberius::error::Error::Io { kind, .. } => {
            matches!(kind, K::BrokenPipe | K::ConnectionReset | K::ConnectionAborted | K::UnexpectedEof | K::NotConnected)
        }
        tiberius::error::Error::Server(t) => matches!(t.code(), 233 | 10054 | 10053),
        _ => false,
    }
}

fn broken(e: &tiberius::error::Error) -> bool {
    dropped(e) || !matches!(e, tiberius::error::Error::Server(_) | tiberius::error::Error::Conversion(_))
}

fn auth_method(login: &Login, password: Option<&str>) -> Result<tiberius::AuthMethod> {
    match login {
        Login::Sql(u) => Ok(tiberius::AuthMethod::sql_server(u, password.unwrap_or(""))),
        #[cfg(windows)]
        Login::Windows(u) => Ok(tiberius::AuthMethod::windows(u, password.unwrap_or(""))),
        #[cfg(windows)]
        Login::Integrated => Ok(tiberius::AuthMethod::Integrated),
        #[cfg(not(windows))]
        Login::Windows(_) => Err(DataError::Unsupported(
            "Windows logins (DOMAIN\\user) are supported on Windows: give a SQL Server login (mssql://user@host/database)".into(),
        )),
        #[cfg(not(windows))]
        Login::Integrated => Err(DataError::Format(
            "give a SQL Server login: mssql://user@host/database (signing in as the Windows user is supported on Windows)".into(),
        )),
    }
}

fn lookup_routing_host(host: &str) -> &str {
    let trimmed = host.trim();
    trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(trimmed)
}

fn normalize_routing_host(host: &str) -> &str {
    lookup_routing_host(host).trim_end_matches('.')
}

fn unmap_ipv4(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

fn same_routing_host(initial: &str, routed: &str) -> bool {
    // Keep DNS qualification (terminating dot vs search-relative name) distinct so
    // `sql.example.com.` and `sql.example.com` do not share an insecure exemption.
    // Tiberius maps an initial host of `.` to `localhost` when connecting.
    let raw_initial = lookup_routing_host(initial);
    let a = if raw_initial == "." { "localhost" } else { raw_initial };
    let b = lookup_routing_host(routed);
    if let (Ok(ip_a), Ok(ip_b)) = (a.parse::<IpAddr>(), b.parse::<IpAddr>()) {
        return unmap_ipv4(ip_a) == unmap_ipv4(ip_b);
    }
    a.eq_ignore_ascii_case(b)
}

fn is_forbidden_routing_ip(ip: IpAddr) -> bool {
    match unmap_ipv4(ip) {
        IpAddr::V4(v4) => {
            v4.is_unspecified()
                || v4.octets()[0] == 0
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                // Alibaba Cloud instance metadata endpoint.
                || v4 == Ipv4Addr::new(100, 100, 100, 200)
        }
        IpAddr::V6(v6) => {
            v6.is_unspecified()
                || v6.is_multicast()
                // IPv6 link-local (fe80::/10)
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                // AWS EC2 IPv6 instance metadata endpoint (fd00:ec2::254).
                || v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)
        }
    }
}

fn is_private_or_loopback_ip(ip: IpAddr) -> bool {
    match unmap_ipv4(ip) {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                // Shared address space / CGNAT (100.64.0.0/10) is not globally routable.
                || (a == 100 && (b & 0xc0) == 64)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                // Unique local IPv6 unicast (fc00::/7).
                || (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

fn is_public_ip(ip: IpAddr) -> bool {
    !is_forbidden_routing_ip(ip) && !is_private_or_loopback_ip(ip)
}

fn validate_routing_policy(config: &Config, routed_host: &str, routed_port: u16) -> std::result::Result<(), tiberius::error::Error> {
    if normalize_routing_host(routed_host).is_empty() || routed_port == 0 {
        return Err(tiberius::error::Error::Conversion("refusing SQL Server routing redirect with empty host or zero port".into()));
    }
    let same_host = same_routing_host(&config.host, routed_host);
    if !same_host && (config.encrypt == Encrypt::Off || config.trust_cert) {
        return Err(tiberius::error::Error::Conversion(
            "refusing cross-host SQL Server routing redirect when encryption is off or trust-server-certificate is enabled".into(),
        ));
    }
    Ok(())
}

fn validate_routing_addrs(
    initial_peer_ip: Option<IpAddr>,
    addrs: Vec<SocketAddr>,
) -> std::result::Result<Vec<SocketAddr>, tiberius::error::Error> {
    if addrs.is_empty() {
        return Err(tiberius::error::Error::Conversion("SQL Server routing host resolved to no addresses".into()));
    }
    // Fail closed if peer_addr() could not be read: treat unknown peer as public.
    let initial_is_public = initial_peer_ip.is_none_or(is_public_ip);
    for addr in &addrs {
        let ip = addr.ip();
        if is_forbidden_routing_ip(ip) {
            return Err(tiberius::error::Error::Conversion(
                format!("refusing SQL Server routing redirect to forbidden address {ip}").into(),
            ));
        }
        if initial_is_public && is_private_or_loopback_ip(ip) {
            return Err(tiberius::error::Error::Conversion(
                format!("refusing SQL Server routing redirect from public host to private or loopback address {ip}").into(),
            ));
        }
    }
    Ok(addrs)
}

async fn resolve_validated_routing_addrs(
    initial_peer_ip: Option<IpAddr>,
    host: &str,
    port: u16,
) -> std::result::Result<Vec<SocketAddr>, tiberius::error::Error> {
    // Preserve any terminating DNS dot so the system resolver does not expand search domains.
    let lookup_host = lookup_routing_host(host);
    let resolved: Vec<SocketAddr> = tokio::net::lookup_host((lookup_host, port)).await?.collect();
    validate_routing_addrs(initial_peer_ip, resolved)
}

async fn connect_routed_tcp(
    config: &Config,
    initial_peer_ip: Option<IpAddr>,
    host: &str,
    port: u16,
) -> std::result::Result<(tokio::net::TcpStream, String), tiberius::error::Error> {
    validate_routing_policy(config, host, port)?;
    let validated_addrs = resolve_validated_routing_addrs(initial_peer_ip, host, port).await?;
    // Connect to the pre-validated SocketAddrs directly to prevent DNS rebinding (TOCTOU).
    let tcp = tokio::net::TcpStream::connect(validated_addrs.as_slice()).await?;
    tcp.set_nodelay(true)?;
    Ok((tcp, normalize_routing_host(host).to_string()))
}

async fn open_client(config: &Config, password: Option<&str>) -> std::result::Result<Client, tiberius::error::Error> {
    let mut cfg = tiberius::Config::new();
    cfg.host(&config.host);
    if let Some(p) = config.port {
        cfg.port(p);
    }
    if let Some(i) = &config.instance {
        cfg.instance_name(i);
    }
    if let Some(d) = &config.database {
        cfg.database(d);
    }
    cfg.application_name("RustGIS");
    cfg.readonly(true);
    cfg.encryption(match config.encrypt {
        Encrypt::Required => tiberius::EncryptionLevel::Required,
        Encrypt::Strict => tiberius::EncryptionLevel::Strict,
        Encrypt::Off => tiberius::EncryptionLevel::Off,
    });
    if config.trust_cert {
        cfg.trust_cert();
    } else if let Some(ca) = &config.ca {
        cfg.trust_cert_ca(ca.display());
    }
    if let Some(h) = &config.hostname_in_certificate {
        cfg.hostname_in_certificate(h);
    }
    cfg.handshake_timeout(Some(config.connect_timeout));
    cfg.command_timeout(Some(Duration::from_secs(STATEMENT_TIMEOUT)));
    cfg.lossy_utf16_decoding(true);
    cfg.authentication(auth_method(&config.login, password).map_err(|e| tiberius::error::Error::Conversion(e.to_string().into()))?);
    let tcp = if config.instance.is_some() && config.port.is_none() {
        <tokio::net::TcpStream as tiberius::SqlBrowser>::connect_named(&cfg).await?
    } else {
        tokio::net::TcpStream::connect(cfg.get_addr()).await?
    };
    tcp.set_nodelay(true)?;
    let initial_peer_ip = tcp.peer_addr().ok().map(|a| a.ip());
    match Client::connect(cfg.clone(), tcp.compat_write()).await {
        Err(tiberius::error::Error::Routing { host, port }) => {
            let (tcp, routed_host) = connect_routed_tcp(config, initial_peer_ip, &host, port).await?;
            // Updating `cfg.host` sets tiberius's SNI and certificate hostname expectation to the
            // routed node (as Azure SQL gateway and multi-node AG redirects expect), unless the
            // caller pinned `hostname_in_certificate`. Cross-host redirects with `Encrypt::Off` or
            // `trust_cert` were already rejected above, so credentials only follow verified TLS.
            cfg.host(routed_host);
            cfg.port(port);
            Client::connect(cfg, tcp.compat_write()).await
        }
        result => result,
    }
}

async fn session(client: &mut Client) -> std::result::Result<(u32, String, u32), tiberius::error::Error> {
    // `CONCAT_NULL_YIELDS_NULL`: a database may turn it off (before SQL Server 2017), and then a
    // null text plus `N'.'` ([`pg_where`]'s comparisons) would be `'.'` instead of null.
    client.simple_query("SET NOCOUNT ON; SET LOCK_TIMEOUT 30000; SET CONCAT_NULL_YIELDS_NULL ON;").await?.into_results().await?;
    let rows = client.simple_query("SELECT CAST(SERVERPROPERTY('ProductMajorVersion') AS INT), SCHEMA_NAME(), (SELECT CAST(compatibility_level AS INT) FROM sys.databases WHERE database_id = DB_ID())").await?.into_first_result().await?;
    let major = rows.first().and_then(|r| int_of(at(r, 0))).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
    let schema = rows.first().and_then(|r| text_of(at(r, 1))).unwrap_or_else(|| "dbo".into());
    // Missing metadata must not enable geography windows on a legacy database.
    let compatibility = rows.first().and_then(|r| int_of(at(r, 2))).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
    Ok((major, schema, compatibility))
}

fn check_ca(config: &Config) -> Result<()> {
    if !config.trust_cert
        && let Some(ca) = &config.ca
    {
        super::read_ca_roots("ca", ca, super::CaDer::Extension)?;
    }
    Ok(())
}

/// The deadline includes TCP, TLS, authentication and session setup, also after a dropped client.
/// Cancel is looked at every 100 ms meanwhile.
fn open_on(rt: &tokio::runtime::Runtime, config: &Config, password: Option<&str>) -> Result<(Client, u32, String, u32)> {
    check_ca(config)?;
    rt.block_on(within(config.connect_timeout, async {
        let mut client = open_client(config, password).await?;
        let (major, schema, compatibility) = session(&mut client).await?;
        Ok((client, major, schema, compatibility))
    }))?
    .map_err(|_| DataError::Format(format!("couldn't connect within {} s", config.connect_timeout.as_secs())))?
    .map_err(|e| err(e).redact_secret(password.unwrap_or("")))
}

fn connect_blocking(config: &Config, password: Option<&str>) -> Result<(tokio::runtime::Runtime, Client, u32, String, u32)> {
    check_ca(config)?;
    super::tls_provider();
    let rt =
        tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().map_err(|e| DataError::Format(e.to_string()))?;
    let opened = open_on(&rt, config, password);
    let (rt, (client, major, schema, compatibility)) = or_let_go(rt, opened)?;
    Ok((rt, client, major, schema, compatibility))
}

/// `rt` with what it opened. After a failure it is let go without waiting: a name lookup runs on a
/// thread of its own that nothing can stop, and dropping the runtime would wait for its answer.
fn or_let_go<T>(rt: tokio::runtime::Runtime, opened: Result<T>) -> Result<(tokio::runtime::Runtime, T)> {
    match opened {
        Ok(opened) => Ok((rt, opened)),
        Err(e) => {
            rt.shutdown_background();
            Err(e)
        }
    }
}

impl Conn {
    /// `sql`'s rows, or `None` when they take longer than `secs`. Cancel is looked at every 100 ms
    /// of the wait. A statement given up either way closes its connection, as a walk's does
    /// ([`Conn::walk`]), and the next one opens another.
    fn query_within(&self, sql: &str, params: &[&str], secs: u64) -> Result<Option<Vec<Row>>> {
        let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
        for attempt in 0..2 {
            if guard.is_none() {
                *guard = Some(open_on(&self.rt, &self.config, self.password.as_deref())?.0);
            }
            let client = guard.as_mut().ok_or_else(|| DataError::Format("not connected".into()))?;
            let result = self.rt.block_on(within(Duration::from_secs(secs), async {
                let mut q = tiberius::Query::new(sql);
                for p in params {
                    q.bind(*p);
                }
                q.query(client).await?.into_first_result().await
            }));
            let result = match result {
                Ok(result) => result,
                Err(cancelled) => {
                    *guard = None;
                    return Err(cancelled);
                }
            };
            match result {
                Err(_) => {
                    *guard = None;
                    return Ok(None);
                }
                Ok(Ok(rows)) => return Ok(Some(rows)),
                Ok(Err(e)) if attempt == 0 && dropped(&e) => *guard = None,
                Ok(Err(e)) => {
                    if broken(&e) {
                        *guard = None;
                    }
                    return Err(err(e).redact_secret(self.password.as_deref().unwrap_or("")));
                }
            }
        }
        Err(DataError::Format("not connected".into()))
    }

    fn query(&self, sql: &str, params: &[&str]) -> Result<Vec<Row>> {
        self.query_within(sql, params, STATEMENT_TIMEOUT)?.ok_or_else(|| timed_out(STATEMENT_TIMEOUT))
    }

    /// Runs `sql`, binding `params`, and hands `row` each row as the server sends it, on a client
    /// of its own, opened for it and closed after, so reads of other layers go on meanwhile. When
    /// none opens (the server at its connection limit, say), it runs on the shared client, which
    /// those reads then wait for. The statement runs without the statement timeout: it fails
    /// instead once the server has sent nothing for `idle` while the walk waits for it, and only
    /// that waiting counts, not the work `row` does.
    /// Cancel is looked at every 100 ms of that waiting, and between rows by `row`. A walk that
    /// fails or is cancelled closes its connection, the client being dropped: TDS's own cancel
    /// isn't available, and the rest of the result would otherwise be read before the client's
    /// next statement. The server stops the statement once it finds the connection closed.
    fn walk(&self, sql: &str, params: &[&str], idle: Duration, mut row: impl FnMut(Row) -> Result<()>) -> Result<()> {
        let secret = self.password.as_deref().unwrap_or("");
        // Tokio lets threads `block_on` one current-thread runtime at once, so a shared client's
        // statements run beside this one. `progress::check()` runs right after the sign-in, so no
        // statement is sent if Cancel was pressed as it ended.
        if let Ok((mut own, ..)) = open_on(&self.rt, &self.config, self.password.as_deref()) {
            crate::progress::check()?;
            return self.walk_on(&mut own, sql, params, idle, &mut row).map_err(|failed| {
                match failed {
                    Walked::Dropped(e) => err(e),
                    Walked::Failed(e) => e,
                }
                .redact_secret(secret)
            });
        }
        crate::progress::check()?;
        let mut guard = self.client.lock().unwrap_or_else(|e| e.into_inner());
        for attempt in 0..2 {
            if guard.is_none() {
                *guard = Some(open_on(&self.rt, &self.config, self.password.as_deref())?.0);
            }
            let client = guard.as_mut().ok_or_else(|| DataError::Format("not connected".into()))?;
            let failed = match self.walk_on(client, sql, params, idle, &mut row) {
                Ok(()) => return Ok(()),
                // A client the server let go since its last statement is opened again, once.
                Err(Walked::Dropped(_)) if attempt == 0 => None,
                Err(Walked::Dropped(e)) => Some(err(e)),
                Err(Walked::Failed(e)) => Some(e),
            };
            *guard = None;
            if let Some(e) = failed {
                return Err(e.redact_secret(secret));
            }
        }
        Err(DataError::Format("not connected".into()))
    }

    /// [`Conn::walk`] on `client`.
    fn walk_on(
        &self,
        client: &mut Client,
        sql: &str,
        params: &[&str],
        idle: Duration,
        row: &mut impl FnMut(Row) -> Result<()>,
    ) -> std::result::Result<(), Walked> {
        use futures_core::Stream;
        let mut q = tiberius::Query::new(sql);
        for p in params {
            q.bind(*p);
        }
        let mut stream = match self.rt.block_on(awaited(q.query(client), idle)).map_err(Walked::Failed)? {
            Ok(stream) => stream,
            Err(e) if dropped(&e) => return Err(Walked::Dropped(e)),
            Err(e) => return Err(Walked::Failed(err(e))),
        };
        loop {
            let next = std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx));
            match self.rt.block_on(awaited(next, idle)).map_err(Walked::Failed)? {
                None => return Ok(()),
                Some(Err(e)) => return Err(Walked::Failed(err(e))),
                Some(Ok(item)) => {
                    if let Some(r) = item.into_row() {
                        row(r).map_err(Walked::Failed)?;
                    }
                }
            }
        }
    }
}

/// How a walk ([`Conn::walk_on`]) failed.
enum Walked {
    /// The server had let the client go before the statement started.
    Dropped(tiberius::error::Error),
    Failed(DataError),
}

/// Awaits `work` for at most `limit` (an elapsed error past it), looking at Cancel every 100 ms
/// meanwhile, which fails it.
async fn within<T>(
    limit: Duration,
    work: impl std::future::Future<Output = T>,
) -> Result<std::result::Result<T, tokio::time::error::Elapsed>> {
    awaited(tokio::time::timeout(limit, work), Duration::MAX).await
}

/// Awaits `work`, looking at Cancel every 100 ms meanwhile, and fails once it has waited `idle`.
async fn awaited<T>(work: impl std::future::Future<Output = T>, idle: Duration) -> Result<T> {
    crate::progress::check()?;
    let mut work = std::pin::pin!(work);
    let started = tokio::time::Instant::now();
    loop {
        if let Ok(done) = tokio::time::timeout(Duration::from_millis(100), work.as_mut()).await {
            return Ok(done);
        }
        crate::progress::check()?;
        if started.elapsed() >= idle {
            return Err(DataError::Format(format!("the server sent nothing for {} seconds", idle.as_secs())));
        }
    }
}

fn timed_out(secs: u64) -> DataError {
    DataError::Format(format!("the server took longer than {secs} s"))
}

type Live = (String, Option<String>, Weak<Conn>);
fn live() -> &'static Mutex<Vec<Live>> {
    static L: LazyLock<Mutex<Vec<Live>>> = LazyLock::new(Default::default);
    &L
}
fn integrated_ok() -> &'static Mutex<HashSet<String>> {
    static I: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
    &I
}

/// Shares a live connection. Project reopening sends only credentials supplied this session,
/// never SQLCMDPASSWORD or the Windows identity to an address not explicitly added this session.
pub fn connect(address: &str, ask: bool) -> Result<Arc<Conn>> {
    let conn = connect_with(address, ask, None)?;
    if ask {
        allow_integrated(address);
    }
    Ok(conn)
}

/// Lets projects opened later this session sign in to `address` as the Windows user, when that is
/// how it signs in: the user has added the database.
pub fn allow_integrated(address: &str) {
    if config(address).is_ok_and(|c| c.login == Login::Integrated) {
        integrated_ok().lock().unwrap_or_else(|e| e.into_inner()).insert(address.to_string());
    }
}

/// Connects to a database as the user adding it ([`connect`] with `ask`), with `password` when
/// given: one typed for this add, not whatever was remembered for the address since (another
/// add of it may have been asked for meanwhile). The add can still be cancelled, so signing in as
/// the Windows user isn't allowed for later opens until it lands ([`allow_integrated`]).
pub fn connect_given(address: &str, password: Option<&str>) -> Result<Arc<Conn>> {
    connect_with(address, true, password)
}

fn connect_with(address: &str, ask: bool, given: Option<&str>) -> Result<Arc<Conn>> {
    let config = config(address)?;
    let password = super::duckdb::password_for("sqlserver", address, ask, given);
    let _ = auth_method(&config.login, password.as_deref())?;
    if config.login == Login::Integrated && !ask && !integrated_ok().lock().unwrap_or_else(|e| e.into_inner()).contains(address) {
        return Err(DataError::Format("signing in as the Windows user needs the database added this session".into()));
    }
    let find = |live: &mut Vec<Live>| {
        live.retain(|(_, _, w)| w.strong_count() > 0);
        live.iter().find(|(a, p, _)| a == address && *p == password).and_then(|(_, _, w)| w.upgrade())
    };
    if let Some(c) = find(&mut live().lock().unwrap_or_else(|e| e.into_inner())) {
        return Ok(c);
    }
    let (rt, client, major, schema, compatibility) = connect_blocking(&config, password.as_deref())?;
    let mut live = live().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = find(&mut live) {
        return Ok(c);
    }
    let conn = Arc::new(Conn {
        config,
        password: password.clone(),
        major,
        schema,
        compatibility,
        rt,
        client: Mutex::new(Some(client)),
        geodatabase: OnceLock::new(),
        geodatabase_problem: Mutex::new(None),
    });
    live.push((address.to_string(), password, Arc::downgrade(&conn)));
    Ok(conn)
}

// ---------------------------------------------------------------------------------------------
// The geodatabase

/// The geodatabase the connection's database holds, read once per connection; None when it holds
/// none or the catalog isn't readable (the reason is kept for [`geodatabase_problem`], not
/// returned: the database then browses as plain SQL Server). A failure to tell whether there is
/// one at all is kept as the problem but not cached, so the next call asks again; Cancel is
/// neither kept nor cached.
pub fn geodatabase(conn: &Conn) -> Option<Arc<super::geodatabase::Catalog>> {
    if let Some(cached) = conn.geodatabase.get() {
        return cached.clone();
    }
    // One reader at a time, holding the problem: the catalog and why it is missing are then one
    // reader's answer, never one's catalog beside another's problem.
    let mut held = conn.geodatabase_problem.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = conn.geodatabase.get() {
        return cached.clone();
    }
    // The error texts come from `Conn::query`, which redacts the password.
    let (catalog, problem) = match gdb::detect_owner(conn) {
        Err(DataError::Cancelled) => return None,
        Err(e) => {
            *held = Some(e.to_string());
            return None;
        }
        Ok(None) => (None, None),
        Ok(Some(owner)) => match gdb::read_catalog(conn, &owner) {
            Ok(c) => (Some(Arc::new(c)), None),
            Err(DataError::Cancelled) => return None,
            Err(e) => (None, Some(e.to_string())),
        },
    };
    // The problem is set first, so whoever sees the catalog cached also sees why it is missing.
    *held = problem;
    conn.geodatabase.get_or_init(|| catalog).clone()
}

/// Why the catalog couldn't be read, when `geodatabase` is None for a database that has
/// GDB_ITEMS (permissions), or whether it has one couldn't be told: for the browse notice.
pub fn geodatabase_problem(conn: &Conn) -> Option<String> {
    if geodatabase(conn).is_some() {
        return None;
    }
    current_problem(conn)
}

/// The kept problem, without asking the server again.
fn current_problem(conn: &Conn) -> Option<String> {
    conn.geodatabase_problem.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

// ---------------------------------------------------------------------------------------------
// Tables

/// One spatial column of a table or view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub schema: String,
    pub name: String,
    pub column: String,
    /// `geometry` or `geography`.
    pub kind: String,
    pub current: bool,
    pub several: bool,
    /// The geodatabase class alias, when the catalog gives one (`None` from [`tables`]).
    pub alias: Option<String>,
    /// The geodatabase feature dataset the class is in (`None` from [`tables`]).
    pub dataset: Option<String>,
    /// The geodatabase class's name without its owner and database (`Mains` for
    /// `utility.sde.Mains`), when the catalog registers it (`None` from [`tables`]).
    pub short: Option<String>,
}

impl Table {
    pub fn label(&self) -> String {
        let base = if self.current { self.name.clone() } else { format!("{}.{}", self.schema, self.name) };
        if self.several { format!("{base}:{}", self.column) } else { base }
    }

    pub fn is_named(&self, name: &str) -> bool {
        let (table, column) = match name.rsplit_once(':') {
            Some((t, c)) => (t, Some(c)),
            None => (name, None),
        };
        let full = format!("{}.{}", self.schema, self.name);
        (table.eq_ignore_ascii_case(&self.name) || table.eq_ignore_ascii_case(&full))
            && column.is_none_or(|c| c.eq_ignore_ascii_case(&self.column))
    }

    fn sql_from(&self) -> String {
        format!("{}.{}", ident(&self.schema), ident(&self.name))
    }
    fn geography(&self) -> bool {
        self.kind == "geography"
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

fn ident(s: &str) -> String {
    format!("[{}]", s.replace(']', "]]"))
}

fn at(r: &Row, i: usize) -> &ColumnData<'static> {
    r.get_column_data(i).unwrap_or(&ColumnData::I32(None))
}
fn int_of(v: &ColumnData<'static>) -> Option<i64> {
    match v {
        ColumnData::U8(v) => v.map(i64::from),
        ColumnData::I16(v) => v.map(i64::from),
        ColumnData::I32(v) => v.map(i64::from),
        ColumnData::I64(v) => *v,
        ColumnData::F32(Some(v)) => integral(f64::from(*v)),
        ColumnData::F64(Some(v)) => integral(*v),
        ColumnData::String(Some(v)) => v.trim().parse().ok(),
        _ => None,
    }
}
fn integral(v: f64) -> Option<i64> {
    (v.fract() == 0.0 && v.abs() < 9e18).then_some(v as i64)
}
fn id_of(v: &ColumnData<'static>) -> Option<u64> {
    int_of(v).map(i64::cast_unsigned)
}
fn float_of(v: &ColumnData<'static>) -> Option<f64> {
    match v {
        ColumnData::F32(v) => v.map(f64::from),
        ColumnData::F64(v) => *v,
        ColumnData::String(Some(v)) => v.trim().parse().ok(),
        _ => int_of(v).map(|v| v as f64),
    }
    .filter(|v| v.is_finite())
}
fn bool_of(v: &ColumnData<'static>) -> Option<bool> {
    if let ColumnData::Bit(v) = v { *v } else { None }
}
fn text_of(v: &ColumnData<'static>) -> Option<String> {
    match v {
        ColumnData::String(Some(v)) => Some(v.to_string()),
        ColumnData::Guid(Some(v)) => Some(v.to_string()),
        _ => None,
    }
}
/// ISO text with its fraction of a second cut to microseconds, as a date-time holds it:
/// `datetime2` and `datetimeoffset` give up to seven digits (100 ns). [`SqlServerSource::open`]
/// says which columns hold more.
fn to_micros(s: &str) -> std::borrow::Cow<'_, str> {
    let Some(dot) = s.find('.') else { return s.into() };
    let digits = s.get(dot + 1..).map_or(0, |f| f.bytes().take_while(u8::is_ascii_digit).count());
    match (s.get(..dot + 7), s.get(dot + 1 + digits..)) {
        (Some(head), Some(zone)) if digits > 6 => format!("{head}{zone}").into(),
        _ => s.into(),
    }
}
/// A column's value as the field at `k` holds it; null when it doesn't convert. A value of a date
/// field that isn't a date RustGIS holds is null too, counted in `unread` ([`Batch::unread_dates`]).
fn attr_of(ty: FieldType, v: &ColumnData<'static>, unread: &mut Vec<usize>, k: usize) -> Value {
    match ty {
        FieldType::Integer => int_of(v).map(Value::Int),
        FieldType::Double => float_of(v).map(Value::Float),
        FieldType::Boolean => bool_of(v).map(Value::Bool),
        FieldType::Text => text_of(v).map(Value::Text),
        FieldType::Date | FieldType::DateTime => Some(super::server_date(text_of(v).as_deref().map(to_micros).as_deref(), ty, unread, k)),
    }
    .unwrap_or(Value::Null)
}
fn bytes_of<'a>(v: &'a ColumnData<'static>) -> Option<&'a [u8]> {
    if let ColumnData::Binary(Some(v)) = v { Some(v) } else { None }
}

/// Whether a list [`tables`] gave was cut at its limit: the statement asks for no more rows than
/// that, so a full answer means the database has more spatial columns.
pub fn tables_cut(tables: &[Table]) -> bool {
    tables.len() >= LIST_LIMIT
}

/// What to say of a list of spatial columns cut at its limit ([`tables_cut`]).
pub fn tables_cut_note() -> String {
    format!(
        "the database has {LIST_LIMIT} spatial columns or more: only the first {LIST_LIMIT} were read, so a class or table past them is missing or listed without its column"
    )
}

/// Lists spatial columns in the selected database, including views, at most [`LIST_LIMIT`]
/// ([`tables_cut`] says whether there are more).
pub fn tables(conn: &Conn) -> Result<Vec<Table>> {
    let sql = format!(
        "SELECT TOP ({LIST_LIMIT}) TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, LOWER(DATA_TYPE), CASE WHEN TABLE_SCHEMA = SCHEMA_NAME() THEN 1 ELSE 0 END FROM INFORMATION_SCHEMA.COLUMNS WHERE DATA_TYPE IN ('geometry', 'geography') ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION"
    );
    let rows = conn.query(&sql, &[])?;
    let mut out: Vec<Table> = rows
        .iter()
        .filter_map(|r| {
            Some(Table {
                schema: text_of(at(r, 0))?,
                name: text_of(at(r, 1))?,
                column: text_of(at(r, 2))?,
                kind: text_of(at(r, 3))?,
                current: text_of(at(r, 0)).is_some_and(|s| s == conn.schema),
                several: false,
                alias: None,
                dataset: None,
                short: None,
            })
        })
        .collect();
    let mut columns: HashMap<(&str, &str), usize> = HashMap::new();
    for t in &out {
        *columns.entry((&t.schema, &t.name)).or_default() += 1;
    }
    let several: Vec<bool> = out.iter().map(|t| columns.get(&(t.schema.as_str(), t.name.as_str())).is_some_and(|n| *n > 1)).collect();
    for (t, several) in out.iter_mut().zip(several) {
        t.several = several;
    }
    Ok(out)
}

pub fn find_table(conn: &Conn, name: &str) -> Result<Table> {
    let all = tables(conn)?;
    all.iter()
        .find(|t| t.label().eq_ignore_ascii_case(name))
        .or_else(|| all.iter().find(|t| t.is_named(name)))
        .cloned()
        .ok_or_else(|| DataError::Format(format!("no table '{name}' with a geometry column")))
}

/// The kinds of geometry a spatial column holds. A registered geodatabase class is the kind its
/// definition's shape type names, else is probed through how it is read (its versioned view or
/// Default rows), so a class whose rows are all still in its delta tables isn't taken for empty.
pub fn families(conn: &Conn, table: &Table) -> Result<Vec<Family>> {
    let from = match gdb::probe(conn, table)? {
        Some(gdb::Probe::Known(family)) => return Ok(vec![family]),
        Some(gdb::Probe::From(from)) => from,
        None => table.sql_from(),
    };
    let g = ident(&table.column);
    let sql = format!("SELECT DISTINCT {g}.STDimension() FROM {from} t WHERE {g} IS NOT NULL");
    let Some(rows) = conn.query_within(&sql, &[], PROBE_TIMEOUT)? else {
        return Ok(Family::ALL.to_vec());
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

#[derive(Clone)]
pub struct SqlServerSource {
    info: SourceInfo,
    conn: Arc<Conn>,
    table: Table,
    /// The FROM target of reads and counts, without an alias: the base table, a geodatabase
    /// class's versioned view, or the derived table of a branch-versioned class's Default rows.
    from: String,
    family: Option<Family>,
    raw_srid: u32,
    geography: bool,
    projection: Projection,
    reproject: Reproject,
    /// The part of a definition query this source applies as it reads ([`FeatureSource::narrowed`]).
    pushed: Option<Arc<pg_where::Where>>,
}
impl std::fmt::Debug for SqlServerSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlServerSource").field("table", &self.table).field("family", &self.family).finish_non_exhaustive()
    }
}

/// How a column of a SQL Server type is read (`col`: its alias in the select): as itself or cast.
/// `None` leaves it out (geometry, binary, row versions).
fn field_cast(data_type: &str, col: &str) -> Option<(FieldType, String)> {
    Some(match data_type {
        "geometry" | "geography" | "image" | "binary" | "varbinary" | "timestamp" | "rowversion" => return None,
        "bit" => (FieldType::Boolean, col.to_string()),
        "tinyint" | "smallint" | "int" | "bigint" => (FieldType::Integer, format!("CAST({col} AS BIGINT)")),
        "real" | "float" | "decimal" | "numeric" | "money" | "smallmoney" => (FieldType::Double, format!("CAST({col} AS FLOAT)")),
        // As ISO 8601 text (style 126), which a date field parses: wall-clock times, and a
        // `datetimeoffset` as its own clock time followed by its offset (`+02:00`), which style
        // 126 isn't documented to give. A time of day stays text.
        "date" => (FieldType::Date, format!("CONVERT(NVARCHAR(40), {col}, 126)")),
        "datetime" | "datetime2" | "smalldatetime" => (FieldType::DateTime, format!("CONVERT(NVARCHAR(40), {col}, 126)")),
        "datetimeoffset" => {
            (FieldType::DateTime, format!("CONVERT(NVARCHAR(40), CAST({col} AS DATETIME2), 126) + DATENAME(TZOFFSET, {col})"))
        }
        "time" => (FieldType::Text, format!("CONVERT(NVARCHAR(40), {col}, 126)")),
        _ => (FieldType::Text, format!("CAST({col} AS NVARCHAR(MAX))")),
    })
}

#[derive(Clone)]
struct Projection {
    select: Vec<String>,
    numbered: bool,
    order: String,
    raw: String,
    /// How each field is compared on the server by a definition query, `None` for one that isn't:
    /// as the layer reads it ([`field_cast`]), but from the table's own column.
    columns: Vec<Option<pg_where::Column>>,
    /// The columns of a type RustGIS has no field for, with it.
    left_out: Vec<(String, String)>,
}

/// The WKB a row's shape is read from: curves made straight, any other shape as it is, since
/// `STCurveToLine` drops the heights and measures even of a shape without curves (seen on SQL
/// Server 2022). `MinDbCompatibilityLevel` is 100 for what SQL Server 2008 could hold, so with no
/// curve in it; it is higher for a curve, and for a geography larger than a hemisphere.
fn shape_sql(g: &str) -> String {
    format!("CASE WHEN {g}.MinDbCompatibilityLevel() = 100 THEN {g}.AsBinaryZM() ELSE {g}.STCurveToLine().AsBinaryZM() END")
}

/// Gives every source column a positional name before adding row-number and count columns.
/// Original names remain only in the table projection and field metadata.
fn projection(geometry: &str, columns: impl IntoIterator<Item = (String, String)>, key: Option<&str>) -> (Vec<Field>, Projection) {
    let mut pk = None;
    let mut fields = Vec::new();
    let mut casts = Vec::new();
    let mut compared = Vec::new();
    let mut left_out = Vec::new();
    let mut raw = vec![format!("t.{} AS i0", ident(geometry))];
    for (name, ty) in columns {
        if name == geometry {
            continue;
        }
        let alias = format!("i{}", raw.len());
        if let Some((ft, cast)) = field_cast(&ty, &alias) {
            if key == Some(name.as_str()) && matches!(ty.as_str(), "tinyint" | "smallint" | "int" | "bigint") {
                pk = Some((ident(&name), alias.clone()));
            }
            casts.push(cast);
            compared.push(field_cast(&ty, &format!("t.{}", ident(&name))).and_then(|(ft, sql)| {
                let kind = match ft {
                    FieldType::Integer => Kind::Int,
                    FieldType::Double => Kind::Float,
                    FieldType::Text => Kind::Text,
                    _ => return None,
                };
                Some(pg_where::Column { sql, kind })
            }));
            raw.push(format!("t.{} AS {alias}", ident(&name)));
            fields.push(Field::new(name, ft));
        } else {
            left_out.push((name, ty));
        }
    }
    let numbered = pk.is_none();
    let order = pk.as_ref().map(|(name, _)| format!("ORDER BY t.{name}")).unwrap_or_else(|| "ORDER BY (SELECT NULL)".into());
    let id = pk.map(|(_, alias)| format!("CAST({alias} AS BIGINT)")).unwrap_or_else(|| "[rustgis rn]".into());
    let mut select = vec![id, shape_sql("i0")];
    select.extend(casts);
    (fields, Projection { select, numbered, order, raw: raw.join(", "), columns: compared, left_out })
}

/// How many rows [`fine_times_note`] looks at.
const FINE_TIMES_SAMPLE: u64 = 100_000;

/// What a layer says of `datetime2` and `datetimeoffset` columns that hold 100-nanosecond digits
/// (`fine`), which are read to the microsecond: the columns where a row looked at among those the layer reads (`rows`, up to 100,000,
/// whichever the server returns) has one, and those that may when the rows looked at have none but
/// weren't all of them (or the look failed).
fn fine_times_note(conn: &Conn, from: &str, rows: &str, fine: &[String]) -> crate::loss::Notes {
    if fine.is_empty() {
        return crate::loss::Notes::new();
    }
    let checks: Vec<String> =
        fine.iter().map(|c| format!("MAX(CASE WHEN DATEPART(NANOSECOND, {}) % 1000 <> 0 THEN 1 ELSE 0 END)", ident(c))).collect();
    let cols: Vec<String> = fine.iter().map(|c| ident(c)).collect();
    let sql = format!(
        "SELECT COUNT_BIG(*), {} FROM (SELECT TOP ({}) {} FROM {from} t WHERE {rows}) s",
        checks.join(", "),
        FINE_TIMES_SAMPLE + 1,
        cols.join(", ")
    );
    let row = conn.query_within(&sql, &[], PROBE_TIMEOUT).ok().flatten().and_then(|rows| rows.into_iter().next());
    let complete = row.as_ref().and_then(|r| int_of(at(r, 0))).is_some_and(|n| n.unsigned_abs() <= FINE_TIMES_SAMPLE);
    let found: Option<Vec<usize>> = row.map(|r| (0..fine.len()).map(|i| usize::from(int_of(at(&r, i + 1)) == Some(1))).collect());
    fine_times_said(fine, found.as_deref(), complete)
}

/// [`fine_times_note`]'s text: `found` counts, for each column of `fine`, whether a row looked at
/// has a 100-nanosecond digit (`None` when the look failed); `complete` is whether the rows looked
/// at were all of them.
fn fine_times_said(fine: &[String], found: Option<&[usize]>, complete: bool) -> crate::loss::Notes {
    if fine.is_empty() {
        return crate::loss::Notes::new();
    }
    let fields: Vec<Field> = fine.iter().map(|c| Field::new(c.clone(), FieldType::DateTime)).collect();
    let Some(found) = found else {
        return crate::loss::Notes::from(vec![format!(
            "date-times in {} may hold 100-nanosecond digits (they couldn't be checked): any are read to the microsecond, the last digit left out",
            crate::io::named_fields(&fields, &vec![1; fine.len()])
        )]);
    };
    let has = |i: usize| found.get(i).is_some_and(|&n| n > 0);
    let mut notes = crate::loss::Notes::new();
    if (0..fine.len()).any(has) {
        notes.push(crate::loss::Note::loss(
            crate::loss::LossCode::ChangedRounded,
            format!(
                "date-times in {} hold 100-nanosecond digits: they're read to the microsecond, the last digit left out",
                crate::io::named_fields(&fields, found)
            ),
        ));
    }
    let rest: Vec<usize> = (0..fine.len()).map(|i| usize::from(!has(i))).collect();
    if !complete && rest.contains(&1) {
        notes.push(format!(
            "date-times in {} may hold 100-nanosecond digits (the rows looked at have none): any are read to the microsecond, the last digit left out",
            crate::io::named_fields(&fields, &rest)
        ));
    }
    notes
}

/// The condition that keeps only `family`'s geometries in column `g` (none for every family), as
/// a read and the date-time probe both ask for them.
fn family_clause(g: &str, family: Option<Family>) -> String {
    let Some(f) = family else { return String::new() };
    let dim = match f {
        Family::Points => 0,
        Family::Lines => 1,
        Family::Polygons => 2,
    };
    format!(" AND {g}.STDimension() = {dim}")
}

impl SqlServerSource {
    /// Opens one family of a spatial column. `crs` supplies the coordinate system for SRID 0.
    pub fn open(conn: Arc<Conn>, table: Table, family: Option<Family>, crs: Option<&str>) -> Result<Self> {
        if conn.major < 11 {
            return Err(DataError::Unsupported("SQL Server tables are read from SQL Server 2012 and later".into()));
        }
        let mut notes = crate::loss::Notes::new();
        let g = ident(&table.column);
        let geography = table.geography();
        let columns = gdb::columns_of(&conn, &table.schema, &table.name)?;
        let names: Vec<String> = columns.iter().map(|(n, _)| n.clone()).collect();
        let reading = gdb::reading(&conn, &table, &names)?;
        let from = reading.as_ref().map_or_else(|| table.sql_from(), |r| r.from.clone());
        // `reading` already asked for the catalog, so the kept problem is current; it only counts
        // while there is still no catalog.
        if reading.is_none()
            && !matches!(conn.geodatabase.get(), Some(Some(_)))
            && let Some(note) = gdb::catalog_note(current_problem(&conn).as_deref())
        {
            notes.push(note);
        }
        let base_srid = format!("SELECT TOP (1) {g}.STSrid FROM {from} t WHERE {g} IS NOT NULL");
        let rows = if family.is_some() {
            // Bounded like the other opening probes: when `families()` timed out on a large table
            // and guessed all three families, an absent family falls back to the first non-null row.
            match conn.query_within(&format!("{base_srid}{}", family_clause(&g, family)), &[], PROBE_TIMEOUT)? {
                Some(rows) => rows,
                None => conn.query(&base_srid, &[])?,
            }
        } else {
            conn.query(&base_srid, &[])?
        };
        let raw_srid =
            rows.first().and_then(|r| int_of(at(r, 0))).and_then(|n| u32::try_from(n).ok()).unwrap_or(if geography { 4326 } else { 0 });
        let mut srid = raw_srid;
        if srid == 0
            && let Some(n) = reading.as_ref().and_then(|r| r.srid_fallback)
        {
            srid = n;
            notes.push(format!("the column doesn't fix a coordinate system; EPSG:{n} taken from the geodatabase's spatial reference"));
        }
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
        if conn.config.encrypt == Encrypt::Off {
            notes.push("the connection isn't encrypted after login (encrypt=false)");
        }
        if conn.config.trust_cert {
            notes.push("the server's certificate isn't checked (trust-server-certificate=true)");
        }
        let reproject = Reproject::from_epsg(Some(srid), &mut notes);
        let cols = conn.query("SELECT COLUMN_NAME, LOWER(DATA_TYPE), DATETIME_PRECISION FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_SCHEMA = @P1 AND TABLE_NAME = @P2 ORDER BY ORDINAL_POSITION", &[&table.schema, &table.name])?;
        // Date-times a column holds finer than RustGIS's microseconds.
        let fine: Vec<String> = cols
            .iter()
            .filter(|r| {
                text_of(at(r, 1)).is_some_and(|t| t == "datetime2" || t == "datetimeoffset") && int_of(at(r, 2)).is_some_and(|p| p > 6)
            })
            .filter_map(|r| text_of(at(r, 0)))
            .collect();
        notes.extend(fine_times_note(
            &conn,
            &from,
            &format!("{g} IS NOT NULL AND {g}.STSrid = {raw_srid}{}", family_clause(&g, family)),
            &fine,
        ));
        let keys = conn.query("SELECT k.COLUMN_NAME FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS c JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE k ON k.CONSTRAINT_SCHEMA = c.CONSTRAINT_SCHEMA AND k.CONSTRAINT_NAME = c.CONSTRAINT_NAME WHERE c.CONSTRAINT_TYPE = 'PRIMARY KEY' AND c.TABLE_SCHEMA = @P1 AND c.TABLE_NAME = @P2", &[&table.schema, &table.name])?;
        let mut key = if keys.len() == 1 { keys.first().and_then(|r| text_of(at(r, 0))) } else { None };
        // The registered ObjectID column is the feature id when the table has it.
        if let Some(rowid) = reading.as_ref().and_then(|r| r.rowid.as_deref()) {
            match names.iter().find(|n| n.eq_ignore_ascii_case(rowid)) {
                Some(n) => key = Some(n.clone()),
                None => notes.push(format!("the registered ObjectID column {rowid} isn't in the table")),
            }
        }
        let (mut fields, projection) = projection(&table.column, columns, key.as_deref());
        notes.extend(super::columns_note(&projection.left_out, super::NO_FIELD_FOR));
        let mut name = table.label();
        if let Some(r) = reading {
            for f in &mut fields {
                if let Some((_, alias)) = r.field_aliases.iter().find(|(n, _)| n.eq_ignore_ascii_case(&f.name)) {
                    f.alias = Some(alias.clone());
                }
            }
            if let Some(alias) = r.alias {
                name = alias;
            }
            notes.extend(r.notes);
        }
        if projection.numbered {
            notes.push("no single-column integer key: features are numbered as read, so their ids can change from one read to the next");
        }
        let mut src = SqlServerSource {
            info: SourceInfo {
                name,
                format: "SQL Server",
                geometry_type: geometry_type(family),
                fields,
                extent: Extent::EMPTY,
                count: None,
                crs: if srid == 0 { "EPSG:4326".into() } else { format!("EPSG:{srid}") },
                indexed: false,
                notes,
                zm_dropped: false,
                // A table says what its heights are in by its SRID alone, as in PostGIS.
                crs_block: crate::raster::heights::said_by_code(reproject.crs),
            },
            conn,
            table,
            from,
            family,
            raw_srid,
            geography,
            projection,
            reproject,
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
            src.check_zm();
        }
        crate::progress::check()?;
        Ok(src)
    }

    /// Notes the Z and M values reading drops: those of curves, which the server makes straight
    /// without them. Counts the rows within the probe timeout, and says so when that count fails or
    /// runs out of time.
    fn check_zm(&mut self) {
        // Through what the rows are read from: a versioned class's edits aren't in its own table.
        let sql = zm_probe(&self.from, &ident(&self.table.column), &self.filter(None));
        let bound = self.bound();
        let bound: Vec<&str> = bound.iter().map(String::as_str).collect();
        let probe = self.conn.query_within(&sql, &bound, PROBE_TIMEOUT).map(|rows| rows.map(|r| first_count(&r)));
        note_zm(&mut self.info, probe);
    }

    fn has_index(&self) -> bool {
        self.conn.query("SELECT TOP (1) 1 FROM sys.spatial_indexes si JOIN sys.index_columns ic ON ic.object_id = si.object_id AND ic.index_id = si.index_id JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id WHERE si.object_id = OBJECT_ID(@P1) AND c.name = @P2", &[&self.table.sql_from(), &self.table.column]).ok().is_some_and(|r| !r.is_empty())
    }

    /// The table's partition row count when rows are read from the table itself.
    fn row_estimate(&self) -> Option<u64> {
        // The table's own row count stands for the rows read only when they are read from it: a
        // versioned class's table holds other versions' rows, or lacks the Default's edits.
        let own = self.from == self.table.sql_from();
        own.then(|| {
            self.conn
                .query(
                    "SELECT SUM(p.rows) FROM sys.partitions p WHERE p.object_id = OBJECT_ID(@P1) AND p.index_id IN (0, 1)",
                    &[&self.table.sql_from()],
                )
                .ok()
                .and_then(|r| first_count(&r))
        })
        .flatten()
    }

    /// Counts rows omitted only because their row-level SRID differs from the first geometry's
    /// (including when the inferred SRID is 0, since [`Self::filter`] still enforces `STSrid = 0`),
    /// within the same bound as the other opening probes. Large tables and tables whose row count
    /// already timed out skip the scan; a completed zero is silent.
    fn check_other_srid(&mut self, estimate: Option<u64>) {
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
        let filter = format!("{g} IS NOT NULL AND {g}.STSrid <> {}{}", self.raw_srid, family_clause(&g, self.family));
        let sql = format!("SELECT COUNT_BIG(*) FROM {} t WHERE {filter}", self.from);
        match self.conn.query_within(&sql, &[], PROBE_TIMEOUT) {
            Ok(Some(rows)) => match first_count(&rows) {
                Some(rows) => {
                    if let Some(note) = super::other_srid_note(srid, rows) {
                        self.info.notes.push(note);
                    }
                }
                None => self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::NoCount)),
            },
            Ok(None) => {
                self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::TimedOut(PROBE_TIMEOUT)));
            }
            Err(e) => {
                self.info.notes.push(super::other_srid_unchecked_note(srid, super::OtherSridUnchecked::Error(&e.to_string())));
            }
        }
    }

    fn count_rows(&self, estimate: Option<u64>) -> Option<u64> {
        match estimate {
            Some(n) if n >= EXACT_COUNT_BELOW => Some(n),
            _ => {
                // The condition binds the definition query's text when it has one ([`Self::bound`]).
                let bound = self.bound();
                let bound: Vec<&str> = bound.iter().map(String::as_str).collect();
                self.conn
                    .query_within(&format!("SELECT COUNT_BIG(*) FROM {} t WHERE {}", self.from, self.filter(None)), &bound, PROBE_TIMEOUT)
                    .ok()
                    .flatten()
                    .and_then(|r| first_count(&r))
            }
        }
    }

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

    /// The `WHERE` condition of `t`: a geometry in the SRID read, of the family read, in `window` when
    /// given, and the part of the definition query this source applies, binding [`Self::bound`].
    fn filter(&self, window: Option<&str>) -> String {
        let g = ident(&self.table.column);
        let mut w = format!("{g} IS NOT NULL AND {g}.STSrid = {}", self.raw_srid);
        if let Some(window) = window {
            let ty = if self.geography { "geography" } else { "geometry" };
            w.push_str(&format!(" AND {g}.Filter({ty}::STGeomFromText('{window}', {})) = 1", self.raw_srid));
        }
        w.push_str(&family_clause(&g, self.family));
        if let Some(pushed) = &self.pushed {
            w.push_str(&format!(" AND ({})", pushed.sql(1)));
        }
        w
    }

    /// The text a read's condition binds as `@P1`… ([`Self::filter`]).
    /// Only text is bound on SQL Server; numbers are written in ([`pg_where::Where::bound`]).
    fn bound(&self) -> Vec<String> {
        let Some(pushed) = &self.pushed else { return Vec::new() };
        pushed
            .bound()
            .into_iter()
            .filter_map(|p| match p {
                pg_where::Param::Text(t) => Some(t.clone()),
                pg_where::Param::Int(_) | pg_where::Param::Float(_) => None,
            })
            .collect()
    }

    /// A row read as a feature: the id, the geometry (as the table holds it, in its own system)
    /// and the fields, in the order of the select, with the geometry's box in longitude/latitude
    /// (`None` for one with no place there, [`Reproject::read`]). `None` without an id or a
    /// geometry RustGIS reads; no memory for its heights is an error, not a row to skip. A value of
    /// a date field that isn't a date RustGIS holds is null, counted in `unread`
    /// ([`Batch::unread_dates`]).
    fn row_feature(&self, r: &Row, unread: &mut Vec<usize>) -> Result<Option<Decoded>> {
        let (Some(id), Some(body)) = (id_of(at(r, 0)), bytes_of(at(r, 1))) else { return Ok(None) };
        let Some((geometry, part)) = wkb::decode_parts(body) else { return Ok(None) };
        let (shape, infinite) = wkb::shape(geometry, body)?;
        let mut feature = Feature::with_shape(id, Some(shape), Vec::new());
        // Its vertices stay as they are, so its heights and measures do.
        let Some(super::Placed { geometry, lonlat }) = feature.geometry.take().and_then(|g| self.reproject.read(g)) else {
            return Ok(None);
        };
        feature.geometry = Some(geometry);
        feature.attrs = self.info.fields.iter().enumerate().map(|(k, f)| attr_of(f.ty, at(r, k + 2), unread, k)).collect();
        Ok(Some(Decoded { feature, lonlat, part, infinite }))
    }

    /// Reads what a request asks for, each statement timing out after `timeout` seconds (else the
    /// statement timeout); values that aren't dates are counted in the rows kept.
    /// A bounded server sample; an unplaceable view errors before any whole-table shortcut.
    fn read_within(&self, req: &Request, timeout: Option<u64>) -> Result<Batch> {
        let limit = clamp_limit(req.limit);
        let mut out = Batch::default();
        if self.reproject.is_lonlat()
            && let Some(e) = req.extent
            && !e.intersects(&Extent::new(-180.0, -90.0, 180.0, 90.0))
        {
            return Ok(out);
        }
        let secs = timeout.unwrap_or(STATEMENT_TIMEOUT);
        let bound = self.bound();
        let bound: Vec<&str> = bound.iter().map(String::as_str).collect();
        let query = |sql: &str| self.conn.query_within(sql, &bound, secs)?.ok_or_else(|| timed_out(secs));
        let window = native_window(req, self.info.extent, &self.reproject, self.geography, self.conn.compatibility)?;
        if limit == 0 {
            return Ok(out);
        }
        let filter = self.filter(window.as_deref());
        let from = &self.from;
        let cols = self.projection.select.iter().enumerate().map(|(i, e)| format!("{e} AS c{i}")).collect::<Vec<_>>().join(", ");
        let numbered = |every: &str| {
            format!(
                "SELECT TOP ({limit}) {cols}, [rustgis total] FROM (SELECT {}, ROW_NUMBER() OVER ({}) AS [rustgis rn], {} AS [rustgis total] FROM {from} t WHERE {filter}) s WHERE ([rustgis rn] - 1) % {every} = 0 ORDER BY [rustgis rn]",
                self.projection.raw,
                self.projection.order,
                if window.is_some() { "COUNT_BIG(*) OVER ()" } else { "0" }
            )
        };
        let (matched, rows) = if window.is_some() {
            let rows = query(&numbered(&format!("CAST(CEILING([rustgis total] / {limit}.0) AS BIGINT)")))?;
            let matched =
                rows.first().and_then(|r| int_of(at(r, self.projection.select.len()))).and_then(|n| u64::try_from(n).ok()).unwrap_or(0);
            (matched, rows)
        } else {
            // Concurrent edits may change the rows between this count and the read.
            let matched = first_count(&query(&format!("SELECT COUNT_BIG(*) FROM {from} t WHERE {filter}"))?).unwrap_or(0);
            let step = stride(matched, limit);
            let sql = if step <= 1 && !self.projection.numbered {
                format!("SELECT TOP ({limit}) {cols} FROM (SELECT {} FROM {from} t WHERE {filter}) s", self.projection.raw)
            } else {
                numbered(&step.to_string())
            };
            (matched, query(&sql)?)
        };
        out.matched = matched;
        let mut part_kept = 0usize;
        for r in &rows {
            // Dates that aren't ones are counted in the rows kept.
            let mut unread = Vec::new();
            let Some(row) = self.row_feature(r, &mut unread)? else {
                out.skipped += 1;
                continue;
            };
            // Kept as the table holds it, placed in longitude/latitude to compare with the view.
            if Reproject::within(row.lonlat.as_ref(), req.extent.as_ref()) {
                super::add_unread_dates(&mut out.unread_dates, &unread);
                out.notes.count_infinite_zm(row.infinite.into());
                part_kept += usize::from(row.part);
                out.features.push(row.feature);
            }
        }
        out.complete = stride(matched, limit) <= 1 && rows.len() as u64 >= matched;
        out.notes.extend(super::part_kept_note(part_kept));
        Ok(out)
    }

    /// Walks the table into `sink` (chunks, or a whole read that takes each type of a collection
    /// as a row), failing once the server has sent nothing for `idle`.
    fn walk_rows(&self, extent: Option<Extent>, mut sink: super::chunk_memory::ReadRows<'_>, idle: Duration) -> Result<Batch> {
        let req = Request { extent, limit: usize::MAX, own: None };
        let mut out = Batch { complete: true, ..Batch::default() };
        if self.reproject.is_lonlat()
            && let Some(e) = extent
            && !e.intersects(&Extent::new(-180.0, -90.0, 180.0, 90.0))
        {
            return Ok(out);
        }
        let window = native_window(&req, self.info.extent, &self.reproject, self.geography, self.conn.compatibility)?;
        let filter = self.filter(window.as_deref());
        let (from, raw) = (&self.from, &self.projection.raw);
        let cols = self.projection.select.iter().enumerate().map(|(i, e)| format!("{e} AS c{i}")).collect::<Vec<_>>().join(", ");
        // Numbered as a complete read numbers them, without its final sort, so the first row
        // needn't wait for the whole table to be sorted.
        let sql = if self.projection.numbered {
            format!(
                "SELECT {cols} FROM (SELECT {raw}, ROW_NUMBER() OVER ({}) AS [rustgis rn] FROM {from} t WHERE {filter}) s",
                self.projection.order
            )
        } else {
            format!("SELECT {cols} FROM (SELECT {raw} FROM {from} t WHERE {filter}) s")
        };
        let bound = self.bound();
        let bound: Vec<&str> = bound.iter().map(String::as_str).collect();
        let mut part_kept = 0usize;
        self.conn.walk(&sql, &bound, idle, |r| {
            out.matched += 1;
            let body = bytes_of(at(&r, 1));
            let held = super::split::check_server_wkb(&sink, body)?;
            let mut unread = Vec::new();
            match self.row_feature(&r, &mut unread)? {
                None => out.skipped += 1,
                // Kept as the table holds it, placed in longitude/latitude to compare with the box.
                Some(row) => {
                    if Reproject::within(row.lonlat.as_ref(), req.extent.as_ref()) {
                        super::add_unread_dates(&mut out.unread_dates, &unread);
                        out.notes.count_infinite_zm(row.infinite.into());
                        part_kept += usize::from(super::split::push(&mut sink, row.feature, row.part, body, held, true)?);
                    }
                }
            }
            crate::progress::step(1)
        })?;
        sink.finish()?;
        out.notes.extend(super::split::lost_note(&sink, part_kept));
        Ok(out)
    }
}

/// A row read as a feature ([`SqlServerSource::row_feature`]), with its geometry's box in
/// longitude/latitude, whether it kept only some of its parts ([`wkb::decode_parts`]) and whether
/// it had an infinite height or measure ([`wkb::shape`]).
struct Decoded {
    feature: Feature,
    lonlat: Option<Extent>,
    part: bool,
    infinite: bool,
}

/// The query that counts the rows of `from` matching `filter` whose geometry column `g` has Z or M
/// values that reading leaves out: those `STCurveToLine` is asked for ([`shape_sql`]).
fn zm_probe(from: &str, g: &str, filter: &str) -> String {
    format!("SELECT COUNT_BIG(*) FROM {from} t WHERE {filter} AND {g}.MinDbCompatibilityLevel() > 100 AND ({g}.HasZ = 1 OR {g}.HasM = 1)")
}

/// Records what the Z/M count found: rows losing Z or M values mark the source (with the count when
/// the server gave one), none says nothing, and a count that failed (`Err`) or ran out of time
/// (`Ok(None)`) gets a note saying the table wasn't checked and why.
fn note_zm(info: &mut SourceInfo, probe: Result<Option<Option<u64>>>) {
    match probe {
        Ok(Some(Some(0))) => {}
        Ok(Some(n)) => info.drop_zm(n),
        Ok(None) => info.notes.push(format!(
            "the table couldn't be checked for curves with Z or M values (heights or measures) within {PROBE_TIMEOUT} s: any theirs are dropped as the server makes them straight"
        )),
        Err(e) => info.notes.push(format!(
            "the table couldn't be checked for curves with Z or M values (heights or measures): {e}; any theirs are dropped as the server makes them straight"
        )),
    }
}

fn first_count(rows: &[Row]) -> Option<u64> {
    rows.first().and_then(|r| int_of(at(r, 0))).and_then(|n| u64::try_from(n).ok())
}

/// A server predicate for a boundable view, or an intentional whole-table read. Projection
/// refusal is an error before compatibility and whole-table shortcuts can discard the predicate.
fn native_window(req: &Request, all: Extent, reproject: &Reproject, geography: bool, compatibility: u32) -> Result<Option<String>> {
    let Some(e) = req.extent else { return Ok(None) };
    let native = reproject.database_extent(&e)?;
    // At level 100 geography polygons cannot exceed a hemisphere; use local filtering instead.
    if geography && compatibility <= 100 {
        return Ok(None);
    }
    if !all.is_empty() && e.min_x <= all.min_x && e.min_y <= all.min_y && e.max_x >= all.max_x && e.max_y >= all.max_y {
        return Ok(None);
    }
    Ok(box_text(&native, geography))
}

/// A finite polygon literal. Geography needs a counter-clockwise ring, clear of poles and the
/// antimeridian, with subdivided geodesic edges and latitude padding as in the MySQL provider.
fn box_text(n: &Extent, geographic: bool) -> Option<String> {
    if n.is_empty() || ![n.min_x, n.min_y, n.max_x, n.max_y].iter().all(|v| v.is_finite()) {
        return None;
    }
    let steps = if geographic { ((n.width() / 10.0).ceil() as usize).clamp(1, 36) } else { 1 };
    let pad = if geographic { (n.width() / steps as f64).to_radians().powi(2).to_degrees() / 16.0 } else { 0.0 };
    let (a, b, c, d) = if geographic {
        (n.min_x.max(-179.9999), (n.min_y - pad).max(-89.9999), n.max_x.min(179.9999), (n.max_y + pad).min(89.9999))
    } else {
        (n.min_x, n.min_y, n.max_x, n.max_y)
    };
    if a > c || b > d {
        return None;
    }
    let (a, b, c, d) = (
        if geographic && a == c { a - 1e-9 } else { a },
        if geographic && b == d { b - 1e-9 } else { b },
        if c > a || geographic { c } else { a + 1e-9 },
        if d > b || geographic { d } else { b + 1e-9 },
    );
    let x = |i: usize| a + (c - a) * i as f64 / steps as f64;
    let mut ring: Vec<String> = (0..=steps).map(|i| format!("{} {b}", x(i))).collect();
    ring.extend((0..=steps).map(|i| format!("{} {d}", x(steps - i))));
    ring.push(format!("{a} {b}"));
    Some(format!("POLYGON(({}))", ring.join(", ")))
}

impl FeatureSource for SqlServerSource {
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    /// A `geography` column's polygons lie on the left of their rings, SQL Server's left-hand rule.
    fn polygon_on_left(&self) -> bool {
        self.geography
    }

    fn numbers_rows(&self) -> bool {
        self.projection.numbered
    }

    /// The query's AND-terms that the server applies exactly ([`pg_where`]), added to every read's
    /// condition. A field is matched to its column by name and type.
    fn narrowed(&self, query: &crate::query::Expr, fields: &[Field]) -> Option<Narrowed> {
        let columns = pg_where::matched(&self.info.fields, &self.projection.columns, fields);
        let (w, applied) = pg_where::translate(query, &columns, Dialect::SqlServer)?;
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

    /// Every row a complete read gives (in `extent`, when given) in one statement, streamed from
    /// the server a row at a time and handed on as chunks fill, with the ids a complete read
    /// gives (a table without a key is numbered in that statement, unsorted). Counts rows and
    /// checks Cancel as each arrives, and every 100 ms while waiting for one ([`Conn::walk`]). A
    /// server that sends nothing for 120 seconds (as a large table without a key or a view is
    /// numbered before its first row) ends the walk with an error, never with rows left out. On
    /// Cancel, or a visit or read that fails, the walk's connection is closed, and the server
    /// stops the statement once it finds it closed. A wait on a lock is bounded by the session's
    /// lock timeout (30 seconds), as for any read.
    fn visit_chunks(&self, extent: Option<Extent>, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        let chunks = super::chunk_memory::Chunker::new(bytes, visit)?;
        self.walk_rows(extent, super::chunk_memory::ReadRows::Chunks(chunks), WALK_IDLE)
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
            WALK_IDLE,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::Crs;

    #[test]
    fn the_untrusted_certificate_message_is_single_spaced_and_names_the_address() {
        assert!(!UNTRUSTED_CERTIFICATE.contains("  "), "{UNTRUSTED_CERTIFICATE}");
        assert!(UNTRUSTED_CERTIFICATE.contains("trust-server-certificate=true"));
        // The address is the one way to trust a certificate until a form offers a box for it.
        assert!(!UNTRUSTED_CERTIFICATE.contains("tick"), "{UNTRUSTED_CERTIFICATE}");
    }

    #[test]
    fn source_columns_cannot_shadow_numbering_or_count() {
        // The projection and window syntax is shared with SQLite; exercise real name resolution
        // locally without needing a SQL Server or evaluating its spatial methods.
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let columns = [("rustgis rn", "geometry"), ("rustgis total", "int"), ("i0", "int"), ("c0", "int")]
            .map(|(name, ty)| (name.to_string(), ty.to_string()));
        let (_, projection) = projection("rustgis rn", columns, Some("rustgis total"));
        let id = projection.select.first().unwrap();
        let sql = format!(
            "SELECT {id}, i0, i1, i2, i3, [rustgis rn], [rustgis total] FROM \
             (SELECT {}, ROW_NUMBER() OVER ({}) AS [rustgis rn], COUNT(*) OVER () AS [rustgis total] \
             FROM (SELECT 101 AS [rustgis rn], 37 AS [rustgis total], 55 AS i0, 77 AS c0 \
                   UNION ALL SELECT 202, 19, 66, 88) t) s ORDER BY [rustgis rn]",
            projection.raw, projection.order
        );
        let mut statement = db.prepare(&sql).unwrap();
        let rows: Vec<[i64; 7]> = statement
            .query_map([], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?]))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(rows, [[19, 202, 19, 66, 88, 1, 2], [37, 101, 37, 55, 77, 2, 2]]);
    }

    #[test]
    fn addresses_take_secure_defaults_and_logins() {
        let c = config("mssql://sa@h/gis").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((c.port, c.encrypt, c.trust_cert, c.login), (Some(1433), Encrypt::Required, false, Login::Sql("sa".into())));
        assert_eq!(config("mssql://CORP%5Cana@h").map(|c| c.login).ok(), Some(Login::Windows("CORP\\ana".into())));
        assert_eq!(config(r"mssql://CORP\ana@h").map(|c| c.login).ok(), Some(Login::Windows("CORP\\ana".into())));
        assert_eq!(config("mssql://h").map(|c| c.login).ok(), Some(Login::Integrated));
        assert_eq!(config("mssql://u@h?instance=SQLEXPRESS").map(|c| c.port).ok(), Some(None));
        let c = config("MSSQL://u@[::1]:1500/my%20db?ENCRYPT=strict&trust_server_certificate=yes&ca=/x%20y.pem&hostname-in-certificate=db&connect-timeout=2").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            (c.host.as_str(), c.port, c.database.as_deref(), c.encrypt, c.trust_cert),
            ("::1", Some(1500), Some("my db"), Encrypt::Strict, true)
        );
        assert_eq!(
            (c.ca, c.hostname_in_certificate, c.connect_timeout),
            (Some("/x y.pem".into()), Some("db".into()), Duration::from_secs(2))
        );
        assert_eq!(
            config("mssql://?connect-timeout=0&encrypt=optional").map(|c| (c.host, c.connect_timeout, c.encrypt)).ok(),
            Some(("localhost".into(), CONNECT_TIMEOUT, Encrypt::Off))
        );
        for a in ["mssql://h?encrypt=nope", "mssql://h:port", "mssql://[::1", "postgres:host=h", "mssql://h?trust-server-certificate=maybe"]
        {
            assert!(config(a).is_err(), "{a}");
        }
    }

    #[test]
    fn a_walk_connects_on_its_own_while_the_shared_client_is_busy() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let conn = Conn {
            config: config(&format!("mssql://sa@127.0.0.1:{port}/gis?encrypt=false&connect-timeout=5")).unwrap(),
            password: Some("secret".into()),
            major: 16,
            schema: "dbo".into(),
            compatibility: 160,
            rt: tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().unwrap(),
            client: Mutex::new(None),
            geodatabase: OnceLock::new(),
            geodatabase_problem: Mutex::new(None),
        };
        std::thread::scope(|s| {
            // The closure's own, so a panic drops it and the walk isn't left connecting.
            let listener = listener;
            let conn = &conn;
            // Drive `self.rt.block_on` on the shared client while it waits for the server to
            // reply, proving the walk's own `open_on(&self.rt, ...)` runs concurrently rather
            // than blocking behind the shared client's `block_on`.
            let shared = std::thread::Builder::new().spawn_scoped(s, move || conn.query_within("SELECT 1", &[], 10)).unwrap();
            let mut shared_stream =
                super::super::client_pool::accepted_within(&listener, Duration::from_secs(10)).expect("shared client didn't connect");
            // Wait until the shared client has sent TDS prelogin and is parked inside `rt.block_on`.
            let mut prelogin = [0u8; 1];
            let _ = shared_stream.read(&mut prelogin);

            let walk = std::thread::Builder::new()
                .spawn_scoped(s, move || conn.walk("SELECT 1", &[], Duration::from_secs(5), |_| Ok(())))
                .unwrap();
            // Each walk connection is closed as it comes, which refuses it.
            let next = || super::super::client_pool::accepted_within(&listener, Duration::from_secs(10)).map(drop).is_some();
            let own = next();
            // Unblock the shared client before anything can panic: the scope waits for both threads.
            drop(shared_stream);
            let shared_res = shared.join().unwrap();
            let fallback = next();
            drop(listener);
            let walked = walk.join().unwrap();
            assert!(own, "the walk waited for the shared client without connecting on its own");
            assert!(fallback, "refused a client of its own, the walk didn't go on to the shared one");
            assert!(shared_res.is_err());
            assert!(walked.is_err());
        });
    }

    /// The next message sent, a packet of at most a few KB, whatever it holds.
    fn read_message(stream: &mut std::net::TcpStream) {
        use std::io::Read;
        let mut header = [0u8; 8];
        stream.read_exact(&mut header).unwrap();
        let mut rest = vec![0; usize::from(u16::from_be_bytes([header[2], header[3]])) - header.len()];
        stream.read_exact(&mut rest).unwrap();
    }

    /// Sends `payload` as a whole TDS response.
    fn send_response(stream: &mut std::net::TcpStream, payload: &[u8]) {
        use std::io::Write;
        let len = u16::try_from(payload.len() + 8).unwrap().to_be_bytes();
        stream.write_all(&[&[4, 1, len[0], len[1], 0, 0, 1, 0], payload].concat()).unwrap();
    }

    /// Cancel ends a wait for the server within a moment, while it signs in and while it runs a
    /// statement, and the connection it was waiting on is let go (#6214).
    #[test]
    fn cancel_ends_a_wait_for_the_server() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let conn = Conn {
            config: config(&format!("mssql://sa@127.0.0.1:{port}/gis?encrypt=false&connect-timeout=30")).unwrap(),
            password: Some("secret".into()),
            major: 16,
            schema: "dbo".into(),
            compatibility: 160,
            rt: tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().unwrap(),
            client: Mutex::new(None),
            geodatabase: OnceLock::new(),
            geodatabase_problem: Mutex::new(None),
        };
        for signed_in in [false, true] {
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            std::thread::scope(|s| {
                let (conn, stop) = (&conn, cancel.clone());
                let asked = std::thread::Builder::new()
                    .spawn_scoped(s, move || {
                        if signed_in {
                            // Without the encryption a sign-in of the app's asks for at least once.
                            let mut cfg = tiberius::Config::new();
                            cfg.encryption(tiberius::EncryptionLevel::NotSupported);
                            cfg.authentication(tiberius::AuthMethod::sql_server("sa", "secret"));
                            let client = conn.rt.block_on(async {
                                let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                                Client::connect(cfg, tcp.compat_write()).await
                            });
                            *conn.client.lock().unwrap() = Some(client.unwrap());
                        }
                        let _run = crate::progress::also_stop_when(stop);
                        let started = std::time::Instant::now();
                        (conn.query_within("SELECT 1", &[], 60), started.elapsed())
                    })
                    .unwrap();
                let mut server = super::super::client_pool::accepted_within(&listener, Duration::from_secs(10)).unwrap();
                server.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                read_message(&mut server);
                if signed_in {
                    // The version, and no encryption offered.
                    send_response(&mut server, &[0, 0, 11, 0, 6, 1, 0, 17, 0, 1, 0xff, 16, 0, 0, 0, 0, 0, 2]);
                    read_message(&mut server);
                    // The login taken (TDS 7.4), and the response done.
                    send_response(&mut server, &[0xad, 10, 0, 1, 0x74, 0, 0, 4, 0, 16, 0, 0, 0, 0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                    // The statement, never answered.
                    read_message(&mut server);
                }
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                let (answer, took) = asked.join().unwrap();
                let why = answer.err().map(|e| e.to_string()).unwrap_or_default();
                assert!(why.contains("cancelled"), "signed in: {signed_in}: {why}");
                assert!(took < Duration::from_secs(20), "{took:?}");
                assert!(conn.client.lock().unwrap().is_none(), "the client is let go");
            });
        }
    }

    /// A sign-in given up doesn't wait for a name lookup still running (#6214).
    #[test]
    fn a_failed_sign_in_does_not_wait_for_a_name_lookup() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().unwrap();
        let (running, started) = std::sync::mpsc::channel();
        let (answer, lookup) = std::sync::mpsc::channel::<()>();
        // What a lookup is to the runtime: a blocking task, already on its thread.
        let _looking = rt.spawn_blocking(move || {
            running.send(()).unwrap();
            let _ = lookup.recv_timeout(Duration::from_secs(20));
        });
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let began = std::time::Instant::now();
        assert!(matches!(or_let_go::<()>(rt, Err(DataError::Cancelled)), Err(DataError::Cancelled)));
        assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
        drop(answer);
    }

    /// Cancelling while the enterprise geodatabase catalog is being read does not permanently cache
    /// `None` or record `"cancelled"` as the geodatabase problem (#6214).
    #[test]
    fn cancel_during_geodatabase_catalog_is_not_cached() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let conn = Conn {
            config: config(&format!("mssql://sa@127.0.0.1:{port}/gis?encrypt=false&connect-timeout=30")).unwrap(),
            password: Some("secret".into()),
            major: 16,
            schema: "dbo".into(),
            compatibility: 160,
            rt: tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().unwrap(),
            client: Mutex::new(None),
            geodatabase: OnceLock::new(),
            geodatabase_problem: Mutex::new(None),
        };
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        std::thread::scope(|s| {
            let (conn, stop) = (&conn, cancel.clone());
            let asked = std::thread::Builder::new()
                .spawn_scoped(s, move || {
                    let mut cfg = tiberius::Config::new();
                    cfg.encryption(tiberius::EncryptionLevel::NotSupported);
                    cfg.authentication(tiberius::AuthMethod::sql_server("sa", "secret"));
                    let client = conn.rt.block_on(async {
                        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                        Client::connect(cfg, tcp.compat_write()).await
                    });
                    *conn.client.lock().unwrap() = Some(client.unwrap());
                    let _run = crate::progress::also_stop_when(stop);
                    geodatabase_tables(conn).map(|_| ())
                })
                .unwrap();
            let mut server = super::super::client_pool::accepted_within(&listener, Duration::from_secs(10)).unwrap();
            server.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            read_message(&mut server);
            send_response(&mut server, &[0, 0, 11, 0, 6, 1, 0, 17, 0, 1, 0xff, 16, 0, 0, 0, 0, 0, 2]);
            read_message(&mut server);
            send_response(&mut server, &[0xad, 10, 0, 1, 0x74, 0, 0, 4, 0, 16, 0, 0, 0, 0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            // Answer `detect_owner` with one NVARCHAR row: "sde".
            read_message(&mut server);
            send_response(
                &mut server,
                &[
                    0x81, 1, 0, 0, 0, 0, 0, 1, 0, 0xe7, 6, 0, 0x09, 0x04, 0xd0, 0, 0x34, 0, // COLMETADATA
                    0xd1, 6, 0, b's', 0, b'd', 0, b'e', 0, // ROW "sde"
                    0xfd, 0, 0, 0xc1, 0, 1, 0, 0, 0, 0, 0, 0, 0, // DONE
                ],
            );
            // `read_catalog`'s first query arrives, never answered; Cancel fires.
            read_message(&mut server);
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(matches!(asked.join().unwrap(), Err(DataError::Cancelled)), "not a database without a geodatabase");
        });
        assert!(conn.geodatabase.get().is_none(), "cancelled catalog read must not poison the OnceLock");
        assert!(current_problem(&conn).is_none(), "cancelled catalog read must not record a problem");
    }

    /// Only an address that signs in as the Windows user is kept as one projects may sign in to,
    /// and connecting for an add that hasn't landed doesn't keep it.
    #[test]
    fn only_a_windows_sign_in_is_allowed_for_the_session() {
        let allowed = |address: &str| integrated_ok().lock().unwrap_or_else(|e| e.into_inner()).contains(address);
        let (windows, login) = ("mssql://allowed.test/gis", "mssql://sa@allowed.test/gis");
        // Nothing listens on port 1.
        let unlanded = "mssql://127.0.0.1:1/gis?connect-timeout=2";
        assert!(connect_given(unlanded, None).is_err() && !allowed(unlanded));
        assert!(!allowed(windows));
        allow_integrated(windows);
        allow_integrated(login);
        assert!(allowed(windows) && !allowed(login));
    }

    #[test]
    fn connection_deadlines_are_bounded() {
        for (given, expected) in [("1", 1), ("300", 300), ("301", 300), ("18446744073709551615", 300), ("0", 10), ("invalid", 10)] {
            let c = config(&format!("mssql://sa@h/gis?connect-timeout={given}")).unwrap();
            assert_eq!(c.connect_timeout, Duration::from_secs(expected), "{given}");
        }
    }

    #[test]
    fn ca_certificates_are_bounded_and_do_not_echo_contents() {
        let dir = tempfile::tempdir().unwrap();
        let (der, pem) = super::super::tests::synthetic_ca_cert();
        let good_pem = dir.path().join("ca.pem");
        std::fs::write(&good_pem, &pem).unwrap();
        let bom_pem = dir.path().join("bom.pem");
        std::fs::write(&bom_pem, [b"\xef\xbb\xbf".as_slice(), pem.as_bytes()].concat()).unwrap();
        let good_der = dir.path().join("ca.der");
        std::fs::write(&good_der, &der).unwrap();

        let cfg_with = |p: &std::path::Path| {
            let mut c = config("mssql://sa@127.0.0.1:1433/gis").unwrap();
            c.ca = Some(p.to_path_buf());
            c
        };
        assert!(check_ca(&cfg_with(&good_pem)).is_ok());
        assert!(super::super::read_ca_roots("ca", &bom_pem, super::super::CaDer::Extension).is_ok());
        assert!(check_ca(&cfg_with(&bom_pem)).is_ok());
        assert!(check_ca(&cfg_with(&good_der)).is_ok());
        assert!(check_ca(&cfg_with(&dir.path().join("missing.pem"))).is_err());
        assert!(check_ca(&cfg_with(dir.path())).is_err());

        let huge = dir.path().join("huge.pem");
        std::fs::write(&huge, vec![b'A'; (super::super::MAX_CA_BYTES as usize) + 1]).unwrap();
        let err = check_ca(&cfg_with(&huge)).unwrap_err().to_string();
        assert!(err.contains("larger than 1 MB"), "{err}");

        let secret = "SENTINEL_MSSQL_CA_SECRET_7731";
        for (name, body) in [
            ("broken.pem", format!("-----BEGIN CERTIFICATE-----\n{secret}\n-----END CERTIFICATE-----\n").into_bytes()),
            ("broken.der", secret.as_bytes().to_vec()),
        ] {
            let p = dir.path().join(name);
            std::fs::write(&p, body).unwrap();
            let err = check_ca(&cfg_with(&p)).unwrap_err().to_string();
            assert!(!err.contains(secret), "error leaked file contents: {err}");
        }
    }

    #[test]
    fn values_convert() {
        assert_eq!(int_of(&ColumnData::I32(Some(42))), Some(42));
        assert_eq!(id_of(&ColumnData::I64(Some(-1))), Some(u64::MAX));
        assert_eq!(float_of(&ColumnData::F64(Some(f64::NAN))), None);
        assert_eq!(int_of(&ColumnData::F64(Some(2.5))), None);
        assert_eq!(int_of(&ColumnData::String(Some("42".into()))), Some(42));
        assert_eq!(text_of(&ColumnData::String(Some("Tōkyō".into()))).as_deref(), Some("Tōkyō"));
        assert_eq!(bool_of(&ColumnData::Bit(Some(true))), Some(true));
        assert_eq!(bytes_of(&ColumnData::Binary(Some((&b"wkb"[..]).into()))), Some(&b"wkb"[..]));
        // Columns whose rows hold 100-nanosecond digits are named; the rest, and a table read
        // whole without any, say nothing; a larger table without any in the rows looked at may.
        let fine = ["seen".to_string(), "logged".to_string()];
        assert_eq!(
            fine_times_said(&fine, Some(&[0, 1]), true).texts().collect::<Vec<_>>(),
            ["date-times in 'logged' hold 100-nanosecond digits: they're read to the microsecond, the last digit left out"]
        );
        assert_eq!(fine_times_said(&fine, Some(&[0, 1]), true)[0].loss, Some(crate::loss::LossCode::ChangedRounded));
        assert!(fine_times_said(&fine, Some(&[0, 0]), true).is_empty());
        // What only may have been rounded is said without a code.
        let notes = fine_times_said(&fine, Some(&[0, 0]), false);
        assert!(notes.len() == 1 && notes[0].starts_with("date-times in 'seen', 'logged' may hold"), "{notes:?}");
        assert_eq!(notes[0].loss, None);
        // Columns that have them are named apart from those that may.
        let notes = fine_times_said(&fine, Some(&[1, 0]), false);
        assert!(
            notes.len() == 2
                && notes[0].starts_with("date-times in 'seen' hold")
                && notes[1].starts_with("date-times in 'logged' may hold"),
            "{notes:?}"
        );
        assert_eq!((notes[0].loss, notes[1].loss), (Some(crate::loss::LossCode::ChangedRounded), None));
        assert!(fine_times_said(&fine, Some(&[1, 1]), false).len() == 1);
        // A look that failed says so, naming every column.
        let notes = fine_times_said(&fine, None, true);
        assert!(
            notes.len() == 1 && notes[0].starts_with("date-times in 'seen', 'logged' may hold") && notes[0].contains("couldn't be checked"),
            "{notes:?}"
        );
        assert_eq!(notes[0].loss, None);
        assert!(fine_times_said(&[], Some(&[]), false).is_empty() && fine_times_said(&[], None, false).is_empty());
        // A seventh digit of a second is cut; the offset after it stays.
        assert_eq!(to_micros("2026-03-05T14:30:00.1234567+02:00"), "2026-03-05T14:30:00.123456+02:00");
        assert_eq!(to_micros("2026-03-05T14:30:00.1234567"), "2026-03-05T14:30:00.123456");
        assert_eq!(to_micros("2026-03-05T14:30:00.997"), "2026-03-05T14:30:00.997");
        assert_eq!(to_micros("2026-03-05"), "2026-03-05");
    }

    #[test]
    fn columns_without_a_field_are_said() {
        let col = |n: &str, t: &str| (n.to_string(), t.to_string());
        let (fields, p) = projection("g", [col("g", "geometry"), col("n", "int"), col("photo", "varbinary")], None);
        assert_eq!(fields.len(), 1);
        let note = super::super::columns_note(&p.left_out, super::super::NO_FIELD_FOR).unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedColumn));
        assert!(note.contains("1 column of a type RustGIS has no field for was left out: photo (varbinary)"), "{note:?}");
        let (_, p) = projection("g", [col("g", "geometry"), col("n", "int")], None);
        assert!(super::super::columns_note(&p.left_out, super::super::NO_FIELD_FOR).is_none());
    }

    #[test]
    fn fields_compare_on_the_server_as_they_are_read() {
        let cols = ["n", "f", "s", "b", "d", "t"]
            .iter()
            .zip(["int", "money", "nvarchar", "bit", "date", "time"])
            .map(|(n, t)| (n.to_string(), t.to_string()));
        let (_, p) = projection("g", cols, None);
        let got: Vec<Option<(String, Kind)>> = p.columns.into_iter().map(|c| c.map(|c| (c.sql, c.kind))).collect();
        assert_eq!(
            got,
            [
                Some(("CAST(t.[n] AS BIGINT)".into(), Kind::Int)),
                Some(("CAST(t.[f] AS FLOAT)".into(), Kind::Float)),
                Some(("CAST(t.[s] AS NVARCHAR(MAX))".into(), Kind::Text)),
                None,
                None,
                Some(("CONVERT(NVARCHAR(40), t.[t], 126)".into(), Kind::Text)),
            ]
        );
    }

    #[test]
    fn types_and_identifiers() {
        assert_eq!(ident("a]b"), "[a]]b]");
        for t in ["geometry", "geography", "image", "binary", "varbinary", "timestamp", "rowversion"] {
            assert_eq!(field_cast(t, "[c]"), None);
        }
        assert_eq!(field_cast("bit", "[c]"), Some((FieldType::Boolean, "[c]".into())));
        for t in ["tinyint", "smallint", "int", "bigint"] {
            assert_eq!(field_cast(t, "[c]"), Some((FieldType::Integer, "CAST([c] AS BIGINT)".into())));
        }
        for t in ["real", "float", "decimal", "numeric", "money", "smallmoney"] {
            assert_eq!(field_cast(t, "[c]"), Some((FieldType::Double, "CAST([c] AS FLOAT)".into())));
        }
        assert_eq!(field_cast("date", "[c]"), Some((FieldType::Date, "CONVERT(NVARCHAR(40), [c], 126)".into())));
        for t in ["datetime", "datetime2", "smalldatetime"] {
            assert_eq!(field_cast(t, "[c]"), Some((FieldType::DateTime, "CONVERT(NVARCHAR(40), [c], 126)".into())));
        }
        assert_eq!(
            field_cast("datetimeoffset", "[c]"),
            Some((FieldType::DateTime, "CONVERT(NVARCHAR(40), CAST([c] AS DATETIME2), 126) + DATENAME(TZOFFSET, [c])".into()))
        );
        assert_eq!(field_cast("time", "[c]"), Some((FieldType::Text, "CONVERT(NVARCHAR(40), [c], 126)".into())));
        assert_eq!(field_cast("uniqueidentifier", "[c]"), Some((FieldType::Text, "CAST([c] AS NVARCHAR(MAX))".into())));
    }

    #[test]
    fn refused_database_view_is_not_a_whole_table_sample() {
        let r = Reproject::from_crs(Crs::from_epsg(32617).unwrap(), &mut crate::loss::Notes::new());
        let req = Request { extent: Some(Extent::new(-120.0, -30.0, 10.0, 30.0)), limit: 10, own: None };
        let all = Extent::new(-84.0, 0.0, -78.0, 25.0);
        assert!(native_window(&req, all, &r, false, 160).unwrap_err().to_string().contains("can't be bounded"));
        let clean = Request { extent: Some(Extent::new(-84.0, 30.0, -78.0, 40.0)), limit: 10, own: None };
        assert!(native_window(&clean, Extent::EMPTY, &r, false, 160).unwrap().is_some());
    }

    #[test]
    fn native_windows_respect_database_compatibility() {
        let reproject = Reproject::from_crs(Crs::LonLat, &mut crate::loss::Notes::new());
        let req = Request { extent: Some(Extent::new(-180.0, -90.0, 180.0, 90.0)), limit: 100, own: None };
        for compatibility in [0, 80, 90, 100] {
            assert_eq!(native_window(&req, Extent::EMPTY, &reproject, true, compatibility).unwrap(), None);
        }
        for compatibility in [110, 120, 160] {
            let window = native_window(&req, Extent::EMPTY, &reproject, true, compatibility).unwrap().unwrap_or_default();
            assert!(window.starts_with("POLYGON((-179.9999 -89.9999, "), "{window}");
            assert!(window.ends_with(", -179.9999 -89.9999))"), "{window}");
        }
        for compatibility in [0, 80, 90, 100, 110, 120, 160] {
            assert_eq!(
                native_window(&req, Extent::EMPTY, &reproject, false, compatibility).unwrap().as_deref(),
                Some("POLYGON((-180 -90, 180 -90, 180 90, -180 90, -180 -90))"),
            );
        }
        assert_eq!(native_window(&req, Extent::new(-10.0, -10.0, 10.0, 10.0), &reproject, true, 110).unwrap(), None);
        assert_eq!(native_window(&Request { extent: None, limit: 100, own: None }, Extent::EMPTY, &reproject, true, 110).unwrap(), None);
    }

    #[test]
    fn boxes_keep_clear_of_geodesic_edges() {
        assert_eq!(box_text(&Extent::new(0.0, 0.0, 1000.0, 500.0), false).as_deref(), Some("POLYGON((0 0, 1000 0, 1000 500, 0 500, 0 0))"));
        for e in [Extent::new(-200.0, -95.0, 200.0, 95.0), Extent::new(-180.0, -60.0, 0.0, 0.0)] {
            let polygon = box_text(&e, true).unwrap_or_default();
            let points: Vec<(f64, f64)> = polygon
                .trim_start_matches("POLYGON((")
                .trim_end_matches("))")
                .split(", ")
                .filter_map(|p| p.split_once(' ').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?))))
                .collect();
            assert_eq!(points.first(), points.last());
            assert!(points.iter().all(|(x, y)| x.abs() <= 179.9999 && y.abs() <= 89.9999));
            let area: f64 = points.windows(2).map(|p| p[0].0 * p[1].1 - p[1].0 * p[0].1).sum();
            assert!(area > 0.0, "ring must be counter-clockwise: {polygon}");
        }
        assert_eq!(box_text(&Extent::EMPTY, true), None);
        assert_eq!(box_text(&Extent::new(190.0, 0.0, 200.0, 10.0), true), None);
        assert_eq!(box_text(&Extent::new(0.0, 0.0, f64::INFINITY, 1.0), false), None);
    }

    /// The geometry is asked for with its heights and measures, and only a curve is made straight.
    #[test]
    fn rows_are_read_with_heights_and_measures() {
        let (_, p) = projection("g", [("id".to_string(), "int".to_string()), ("g".to_string(), "geometry".to_string())], Some("id"));
        assert_eq!(
            p.select[1],
            "CASE WHEN i0.MinDbCompatibilityLevel() = 100 THEN i0.AsBinaryZM() ELSE i0.STCurveToLine().AsBinaryZM() END"
        );
    }

    #[test]
    fn zm_probe_counts_curves_with_heights_or_measures() {
        assert_eq!(
            zm_probe("[dbo].[t]", "[g]", "[g] IS NOT NULL AND [g].STSrid = 4326"),
            "SELECT COUNT_BIG(*) FROM [dbo].[t] t WHERE [g] IS NOT NULL AND [g].STSrid = 4326 AND [g].MinDbCompatibilityLevel() > 100 AND ([g].HasZ = 1 OR [g].HasM = 1)"
        );
    }

    #[test]
    fn zm_counts_become_notes() {
        let noted = |probe: Result<Option<Option<u64>>>| {
            let mut info = SourceInfo {
                name: "t".into(),
                format: "SQL Server",
                geometry_type: GeometryType::Point,
                fields: vec![],
                extent: Extent::EMPTY,
                count: Some(3),
                crs: "EPSG:4326".into(),
                indexed: false,
                notes: Default::default(),
                zm_dropped: false,
                crs_block: None,
            };
            note_zm(&mut info, probe);
            info
        };
        let none = noted(Ok(Some(Some(0))));
        assert!(!none.zm_dropped && none.notes.is_empty(), "{:?}", none.notes);
        let two = noted(Ok(Some(Some(2))));
        assert!(
            two.zm_dropped && two.notes == [crate::loss::Note::loss(crate::loss::LossCode::DroppedZm, crate::zm_note(Some(2)))],
            "{:?}",
            two.notes
        );
        let uncounted = noted(Ok(Some(None)));
        assert!(
            uncounted.zm_dropped && uncounted.notes == [crate::loss::Note::loss(crate::loss::LossCode::DroppedZm, crate::zm_note(None))],
            "{:?}",
            uncounted.notes
        );
        let slow = noted(Ok(None));
        assert!(!slow.zm_dropped && slow.notes.len() == 1 && slow.notes[0].contains("within 10 s"), "{:?}", slow.notes);
        let failed = noted(Err(DataError::Format("permission denied".into())));
        assert!(!failed.zm_dropped && failed.notes.len() == 1 && failed.notes[0].contains("permission denied"), "{:?}", failed.notes);
    }

    #[cfg(not(windows))]
    #[test]
    fn windows_auth_requires_windows() {
        assert!(auth_method(&Login::Windows("CORP\\ana".into()), Some("pw")).is_err());
        assert!(auth_method(&Login::Integrated, None).is_err());
    }

    /// `RUSTGIS_TEST_MSSQL=mssql://user:password@host/database?... cargo test -- --ignored sqlserver_live --nocapture`;
    /// `RUSTGIS_TEST_SDE=<address>` instead names a database holding an enterprise geodatabase.
    #[test]
    #[ignore = "needs a live SQL Server database in RUSTGIS_TEST_MSSQL"]
    fn sqlserver_live() {
        let sde = std::env::var("RUSTGIS_TEST_SDE").ok();
        let Some(address) = sde.clone().or_else(|| std::env::var("RUSTGIS_TEST_MSSQL").ok()) else { return };
        let super::super::duckdb::Database::Sqlserver(address) = super::super::duckdb::Database::parse(&address) else {
            panic!("not a connection")
        };
        let conn = connect(&address, true).unwrap_or_else(|e| panic!("{e}"));
        *conn.client.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let all = tables(&conn).unwrap_or_else(|e| panic!("after a dropped connection: {e}"));
        assert!(!all.is_empty());
        if sde.is_some() {
            let catalog = geodatabase(&conn).unwrap_or_else(|| panic!("no geodatabase: {:?}", geodatabase_problem(&conn)));
            let (item, table) = catalog
                .items
                .iter()
                .filter(|i| i.kind == super::super::geodatabase::ItemKind::FeatureClass)
                .find_map(|i| find_table(&conn, &format!("{}.{}", i.schema, i.table)).ok().map(|t| (i, t)))
                .unwrap_or_else(|| panic!("no feature class with a native spatial column"));
            let src = SqlServerSource::open(conn.clone(), table.clone(), None, None).unwrap_or_else(|e| panic!("{}: {e}", item.name));
            assert_eq!(src.info().name, item.alias.clone().unwrap_or_else(|| table.label()));
            println!(
                "geodatabase {:?} owner={} items={}: {} notes={:?}",
                catalog.release,
                catalog.owner,
                catalog.items.len(),
                src.info().name,
                src.info().notes
            );
            let listing =
                geodatabase_tables(&conn).unwrap_or_else(|e| panic!("{e}")).unwrap_or_else(|| panic!("a geodatabase lists nothing"));
            println!(
                "listing: datasets={:?} classes={} tables={} other={}",
                listing.datasets,
                listing.classes.len(),
                listing.tables.len(),
                listing.other.len()
            );
            if let Some(item) = listing.tables.first() {
                let (data, report) = read_table(&conn, item, 100).unwrap_or_else(|e| panic!("{}: {e}", item.name));
                assert_eq!(data.geometry_type, GeometryType::None);
                assert!(data.features.len() <= 100);
                assert!(data.features.iter().all(|f| f.geometry.is_none() && f.attrs.len() == data.fields.len()));
                println!("{}: {} fields, {} rows, messages={:?}", data.name, data.fields.len(), data.features.len(), report.messages);
            }
        }
        for t in &all {
            let fams = match families(&conn, t) {
                Ok(fams) => fams,
                // A geodatabase class RustGIS refuses to read is refused by its probe too.
                Err(DataError::Unsupported(why)) if sde.is_some() => {
                    println!("{}: {why}", t.label());
                    continue;
                }
                Err(e) => panic!("{}: {e}", t.label()),
            };
            for f in fams {
                let src = match SqlServerSource::open(conn.clone(), t.clone(), Some(f), None) {
                    Ok(src) => src,
                    // A geodatabase class RustGIS refuses to read (a versioned class without its view).
                    Err(DataError::Unsupported(why)) if sde.is_some() => {
                        println!("{}: {why}", t.label());
                        continue;
                    }
                    Err(e) => panic!("{}: {e}", t.label()),
                };
                let i = src.info();
                let whole = match src.read(&Request { extent: None, limit: 250_000, own: None }) {
                    Ok(whole) => whole,
                    // A table too large to count and sample whole in the statement timeout says so;
                    // its reads by extent are what a map asks for.
                    Err(e) if e.to_string() == timed_out(STATEMENT_TIMEOUT).to_string() => {
                        println!(
                            "{} {} rows={:?} idx={} notes={:?}: not read whole, {e}",
                            t.label(),
                            f.label(),
                            i.count,
                            i.indexed,
                            i.notes
                        );
                        continue;
                    }
                    Err(e) => panic!("{}: {e}", t.label()),
                };
                let e = i.extent;
                let q = Extent::new(e.min_x, e.min_y, e.min_x + e.width() / 2.0, e.min_y + e.height() / 2.0);
                // A table whose extent couldn't be measured in time has no quarter to ask for.
                let part = if e.is_empty() {
                    Batch::default()
                } else {
                    src.read(&Request { extent: Some(q), limit: 1000, own: None }).unwrap_or_else(|e| panic!("{}: {e}", t.label()))
                };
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
                let sample = src.read(&Request { extent: None, limit: 1, own: None }).unwrap_or_else(|e| panic!("{e}"));
                assert!(sample.features.len() <= 1);
                assert_eq!(sample.matched, whole.matched);
                println!(
                    "{} {} rows={:?} idx={} crs={} extent={:?} all={} matched={} complete={} skipped={} quarter={} notes={:?} features={:?}",
                    t.label(),
                    f.label(),
                    i.count,
                    i.indexed,
                    i.crs,
                    e,
                    whole.features.len(),
                    whole.matched,
                    whole.complete,
                    whole.skipped,
                    part.features.len(),
                    i.notes,
                    whole.features
                );
            }
        }
    }

    #[test]
    fn an_untrusted_certificate_says_how_to_connect_anyway() {
        let tls = |m: &str| err(tiberius::error::Error::Tls(m.into())).to_string();
        let raw = "Error forming TLS connection: the server's certificate was rejected during the TLS handshake: UnknownIssuer. To connect anyway you can: (1) trust a specific CA";
        let said = tls(raw);
        assert!(said.contains("trust-server-certificate=true"), "{said}");
        assert!(!said.contains("Config::"), "{said}");
        // Other TLS failures keep their own words.
        assert!(tls("protocol version not supported").contains("protocol version"));
    }

    #[test]
    #[ignore = "needs a live SQL Server database with table creation rights in RUSTGIS_TEST_MSSQL"]
    fn sqlserver_live_other_srids_are_counted_and_clean_tables_are_silent() {
        let Ok(address) = std::env::var("RUSTGIS_TEST_MSSQL") else { return };
        let super::super::duckdb::Database::Sqlserver(address) = super::super::duckdb::Database::parse(&address) else {
            panic!("not a connection")
        };
        let conn = connect(&address, true).unwrap_or_else(|e| panic!("{e}"));
        let run = |sql: &str| conn.query(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"));
        let name = format!("rustgis_srid_test_{}", std::process::id());
        struct Dropped<'a>(&'a Conn, &'a str);
        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                let _ = self.0.query(&format!("DROP TABLE IF EXISTS dbo.{0}_mixed, dbo.{0}_clean", self.1), &[]);
            }
        }
        let _dropped = Dropped(&conn, &name);
        run(&format!("DROP TABLE IF EXISTS dbo.{name}_mixed, dbo.{name}_clean"));
        run(&format!("CREATE TABLE dbo.{name}_mixed (id INT PRIMARY KEY, g geometry NOT NULL)"));
        run(&format!("INSERT INTO dbo.{name}_mixed VALUES (1, geometry::Point(1, 2, 4326)), (2, geometry::Point(3, 4, 3857))"));
        run(&format!("CREATE TABLE dbo.{name}_clean (id INT PRIMARY KEY, g geometry NOT NULL)"));
        run(&format!("INSERT INTO dbo.{name}_clean VALUES (1, geometry::Point(1, 2, 4326)), (2, geometry::Point(3, 4, 4326))"));
        let open = |suffix: &str| {
            let table = find_table(&conn, &format!("{name}_{suffix}")).unwrap_or_else(|e| panic!("{e}"));
            SqlServerSource::open(conn.clone(), table, Some(Family::Points), None).unwrap_or_else(|e| panic!("{e}"))
        };
        let mixed = open("mixed");
        let losses: Vec<_> = mixed.info().notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedFeature)).collect();
        assert_eq!(losses.len(), 1, "{:?}", mixed.info().notes);
        assert!(losses[0].contains("1 row was left out") && losses[0].contains("EPSG:"), "{}", losses[0].text);
        let clean = open("clean");
        assert!(!clean.info().notes.iter().any(|n| n.contains("doesn't fix a coordinate system")), "{:?}", clean.info().notes);
    }

    /// `RUSTGIS_TEST_MSSQL=… cargo test -- --ignored sqlserver_live_zm`: creates and drops two
    /// tables in the database.
    #[test]
    #[ignore = "needs a live SQL Server database with table creation rights in RUSTGIS_TEST_MSSQL"]
    fn sqlserver_live_zm() {
        let Ok(address) = std::env::var("RUSTGIS_TEST_MSSQL") else { return };
        let super::super::duckdb::Database::Sqlserver(address) = super::super::duckdb::Database::parse(&address) else {
            panic!("not a connection")
        };
        let conn = connect(&address, true).unwrap_or_else(|e| panic!("{e}"));
        let run = |sql: &str| conn.query(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"));
        // Names of their own, so the test never touches an existing table: CREATE TABLE fails on one.
        let tag = std::process::id();
        let (zm_name, flat_name) = (format!("rustgis_zm_test_{tag}"), format!("rustgis_flat_test_{tag}"));
        for (name, rows) in [
            (
                &zm_name,
                &[
                    "POINT (1 2 3)",
                    "POINT (1 2 NULL 4)",
                    "POINT (5 6)",
                    "LINESTRING (0 0 1 7, 1 0 NULL 8, 1 1 3 9)",
                    "CIRCULARSTRING (0 0 5 7, 1 1 5 8, 2 0 5 9)",
                ][..],
            ),
            (&flat_name, &["POINT (1 2)", "POINT (5 6)"]),
        ] {
            run(&format!("CREATE TABLE dbo.{name} (id INT PRIMARY KEY IDENTITY, g geometry)"));
            let values = rows.iter().map(|w| format!("(geometry::STGeomFromText('{w}', 4326))")).collect::<Vec<_>>().join(", ");
            run(&format!("INSERT INTO dbo.{name} (g) VALUES {values}"));
        }
        let open = |name: &str, family: Family| {
            let t = find_table(&conn, name).unwrap_or_else(|e| panic!("{e}"));
            let src = SqlServerSource::open(conn.clone(), t, Some(family), None).unwrap_or_else(|e| panic!("{e}"));
            let (ds, report) = crate::source::materialize(&src).unwrap_or_else(|e| panic!("{e}"));
            let zm: Vec<_> = (0..ds.features.len())
                .map(|k| {
                    let zm = ds.features.zm(k);
                    (zm.as_deref().and_then(crate::Zm::z).map(<[f64]>::to_vec), zm.as_deref().and_then(crate::Zm::m).map(<[f64]>::to_vec))
                })
                .collect();
            (src.info, report, zm)
        };
        let (points, points_report, points_zm) = open(&zm_name, Family::Points);
        let (lines, lines_report, lines_zm) = open(&zm_name, Family::Lines);
        let (flat, flat_report, flat_zm) = open(&flat_name, Family::Points);
        run(&format!("DROP TABLE dbo.{zm_name}; DROP TABLE dbo.{flat_name}"));
        let said = |r: &crate::ReadReport| r.messages.iter().any(|n| n.loss == Some(crate::loss::LossCode::DroppedZm));
        assert_eq!(points_zm, [(Some(vec![3.0]), None), (None, Some(vec![4.0])), (None, None)]);
        assert!(!points.zm_dropped && !said(&points_report), "{:?}", points.notes);
        assert_eq!(lines_zm[0].0.as_deref().map(|z| (z[0], z[1].is_nan(), z[2])), Some((1.0, true, 3.0)));
        assert_eq!(lines_zm[0].1.as_deref(), Some(&[7.0, 8.0, 9.0][..]));
        // The server drops an arc's values as it makes it straight, which is said.
        assert_eq!(lines_zm[1], (None, None));
        assert!(lines.zm_dropped && lines.notes.says(&crate::zm_note(Some(1))) && said(&lines_report), "{:?}", lines.notes);
        assert_eq!(flat_zm, [(None, None), (None, None)]);
        assert!(!flat.zm_dropped && !said(&flat_report), "{:?}", flat.notes);
    }

    /// A walk hands on every row a complete read gives, with the same ids, for a table with a key
    /// and a view without one; a cancelled walk stops, and its statement on the server, also
    /// while it waits on a lock; and a walk the server sends nothing fails:
    /// `RUSTGIS_TEST_MSSQL=… cargo test -- --ignored sqlserver_live_walks --nocapture`. Creates and
    /// drops two tables and a view in the database.
    #[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
    #[test]
    #[ignore = "needs a live SQL Server database with table creation rights in RUSTGIS_TEST_MSSQL"]
    fn sqlserver_live_walks_a_table_in_chunks() {
        let Ok(given) = std::env::var("RUSTGIS_TEST_MSSQL") else { return };
        let super::super::duckdb::Database::Sqlserver(address) = super::super::duckdb::Database::parse(&given) else {
            panic!("not a connection")
        };
        // A client of its own, to make the tables, hold a lock and watch the walk's session.
        struct Writer(tokio::runtime::Runtime, Client, String);
        impl Writer {
            fn run(&mut self, sql: &str) -> Vec<Row> {
                let Self(rt, client, _) = self;
                rt.block_on(async { client.simple_query(sql).await?.into_first_result().await }).unwrap_or_else(|e| panic!("{sql}: {e}"))
            }
            /// The other sessions' running statements that name the test's tables.
            fn requests(&mut self) -> u64 {
                let sql = format!(
                    "SELECT COUNT_BIG(*) FROM sys.dm_exec_requests r CROSS APPLY sys.dm_exec_sql_text(r.sql_handle) t \
                     WHERE r.session_id <> @@SPID AND t.text LIKE '%{}%'",
                    self.2
                );
                first_count(&self.run(&sql)).unwrap_or(0)
            }
        }
        impl Drop for Writer {
            fn drop(&mut self) {
                // A failed drop leaves the tables behind, under names no other run uses.
                let Self(rt, client, name) = self;
                let sql = format!(
                    "IF @@TRANCOUNT > 0 ROLLBACK; DROP VIEW IF EXISTS dbo.{name}_v; DROP TABLE IF EXISTS dbo.{name}, dbo.{name}_big"
                );
                let _ = rt.block_on(async { client.simple_query(sql).await?.into_results().await });
            }
        }
        let cfg = config(&address).unwrap_or_else(|e| panic!("{e}"));
        let password = super::super::duckdb::remembered_password(&address);
        let (rt, client, ..) = connect_blocking(&cfg, password.as_deref()).unwrap_or_else(|e| panic!("{e}"));
        let name = format!("rustgis_walk_{}", std::process::id());
        let mut writer = Writer(rt, client, name.clone());
        for sql in [
            format!("CREATE TABLE dbo.{name} (id INT PRIMARY KEY, label VARCHAR(60), g geometry NOT NULL)"),
            // Longitude/latitude, x first: rows 1–2,499 lie west of x = 25.
            format!(
                "WITH n AS (SELECT TOP (5000) CAST(ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS INT) AS i FROM sys.all_objects a CROSS JOIN sys.all_objects b) \
                 INSERT INTO dbo.{name} SELECT i, REPLICATE('x', i % 50), geometry::Point(FLOOR(i / 100), (i % 100) / 2.0, 4326) FROM n"
            ),
            format!("CREATE VIEW dbo.{name}_v AS SELECT label, g FROM dbo.{name}"),
            // Half a million rows with a key, sent as they are read, for a walk cancelled partway.
            format!("CREATE TABLE dbo.{name}_big (id INT PRIMARY KEY, label VARCHAR(60), g geometry NOT NULL)"),
            format!(
                "INSERT INTO dbo.{name}_big SELECT (b.id - 1) * 5000 + a.id, a.label, a.g FROM dbo.{name} a JOIN dbo.{name} b ON b.id <= 100"
            ),
        ] {
            writer.run(&sql);
        }
        let conn = connect(&address, true).unwrap_or_else(|e| panic!("{e}"));
        let open = |relation: &str| {
            let table = find_table(&conn, relation).unwrap_or_else(|e| panic!("{e}"));
            SqlServerSource::open(conn.clone(), table, None, None).unwrap_or_else(|e| panic!("{e}"))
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
                    conn.query("SELECT 1", &[])?;
                    chunks += 1;
                    ids.extend(chunk.iter().map(|f| f.id));
                    Ok(())
                })
                .unwrap_or_else(|e| panic!("{e}"));
            assert!(chunks > 1, "{relation}: {chunks} chunks");
            assert_eq!((batch.matched, batch.skipped, batch.complete), (5000, 0, true), "{relation}");
            ids.sort_unstable();
            assert_eq!(ids, expected, "{relation}");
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
        // Whether the server ended the walk's statement within ten seconds.
        let ended = |writer: &mut Writer| {
            let until = std::time::Instant::now() + Duration::from_secs(10);
            while writer.requests() > 0 && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(100)); // test-wait: the server notices a closed connection on its own time
            }
            writer.requests() == 0
        };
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
        assert_eq!(rows, 500_000);
        let probe = Arc::new(crate::progress::tests::Counted { after: Some(1000), ..Default::default() });
        let (started, mut handed) = (std::time::Instant::now(), 0);
        let cancelled = {
            let _progress = crate::progress::install(Some(probe.clone()));
            // Small chunks, of a few hundred rows, so some are handed on before Cancel.
            big.visit_chunks(None, 64 * 1024, &mut |chunk| {
                handed += chunk.len();
                Ok(())
            })
        };
        let stopped = started.elapsed();
        assert!(matches!(cancelled, Err(DataError::Cancelled)), "{cancelled:?}");
        let read = probe.done.load(std::sync::atomic::Ordering::Relaxed);
        assert!(read <= 1001 && handed <= 1001, "read {read} rows, handed on {handed}");
        assert!(handed > 0, "no chunk was handed on before Cancel");
        assert!(ended(&mut writer), "the cancelled walk still runs");
        // How soon the walk stopped: timed, which a busy machine varies.
        eprintln!("cancelled in {stopped:?}, whole in {whole:?}");
        // The connection reads on.
        assert_eq!(open(&name).read(&Request { extent: None, limit: 250_000, own: None }).map(|b| b.features.len()).ok(), Some(5000));

        // A walk waiting on a lock another session holds: Cancel ends it, and its statement.
        let src = open(&name);
        writer.run(&format!("BEGIN TRANSACTION; SELECT TOP (1) id FROM dbo.{name} WITH (TABLOCKX, HOLDLOCK)"));
        let probe = Arc::new(crate::progress::tests::Counted::default());
        let started = std::time::Instant::now();
        let cancelled = std::thread::scope(|scope| {
            let setter = probe.clone();
            scope.spawn(move || {
                std::thread::sleep(Duration::from_secs(1)); // test-wait: the walk is waiting on the lock by then
                setter.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            });
            let _progress = crate::progress::install(Some(probe));
            src.visit_chunks(None, 64 * 1024, &mut |_| Ok(()))
        });
        assert!(matches!(cancelled, Err(DataError::Cancelled)), "{cancelled:?}");
        assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
        assert!(ended(&mut writer), "the cancelled walk still waits on the lock");
        // With nothing to cancel it, a walk fails once the server has sent nothing for its bound.
        let mut discard = |_| Ok(());
        let chunks = super::super::chunk_memory::Chunker::new(64 * 1024, &mut discard).unwrap();
        let idle = src.walk_rows(None, super::super::chunk_memory::ReadRows::Chunks(chunks), Duration::from_secs(2));
        assert!(matches!(&idle, Err(DataError::Format(m)) if m.contains("sent nothing for 2 seconds")), "{idle:?}");
        assert!(ended(&mut writer), "the walk still waits on the lock");
        writer.run("ROLLBACK");
    }

    #[test]
    fn routing_policy_allows_same_host_and_verified_cross_host_and_rejects_insecure_cross_host() {
        let mut cfg = config("mssql://user@sql.example.com/db").unwrap();
        // Verified TLS cross-host redirect is permitted at policy stage.
        assert!(validate_routing_policy(&cfg, "node2.example.com", 1433).is_ok());
        // Same-host redirect (case/bracket insensitive) stays permitted even with Encrypt::Off or trust_cert,
        // while keeping absolute (terminating dot) vs search-relative DNS qualification distinct.
        cfg.encrypt = Encrypt::Off;
        assert!(validate_routing_policy(&cfg, "SQL.EXAMPLE.COM", 1434).is_ok());
        assert!(validate_routing_policy(&cfg, "SQL.EXAMPLE.COM.", 1434).is_err());
        let fqdn_cfg = config("mssql://user@sql.example.com./db?trust-server-certificate=true").unwrap();
        assert!(validate_routing_policy(&fqdn_cfg, "SQL.EXAMPLE.COM.", 1434).is_ok());
        assert!(validate_routing_policy(&fqdn_cfg, "sql.example.com", 1434).is_err());
        // Cross-host with Encrypt::Off must be refused.
        assert!(validate_routing_policy(&cfg, "other.example.com", 1433).is_err());

        cfg.encrypt = Encrypt::Required;
        cfg.trust_cert = true;
        assert!(validate_routing_policy(&cfg, "other.example.com", 1433).is_err());

        // Empty host or zero port is always rejected.
        cfg.trust_cert = false;
        assert!(validate_routing_policy(&cfg, "", 1433).is_err());
        assert!(validate_routing_policy(&cfg, "   ", 1433).is_err());
        assert!(validate_routing_policy(&cfg, "node2.example.com", 0).is_err());

        // IPv6 bracketed vs canonical comparison for same-host check.
        let mut v6_cfg = config("mssql://user@[::1]/db?encrypt=false").unwrap();
        assert!(validate_routing_policy(&v6_cfg, "::1", 1434).is_ok());
        assert!(validate_routing_policy(&v6_cfg, "[::1]", 1434).is_ok());
        v6_cfg.host = "::ffff:127.0.0.1".into();
        assert!(validate_routing_policy(&v6_cfg, "127.0.0.1", 1434).is_ok());

        // DNS lookup input must preserve terminating dot while stripping brackets/whitespace.
        assert_eq!(lookup_routing_host(" sql.example.com. "), "sql.example.com.");
        assert_eq!(lookup_routing_host("[::1]"), "::1");

        // Tiberius treats initial `.` host alias as `localhost`.
        let dot_cfg = config("mssql://user@.:1433/db?trust-server-certificate=true").unwrap();
        assert!(validate_routing_policy(&dot_cfg, "localhost", 1434).is_ok());
        assert!(validate_routing_policy(&dot_cfg, "localhost.", 1434).is_err());
        assert!(validate_routing_policy(&dot_cfg, "other.example.com", 1434).is_err());
    }

    #[test]
    fn routing_addrs_reject_forbidden_and_public_to_private_targets() {
        let public_peer: Option<IpAddr> = Some("203.0.113.10".parse().unwrap());
        let private_peer: Option<IpAddr> = Some("10.0.0.5".parse().unwrap());
        let loopback_peer: Option<IpAddr> = Some("127.0.0.1".parse().unwrap());
        let sa = |s: &str| SocketAddr::new(s.parse().unwrap(), 1433);

        // Allowed: public -> public, loopback -> loopback, private -> private.
        assert!(validate_routing_addrs(public_peer, vec![sa("198.51.100.20")]).is_ok());
        assert!(validate_routing_addrs(loopback_peer, vec![sa("127.0.0.1")]).is_ok());
        assert!(validate_routing_addrs(private_peer, vec![sa("10.0.0.8")]).is_ok());

        // Always forbidden regardless of initial peer.
        for peer in [public_peer, private_peer, loopback_peer] {
            for bad in [
                "0.0.0.0",
                "0.1.2.3",
                "::",
                "169.254.169.254",
                "169.254.1.10",
                "fe80::1",
                "100.100.100.200",
                "fd00:ec2::254",
                "::ffff:169.254.169.254",
                "224.0.0.1",
                "ff02::1",
                "255.255.255.255",
            ] {
                assert!(validate_routing_addrs(peer, vec![sa(bad)]).is_err(), "expected {bad} to be rejected for peer {peer:?}");
            }
        }

        // Public initial host must not route to loopback, private, CGNAT, or ULA (even mixed with a public IP).
        for private_target in
            ["127.0.0.1", "::1", "::ffff:127.0.0.1", "10.0.0.1", "172.16.0.1", "192.168.1.1", "100.64.0.1", "fc00::1", "::ffff:10.0.0.1"]
        {
            assert!(validate_routing_addrs(public_peer, vec![sa(private_target)]).is_err(), "expected {private_target} rejected");
            assert!(
                validate_routing_addrs(public_peer, vec![sa("198.51.100.20"), sa(private_target)]).is_err(),
                "expected mixed DNS containing {private_target} rejected"
            );
        }

        // Unknown initial peer fails closed (treated as public).
        assert!(validate_routing_addrs(None, vec![sa("198.51.100.20")]).is_ok());
        for private_target in ["127.0.0.1", "10.0.0.1", "169.254.169.254", "0.1.2.3"] {
            assert!(
                validate_routing_addrs(None, vec![sa(private_target)]).is_err(),
                "expected {private_target} rejected when peer IP is unknown"
            );
        }

        // Empty resolution list is rejected.
        assert!(validate_routing_addrs(public_peer, vec![]).is_err());
    }

    #[test]
    fn connect_routed_tcp_allows_same_host_and_blocks_disallowed_destinations() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let loopback_peer: Option<IpAddr> = Some("127.0.0.1".parse().unwrap());
            let public_peer: Option<IpAddr> = Some("203.0.113.10".parse().unwrap());

            // Allowed: same-host/port (or same-host different-port) loopback redirect connects.
            let cfg_same = config(&format!("mssql://user@127.0.0.1:{port}/db")).unwrap();
            let accept_task = tokio::spawn(async move { listener.accept().await.is_ok() });
            let (stream, routed_host) = connect_routed_tcp(&cfg_same, loopback_peer, "127.0.0.1", port).await.unwrap();
            assert_eq!(routed_host, "127.0.0.1");
            drop(stream);
            assert!(accept_task.await.unwrap());

            // Rejected before TCP connect: public initial host redirected to loopback.
            let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port2 = listener2.local_addr().unwrap().port();
            let cfg_public = config("mssql://user@sql.example.com/db").unwrap();
            let err = connect_routed_tcp(&cfg_public, public_peer, "127.0.0.1", port2).await.unwrap_err();
            assert!(err.to_string().contains("refusing"), "unexpected error: {err}");
            assert!(tokio::time::timeout(Duration::from_millis(50), listener2.accept()).await.is_err());

            // Rejected before TCP connect: cross-host redirect with Encrypt::Off or trust_cert.
            let cfg_plain = config("mssql://user@sql.example.com/db?encrypt=false").unwrap();
            let err_plain = connect_routed_tcp(&cfg_plain, public_peer, "other.example.com", 1433).await.unwrap_err();
            assert!(err_plain.to_string().contains("refusing"), "unexpected error: {err_plain}");

            let cfg_untrusted = config("mssql://user@sql.example.com/db?trust-server-certificate=true").unwrap();
            let err_untrusted = connect_routed_tcp(&cfg_untrusted, public_peer, "other.example.com", 1433).await.unwrap_err();
            assert!(err_untrusted.to_string().contains("refusing"), "unexpected error: {err_untrusted}");

            // Rejected before TCP connect: cloud metadata IP.
            let err_meta = connect_routed_tcp(&cfg_public, public_peer, "169.254.169.254", 1433).await.unwrap_err();
            assert!(err_meta.to_string().contains("refusing"), "unexpected error: {err_meta}");
        });
    }
}
