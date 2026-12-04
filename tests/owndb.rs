//! A system's own database as runs share it: each run has a connection and a transaction of its own there, needs
//! no turn at the writer of the harness's database, loses nobody's update, and is stopped at its time limit even
//! while it waits for another run's lock. The same tests run against a database on a server when one is named:
//! `HC_TEST_PG_URL`, `HC_TEST_MYSQL_URL` (`tests/owndb_servers.rs`).
mod common;
use common::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// A back end over table `stock`: one item to count, notes, and the functions the tests call.
fn back_end(app: &cms_harness::Shared) {
    back_end_and(app, &[]);
}

/// `back_end`, with `more` functions besides.
fn back_end_and(app: &cms_harness::Shared, more: &[(&str, &str)]) {
    let b = builder();
    ok(app, &b, "write_site_file", json!({ "path": "_server/migrations/001-stock.sql", "content": "CREATE TABLE stock(id INTEGER PRIMARY KEY, qty INTEGER NOT NULL); INSERT INTO stock VALUES (1, 0); CREATE TABLE notes(id INTEGER PRIMARY KEY, text TEXT NOT NULL UNIQUE);", "note": "t" }));
    let fns = [
        // Read, then write what was read plus one: a lost update shows as a count short.
        ("count", "export default function (req) { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); if (req.query.w) sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); return { qty: r.qty } }"),
        ("note", "export default function (req) { sql.run('INSERT INTO notes(text) VALUES (?)', [req.query.t]); const seen = sql.one('SELECT count(*) AS n FROM notes WHERE text = ?', [req.query.t]).n; return { seen } }"),
        ("bulk", "export default function (req) { return sql.many('INSERT INTO notes(text) VALUES (?)', JSON.parse(req.query.rows)) }"),
        ("both", "export default function () { sql.run(\"INSERT INTO notes(text) VALUES ('kept')\"); db.create('posts', { title: 'not kept' }); return { ok: true } }"),
    ];
    let fns: Vec<(&str, &str)> = fns.iter().chain(more).copied().collect();
    for &(name, content) in &fns {
        ok(app, &b, "write_site_file", json!({ "path": format!("_server/_fn/{name}.js"), "content": content, "note": "t" }));
    }
    ok(app, &b, "create_collection", json!({ "name": "posts", "title": "Posts", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "t" }));
    let routes: Vec<Value> = fns.iter().map(|(name, _)| json!({ "method": "GET", "path": format!("/api/{name}"), "fn": name })).collect();
    write_routes(app, "site", &serde_json::to_string(&routes).unwrap());
    publish_all(app);
}

