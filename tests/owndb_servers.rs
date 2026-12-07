//! A system's own database on a server, as its runs use it: each kind the environment names a test database for
//! (`HC_TEST_PG_URL`, `HC_TEST_MYSQL_URL`; nothing is run without one, and each test says past the capture whether
//! it ran: "RAN with …: <test>" or "SKIPPED: <test>: …"). Every test empties that database first, so name one nobody
//! else uses. The tests take turns: the system's address is the process's environment.
mod common;
use cms_harness::owndb::{self, Begin, Want};
use common::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// One kind of server: its test database, and the SQL that differs.
struct Kind {
    name: &'static str,
    url: String,
    /// Empties the database.
    reset: &'static str,
    tables: &'static str,
    /// A table with a column of each type the tests read, and the values put in it.
    types: &'static str,
    put: Value,
    /// What reading them back gives.
    got: Value,
}

/// The kinds the environment names, said for the test that asks (`told`).
fn kinds() -> Vec<Kind> {
    told(servers())
}

/// Postgres alone, for a test of what only it does; said as `kinds` says.
fn postgres() -> Option<Kind> {
    told(servers().into_iter().filter(|k| k.name == "Postgres").collect()).pop()
}

/// `kinds`, said past the capture for the test running on this thread (the harness names it after the test), so
/// that a run with no server named is not read as one that tested them.
fn told(kinds: Vec<Kind>) -> Vec<Kind> {
    let test = std::thread::current().name().unwrap_or("?").to_string();
    match kinds.is_empty() {
        true => tell(&format!("SKIPPED: {test}: no server database named for it (HC_TEST_PG_URL, HC_TEST_MYSQL_URL)")),
        false => tell(&format!("RAN with {}: {test}", kinds.iter().map(|k| k.name).collect::<Vec<_>>().join(", "))),
    }
    kinds
}

fn servers() -> Vec<Kind> {
    let mut out = vec![];
    if let Ok(url) = std::env::var("HC_TEST_PG_URL") {
        out.push(Kind {
            name: "Postgres",
            url,
            reset: "DROP SCHEMA public CASCADE; CREATE SCHEMA public;",
            tables: "CREATE TABLE stock(id INTEGER PRIMARY KEY, qty INTEGER NOT NULL); INSERT INTO stock VALUES (1, 0); CREATE TABLE notes(id SERIAL PRIMARY KEY, text TEXT NOT NULL UNIQUE); CREATE TABLE gate(id INTEGER PRIMARY KEY, n INTEGER NOT NULL); INSERT INTO gate VALUES (1, 0);",
            types: "CREATE TABLE kinds(i INTEGER, b BIGINT, f DOUBLE PRECISION, t TEXT, ok BOOLEAN, d NUMERIC(10,2), day DATE, at TIMESTAMP, atz TIMESTAMPTZ, j JSON, jb JSONB, u UUID, n TEXT); CREATE TABLE odd(span BYTEA); INSERT INTO odd VALUES ('\\x01');",
            put: json!([1, 9007199254740991i64, 1.5, "文字 'quoted'", true, "12.30", "2026-03-01", "2026-03-01 10:20:30.5", "2026-03-01 10:20:30+00", "{\"a\":1}", "{\"a\": 1}", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", null]),
            got: json!({ "i": 1, "b": 9007199254740991i64, "f": 1.5, "t": "文字 'quoted'", "ok": true, "d": "12.30", "day": "2026-03-01", "at": "2026-03-01 10:20:30.5", "atz": "2026-03-01 10:20:30+00", "j": "{\"a\":1}", "jb": "{\"a\": 1}", "u": "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", "n": null }),
        });
    }
    if let Ok(url) = std::env::var("HC_TEST_MYSQL_URL") {
        out.push(Kind {
            name: "MySQL",
            url,
            reset: "DROP TABLE IF EXISTS stock, notes, gate, kinds, odd, half, drafted, _hc_migrations, _hc_history, _hc_commits",
            tables: "CREATE TABLE stock(id INT PRIMARY KEY, qty INT NOT NULL); INSERT INTO stock VALUES (1, 0); CREATE TABLE notes(id INT AUTO_INCREMENT PRIMARY KEY, text VARCHAR(100) NOT NULL UNIQUE) DEFAULT CHARSET=utf8mb4; CREATE TABLE gate(id INT PRIMARY KEY, n INT NOT NULL); INSERT INTO gate VALUES (1, 0);",
            types: "CREATE TABLE kinds(i INT, b BIGINT, f DOUBLE, t VARCHAR(50), ok BOOLEAN, d DECIMAL(10,2), day DATE, at DATETIME(1), j JSON, n VARCHAR(5)) DEFAULT CHARSET=utf8mb4; CREATE TABLE odd(span POINT); INSERT INTO odd VALUES (POINT(1, 2));",
            put: json!([1, 9007199254740991i64, 1.5, "文字 'quoted'", true, "12.30", "2026-03-01", "2026-03-01 10:20:30.5", "{\"a\":1}", null]),
            got: json!({ "i": 1, "b": 9007199254740991i64, "f": 1.5, "t": "文字 'quoted'", "ok": 1, "d": "12.30", "day": "2026-03-01", "at": "2026-03-01 10:20:30.5", "j": "{\"a\": 1}", "n": null }),
        });
    }
    out
}

/// Whether `kind` is a MariaDB, which the tests' MySQL address may name: it keeps a JSON value as it was written, and
/// through ODBC the harness names it as itself.
fn mariadb(kind: &Kind) -> bool {
    kind.name == "MySQL" && owndb::connect(&kind.url, "site").unwrap().run("SELECT VERSION() AS v", &[], Want::One).unwrap().0[0]["v"].as_str().is_some_and(|v| v.contains("MariaDB"))
}

/// A fresh app whose system's own database is `kind`'s, emptied, with a back end over it published.
fn on(kind: &Kind) -> cms_harness::Shared {
    std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
    let mut db = owndb::connect(&kind.url, "site").unwrap();
    db.batch(kind.reset).unwrap();
    drop(db);
    let app = pooled_app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-stock.sql", "content": kind.tables, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/002-kinds.sql", "content": kind.types, "note": "t" }));
    let fns = [
        ("count", "export default function (req) { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); if (req.query.w) sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); return { qty: r.qty } }".to_string()),
        // The same, with three seconds: for a test where it waits for another run's lock as it should.
        ("patient", "export default function (req) { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); if (req.query.w) sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); return { qty: r.qty } }".to_string()),
        ("bulk", "export default function (req) { return sql.many('INSERT INTO notes(text) VALUES (?)', JSON.parse(req.query.rows)) }".to_string()),
        ("both", "export default function () { sql.run(\"INSERT INTO notes(text) VALUES ('kept')\"); db.create('posts', { title: 'not kept' }); return { ok: true } }".to_string()),
        ("kinds", "export default function (req) { const v = JSON.parse(req.query.v); sql.run(`INSERT INTO kinds VALUES (${v.map(() => '?').join(', ')})`, v); return sql.one('SELECT * FROM kinds') }".to_string()),
        ("span", "export default function () { return sql.one('SELECT span FROM odd') }".to_string()),
        // Reads, writes what it read plus one, and writes the harness's data too: it runs at the writer.
        ("bump", "export default function () { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); db.create('posts', { title: 'b' }); return { qty: r.qty } }".to_string()),
        // Reads, then waits at the gate the test holds (`shut`).
        ("hold", "export default function () { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); sql.run('UPDATE gate SET n = n + 1 WHERE id = 1'); return r }".to_string()),
        // Writes its note, then waits at the gate.
        ("gated", "export default function (req) { sql.run('INSERT INTO notes(text) VALUES (?)', [req.query.t]); sql.run('UPDATE gate SET n = n + 1 WHERE id = 1'); return { ok: true } }".to_string()),
        // As `bump`, waiting at the gate between its read and its write.
        ("bumpheld", "export default function () { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); sql.run('UPDATE gate SET n = n + 1 WHERE id = 1'); sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); db.create('posts', { title: 'b' }); return { qty: r.qty } }".to_string()),
        ("add", "export default function (req) { sql.run('INSERT INTO notes(text) VALUES (?)', [req.query.t]); return sql('SELECT text FROM notes ORDER BY text') }".to_string()),
        ("short", "export default function () { return sql.run('UPDATE stock SET qty = ? WHERE id = ?', [1]) }".to_string()),
        // `place` (made by the test that calls these) writes a note from inside a query.
        ("order", "export default function (req) { services.call('out', '/fast'); sql.one('SELECT place(?) AS id', [req.query.t]); db.create('posts', { title: req.query.t }); return { ok: true } }".to_string()),
        ("order2", "export default function (req) { sql.one('SELECT place(?) AS id', [req.query.t]); try { services.call('out', '/fast'); return { called: true } } catch (e) { return { refused: e.message } } }".to_string()),
        ("lock", "export default function () { sql.one('SELECT qty FROM stock WHERE id = 1 FOR UPDATE'); try { services.call('out', '/fast'); return { called: true } } catch (e) { return { refused: e.message } } }".to_string()),
        ("svc", "export default function () { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); services.call('out', '/slow'); return { qty: r.qty } }".to_string()),
        ("login", "export default function () { try { members.login('m@example.com', 'wrong-one') } catch (e) { return { refused: e.message } } return {} }".to_string()),
        ("member", "export default function () { members.create({ email: 'm@example.com', password: 'secret-12', name: 'M' }); return {} }".to_string()),
        // As `bumpheld`, with a wrong password before the gate.
        ("loginbump", "export default function () { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); try { members.login('m@example.com', 'wrong-one') } catch (e) {} sql.run('UPDATE gate SET n = n + 1 WHERE id = 1'); sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); db.create('posts', { title: 'b' }); return { qty: r.qty } }".to_string()),
    ];
    for (name, content) in &fns {
        ok(&app, &b, "write_site_file", json!({ "path": format!("_server/_fn/{name}.js"), "content": content, "note": "t" }));
    }
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "Posts", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "t" }));
    let routes: Vec<Value> = fns.iter().map(|(name, _)| json!({ "method": "GET", "path": format!("/api/{name}"), "fn": name, "time_ms": match *name { "hold" | "gated" | "bumpheld" | "loginbump" => 5000, "patient" => 3000, _ => 500 } })).collect();
    write_routes(&app, "site", &serde_json::to_string(&routes).unwrap());
    let published = publish_all(&app);
    assert!(published.to_string().contains("备份那个数据库是它的主人的事"), "{}: the builder is told the harness took no copy: {published}", kind.name);
    app
}

