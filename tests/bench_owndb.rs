//! How fast a system's back end works on its own tables (`sql(…)`), measured through its routes in this process,
//! with the same work on collections (`db.*`) beside it for comparison. Not run with the other tests:
//!
//!   cargo test --release --test bench_owndb -- --ignored --nocapture
//!
//! A system's own database is `app.db` unless `HC_SYSTEM_DB_SITE` names another (`postgres://…`, `mysql://…`): then
//! the same routes run against that server, on tables the migration makes. Name an empty database: the tables
//! must not be there yet.
mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use serde_json::json;
use std::time::Instant;
use tower::ServiceExt;

/// Runs `n` requests to `path`, sixty-four at a time, and prints how many a second were answered.
async fn timed(app: &cms_harness::Shared, label: &str, path: &str, n: usize) {
    let router = cms_harness::api::router(app.clone());
    let start = Instant::now();
    for batch in 0..n / 64 {
        let asks = (0..64).map(|i| {
            let req = Request::get(path.replace("{n}", &(batch * 64 + i).to_string())).header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36");
            router.clone().oneshot(req.body(axum::body::Body::empty()).unwrap())
        });
        for resp in futures_util::future::join_all(asks).await {
            let resp = resp.unwrap();
            let status = resp.status();
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            assert_eq!(status, StatusCode::OK, "{label} (batch {batch}): {}", String::from_utf8_lossy(&body));
        }
    }
    let secs = start.elapsed().as_secs_f64();
    println!("{label:<60} {:>9.0} runs/s", (n / 64 * 64) as f64 / secs);
}

/// The migration that makes the tables: a hundred items to count, and the movements a count notes.
const SQLITE: &str = "CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT NOT NULL, qty INTEGER NOT NULL);
CREATE TABLE movements(id INTEGER PRIMARY KEY, item INTEGER NOT NULL, qty INTEGER NOT NULL, note TEXT);
CREATE TABLE notes(id INTEGER PRIMARY KEY, text TEXT NOT NULL, n INTEGER);
INSERT INTO items(name, qty) WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < 100) SELECT 'item ' || i, 100 FROM c;";

