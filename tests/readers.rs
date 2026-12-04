//! Readers of their own: a request that only reads gets one of a few read-only connections, so it waits neither
//! for the one writer (a function in the middle of its run, a publish) nor for other readers. Asked here of a
//! database more than one connection can open: a SQLite file. A database in memory has no readers, and reads
//! there use the writer as they always did.

mod common;

use axum::http::{header, Request, StatusCode};
use cms_harness::db::Connection;
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::json;
use std::time::Duration;
use tower::ServiceExt;

/// A GET's (status, `x-cms-cache`, body). It panics when no answer comes: the request waits for something held.
async fn fetch(app: &Shared, path: &str) -> (StatusCode, String, String) {
    let asked = cms_harness::api::router(app.clone()).oneshot(Request::get(path).body(axum::body::Body::empty()).unwrap());
    let resp = tokio::time::timeout(Duration::from_secs(30), asked).await.unwrap_or_else(|_| panic!("GET {path} was not answered")).unwrap();
    let status = resp.status();
    let cache = resp.headers().get("x-cms-cache").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    (status, cache, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

fn write(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "页面" }));
}

const HOME: &str = "<h1>home</h1>{% for n in collection('news', limit=100) %}<p>{{ n.title }}</p>{% endfor %}";

/// A live site: a collection visitors may read and add to, one record, a page that lists them, a stylesheet and a
/// function.
fn site() -> Shared {
    let app = pooled_app();
    ok(&app, &builder(), "create_collection", json!({ "name": "news", "title": "新闻", "read": "public", "create": "public", "note": "建",
        "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "写", "data": { "title": "First news" } }));
    write(&app, "index.html", HOME);
    write(&app, "style.css", "body { color: black }");
    write(&app, "_fn/hello.js", "export default () => ({ hello: 'world' })");
    publish_all(&app);
    app
}

fn settings(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM site_settings", [], |r| r.get(0)).unwrap()
}

fn set(conn: &Connection, key: &str) {
    conn.execute("INSERT INTO site_settings(key, value) VALUES (?1, 'v')", [key]).unwrap();
}

// ---- readers do not wait for the writer ----

#[tokio::test]
async fn pages_and_api_reads_are_answered_while_the_writer_is_held() {
    let app = site();
    // A function in the middle of its run: it has the writer, and on it a write that is not committed.
    let writer = app.conn();
    let run = writer.unchecked_transaction().unwrap();
    run.execute("UPDATE records SET published = replace(published, 'First', 'Unsaved')", []).unwrap();
    for (path, status, has) in [
        ("/", StatusCode::OK, "First news"),
        ("/", StatusCode::OK, "First news"),
        ("/style.css", StatusCode::OK, "color: black"),
        ("/missing", StatusCode::NOT_FOUND, ""),
        ("/sitemap.xml", StatusCode::OK, "<urlset"),
        ("/robots.txt", StatusCode::OK, "Sitemap"),
        ("/api/v1/content/news", StatusCode::OK, "First news"),
        ("/api/v1/content/news?limit=5&sort=-id", StatusCode::OK, "First news"),
        ("/api/v1/content/nope", StatusCode::NOT_FOUND, ""),
        ("/api/v1/search?q=First", StatusCode::OK, "First news"),
        ("/api/v1/members/me", StatusCode::NOT_FOUND, ""),
        ("/api/v1/tools", StatusCode::UNAUTHORIZED, ""),
    ] {
        let (got, _, body) = fetch(&app, path).await;
        assert_eq!(got, status, "{path}: {body}");
        assert!(body.contains(has) && !body.contains("Unsaved"), "{path}: {body}");
    }
    // A function that only reads runs on a reader too: it does not wait for the writer.
    let asked = cms_harness::api::router(app.clone()).oneshot(Request::get("/_fn/hello").body(axum::body::Body::empty()).unwrap());
    assert!(tokio::time::timeout(Duration::from_millis(300), asked).await.is_ok_and(|r| r.is_ok_and(|r| r.status() == StatusCode::OK)), "a function that only reads waited for the writer");
    // Once the run is over, what it wrote is there for the next reader.
    run.commit().unwrap();
    drop(writer);
    assert_eq!(fetch(&app, "/_fn/hello").await.2, r#"{"hello":"world"}"#);
    let (_, cache, page) = fetch(&app, "/").await;
    assert!(cache == "miss" && page.contains("Unsaved news") && !page.contains("First"), "{cache} {page}");
    assert!(fetch(&app, "/api/v1/search?q=Unsaved").await.2.contains("Unsaved news"));
}

// ---- a reader only reads ----

#[test]
fn a_reader_asked_to_write_fails_loudly() {
    let app = pooled_app();
    let asks: [fn(&Connection) -> bool; 4] = [
        |c| c.execute("INSERT INTO site_settings(key, value) VALUES ('k', 'v')", []).is_ok(),
        |c| c.execute_batch("DELETE FROM records; INSERT INTO site_settings(key, value) VALUES ('k', 'v')").is_ok(),
        |c| c.query_row("INSERT INTO site_settings(key, value) VALUES ('k', 'v') RETURNING key", [], |r| r.get::<_, String>(0)).is_ok(),
        |c| c.prepare("UPDATE site_settings SET value = 'w'").and_then(|mut s| s.execute([])).is_ok(),
    ];
    for ask in asks {
        let asked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ask(&app.read())));
        // A test build stops where the write was asked for; no build takes it.
        assert_eq!(asked.is_err(), cfg!(debug_assertions));
        assert!(!asked.unwrap_or(false));
    }
    assert_eq!(settings(&app.conn()), 0);
    // The reader that refused is back at work.
    assert_eq!(settings(&app.read()), 0);
}

#[test]
fn a_read_that_fails_leaves_the_reader_its_view() {
    let app = pooled_app();
    set(&app.conn(), "a");
    let bad = ["SELECT nope FROM site_settings", "nonsense", "SELECT CAST('x' AS INTEGER) + abs(-9223372036854775807 - 1)"];
    let fails = |reader: &Connection, sql: &str| assert!(reader.query_row(sql, [], |r| r.get::<_, i64>(0)).is_err(), "{sql}");
    let reader = app.read();
    assert_eq!(settings(&reader), 1);
    // Nor does the view move: what is committed meanwhile is for the next request.
    set(&app.conn(), "b");
    for sql in bad {
        fails(&reader, sql);
        assert_eq!(settings(&reader), 1, "after {sql}");
    }
    drop(reader);
    // The same when the very first thing a reader is asked fails.
    for sql in bad {
        let reader = app.read();
        fails(&reader, sql);
        assert_eq!(settings(&reader), 2, "after {sql}");
    }
}

// ---- a reader sees what was committed before it asked, and one state of the database while it works ----

#[test]
fn no_reader_keeps_an_old_view_between_requests() {
    let app = pooled_app();
    app.set_readers(3);
    // Three requests at once: three connections, and each has read.
    let all = |n: i64| {
        let held = [app.read(), app.read(), app.read()];
        assert!(held.iter().all(|r| r.read_only() && settings(r) == n), "a reader does not see {n} settings");
    };
    all(0);
    set(&app.conn(), "a");
    all(1);
    // While one request is being answered, what it reads does not move under it.
    let reader = app.read();
    assert_eq!(settings(&reader), 1);
    set(&app.conn(), "b");
    assert_eq!(settings(&reader), 1);
    drop(reader);
    all(2);
}

#[test]
fn a_reader_goes_back_when_dropped_and_the_next_request_waits_for_one() {
    let app = pooled_app();
    app.set_readers(1);
    let first = app.read();
    let (tell, told) = std::sync::mpsc::channel();
    let other = app.clone();
    let second = std::thread::spawn(move || {
        let reader = other.read();
        tell.send(reader.read_only()).unwrap();
    });
    assert!(told.recv_timeout(Duration::from_millis(200)).is_err(), "there is one reader, and it is out");
    drop(first);
    assert!(told.recv_timeout(Duration::from_secs(30)).unwrap());
    second.join().unwrap();
}

#[tokio::test]
async fn a_visitor_sees_their_submission_and_a_publish_is_live_on_the_next_request() {
    let app = site();
    assert!(fetch(&app, "/").await.2.contains("First news"));
    for n in 0..4 {
        let title = format!("Visitor{n} wrote");
        let (s, _) = post_json(&app, "/api/v1/content/news", None, json!({ "title": title })).await;
        assert_eq!(s, StatusCode::CREATED);
        let (_, cache, page) = fetch(&app, "/").await;
        assert!(cache == "miss" && page.contains(&title), "{cache} {page}");
        assert_eq!(fetch(&app, "/").await.1, "hit");
        assert!(fetch(&app, "/api/v1/content/news?limit=100").await.2.contains(&title));
        assert!(fetch(&app, &format!("/api/v1/search?q=Visitor{n}")).await.2.contains(&title));
    }
    // A form on the site, and the page it sends the visitor back to.
    let (s, h, _) = post_form(&app, "/news/new", None, &[("title", "From the form"), ("next", "/")]).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    let back = h[header::LOCATION].to_str().unwrap();
    assert!(fetch(&app, back).await.2.contains("From the form"), "{back}");
    // The admin publishes: the page, and a record taken off the site.
    write(&app, "index.html", &HOME.replace("home", "new home"));
    let first: i64 = app.conn().query_row("SELECT min(id) FROM records", [], |r| r.get(0)).unwrap();
    ok(&app, &builder(), "delete_record", json!({ "id": first, "note": "删" }));
    publish_all(&app);
    let (_, cache, page) = fetch(&app, "/").await;
    assert!(cache == "miss" && page.contains("new home") && !page.contains("First news"), "{cache} {page}");
    assert!(!fetch(&app, "/api/v1/content/news?limit=100").await.2.contains("First news"));
    assert!(!fetch(&app, "/api/v1/search?q=First").await.2.contains("First news"));
}

// ---- the page cache, when the reader that fills it and the writer that outdates it are two connections ----

#[tokio::test]
async fn a_page_rendered_before_a_publish_is_not_served_after_it() {
    let app = site();
    let deps = || std::collections::BTreeSet::from(["c:news".to_string()]);
    // A slow render begins: its reader sees the site as it is now.
    let live = |conn: &Connection| conn.query_row("SELECT count(*) FROM records WHERE published IS NOT NULL", [], |r| r.get::<_, i64>(0)).unwrap();
    // What is kept under "slow", checked as a request checks it: on a reader of its own.
    let slow = || {
        let reader = app.read();
        app.cache.get(&reader, reader.writes(), "slow")
    };
    let reader = app.read();
    assert_eq!(live(&reader), 1);
    // A publish commits while it is still at work.
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "写", "data": { "title": "Second news" } }));
    publish_all(&app);
    // The render finishes and keeps its page: made from what it saw, and kept with the counters it saw.
    app.cache.put(&reader, "slow".into(), deps(), 200, vec![], b"First news".to_vec());
    drop(reader);
    assert!(slow().is_none(), "a page from before the publish is served after it");
    // A page kept after the publish is served, until the next one.
    let reader = app.read();
    app.cache.put(&reader, "slow".into(), deps(), 200, vec![], b"First news, Second news".to_vec());
    drop(reader);
    assert!(slow().is_some());
    let (s, _) = post_json(&app, "/api/v1/content/news", None, json!({ "title": "Third news" })).await;
    assert_eq!(s, StatusCode::CREATED);
    assert!(slow().is_none());
    // A render from before a publish that finishes after a newer page was kept: its own page takes that one's
    // place, and is not served either.
    let reader = app.read();
    assert_eq!(live(&reader), 3);
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "写", "data": { "title": "Fourth news" } }));
    publish_all(&app);
    let newer = app.read();
    app.cache.put(&newer, "slow".into(), deps(), 200, vec![], b"four".to_vec());
    drop(newer);
    app.cache.put(&reader, "slow".into(), deps(), 200, vec![], b"three".to_vec());
    drop(reader);
    assert!(slow().is_none());
    // The page itself, through all of it.
    let (_, cache, page) = fetch(&app, "/").await;
    assert!(cache == "miss" && page.contains("Fourth news"), "{cache} {page}");
    assert_eq!(fetch(&app, "/").await.1, "hit");
}

