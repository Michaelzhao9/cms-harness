//! The change feed: a client that has read a collection follows what changes in it from the list's `cursor`,
//! pulled (`/changes?after=N`) or streamed, and is told only what the collection's read rule lets it see.

mod common;

use axum::http::{header, Method, Request, StatusCode};
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &Shared, method: Method, path: &str, body: Option<Value>, cookie: Option<&str>) -> (StatusCode, Value) {
    let mut r = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c).header(header::ORIGIN, "http://127.0.0.1:4200");
    }
    let body = body.map_or_else(axum::body::Body::empty, |b| axum::body::Body::from(b.to_string()));
    let resp = cms_harness::api::router(app.clone()).oneshot(r.body(body).unwrap()).await.unwrap();
    let s = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

/// A signed-up member: their cookie and id.
async fn member(app: &Shared, email: &str) -> (String, i64) {
    let resp = cms_harness::api::router(app.clone())
        .oneshot(Request::post("/api/v1/members/signup").header(header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(json!({"email": email, "password": "long-enough-1"}).to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = resp.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let me = send(app, Method::GET, "/api/v1/members/me", None, Some(&cookie)).await.1;
    (cookie, me["member"]["id"].as_i64().unwrap())
}

/// A collection members write to, read as `read` says.
fn notes(app: &Shared, read: &str) {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(app, &builder(), "create_collection", json!({"name": "notes", "title": "便签", "note": "x", "read": read,
        "create": "members", "update": "owner", "delete": "owner",
        "fields": [{"name": "text", "title": "内容", "type": "text"}, {"name": "to", "title": "给谁", "type": "number"}]}));
    publish_all(app);
}

async fn changes(app: &Shared, after: i64, cookie: Option<&str>) -> Value {
    let (s, v) = send(app, Method::GET, &format!("/api/v1/content/notes/changes?after={after}"), None, cookie).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

fn texts(v: &Value) -> Vec<&str> {
    v["items"].as_array().unwrap().iter().map(|i| i["text"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_client_follows_a_list_from_its_cursor() {
    let app = app();
    notes(&app, "public");
    let (me, _) = member(&app, "m@example.com").await;
    let (_, list) = send(&app, Method::GET, "/api/v1/content/notes", None, None).await;
    let cursor = list["cursor"].as_i64().expect("a list says where its changes start");

    let (_, a) = send(&app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "a"})), Some(&me)).await;
    let (_, b) = send(&app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "b"})), Some(&me)).await;
    let a = a["id"].as_i64().unwrap();
    send(&app, Method::PATCH, &format!("/api/v1/content/notes/{a}"), Some(json!({"text": "a2"})), Some(&me)).await;

    let got = changes(&app, cursor, None).await;
    assert_eq!(texts(&got), ["b", "a2"], "each record once, as it is now, in the order of its last change: {got}");
    assert!(got["items"][0]["_version"].is_i64(), "{got}");
    assert_eq!(got["removed"], json!([]));
    let next = got["cursor"].as_i64().unwrap();
    assert!(next > cursor);
    assert_eq!(changes(&app, next, None).await["items"], json!([]), "nothing twice");

    send(&app, Method::DELETE, &format!("/api/v1/content/notes/{}", b["id"]), None, Some(&me)).await;
    let gone = changes(&app, next, None).await;
    assert_eq!((gone["items"].clone(), gone["removed"].clone()), (json!([]), json!([b["id"]])), "{gone}");
}

#[tokio::test]
async fn drafts_are_not_changes_until_published() {
    let app = app();
    notes(&app, "public");
    let start = changes(&app, 0, None).await["cursor"].as_i64().unwrap();
    let id = ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"text": "draft"}, "note": "x"}))["id"].as_i64().unwrap();
    assert_eq!(changes(&app, start, None).await["items"], json!([]));
    publish_all(&app);
    let live = changes(&app, start, None).await;
    assert_eq!(texts(&live), ["draft"]);
    assert_eq!(live["items"][0]["id"], id);
}

