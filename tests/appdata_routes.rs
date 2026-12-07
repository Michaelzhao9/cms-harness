//! A system's own back end: tables made by its migrations, functions reading and writing them with `sql(…)`, and
//! routes answering the addresses its front end calls.
mod common;
use common::*;
use serde_json::json;

fn back_end(app: &cms_harness::Shared) {
    let b = builder();
    ok(app, &b, "write_site_file", json!({ "path": "_server/migrations/001-products.sql", "content": "CREATE TABLE products(id INTEGER PRIMARY KEY, name TEXT NOT NULL, price REAL);", "note": "t" }));
    ok(app, &b, "write_site_file", json!({ "path": "_server/_fn/products.js", "content": r#"
export default function (req) {
  if (req.method === "POST") {
    if (!req.body || !req.body.name) return reply(400, { error: "name" });
    const made = sql.run("INSERT INTO products(name, price) VALUES (?, ?)", [req.body.name, req.body.price ?? null]);
    if (req.body.fail) throw new Error("after the write");
    return { id: made.last_id };
  }
  if (req.params.id) return sql.one("SELECT * FROM products WHERE id = ?", [Number(req.params.id)]) ?? reply(404, { error: "none" });
  return { items: sql("SELECT * FROM products ORDER BY id") };
}
"#, "note": "t" }));
    write_routes(app, "site", r#"[
  {"method": "GET", "path": "/api/products", "fn": "products"},
  {"method": "POST", "path": "/api/products", "fn": "products"},
  {"method": "GET", "path": "/api/products/:id", "fn": "products"}
]"#);
    publish_all(app);
}

#[tokio::test]
async fn a_front_end_s_own_addresses_are_answered_from_the_system_s_own_tables() {
    let app = app();
    back_end(&app);
    let (status, _, body) = get(&app, "/api/products", None).await;
    assert_eq!((status.as_u16(), body.clone()), (200, json!({ "items": [] })), "{body}");
    let (status, made) = post_json(&app, "/api/products", None, json!({ "name": "卡洪鼓", "price": 680 })).await;
    assert_eq!(status.as_u16(), 200, "{made}");
    let (_, _, one) = get(&app, &format!("/api/products/{}", made["id"]), None).await;
    assert_eq!((one["name"].as_str(), one["price"].as_f64()), (Some("卡洪鼓"), Some(680.0)), "{one}");
    let (status, _, _) = get(&app, "/api/products/99", None).await;
    assert_eq!(status.as_u16(), 404);
    // The tables are the system's own data, which the AI can look at.
    let seen = ok(&app, &builder(), "app_data", json!({}));
    assert_eq!(seen["tables"][0]["table"], "products", "{seen}");
    assert_eq!(seen["tables"][0]["rows"], 1, "{seen}");
    assert_eq!(seen["migrations"], json!(["001-products.sql"]));
    let rows = ok(&app, &builder(), "app_data", json!({ "sql": "SELECT name FROM products WHERE price > ?", "params": [100] }));
    assert_eq!(rows, json!([{ "name": "卡洪鼓" }]));
    assert!(err(&app, &builder(), "app_data", json!({ "sql": "DELETE FROM products" })).contains("只能查询"));
    assert!(err(&app, &builder(), "app_data", json!({ "sql": "WITH x AS (SELECT 1) DELETE FROM products" })).contains("只能查询"));
    assert_eq!(ok(&app, &builder(), "app_data", json!({}))["tables"][0]["rows"], 1, "nothing was deleted");
}

#[tokio::test]
async fn a_run_that_fails_keeps_nothing_it_wrote_in_the_system_s_own_data() {
    let app = app();
    back_end(&app);
    let (status, _) = post_json(&app, "/api/products", None, json!({ "name": "坏的", "fail": true })).await;
    assert_eq!(status.as_u16(), 500);
    let (status, _) = post_json(&app, "/api/products", None, json!({})).await;
    assert_eq!(status.as_u16(), 400);
    let (_, _, body) = get(&app, "/api/products", None).await;
    assert_eq!(body, json!({ "items": [] }), "nothing of a failed or refused run is kept: {body}");
}

#[tokio::test]
async fn the_back_end_is_reached_through_its_routes_only() {
    let app = app();
    back_end(&app);
    for path in ["/_server/_fn/products", "/_server/routes.json", "/_server/migrations/001-products.sql"] {
        let (status, _, _) = get(&app, path, None).await;
        assert_eq!(status.as_u16(), 404, "{path}");
    }
    // A route may not take the harness's own addresses.
    let e = err(&app, &builder(), "write_site_file", json!({ "path": "_server/routes.json", "content": r#"[{"path": "/admin/x", "fn": "products"}]"#, "note": "t" }));
    let _ = e;
}

#[tokio::test]
async fn a_function_may_only_read_and_change_rows_of_its_own_tables() {
    let app = app();
    back_end(&app);
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/_fn/evil.js", "content": r#"
export default function (req) {
  const tried = {};
  for (const s of ["DROP TABLE products", "ATTACH 'x.db' AS x", "PRAGMA writable_schema = 1", "SELECT 1; DELETE FROM products", "SELECT * FROM _hc_migrations"]) {
    try { sql(s); tried[s] = "ran"; } catch (e) { tried[s] = "refused"; }
  }
  return tried;
}
"#, "note": "t" }));
    write_routes(&app, "site", r#"[{"path": "/evil", "fn": "evil"}, {"path": "/api/products", "fn": "products"}]"#);
    publish_all(&app);
    let (_, _, tried) = get(&app, "/evil", None).await;
    for (s, v) in tried.as_object().unwrap() {
        assert_eq!(v, "refused", "{s}");
    }
    let (status, _, _) = get(&app, "/api/products", None).await;
    assert_eq!(status.as_u16(), 200);
}

#[tokio::test]
async fn the_back_end_is_checked_as_a_whole_before_it_goes_live() {
    let app = app();
    back_end(&app);
    let b = builder();
    // A line about an address under it is not a line about the address itself.
    ok(&app, &b, "write_site_file", json!({ "path": "_server/interface.md", "content": "# 接口\n\n- GET /api/products/:id：一个产品\n", "note": "t" }));
    let seen = ok(&app, &b, "check_system", json!({}));
    assert!(seen["ok"] == false && seen["problems"].to_string().contains("GET /api/products。"), "not every address is described: {seen}");
    ok(&app, &b, "write_site_file", json!({ "path": "_server/interface.md", "content": "# 接口\n\n- GET /api/products：全部产品\n- POST /api/products：加一个，带 name、price\n- GET /api/products/:id：一个产品\n", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": r#"[{"method":"GET","path":"/api/products","fn":"products"},{"method":"POST","path":"/api/products","fn":"products"},{"method":"GET","path":"/api/products/:id","fn":"products"},{"method":"GET","path":"/api/orders","fn":"orders"}]"#, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/002-bad.sql", "content": "ALTER TABLE nothing ADD COLUMN x TEXT;", "note": "t" }));
    let seen = ok(&app, &b, "check_system", json!({}));
    let problems = seen["problems"].to_string();
    assert!(problems.contains("/api/orders") && problems.contains("orders.js"), "{seen}");
    assert!(problems.contains("002-bad.sql"), "{seen}");
    ok(&app, &b, "delete_site_file", json!({ "path": "_server/migrations/002-bad.sql", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": r#"[{"method":"GET","path":"/api/products","fn":"products"},{"method":"POST","path":"/api/products","fn":"products"},{"method":"GET","path":"/api/products/:id","fn":"products"}]"#, "note": "t" }));
    let seen = ok(&app, &b, "check_system", json!({}));
    assert_eq!(seen["ok"], true, "{seen}");
}

#[test]
fn a_back_end_still_in_the_drafts_can_be_tried_before_its_tables_are_published() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-notes.sql", "content": "CREATE TABLE notes(id INTEGER PRIMARY KEY, text TEXT);", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/notes.js", "content": "export default () => { sql.run(\"INSERT INTO notes(text) VALUES ('试')\"); return { n: sql.one('SELECT count(*) AS n FROM notes').n }; }", "note": "t" }));
    let tried = ok(&app, &b, "run_function", json!({ "path": "/_server/_fn/notes" }));
    assert_eq!(tried["status"], 200, "{tried}");
    assert_eq!(tried["body"]["n"], 1, "{tried}");
    // Nothing of the trial is kept, and its copy is gone.
    let seen = ok(&app, &b, "app_data", json!({}));
    assert!(seen["tables"].as_array().unwrap().is_empty(), "the live data has no table until the migration is published: {seen}");
    let dir = cms_harness::appdata::path(&app.data_dir, "site").parent().unwrap().to_path_buf();
    let left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains("preview")).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_statement_that_ends_the_run_s_transaction_ends_the_run() {
    let app = app();
    back_end(&app);
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/_fn/products.js", "content": r#"
export default function () {
  sql.run("INSERT INTO products(id, name) VALUES (1, 'a')");
  try { sql.run("INSERT OR ROLLBACK INTO products(id, name) VALUES (1, 'b')"); } catch (e) {}
  sql.run("INSERT INTO products(id, name) VALUES (2, 'c')");
  return { ok: true };
}
"#, "note": "t" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/routes.json", "content": r#"[{"method": "POST", "path": "/api/products", "fn": "products"}]"#, "note": "t" }));
    publish_all(&app);
    let (status, _) = post_json(&app, "/api/products", None, json!({})).await;
    assert_eq!(status.as_u16(), 500);
    let rows = ok(&app, &builder(), "app_data", json!({ "sql": "SELECT count(*) AS n FROM products" }));
    assert_eq!(rows, json!([{ "n": 0 }]), "nothing after the rollback is written on its own");
}

#[tokio::test]
async fn the_preview_tries_a_drafted_route_with_its_own_method_and_keeps_nothing() {
    let app = app();
    back_end(&app);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    let req = axum::http::Request::post(format!("{base}/api/products")).header("content-type", "application/json").header("origin", "null").body(axum::body::Body::from(r#"{"name":"试的"}"#)).unwrap();
    let resp = tower::ServiceExt::oneshot(cms_harness::api::router(app.clone()), req).await.unwrap();
    let status = resp.status();
    let body = http_body_util::BodyExt::collect(resp.into_body()).await.unwrap().to_bytes();
    assert_eq!(status.as_u16(), 200, "{}", String::from_utf8_lossy(&body));
    let (_, _, live) = get(&app, "/api/products", None).await;
    assert_eq!(live, json!({ "items": [] }), "a trial keeps nothing: {live}");
}

/// A function's `sql(…)` searches a full-text index (fts5) of its own tables: the one setting fts5 reads at every
/// use (`PRAGMA data_version`) is let through for that, read as SQLite reads it, and nothing else with it.
#[tokio::test]
async fn a_function_searches_a_full_text_index_and_nothing_else_gets_through_with_it() {
    let app = app();
    back_end(&app);
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-find.sql", "content": "CREATE VIRTUAL TABLE words USING fts5(word); INSERT INTO words(rowid, word) VALUES (7, 'snare drum'), (9, 'cymbal');", "note": "t" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/_fn/find.js", "content": r#"
export default function (req) {
  const tried = {};
  for (const s of [
    "SELECT rowid FROM words WHERE words MATCH 'drum'",
    "INSERT INTO words(rowid, word) VALUES (11, 'drum kit')",
    "SELECT rowid FROM words WHERE words MATCH 'drum' ORDER BY rowid",
    "PRAGMA data_version",
    "PRAGMA main.data_version",
    "PRAGMA data_version = 5",
    "SELECT * FROM pragma_data_version()",
    "PRAGMA writable_schema = 1",
    "PRAGMA user_version = 9",
    "PRAGMA user_version",
    "SELECT * FROM pragma_user_version()",
    "PRAGMA schema_version = 1",
    "PRAGMA foreign_keys = 0",
    "PRAGMA query_only = 0",
    "PRAGMA journal_mode = DELETE",
    "SELECT * FROM pragma_database_list()",
    "SELECT * FROM pragma_compile_options()",
  ]) {
    try { tried[s] = sql(s); } catch (e) { tried[s] = "refused: " + e.message; }
  }
  return tried;
}
"#, "note": "t" }));
    write_routes(&app, "site", r#"[{"path": "/find", "fn": "find"}, {"path": "/api/products", "fn": "products"}]"#);
    publish_all(&app);
    let (status, _, tried) = get(&app, "/find", None).await;
    assert_eq!(status.as_u16(), 200, "{tried}");
    assert_eq!(tried["SELECT rowid FROM words WHERE words MATCH 'drum'"], json!([{ "rowid": 7 }]), "{tried}");
    assert_eq!(tried["SELECT rowid FROM words WHERE words MATCH 'drum' ORDER BY rowid"], json!([{ "rowid": 7 }, { "rowid": 11 }]), "{tried}");
    // What came through with it: the number, read, as fts5 reads it.
    assert!(tried["SELECT * FROM pragma_data_version()"][0]["data_version"].is_i64(), "{tried}");
    for (s, v) in tried.as_object().unwrap() {
        let refused = v.as_str().is_some_and(|v| v.starts_with("refused"));
        let pragma = s.starts_with("PRAGMA") || (s.contains("pragma_") && !s.contains("pragma_data_version"));
        assert_eq!(refused, pragma, "{s}: {v}");
    }
}