/// `/v1/slow` has been asked (`service`).
static ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Lets `/v1/slow` answer.
static ANSWER: std::sync::LazyLock<tokio::sync::Notify> = std::sync::LazyLock::new(tokio::sync::Notify::new);

/// An outside service the system may call, registered as `out`: `/v1/slow` answers when the test lets it
/// (`ANSWER`), and says it was asked (`ASKED`).
async fn service(app: &cms_harness::Shared) {
    std::env::set_var("HC_FETCH_ALLOW_PRIVATE", "1");
    let answer = |req: axum::extract::Request| async move {
        if req.uri().path() == "/v1/slow" {
            ASKED.store(true, std::sync::atomic::Ordering::SeqCst);
            ANSWER.notified().await;
        }
        axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from("{}")).unwrap()
    };
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", tcp.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(tcp, axum::Router::new().fallback(answer)).await.unwrap() });
    let form = cms_harness::services::Form { name: "out".into(), base, auth: "none".into(), ..Default::default() };
    cms_harness::services::save(&app.conn(), &app.data_dir, &form).unwrap();
}

/// What the proxy does to what passes through it.
#[derive(Clone, Copy, PartialEq)]
enum Cut {
    Nothing,
    /// The first message to the server that holds these bytes is passed on, then both ends are closed: the
    /// server does what it asks, and its answer is lost.
    Through(&'static [u8]),
    /// As `Through`, and from then on nothing passes on any connection: the server went away after the commit.
    Gone(&'static [u8]),
    /// As `Ask`, and from then on nothing passes on any connection: the server went away before the commit.
    Lost(&'static [u8]),
    /// The first message to the server that holds these bytes is not passed on: both ends are closed instead.
    Ask(&'static [u8]),
    /// Nothing passes either way, and nothing is closed: a server that stopped answering.
    Silence,
    /// The first message to the server that holds these bytes, and all after it on that connection, are not
    /// passed on, and nothing is closed: the server holds the connection open, its transaction with it.
    Hold(&'static [u8]),
}

/// The server's `host:port` in `url`: a URL's, or an `odbc:` address's (`Server=host;Port=port`).
fn target_of(url: &str) -> String {
    match url.strip_prefix("odbc:") {
        Some(conn) => {
            let value = |key: &str| conn.split(';').find_map(|p| p.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case(key)).map(|(_, v)| v.trim().to_string()));
            format!("{}:{}", value("Server").expect("Server="), value("Port").expect("Port="))
        }
        None => url.rsplit_once('@').unwrap().1.split('/').next().unwrap().to_string(),
    }
}

/// A TCP proxy in front of a test database, that does to the connections through it what it is told (`Cut`).
struct Proxy {
    port: u16,
    cut: std::sync::Arc<std::sync::Mutex<Cut>>,
    /// The server's end of each connection made through it, closed when it goes: a connection held open would
    /// keep its transaction, and the locks a later test's reset waits for, until the server gave up on it.
    ends: std::sync::Arc<std::sync::Mutex<Vec<std::net::TcpStream>>>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        for end in self.ends.lock().unwrap().drain(..) {
            let _ = end.shutdown(std::net::Shutdown::Both);
        }
    }
}

impl Proxy {
    fn before(url: &str) -> Proxy {
        use std::io::{Read, Write};
        let target = target_of(url);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cut = std::sync::Arc::new(std::sync::Mutex::new(Cut::Nothing));
        let given = cut.clone();
        let ends = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let made = ends.clone();
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let Ok(server) = std::net::TcpStream::connect(&target) else { continue };
                made.lock().unwrap().push(server.try_clone().unwrap());
                // Each message passed on at once: a driver that sends a statement in two (prepare, then run) would
                // otherwise wait 40 ms on each for the other end's delayed answer.
                let _ = (client.set_nodelay(true), server.set_nodelay(true));
                for (mut from, mut to, answers) in [(client.try_clone().unwrap(), server.try_clone().unwrap(), false), (server, client, true)] {
                    let cut = given.clone();
                    std::thread::spawn(move || {
                        let mut buf = vec![0u8; 1 << 16];
                        let mut held = false;
                        loop {
                            let n = match from.read(&mut buf) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => n,
                            };
                            let chunk = &buf[..n];
                            // A word, not the start of a longer one: `COMMIT`, not `READ COMMITTED`.
                            let holds = |w: &[u8]| chunk.windows(w.len()).enumerate().any(|(i, x)| x == w && !chunk.get(i + w.len()).is_some_and(u8::is_ascii_alphabetic));
                            let mut now = cut.lock().unwrap();
                            match *now {
                                Cut::Silence => continue,
                                _ if held => continue,
                                Cut::Hold(w) if !answers && holds(w) => {
                                    held = true;
                                    continue;
                                }
                                Cut::Gone(w) if !answers && holds(w) => {
                                    *now = Cut::Silence;
                                    let _ = to.write_all(chunk);
                                    break;
                                }
                                Cut::Through(w) if !answers && holds(w) => {
                                    *now = Cut::Nothing;
                                    let _ = to.write_all(chunk);
                                    break;
                                }
                                Cut::Ask(w) if !answers && holds(w) => {
                                    *now = Cut::Nothing;
                                    break;
                                }
                                Cut::Lost(w) if !answers && holds(w) => {
                                    *now = Cut::Silence;
                                    break;
                                }
                                _ => {}
                            }
                            drop(now);
                            if to.write_all(chunk).is_err() {
                                break;
                            }
                        }
                        let _ = from.shutdown(std::net::Shutdown::Both);
                        let _ = to.shutdown(std::net::Shutdown::Both);
                    });
                }
            }
        });
        Proxy { port, cut, ends }
    }

    /// `url` through the proxy.
    fn url(&self, url: &str) -> String {
        match url.strip_prefix("odbc:") {
            Some(conn) => {
                let moved = conn.split(';').map(|p| match p.split_once('=').map(|(k, _)| k.trim().to_ascii_lowercase()).as_deref() {
                    Some("server") => "Server=127.0.0.1".to_string(),
                    Some("port") => format!("Port={}", self.port),
                    _ => p.to_string(),
                });
                format!("odbc:{}", moved.collect::<Vec<_>>().join(";"))
            }
            None => url.replace(&target_of(url), &format!("127.0.0.1:{}", self.port)),
        }
    }

    fn set(&self, cut: Cut) {
        *self.cut.lock().unwrap() = cut;
    }
}

fn rows(app: &cms_harness::Shared, sql: &str) -> Value {
    ok(app, &builder(), "app_data", json!({ "sql": sql }))
}

