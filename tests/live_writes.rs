//! A live record changed or removed from the site, by a member through the content API or by a function: both go
//! one way, with the same checks and the same effect on what the admin has waiting.

mod common;

use axum::http::{header, Method, Request, StatusCode};
use common::*;
use cms_harness::Shared;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &Shared, method: Method, path: &str, body: Option<Value>, cookie: Option<&str>) -> (StatusCode, Value) {
    let mut r = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    let body = body.map_or_else(axum::body::Body::empty, |b| axum::body::Body::from(b.to_string()));
    let resp = cms_harness::api::router(app.clone()).oneshot(r.body(body).unwrap()).await.unwrap();
    let s = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or_else(|_| json!(String::from_utf8_lossy(&b))))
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

/// Public `notes` members add to and change or remove their own, two functions that change and remove any note,
/// all published; a member's note.
async fn setup(app: &Shared) -> (String, i64) {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(app, &builder(), "create_collection", json!({"name": "notes", "title": "留言", "read": "public", "create": "members",
        "update": "owner", "delete": "owner", "note": "x",
        "fields": [{"name": "text", "title": "内容", "type": "text", "required": true}, {"name": "stars", "title": "评分", "type": "number"}]}));
    for (path, js) in [
        ("_fn/edit.js", "export default function (req) { db.update('notes', req.body.id, req.body.data); return { ok: true }; }"),
        ("_fn/drop.js", "export default function (req) { db.delete('notes', req.body.id); return { ok: true }; }"),
    ] {
        ok(app, &builder(), "write_site_file", json!({"path": path, "content": js, "note": "写函数"}));
    }
    publish_all(app);
    let a = member(app, "a@example.com").await;
    let (s, v) = send(app, Method::POST, "/api/v1/content/notes", Some(json!({"text": "第一版", "stars": 3})), Some(&a)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    (a, v["id"].as_i64().unwrap())
}

fn draft(app: &Shared, id: i64) -> Value {
    ok(app, &reader(), "get_record", json!({"id": id}))["data"].clone()
}

fn live(app: &Shared, id: i64) -> Option<String> {
    app.conn().query_row("SELECT published FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn a_change_from_the_site_leaves_the_field_the_admin_has_waiting_and_follows_in_the_rest() {
    for by_function in [false, true] {
        let app = app();
        let (a, id) = setup(&app).await;
        ok(&app, &builder(), "update_record", json!({"id": id, "data": {"stars": 4}, "note": "后台改评分"}));
        let change = json!({"text": "改过了", "stars": 5});
        let (s, v) = match by_function {
            false => send(&app, Method::PATCH, &format!("/api/v1/content/notes/{id}"), Some(change), Some(&a)).await,
            true => send(&app, Method::POST, "/_fn/edit", Some(json!({"id": id, "data": change})), None).await,
        };
        assert_eq!(s, StatusCode::OK, "{v}");
        let d = draft(&app, id);
        assert_eq!((d["text"].as_str(), d["stars"].as_i64()), (Some("改过了"), Some(4)), "function: {by_function}: the draft's own field stays the admin's");
    }
}

#[tokio::test]
async fn a_record_removed_from_the_site_does_not_come_back_with_the_admins_draft() {
    for by_function in [false, true] {
        let app = app();
        let (a, id) = setup(&app).await;
        ok(&app, &builder(), "update_record", json!({"id": id, "data": {"stars": 4}, "note": "后台改评分"}));
        let (s, v) = match by_function {
            false => send(&app, Method::DELETE, &format!("/api/v1/content/notes/{id}"), None, Some(&a)).await,
            true => send(&app, Method::POST, "/_fn/drop", Some(json!({"id": id})), None).await,
        };
        assert_eq!(s, StatusCode::OK, "{v}");
        ok(&app, &builder(), "create_record", json!({"collection": "notes", "data": {"text": "后台写的"}, "note": "x"}));
        publish_all(&app);
        assert_eq!(live(&app, id), None, "function: {by_function}: publishing does not bring it back");
    }
}

#[tokio::test]
async fn a_record_a_live_page_links_to_is_not_removed_from_the_site() {
    for by_function in [false, true] {
        let app = app();
        let (a, id) = setup(&app).await;
        ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": format!("<a href=\"/_r/{id}\">那条留言</a>"), "note": "x"}));
        publish_all(&app);
        let (s, v) = match by_function {
            false => send(&app, Method::DELETE, &format!("/api/v1/content/notes/{id}"), None, Some(&a)).await,
            true => send(&app, Method::POST, "/_fn/drop", Some(json!({"id": id})), None).await,
        };
        assert!(s.is_client_error() || s.is_server_error(), "function: {by_function}: {s} {v}");
        // A function's visitor gets no reasons; its builder reads them in the log.
        let why = if by_function { ok(&app, &builder(), "function_log", json!({})).to_string() } else { v.to_string() };
        assert!(why.contains("链接"), "function: {by_function}: says why: {why}");
        assert!(live(&app, id).is_some());
    }
}

#[tokio::test]
async fn a_function_adds_no_second_record_to_a_single_collection() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "about", "title": "关于", "read": "public", "single": true, "note": "x",
        "fields": [{"name": "text", "title": "内容", "type": "text"}]}));
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/add.js", "note": "x",
        "content": "export default function (req) { return { id: db.create('about', { text: req.body.text }) }; }"}));
    publish_all(&app);
    assert_eq!(send(&app, Method::POST, "/_fn/add", Some(json!({"text": "第一条"})), None).await.0, StatusCode::OK, "the one record it holds");
    let (s, v) = send(&app, Method::POST, "/_fn/add", Some(json!({"text": "第二条"})), None).await;
    assert!(!s.is_success(), "{s} {v}");
    let n: i64 = app.conn().query_row("SELECT count(*) FROM records WHERE collection = 'about'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
}
