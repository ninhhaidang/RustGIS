//! Deferred database opens when layers of one database hold their own passwords (#4842).
#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::{isolate_process_test, land_databases, world};
use crate::{Project, Session};

/// A stand-in PostgreSQL server that accepts one `expected` password (serving `public.roads` so
/// `PostgisSource::open` succeeds) and refuses every other password with SQLSTATE `28P01`.
struct AuthPostgres {
    port: u16,
    accepted: Arc<AtomicUsize>,
    passwords: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl AuthPostgres {
    fn start(expected: &str) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let expected = expected.to_string();
        let accepted = Arc::new(AtomicUsize::new(0));
        let passwords = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (took, sent, stopped) = (accepted.clone(), passwords.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let (stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: pace nonblocking accept so the fixture can stop
                        continue;
                    }
                    Err(_) => break,
                };
                took.fetch_add(1, Ordering::SeqCst);
                let (expected, sent) = (expected.clone(), sent.clone());
                std::thread::spawn(move || serve_connection(stream, &expected, &sent));
            }
        });
        Self { port, accepted, passwords, stop }
    }

    fn dsn(&self) -> String {
        format!("postgres:host=127.0.0.1 port={} dbname=ownpw user=me sslmode=disable", self.port)
    }
}

impl Drop for AuthPostgres {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

enum ColVal<'a> {
    Null,
    Text(&'a str),
    Int4(i32),
    Int8(i64),
    Float8(f64),
    Bool(bool),
}

fn send_msg(stream: &mut std::net::TcpStream, tag: u8, payload: &[u8]) -> std::io::Result<()> {
    stream.write_all(&[tag])?;
    stream.write_all(&((payload.len() + 4) as u32).to_be_bytes())?;
    stream.write_all(payload)
}

fn send_row_desc(stream: &mut std::net::TcpStream, cols: &[(&str, u32, i16)], fmts: &[u16]) -> std::io::Result<()> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(cols.len() as u16).to_be_bytes());
    for (i, &(name, oid, size)) in cols.iter().enumerate() {
        buf.extend_from_slice(name.as_bytes());
        buf.push(0);
        buf.extend_from_slice(&0i32.to_be_bytes());
        buf.extend_from_slice(&0i16.to_be_bytes());
        buf.extend_from_slice(&oid.to_be_bytes());
        buf.extend_from_slice(&size.to_be_bytes());
        buf.extend_from_slice(&(-1i32).to_be_bytes());
        let fmt = match fmts {
            [] => 0,
            [single] => *single,
            many => many.get(i).copied().unwrap_or(0),
        };
        buf.extend_from_slice(&fmt.to_be_bytes());
    }
    send_msg(stream, b'T', &buf)
}

