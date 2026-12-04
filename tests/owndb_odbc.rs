//! A system's own database reached through ODBC (`owndb::odbc`), against servers the environment names, each through
//! its vendor's driver: `HC_TEST_ODBC_MSSQL_URL` (SQL Server), `HC_TEST_ODBC_PG_URL` (Postgres through psqlODBC),
//! `HC_TEST_ODBC_MYSQL_URL` (MySQL through MariaDB Connector/ODBC), `HC_TEST_ODBC_ORACLE_URL` (Oracle through Instant
//! Client's driver, with `NLS_LANG=.AL32UTF8` in the environment), each an `odbc:` address. Where the same server is
//! also named for its native driver (`HC_TEST_PG_URL`, `HC_TEST_MYSQL_URL`), what ODBC gives back is compared with
//! what the native driver gives. Unset, a kind is skipped with one line. `speed_against_the_native_driver` is run by
//! hand (`--ignored --nocapture`).
use cms_harness::owndb::{self, Begin, Driver, Ends, Want};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// One kind reached through ODBC, and what is expected of it.
struct Kind {
    name: &'static str,
    url: String,
    /// The same server through its native driver, when the environment names it.
    native: Option<String>,
    /// Whether a table made in a transaction is gone with its rollback.
    ddl_undone: bool,
    /// The kinds table and the row put in it (the values go in as parameters, in this order).
    table: &'static str,
    insert: &'static str,
}

fn kinds() -> Vec<Kind> {
    let mut out = vec![];
    let mut add = |name, var: &str, native: &str, ddl_undone, table, insert| match std::env::var(var) {
        Ok(url) => out.push(Kind { name, url, native: std::env::var(native).ok(), ddl_undone, table, insert }),
        Err(_) => println!("{name} through ODBC: skipped ({var} not set)"),
    };
    add(
        "SQL Server",
        "HC_TEST_ODBC_MSSQL_URL",
        "-",
        true,
        "CREATE TABLE kinds(i INT, b BIGINT, f FLOAT, d DECIMAL(10,2), ok BIT, day DATE, at DATETIME2(3), atz DATETIMEOFFSET(0), t NVARCHAR(50), g VARCHAR(50), n INT, u UNIQUEIDENTIFIER, bin VARBINARY(4))",
        "INSERT INTO kinds(i, b, f, d, ok, day, at, atz, t, g, n, u, bin) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0x0102)",
    );
    add(
        "Postgres",
        "HC_TEST_ODBC_PG_URL",
        "HC_TEST_PG_URL",
        true,
        "CREATE TABLE kinds(i INT, b BIGINT, f DOUBLE PRECISION, d NUMERIC(10,2), ok BOOLEAN, day DATE, at TIMESTAMP(3), atz TIMESTAMPTZ, t TEXT, g TEXT, n INT, u UUID, bin BYTEA)",
        "INSERT INTO kinds(i, b, f, d, ok, day, at, atz, t, g, n, u, bin) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '\\x0102')",
    );
    add(
        "MySQL",
        "HC_TEST_ODBC_MYSQL_URL",
        "HC_TEST_MYSQL_URL",
        false,
        "CREATE TABLE kinds(i INT, b BIGINT, f DOUBLE, d DECIMAL(10,2), ok TINYINT(1), day DATE, at DATETIME(3), atz TIMESTAMP(3) NULL, t VARCHAR(50) CHARACTER SET utf8mb4, g VARCHAR(50) CHARACTER SET gbk, n INT, u CHAR(36), bin VARBINARY(4)) DEFAULT CHARSET=utf8mb4",
        "INSERT INTO kinds(i, b, f, d, ok, day, at, atz, t, g, n, u, bin) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0x0102)",
    );
    add(
        "Oracle",
        "HC_TEST_ODBC_ORACLE_URL",
        "-",
        false,
        "CREATE TABLE kinds(i NUMBER(10), b NUMBER(19), f BINARY_DOUBLE, d NUMBER(10,2), ok BOOLEAN, day DATE, at TIMESTAMP(3), atz TIMESTAMP(0) WITH TIME ZONE, t NVARCHAR2(50), g VARCHAR2(50), n NUMBER(10), u VARCHAR2(36), bin RAW(4))",
        "INSERT INTO kinds(i, b, f, d, ok, day, at, atz, t, g, n, u, bin) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, HEXTORAW('0102'))",
    );
    out
}

fn connect(url: &str) -> Box<dyn Driver> {
    owndb::connect(url, "site").unwrap_or_else(|e| panic!("{e}"))
}

/// The rows `sql` gives, its columns named in small letters: Oracle names those it was not given in quotes in
/// capitals, as its own drivers say them.
fn rows(db: &mut Box<dyn Driver>, sql: &str) -> Value {
    let got = db.run(sql, &[], Want::All).unwrap_or_else(|e| panic!("{sql}: {}", e.said)).0;
    let small = |row: &Value| Value::Object(row.as_object().unwrap().iter().map(|(k, v)| (k.to_lowercase(), v.clone())).collect());
    Value::Array(got.as_array().unwrap().iter().map(small).collect())
}

/// The server's host and port in an `odbc:` address (`Server=host,port`, `Server=host;Port=port`, or Oracle's
/// `DBQ=//host:port/service`), and the address with them changed to `127.0.0.1` and `port`.
fn server(url: &str, port: u16) -> ((String, String), String) {
    let parts: Vec<&str> = url["odbc:".len()..].split(';').collect();
    let value = |key: &str| parts.iter().find_map(|p| p.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case(key)).map(|(_, v)| v.trim()));
    let keyed = |p: &&str, keys: &[&str]| p.split_once('=').is_some_and(|(k, _)| keys.contains(&k.trim().to_ascii_lowercase().as_str()));
    let mut rest: Vec<String> = parts.iter().filter(|p| !keyed(p, &["server", "port", "dbq"])).map(|p| p.to_string()).collect();
    let at = if let Some(dbq) = value("DBQ").and_then(|d| d.strip_prefix("//")) {
        let (place, service) = dbq.split_once('/').unwrap_or((dbq, ""));
        let (host, p) = place.split_once(':').unwrap_or((place, "1521"));
        rest.push(format!("DBQ=//127.0.0.1:{port}/{service}"));
        (host.to_string(), p.to_string())
    } else {
        let named = value("Server").expect("an address with Server= or DBQ=//");
        match named.split_once(',') {
            Some((host, p)) => {
                rest.push(format!("Server=127.0.0.1,{port}"));
                (host.to_string(), p.to_string())
            }
            None => {
                rest.push(format!("Server=127.0.0.1;Port={port}"));
                (named.to_string(), value("Port").expect("an address with Port=").to_string())
            }
        }
    };
    (at, format!("odbc:{}", rest.join(";")))
}

