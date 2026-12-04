//! A system's own database on a server, as its runs use it: each kind the environment names a test database for
//! (`HC_TEST_PG_URL`, `HC_TEST_MYSQL_URL`; nothing is run without one). Every test empties that database first, so
//! name one nobody else uses. The tests take turns: the system's address is the process's environment.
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
    /// A statement that takes a third of a second.
    sleep: &'static str,
    /// A table with a column of each type the tests read, and the values put in it.
    types: &'static str,
    put: Value,
    /// What reading them back gives.
    got: Value,
}

fn kinds() -> Vec<Kind> {
    let mut out = vec![];
    if let Ok(url) = std::env::var("HC_TEST_PG_URL") {
        out.push(Kind {
            name: "Postgres",
            url,
            reset: "DROP SCHEMA public CASCADE; CREATE SCHEMA public;",
            tables: "CREATE TABLE stock(id INTEGER PRIMARY KEY, qty INTEGER NOT NULL); INSERT INTO stock VALUES (1, 0); CREATE TABLE notes(id SERIAL PRIMARY KEY, text TEXT NOT NULL UNIQUE);",
            sleep: "SELECT 1 AS done FROM pg_sleep(0.3)",
            types: "CREATE TABLE kinds(i INTEGER, b BIGINT, f DOUBLE PRECISION, t TEXT, ok BOOLEAN, d NUMERIC(10,2), day DATE, at TIMESTAMP, atz TIMESTAMPTZ, j JSON, jb JSONB, u UUID, n TEXT); CREATE TABLE odd(span INTERVAL); INSERT INTO odd VALUES ('1 day');",
            put: json!([1, 9007199254740991i64, 1.5, "文字 'quoted'", true, "12.30", "2026-03-01", "2026-03-01 10:20:30.5", "2026-03-01 10:20:30+00", "{\"a\":1}", "{\"a\": 1}", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", null]),
            got: json!({ "i": 1, "b": 9007199254740991i64, "f": 1.5, "t": "文字 'quoted'", "ok": true, "d": "12.30", "day": "2026-03-01", "at": "2026-03-01 10:20:30.5", "atz": "2026-03-01 10:20:30+00", "j": "{\"a\":1}", "jb": "{\"a\": 1}", "u": "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", "n": null }),
        });
    }
    if let Ok(url) = std::env::var("HC_TEST_MYSQL_URL") {
        out.push(Kind {
            name: "MySQL",
            url,
            reset: "DROP TABLE IF EXISTS stock, notes, kinds, odd, half, drafted, _hc_migrations",
            tables: "CREATE TABLE stock(id INT PRIMARY KEY, qty INT NOT NULL); INSERT INTO stock VALUES (1, 0); CREATE TABLE notes(id INT AUTO_INCREMENT PRIMARY KEY, text VARCHAR(100) NOT NULL UNIQUE) DEFAULT CHARSET=utf8mb4;",
            sleep: "SELECT SLEEP(0.3) AS done",
            types: "CREATE TABLE kinds(i INT, b BIGINT, f DOUBLE, t VARCHAR(50), ok BOOLEAN, d DECIMAL(10,2), day DATE, at DATETIME(1), j JSON, n VARCHAR(5)) DEFAULT CHARSET=utf8mb4; CREATE TABLE odd(span POINT); INSERT INTO odd VALUES (POINT(1, 2));",
            put: json!([1, 9007199254740991i64, 1.5, "文字 'quoted'", true, "12.30", "2026-03-01", "2026-03-01 10:20:30.5", "{\"a\":1}", null]),
            got: json!({ "i": 1, "b": 9007199254740991i64, "f": 1.5, "t": "文字 'quoted'", "ok": 1, "d": "12.30", "day": "2026-03-01", "at": "2026-03-01 10:20:30.5", "j": "{\"a\": 1}", "n": null }),
        });
    }
    if out.is_empty() {
        eprintln!("no server database named (HC_TEST_PG_URL, HC_TEST_MYSQL_URL): nothing run");
    }
    out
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
    let sleep = kind.sleep;
    let fns = [
        ("count", "export default function (req) { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); if (req.query.w) sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); return { qty: r.qty } }".to_string()),
        ("slow", format!("export default function (req) {{ sql.run('INSERT INTO notes(text) VALUES (?)', [req.query.t]); sql.one('{sleep}'); return {{ ok: true }} }}")),
        ("bulk", "export default function (req) { return sql.many('INSERT INTO notes(text) VALUES (?)', JSON.parse(req.query.rows)) }".to_string()),
        ("both", "export default function () { sql.run(\"INSERT INTO notes(text) VALUES ('kept')\"); db.create('posts', { title: 'not kept' }); return { ok: true } }".to_string()),
        ("kinds", "export default function (req) { const v = JSON.parse(req.query.v); sql.run(`INSERT INTO kinds VALUES (${v.map(() => '?').join(', ')})`, v); return sql.one('SELECT * FROM kinds') }".to_string()),
        ("span", "export default function () { return sql.one('SELECT span FROM odd') }".to_string()),
        // Reads, waits, writes what it read plus one, and writes the harness's data too: it runs at the writer.
        ("bump", format!("export default function () {{ const r = sql.one('SELECT qty FROM stock WHERE id = 1'); sql.one('{sleep}'); sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); db.create('posts', {{ title: 'b' }}); return {{ qty: r.qty }} }}")),
        // Reads, then takes a second.
        ("hold", format!("export default function () {{ const r = sql.one('SELECT qty FROM stock WHERE id = 1'); sql.one('{}'); return r }}", sleep.replace("0.3", "1"))),
        ("add", "export default function (req) { sql.run('INSERT INTO notes(text) VALUES (?)', [req.query.t]); return sql('SELECT text FROM notes ORDER BY text') }".to_string()),
        ("short", "export default function () { return sql.run('UPDATE stock SET qty = ? WHERE id = ?', [1]) }".to_string()),
    ];
    for (name, content) in &fns {
        ok(&app, &b, "write_site_file", json!({ "path": format!("_server/_fn/{name}.js"), "content": content, "note": "t" }));
    }
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "Posts", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "t" }));
    let routes: Vec<Value> = fns.iter().map(|(name, _)| json!({ "method": "GET", "path": format!("/api/{name}"), "fn": name, "time_ms": if *name == "hold" { 3000 } else { 500 } })).collect();
    write_routes(&app, "site", &serde_json::to_string(&routes).unwrap());
    let published = publish_all(&app);
    assert!(published.to_string().contains("备份那个数据库是它的主人的事"), "{}: the builder is told the harness took no copy: {published}", kind.name);
    app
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
        assert_eq!(body, kind.got, "{}", kind.name);
        // A type read nowhere here is said, with the way round it.
        let (status, _, _) = get(&app, "/api/span", None).await;
        assert_eq!(status.as_u16(), 500, "{}", kind.name);
        let log = ok(&app, &builder(), "function_log", json!({})).to_string();
        assert!(log.contains("span") && (log.contains("::text") || log.contains("CAST")), "{}: {log}", kind.name);
        // Nothing of the address reaches what the builder reads.
        assert!(!ok(&app, &builder(), "app_data", json!({})).to_string().contains("marker"), "{}", kind.name);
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
        // Two connections open already.
        let warm = futures_util::future::join(get(&app, "/api/slow?t=w1", None), get(&app, "/api/slow?t=w2", None)).await;
        assert_eq!((warm.0 .0.as_u16(), warm.1 .0.as_u16()), (200, 200), "{}: {:?}", kind.name, (warm.0 .2, warm.1 .2));
        let started = Instant::now();
        let (a, b) = futures_util::future::join(get(&app, "/api/slow?t=a", None), get(&app, "/api/slow?t=b", None)).await;
        let took = started.elapsed();
        assert_eq!((a.0.as_u16(), b.0.as_u16()), (200, 200), "{}: {:?}", kind.name, (a.2, b.2));
        // Each holds its row a third of a second: one after the other would be two thirds.
        assert!(took < Duration::from_millis(550), "{}: {took:?}", kind.name);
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
        assert!(took < Duration::from_millis(1500), "{}: stopped at the run's half second: {took:?}", kind.name);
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
    let elsewhere = std::env::temp_dir().join(format!("hc-own-{:016x}.db", rand::random::<u64>()));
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
        assert_eq!(get(&app, "/api/bump", None).await.0.as_u16(), 200, "{}", kind.name);
        let a = app.clone();
        let bumping = tokio::spawn(async move { get(&a, "/api/bump", None).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Another run changes the row between its read and its write.
        let (status, _, body) = get(&app, "/api/count?w=1", None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
        let (status, _, body) = bumping.await.unwrap();
        assert_eq!(status.as_u16(), 200, "{}: {body} {}", kind.name, ok(&app, &builder(), "function_log", json!({})));
        assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 3, "{}", kind.name);
    }
}