fn send_data_row(stream: &mut std::net::TcpStream, values: &[ColVal<'_>], fmts: &[u16]) -> std::io::Result<()> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(values.len() as u16).to_be_bytes());
    for (i, value) in values.iter().enumerate() {
        let binary = match fmts {
            [] => false,
            [single] => *single == 1,
            many => many.get(i).copied().unwrap_or(0) == 1,
        };
        match *value {
            ColVal::Null => buf.extend_from_slice(&(-1i32).to_be_bytes()),
            ColVal::Text(s) => {
                buf.extend_from_slice(&(s.len() as i32).to_be_bytes());
                buf.extend_from_slice(s.as_bytes());
            }
            ColVal::Int4(v) => {
                let bytes = if binary { v.to_be_bytes().to_vec() } else { v.to_string().into_bytes() };
                buf.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                buf.extend_from_slice(&bytes);
            }
            ColVal::Int8(v) => {
                let bytes = if binary { v.to_be_bytes().to_vec() } else { v.to_string().into_bytes() };
                buf.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                buf.extend_from_slice(&bytes);
            }
            ColVal::Float8(v) => {
                let bytes = if binary { v.to_be_bytes().to_vec() } else { v.to_string().into_bytes() };
                buf.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                buf.extend_from_slice(&bytes);
            }
            ColVal::Bool(v) => {
                let bytes: &[u8] = if binary {
                    if v { &[1] } else { &[0] }
                } else if v {
                    b"t"
                } else {
                    b"f"
                };
                buf.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                buf.extend_from_slice(bytes);
            }
        }
    }
    send_msg(stream, b'D', &buf)
}

fn query_schema(sql: &str) -> Option<&'static [(&'static str, u32, i16)]> {
    if sql.contains("geometry_columns") {
        Some(&[
            ("f_table_schema", 25, -1),
            ("f_table_name", 25, -1),
            ("f_geometry_column", 25, -1),
            ("srid", 23, 4),
            ("type", 25, -1),
            ("geography", 16, 1),
        ])
    } else if sql.contains("pg_control_system") {
        Some(&[("system_identifier", 25, -1), ("current_database", 25, -1)])
    } else if sql.contains("pg_attribute") {
        Some(&[
            ("attname", 25, -1),
            ("typname", 25, -1),
            ("indisprimary", 16, 1),
            ("relkind", 25, -1),
            ("utf8", 16, 1),
            ("indexed", 16, 1),
            ("estimate", 701, 8),
            ("xmin", 701, 8),
            ("ymin", 701, 8),
            ("xmax", 701, 8),
            ("ymax", 701, 8),
        ])
    } else if sql.contains("ST_XMin") {
        Some(&[("c", 20, 8), ("xmin", 701, 8), ("ymin", 701, 8), ("xmax", 701, 8), ("ymax", 701, 8), ("zm", 16, 1)])
    } else {
        None
    }
}

fn read_cstr(buf: &[u8], pos: &mut usize) -> String {
    let start = *pos;
    let end = buf[start..].iter().position(|&b| b == 0).map_or(buf.len(), |i| start + i);
    *pos = (end + 1).min(buf.len());
    String::from_utf8_lossy(&buf[start..end]).into_owned()
}