/// Makes `table` afresh, out of any transaction (kept where the kind waits for a commit).
fn fresh(db: &mut Box<dyn Driver>, name: &str, table: &str) {
    db.begin(Begin::Write).unwrap();
    db.batch(&format!("DROP TABLE IF EXISTS {name}")).unwrap();
    db.batch(table).unwrap();
    db.commit().unwrap();
}

const STAMP: &str = "2026-03-01 10:20:30.5";

fn values(kind: &Kind) -> Vec<Value> {
    let atz = match kind.name {
        "SQL Server" | "Oracle" => "2026-03-01 10:20:30 +00:00",
        "Postgres" => "2026-03-01 10:20:30+00",
        _ => "2026-03-01 10:20:30",
    };
    vec![json!(1), json!(9_007_199_254_740_991_i64), json!(1.5), json!("12.30"), json!(true), json!("2026-03-01"), json!(STAMP), json!(atz), json!("文字 'quoted' 😀"), json!("中文汉字"), Value::Null, json!("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11")]
}

#[test]
fn values_come_back_by_their_type_as_the_native_driver_gives_them() {
    for kind in kinds() {
        let mut db = connect(&kind.url);
        fresh(&mut db, "kinds", kind.table);
        db.begin(Begin::Write).unwrap();
        let (made, wrote) = db.run(kind.insert, &values(&kind), Want::Run).unwrap_or_else(|e| panic!("{}: {}", kind.name, e.said));
        assert!(wrote);
        assert_eq!(made["changes"], 1, "{}", kind.name);
        db.commit().unwrap();
        let got = rows(&mut db, "SELECT i, b, f, d, ok, day, at, atz, t, g, n, u FROM kinds")[0].clone();
        println!("{} through ODBC: {got}", kind.name);
        // Numbers as numbers, text as written in any of the server's encodings (`g` is GBK on SQL Server, whose
        // database is Chinese_PRC_CI_AS, and on MySQL), dates and stamps written as Postgres writes them (MySQL's own driver writes
        // every digit of the column: `10:20:30.500`).
        for (column, want) in [("i", json!(1)), ("b", json!(9_007_199_254_740_991_i64)), ("f", json!(1.5)), ("d", json!("12.30")), ("at", json!(STAMP)), ("t", json!("文字 'quoted' 😀")), ("g", json!("中文汉字")), ("n", Value::Null)] {
            assert_eq!(got[column], want, "{} {column}", kind.name);
        }
        // What differs by kind and driver, as measured.
        let (day, ok, atz, u) = match kind.name {
            "SQL Server" => (json!("2026-03-01"), json!(true), json!("2026-03-01 10:20:30 +00:00"), json!("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11")),
            // Oracle's `DATE` holds a time of day; its driver gives a time with its zone in the session's zone, which
            // the driver sets to UTC.
            "Oracle" => (json!("2026-03-01 00:00:00"), json!(true), json!("2026-03-01 10:20:30+00"), json!("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11")),
            // Whether or not the address says `BoolsAsChar=0`, and a time with its zone as Postgres writes it.
            "Postgres" => (json!("2026-03-01"), json!(true), json!("2026-03-01 10:20:30+00"), json!("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11")),
            _ => (json!("2026-03-01"), json!(1), json!("2026-03-01 10:20:30"), json!("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11")),
        };
        assert_eq!((&got["day"], &got["ok"], &got["atz"], &got["u"]), (&day, &ok, &atz, &u), "{}", kind.name);
        // Bytes that are not text are not read, as on the native drivers.
        let refused = db.run("SELECT bin FROM kinds", &[], Want::All).unwrap_err();
        assert!(refused.said.contains("二进制"), "{}: {}", kind.name, refused.said);
        // The same row through the native driver, where there is one: the same, but for what is said above.
        if let Some(native) = &kind.native {
            let mut db = connect(native);
            let mut theirs = rows(&mut db, "SELECT i, b, f, d, ok, day, at, atz, t, g, n, u FROM kinds")[0].clone();
            println!("{} native:       {theirs}", kind.name);
            let mut ours = got.clone();
            // Postgres: every column the same. MySQL's own driver writes every digit of a stamp (`30.500`).
            let differ: &[&str] = if kind.name == "Postgres" { &[] } else { &["ok", "at", "atz"] };
            for &column in differ {
                ours[column] = Value::Null;
                theirs[column] = Value::Null;
            }
            assert_eq!(ours, theirs, "{}", kind.name);
        }
    }
}

#[test]
fn a_transaction_is_all_or_none_and_a_table_made_in_it_goes_where_the_kind_undoes_it() {
    for kind in kinds() {
        let mut db = connect(&kind.url);
        fresh(&mut db, "notes", "CREATE TABLE notes(id INT PRIMARY KEY, text VARCHAR(20))");
        db.batch("DROP TABLE IF EXISTS half").unwrap();
        db.begin(Begin::Write).unwrap();
        db.run("INSERT INTO notes(id, text) VALUES (?, ?)", &[json!(1), json!("a")], Want::Run).unwrap();
        db.migrate("CREATE TABLE half(x INT)").unwrap();
        // The harness's own savepoints, in each kind's words.
        db.batch("SAVEPOINT hc_run").unwrap();
        db.run("INSERT INTO notes(id, text) VALUES (?, ?)", &[json!(2), json!("b")], Want::Run).unwrap();
        db.batch("ROLLBACK TO SAVEPOINT hc_run").unwrap();
        db.batch("RELEASE SAVEPOINT hc_run").unwrap();
        assert_eq!(rows(&mut db, "SELECT id FROM notes"), json!([{ "id": 1 }]), "{}", kind.name);
        db.rollback();
        assert_eq!(db.transactional_ddl(), kind.ddl_undone, "{}", kind.name);
        let tables: Vec<_> = db.tables().unwrap().into_iter().map(|(t, c)| (t.to_lowercase(), c.iter().map(|c| c.to_lowercase()).collect::<Vec<_>>())).collect();
        // MySQL kept the table, and the row of the statement before it (it commits at a change of a table).
        assert_eq!(tables.iter().any(|(t, _)| t == "half"), !kind.ddl_undone, "{}: {tables:?}", kind.name);
        assert_eq!(rows(&mut db, "SELECT count(*) AS n FROM notes")[0]["n"], json!(i32::from(!kind.ddl_undone)), "{}", kind.name);
        // The record of migrations is made once, and is not one of the system's tables.
        db.record_table().unwrap();
        db.record_table().unwrap();
        let tables: Vec<_> = db.tables().unwrap().into_iter().map(|(t, c)| (t.to_lowercase(), c.iter().map(|c| c.to_lowercase()).collect::<Vec<_>>())).collect();
        assert!(tables.contains(&("notes".into(), vec!["id".into(), "text".into()])), "{}: {tables:?}", kind.name);
        assert!(!tables.iter().any(|(t, _)| t.starts_with("_hc_")), "{}: {tables:?}", kind.name);
        db.begin(Begin::Write).unwrap();
        db.run("INSERT INTO _hc_migrations(name, sha, applied_at) VALUES (?, ?, ?)", &[json!("001.sql"), json!("x"), json!("2026-03-01 00:00:00")], Want::Run).unwrap();
        db.rollback();
        db.batch("DROP TABLE IF EXISTS half").unwrap();
    }
}