#[tokio::test]
async fn a_commit_the_database_does_not_answer_is_not_waited_for_without_end() {
    for kind in kinds().into_iter().filter(|k| k.name == "Postgres") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        // A check the database makes as it commits, ten seconds long: as a commit waiting for a standby that is gone.
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        db.batch("CREATE FUNCTION slow_check() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(10); RETURN NULL; END $$; CREATE CONSTRAINT TRIGGER slow AFTER INSERT ON notes DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION slow_check();").unwrap();
        drop(db);
        let started = Instant::now();
        let (status, _, _) = get(&app, "/api/add?t=late", None).await;
        assert_eq!(status.as_u16(), 500);
        assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
        assert_eq!(rows(&app, "SELECT count(*) AS n FROM notes")[0]["n"], 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn trials_on_a_server_hold_no_lock_live_runs_wait_for() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let b = builder();
        // A trial that read the row and is still going: a live run writes it without waiting.
        let trial = tokio::task::spawn_blocking({
            let app = app.clone();
            move || ok(&app, &builder(), "run_function", json!({ "path": "/api/hold" }))
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = Instant::now();
        let (status, _, body) = get(&app, "/api/count?w=1", None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
        assert!(started.elapsed() < Duration::from_millis(400), "{}: {:?}", kind.name, started.elapsed());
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
