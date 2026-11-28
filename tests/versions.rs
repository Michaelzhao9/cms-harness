//! Every record has a version that goes up with each change of its live copy, however it was changed, and the time
//! of that change. A writer may say which version it read: if the record changed since, the write is refused instead
//! of overwriting what someone else wrote.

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

async fn member(app: &Shared, email: &str) -> String {
    let resp = cms_harness::api::router(app.clone())
        .oneshot(Request::post("/api/v1/members/signup").header(header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(json!({"email": email, "password": "long-enough-1"}).to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string()
}

/// A live note anyone logged in may change: its id.
async fn note(app: &Shared) -> i64 {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(app, &builder(), "create_collection", json!({"name": "notes", "title": "便签", "note": "x", "read": "public", "update": "members",
        "fields": [{"name": "text", "title": "内容", "type": "text"}]}));
    let id = ok(app, &builder(), "create_record", json!({"collection": "notes", "data": {"text": "a"}, "note": "x"}))["id"].as_i64().unwrap();
    publish_all(app);
    id
}

async fn read(app: &Shared, id: i64) -> Value {
    let (s, v) = send(app, Method::GET, &format!("/api/v1/content/notes/{id}"), None, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

#[tokio::test]
async fn a_record_says_its_version_and_when_it_last_changed() {
    let app = app();
    let id = note(&app).await;
    let first = read(&app, id).await;
    let v1 = first["_version"].as_i64().expect("a version");
    assert!(first["_updated_at"].as_str().is_some_and(|t| t.len() >= 19), "{first}");
    let listed = send(&app, Method::GET, "/api/v1/content/notes", None, None).await.1;
    assert_eq!(listed["items"][0]["_version"], v1, "lists say it too");

    let me = member(&app, "m@example.com").await;
    assert_eq!(send(&app, Method::PATCH, &format!("/api/v1/content/notes/{id}"), Some(json!({"text": "b"})), Some(&me)).await.0, StatusCode::OK);
    let v2 = read(&app, id).await["_version"].as_i64().unwrap();
    assert!(v2 > v1, "a visitor's change raises it");

    ok(&app, &builder(), "update_record", json!({"id": id, "data": {"text": "c"}, "note": "x"}));
    assert_eq!(read(&app, id).await["_version"], v2, "a draft is not the live copy");
    publish_all(&app);
    assert!(read(&app, id).await["_version"].as_i64().unwrap() > v2, "publishing raises it");
}

#[tokio::test]
async fn a_change_made_on_an_old_version_is_refused() {
    let app = app();
    let id = note(&app).await;
    let me = member(&app, "m@example.com").await;
    let seen = read(&app, id).await["_version"].as_i64().unwrap();
    let (s, v) = send(&app, Method::PATCH, &format!("/api/v1/content/notes/{id}"), Some(json!({"text": "mine", "_version": seen})), Some(&me)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // Someone else read the same version and writes after: refused, and what the first wrote stays.
    let (s, v) = send(&app, Method::PATCH, &format!("/api/v1/content/notes/{id}"), Some(json!({"text": "theirs", "_version": seen})), Some(&me)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(v["error"].as_str().unwrap().contains("改过"), "{v}");
    assert_eq!(read(&app, id).await["text"], "mine");
    // Saying no version is the old way: the last write wins.
    assert_eq!(send(&app, Method::PATCH, &format!("/api/v1/content/notes/{id}"), Some(json!({"text": "last"})), Some(&me)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn of_writers_who_read_the_same_version_exactly_one_wins() {
    let app = app();
    let id = note(&app).await;
    let me = member(&app, "m@example.com").await;
    let seen = read(&app, id).await["_version"].as_i64().unwrap();
    let mut tasks = vec![];
    for i in 0..10 {
        let (a, c) = (app.clone(), me.clone());
        tasks.push(tokio::spawn(async move {
            send(&a, Method::PATCH, &format!("/api/v1/content/notes/{id}"), Some(json!({"text": format!("w{i}"), "_version": seen})), Some(&c)).await.0
        }));
    }
    let mut won = 0;
    for t in tasks {
        match t.await.unwrap() {
            StatusCode::OK => won += 1,
            StatusCode::CONFLICT => {}
            other => panic!("{other}"),
        }
    }
    assert_eq!(won, 1);
}

#[test]
fn a_function_reads_the_version_and_may_write_on_it() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "notes", "title": "便签", "note": "x",
        "fields": [{"name": "text", "title": "内容", "type": "text"}]}));
    let id = ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"text": "a"}, "note": "x"}))["id"].as_i64().unwrap();
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/edit.js", "note": "x", "content":
        "export default (req) => { const r = db.get('notes', req.body.id); const listed = db.query('notes', {}).items[0]; \
         db.update('notes', r.id, { text: req.body.text }, { version: req.body.version ?? r._version }); \
         return { read: r._version, listed: listed._version, at: r._updated_at } }"}));
    publish_all(&app);
    let run = |body: Value| {
        let conn = app.conn();
        let (name, source) = cms_harness::func::find(&conn, cms_harness::site::Mode::Live, "/_fn/edit", false).unwrap();
        let call = cms_harness::func::Call { method: "POST".into(), path: "/_fn/edit".into(), body, ..Default::default() };
        cms_harness::func::run(&conn, &app.data_dir.join("uploads"), &name, &source, &call, false)
    };
    let done = run(json!({"id": id, "text": "b"}));
    assert_eq!(done.status, 200, "{:?}", done.error);
    let seen = done.body["read"].as_i64().unwrap();
    assert_eq!(done.body["listed"], seen);
    assert!(done.body["at"].as_str().is_some());
    // The version it read is old now.
    let stale = run(json!({"id": id, "text": "c", "version": seen}));
    assert!(stale.error.as_deref().is_some_and(|e| e.contains("改过")), "{:?}", stale.error);
}
