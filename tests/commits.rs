//! What each kind of request commits to the SQLite files it writes: the system's `data.db`, the environment's
//! `ledger.db`, and the system's own data, `app.db`. A commit that wrote something costs one flush to disk
//! (`synchronous = FULL`, in WAL mode: the log is synced as the transaction ends); one that wrote nothing costs none
//! and is not counted here. The commits are read off each file's write-ahead log, whoever made them.
//!
//! The table of every kind, with how long each took (the median of `HC_COUNT_TIMES` requests, 1 by default):
//!
//!   cargo test --release --test commits -- --ignored --nocapture
//!
//! Before each kind it opens a file that is never there, `/hc-mark/<kind>`, so a trace of the flushes
//! (`strace -f -y -e trace=fsync,fdatasync,openat`) can be cut into kinds.
mod common;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;
use tower::ServiceExt;

/// The commits the SQLite file `db` has had since its write-ahead log last began: the log's frames that end a
/// transaction. With them the log's salt: another salt is another log (a checkpoint emptied it and it began again).
fn logged(db: &str) -> (u32, u64) {
    let Ok(log) = std::fs::read(format!("{db}-wal")) else { return (0, 0) };
    if log.len() < 32 {
        return (0, 0);
    }
    let at = |b: &[u8], i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
    let (page, salt) = (at(&log, 8) as usize, (at(&log, 16), at(&log, 20)));
    let mut commits = 0;
    // A frame: its page's number, the database's size in pages when it ends a transaction (0 otherwise), the salt,
    // a checksum; then the page. Frames past the last one written in this log carry an old salt.
    for frame in log[32..].chunks_exact(24 + page) {
        if (at(frame, 8), at(frame, 12)) != salt {
            break;
        }
        commits += u64::from(at(frame, 4) != 0);
    }
    (salt.0, commits)
}

/// The three files a request may write, by path.
struct Files([String; 3]);

const NAMES: [&str; 3] = ["data.db", "ledger.db", "app.db"];

impl Files {
    fn of(app: &Shared) -> Files {
        let own = cms_harness::appdata::path(&app.site().home, "site").to_string_lossy().into_owned();
        Files([app.conn().path().unwrap().to_string(), app.ledger().conn().path().unwrap().to_string(), own])
    }

    fn now(&self) -> [(u32, u64); 3] {
        self.0.each_ref().map(|f| logged(f))
    }

    /// Commits to each since `before`: `None` for a file whose log began again in between (not counted then).
    fn since(&self, before: &[(u32, u64); 3]) -> [Option<u64>; 3] {
        let after = self.now();
        std::array::from_fn(|i| (after[i].0 == before[i].0 || before[i].1 == 0).then(|| after[i].1 - if after[i].0 == before[i].0 { before[i].1 } else { 0 }))
    }
}

/// Each request from an address of its own: the limits per address (sign-ups an hour, a visitor's posts) are
/// not what is measured.
static PEER: AtomicU32 = AtomicU32::new(1);

async fn ask(app: &Shared, req: axum::http::request::Builder, body: axum::body::Body) -> (StatusCode, HeaderMap, Value) {
    let n = PEER.fetch_add(1, Ordering::Relaxed);
    let peer: std::net::SocketAddr = format!("10.{}.{}.{}:4000", 1 + n / 62500, (n / 250) % 250, 1 + n % 250).parse().unwrap();
    let req = req.header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36").extension(ConnectInfo(peer)).body(body).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes))))
}

async fn ask_json(app: &Shared, method: Method, path: &str, body: Value, auth: Option<&str>) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = auth {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    ask(app, req, axum::body::Body::from(body.to_string())).await
}

fn expect(what: &str, (status, _, body): &(StatusCode, HeaderMap, Value), want: StatusCode) {
    assert_eq!(*status, want, "{what}: {body}");
}

