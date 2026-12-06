#![allow(dead_code)]

/// One line of whether a check that needs a program of this machine ran, for a gate to find: "RAN with … : <test>"
/// or "SKIPPED: <test>: <why>". Written past the test harness's capture, so it shows in a run that passed too.
pub fn tell(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// `node --version` on this machine ("v22.13.0") and its numbers, or nothing without one.
pub fn node() -> (String, Vec<u32>) {
    let out = std::process::Command::new("node").arg("--version").output().ok().filter(|o| o.status.success());
    let version = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let numbers = version.trim_start_matches('v').split('.').filter_map(|n| n.parse().ok()).collect();
    (version, numbers)
}
use cms_harness::{store, App, Shared};
pub mod scratch;

/// An empty database for one test: SQLite in memory. With `HC_TEST_FILE` set it is a SQLite file, so every test
/// reads through the readers as a real server does (a database in memory has none).
pub fn db() -> cms_harness::db::Connection {
    match std::env::var("HC_TEST_FILE") {
        Ok(_) => file_db(),
        Err(_) => cms_harness::db::Connection::open_in_memory().unwrap(),
    }
}

/// An empty SQLite database in a file of its own.
pub fn file_db() -> cms_harness::db::Connection {
    cms_harness::db::Connection::open(temp_dir().join("harness.db")).unwrap()
}

/// `db()` with a system's tables in it.
pub fn store() -> cms_harness::db::Connection {
    store::setup(db()).unwrap()
}

/// A ledger for one test, set up: in memory, or in a file of its own in `dir` when the test runs on a file
/// (`HC_TEST_FILE`), as a server keeps it beside the systems.
pub fn ledger_in(dir: &std::path::Path) -> cms_harness::db::Connection {
    let on_file = std::env::var("HC_TEST_FILE").is_ok();
    let conn = if on_file { cms_harness::db::Connection::open(dir.join("ledger.db")).unwrap() } else { cms_harness::db::Connection::open_in_memory().unwrap() };
    store::setup_ledger(conn).unwrap()
}

/// The ledger in a file in `dir`, as a server keeps it (`store::ledger_file`): for what needs one (a restore).
pub fn file_ledger(dir: &std::path::Path) -> cms_harness::db::Connection {
    store::open_ledger(&cms_harness::store::ledger_file(dir).to_string_lossy()).unwrap()
}

/// `ledger_in` a folder of its own.
pub fn ledger() -> cms_harness::db::Connection {
    ledger_in(&temp_dir())
}

pub fn temp_dir() -> std::path::PathBuf {
    scratch::dir()
}

/// An app at its own public address (`https://example.com`).
#[allow(dead_code)]
pub fn app_at(origin: &str) -> Shared {
    let dir = temp_dir();
    App::new(ledger_in(&dir), store::setup(db()).unwrap(), dir, origin.into(), "测试站".into())
}

/// An app whose system `site` is `conn` (set up here), with a ledger of its own beside it: the two are different
/// databases, as on a server.
pub fn app_on(conn: cms_harness::db::Connection) -> Shared {
    let dir = temp_dir();
    App::new(ledger_in(&dir), store::setup(conn).unwrap(), dir, "http://127.0.0.1:4200".into(), "测试站".into())
}

/// The app most tests use. Its system `site` is made by `App::new` over a database of its own, not as a new data
/// folder's (`store::open_environment`): it keeps its content in data.db, as a system an older version made does.
pub fn app() -> Shared {
    app_on(db())
}

/// System `name` with its content in data.db, as a system an older version made keeps it: made new (its content
/// in its own database from the start), then moved back (`move-content --back`).
#[allow(dead_code)]
pub fn as_before(app: &Shared, name: &str) {
    cms_harness::owncoll::moved::move_out(&app.system(name).unwrap()).unwrap();
}

/// `app()` on databases more than one connection can open, so its reads go through the readers: a SQLite file;
/// the ledger in a file.
pub fn pooled_app() -> Shared {
    let dir = temp_dir();
    App::new(file_ledger(&dir), store::setup(file_db()).unwrap(), dir, "http://127.0.0.1:4200".into(), "测试站".into())
}

/// Has `app`'s data folder write binaries beside the database: its floor raised to the first release that reads
/// them, as that release (this build may be numbered below it, and never raises a floor above itself).
pub fn open_floor(app: &Shared) {
    let first = cms_harness::blobs::FIRST_READER;
    cms_harness::upgrade::as_version(first, || cms_harness::upgrade::raise_floor(&app.site().home, first)).unwrap();
}

/// `f` run as the first release that reads bytes kept beside the database: what restores an archive of them into a
/// data folder where binaries go into rows (this build may be numbered below it, and then refuses).
pub fn as_reader<T>(f: impl FnOnce() -> T) -> T {
    cms_harness::upgrade::as_version(cms_harness::blobs::FIRST_READER, f)
}

/// A writer of its own on the database `app` is on, as another server on it has one: `None` for a database in
/// memory, which nothing else can open.
pub fn another_server(app: &Shared) -> Option<cms_harness::db::Connection> {
    let path = app.conn().path().map(String::from)?;
    (!path.is_empty()).then(|| cms_harness::store::open(&path).unwrap())
}

/// The ledger `app` is on, opened again as another server would: `None` for one in memory.
pub fn another_ledger(app: &Shared) -> Option<cms_harness::db::Connection> {
    let path = app.ledger().conn().path().map(String::from)?;
    (!path.is_empty()).then(|| cms_harness::store::open_ledger(&path).unwrap())
}

use cms_harness::auth::{Actor, Scope};
use serde_json::{json, Value};

pub fn builder() -> Actor {
    Actor { name: "builder@test".into(), scopes: vec![Scope::Read, Scope::Write, Scope::Structure, Scope::Publish], admin: true, ends: None }
}

pub fn editor() -> Actor {
    Actor { name: "editor@test".into(), scopes: vec![Scope::Read, Scope::Write, Scope::Publish], admin: false, ends: None }
}

pub fn reader() -> Actor {
    Actor { name: "reader@test".into(), scopes: vec![Scope::Read], admin: false, ends: None }
}

pub fn ok(app: &Shared, who: &Actor, tool: &str, args: Value) -> Value {
    cms_harness::tools::call(app, who, tool, args).unwrap_or_else(|e| panic!("{tool} failed: {e}"))
}

pub fn err(app: &Shared, who: &Actor, tool: &str, args: Value) -> String {
    match cms_harness::tools::call(app, who, tool, args) {
        Ok(v) => panic!("{tool} should have failed but returned {v}"),
        Err(e) => e,
    }
}

/// A draft `news` collection with six fields.
pub fn news(app: &Shared) {
    ok(app, &builder(), "create_collection", json!({ "name": "news", "title": "新闻", "note": "建新闻", "fields": [
        { "name": "title", "title": "标题", "type": "text", "required": true },
        { "name": "slug", "title": "网址名", "type": "text", "unique": true },
        { "name": "body", "title": "正文", "type": "richtext" },
        { "name": "date", "title": "日期", "type": "date", "index": true },
        { "name": "tag", "title": "标签", "type": "select", "options": ["公司", "行业"], "index": true },
        { "name": "cover", "title": "封面", "type": "media" }
    ] }));
}

/// A line of interface description for each address in `routes` (a routes file's text): what a release that adds
/// addresses must bring with it (`appdata::check_live`). For the tests that are about something else.
pub fn interface_of(routes: &str) -> String {
    let v: Value = serde_json::from_str(routes).unwrap_or(Value::Null);
    v.as_array().into_iter().flatten().map(|r| format!("- {} {}\n", r["method"].as_str().unwrap_or("GET"), r["path"].as_str().unwrap_or_default())).collect()
}

/// Writes a system's routes file with a description of each address beside it (`interface_of`).
pub fn write_routes(app: &Shared, system: &str, routes: &str) {
    for (path, content) in [("_server/routes.json", routes.to_string()), ("_server/interface.md", interface_of(routes))] {
        // A back end with no address left needs no word about them: an empty file is not written.
        if !content.is_empty() {
            ok(app, &builder(), "write_site_file", json!({ "system": system, "path": path, "content": content, "note": "t" }));
        }
    }
}

/// Publishes everything pending, as the builder.
pub fn publish_all(app: &Shared) -> Value {
    ok(app, &builder(), "publish", json!({ "note": "发布" }))
}

use axum::http::{header, HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

pub async fn send(app: &Shared, req: axum::http::request::Builder, key: Option<&str>, body: axum::body::Body) -> (StatusCode, HeaderMap, Value) {
    let req = match key {
        Some(k) => req.header(header::AUTHORIZATION, format!("Bearer {k}")),
        None => req,
    };
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

pub async fn get(app: &Shared, path: &str, key: Option<&str>) -> (StatusCode, HeaderMap, Value) {
    send(app, Request::get(path), key, axum::body::Body::empty()).await
}

pub async fn post_json(app: &Shared, path: &str, key: Option<&str>, body: Value) -> (StatusCode, Value) {
    let req = Request::post(path).header(header::CONTENT_TYPE, "application/json");
    let (s, _, v) = send(app, req, key, axum::body::Body::from(body.to_string())).await;
    (s, v)
}

pub fn key(app: &Shared, scopes: &[Scope]) -> String {
    cms_harness::auth::create_key(&app.ledger().conn(), "test", scopes).unwrap()
}

pub async fn post_raw(app: &Shared, path: &str, key: Option<&str>, body: &str) -> (StatusCode, Value) {
    let req = Request::post(path).header(header::CONTENT_TYPE, "application/json");
    let (s, _, v) = send(app, req, key, axum::body::Body::from(body.to_string())).await;
    (s, v)
}

/// The body of a GET as text.
pub async fn get_text(app: &Shared, path: &str) -> String {
    let resp = cms_harness::api::router(app.clone()).oneshot(Request::get(path).body(axum::body::Body::empty()).unwrap()).await.unwrap();
    String::from_utf8(resp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

// ---- admin UI helpers ----

async fn send_text(app: &Shared, req: Request<axum::body::Body>) -> (StatusCode, HeaderMap, String) {
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&bytes).into_owned())
}

/// Creates an admin `<role>@test` with password `secret-pass` and logs in through the route.
/// Returns the `hc_admin=<token>` cookie pair and the session's CSRF token.
pub async fn admin_session(app: &Shared, role: &str) -> (String, String) {
    let email = format!("{role}@test");
    // The first account an environment gets is its top admin, an admin whatever role is asked: an editor comes
    // after one.
    if role == "editor" && app.ledger().conn().query_row("SELECT count(*) FROM admins", [], |r| r.get::<_, i64>(0)).unwrap() == 0 {
        cms_harness::auth::create_admin(&app.ledger().conn(), "top@test", "builder", Some("secret-pass")).unwrap();
    }
    cms_harness::auth::create_admin(&app.ledger().conn(), &email, role, Some("secret-pass")).unwrap();
    let (status, headers, body) = post_form(app, "/admin/login", None, &[("email", &email), ("password", "secret-pass")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "login failed: {body}");
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let mut h = HeaderMap::new();
    h.insert(header::COOKIE, cookie.parse().unwrap());
    let csrf = cms_harness::web::session::from_cookie(&app.ledger().conn(), &h).unwrap().csrf;
    (cookie, csrf)
}

/// GET as a signed-in admin's browser that calls itself `agent` (its `User-Agent`); the body as text.
pub async fn get_as(app: &Shared, path: &str, cookie: &str, agent: &str) -> (StatusCode, HeaderMap, String) {
    send_text(app, Request::get(path).header(header::COOKIE, cookie).header(header::USER_AGENT, agent).body(axum::body::Body::empty()).unwrap()).await
}

/// GET with an optional `Cookie` header; the body as text.
pub async fn get_with(app: &Shared, path: &str, cookie: Option<&str>) -> (StatusCode, HeaderMap, String) {
    let mut req = Request::get(path);
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    send_text(app, req.body(axum::body::Body::empty()).unwrap()).await
}

fn form_encode(fields: &[(&str, &str)]) -> String {
    let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    fields.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

/// A form-urlencoded POST. `session` is `(cookie, csrf)` from `admin_session`: it sends the cookie and adds a `csrf` field.
pub async fn post_form(app: &Shared, path: &str, session: Option<&(String, String)>, fields: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
    post_form_with(app, path, session, fields, &[]).await
}

/// `post_form` with extra request headers.
pub async fn post_form_with(app: &Shared, path: &str, session: Option<&(String, String)>, fields: &[(&str, &str)], extra: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
    let mut all = fields.to_vec();
    let mut req = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some((cookie, csrf)) = session {
        req = req.header(header::COOKIE, cookie.as_str());
        all.push(("csrf", csrf.as_str()));
    }
    for (k, v) in extra {
        req = req.header(*k, *v);
    }
    send_text(app, req.body(axum::body::Body::from(form_encode(&all))).unwrap()).await
}

/// The `src` of the workbench iframe marked `data-frame="<which>"` (`draft` or `live`).
pub fn frame_src(page: &str, which: &str) -> String {
    let at = page.find(&format!("data-frame=\"{which}\"")).unwrap_or_else(|| panic!("no {which} frame: {page}"));
    let tag = &page[page[..at].rfind("<iframe").unwrap()..at];
    let s = tag.find("src=\"").unwrap() + 5;
    tag[s..s + tag[s..].find('"').unwrap()].to_string()
}

/// The workbench's preview prefix (`/_hc/preview/<token>`) for this admin session, as the page hands it out.
pub async fn preview_base(app: &Shared, cookie: &str) -> String {
    let (_, _, page) = get_with(app, "/admin", Some(cookie)).await;
    let at = page.find("data-preview=\"").unwrap_or_else(|| panic!("no preview base: {page}")) + "data-preview=\"".len();
    page[at..at + page[at..].find('"').unwrap()].to_string()
}

/// Every `<script` on an admin page is the one external `admin.js`, with nothing inside; no inline styles.
pub fn assert_only_admin_js(page: &str) {
    for (i, _) in page.match_indices("<script") {
        let rest = &page[i..];
        assert!(rest.starts_with("<script type=\"module\" src=\"/admin/static/admin.js?v="), "unexpected script: {}", &rest[..rest.len().min(160)]);
        let end = rest.find('>').unwrap();
        assert!(rest[end + 1..].starts_with("</script>"), "script with content: {}", &rest[..rest.len().min(160)]);
    }
    for bad in ["<style", "style="] {
        assert!(!page.contains(bad), "page contains {bad}: {page}");
    }
}
pub mod assistant;

/// A wrap's answer as it reads once recognizing what came in has ended. On a busy machine the wrap's wait runs out
/// first (`recognized.finished: false`) and the work goes on behind it: then `recognized` is what that work ended
/// with (`recognize::last_run`), as the wrap would have given it.
pub fn recognized(app: &Shared, end: &str, mut wrapped: serde_json::Value) -> serde_json::Value {
    if wrapped["recognized"]["finished"] == false {
        let sys = app.site();
        cms_harness::recognize::settled(&sys, end);
        wrapped["recognized"] = cms_harness::recognize::last_run(&sys, &sys.read(), end);
    }
    wrapped
}