fn serve_connection(mut stream: std::net::TcpStream, expected: &str, sent: &Mutex<Vec<String>>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let mut length = [0; 4];
    if stream.read_exact(&mut length).is_err() {
        return;
    }
    let n = u32::from_be_bytes(length);
    if !(4..=65536).contains(&n) {
        return;
    }
    let mut startup = vec![0; (n - 4) as usize];
    if stream.read_exact(&mut startup).is_err() || stream.write_all(b"R\0\0\0\x08\0\0\0\x03").is_err() {
        return;
    }
    let mut head = [0; 5];
    if stream.read_exact(&mut head).is_err() || head[0] != b'p' {
        return;
    }
    let n = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
    if !(4..=4096).contains(&n) {
        return;
    }
    let mut pw_buf = vec![0; (n - 4) as usize];
    if stream.read_exact(&mut pw_buf).is_err() {
        return;
    }
    let password = String::from_utf8_lossy(&pw_buf).trim_end_matches('\0').to_string();
    sent.lock().unwrap().push(password.clone());
    if password != expected {
        let fields = b"SFATAL\0VFATAL\0C28P01\0Mpassword authentication failed\0\0";
        let _ = send_msg(&mut stream, b'E', fields);
        return;
    }
    if stream.write_all(b"R\0\0\0\x08\0\0\0\0Z\0\0\0\x05I").is_err() {
        return;
    }

    let mut stmts: HashMap<String, (String, Vec<u32>)> = HashMap::new();
    let mut bound_stmt = String::new();
    let mut bound_fmts: Vec<u16> = Vec::new();
    let mut tx_status: u8 = b'I';

    loop {
        let mut hdr = [0; 5];
        if stream.read_exact(&mut hdr).is_err() {
            break;
        }
        let tag = hdr[0];
        let n = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]);
        if !(4..=65536).contains(&n) {
            break;
        }
        let mut body = vec![0; (n - 4) as usize];
        if stream.read_exact(&mut body).is_err() {
            break;
        }
        match tag {
            b'X' => break,
            b'Q' => {
                let sql = String::from_utf8_lossy(&body).trim_end_matches('\0').to_string();
                for part in sql.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                    let upper = part.to_ascii_uppercase();
                    let complete: &[u8] = if upper.starts_with("BEGIN") {
                        tx_status = b'T';
                        b"BEGIN\0"
                    } else if upper.starts_with("COMMIT") {
                        tx_status = b'I';
                        b"COMMIT\0"
                    } else if upper.starts_with("ROLLBACK") {
                        tx_status = b'I';
                        b"ROLLBACK\0"
                    } else {
                        b"SET\0"
                    };
                    if send_msg(&mut stream, b'C', complete).is_err() {
                        return;
                    }
                }
                if send_msg(&mut stream, b'Z', &[tx_status]).is_err() {
                    return;
                }
            }
            b'P' => {
                let mut pos = 0;
                let stmt = read_cstr(&body, &mut pos);
                let sql = read_cstr(&body, &mut pos);
                let mut param_oids = Vec::new();
                if pos + 2 <= body.len() {
                    let count = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
                    pos += 2;
                    for _ in 0..count {
                        if pos + 4 <= body.len() {
                            param_oids.push(u32::from_be_bytes([body[pos], body[pos + 1], body[pos + 2], body[pos + 3]]));
                            pos += 4;
                        }
                    }
                }
                stmts.insert(stmt, (sql, param_oids));
                if send_msg(&mut stream, b'1', &[]).is_err() {
                    return;
                }
            }
            b'D' => {
                if body.is_empty() {
                    break;
                }
                let kind = body[0];
                let mut pos = 1;
                let name = read_cstr(&body, &mut pos);
                let lookup = if kind == b'S' { &name } else { &bound_stmt };
                let (sql, param_oids) = stmts.get(lookup).cloned().unwrap_or_default();
                if kind == b'S' {
                    let mut pd = Vec::new();
                    pd.extend_from_slice(&(param_oids.len() as u16).to_be_bytes());
                    for oid in &param_oids {
                        pd.extend_from_slice(&oid.to_be_bytes());
                    }
                    if send_msg(&mut stream, b't', &pd).is_err() {
                        return;
                    }
                }
                let res = match query_schema(&sql) {
                    Some(cols) => send_row_desc(&mut stream, cols, if kind == b'P' { &bound_fmts } else { &[] }),
                    None => send_msg(&mut stream, b'n', &[]),
                };
                if res.is_err() {
                    return;
                }
            }
            b'B' => {
                let mut pos = 0;
                let _portal = read_cstr(&body, &mut pos);
                bound_stmt = read_cstr(&body, &mut pos);
                bound_fmts.clear();
                if pos + 2 <= body.len() {
                    let n_pf = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
                    pos += 2 + n_pf * 2;
                }
                if pos + 2 <= body.len() {
                    let n_p = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
                    pos += 2;
                    for _ in 0..n_p {
                        if pos + 4 <= body.len() {
                            let plen = i32::from_be_bytes([body[pos], body[pos + 1], body[pos + 2], body[pos + 3]]);
                            pos += 4;
                            if plen > 0 {
                                pos = pos.saturating_add(plen as usize);
                            }
                        }
                    }
                }
                if pos + 2 <= body.len() {
                    let n_rf = u16::from_be_bytes([body[pos], body[pos + 1]]) as usize;
                    pos += 2;
                    for _ in 0..n_rf {
                        if pos + 2 <= body.len() {
                            bound_fmts.push(u16::from_be_bytes([body[pos], body[pos + 1]]));
                            pos += 2;
                        }
                    }
                }
                if send_msg(&mut stream, b'2', &[]).is_err() {
                    return;
                }
            }
            b'E' => {
                let sql = stmts.get(&bound_stmt).map(|(s, _)| s.as_str()).unwrap_or("");
                let upper = sql.trim_start().to_ascii_uppercase();
                let res = if upper.starts_with("BEGIN") {
                    tx_status = b'T';
                    send_msg(&mut stream, b'C', b"BEGIN\0")
                } else if upper.starts_with("COMMIT") {
                    tx_status = b'I';
                    send_msg(&mut stream, b'C', b"COMMIT\0")
                } else if upper.starts_with("ROLLBACK") {
                    tx_status = b'I';
                    send_msg(&mut stream, b'C', b"ROLLBACK\0")
                } else if upper.starts_with("SET") {
                    send_msg(&mut stream, b'C', b"SET\0")
                } else if sql.contains("geometry_columns") {
                    send_data_row(
                        &mut stream,
                        &[
                            ColVal::Text("public"),
                            ColVal::Text("roads"),
                            ColVal::Text("geom"),
                            ColVal::Int4(4326),
                            ColVal::Text("LINESTRING"),
                            ColVal::Bool(false),
                        ],
                        &bound_fmts,
                    )
                    .and_then(|()| send_msg(&mut stream, b'C', b"SELECT 1\0"))
                } else if sql.contains("pg_control_system") {
                    send_msg(&mut stream, b'C', b"SELECT 0\0")
                } else if sql.contains("pg_attribute") {
                    send_data_row(
                        &mut stream,
                        &[
                            ColVal::Text("id"),
                            ColVal::Text("int4"),
                            ColVal::Bool(true),
                            ColVal::Text("r"),
                            ColVal::Bool(true),
                            ColVal::Bool(true),
                            ColVal::Float8(1.0),
                            ColVal::Float8(0.0),
                            ColVal::Float8(0.0),
                            ColVal::Float8(1.0),
                            ColVal::Float8(1.0),
                        ],
                        &bound_fmts,
                    )
                    .and_then(|()| send_msg(&mut stream, b'C', b"SELECT 1\0"))
                } else if sql.contains("ST_XMin") {
                    send_data_row(
                        &mut stream,
                        &[ColVal::Int8(0), ColVal::Null, ColVal::Null, ColVal::Null, ColVal::Null, ColVal::Bool(false)],
                        &bound_fmts,
                    )
                    .and_then(|()| send_msg(&mut stream, b'C', b"SELECT 1\0"))
                } else {
                    send_msg(&mut stream, b'C', b"SELECT 0\0")
                };
                if res.is_err() {
                    return;
                }
            }
            b'C' => {
                if send_msg(&mut stream, b'3', &[]).is_err() {
                    return;
                }
            }
            b'S' => {
                if send_msg(&mut stream, b'Z', &[tx_status]).is_err() {
                    return;
                }
            }
            b'H' => {
                let _ = stream.flush();
            }
            _ => {}
        }
    }
}

