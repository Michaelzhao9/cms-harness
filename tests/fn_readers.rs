//! A function that only reads runs on a reader, beside the others; one that writes takes its turn at the writer.
//! Which is which is learnt from its runs, and a run moved to the writer has written nothing before it moved.

mod common;

use axum::http::{header, Method, Request, StatusCode};
use common::*;
use cms_harness::Shared;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tower::ServiceExt;

async fn call(app: &Shared, method: Method, path: &str) -> (StatusCode, Value) {
    let r = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json").body(axum::body::Body::from("{}")).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(r).await.unwrap();
    let s = resp.status();
    (s, serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
}

fn setup(app: &Shared) {
    ok(app, &builder(), "create_collection", json!({"name": "notes", "title": "留言", "read": "public", "note": "x",
        "fields": [{"name": "text", "title": "内容", "type": "text"}]}));
    for (path, js) in [
        ("_fn/count.js", "export default function () { return { n: db.query('notes', { limit: 1 }).total }; }"),
        ("_fn/add.js", "export default function () { const before = db.query('notes', { limit: 1 }).total; db.create('notes', { text: 'x' }); return { before }; }"),
        ("_fn/tell.js", "export default function () { notify('有新留言'); return { ok: true }; }"),
    ] {
        ok(app, &builder(), "write_site_file", json!({"path": path, "content": js, "note": "x"}));
    }
    publish_all(app);
}

fn notes(app: &Shared) -> i64 {
    app.conn().query_row("SELECT count(*) FROM records WHERE collection = 'notes' AND published IS NOT NULL", [], |r| r.get(0)).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_function_that_only_reads_does_not_wait_for_the_writer() {
    let app = pooled_app();
    setup(&app);
    // Someone holds the writer (a long publish, another server's run).
    let (a, (held, hold)) = (app.clone(), std::sync::mpsc::channel::<()>());
    let holder = std::thread::spawn(move || {
        let _w = a.conn();
        held.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(800));
    });
    hold.recv().unwrap();
    let started = Instant::now();
    let (s, v) = call(&app, Method::GET, "/_fn/count").await;
    let took = started.elapsed();
    holder.join().unwrap();
    assert_eq!((s, v["n"].as_i64()), (StatusCode::OK, Some(0)), "{v}");
    assert!(took < Duration::from_millis(500), "it ran beside the writer, not after it: {took:?}");
}

#[tokio::test]
async fn a_function_that_writes_writes_once_and_then_goes_straight_to_the_writer() {
    let app = pooled_app();
    setup(&app);
    let (s, v) = call(&app, Method::POST, "/_fn/add").await;
    assert_eq!((s, v["before"].as_i64()), (StatusCode::OK, Some(0)), "{v}");
    assert_eq!(notes(&app), 1, "moved to the writer, it wrote once");
    assert!(app.fn_writes.lock().unwrap().contains("/_fn/add"));
    call(&app, Method::POST, "/_fn/add").await;
    assert_eq!(notes(&app), 2);
    // Telling someone is a change too: told once.
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "x"}));
    let hook = cms_harness::hooks::add(&app.conn(), "https://example.com/hook", "", &["notify".to_string()]).unwrap();
    assert_eq!(call(&app, Method::POST, "/_fn/tell").await.0, StatusCode::OK);
    let told: i64 = app.conn().query_row("SELECT count(*) FROM hook_outbox WHERE hook_id = ?1", [hook], |r| r.get(0)).unwrap();
    assert_eq!(told, 1);
}