/// A column the server works out is said so, from the kind's own catalog: ODBC's does not say.
#[test]
fn a_column_the_server_works_out_is_said_so() {
    for kind in kinds() {
        let worked = match kind.name {
            "SQL Server" => "g AS (i * 2)",
            "Postgres" => "g INT GENERATED ALWAYS AS (i * 2) STORED",
            _ => "g INT GENERATED ALWAYS AS (i * 2) VIRTUAL",
        };
        let mut db = connect(&kind.url);
        fresh(&mut db, "worked", &format!("CREATE TABLE worked(id INT PRIMARY KEY, i INT, {worked})"));
        // As the catalog names it (Oracle's in capitals), as the forms are given it.
        let table = db.tables().unwrap().into_iter().map(|(t, _)| t).find(|t| t.eq_ignore_ascii_case("worked")).unwrap();
        let said: Vec<_> = db.columns(&table).unwrap().into_iter().map(|c| (c.name.to_lowercase(), c.key, c.generated)).collect();
        assert_eq!(said, [("id".to_string(), 1, false), ("i".to_string(), 0, false), ("g".to_string(), 0, true)], "{}", kind.name);
    }
}

/// `url` through a TCP proxy that passes everything until the flag it gives is set, then nothing either way, and
/// closes nothing: a server that stopped answering.
fn quiet_proxy(url: &str) -> (String, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let ((host, at), moved) = server(url, port);
    let target = format!("{host}:{at}");
    let quiet = std::sync::Arc::new(AtomicBool::new(false));
    let q = quiet.clone();
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let server = std::net::TcpStream::connect(&target).unwrap();
            let _ = (client.set_nodelay(true), server.set_nodelay(true));
            for (mut from, mut to) in [(client.try_clone().unwrap(), server.try_clone().unwrap()), (server, client)] {
                let q = q.clone();
                std::thread::spawn(move || {
                    let mut buf = [0; 16384];
                    while let Ok(n @ 1..) = from.read(&mut buf) {
                        while q.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        if to.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                });
            }
        }
    });
    (moved, quiet)
}

/// Postgres's `url` through a TCP proxy that passes everything but a cancel (a connection of its own that opens with
/// Postgres's `CancelRequest`), which it takes and drops: a driver whose cancel does nothing, as Oracle's.
fn cancel_dropping_proxy(url: &str) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let ((host, at), moved) = server(url, port);
    let target = format!("{host}:{at}");
    std::thread::spawn(move || {
        for mut client in listener.incoming().flatten() {
            let mut first = [0u8; 8];
            if client.read_exact(&mut first).is_err() || first == [0, 0, 0, 16, 4, 210, 22, 46] {
                continue;
            }
            let mut server = std::net::TcpStream::connect(&target).unwrap();
            let _ = (client.set_nodelay(true), server.set_nodelay(true), server.write_all(&first));
            for (mut from, mut to) in [(client.try_clone().unwrap(), server.try_clone().unwrap()), (server, client)] {
                std::thread::spawn(move || std::io::copy(&mut from, &mut to));
            }
        }
    });
    moved
}

/// Where the cancel does nothing (here Postgres's, dropped on its way, as Oracle's driver does with its own), the
/// run is still said ended two seconds past its time, its connection given up with the statement still running on
/// the server, and the process exits all the same: the thread in the driver is never waited for.
#[test]
fn a_cancel_that_does_nothing_holds_a_run_two_seconds_past_its_time_and_not_the_process() {
    let Some(kind) = kinds().into_iter().find(|k| k.name == "Postgres") else { return };
    if std::env::var_os("HC_TEST_ONLY_CANCEL_DROPPED").is_some() {
        let mut db = connect(&cancel_dropping_proxy(&kind.url));
        db.begin(Begin::Write).unwrap();
        db.stop_at(Some(Instant::now() + Duration::from_millis(500)));
        let started = Instant::now();
        let stopped = db.run("SELECT pg_sleep(30)", &[], Want::All).unwrap_err();
        println!("given up after {:?}: {}", started.elapsed(), stopped.said);
        assert!(started.elapsed() < Duration::from_millis(500) + Duration::from_millis(2600), "{:?}", started.elapsed());
        assert!(stopped.said.contains("停不下来") && stopped.ends == Ends::Run, "{}", stopped.said);
        return;
    }
    let me = "a_cancel_that_does_nothing_holds_a_run_two_seconds_past_its_time_and_not_the_process";
    let started = Instant::now();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([me, "--exact", "--nocapture"])
        .env("HC_TEST_ONLY_CANCEL_DROPPED", "1")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    while child.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let exited = child.try_wait().unwrap();
    let _ = child.kill();
    let out = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    println!("{said}");
    assert!(exited.is_some_and(|e| e.success()), "the process did not exit, or failed, with its statement still in the driver: {said}");
    assert!(said.contains("given up after"), "{said}");
    // Ended after all it wrote was out: the summary, the last thing its harness writes before `main` returns.
    assert!(said.contains("test result: ok"), "{said}");
}