fn rows(app: &cms_harness::Shared, sql: &str) -> Value {
    ok(app, &builder(), "app_data", json!({ "sql": sql }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn runs_that_read_then_write_lose_no_update() {
    let app = pooled_app();
    back_end(&app);
    // Learnt as a function that only reads: its next runs begin without the write lock, side by side.
    let (status, _, body) = get(&app, "/api/count", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    // Now each of them writes what it read plus one, all at once: one that finds what it read changed by another
    // is run again from the start, with the lock taken first.
    let asks = (0..32).map(|_| get(&app, "/api/count?w=1", None));
    for (status, _, body) in futures_util::future::join_all(asks).await {
        assert_eq!(status.as_u16(), 200, "{body}");
    }
    assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 32, "no run's update is lost");
    let asks = (0..32).map(|_| get(&app, "/api/count?w=1", None));
    for (status, _, body) in futures_util::future::join_all(asks).await {
        assert_eq!(status.as_u16(), 200, "{body}");
    }
    assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 64);
    // Runs that were done again at the writer have not tied the function to it: with the writer held elsewhere it
    // still answers at once.
    let site = app.site();
    let held = tokio::task::spawn_blocking(move || {
        let w = site.conn();
        std::thread::sleep(Duration::from_millis(1500));
        drop(w);
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    let (status, _, body) = get(&app, "/api/count?w=1", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert!(started.elapsed() < Duration::from_millis(1000), "it did not wait for the writer: {:?}", started.elapsed());
    held.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_on_its_own_tables_needs_no_turn_at_the_harness_s_writer_and_reads_what_it_wrote() {
    let app = pooled_app();
    back_end(&app);
    let site = app.site();
    // The harness's writer is held elsewhere the whole time: a run that writes only its own tables goes on.
    let held = tokio::task::spawn_blocking({
        let site = site.clone();
        move || {
            let w = site.conn();
            std::thread::sleep(Duration::from_millis(1500));
            drop(w);
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    let (status, _, body) = get(&app, "/api/note?t=a", None).await;
    assert_eq!((status.as_u16(), body["seen"].as_i64()), (200, Some(1)), "{body}");
    assert!(started.elapsed() < Duration::from_millis(1000), "it did not wait for the writer: {:?}", started.elapsed());
    held.await.unwrap();
    assert_eq!(rows(&app, "SELECT text FROM notes"), json!([{ "text": "a" }]));
}

#[tokio::test]
async fn many_rows_go_in_one_call_all_or_none() {
    let app = pooled_app();
    back_end(&app);
    let (status, _, body) = get(&app, "/api/bulk?rows=%5B%5B%22a%22%5D%2C%5B%22b%22%5D%5D", None).await;
    assert_eq!((status.as_u16(), body["changes"].as_i64()), (200, Some(2)), "{body}");
    // The second row is refused (the text is taken): the first is undone with it, and the run fails.
    let (status, _, _) = get(&app, "/api/bulk?rows=%5B%5B%22c%22%5D%2C%5B%22a%22%5D%5D", None).await;
    assert_eq!(status.as_u16(), 500);
    assert_eq!(rows(&app, "SELECT text FROM notes ORDER BY text"), json!([{ "text": "a" }, { "text": "b" }]));
}

#[tokio::test]
async fn a_run_waiting_for_another_s_write_lock_stops_at_its_time_limit() {
    let app = pooled_app();
    back_end(&app);
    // Someone else holds the own database's write lock, and keeps it.
    let other = cms_harness::db::Connection::open(cms_harness::appdata::path(&app.data_dir, "site")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE; UPDATE stock SET qty = 7").unwrap();
    let started = Instant::now();
    let (status, _, _) = get(&app, "/api/note?t=waits", None).await;
    let took = started.elapsed();
    assert_eq!(status.as_u16(), 500);
    assert!(took < Duration::from_millis(1500), "stopped at the run's half second, not SQLite's five: {took:?}");
    let log = ok(&app, &builder(), "function_log", json!({}));
    assert!(log.to_string().contains("占着写"), "{log}");
    other.execute_batch("ROLLBACK").unwrap();
    let (status, _, _) = get(&app, "/api/note?t=then", None).await;
    assert_eq!(status.as_u16(), 200);
}

#[tokio::test]
async fn when_the_harness_s_commit_fails_after_the_own_database_s_what_was_kept_is_said() {
    let app = pooled_app();
    back_end(&app);
    // A seam: the harness's database refuses to commit any new record (a deferred rule checked at the end).
    let other = another_server(&app).expect("a file");
    other
        .execute_batch(
            "CREATE TABLE t_parent(id INTEGER PRIMARY KEY);
             CREATE TABLE t_fail(x INTEGER REFERENCES t_parent(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER t_fail AFTER INSERT ON records BEGIN INSERT INTO t_fail VALUES (1); END;",
        )
        .unwrap();
    let (status, _, _) = get(&app, "/api/both", None).await;
    assert_eq!(status.as_u16(), 500);
    // The own database committed first and keeps its row; the record did not go in; the log says both.
    assert_eq!(rows(&app, "SELECT text FROM notes"), json!([{ "text": "kept" }]));
    let posts = ok(&app, &builder(), "query_records", json!({ "collection": "posts" }));
    assert!(!posts.to_string().contains("not kept"), "{posts}");
    let log = ok(&app, &builder(), "function_log", json!({}));
    assert!(log.to_string().contains("已经存下了"), "{log}");
}

#[test]
fn a_database_that_cannot_be_reached_is_said_without_its_address() {
    for url in ["postgres://leaky-user:marker-secret@127.0.0.1:1/leaky-db", "postgres://leaky-user:marker-secret@127.0.0.1:1/leaky-db?sslmode=bogus&x=marker-secret", "mysql://leaky-user:marker-secret@127.0.0.1:1/leaky-db", "mysql://leaky-user:marker-secret@127.0.0.1:1/leaky-db?bogus=marker-secret"] {
        let said = cms_harness::owndb::connect(url, "site").err().expect("nothing listens there");
        assert!(said.contains("HC_SYSTEM_DB_SITE"), "{said}");
        for secret in ["marker-secret", "leaky-user", "leaky-db", "127.0.0.1"] {
            assert!(!said.contains(secret), "{said}");
        }
    }
}

/// A service on this machine, registered as `out`: `/v1/slow` answers after 1.5 s, anything else at once.
async fn service(app: &cms_harness::Shared) {
    std::env::set_var("HC_FETCH_ALLOW_PRIVATE", "1");
    let answer = |req: axum::extract::Request| async move {
        if req.uri().path() == "/v1/slow" {
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from("{}")).unwrap()
    };
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", tcp.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(tcp, axum::Router::new().fallback(answer)).await.unwrap() });
    let form = cms_harness::services::Form { name: "out".into(), base, auth: "none".into(), ..Default::default() };
    cms_harness::services::save(&app.conn(), &app.data_dir, &form).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_waiting_for_a_service_holds_no_lock_on_its_own_tables() {
    let app = pooled_app();
    service(&app).await;
    back_end_and(&app, &[("svc", "export default function () { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); services.call('out', '/slow'); sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); return { qty: r.qty } }")]);
    let a = app.clone();
    let waiting = tokio::spawn(async move { get(&a, "/api/svc", None).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    // While it waits for the service, a run that writes the same tables goes on.
    let started = Instant::now();
    let (status, _, body) = get(&app, "/api/note?t=a", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert!(started.elapsed() < Duration::from_millis(400), "it waited: {:?}", started.elapsed());
    let (status, _, body) = waiting.await.unwrap();
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_holding_a_write_on_its_own_tables_waits_for_the_writer_no_longer_than_its_time() {
    let app = pooled_app();
    service(&app).await;
    back_end_and(&app, &[("svcw", "export default function () { services.call('out', '/fast'); sql.run(\"INSERT INTO notes(text) VALUES ('w')\"); db.create('posts', { title: 'p' }); return { ok: true } }")]);
    // The harness's writer is held for two seconds; a run holding a write on its own tables comes to wait for it.
    let site = app.site();
    let (held, hold) = std::sync::mpsc::channel::<()>();
    let holder = tokio::task::spawn_blocking(move || {
        let _w = site.conn();
        held.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(2000));
    });
    hold.recv().unwrap();
    let a = app.clone();
    let waiting = tokio::spawn(async move { get(&a, "/api/svcw", None).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    // It gave up at its time, letting its own tables go: another run writes them.
    let (status, _, body) = get(&app, "/api/note?t=b", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    let (status, _, _) = waiting.await.unwrap();
    assert_eq!(status.as_u16(), 500);
    holder.await.unwrap();
    assert_eq!(rows(&app, "SELECT text FROM notes"), json!([{ "text": "b" }]));
}