fn query(v: &Value) -> String {
    percent_encoding::utf8_percent_encode(&v.to_string(), percent_encoding::NON_ALPHANUMERIC).to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn values_go_in_and_come_back_as_json() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let (status, _, body) = get(&app, &format!("/api/kinds?v={}", query(&kind.put)), None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body} {}", kind.name, ok(&app, &builder(), "function_log", json!({})));
        // MariaDB keeps the JSON as it was written; MySQL writes it again its own way.
        let mut got = kind.got.clone();
        if mariadb(&kind) {
            got["j"] = json!("{\"a\":1}");
        }
        assert_eq!(body, got, "{}", kind.name);
        // A type read nowhere here is said, with the way round it.
        let (status, _, _) = get(&app, "/api/span", None).await;
        assert_eq!(status.as_u16(), 500, "{}", kind.name);
        let log = ok(&app, &builder(), "function_log", json!({})).to_string();
        assert!(log.contains("span") && (log.contains("::text") || log.contains("CAST")), "{}: {log}", kind.name);
        // Nothing of the address reaches what the builder reads: not its password, not where the server is.
        let said = ok(&app, &builder(), "app_data", json!({})).to_string();
        let (password, host) = password_and_host(&kind.url);
        assert!(!password.is_empty() && !said.contains(&password) && !said.contains(&host), "{}: {said}", kind.name);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn runs_that_read_then_write_lose_no_update() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        assert_eq!(get(&app, "/api/count", None).await.0.as_u16(), 200);
        // Each reads, then writes what it read plus one, all at once: a run that finds the row changed under it
        // is run again from the start once, or fails saying so; none overwrites another's change.
        let asks = (0..16).map(|_| get(&app, "/api/count?w=1", None));
        let answers = futures_util::future::join_all(asks).await;
        let kept = answers.iter().filter(|(s, _, _)| s.as_u16() == 200).count();
        assert!(kept > 0, "{}", kind.name);
        assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], kept as i64, "{}: no run's update is lost ({kept} kept)", kind.name);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn two_runs_write_at_the_same_moment_without_one_waiting_for_the_other() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        // One run has written its row and is held before it ends: another writes its own row meanwhile.
        let mut gate = shut(&kind);
        let a = app.clone();
        let held = tokio::spawn(async move { get(&a, "/api/gated?t=a", None).await });
        waiting(&kind, 1, || held.is_finished()).await;
        let (status, _, body) = unheld(get(&app, &format!("/api/bulk?rows={}", query(&json!([["b"]]))), None)).await;
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
        assert!(!held.is_finished(), "{}", kind.name);
        gate.rollback();
        let (status, _, body) = held.await.unwrap();
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
        assert_eq!(rows(&app, "SELECT text FROM notes ORDER BY text"), json!([{ "text": "a" }, { "text": "b" }]), "{}", kind.name);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_waiting_for_another_s_lock_stops_at_its_time_limit() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        // Someone else changes the row and keeps it locked.
        let mut other = owndb::connect(&kind.url, "site").unwrap();
        other.begin(Begin::Write).unwrap();
        other.run("UPDATE stock SET qty = 7 WHERE id = 1", &[], Want::Run).unwrap();
        let started = Instant::now();
        let (status, _, _) = get(&app, "/api/count?w=1", None).await;
        let took = started.elapsed();
        assert_eq!(status.as_u16(), 500, "{}", kind.name);
        // Stopped by its own limit, as the log says, not by the server's (Postgres has none, MySQL's is 50 s).
        assert!(took < Duration::from_secs(20), "{}: {took:?}", kind.name);
        let log = ok(&app, &builder(), "function_log", json!({}));
        assert!(log.to_string().contains("时间用完"), "{}: {log}", kind.name);
        other.rollback();
        let (status, _, body) = get(&app, "/api/count?w=1", None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
    }
}

#[tokio::test]
async fn many_rows_go_in_one_call_all_or_none() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let (status, _, body) = get(&app, &format!("/api/bulk?rows={}", query(&json!([["a"], ["b"]]))), None).await;
        assert_eq!((status.as_u16(), body["changes"].as_i64()), (200, Some(2)), "{}: {body}", kind.name);
        let (status, _, _) = get(&app, &format!("/api/bulk?rows={}", query(&json!([["c"], ["a"]]))), None).await;
        assert_eq!(status.as_u16(), 500, "{}", kind.name);
        assert_eq!(rows(&app, "SELECT text FROM notes ORDER BY text"), json!([{ "text": "a" }, { "text": "b" }]), "{}", kind.name);
    }
}

#[tokio::test]
async fn when_the_harness_s_commit_fails_after_the_own_database_s_what_was_kept_is_said() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let other = another_server(&app).expect("a file");
        other
            .execute_batch(
                "CREATE TABLE t_parent(id INTEGER PRIMARY KEY);
                 CREATE TABLE t_fail(x INTEGER REFERENCES t_parent(id) DEFERRABLE INITIALLY DEFERRED);
                 CREATE TRIGGER t_fail AFTER INSERT ON records BEGIN INSERT INTO t_fail VALUES (1); END;",
            )
            .unwrap();
        let (status, _, _) = get(&app, "/api/both", None).await;
        assert_eq!(status.as_u16(), 500, "{}", kind.name);
        assert_eq!(rows(&app, "SELECT text FROM notes"), json!([{ "text": "kept" }]), "{}", kind.name);
        let log = ok(&app, &builder(), "function_log", json!({}));
        assert!(log.to_string().contains("已经存下了"), "{}: {log}", kind.name);
    }
}

#[tokio::test]
async fn a_trial_with_drafted_migrations_is_refused_on_a_server() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let b = builder();
        ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/003-drafted.sql", "content": "CREATE TABLE drafted(x INTEGER); INSERT INTO drafted VALUES (1);", "note": "t" }));
        ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/drafted.js", "content": "export default () => { sql.run('INSERT INTO drafted VALUES (2)'); return sql('SELECT x FROM drafted ORDER BY x') }", "note": "t" }));
        // Changing a table on the live database would lock it (Postgres) or keep the change (MySQL).
        let tried = ok(&app, &b, "run_function", json!({ "path": "/_server/_fn/drafted" }));
        assert!(tried.to_string().contains("先发布迁移"), "{}: {tried}", kind.name);
        // The live data has neither the drafted table nor its rows.
        let tables = ok(&app, &b, "app_data", json!({}))["tables"].to_string();
        assert!(!tables.contains("drafted"), "{}: {tables}", kind.name);
    }
}

#[tokio::test]
async fn a_trial_writes_nothing_live() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let b = builder();
        ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/trial.js", "content": "export default () => { sql.run(\"INSERT INTO notes(text) VALUES ('tried')\"); return sql('SELECT text FROM notes') }", "note": "t" }));
        let tried = ok(&app, &b, "run_function", json!({ "path": "/_server/_fn/trial" }));
        assert_eq!(tried["body"], json!([{ "text": "tried" }]), "{}: {tried}", kind.name);
        assert_eq!(rows(&app, "SELECT count(*) AS n FROM notes")[0]["n"], 0, "{}", kind.name);
        if kind.name == "MySQL" {
            // Text MySQL runs from inside a comment is refused.
            ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/sneak.js", "content": "export default () => sql('SELECT 1 /*!, 2 */ AS x')", "note": "t" }));
            let tried = ok(&app, &b, "run_function", json!({ "path": "/_server/_fn/sneak" }));
            assert!(tried.to_string().contains("/*!"), "{tried}");
        }
    }
}

/// A server gone silent at the end of a trial, or at the commit of a publish's migrations, holds neither (nor the
/// system's writer) until its connection dies: the trial ends at its five seconds, and the publish at its ten. The
/// publish's commit is then asked after by its ticket, as one without migrations (`moved::commit_asked`): it never
/// reached the server, whose transaction is ended, so the builder is told nothing went live, the table not made.
/// MySQL changes tables outside a transaction: it has no such commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_silent_at_a_trial_s_end_or_a_publish_s_commit_holds_neither_without_end() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let b = builder();
        ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/trial.js", "content": "export default () => { sql.run(\"INSERT INTO notes(text) VALUES ('tried')\"); return {} }", "note": "t" }));
        let proxy = Proxy::before(&kind.url);
        std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
        // Hang guards only: without the limits these wait for the connection to die, hours on.
        let within = |f: Box<dyn FnOnce() -> String + Send>| {
            let (said, heard) = std::sync::mpsc::channel();
            std::thread::spawn(move || drop(said.send(f())));
            heard.recv_timeout(Duration::from_secs(60)).expect("not waited for without end")
        };
        proxy.set(Cut::Hold(b"RELEASE SAVEPOINT"));
        let (a, bb) = (app.clone(), b.clone());
        let tried = within(Box::new(move || ok(&a, &bb, "run_function", json!({ "path": "/_server/_fn/trial" })).to_string()));
        // Held at its end until its limit (`SETTLE`, 5 s), then let go: a hold that no longer matched, or a trial
        // refused before it ran, would answer at once.
        let answer: Value = serde_json::from_str(&tried).unwrap();
        assert!(answer["ms"].as_u64().is_some_and(|ms| ms >= 5000), "{}: {tried}", kind.name);
        // Drafted only now: a trial on a server with a migration drafted is refused before it runs.
        ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/003-more.sql", "content": "CREATE TABLE more(x INTEGER);", "note": "t" }));
        if kind.name == "Postgres" {
            let proxy = Proxy::before(&kind.url);
            std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
            proxy.set(Cut::Hold(b"COMMIT"));
            let (a, bb) = (app.clone(), b.clone());
            let said = within(Box::new(move || err(&a, &bb, "publish", json!({ "note": "t" }))));
            assert!(said.contains("什么都没有上线") && !said.contains("不知道"), "{said}");
            std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
            let tables = ok(&app, &b, "app_data", json!({}))["tables"].to_string();
            assert!(!tables.contains("\"more\""), "{}: {tables}", kind.name);
        }
        std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
    }
}