fn project_with_addresses(addresses: &[String]) -> String {
    let mut s = world();
    for (layer, address) in s.map_mut().layers.iter_mut().zip(addresses) {
        layer.source = Some(serde_json::from_value(json!({"postgis":{"database":address,"table":"roads","family":"Lines"}})).unwrap());
    }
    serde_json::to_string(&s.project).unwrap()
}

/// Two layers of one database with different passwords in their own addresses, opened off the
/// frame: the first password's refusal must not stop the second layer from trying its own and
/// opening, while the first is still refused and asked for a login (#4842).
#[test]
fn deferred_own_passwords_refusal_does_not_stop_layer_with_right_password() {
    if isolate_process_test("tests::deferred_own_passwords::deferred_own_passwords_refusal_does_not_stop_layer_with_right_password") {
        return;
    }
    let server = AuthPostgres::start("right-secret");
    let first = format!("{} password=wrong-secret", server.dsn());
    let second = format!("{} password=right-secret", server.dsn());
    let text = project_with_addresses(&[first, second]);

    let mut t = Session::new(Project::default());
    t.in_place_wait = false;
    t.run("connection.new", &json!({"kind":"postgres","name":"Production GIS","address":server.dsn()})).unwrap();
    t.run("project.openText", &json!({"text":text})).unwrap();
    t.notices.clear();
    land_databases(&mut t);

    let first_src = t.map().layers[0].source.as_ref().unwrap();
    let second_src = t.map().layers[1].source.as_ref().unwrap();
    assert!(!first_src.is_open() && first_src.login && first_src.error.is_some(), "first layer must be refused: {:?}", first_src.error);
    assert!(second_src.is_open() && !second_src.login && second_src.error.is_none(), "second layer must open: {:?}", second_src.error);
    let sent = server.passwords.lock().unwrap().clone();
    assert!(sent.iter().any(|p| p == "wrong-secret"), "first password must be tried: {sent:?}");
    assert!(sent.iter().any(|p| p == "right-secret"), "second password must be tried: {sent:?}");
    assert!(t.notices.iter().any(|n| n.text.contains("1 layer(s)") && n.text.contains("Production GIS")), "{:?}", t.notices);
    assert_eq!(t.run("connection.list", &Value::Null).unwrap()["connections"][0]["waiting"], 1);
}