// ---- SQLite's log, which cannot be folded into the database file past what a reader still reads ----

#[test]
fn the_log_is_emptied_once_the_readers_in_its_way_are_done() {
    let app = pooled_app();
    let Some(path) = app.conn().path().map(String::from) else { return };
    let log = || std::fs::metadata(format!("{path}-wal")).map_or(0, |m| m.len());
    // A request that takes its time: what is written meanwhile stays in the log.
    let reader = app.read();
    assert_eq!(settings(&reader), 0);
    let big = "x".repeat(1 << 20);
    for n in 0..20 {
        app.conn().execute("INSERT INTO site_settings(key, value) VALUES (?1, ?2)", [format!("k{n}"), big.clone()]).unwrap();
    }
    assert!(log() > 20 << 20, "the log is {} bytes", log());
    assert_eq!(settings(&reader), 0);
    // It is answered; the writer that lets go next empties the log, which left alone would keep its size.
    drop(reader);
    drop(app.conn());
    assert_eq!(log(), 0);
    assert_eq!(settings(&app.read()), 20);
}

#[test]
fn a_server_that_stops_leaves_the_database_in_one_file() {
    let app = pooled_app();
    let Some(path) = app.conn().path().map(String::from) else { return };
    let log = std::path::PathBuf::from(format!("{path}-wal"));
    set(&app.conn(), "a");
    // A reader is open, and has read.
    assert_eq!(settings(&app.read()), 1);
    assert!(log.exists());
    // The writer closes last, and only it can fold the log in and remove it.
    drop(app);
    assert!(!log.exists(), "the log is left beside the database");
    assert_eq!(settings(&Connection::open(&path).unwrap()), 1);
}