#[test]
fn a_server_that_stops_answering_holds_no_statement_and_no_connect_past_its_limit() {
    for kind in kinds() {
        let (url, quiet) = quiet_proxy(&kind.url);
        let mut db = connect(&url);
        db.begin(Begin::Write).unwrap();
        rows(&mut db, "SELECT 1 AS x");
        quiet.store(true, std::sync::atomic::Ordering::Relaxed);
        // Its half second, then two for the cancel (which cannot reach the server either), then it is given up.
        db.stop_at(Some(Instant::now() + Duration::from_millis(500)));
        let started = Instant::now();
        let stopped = db.run("SELECT 1 AS x", &[], Want::All).unwrap_err();
        let took = started.elapsed();
        println!("{} silent server, statement: {took:?} {}", kind.name, stopped.said);
        assert!(took < Duration::from_millis(3100), "{}: {took:?}", kind.name);
        assert_eq!(stopped.ends, Ends::Run, "{}", kind.name);
        assert!(stopped.said.contains("时间用完"), "{}: {}", kind.name, stopped.said);
        assert!(db.in_transaction(), "{}: a connection given up is not lent again", kind.name);
        // A new connection to it is given up at the limit it was opened with.
        let started = Instant::now();
        let refused = owndb::connect_until(&url, "site", Some(Instant::now() + Duration::from_secs(1))).err().unwrap_or_default();
        let took = started.elapsed();
        println!("{} silent server, connect: {took:?} {refused}", kind.name);
        assert!(took < Duration::from_millis(1600), "{}: {took:?}", kind.name);
        assert!(!refused.is_empty(), "{}", kind.name);
    }
}

#[test]
fn a_commit_is_said_kept_when_it_was_and_unknown_when_it_got_no_answer() {
    for kind in kinds() {
        // One that ends after the run's time, in the grace, is kept and said kept.
        let mut db = connect(&kind.url);
        fresh(&mut db, "late", "CREATE TABLE late(id INT PRIMARY KEY)");
        db.begin(Begin::Write).unwrap();
        db.run("INSERT INTO late(id) VALUES (1)", &[], Want::Run).unwrap();
        db.stop_at(Some(Instant::now()));
        db.commit().unwrap_or_else(|e| panic!("{}: {}", kind.name, e.said));
        assert_eq!(rows(&mut connect(&kind.url), "SELECT count(*) AS n FROM late")[0]["n"], 1, "{}", kind.name);
        // One the server never answers is not said undone, nor to be run again: `appdata` asks after its ticket.
        let mark = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let (id, undone) = (format!("k{mark}"), format!("u{mark}"));
        let (url, quiet) = quiet_proxy(&kind.url);
        let mut db = connect(&url);
        db.record_table().unwrap();
        db.begin(Begin::Write).unwrap();
        db.run("INSERT INTO late(id) VALUES (2)", &[], Want::Run).unwrap();
        let ticket = db.ticket(&id, Some("POST /late")).unwrap_or_else(|| panic!("{}: a ticket", kind.name));
        assert!(ticket.ends_with(&id), "{}: {ticket}", kind.name);
        quiet.store(true, std::sync::atomic::Ordering::Relaxed);
        db.stop_at(Some(Instant::now() + Duration::from_millis(500)));
        let failed = db.commit().unwrap_err();
        println!("{} commit without an answer: {}", kind.name, failed.said);
        assert!(db.in_transaction(), "{}: appdata asks after it, then says unknown", kind.name);
        assert_eq!(failed.ends, Ends::Unknown, "{}", kind.name);
        assert!(!failed.said.contains("撤回"), "{}: {}", kind.name, failed.said);
        // Asked while the server holds that transaction open still. Where another connection can end it there
        // (Postgres, MySQL; as their native drivers do), it is ended, and said undone.
        let ends = kind.name != "Oracle";
        let mut asker = connect(&kind.url);
        asker.stop_at(Some(Instant::now() + Duration::from_millis(if ends { 4000 } else { 500 })));
        assert_eq!(asker.committed(&ticket), if ends { Some(false) } else { None }, "{}", kind.name);
        quiet.store(false, std::sync::atomic::Ordering::Relaxed);
        if ends {
            assert_eq!(rows(&mut connect(&kind.url), "SELECT count(*) AS n FROM late")[0]["n"], 1, "{}", kind.name);
        } else {
            // Where not (Oracle), the commit reaches the server after all: kept, and said so, as `appdata` asks
            // (again until it can say).
            let (mut said, started) = (None, Instant::now());
            while said.is_none() && started.elapsed() < Duration::from_secs(5) {
                let mut asker = connect(&kind.url);
                asker.stop_at(Some(Instant::now() + Duration::from_secs(1)));
                said = asker.committed(&ticket);
            }
            assert_eq!(said, Some(true), "{}", kind.name);
            assert_eq!(rows(&mut connect(&kind.url), "SELECT count(*) AS n FROM late")[0]["n"], 2, "{}", kind.name);
        }
        // One undone is said not kept.
        let mut db = connect(&kind.url);
        db.begin(Begin::Write).unwrap();
        db.run("INSERT INTO late(id) VALUES (3)", &[], Want::Run).unwrap();
        let ticket = db.ticket(&undone, None).unwrap_or_else(|| panic!("{}: a ticket", kind.name));
        db.rollback();
        assert_eq!(connect(&kind.url).committed(&ticket), Some(false), "{}", kind.name);
        // The rows of commits a minute old are asked for in the shape `appdata::settle` reads: this environment's
        // (`aaaaaaaa`), and those from before environments had names. Another's are left for it, however old. A row
        // without the harness's data is a ticket alone: not listed, kept an hour (a run written down late asks by
        // it), and then only this one's are taken away.
        let aged = |minutes: u32| match kind.name {
            "SQL Server" => format!("DATEADD(minute, -{minutes}, SYSUTCDATETIME())"),
            "Oracle" => format!("SYS_EXTRACT_UTC(SYSTIMESTAMP) - INTERVAL '{minutes}' MINUTE"),
            "Postgres" => format!("now() - interval '{minutes} minutes'"),
            _ => format!("CURRENT_TIMESTAMP - INTERVAL {minutes} MINUTE"),
        };
        let ids = ["aaaaaaaa.", "aaaaaaaa.n", "bbbbbbbb.", "bbbbbbbb.n", "aaaaaaaa.h", "bbbbbbbb.h"].map(|e| format!("{e}{mark}"));
        let mut db = connect(&kind.url);
        for (id, (run, minutes)) in ids.iter().zip([("'GET /ours'", 2), ("NULL", 2), ("'GET /theirs'", 2), ("NULL", 2), ("NULL", 120), ("NULL", 120)]) {
            db.batch(&format!("INSERT INTO _hc_commits(id, run, at) VALUES ('{id}', {run}, {})", aged(minutes))).unwrap_or_else(|e| panic!("{}: {}", kind.name, e.said));
        }
        let old = connect(&kind.url).unsettled("aaaaaaaa").unwrap_or_else(|e| panic!("{}: {}", kind.name, e.said));
        assert!(old.iter().all(|r| r["id"].is_string() && r["at"].as_str().is_some_and(|a| a.ends_with(" UTC"))), "{}: {old:?}", kind.name);
        let listed: Vec<&str> = old.iter().filter_map(|r| r["id"].as_str()).collect();
        let mine = |id: &str| listed.contains(&id);
        assert!(mine(&ids[0]) && !mine(&ids[1]) && !mine(&ids[4]) && listed.iter().all(|id| !id.starts_with("bbbbbbbb.")), "{}: {listed:?}", kind.name);
        let left = rows(&mut db, &format!("SELECT id FROM _hc_commits WHERE id LIKE '%.%{mark}' ORDER BY id"));
        let left: Vec<&str> = left.as_array().unwrap().iter().filter_map(|r| r["id"].as_str()).collect();
        assert_eq!(left, [&ids[0], &ids[1], &ids[2], &ids[5], &ids[3]], "{}", kind.name);
        db.batch(&format!("DELETE FROM _hc_commits WHERE id LIKE '%.%{mark}'")).unwrap();
    }
}