/// When one database has a logged-in saved connection and both a layer without an inline password
/// and layers with their own passwords, a refused inline password rejects neither the saved
/// connection's password nor the other layers' opens (#4842).
#[test]
fn deferred_own_password_refusal_keeps_saved_connection_and_other_layers_open() {
    if isolate_process_test("tests::deferred_own_passwords::deferred_own_password_refusal_keeps_saved_connection_and_other_layers_open") {
        return;
    }
    let server = AuthPostgres::start("right-secret");
    let wrong = format!("{} password=wrong-secret", server.dsn());
    let plain = server.dsn();
    let right = format!("{} password=right-secret", server.dsn());
    let text = project_with_addresses(&[wrong, plain, right]);

    let mut t = Session::new(Project::default());
    t.in_place_wait = false;
    let id = t.run("connection.new", &json!({"kind":"postgres","name":"Production GIS","address":server.dsn()})).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    t.run("connection.login", &json!({"id":id,"password":"right-secret"})).unwrap();
    t.run("project.openText", &json!({"text":text})).unwrap();
    t.notices.clear();
    land_databases(&mut t);

    let wrong_src = t.map().layers[0].source.as_ref().unwrap();
    let plain_src = t.map().layers[1].source.as_ref().unwrap();
    let right_src = t.map().layers[2].source.as_ref().unwrap();
    assert!(
        !wrong_src.is_open() && wrong_src.login && wrong_src.error.is_some(),
        "wrong own-password layer must be refused: {:?}",
        wrong_src.error
    );
    assert!(
        plain_src.is_open() && !plain_src.login && plain_src.error.is_none(),
        "saved-connection layer must open: {:?}",
        plain_src.error
    );
    assert!(
        right_src.is_open() && !right_src.login && right_src.error.is_none(),
        "right own-password layer must open: {:?}",
        right_src.error
    );
    assert!(
        t.database_logins.session_password(&id).is_some_and(|pw| pw.expose() == "right-secret"),
        "saved connection's valid session password must not be rejected by an own-password layer's refusal"
    );
    assert_eq!(t.run("connection.list", &Value::Null).unwrap()["connections"][0]["waiting"], 1);
}

/// Layers of one database without passwords in their addresses still share a single login check
/// when opened off the frame (#4842).
#[test]
fn deferred_layers_without_own_passwords_still_share_one_login_check() {
    if isolate_process_test("tests::deferred_own_passwords::deferred_layers_without_own_passwords_still_share_one_login_check") {
        return;
    }
    let server = AuthPostgres::start("right-secret");
    let text = project_with_addresses(&[server.dsn(), server.dsn()]);

    let mut t = Session::new(Project::default());
    t.in_place_wait = false;
    t.run("connection.new", &json!({"kind":"postgres","name":"Production GIS","address":server.dsn()})).unwrap();
    t.run("connection.login", &json!({"id":"Production GIS","password":"wrong-secret"})).unwrap();
    t.run("project.openText", &json!({"text":text})).unwrap();
    land_databases(&mut t);

    for layer in t.map().layers.iter().take(2) {
        let src = layer.source.as_ref().unwrap();
        assert!(!src.is_open() && src.login, "{}: {:?}", layer.name, src.error);
    }
    assert_eq!(server.accepted.load(Ordering::SeqCst), 1, "two layers without own passwords must share one check");
}