// ---- a restore replaces the database: no reader is left on the one that was replaced ----

#[tokio::test]
async fn after_a_restore_readers_read_the_restored_database() {
    let app = site();
    cms_harness::auth::create_admin(&app.ledger().conn(), "owner@test", "builder", Some("secret-pass")).unwrap();
    let mut backup = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export(&app.ledger().conn(), &app.conn(), &app.data_dir, &mut backup).unwrap();
    let (s, _) = post_json(&app, "/api/v1/content/news", None, json!({ "title": "After the backup" })).await;
    assert_eq!(s, StatusCode::CREATED);
    // Readers are open, and have read the database that is about to go.
    assert!(fetch(&app, "/").await.2.contains("After the backup"));
    assert!(fetch(&app, "/api/v1/content/news").await.2.contains("After the backup"));
    cms_harness::backup::restore_live(&app, std::io::Cursor::new(&backup.into_inner())).unwrap();
    for path in ["/", "/api/v1/content/news", "/api/v1/search?q=news"] {
        let (_, _, body) = fetch(&app, path).await;
        assert!(body.contains("First news") && !body.contains("After the backup"), "{path}: {body}");
    }
    // What is written after the restore is read as well.
    let (s, _) = post_json(&app, "/api/v1/content/news", None, json!({ "title": "After the restore" })).await;
    assert_eq!(s, StatusCode::CREATED);
    assert!(fetch(&app, "/").await.2.contains("After the restore"));
}

