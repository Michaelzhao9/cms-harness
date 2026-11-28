//! What a function could not do: write many records in one data call, and read or set a member's attributes.

mod common;

use axum::http::{header, Request, StatusCode};
use common::*;
use cms_harness::Shared;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写函数"}));
}

async fn post_fn(app: &Shared, path: &str, body: Value) -> (StatusCode, Value) {
    let r = Request::post(path).header(header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(body.to_string())).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(r).await.unwrap();
    let s = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or_else(|_| json!(String::from_utf8_lossy(&b))))
}

fn notes(app: &Shared) {
    ok(app, &builder(), "create_collection", json!({"name": "notes", "title": "留言", "read": "public", "note": "x",
        "fields": [{"name": "text", "title": "内容", "type": "text", "required": true, "unique": true}]}));
    publish_all(app);
}

fn live(app: &Shared) -> i64 {
    ok(app, &reader(), "query_records", json!({"collection": "notes", "status": ["published"], "limit": 1}))["total"].as_i64().unwrap()
}

#[tokio::test]
async fn one_data_call_writes_many_records_or_none_of_them() {
    let app = app();
    notes(&app);
    // 300 records: more than the 200 data calls one run may make.
    file(&app, "_fn/fill.js", "export default (req) => ({ ids: db.create('notes', Array.from({ length: req.body.n }, (_, i) => ({ text: req.body.tag + i }))) })");
    // The third is refused (no text): the two before it are not kept, and the run carries on.
    file(&app, "_fn/bad.js", "export default () => { let said = ''; try { db.create('notes', [{ text: 'x1' }, { text: 'x2' }, {}]) } catch (e) { said = e.message } return { said, after: db.create('notes', { text: 'after' }) } }");
    file(&app, "_fn/twice.js", "export default () => db.create('notes', [{ text: 'same' }, { text: 'same' }])");
    file(&app, "_fn/huge.js", "export default () => db.create('notes', Array.from({ length: 501 }, (_, i) => ({ text: 'h' + i })))");
    publish_all(&app);

    // More records than the data calls a run may make, on SQLite. On Postgres each record is a few round trips
    // (about 2 ms each in Docker on a laptop), and 300 would not fit in the run's half second.
    let n = if app.conn().engine() == cms_harness::db::Engine::Postgres { 120 } else { 300 };
    let (s, b) = post_fn(&app, "/_fn/fill", json!({"n": n, "tag": "a"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let ids = b["ids"].as_array().unwrap();
    assert_eq!((ids.len() as i64, live(&app)), (n, n));
    assert!(ids.windows(2).all(|w| w[0].as_i64() < w[1].as_i64()), "the ids come back in the order given");

    let (s, b) = post_fn(&app, "/_fn/bad", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(b["said"].as_str().unwrap().contains("第 3 条"), "the error names the record: {b}");
    assert_eq!(live(&app), n + 1, "only the record written after the refused batch is kept");

    // Unique among themselves too, as among what is already there.
    assert_eq!(post_fn(&app, "/_fn/twice", json!({})).await.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(post_fn(&app, "/_fn/huge", json!({})).await.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(live(&app), n + 1);
}

async fn signup(app: &Shared, email: &str) -> String {
    let r = Request::post("/api/v1/members/signup").header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(json!({"email": email, "password": "long-enough-1"}).to_string())).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(r).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string()
}

fn kind_of(app: &Shared) -> Value {
    ok(app, &reader(), "list_members", json!({}))["items"][0]["data"]["kind"].clone()
}

#[tokio::test]
async fn a_function_reads_a_member_and_sets_their_attributes() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    file(&app, "_fn/appoint.js", "export default (req) => { const before = members.get(req.body.id); const after = members.set(req.body.id, req.body.data); return { before, after, nobody: members.get(999) } }");
    file(&app, "_fn/undone.js", "export default (req) => { members.set(1, { kind: 'admin' }); return reply(403, { error: '不行' }) }");
    publish_all(&app);
    signup(&app, "t@example.com").await;

    let (s, b) = post_fn(&app, "/_fn/appoint", json!({"id": 1, "data": {"kind": "teacher"}})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["before"], json!({"id": 1, "email": "t@example.com", "name": ""}));
    assert_eq!(b["after"], json!({"id": 1, "email": "t@example.com", "name": "", "kind": "teacher"}));
    assert_eq!(b["nobody"], Value::Null);
    assert_eq!(kind_of(&app), "teacher");

    // The same checks as the admin's `set_member_data`: who a member is cannot be an attribute.
    assert_eq!(post_fn(&app, "/_fn/appoint", json!({"id": 1, "data": {"email": "x@example.com"}})).await.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(post_fn(&app, "/_fn/appoint", json!({"id": 999, "data": {"kind": "teacher"}})).await.0, StatusCode::INTERNAL_SERVER_ERROR);
    // Part of the run like any write: a run that does not count sets nothing, and neither does a trial run.
    assert_eq!(post_fn(&app, "/_fn/undone", json!({})).await.0, StatusCode::FORBIDDEN);
    let tried = ok(&app, &reader(), "run_function", json!({"path": "/_fn/appoint", "method": "POST", "body": {"id": 1, "data": {"kind": "head"}}}));
    assert_eq!(tried["body"]["after"]["kind"], "head", "{tried}");
    assert_eq!(kind_of(&app), "teacher");
}