#[tokio::test]
async fn a_migration_that_fails_at_publish_is_said_and_undone_where_the_database_can_undo_it() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let b = builder();
        ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/003-half.sql", "content": "CREATE TABLE half(x INTEGER); ALTER TABLE nothing ADD COLUMN y INTEGER;", "note": "t" }));
        let said = err(&app, &b, "publish", json!({ "note": "t" }));
        assert!(said.contains("003-half.sql"), "{}: {said}", kind.name);
        let tables = ok(&app, &b, "app_data", json!({}))["tables"].to_string();
        match kind.name {
            // MySQL keeps a table made before the statement that failed, and the builder is told so.
            "MySQL" => assert!(said.contains("不能撤回"), "{said}"),
            _ => assert!(!tables.contains("half"), "{}: {tables}", kind.name),
        }
    }
}

#[tokio::test]
async fn a_sqlite_file_the_environment_names_holds_the_tables_in_place_of_app_db() {
    let _one = ONE.lock().await;
    let elsewhere = common::scratch::root().join(format!("hc-own-{:016x}.db", rand::random::<u64>()));
    std::env::set_var("HC_SYSTEM_DB_SITE", format!("sqlite:{}", elsewhere.display()));
    let app = pooled_app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-notes.sql", "content": "CREATE TABLE notes(id INTEGER PRIMARY KEY, text TEXT);", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/note.js", "content": "export default () => sql.run(\"INSERT INTO notes(text) VALUES ('here')\")", "note": "t" }));
    write_routes(&app, "site", r#"[{"method": "GET", "path": "/api/note", "fn": "note"}]"#);
    publish_all(&app);
    let (status, _, body) = get(&app, "/api/note", None).await;
    std::env::remove_var("HC_SYSTEM_DB_SITE");
    assert_eq!(status.as_u16(), 200, "{body}");
    let file = cms_harness::db::Connection::open(&elsewhere).unwrap();
    assert_eq!(file.query_row("SELECT text FROM notes", [], |r| r.get::<_, String>(0)).unwrap(), "here");
    assert!(!cms_harness::appdata::path(&app.data_dir, "site").exists(), "no app.db is made beside it");
    let _ = std::fs::remove_file(&elsewhere);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_at_the_writer_that_finds_what_it_read_changed_runs_again() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        // Learnt as one that writes the harness's data: it runs at the writer from now on.
        assert_eq!(get(&app, "/api/bumpheld", None).await.0.as_u16(), 200, "{}", kind.name);
        changed_meanwhile(&kind, &app, "/api/bumpheld").await;
        assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 3, "{}", kind.name);
    }
}

#[tokio::test]
async fn a_commit_the_database_does_not_answer_is_not_waited_for_without_end() {
    if let Some(kind) = postgres() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        // A check the database makes as it commits, ten seconds long: as a commit waiting for a standby that is gone.
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        db.batch("CREATE FUNCTION slow_check() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(30); RETURN NULL; END $$; CREATE CONSTRAINT TRIGGER slow AFTER INSERT ON notes DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE PROCEDURE slow_check();").unwrap();
        drop(db);
        let started = Instant::now();
        let (status, _, _) = get(&app, "/api/add?t=late", None).await;
        assert_eq!(status.as_u16(), 500);
        // Its half second and the commit's five, not the check's thirty.
        assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
        assert_eq!(rows(&app, "SELECT count(*) AS n FROM notes")[0]["n"], 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn trials_on_a_server_hold_no_lock_live_runs_wait_for() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let b = builder();
        // A trial that read the row and is held before it ends: a live run writes the row without waiting for it.
        let mut gate = shut(&kind);
        let trial = tokio::task::spawn_blocking({
            let app = app.clone();
            move || ok(&app, &builder(), "run_function", json!({ "path": "/api/hold" }))
        });
        waiting(&kind, 1, || trial.is_finished()).await;
        let (status, _, body) = unheld(get(&app, "/api/count?w=1", None)).await;
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
        assert!(!trial.is_finished(), "{}", kind.name);
        gate.rollback();
        assert_eq!(trial.await.unwrap()["status"], 200, "{}", kind.name);
        // Each step of a visit starts from the live data: the one before it ended with its locks.
        let out = ok(&app, &b, "try_requests", json!({ "requests": [{ "path": "/api/add?t=one" }, { "path": "/api/add?t=two" }] }));
        assert_eq!(out["answers"][1]["body"], json!([{ "text": "two" }]), "{}: {out}", kind.name);
        assert_eq!(rows(&app, "SELECT count(*) AS n FROM notes")[0]["n"], 0, "{}", kind.name);
    }
}

#[tokio::test]
async fn a_connection_the_server_closed_while_idle_is_replaced() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        assert_eq!(get(&app, "/api/count", None).await.0.as_u16(), 200, "{}", kind.name);
        // The server ends every other connection to the database, as a restart does.
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        let others = match kind.name {
            "Postgres" => "SELECT pid AS id FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid()",
            _ => "SELECT id FROM information_schema.processlist WHERE db = DATABASE() AND id <> CONNECTION_ID()",
        };
        let (ids, _) = db.run(others, &[], Want::All).unwrap();
        for id in ids.as_array().unwrap() {
            let id = &id["id"];
            let _ = db.batch(&match kind.name {
                "Postgres" => format!("SELECT pg_terminate_backend({id})"),
                _ => format!("KILL {id}"),
            });
        }
        drop(db);
        let (status, _, body) = get(&app, "/api/count", None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body} {}", kind.name, ok(&app, &builder(), "function_log", json!({})));
    }
}

#[tokio::test]
async fn too_few_values_are_said_in_the_database_s_words() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        assert_eq!(get(&app, "/api/short", None).await.0.as_u16(), 500, "{}", kind.name);
        let log = ok(&app, &builder(), "function_log", json!({})).to_string();
        assert!(log.contains("sql 没有运行成功") && !log.contains("连接断了"), "{}: {log}", kind.name);
    }
}

/// `place(t)`: writes a note, from inside a query.
fn placing(kind: &Kind) {
    let mut db = owndb::connect(&kind.url, "site").unwrap();
    db.batch(match kind.name {
        "Postgres" => "CREATE FUNCTION place(t TEXT) RETURNS INTEGER LANGUAGE sql AS $$ INSERT INTO notes(text) VALUES (t) RETURNING id $$",
        _ => "DROP FUNCTION IF EXISTS place; CREATE FUNCTION place(t VARCHAR(100)) RETURNS INT MODIFIES SQL DATA BEGIN INSERT INTO notes(text) VALUES (t); RETURN LAST_INSERT_ID(); END",
    })
    .unwrap();
}

fn posts(app: &cms_harness::Shared) -> i64 {
    app.conn().query_row("SELECT count(*) FROM records WHERE collection = 'posts'", [], |r| r.get(0)).unwrap()
}

/// The `gate` row locked by the test, until it rolls back: `hold`, `gated`, `bumpheld` and `loginbump` wait there, with what
/// they did before it done and held.
fn shut(kind: &Kind) -> Box<dyn owndb::Driver> {
    let mut db = owndb::connect(&kind.url, "site").unwrap();
    db.begin(Begin::Write).unwrap();
    db.run("UPDATE gate SET n = n + 1 WHERE id = 1", &[], Want::Run).unwrap();
    db
}