#[tokio::test]
async fn without_after_it_starts_from_now_and_a_bad_one_is_refused() {
    let app = app();
    notes(&app, "public");
    let (me, _) = member(&app, "m@example.com").await;
    send(&app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "old"})), Some(&me)).await;
    let (s, now) = send(&app, Method::GET, "/api/v1/content/notes/changes", None, None).await;
    assert_eq!((s, now["items"].clone()), (StatusCode::OK, json!([])));
    send(&app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "new"})), Some(&me)).await;
    assert_eq!(texts(&changes(&app, now["cursor"].as_i64().unwrap(), None).await), ["new"]);
    assert_eq!(send(&app, Method::GET, "/api/v1/content/notes/changes?after=x", None, None).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn each_member_follows_only_their_own() {
    let app = app();
    notes(&app, "owner");
    let ((a, _), (b, _)) = (member(&app, "a@example.com").await, member(&app, "b@example.com").await);
    send(&app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "of a"})), Some(&a)).await;
    let (_, theirs) = send(&app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "of b"})), Some(&b)).await;
    send(&app, Method::DELETE, &format!("/api/v1/content/notes/{}", theirs["id"]), None, Some(&b)).await;
    let seen = changes(&app, 0, Some(&a)).await;
    assert_eq!((texts(&seen), seen["removed"].clone()), (vec!["of a"], json!([])), "nothing of b's, not even that it went: {seen}");
    assert_eq!(changes(&app, 0, Some(&b)).await["removed"], json!([theirs["id"]]));
    assert_eq!(send(&app, Method::GET, "/api/v1/content/notes/changes?after=0", None, None).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_read_rule_decides_what_is_told() {
    let app = app();
    notes(&app, "record.to == member.id");
    let ((a, a_id), (b, _)) = (member(&app, "a@example.com").await, member(&app, "b@example.com").await);
    send(&app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "for a", "to": a_id})), Some(&b)).await;
    send(&app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "for nobody", "to": 0})), Some(&b)).await;
    let seen = changes(&app, 0, Some(&a)).await;
    assert_eq!(texts(&seen), ["for a"]);
    assert!(seen["removed"].is_null(), "who sees by a rule is not told what went out of reach: {seen}");
    let all = send(&app, Method::GET, "/api/v1/content/notes/changes?after=0", None, None).await.1;
    assert_eq!(all["items"], json!([]), "a visitor is no one the rule names: {all}");
}

#[tokio::test]
async fn a_function_writes_a_note_to_one_member() {
    let app = app();
    notes(&app, "owner");
    let ((a, a_id), (b, _)) = (member(&app, "a@example.com").await, member(&app, "b@example.com").await);
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/tell.js", "note": "x", "content":
        "export default (req) => ({ id: db.create('notes', { text: req.body.text }, { owner: req.body.to }) })"}));
    publish_all(&app);
    let run = |body: Value| {
        let conn = app.conn();
        let (name, source) = cms_harness::func::find(&conn, cms_harness::site::Mode::Live, "/_fn/tell", false).unwrap();
        let call = cms_harness::func::Call { method: "POST".into(), path: "/_fn/tell".into(), body, ..Default::default() };
        cms_harness::func::run(&conn, &app.data_dir.join("uploads"), &name, &source, &call, false)
    };
    let done = run(json!({"text": "你的作业批改好了", "to": a_id}));
    assert_eq!(done.status, 200, "{:?}", done.error);
    assert_eq!(texts(&changes(&app, 0, Some(&a)).await), ["你的作业批改好了"]);
    assert_eq!(changes(&app, 0, Some(&b)).await["items"], json!([]));
    let nobody = run(json!({"text": "x", "to": 999999}));
    assert!(nobody.error.as_deref().is_some_and(|e| e.contains("999999")), "{:?}", nobody.error);
}

#[tokio::test]
async fn a_cursor_from_before_what_is_kept_must_read_again() {
    let app = app();
    notes(&app, "public");
    let (me, _) = member(&app, "m@example.com").await;
    send(&app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "long ago"})), Some(&me)).await;
    {
        let conn = app.conn();
        conn.execute("UPDATE record_feed SET at = datetime('now', '-8 days')", []).unwrap();
        cms_harness::feed::prune(&conn).unwrap();
    }
    let (s, v) = send(&app, Method::GET, "/api/v1/content/notes/changes?after=0", None, None).await;
    assert_eq!(s, StatusCode::GONE, "{v}");
    assert!(v["error"].as_str().unwrap().contains("cursor"), "it says how to go on: {v}");
    let fresh = send(&app, Method::GET, "/api/v1/content/notes", None, None).await.1["cursor"].as_i64().unwrap();
    assert_eq!(changes(&app, fresh, None).await["items"], json!([]));
}