/// What `word_proxy` does, once, to the next message from the driver that holds its word.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Then {
    Pass,
    /// Its last letter changed: the server reads another word, and refuses it.
    Garble,
    /// Passed on; the server's answer held this many milliseconds, then both ends closed: a connection lost after
    /// the server did what it was asked.
    CutAfter(u64),
}

/// `url` through a TCP proxy that does what it is set to (`Then`) to the next message holding `word` (as a word, in
/// any case), then passes everything again.
fn word_proxy(url: &str, word: &'static str) -> (String, std::sync::Arc<std::sync::Mutex<Then>>) {
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let ((host, at), moved) = server(url, port);
    let target = format!("{host}:{at}");
    let then = Arc::new(Mutex::new(Then::Pass));
    let set = then.clone();
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let server = std::net::TcpStream::connect(&target).unwrap();
            let _ = (client.set_nodelay(true), server.set_nodelay(true));
            let cut: Arc<Mutex<Option<Instant>>> = Arc::default();
            let ends = [client.try_clone().unwrap(), server.try_clone().unwrap()];
            // From the driver.
            let (mut from, mut to, then, cut_at) = (client.try_clone().unwrap(), server.try_clone().unwrap(), set.clone(), cut.clone());
            std::thread::spawn(move || {
                let mut buf = [0; 65536];
                while let Ok(n @ 1..) = from.read(&mut buf) {
                    let chunk = &mut buf[..n];
                    let lower = chunk.to_ascii_lowercase();
                    let w = word.as_bytes();
                    let found = lower.windows(w.len()).enumerate().find(|(i, x)| {
                        *x == w && !(*i > 0 && lower[i - 1].is_ascii_alphabetic()) && !lower.get(i + w.len()).is_some_and(u8::is_ascii_alphabetic)
                    });
                    if let Some((i, _)) = found {
                        let mut now = then.lock().unwrap();
                        match *now {
                            Then::Pass => {}
                            Then::Garble => chunk[i + w.len() - 1] = if chunk[i + w.len() - 1].is_ascii_uppercase() { b'X' } else { b'x' },
                            Then::CutAfter(ms) => *cut_at.lock().unwrap() = Some(Instant::now() + Duration::from_millis(ms)),
                        }
                        *now = Then::Pass;
                    }
                    if to.write_all(chunk).is_err() {
                        break;
                    }
                }
            });
            // To the driver: held, then cut, once a cut is set.
            let (mut from, mut to) = (server, client);
            std::thread::spawn(move || {
                let mut buf = [0; 65536];
                while let Ok(n @ 1..) = from.read(&mut buf) {
                    if let Some(at) = *cut.lock().unwrap() {
                        std::thread::sleep(at.saturating_duration_since(Instant::now()));
                        for end in &ends {
                            let _ = end.shutdown(std::net::Shutdown::Both);
                        }
                        break;
                    }
                    if to.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    (moved, then)
}

/// A commit sent, kept by the server, whose answer is lost with the connection after the run's time (in the grace),
/// is not said undone: it is not known, and asked after. Postgres and MySQL (Oracle's commit is no text to find).
#[test]
fn a_commit_kept_whose_answer_is_lost_late_is_said_unknown_not_undone() {
    for kind in kinds().into_iter().filter(|k| k.name != "Oracle") {
        let mut db = connect(&kind.url);
        fresh(&mut db, "lost", "CREATE TABLE lost(id INT PRIMARY KEY)");
        let (url, then) = word_proxy(&kind.url, "commit");
        let mut db = connect(&url);
        db.begin(Begin::Write).unwrap();
        db.run("INSERT INTO lost(id) VALUES (1)", &[], Want::Run).unwrap();
        *then.lock().unwrap() = Then::CutAfter(1500);
        db.stop_at(Some(Instant::now() + Duration::from_millis(500)));
        let failed = db.commit().unwrap_err();
        println!("{}: {} {:?}", kind.name, failed.said, failed.ends);
        assert_eq!(failed.ends, Ends::Unknown, "{}: {}", kind.name, failed.said);
        assert_eq!(rows(&mut connect(&kind.url), "SELECT count(*) AS n FROM lost")[0]["n"], 1, "{}: the server kept it", kind.name);
    }
}

/// A commit the server refused leaves nothing open on the connection: the next run on it keeps only its own rows.
/// (MySQL keeps the transaction open after a refused `COMMIT`; Postgres keeps it open and failed.)
#[test]
fn a_commit_the_server_refused_leaves_nothing_on_its_connection() {
    for kind in kinds().into_iter().filter(|k| k.name != "Oracle") {
        let mut db = connect(&kind.url);
        fresh(&mut db, "refused", "CREATE TABLE refused(id INT PRIMARY KEY)");
        let (url, then) = word_proxy(&kind.url, "commit");
        let mut db = connect(&url);
        db.begin(Begin::Write).unwrap();
        db.run("INSERT INTO refused(id) VALUES (1)", &[], Want::Run).unwrap();
        *then.lock().unwrap() = Then::Garble;
        let failed = db.commit().unwrap_err();
        assert_ne!(failed.ends, Ends::Unknown, "{}: {}", kind.name, failed.said);
        // The connection goes on to the next run, as the pool gives it.
        db.begin(Begin::Write).unwrap_or_else(|e| panic!("{}: {}", kind.name, e.said));
        db.run("INSERT INTO refused(id) VALUES (2)", &[], Want::Run).unwrap();
        db.commit().unwrap();
        let got = rows(&mut connect(&kind.url), "SELECT id FROM refused ORDER BY id");
        assert_eq!(got, json!([{ "id": 2 }]), "{}: the refused run's row was kept by the next", kind.name);
    }
}

/// Dropping a connection (the pool does, under its lock) waits for nothing, even where the server stopped answering.
#[test]
fn dropping_a_connection_waits_for_nothing() {
    for kind in kinds() {
        let (url, quiet) = quiet_proxy(&kind.url);
        let mut db = connect(&url);
        db.begin(Begin::Write).unwrap();
        db.run("SELECT 1 AS one FROM (SELECT 1 AS x) t", &[], Want::All).ok();
        quiet.store(true, std::sync::atomic::Ordering::Relaxed);
        let started = Instant::now();
        drop(db);
        assert!(started.elapsed() < Duration::from_millis(300), "{}: {:?}", kind.name, started.elapsed());
    }
}

/// A function's statement is one statement, and holds nothing that ends the run's transaction: refused before it
/// runs where a word says it, and where a second statement is only found as it runs, the run ends with it. Either
/// way what the run wrote before is not kept by it.
#[test]
fn a_function_s_statement_neither_commits_nor_holds_a_second() {
    for kind in kinds() {
        let mut db = connect(&kind.url);
        fresh(&mut db, "one", "CREATE TABLE one(id INT PRIMARY KEY)");
        let dual = if kind.name == "Oracle" { " FROM DUAL" } else { "" };
        let tries = [
            format!("SELECT 1 AS a{dual} COMMIT"),
            format!("SELECT 1 AS a{dual}; COMMIT"),
            format!("SELECT 1 AS a{dual} /* ; */; ROLLBACK"),
            format!("SELECT 1 AS a{dual}; SELECT 1 / 0 AS b{dual}"),
            format!("SELECT 1 AS a{dual}; DELETE FROM one"),
            // Postgres's own words for a commit and a rollback, behind what a reader of strings may take for one.
            format!("SELECT 1 AS a{dual}; END"),
            format!("SELECT 1 AS a{dual} -- it's\n; END"),
            format!("SELECT 1 AS a{dual} /* ' */; ABORT"),
        ];
        for text in &tries {
            // A connection of its own: one that ran a second statement is not used again.
            let mut db = connect(&kind.url);
            db.begin(Begin::Write).unwrap();
            db.run("INSERT INTO one(id) VALUES (1)", &[], Want::Run).unwrap();
            let got = db.run(text, &[], Want::All);
            println!("{}: `{text}`: {:?}", kind.name, got.as_ref().map(|_| ()).map_err(|e| &e.said));
            assert!(got.is_err(), "{}: `{text}` ran", kind.name);
            db.rollback();
            let mut other = connect(&kind.url);
            assert_eq!(rows(&mut other, "SELECT count(*) AS n FROM one")[0]["n"], 0, "{}: `{text}` kept the run's row", kind.name);
        }
        if kind.name == "SQL Server" {
            // A value that does not convert undoes the whole transaction there: the run ends, and keeps nothing.
            db.begin(Begin::Write).unwrap();
            db.run("INSERT INTO one(id) VALUES (1)", &[], Want::Run).unwrap();
            let failed = db.run("SELECT id FROM one WHERE id = ?", &[json!("abc")], Want::All).unwrap_err();
            assert_eq!(failed.ends, Ends::Run, "{}", failed.said);
            assert!(db.commit().is_err());
        }
    }
}

/// Whether a run wrote is told from what the server says where it can: a read is not a write.
#[test]
fn a_read_is_not_counted_as_a_write_where_the_server_can_tell() {
    for kind in kinds() {
        let mut db = connect(&kind.url);
        fresh(&mut db, "w", "CREATE TABLE w(id INT PRIMARY KEY)");
        db.begin(Begin::Write).unwrap();
        assert_eq!(db.written(), Some(false), "{}: nothing run", kind.name);
        rows(&mut db, "SELECT count(*) AS n FROM w");
        // SQL Server and Oracle cannot say: any statement counts.
        let read = matches!(kind.name, "SQL Server" | "Oracle");
        assert_eq!(db.written(), Some(read), "{}: after a read", kind.name);
        db.run("UPDATE w SET id = 2 WHERE id = 1", &[], Want::Run).unwrap();
        assert_eq!(db.written(), Some(read), "{}: after a write of no row", kind.name);
        db.run("INSERT INTO w(id) VALUES (1)", &[], Want::Run).unwrap();
        assert_eq!(db.written(), Some(true), "{}: after a write", kind.name);
        db.rollback();
        if kind.name == "SQL Server" {
            db.begin(Begin::Write).unwrap();
            db.run("SELECT id INTO #copy FROM w", &[], Want::Run).unwrap();
            assert_eq!(db.written(), Some(true), "a query that makes a table");
            db.rollback();
        }
    }
}

/// A trial (and a run's `sql.many`) begins with a savepoint, which finds the transaction open on every kind.
#[test]
fn a_savepoint_first_finds_the_transaction_open() {
    for kind in kinds() {
        let mut db = connect(&kind.url);
        fresh(&mut db, "sp", "CREATE TABLE sp(id INT PRIMARY KEY)");
        db.begin(Begin::Trial).unwrap();
        db.batch("SAVEPOINT hc_run").unwrap_or_else(|e| panic!("{}: {}", kind.name, e.said));
        db.run("INSERT INTO sp(id) VALUES (1)", &[], Want::Run).unwrap();
        db.batch("ROLLBACK TO SAVEPOINT hc_run").unwrap_or_else(|e| panic!("{}: {}", kind.name, e.said));
        assert_eq!(rows(&mut db, "SELECT count(*) AS n FROM sp")[0]["n"], 0, "{}", kind.name);
        assert!(db.commit().is_ok(), "{}: a savepoint undone ends nothing", kind.name);
    }
}

/// Oracle's driver does not stop a statement (its cancel does nothing, and so does a query timeout): one given up
/// at the run's time keeps its thread (counted against the system's 256) until the driver lets go. The address's
/// `recv_timeout` bounds that, as the README says.
#[test]
fn oracle_a_statement_given_up_keeps_its_thread_only_until_the_address_s_recv_timeout() {
    let Some(kind) = kinds().into_iter().find(|k| k.name == "Oracle") else { return };
    let bounded = kind.url.split(';').map(|p| if p.to_ascii_lowercase().starts_with("dbq=") { format!("{p}?recv_timeout=3") } else { p.to_string() }).collect::<Vec<_>>().join(";");
    let mut other = locked(&kind, "rt");
    let mut db = owndb::connect(&bounded, "stuck-oracle").unwrap();
    db.begin(Begin::Write).unwrap();
    db.stop_at(Some(Instant::now() + Duration::from_millis(500)));
    let stopped = db.run("UPDATE rt SET qty = qty + 1 WHERE id = 1", &[], Want::Run).unwrap_err();
    assert!(stopped.said.contains("停不下来"), "{}", stopped.said);
    drop(db);
    assert_eq!(owndb::threads("stuck-oracle"), 1, "the thread is in the driver still");
    let started = Instant::now();
    while owndb::threads("stuck-oracle") > 0 && started.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("Oracle: the thread let go {:?} after the run gave it up", started.elapsed());
    assert_eq!(owndb::threads("stuck-oracle"), 0, "the thread is still in the driver");
    other.rollback();
}

/// Holds row 1 of table `name` locked on a connection of its own, as another run would (the tests run at once: a
/// table each).
fn locked(kind: &Kind, name: &str) -> Box<dyn Driver> {
    let mut db = connect(&kind.url);
    fresh(&mut db, name, &format!("CREATE TABLE {name}(id INT PRIMARY KEY, qty INT)"));
    db.begin(Begin::Write).unwrap();
    db.run(&format!("INSERT INTO {name}(id, qty) VALUES (1, 0)"), &[], Want::Run).unwrap();
    db.commit().unwrap();
    let mut other = connect(&kind.url);
    other.begin(Begin::Write).unwrap();
    other.run(&format!("UPDATE {name} SET qty = 7 WHERE id = 1"), &[], Want::Run).unwrap();
    other
}

#[test]
fn a_statement_is_never_waited_for_past_its_limit_from_the_first_on_a_new_connection() {
    for kind in kinds() {
        let mut other = locked(&kind, "lk");
        // A new connection: its first statements are held to the limit it was opened with, before any is set.
        let started = Instant::now();
        let mut db = owndb::connect_until(&kind.url, "site", Some(Instant::now() + Duration::from_millis(1500))).unwrap();
        db.begin(Begin::Write).unwrap();
        let stopped = db.run("UPDATE lk SET qty = qty + 1 WHERE id = 1", &[], Want::Run).unwrap_err();
        let took = started.elapsed();
        println!("{} first statement: {took:?} {}", kind.name, stopped.said);
        assert!(took < Duration::from_millis(1500) + Duration::from_millis(2600), "{}: {took:?}", kind.name);
        assert_eq!(stopped.ends, Ends::Run, "{}", kind.name);
        assert!(stopped.said.contains("时间用完"), "{}: {}", kind.name, stopped.said);
        // A run's own limit: cancelled at it.
        let mut db = connect(&kind.url);
        db.begin(Begin::Write).unwrap();
        db.stop_at(Some(Instant::now() + Duration::from_millis(500)));
        let started = Instant::now();
        let stopped = db.run("UPDATE lk SET qty = qty + 1 WHERE id = 1", &[], Want::Run).unwrap_err();
        let took = started.elapsed();
        println!("{} at the run's limit: {took:?} {}", kind.name, stopped.said);
        if kind.name == "Oracle" {
            // Its driver answers the cancel and does nothing: the statement is given up two seconds past its time.
            assert!(took < Duration::from_millis(500 + 2600), "{}: {took:?}", kind.name);
            assert!(stopped.said.contains("停不下来"), "{}: {}", kind.name, stopped.said);
        } else {
            assert!(took < Duration::from_millis(1500), "{}: the cancel did not stop it: {took:?} {}", kind.name, stopped.said);
            assert!(stopped.said.contains("被停下了"), "{}: {}", kind.name, stopped.said);
        }
        // Its connection is not lent again.
        assert!(db.in_transaction(), "{}", kind.name);
        other.rollback();
    }
}

#[test]
fn two_runs_that_read_then_write_the_same_row_lose_no_update() {
    for kind in kinds() {
        drop(locked(&kind, "lw"));
        let run = |url: String| {
            std::thread::spawn(move || -> Result<(), Ends> {
                let mut db = connect(&url);
                db.stop_at(Some(Instant::now() + Duration::from_secs(10)));
                for _ in 0..2 {
                    db.begin(Begin::Write).map_err(|e| e.ends)?;
                    let qty = db.run("SELECT qty FROM lw WHERE id = 1", &[], Want::One).map_err(|e| e.ends)?.0[0].as_object().unwrap().values().next().unwrap().as_i64().unwrap();
                    std::thread::sleep(Duration::from_millis(200));
                    let done = db.run("UPDATE lw SET qty = ? WHERE id = 1", &[json!(qty + 1)], Want::Run).and_then(|_| db.commit());
                    match done {
                        Ok(()) => return Ok(()),
                        // Run again from the start once, as the harness does.
                        Err(e) if e.ends == Ends::Stale => db.rollback(),
                        Err(e) => return Err(e.ends),
                    }
                }
                Err(Ends::Stale)
            })
        };
        let (a, b) = (run(kind.url.clone()), run(kind.url.clone()));
        let kept = [a.join().unwrap(), b.join().unwrap()];
        let mut db = connect(&kind.url);
        let qty = rows(&mut db, "SELECT qty FROM lw WHERE id = 1")[0]["qty"].as_i64().unwrap();
        println!("{}: {kept:?}, qty {qty}", kind.name);
        assert_eq!(qty, kept.iter().filter(|k| k.is_ok()).count() as i64, "{}: an update was lost: {kept:?}", kind.name);
    }
}

/// The run a deadlock chose to undo is said so at its commit too, should its function carry on: on MySQL's kinds,
/// SQL Server and Postgres the server has undone all of it (Oracle undoes the statement).
#[test]
fn the_run_a_deadlock_undid_is_not_said_kept() {
    for kind in kinds().into_iter().filter(|k| k.name != "Oracle") {
        let mut db = connect(&kind.url);
        fresh(&mut db, "dl", "CREATE TABLE dl(id INT PRIMARY KEY, qty INT)");
        db.begin(Begin::Write).unwrap();
        db.run("INSERT INTO dl(id, qty) VALUES (1, 0), (2, 0)", &[], Want::Run).unwrap();
        db.commit().unwrap();
        let (mut a, mut b) = (connect(&kind.url), connect(&kind.url));
        for (db, id) in [(&mut a, 1), (&mut b, 2)] {
            db.stop_at(Some(Instant::now() + Duration::from_secs(20)));
            db.begin(Begin::Write).unwrap();
            db.run("UPDATE dl SET qty = 1 WHERE id = ?", &[json!(id)], Want::Run).unwrap();
        }
        // Each crosses into the other's row. The one the server undoes has its function catch that and go on to its
        // commit (Postgres holds the undone run's locks until then); the other commits once it has the row.
        let cross = |mut db: Box<dyn Driver>, id: i64| {
            std::thread::spawn(move || {
                let got = db.run("UPDATE dl SET qty = 2 WHERE id = ?", &[json!(id)], Want::Run).map(|_| ());
                let kept = db.commit();
                (got, kept)
            })
        };
        let a = cross(a, 2);
        std::thread::sleep(Duration::from_millis(500));
        let b = cross(b, 1);
        let (lost, kept, won) = match (a.join().unwrap(), b.join().unwrap()) {
            ((Err(lost), kept), (Ok(()), won)) | ((Ok(()), won), (Err(lost), kept)) => (lost, kept, won),
            other => panic!("{}: not one deadlock: {other:?}", kind.name),
        };
        assert_eq!(lost.ends, Ends::Stale, "{}: {}", kind.name, lost.said);
        assert!(kept.is_err(), "{}: the commit of a run the server undid said kept", kind.name);
        won.unwrap();
    }
}

#[test]
fn a_password_is_never_said() {
    for kind in kinds() {
        let value = |key: &str| kind.url.split(';').find_map(|p| p.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case(key)).map(|(_, v)| v.to_string()));
        let pwd = value("PWD").expect("PWD in the address");
        // The driver manager quotes the driver it did not find: here the password is in its name.
        let nowhere = format!("odbc:Driver=/nowhere/{pwd}.so;PWD={pwd}");
        let said = owndb::connect(&nowhere, "site").err().expect("refused");
        assert!(!said.contains(&pwd) && said.contains("找不到"), "{}: {said}", kind.name);
        // A wrong password: no part of the address is in what is said (the server,
        // the user and the password go to the log, the password taken out).
        let wrong = kind.url.replace(&format!("={pwd}"), "=wrong-marker-9d1e");
        let said = owndb::connect(&wrong, "site").err().expect("refused");
        println!("{}: {said}", kind.name);
        assert!(!said.contains("wrong-marker-9d1e") && said.contains("HC_SYSTEM_DB_SITE"), "{}: {said}", kind.name);
        let ((host, _), _) = server(&kind.url, 0);
        for part in [host.as_str(), &value("UID").expect("UID in the address")] {
            assert!(!said.contains(part), "{}: {part} in {said}", kind.name);
        }
        // Statements whose failure echoes it: taken out of what the server said.
        let mut db = connect(&kind.url);
        let failed = db.run(&format!("SELEC '{pwd}'"), &[], Want::All).unwrap_err();
        assert!(!failed.said.contains(&pwd), "{}: {}", kind.name, failed.said);
        let failed = db.run(&format!("SELECT 1 FROM {}", db.quote(&pwd)), &[], Want::All).unwrap_err();
        assert!(!failed.said.contains(&pwd) && failed.said.contains("***"), "{}: {}", kind.name, failed.said);
    }
}

/// A single-row select and a 1,000-row select, through ODBC and through the native driver, on the same server.
#[test]
#[ignore]
fn speed_against_the_native_driver() {
    for kind in kinds() {
        let Some(native) = &kind.native else { continue };
        let mut db = connect(&kind.url);
        fresh(&mut db, "speed", "CREATE TABLE speed(id INT PRIMARY KEY, v VARCHAR(40), n INT)");
        db.begin(Begin::Write).unwrap();
        for i in 0..1000 {
            db.run("INSERT INTO speed(id, v, n) VALUES (?, ?, ?)", &[json!(i), json!(format!("row {i} text")), json!(i * 7)], Want::Run).unwrap();
        }
        db.commit().unwrap();
        for (how, url) in [("ODBC", kind.url.as_str()), ("native", native.as_str())] {
            let mut db = connect(url);
            let time = |db: &mut Box<dyn Driver>, sql: &str, times: u32| {
                let started = Instant::now();
                for i in 0..times {
                    let got = db.run(sql, &[json!(i % 1000)], Want::All).unwrap().0;
                    assert!(!got.as_array().unwrap().is_empty());
                }
                started.elapsed() / times
            };
            let _ = time(&mut db, "SELECT id, v, n FROM speed WHERE id = ?", 50);
            let one = time(&mut db, "SELECT id, v, n FROM speed WHERE id = ?", 2000);
            let all = time(&mut db, "SELECT id, v, n FROM speed WHERE id >= 0 OR id = ?", 100);
            // A run as a function makes one: begun, one row read, asked whether it wrote (as `appdata` does before
            // its commit), committed.
            let started = Instant::now();
            for i in 0..1000 {
                db.begin(Begin::Read).unwrap();
                db.run("SELECT id, v, n FROM speed WHERE id = ?", &[json!(i)], Want::All).unwrap();
                let _ = db.written();
                db.commit().unwrap();
            }
            let run = started.elapsed() / 1000;
            // Whether it wrote, alone.
            db.begin(Begin::Read).unwrap();
            db.run("SELECT id FROM speed WHERE id = ?", &[json!(1)], Want::All).unwrap();
            let started = Instant::now();
            for _ in 0..1000 {
                db.written();
            }
            let asked = started.elapsed() / 1000;
            db.rollback();
            println!("SPEED {} {how}: one row {one:?}, 1000 rows {all:?}, a run of one row {run:?}, written() {asked:?}", kind.name);
        }
    }
}