/// Until `n` transactions wait for a row lock, as the database itself says; what should be waiting must not have
/// ended first (`ended`).
async fn waiting(kind: &Kind, n: i64, ended: impl Fn() -> bool) {
    let sql = match kind.name {
        "Postgres" => "SELECT count(*) AS n FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        _ => "SELECT count(*) AS n FROM information_schema.innodb_trx WHERE trx_state = 'LOCK WAIT'",
    };
    let mut db = owndb::connect(&kind.url, "site").unwrap();
    let started = Instant::now();
    while db.run(sql, &[], Want::One).unwrap().0[0]["n"] != n {
        assert!(!ended(), "{}: it ended before it waited", kind.name);
        assert!(started.elapsed() < Duration::from_secs(60), "{}: {n} never waited", kind.name);
        // MySQL refreshes what `innodb_trx` shows only when it was not read for a tenth of a second.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// `path` (`bumpheld`, `loginbump`) held at the gate after it read the stock row, while another run changes that
/// row; then the gate opens, and both must end well. Postgres's read locks nothing: the other writes at once, and the
/// held run, finding what it read changed, is run again. MySQL's holds the row for the run that read it: the other
/// waits too, and once the first goes on, one of the two is undone as a deadlock and run again.
async fn changed_meanwhile(kind: &Kind, app: &cms_harness::Shared, path: &'static str) {
    let mut gate = shut(kind);
    let a = app.clone();
    let held = tokio::spawn(async move { get(&a, path, None).await });
    waiting(kind, 1, || held.is_finished()).await;
    let c = app.clone();
    let counting = tokio::spawn(async move { get(&c, "/api/patient?w=1", None).await });
    if kind.name == "Postgres" {
        let started = Instant::now();
        while !counting.is_finished() {
            assert!(started.elapsed() < Duration::from_secs(60), "it waited for the run that read");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    } else {
        waiting(kind, 2, || held.is_finished() || counting.is_finished()).await;
    }
    gate.rollback();
    let (status, _, body) = counting.await.unwrap();
    assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
    let (status, _, body) = held.await.unwrap();
    assert_eq!(status.as_u16(), 200, "{}: {body} {}", kind.name, ok(app, &builder(), "function_log", json!({})));
}

/// A hang guard, not a measure: what is awaited must not wait for what the test holds.
async fn unheld<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(60), f).await.expect("it waited for what the test holds")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_write_made_from_inside_a_query_is_never_undone_by_a_wait() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        service(&app).await;
        placing(&kind);
        // It calls a service, writes from inside a query, then moves to the harness's writer: the write is kept.
        let (status, _, body) = get(&app, "/api/order?t=moved", None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body} {}", kind.name, ok(&app, &builder(), "function_log", json!({})));
        // It writes from inside a query, then asks to call a service: refused, as after any write, and the write
        // is kept.
        let (status, _, body) = get(&app, "/api/order2?t=asked", None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
        assert!(body["refused"].as_str().is_some_and(|e| e.contains("写过数据")), "{}: {body}", kind.name);
        assert_eq!(rows(&app, "SELECT text FROM notes ORDER BY text"), json!([{ "text": "asked" }, { "text": "moved" }]), "{}", kind.name);
        // A row locked to be written counts as a write, as the database counts it: the lock is held, the service
        // refused.
        let (status, _, body) = get(&app, "/api/lock", None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
        assert!(body["refused"].as_str().is_some_and(|e| e.contains("写过数据")), "{}: {body}", kind.name);
        // One that only read lets go of what it read while it waits: a write of the same row does not wait for it.
        ASKED.store(false, std::sync::atomic::Ordering::SeqCst);
        let a = app.clone();
        let calling = tokio::spawn(async move { get(&a, "/api/svc", None).await });
        let started = Instant::now();
        while !ASKED.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(started.elapsed() < Duration::from_secs(60), "the service was never asked");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (status, _, body) = unheld(get(&app, "/api/count?w=1", None)).await;
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
        assert!(!calling.is_finished(), "{}", kind.name);
        ANSWER.notify_one();
        assert_eq!(calling.await.unwrap().0.as_u16(), 200, "{}", kind.name);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commit_whose_answer_is_lost_is_kept_or_undone_as_the_database_says() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let proxy = Proxy::before(&kind.url);
        std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
        assert_eq!(get(&app, "/api/count", None).await.0.as_u16(), 200, "{}", kind.name);
        // The server gets the commit; its answer never comes. Asked on a new connection, it says it kept it: the
        // harness's part is kept too.
        proxy.set(Cut::Through(b"COMMIT"));
        let (status, _, body) = get(&app, "/api/both", None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body} {}", kind.name, ok(&app, &builder(), "function_log", json!({})));
        assert_eq!(rows(&app, "SELECT text FROM notes"), json!([{ "text": "kept" }]), "{}", kind.name);
        assert_eq!(posts(&app), 1, "{}", kind.name);
        // The commit never gets to the server: it says it kept nothing, and nothing of the run is kept.
        owndb::connect(&kind.url, "site").unwrap().batch("DELETE FROM notes").unwrap();
        proxy.set(Cut::Ask(b"COMMIT"));
        let (status, _, _) = get(&app, "/api/both", None).await;
        assert_eq!(status.as_u16(), 500, "{}", kind.name);
        let log = ok(&app, &builder(), "function_log", json!({})).to_string();
        assert!(log.contains("没有确认提交") && !log.contains("不知道"), "{}: {log}", kind.name);
        assert_eq!(rows(&app, "SELECT count(*) AS n FROM notes")[0]["n"], 0, "{}", kind.name);
        assert_eq!(posts(&app), 1, "{}", kind.name);
        std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
    }
}

/// A back-office change (`app_rows`, as the row pages make) whose commit gets no answer is asked after on a new
/// connection: kept, it is said done; never sent, not made; and one that cannot be asked after in time is said not
/// known, never not made, with the history entry that tells later which it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_back_office_change_whose_commit_gets_no_answer_is_asked_after() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let (k, b) = (kind.name, builder());
        // Through ODBC the Data pages and `app_rows` are refused, before anything is asked of the database.
        if kind.url.starts_with("odbc:") {
            let e = err(&app, &b, "app_rows", json!({ "table": "stock", "action": "change", "key": 1, "values": { "qty": 5 } }));
            assert!(e.contains("odbc:"), "{k}: {e}");
            tell(&format!("SKIPPED: a_back_office_change_whose_commit_gets_no_answer_is_asked_after: {k} through ODBC, where the Data pages are refused"));
            continue;
        }
        let proxy = Proxy::before(&kind.url);
        std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
        let direct = |sql: &str| owndb::connect(&kind.url, "site").unwrap().run(sql, &[], Want::One).unwrap().0[0].clone();
        let change = |qty: i64| json!({ "table": "stock", "action": "change", "key": 1, "values": { "qty": qty } });
        proxy.set(Cut::Through(b"COMMIT"));
        let done = ok(&app, &b, "app_rows", change(5));
        assert_eq!((direct("SELECT qty FROM stock WHERE id = 1")["qty"].clone(), done["key"].clone()), (json!(5), json!(1)), "{k}: {done}");
        proxy.set(Cut::Ask(b"COMMIT"));
        let e = err(&app, &b, "app_rows", change(6));
        assert!(e.contains("没有改成"), "{k}: {e}");
        assert_eq!(direct("SELECT qty FROM stock WHERE id = 1")["qty"], 5, "{k}");
        // Many rows at once, computed from each: done twice, it would double twice.
        proxy.set(Cut::Gone(b"COMMIT"));
        let e = err(&app, &b, "app_rows", json!({ "table": "stock", "action": "change_many", "all": true, "compute": { "qty": "qty * 2" } }));
        proxy.set(Cut::Nothing);
        std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
        assert!(e.contains("可能改成了") && !e.contains("没有改成"), "{k}: {e}");
        let entry = direct("SELECT max(id) AS id FROM _hc_history")["id"].clone();
        assert!(e.contains(&format!("第 {entry} 条")), "{k}: the entry it names is the one kept: {e}");
        assert_eq!(direct("SELECT qty FROM stock WHERE id = 1")["qty"], 10, "{k}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commit_lost_on_a_connection_the_server_keeps_open_is_ended_there_and_undone() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let proxy = Proxy::before(&kind.url);
        std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
        assert_eq!(get(&app, "/api/count", None).await.0.as_u16(), 200, "{}", kind.name);
        // The commit never reaches the server, which keeps the run's transaction open, its locks and (MySQL) its
        // mark with it: the harness ends that connection on the server, and finds nothing kept.
        proxy.set(Cut::Hold(b"COMMIT"));
        let started = Instant::now();
        let (status, _, _) = get(&app, "/api/both", None).await;
        assert_eq!(status.as_u16(), 500, "{}", kind.name);
        assert!(started.elapsed() < Duration::from_secs(15), "{}: {:?}", kind.name, started.elapsed());
        let log = ok(&app, &builder(), "function_log", json!({})).to_string();
        assert!(log.contains("没有确认提交") && !log.contains("不知道"), "{}: {log}", kind.name);
        std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
        assert_eq!(rows(&app, "SELECT count(*) AS n FROM notes")[0]["n"], 0, "{}", kind.name);
        assert_eq!(posts(&app), 0, "{}", kind.name);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_that_stops_answering_holds_no_run_past_its_time() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let proxy = Proxy::before(&kind.url);
        std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
        // Learnt as one that writes the harness's data: it runs at the writer.
        assert_eq!(get(&app, "/api/bump", None).await.0.as_u16(), 200, "{}: {}", kind.name, ok(&app, &builder(), "function_log", json!({})));
        proxy.set(Cut::Silence);
        let started = Instant::now();
        let (status, _, _) = get(&app, "/api/bump", None).await;
        assert_eq!(status.as_u16(), 500, "{}", kind.name);
        // Its half second, and two more for the statement to say it was stopped: not the server's silence, which
        // has no end.
        assert!(started.elapsed() < Duration::from_secs(20), "{}: {:?}", kind.name, started.elapsed());
        // The writer is free.
        assert!(ok(&app, &builder(), "create_record", json!({ "collection": "posts", "data": { "title": "w" }, "note": "t" }))["id"].is_number());
        std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
    }
}

#[tokio::test]
async fn a_chain_of_trials_on_a_server_says_its_steps_do_not_see_each_other_s_own_tables() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let out = ok(&app, &builder(), "try_requests", json!({ "requests": [{ "path": "/api/add?t=one" }, { "path": "/api/add?t=two" }] }));
        assert_eq!(out["answers"][1]["body"], json!([{ "text": "two" }]), "{}: {out}", kind.name);
        let note = out["note"].as_str().unwrap();
        // Through ODBC a MariaDB is named as itself; natively the harness knows it as MySQL.
        let named = if kind.url.starts_with("odbc:") && mariadb(&kind) { "MariaDB" } else { kind.name };
        assert!(note.contains(named) && note.contains("读不到") && !note.contains("前一个写下的后一个读得到"), "{}: {note}", kind.name);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_wrong_password_in_a_run_done_again_is_counted_once() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        assert_eq!(get(&app, "/api/member", None).await.0.as_u16(), 200, "{}", kind.name);
        let attempts = || app.conn().query_row("SELECT count(*) FROM member_attempts", [], |r| r.get::<_, i64>(0)).unwrap();
        let forget = || app.conn().execute("DELETE FROM member_attempts", []).unwrap();
        // What one wrong password counts.
        forget();
        let (_, _, body) = get(&app, "/api/login", None).await;
        assert!(body["refused"].is_string(), "{body}");
        let once = attempts();
        assert!(once > 0);
        // Learnt as one that writes the harness's data: it runs at the writer.
        assert_eq!(get(&app, "/api/loginbump", None).await.0.as_u16(), 200, "{}", kind.name);
        forget();
        // Run again from the start, its wrong password with it (on MySQL, it or the other).
        changed_meanwhile(&kind, &app, "/api/loginbump").await;
        assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 3, "{}", kind.name);
        assert_eq!(attempts(), once, "{}", kind.name);
    }
}