/// The same, in Postgres's and MySQL's words.
const POSTGRES: &str = "CREATE TABLE items(id SERIAL PRIMARY KEY, name TEXT NOT NULL, qty INTEGER NOT NULL);
CREATE TABLE movements(id SERIAL PRIMARY KEY, item INTEGER NOT NULL, qty INTEGER NOT NULL, note TEXT);
CREATE TABLE notes(id SERIAL PRIMARY KEY, text TEXT NOT NULL, n INTEGER);
INSERT INTO items(name, qty) SELECT 'item ' || i, 100 FROM generate_series(1, 100) i;";
const MYSQL: &str = "CREATE TABLE items(id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(50) NOT NULL, qty INT NOT NULL);
CREATE TABLE movements(id INT AUTO_INCREMENT PRIMARY KEY, item INT NOT NULL, qty INT NOT NULL, note TEXT);
CREATE TABLE notes(id INT AUTO_INCREMENT PRIMARY KEY, text TEXT NOT NULL, n INT);
INSERT INTO items(name, qty) SELECT concat('item ', a.i * 10 + b.i + 1), 100 FROM (SELECT 0 i UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) a, (SELECT 0 i UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) b ORDER BY a.i, b.i;";

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "a measurement, run by hand in release mode"]
async fn how_fast_a_back_end_works_on_its_own_tables() {
    let app = pooled_app();
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let who = builder();
    // The same work on collections, for comparison.
    ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "public_read": true, "fields": [{ "name": "title", "title": "Title", "type": "text" }, { "name": "body", "title": "Body", "type": "text" }], "note": "bench" }));
    for i in 0..100 {
        ok(&app, &who, "create_record", json!({ "collection": "posts", "data": { "title": format!("Post {i}"), "body": "b" }, "note": "bench" }));
    }
    let fns = [
        // Own tables.
        ("one", "export default function (req) { return { id: sql.run('INSERT INTO notes(text, n) VALUES (?, ?)', ['n ' + req.query.n, 1]).last_id } }"),
        ("many", "export default function (req) { for (let i = 0; i < 500; i++) sql.run('INSERT INTO notes(text, n) VALUES (?, ?)', ['m' + i, i]); return { n: 500 } }"),
        ("bulk", "export default function (req) { const rows = []; for (let i = 0; i < 500; i++) rows.push(['m' + i, i]); return { n: sql.many('INSERT INTO notes(text, n) VALUES (?, ?)', rows).changes } }"),
        ("reads", "export default function () { const l = sql('SELECT id FROM items ORDER BY id LIMIT 100'); let n = 0; for (const r of l) n += sql.one('SELECT * FROM items WHERE id = ?', [r.id]) ? 1 : 0; return { n } }"),
        ("count", "export default function (req) { const l = sql('SELECT id FROM items ORDER BY id LIMIT 60'); for (const x of l) { const r = sql.one('SELECT id, qty FROM items WHERE id = ?', [x.id]); sql.run('UPDATE items SET qty = ? WHERE id = ?', [r.qty + 1, r.id]); sql.run('INSERT INTO movements(item, qty, note) VALUES (?, ?, ?)', [r.id, 1, 'count ' + req.query.n]); } return { n: l.length } }"),
        // Collections.
        ("cone", "export default function (req) { return { id: db.create('posts', { title: 'n ' + req.query.n, body: 'b' }).id } }"),
        ("cmany", "export default function (req) { const l = []; for (let i = 0; i < 500; i++) l.push({ title: 'm' + i, body: 'b' }); return { n: db.create('posts', l).length } }"),
        ("creads", "export default function () { const l = db.query('posts', { limit: 100 }).items; let n = 0; for (const p of l) n += db.get('posts', p.id) ? 1 : 0; return { n } }"),
        ("ccount", "export default function (req) { const l = db.query('posts', { limit: 60 }).items; for (const p of l) { const r = db.get('posts', p.id); db.update('posts', r.id, { body: 'c' + req.query.n }); db.create('posts', { title: 'move', body: 'of ' + r.id }); } return { n: l.length } }"),
    ];
    for (name, content) in fns {
        ok(&app, &who, "write_site_file", json!({ "path": format!("_server/_fn/{name}.js"), "content": content, "note": "bench" }));
    }
    let tables = match cms_harness::appdata::kind("site") {
        "Postgres" => POSTGRES,
        "MySQL" => MYSQL,
        _ => SQLITE,
    };
    ok(&app, &who, "write_site_file", json!({ "path": "_server/migrations/001-bench.sql", "content": tables, "note": "bench" }));
    // 500 statements one by one are more data calls than a run makes unless its system says (`appdata::run_limits`).
    ok(&app, &who, "write_site_file", json!({ "path": "_server/server.json", "content": r#"{"run": {"calls": 100000, "time_ms": 30000}}"#, "note": "bench" }));
    let routes: Vec<_> = fns.iter().map(|(name, _)| json!({ "method": "GET", "path": format!("/api/{name}"), "fn": name })).collect();
    write_routes(&app, "site", &serde_json::to_string(&routes).unwrap());
    publish_all(&app);
    // `sql.many` is newer than some builds measured here: its line is left out where it is not there yet.
    let bulk = {
        let resp = cms_harness::api::router(app.clone()).oneshot(Request::get("/api/bulk").body(axum::body::Body::empty()).unwrap()).await.unwrap();
        resp.status() == StatusCode::OK
    };

    println!();
    timed(&app, "own tables: one row", "/api/one?n={n}", 1280).await;
    timed(&app, "own tables: 500 rows in one run (sql.run each)", "/api/many?n={n}", 128).await;
    if bulk {
        timed(&app, "own tables: 500 rows in one call (sql.many)", "/api/bulk?n={n}", 640).await;
    }
    timed(&app, "own tables: 100 selects in one run", "/api/reads?n={n}", 640).await;
    timed(&app, "own tables: stock count of 60 lines", "/api/count?n={n}", 128).await;
    // Every count ran on what the one before it kept: none of the 128 was lost.
    let counted = ok(&app, &who, "app_data", json!({ "sql": "SELECT min(qty) AS low, max(qty) AS high FROM items WHERE id <= 60" }));
    assert_eq!(counted, json!([{ "low": 228, "high": 228 }]), "no count is lost");
    timed(&app, "collections: one record", "/api/cone?n={n}", 640).await;
    timed(&app, "collections: 500 records at once", "/api/cmany?n={n}", 64).await;
    timed(&app, "collections: 100 records read one by one", "/api/creads?n={n}", 640).await;
    timed(&app, "collections: stock count of 60 lines", "/api/ccount?n={n}", 64).await;
}