// ---- where there are no readers, reads use the writer as before ----

#[tokio::test]
async fn without_readers_a_read_uses_the_writer() {
    let dir = common::scratch::root().join(format!("cms-harness-test-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let memory = cms_harness::App::new(cms_harness::store::setup_ledger(Connection::open_in_memory().unwrap()).unwrap(), cms_harness::store::setup(Connection::open_in_memory().unwrap()).unwrap(), dir, "http://127.0.0.1:4200".into(), "测试站".into());
    assert!(memory.conn().readers().is_none(), "a database in memory cannot be opened twice");
    // Told to have none (`HC_READERS=0`), a database that could have readers is read the same way.
    let none = pooled_app();
    none.set_readers(0);
    for app in [memory, none] {
        let reader = app.read();
        assert!(!reader.read_only());
        set(&reader, "a");
        drop(reader);
        assert_eq!(settings(&app.read()), 1);
        assert_eq!(fetch(&app, "/").await.0, StatusCode::OK);
        assert_eq!(fetch(&app, "/api/v1/content/nope").await.0, StatusCode::NOT_FOUND);
    }
}

/// A request whose view began before a publish and that asks the cache only after it (it looked up a member's
/// cookie first): the counters it reads there are as old as its view, and the next request does not go by them.
#[test]
fn counters_read_in_a_view_from_before_a_publish_are_not_what_the_next_request_goes_by() {
    let app = site();
    let deps = || std::collections::BTreeSet::from(["c:news".to_string()]);
    app.cache.put(&app.read(), "page".into(), deps(), 200, vec![], b"First news".to_vec());
    let early = app.read();
    settings(&early);
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "写", "data": { "title": "Second news" } }));
    publish_all(&app);
    assert!(app.cache.get(&early, early.writes(), "page").is_some(), "in its own view the page is current");
    drop(early);
    assert!(app.cache.peek("page").is_none(), "the next request does not take it for current");
}