/// A system with all it takes to make every kind of request: member login, collections a member and a visitor may
/// add to, functions with and without a log line, one that writes the system's own data too, a timer. Published.
fn system() -> Shared {
    let app = pooled_app();
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "t" }));
    let text = json!([{ "name": "text", "title": "Text", "type": "text" }]);
    ok(&app, &b, "create_collection", json!({ "name": "notes", "title": "Notes", "read": "public", "create": "members", "update": "owner", "delete": "owner", "fields": text, "note": "t" }));
    ok(&app, &b, "create_collection", json!({ "name": "msgs", "title": "Messages", "read": "private", "create": "public", "fields": text, "note": "t" }));
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "Posts", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "t" }));
    for (path, content) in [
        ("_fn/one.js", "export default function (req) { return db.create('posts', { title: 'n ' + req.query.n }) }"),
        ("_fn/logged.js", "export default function (req) { console.log('made', req.query.n); return db.create('posts', { title: 'n ' + req.query.n }) }"),
        ("_fn/_jobs/tick.js", "export default function (req) { db.create('posts', { title: 'tick ' + req.timer.due }) }"),
        ("_server/migrations/001-notes.sql", "CREATE TABLE notes(id INTEGER PRIMARY KEY, text TEXT NOT NULL);"),
        ("_server/_fn/both.js", "export default function (req) { sql.run('INSERT INTO notes(text) VALUES (?)', [req.query.n]); return db.create('posts', { title: 'n ' + req.query.n }) }"),
    ] {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    write_routes(&app, "site", &json!([{ "method": "GET", "path": "/api/both", "fn": "both" }]).to_string());
    ok(&app, &b, "set_timer", json!({ "name": "tick", "path": "/_fn/_jobs/tick", "every_minutes": 10, "note": "t" }));
    publish_all(&app);
    app
}