/// The next event of a stream, within a few seconds.
async fn event(body: &mut axum::body::Body) -> String {
    let mut text = String::new();
    while !text.contains("\n\n") {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), body.frame()).await.expect("an event in time").unwrap().unwrap();
        if let Ok(data) = frame.into_data() {
            text.push_str(&String::from_utf8_lossy(&data));
        }
    }
    text
}

#[tokio::test]
async fn a_stream_sends_each_change_as_it_comes_and_ends_when_access_goes() {
    let app = app();
    notes(&app, "members");
    let (me, _) = member(&app, "m@example.com").await;
    let resp = cms_harness::api::router(app.clone())
        .oneshot(Request::get("/api/v1/content/notes/changes/stream").header(header::COOKIE, &me).body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/event-stream"));
    let mut body = resp.into_body();
    let first = event(&mut body).await;
    assert!(first.contains("\"cursor\""), "the first event says where it starts: {first}");

    send(&app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "live"})), Some(&me)).await;
    let next = event(&mut body).await;
    assert!(next.contains("live") && next.contains("id: "), "{next}");

    send(&app, Method::POST, "/api/v1/members/logout", Some(json!({})), Some(&me)).await;
    let last = event(&mut body).await;
    assert!(last.contains("event: error"), "{last}");
}

#[tokio::test]
async fn a_member_who_may_not_read_gets_no_stream() {
    let app = app();
    notes(&app, "private");
    let (me, _) = member(&app, "m@example.com").await;
    let resp = cms_harness::api::router(app.clone())
        .oneshot(Request::get("/api/v1/content/notes/changes/stream").header(header::COOKIE, &me).body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

/// Postgres: two writers, the one that began first committing last. A client that read in between must still get
/// both, so a change is numbered as it becomes visible, not as it is written. (Today the page cache's counter
/// keeps two writers of live records from overlapping at all; it is switched off here, so the feed is shown to
/// keep its order by itself.)
#[test]
fn on_postgres_a_change_committed_late_is_not_skipped() {
    let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") else { return };
    let conn = cms_harness::store::setup(cms_harness::db::Connection::open_scratch(&url).unwrap()).unwrap();
    conn.execute_batch("ALTER TABLE records DISABLE TRIGGER epochs_records").unwrap();
    let schema: String = conn.query_row("SELECT current_schema()", [], |r| r.get(0)).unwrap();
    let open = || {
        let mut c = postgres::Client::connect(&url, postgres::NoTls).unwrap();
        c.batch_execute(&format!("SET search_path = {schema}")).unwrap();
        c
    };
    let (mut early, mut late) = (open(), open());
    let insert = "INSERT INTO records(collection, published) VALUES ('notes', '{}') RETURNING id";
    early.batch_execute("BEGIN").unwrap();
    let first: i64 = early.query_one(insert, &[]).unwrap().get(0);
    late.batch_execute("BEGIN").unwrap();
    let second: i64 = late.query_one(insert, &[]).unwrap().get(0);
    late.batch_execute("COMMIT").unwrap();

    let seen = cms_harness::feed::changed(&conn, "notes", 0, None, 100).unwrap();
    assert_eq!(seen.records, [(second, false)]);
    early.batch_execute("COMMIT").unwrap();
    let later = cms_harness::feed::changed(&conn, "notes", seen.cursor, None, 100).unwrap();
    assert_eq!(later.records, [(first, false)], "the change that became visible after the read comes after its cursor");
}

#[tokio::test]
async fn one_client_cannot_hold_every_stream() {
    let app = app();
    notes(&app, "public");
    // From an address of its own: the count is kept for the whole process, and the other tests here open streams
    // of theirs at the same moment.
    let open = || {
        let mut req = Request::get("/api/v1/content/notes/changes/stream").body(axum::body::Body::empty()).unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([203, 0, 113, 77], 4000))));
        cms_harness::api::router(app.clone()).oneshot(req)
    };
    let mut held = vec![];
    for _ in 0..64 {
        let resp = open().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        held.push(resp);
    }
    let over = open().await.unwrap();
    assert_eq!(over.status(), StatusCode::TOO_MANY_REQUESTS, "the sixty-fifth from one address");
    assert!(over.headers().contains_key(header::RETRY_AFTER));
    // One it closes is one it may open again.
    held.pop();
    tokio::task::yield_now().await;
    assert_eq!(open().await.unwrap().status(), StatusCode::OK);
}