/// Without readers a read is the writer's: one that only reads and keeps what it made (a page, a content answer)
/// takes one view all the same, so another server's commit made while it draws is not in what it reads.
#[test]
fn without_readers_a_read_that_keeps_what_it_made_has_one_view() {
    let app = pooled_app();
    app.set_readers(0);
    let other = another_server(&app).unwrap();
    let n = |c: &Connection| c.query_row("SELECT count(*) FROM epochs", [], |r| r.get::<_, i64>(0)).unwrap();
    let read = app.read();
    assert!(read.is_writer());
    read.one_view();
    let before = n(&read);
    other.execute("INSERT INTO epochs VALUES ('elsewhere', 1)", []).unwrap();
    assert_eq!(n(&read), before, "one view for the whole request");
    drop(read);
    assert_eq!(n(&app.read()), before + 1, "the next one sees what was committed");
}

// ---- where a request goes is decided without waiting for any system's readers ----

/// One GET from `client`, an address of its own (one address asking this often is refused by the shield), sent
/// from `from` when given: its status and how long it took.
async fn timed(app: &Shared, path: &str, client: u32, from: Option<&str>) -> (StatusCode, Duration) {
    let peer = std::net::SocketAddr::from(([10, (client >> 16) as u8, (client >> 8) as u8, client as u8], 4000));
    let mut req = Request::get(path).extension(axum::extract::ConnectInfo(peer));
    if let Some(from) = from {
        req = req.header(header::REFERER, from);
    }
    let started = std::time::Instant::now();
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let _ = resp.into_body().collect().await;
    (status, started.elapsed())
}

/// The door asks every system for its 端 (and the system of the page a request came from for its routes) to know
/// where a request goes. While system b has every reader out, held by its own requests, the site's page and function
/// answer at once: the door goes on with what it last read of b, and b's 端 is still found.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_system_with_every_reader_out_holds_up_no_other_systems_requests() {
    let app = site();
    // The first admin of the environment, who alone makes systems.
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "create_system", json!({ "name": "b", "title": "B", "note": "建" }));
    ok(&app, &builder(), "set_end", json!({ "system": "b", "name": "bend", "title": "B 端", "note": "建" }));
    ok(&app, &builder(), "publish", json!({ "system": "b", "note": "发布" }));
    let from_b = Some("http://127.0.0.1:4200/bend/");
    for (client, path, from) in [(1, "/", None), (2, "/_fn/hello", None), (3, "/", from_b)] {
        assert_eq!(timed(&app, path, client, from).await.0, StatusCode::OK, "{path}");
    }

    let b = app.system("b").unwrap();
    let (took, taken) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holder = {
        let b = b.clone();
        std::thread::spawn(move || {
            let held: Vec<_> = (0..b.readers().2).map(|_| b.read()).collect();
            took.send(held.len()).unwrap();
            // Let go on its own in the end, so a door that waits for them fails the timing below instead of hanging.
            let _ = released.recv_timeout(Duration::from_secs(4));
        })
    };
    let max = taken.recv().unwrap();
    assert!(max > 0 && b.readers() == (max, 0, max), "every one of b's readers is out: {:?}", b.readers());
    // b is written to meanwhile: what the server read of it (its 端, its routes) is out of date.
    drop(b.conn());

    let (mut slowest, mut client, started) = (Duration::ZERO, 100, std::time::Instant::now());
    while started.elapsed() < Duration::from_secs(2) {
        for (path, from) in [("/", None), ("/_fn/hello", None), ("/", from_b)] {
            client += 1;
            let (status, took) = timed(&app, path, client, from).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            slowest = slowest.max(took);
        }
    }
    assert!(slowest < Duration::from_secs(1), "the site answered at once while b's readers were out: {slowest:?}");
    let other = app.clone();
    let found = tokio::time::timeout(Duration::from_secs(1), tokio::task::spawn_blocking(move || cms_harness::ends::find(&other, "bend").map(|(s, _)| s.name.clone())))
        .await
        .expect("b's 端 is found without waiting for its readers")
        .unwrap();
    assert_eq!(b.readers(), (max, 0, max), "b's readers were out the whole time");
    release.send(()).unwrap();
    holder.join().unwrap();
    assert_eq!(found.as_deref(), Some("b"));
}