#[test]
fn a_commit_after_a_failed_statement_keeps_nothing_and_says_so() {
    for kind in kinds() {
        let _one = ONE.blocking_lock();
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        db.batch(kind.reset).unwrap();
        db.batch("CREATE TABLE half(id INTEGER PRIMARY KEY)").unwrap();
        // Each is caught by one guard alone.
        let ways: &[&str] = match kind.name {
            // A failed statement: Postgres answers the COMMIT after it with ROLLBACK, which the driver does not
            // show. Caught by the statement sent with the COMMIT.
            // A failed question about the transaction, the failure then taken back to a savepoint: the server
            // would commit what came before it, but the run could not be asked whether it wrote. Caught by `dead`.
            "Postgres" => &["failed", "unasked"],
            // MySQL ends one itself (a deadlock), and then keeps nothing of it: the driver was not told.
            _ => &["ended"],
        };
        for way in ways {
            db.begin(Begin::Write).unwrap();
            db.run("INSERT INTO half VALUES (1)", &[], Want::Run).unwrap();
            match *way {
                "failed" => assert!(db.run("SELECT no_such_column FROM half", &[], Want::All).is_err()),
                "unasked" => {
                    db.batch("SAVEPOINT before").unwrap();
                    assert!(db.run("SELECT no_such_column FROM half", &[], Want::All).is_err());
                    // Natively the question fails in the transaction the failure ended. psqlODBC takes back the
                    // failed statement alone, and the question is answered: the commit is refused all the same.
                    let written = db.written();
                    assert!(if kind.url.starts_with("odbc:") { written != Some(false) } else { written.is_none() }, "{} {way}: {written:?}", kind.name);
                    db.batch("ROLLBACK TO SAVEPOINT before").unwrap();
                }
                _ => {
                    db.batch("ROLLBACK").unwrap();
                    assert!(db.written() != Some(true), "{}", kind.name);
                }
            }
            assert!(db.commit().is_err(), "{} {way}: a commit that kept nothing is not said to have kept it", kind.name);
            assert!(!db.in_transaction(), "{} {way}", kind.name);
            let (n, _) = db.run("SELECT count(*) AS n FROM half", &[], Want::One).unwrap();
            assert_eq!(n[0]["n"], 0, "{} {way}", kind.name);
        }
        // The connection is fit for the next transaction.
        db.begin(Begin::Write).unwrap();
        db.run("INSERT INTO half VALUES (2)", &[], Want::Run).unwrap();
        db.commit().unwrap();
    }
}