fn png() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(4, 4, image::Rgb([9, 0, 0]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// One request of each kind, `n` its number among those of its kind: name, then what it is.
const KINDS: [&str; 21] = [
    "function run, no log line",
    "function run, a log line",
    "function run, own data too",
    "content API create",
    "content API update",
    "content API delete",
    "form post",
    "member sign-up",
    "member sign-in",
    "member sign-in, known browser",
    "member sign-in, wrong password",
    "member sign-out",
    "member password change",
    "member upload",
    "media upload (API key)",
    "admin sign-in",
    "admin save (update_record)",
    "admin save (create_record)",
    "admin save (web form)",
    "publish",
    "timer run",
];

/// What one kind needs made before it, outside what is counted: a member's session, a record to change.
struct Ready {
    token: String,
    email: String,
    /// What the browser was left when it signed in, to be known by next time.
    device: String,
    note: i64,
    post: i64,
    /// An admin's session (cookie, CSRF token) and what the record's page said of the version it showed.
    admin: (String, String),
    seen: String,
}

/// An editor of their own, not signed in yet: their email.
fn editor_account(app: &Shared) -> String {
    let ledger = app.ledger().conn();
    if ledger.query_row("SELECT count(*) FROM admins", [], |r| r.get::<_, i64>(0)).unwrap() == 0 {
        cms_harness::auth::create_admin(&ledger, "top@test", "builder", Some("secret-pass")).unwrap();
    }
    let email = format!("e{}@test", PEER.fetch_add(1, Ordering::Relaxed));
    cms_harness::auth::create_admin(&ledger, &email, "editor", Some("secret-pass")).unwrap();
    email
}

async fn admin_sign_in(app: &Shared, email: &str) -> HeaderMap {
    let (status, headers, body) = post_form(app, "/admin/login", None, &[("email", email), ("password", "secret-pass")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    headers
}

/// An editor of their own signed in through the admin's login page: `(cookie, CSRF token)`.
async fn admin(app: &Shared) -> (String, String) {
    let email = editor_account(app);
    let headers = admin_sign_in(app, &email).await;
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let mut h = HeaderMap::new();
    h.insert(header::COOKIE, cookie.parse().unwrap());
    let csrf = cms_harness::web::session::from_cookie(&app.ledger().conn(), &h).unwrap().csrf;
    (cookie, csrf)
}

/// The value of the hidden input `name` on a page.
fn hidden(page: &str, name: &str) -> String {
    let at = page.find(&format!("name=\"{name}\" value=\"")).unwrap_or_else(|| panic!("no {name}: {page}")) + name.len() + 15;
    page[at..at + page[at..].find('"').unwrap()].to_string()
}

/// What a system that has served for a while holds, which every request of some kind clears a little of: tries
/// older than an hour, a session past its days, a browser unseen for half a year, a full function log. Without it
/// a fresh system's requests would skip the deletes a busy one makes at almost every request. And the members last
/// came a day ago: an update that writes what is there already writes nothing.
fn aged(app: &Shared) {
    app.conn()
        .execute_batch(
            "INSERT INTO member_attempts(key, at) VALUES ('old', datetime('now', '-2 hours'));
             UPDATE members SET last_login = datetime('now', '-1 day');
             INSERT INTO member_sessions(token_hash, member_id, expires_at) SELECT hex(randomblob(16)), id, datetime('now', '-1 day') FROM members LIMIT 1;
             INSERT INTO known_devices(token_hash, who, at) VALUES (hex(randomblob(16)), 'member:0', datetime('now', '-200 days'));
             INSERT INTO fn_log(path, method, status, ms, logs) SELECT '/_fn/old', 'GET', 200, 1, '[]' FROM (WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 501) SELECT i FROM n) WHERE i > (SELECT count(*) FROM fn_log);",
        )
        .unwrap();
    // The same in the ledger, for the admins.
    app.ledger()
        .conn()
        .execute_batch(
            "INSERT INTO login_attempts(key, at) VALUES ('old', datetime('now', '-1 hour'));
             INSERT INTO admin_sessions(token_hash, admin_id, csrf, expires_at) SELECT hex(randomblob(16)), id, 'x', datetime('now', '-1 day') FROM admins LIMIT 1;
             INSERT INTO known_devices(token_hash, who, at) VALUES (hex(randomblob(16)), 'admin:0', datetime('now', '-200 days'));",
        )
        .unwrap();
}

async fn ready(app: &Shared, kind: &str, n: u32) -> Ready {
    let mut r = Ready { token: String::new(), email: format!("m{n}-{}@example.com", PEER.load(Ordering::Relaxed)), device: String::new(), note: 0, post: 0, admin: Default::default(), seen: String::new() };
    if kind.starts_with("member") && kind != "member sign-up" || kind.starts_with("content API") {
        let got = ask_json(app, Method::POST, "/api/v1/members/signup", json!({ "email": r.email, "password": "long-enough-1" }), None).await;
        expect("sign-up first", &got, StatusCode::OK);
        let got = ask_json(app, Method::POST, "/api/v1/members/login", json!({ "email": r.email, "password": "long-enough-1", "session": "token" }), None).await;
        expect("sign-in first", &got, StatusCode::OK);
        r.token = got.2["token"].as_str().unwrap().to_string();
        r.device = got.2["device"].as_str().unwrap_or_default().to_string();
    }
    if matches!(kind, "content API update" | "content API delete") {
        let got = ask_json(app, Method::POST, "/api/v1/content/notes", json!({ "text": "first" }), Some(&r.token)).await;
        expect("a note first", &got, StatusCode::CREATED);
        r.note = got.2["id"].as_i64().unwrap();
    }
    if matches!(kind, "admin save (update_record)" | "admin save (web form)") {
        r.post = ok(app, &builder(), "create_record", json!({ "collection": "posts", "data": { "title": "first" }, "note": "t" }))["id"].as_i64().unwrap();
    }
    if kind == "admin save (web form)" {
        r.admin = admin(app).await;
        let (status, _, page) = get_with(app, &format!("/admin/r/{}", r.post), Some(&r.admin.0)).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        r.seen = hidden(&page, "seen");
    }
    if kind == "admin sign-in" {
        r.email = editor_account(app);
    }
    if kind == "media upload (API key)" {
        r.token = key(app, &[cms_harness::auth::Scope::Write]);
    }
    if kind == "publish" {
        ok(app, &builder(), "write_site_file", json!({ "path": format!("page-{n}.html"), "content": format!("<h1>{n}</h1>"), "note": "t" }));
    }
    aged(app);
    r
}

/// The request itself: what is counted and timed.
async fn request(app: &Shared, kind: &str, n: u32, r: &Ready) {
    let token = Some(r.token.as_str());
    match kind {
        "function run, no log line" => expect(kind, &ask(app, Request::get(format!("/_fn/one?n={n}")), axum::body::Body::empty()).await, StatusCode::OK),
        "function run, a log line" => expect(kind, &ask(app, Request::get(format!("/_fn/logged?n={n}")), axum::body::Body::empty()).await, StatusCode::OK),
        "function run, own data too" => expect(kind, &ask(app, Request::get(format!("/api/both?n={n}")), axum::body::Body::empty()).await, StatusCode::OK),
        "content API create" => expect(kind, &ask_json(app, Method::POST, "/api/v1/content/notes", json!({ "text": n.to_string() }), token).await, StatusCode::CREATED),
        "content API update" => expect(kind, &ask_json(app, Method::PATCH, &format!("/api/v1/content/notes/{}", r.note), json!({ "text": "changed" }), token).await, StatusCode::OK),
        "content API delete" => expect(kind, &ask_json(app, Method::DELETE, &format!("/api/v1/content/notes/{}", r.note), json!({}), token).await, StatusCode::OK),
        "form post" => {
            let req = Request::post("/msgs/new").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            expect(kind, &ask(app, req, axum::body::Body::from(format!("text=hello+{n}&next=/thanks"))).await, StatusCode::SEE_OTHER);
        }
        "member sign-up" => expect(kind, &ask_json(app, Method::POST, "/api/v1/members/signup", json!({ "email": format!("new{n}-{}@example.com", PEER.load(Ordering::Relaxed)), "password": "long-enough-1" }), None).await, StatusCode::OK),
        "member sign-in" => expect(kind, &ask_json(app, Method::POST, "/api/v1/members/login", json!({ "email": r.email, "password": "long-enough-1", "session": "token" }), None).await, StatusCode::OK),
        "member sign-in, known browser" => expect(kind, &ask_json(app, Method::POST, "/api/v1/members/login", json!({ "email": r.email, "password": "long-enough-1", "session": "token", "device": r.device }), None).await, StatusCode::OK),
        "member sign-in, wrong password" => expect(kind, &ask_json(app, Method::POST, "/api/v1/members/login", json!({ "email": r.email, "password": "wrong-password-1", "session": "token" }), None).await, StatusCode::UNAUTHORIZED),
        "member sign-out" => expect(kind, &ask_json(app, Method::POST, "/api/v1/members/logout", json!({}), token).await, StatusCode::OK),
        "member password change" => expect(kind, &ask_json(app, Method::POST, "/api/v1/members/password", json!({ "password": "long-enough-1", "new_password": "long-enough-2" }), token).await, StatusCode::OK),
        "member upload" => {
            let mut body = b"--XB\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\n\r\n".to_vec();
            body.extend(png());
            body.extend(b"\r\n--XB--\r\n");
            let req = Request::post("/api/v1/members/upload").header(header::CONTENT_TYPE, "multipart/form-data; boundary=XB").header(header::AUTHORIZATION, format!("Bearer {}", r.token));
            expect(kind, &ask(app, req, axum::body::Body::from(body)).await, StatusCode::OK);
        }
        "media upload (API key)" => {
            let mut body = b"--XB\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\n\r\n".to_vec();
            body.extend(png());
            body.extend(b"\r\n--XB--\r\n");
            let req = Request::post("/api/v1/media").header(header::CONTENT_TYPE, "multipart/form-data; boundary=XB").header(header::AUTHORIZATION, format!("Bearer {}", r.token));
            expect(kind, &ask(app, req, axum::body::Body::from(body)).await, StatusCode::OK);
        }
        "admin sign-in" => {
            admin_sign_in(app, &r.email).await;
        }
        "admin save (update_record)" => {
            ok(app, &editor(), "update_record", json!({ "id": r.post, "data": { "title": format!("changed {n}") }, "note": "t" }));
        }
        "admin save (create_record)" => {
            ok(app, &editor(), "create_record", json!({ "collection": "posts", "data": { "title": format!("made {n}") }, "note": "t" }));
        }
        "admin save (web form)" => {
            let (status, _, body) = post_form(app, &format!("/admin/r/{}", r.post), Some(&r.admin), &[("seen", &r.seen), ("note", "t"), ("title", &format!("web {n}"))]).await;
            assert_eq!(status, StatusCode::SEE_OTHER, "{kind}: {body}");
        }
        "publish" => {
            publish_all(app);
        }
        "timer run" => {
            // Its first look only marks when it is due; every look after, ten minutes on, runs it.
            let a = app.clone();
            let ran = tokio::task::spawn_blocking(move || cms_harness::timers::run_due(&a, T0 + 600 * i64::from(n + 1))).await.unwrap();
            assert_eq!(ran, 1, "{kind}");
        }
        _ => unreachable!("{kind}"),
    }
}

/// 2027-01-15 08:00:00 UTC.
const T0: i64 = 1_800_000_000;

/// What one kind cost: commits a request to each file (the first request's), and the median time of a request.
struct Cost {
    commits: [Option<u64>; 3],
    median_ms: f64,
}

async fn measure(app: &Shared, files: &Files, kind: &str, times: u32) -> Cost {
    if kind == "timer run" {
        let a = app.clone();
        tokio::task::spawn_blocking(move || cms_harness::timers::run_due(&a, T0)).await.unwrap();
    }
    let mut took = vec![];
    let mut commits = [None; 3];
    for n in 0..times {
        let r = ready(app, kind, n).await;
        let _ = std::fs::File::open(format!("/hc-mark/{}", kind.replace(' ', "_")));
        let (before, started) = (files.now(), Instant::now());
        request(app, kind, n, &r).await;
        took.push(started.elapsed().as_secs_f64() * 1e3);
        let _ = std::fs::File::open("/hc-mark/between");
        if n == 0 {
            commits = files.since(&before);
        }
    }
    took.sort_by(f64::total_cmp);
    Cost { commits, median_ms: took[took.len() / 2] }
}

/// The commits to each file one request of `kind` makes, on a system made for it.
async fn commits_of(kind: &str) -> [u64; 3] {
    let app = system();
    let files = Files::of(&app);
    measure(&app, &files, kind, 1).await.commits.map(|c| c.expect("the log began again in between"))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a table, run by hand"]
async fn what_each_kind_of_request_commits() {
    let times = std::env::var("HC_COUNT_TIMES").ok().and_then(|s| s.parse().ok()).unwrap_or(1u32).max(1);
    let app = system();
    let files = Files::of(&app);
    println!();
    println!("{} {}; {} request(s) of each kind, timed; commits are the first one's", std::env::consts::OS, std::env::consts::ARCH, times);
    println!("{:<30} {:>8} {:>10} {:>7} {:>10}", "kind", NAMES[0], NAMES[1], NAMES[2], "median ms");
    for kind in KINDS {
        let cost = measure(&app, &files, kind, times).await;
        let c = cost.commits.map(|c| c.map_or("?".to_string(), |c| c.to_string()));
        println!("{kind:<30} {:>8} {:>10} {:>7} {:>10.2}", c[0], c[1], c[2], cost.median_ms);
    }
    let _ = std::fs::File::open("/hc-mark/end");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_commits_are_counted_where_they_are_written() {
    // A function that creates a record writes `data.db` once, and nothing else: the count is right.
    assert_eq!(commits_of("function run, no log line").await, [1, 0, 0]);
}