/// A POST of `body` to `path` on `host`, from `client` (an address of its own): its status.
async fn posted(app: &Shared, host: &str, path: &str, client: u32, body: Vec<u8>) -> StatusCode {
    let peer = std::net::SocketAddr::from(([10, (client >> 16) as u8, (client >> 8) as u8, client as u8], 4000));
    let req = Request::post(path).header(header::HOST, host).header(header::CONTENT_TYPE, "text/plain").extension(axum::extract::ConnectInfo(peer));
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status();
    let _ = resp.into_body().collect().await;
    status
}

/// A request to system b's 端 on its own address, while every reader of b is out, waits for one rather than going by
/// what it last read of b: a route a publish has added since answers, and a body limit it has lowered holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_busy_systems_own_requests_wait_for_its_routes_and_limits_as_published() {
    // On files, so that b has readers; at an address an 端 can have a subdomain of.
    let dir = common::scratch::root().join(format!("cms-harness-busy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let app = cms_harness::App::new(file_ledger(&dir), cms_harness::store::setup(file_db()).unwrap(), dir, "https://example.com".into(), "测试站".into());
    let _ = app.env_end_subdomains.set(true);
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "create_system", json!({ "name": "b", "title": "B", "note": "建" }));
    ok(&app, &builder(), "set_end", json!({ "system": "b", "name": "bend", "title": "B 端", "note": "建" }));
    let file = |path: &str, content: &str| ok(&app, &builder(), "write_site_file", json!({ "system": "b", "path": path, "content": content, "note": "写" }));
    file("_server/_fn/hello.js", "export default () => 'hi'");
    file("_server/routes.json", r#"[{"method": "POST", "path": "/echo", "fn": "hello"}]"#);
    file("_server/interface.md", "- POST /echo：回答 hi\n- POST /orders：回答 hi\n");
    ok(&app, &builder(), "publish", json!({ "system": "b", "note": "发布" }));
    let host = "bend.example.com";
    // Read once: b's routes and its body limit (the server's own, 20 MB).
    assert_eq!(posted(&app, host, "/echo", 1, b"x".to_vec()).await, StatusCode::OK);
    file("_server/routes.json", r#"[{"method": "POST", "path": "/echo", "fn": "hello"}, {"method": "POST", "path": "/orders", "fn": "hello"}]"#);
    file("_server/server.json", r#"{"max_body_mb": 1}"#);
    ok(&app, &builder(), "publish", json!({ "system": "b", "note": "发布" }));

    let b = app.system("b").unwrap();
    let (took, taken) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holder = {
        let b = b.clone();
        std::thread::spawn(move || {
            let held: Vec<_> = (0..b.readers().2).map(|_| b.read()).collect();
            took.send(held.len()).unwrap();
            let _ = released.recv_timeout(Duration::from_secs(4));
        })
    };
    let max = taken.recv().unwrap();
    assert!(max > 0 && b.readers() == (max, 0, max), "every one of b's readers is out: {:?}", b.readers());
    // Asked meanwhile from outside b (another system's address): the routes from before, which b's own requests
    // must not then go by.
    assert_eq!(b.routes_now().len(), 1);
    let (a, c) = (app.clone(), app.clone());
    let orders = tokio::spawn(async move { posted(&a, host, "/orders", 2, b"x".to_vec()).await });
    let large = tokio::spawn(async move { posted(&c, host, "/echo", 3, vec![b'x'; 2 << 20]).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let waited = (!orders.is_finished(), !large.is_finished());
    release.send(()).unwrap();
    holder.join().unwrap();
    let answered = (orders.await.unwrap(), large.await.unwrap());
    assert_eq!(waited, (true, true), "both waited for a reader of b: {answered:?}");
    assert_eq!(answered, (StatusCode::OK, StatusCode::PAYLOAD_TOO_LARGE), "the route added, the limit lowered");
}