/// A commit still open after its connection was lost is ended on the server by the process the ticket names,
/// and only while that process holds the ticket's transaction: after a failover the number may be another
/// session's, which is left alone.
#[test]
fn asking_after_a_lost_commit_ends_only_the_session_that_holds_it() {
    // Natively a ticket is a transaction's id and a process's number, which a failover may give to others. Through
    // ODBC it is a row of its own, written with the run and asked by its id, with the number asked in that
    // transaction: a session is ended only while it holds that row, and nothing else holds it.
    if servers().iter().any(|k| k.name == "Postgres" && k.url.starts_with("odbc:")) {
        tell("SKIPPED: asking_after_a_lost_commit_ends_only_the_session_that_holds_it: a native Postgres ticket; through ODBC it is a row");
        return;
    }
    let Some(kind) = postgres() else { return };
    let _one = ONE.blocking_lock();
    let mut held = owndb::connect(&kind.url, "site").unwrap();
    held.batch(kind.reset).unwrap();
    held.batch("CREATE TABLE half(id INTEGER PRIMARY KEY)").unwrap();
    held.begin(Begin::Write).unwrap();
    held.run("INSERT INTO half VALUES (1)", &[], Want::Run).unwrap();
    assert_eq!(held.written(), Some(true));
    let ticket = held.ticket("t1", None).unwrap();
    let mut other = owndb::connect(&kind.url, "site").unwrap();
    let (pid, _) = other.run("SELECT pg_backend_pid() AS pid", &[], Want::One).unwrap();
    let mut asker = owndb::connect(&kind.url, "site").unwrap();
    // The ticket's transaction, with the number of a session that does not hold it.
    let (xid, _) = ticket.split_once(':').unwrap();
    assert_eq!(asker.committed(&format!("{xid}:{}", pid[0]["pid"])), None);
    assert!(other.run("SELECT 1 AS one", &[], Want::One).is_ok(), "another session was ended");
    // The ticket as it is: that session is ended, and its transaction with it.
    assert_eq!(asker.committed(&ticket), None);
    let started = Instant::now();
    while asker.committed(&ticket) != Some(false) {
        assert!(started.elapsed() < Duration::from_secs(60), "never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(held.commit().is_err());
}

/// The oldest Postgres the harness takes (`HC_TEST_PG_OLDEST_URL`, Postgres 10) keeps what a run wrote and says
/// whether it wrote; one older (`HC_TEST_PG_TOO_OLD_URL`, 9.6) is refused as it is connected, in a plain sentence.
#[test]
fn the_oldest_postgres_taken_keeps_a_run_s_writes_and_an_older_one_is_refused() {
    // The oldest may be the one the other tests run on too.
    let _one = ONE.blocking_lock();
    let named: Vec<&str> = ["HC_TEST_PG_OLDEST_URL", "HC_TEST_PG_TOO_OLD_URL"].into_iter().filter(|v| std::env::var(v).is_ok()).collect();
    let test = "the_oldest_postgres_taken_keeps_a_run_s_writes_and_an_older_one_is_refused";
    tell(&match named.is_empty() {
        true => format!("SKIPPED: {test}: no database named for it (HC_TEST_PG_OLDEST_URL, HC_TEST_PG_TOO_OLD_URL)"),
        false => format!("RAN with {}: {test}", named.join(", ")),
    });
    if let Ok(url) = std::env::var("HC_TEST_PG_OLDEST_URL") {
        let mut db = owndb::connect(&url, "site").unwrap();
        db.batch("DROP SCHEMA public CASCADE; CREATE SCHEMA public; CREATE TABLE half(id INTEGER PRIMARY KEY)").unwrap();
        db.record_table().unwrap();
        db.begin(Begin::Write).unwrap();
        assert_eq!(db.written(), Some(false));
        db.run("INSERT INTO half VALUES (1)", &[], Want::Run).unwrap();
        assert_eq!(db.written(), Some(true));
        assert!(db.ticket("t1", Some("GET /x")).is_some());
        db.commit().unwrap();
        let (n, _) = db.run("SELECT count(*) AS n FROM half", &[], Want::One).unwrap();
        assert_eq!(n[0]["n"], 1);
    }
    if let Ok(url) = std::env::var("HC_TEST_PG_TOO_OLD_URL") {
        let e = owndb::connect(&url, "site").err().expect("refused");
        assert!(e.contains("9.6") && e.contains("Postgres 10"), "{e}");
    }
}

#[test]
fn a_server_silent_after_the_handshake_is_not_waited_for_past_the_time_given() {
    for kind in kinds() {
        let _one = ONE.blocking_lock();
        let home = common::scratch::root().join(format!("cms-harness-silent-{}", std::process::id()));
        let proxy = Proxy::before(&kind.url);
        // What is asked once connected: the harness's table (natively), the server's version (through ODBC).
        proxy.set(Cut::Hold(match (kind.url.starts_with("odbc:"), kind.name) {
            (false, _) => b"_hc_migrations",
            (true, "Postgres") => b"version()",
            (true, _) => b"version_comment",
        }));
        std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
        let (said, heard) = std::sync::mpsc::channel();
        let dir = home.clone();
        std::thread::spawn(move || drop(said.send(cms_harness::appdata::connect_until(&dir, "site", Some(Instant::now() + Duration::from_millis(500))).err())));
        let e = heard.recv_timeout(Duration::from_secs(5)).expect("given up in time");
        assert!(e.is_some(), "{}", kind.name);
        std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_commit_that_cannot_be_asked_after_in_time_is_said_unsure_and_found_later() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let proxy = Proxy::before(&kind.url);
        std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
        // A run kept on both sides, as most are: nothing to find later.
        assert_eq!(get(&app, "/api/both", None).await.0.as_u16(), 200, "{}", kind.name);
        owndb::connect(&kind.url, "site").unwrap().batch("DELETE FROM notes").unwrap();
        // The server gets the commit and keeps it, then cannot be reached: the visitor is told the truth.
        proxy.set(Cut::Gone(b"COMMIT"));
        let (status, _, body) = get(&app, "/api/both", None).await;
        assert_eq!(status.as_u16(), 500, "{}", kind.name);
        assert_eq!(body["error"], cms_harness::func::UNSURE, "{}: {}", kind.name, ok(&app, &builder(), "function_log", json!({})));
        assert_eq!(posts(&app), 1, "{}: the harness's half is not kept meanwhile", kind.name);
        proxy.set(Cut::Nothing);
        std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
        // A run of this environment's whose harness stopped between the two commits leaves the same.
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        db.batch(&format!("INSERT INTO _hc_commits(id, run) VALUES ('{}.stopped-between', 'POST /api/other')", app.harness_id)).unwrap();
        // A minute later (time moved on here), the server's look finds both, says them, and forgets them.
        db.batch(match kind.name {
            "Postgres" => "UPDATE _hc_commits SET at = at - interval '2 minutes'",
            _ => "UPDATE _hc_commits SET at = at - INTERVAL 2 MINUTE",
        })
        .unwrap();
        assert_eq!(cms_harness::appdata::settle(&app.site()).unwrap(), (2, false), "{}", kind.name);
        let log = ok(&app, &builder(), "function_log", json!({})).to_string();
        assert!(log.contains("_fn/both") && log.contains("/api/other") && log.contains("harness 的改动"), "{}: {log}", kind.name);
        let (left, _) = db.run("SELECT count(*) AS n FROM _hc_commits", &[], Want::One).unwrap();
        assert_eq!(left[0]["n"], 0, "{}", kind.name);
        assert_eq!(cms_harness::appdata::settle(&app.site()).unwrap(), (0, false), "{}", kind.name);
    }
}

/// A run that writes only to its own database, whose commit got no answer and could not be asked after in time: the
/// look finds out later, by the ticket, whether it was kept, says it once, and keeps it for a person to see until
/// they have. On MySQL the ticket is the row the look takes away once it is an hour old: it is asked after first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_commit_of_a_run_with_only_its_own_half_is_found_out_later_and_kept_for_a_person_to_see() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let proxy = Proxy::before(&kind.url);
        std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
        assert_eq!(get(&app, "/api/count", None).await.0.as_u16(), 200, "{}", kind.name);
        let to_check = || -> Vec<(String, String)> {
            let site = app.site();
            let conn = site.read();
            let mut st = conn.prepare("SELECT path, state FROM runs_to_check ORDER BY rowid").unwrap();
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            rows.map(Result::unwrap).collect()
        };
        // Kept there, and then the server could not be reached.
        proxy.set(Cut::Gone(b"COMMIT"));
        let (status, _, body) = get(&app, "/api/add?t=kept", None).await;
        assert_eq!((status.as_u16(), body["error"].as_str()), (500, Some(cms_harness::func::UNSURE)), "{}", kind.name);
        assert_eq!(to_check(), [("/_server/_fn/add".to_string(), "asking".to_string())], "{}", kind.name);
        // Never got there, and then the server could not be reached.
        let proxy = Proxy::before(&kind.url);
        std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
        assert_eq!(get(&app, "/api/count", None).await.0.as_u16(), 200, "{}", kind.name);
        proxy.set(Cut::Lost(b"COMMIT"));
        let (status, _, _) = get(&app, "/api/add?t=undone", None).await;
        assert_eq!(status.as_u16(), 500, "{}", kind.name);
        std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
        // The look comes once the rows are a minute old (time moved on there).
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        // Through ODBC a run without the harness's data has a row on Postgres too, kept an hour as on MySQL.
        db.batch(match (kind.name, kind.url.starts_with("odbc:")) {
            ("Postgres", false) => "UPDATE _hc_commits SET at = at - interval '2 minutes'",
            ("Postgres", true) => "UPDATE _hc_commits SET at = at - interval '2 hours'",
            _ => "UPDATE _hc_commits SET at = at - INTERVAL 2 HOUR",
        })
        .unwrap();
        // A transaction the server still held open is ended at the first look, and is found undone at the next.
        let mut looks = 0;
        while to_check().iter().any(|(_, state)| state == "asking") {
            looks += 1;
            assert!(looks <= 3, "{}: {:?}", kind.name, to_check());
            cms_harness::appdata::settle(&app.site()).unwrap();
        }
        let states: Vec<String> = to_check().into_iter().map(|(_, state)| state).collect();
        assert_eq!(states, ["kept", "undone"], "{}", kind.name);
        assert_eq!(rows(&app, "SELECT text FROM notes"), json!([{ "text": "kept" }]), "{}", kind.name);
        let log = ok(&app, &builder(), "function_log", json!({})).to_string();
        assert!(log.contains("改动存下了") && log.contains("后来问清楚了"), "{}: {log}", kind.name);
        // Said once: a later look says nothing more, and the rows stay until a person has seen them.
        let said = log.matches("后来问清楚了").count();
        cms_harness::appdata::settle(&app.site()).unwrap();
        let log = ok(&app, &builder(), "function_log", json!({})).to_string();
        assert_eq!(log.matches("后来问清楚了").count(), said, "{}", kind.name);
        assert_eq!(to_check().len(), 2, "{}", kind.name);
        let (left, _) = db.run("SELECT count(*) AS n FROM _hc_commits", &[], Want::One).unwrap();
        assert_eq!(left[0]["n"], 0, "{}", kind.name);
    }
}

/// Two environments on one database (a staging beside the live one, a standby promoted while the old one runs on):
/// each looks only at the commits it noted, and another's are left for it, however old.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_environment_s_commits_on_the_same_database_are_left_alone() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let me = app.harness_id.clone();
        assert_eq!(me.len(), 8, "{}: {me}", kind.name);
        assert_eq!(get(&app, "/api/both", None).await.0.as_u16(), 200, "{}", kind.name);
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        let (ours, _) = db.run("SELECT id FROM _hc_commits", &[], Want::All).unwrap();
        assert!(ours[0]["id"].as_str().unwrap().starts_with(&format!("{me}.")), "{}: {ours}", kind.name);
        // Another's: a run whose harness half is not here (it is there), and one without the harness's data.
        // And those of one that has no name (E13: its ledger could not keep one): a named one cannot tell them
        // from its own lost halves, and leaves them to the one that wrote them.
        db.batch("INSERT INTO _hc_commits(id, run) VALUES ('01234567.lost', 'POST /api/theirs'), ('01234567.none', NULL), ('nameless-lost', 'POST /api/nameless'), ('nameless-none', NULL)").unwrap();
        db.batch(match kind.name {
            "Postgres" => "UPDATE _hc_commits SET at = at - interval '2 minutes'",
            _ => "UPDATE _hc_commits SET at = at - INTERVAL 2 MINUTE",
        })
        .unwrap();
        assert_eq!(cms_harness::appdata::settle(&app.site()).unwrap(), (0, false), "{}", kind.name);
        let (left, _) = db.run("SELECT id FROM _hc_commits ORDER BY id", &[], Want::All).unwrap();
        assert_eq!(left, json!([{ "id": "01234567.lost" }, { "id": "01234567.none" }, { "id": "nameless-lost" }, { "id": "nameless-none" }]), "{}", kind.name);
        // The one without a name finds its own, and no named one's.
        let nameless: Vec<Value> = db.unsettled("").unwrap().iter().map(|r| r["id"].clone()).collect();
        assert_eq!(nameless.iter().filter(|id| id.as_str().is_some_and(|id| id.contains('.'))).count(), 0, "{}: {nameless:?}", kind.name);
        assert!(nameless.contains(&json!("nameless-lost")), "{}: {nameless:?}", kind.name);
        let site = app.site();
        assert_eq!(site.read().query_row("SELECT count(*) FROM runs_to_check", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "{}", kind.name);
    }
}

/// Rows of commits come as fast as runs write (on MySQL one for each); the look takes them away as fast, a thousand
/// and more at once, and finds a run whose harness half is missing among them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_rows_of_commits_are_taken_away_as_fast_as_they_come() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        // 1,500 of runs without the harness's data (MySQL writes those), 1,200 with it, all but one of those kept
        // on the harness's side too.
        let me = app.harness_id.clone();
        let none: Vec<String> = (0..1500).map(|i| format!("('{me}.n{i}', NULL)")).collect();
        let both: Vec<String> = (0..1200).map(|i| format!("('{me}.b{i}', 'GET /api/both')")).collect();
        db.batch(&format!("INSERT INTO _hc_commits(id, run) VALUES {}, {}", none.join(", "), both.join(", "))).unwrap();
        // Through ODBC a run without the harness's data has a row on Postgres too, kept an hour as on MySQL.
        db.batch(match (kind.name, kind.url.starts_with("odbc:")) {
            ("Postgres", false) => "UPDATE _hc_commits SET at = at - interval '2 minutes'",
            ("Postgres", true) => "UPDATE _hc_commits SET at = at - interval '2 hours'",
            _ => "UPDATE _hc_commits SET at = at - INTERVAL 2 HOUR",
        })
        .unwrap();
        {
            let site = app.site();
            let conn = site.conn();
            for i in 1..1200 {
                conn.execute("INSERT INTO own_commits(id) VALUES (?1)", [format!("{me}.b{i}")]).unwrap();
            }
        }
        assert_eq!(cms_harness::appdata::settle(&app.site()).unwrap(), (1, false), "{}", kind.name);
        let (left, _) = db.run("SELECT count(*) AS n FROM _hc_commits", &[], Want::One).unwrap();
        assert_eq!(left[0]["n"], 0, "{}", kind.name);
        let here: i64 = app.site().conn().query_row("SELECT count(*) FROM own_commits", [], |r| r.get(0)).unwrap();
        assert_eq!(here, 0, "{}", kind.name);
    }
}

/// A run that used its own database and then failed at its commit there is still known for what it did: it writes,
/// and it did what a run in a batch may not. So it never waits in a batch (`calls::run_live` asks
/// `Outcome::may_wait`, as it asks whether it may join one next time): no later run's statement can undo the batch
/// and run it again, its writes there made twice. Each way its commit can fail: its answer lost and not found out
/// in time (not known whether it was kept: it leaves its row to check), never sent (refused), and kept there with
/// the harness's half then refused. What the server learnt of it is read here.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_whose_own_commit_failed_is_still_one_that_used_its_own_database() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let site = app.site();
        let path = "/_server/_fn/both";
        let learnt = || (site.fn_writes.lock().unwrap().contains(path), site.fn_quick.lock().unwrap().contains(path));
        let to_check = || site.read().query_row("SELECT count(*) FROM runs_to_check", [], |r| r.get::<_, i64>(0)).unwrap();
        // As if its earlier runs had been learnt as ones that write. Not by a run: it would leave its connection idle,
        // straight to the database, and the runs below would take it and not go through their proxy.
        site.fn_writes.lock().unwrap().insert(path.to_string());
        for (cut, said) in [(Cut::Gone(b"COMMIT"), "不知道"), (Cut::Ask(b"COMMIT"), "没有确认提交")] {
            owndb::connect(&kind.url, "site").unwrap().batch("DELETE FROM notes").unwrap();
            let proxy = Proxy::before(&kind.url);
            std::env::set_var("HC_SYSTEM_DB_SITE", proxy.url(&kind.url));
            assert_eq!(get(&app, "/api/count", None).await.0.as_u16(), 200, "{}", kind.name);
            // As if its earlier runs had been quick and harmless.
            site.fn_quick.lock().unwrap().insert(path.to_string());
            let checked = to_check();
            proxy.set(cut);
            let (status, _, body) = get(&app, "/api/both", None).await;
            let log = ok(&app, &builder(), "function_log", json!({})).to_string();
            assert_eq!(status.as_u16(), 500, "{}: {body}", kind.name);
            assert!(log.contains(said), "{}: {log}", kind.name);
            assert_eq!(learnt(), (true, false), "{} ({said}): learnt as one that writes, and that may not join or wait in a batch", kind.name);
            assert_eq!(to_check() - checked, i64::from(said == "不知道"), "{} ({said}): a run whose commit is not known leaves its row to check", kind.name);
            std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
        }
        // Kept there; the harness's half, the row that names that commit with it, refused. On an app of its own: the
        // connections left idle through the proxies above are closed, and a run would take one.
        let app = on(&kind);
        let site = app.site();
        let learnt = || (site.fn_writes.lock().unwrap().contains(path), site.fn_quick.lock().unwrap().contains(path));
        site.fn_writes.lock().unwrap().insert(path.to_string());
        site.conn().execute_batch("CREATE TRIGGER no_note BEFORE INSERT ON own_commits BEGIN SELECT RAISE(ABORT, 'refused on purpose'); END;").unwrap();
        site.fn_quick.lock().unwrap().insert(path.to_string());
        let (status, _, body) = get(&app, "/api/both", None).await;
        let log = ok(&app, &builder(), "function_log", json!({})).to_string();
        assert_eq!(status.as_u16(), 500, "{}: {body}", kind.name);
        assert!(log.contains("refused on purpose") && log.contains("已经存下了"), "{}: {log}", kind.name);
        assert_eq!(learnt(), (true, false), "{} (kept there, refused here): learnt as one that writes, and that may not join or wait in a batch", kind.name);
        site.conn().execute_batch("DROP TRIGGER no_note").unwrap();
    }
}

/// The password and the server in `url`, as the address-hiding checks look for them: a URL's (`host:port`), or an
/// `odbc:` address's (`PWD=`, `Server=` with `Port=`).
fn password_and_host(url: &str) -> (String, String) {
    match url.strip_prefix("odbc:") {
        Some(conn) => {
            let value = |key: &str| conn.split(';').find_map(|p| p.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case(key)).map(|(_, v)| v.trim().to_string()));
            let server = value("Server").unwrap_or_default();
            (value("PWD").or_else(|| value("Password")).unwrap_or_default(), value("Port").map_or(server.clone(), |port| format!("{server}:{port}")))
        }
        None => {
            let (login, at) = url.split_once("://").unwrap().1.rsplit_once('@').unwrap();
            (login.split_once(':').unwrap().1.to_string(), at.split('/').next().unwrap().to_string())
        }
    }
}
