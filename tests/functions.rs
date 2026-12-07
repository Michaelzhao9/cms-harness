//! Server functions: the back end the harness writes. A site file under `_fn/` is a script the server runs when
//! its address is asked for: sandboxed, inside one transaction, a draft until published like everything else.

mod common;

use axum::http::{header, Method, Request, StatusCode};
use common::*;
use cms_harness::Shared;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写函数"}));
}

async fn call(app: &Shared, method: Method, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (StatusCode, Value) {
    let mut r = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        r = r.header(*k, *v);
    }
    let body = match body {
        Some(b) => {
            r = r.header(header::CONTENT_TYPE, "application/json");
            axum::body::Body::from(b.to_string())
        }
        None => axum::body::Body::empty(),
    };
    let resp = cms_harness::api::router(app.clone()).oneshot(r.body(body).unwrap()).await.unwrap();
    let s = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or_else(|_| json!(String::from_utf8_lossy(&b))))
}

async fn get_fn(app: &Shared, path: &str) -> (StatusCode, Value) {
    call(app, Method::GET, path, None, &[]).await
}

async fn post_fn(app: &Shared, path: &str, body: Value) -> (StatusCode, Value) {
    call(app, Method::POST, path, Some(body), &[]).await
}

/// A live `notes` collection (text, stars) with no way in from the site: only functions write to it.
fn notes(app: &Shared) {
    ok(app, &builder(), "create_collection", json!({"name": "notes", "title": "留言", "read": "public", "note": "x",
        "fields": [{"name": "text", "title": "内容", "type": "text", "required": true}, {"name": "stars", "title": "评分", "type": "number"}]}));
    publish_all(app);
}

fn live_notes(app: &Shared) -> Vec<String> {
    let found = ok(app, &reader(), "query_records", json!({"collection": "notes", "status": ["published"], "sort": "id"}));
    found["items"].as_array().unwrap().iter().map(|i| i["data"]["text"].as_str().unwrap().to_string()).collect()
}

const ADD: &str = "export default function (req) {\n  const id = db.create('notes', { text: req.body.text, stars: 5 });\n  const all = db.query('notes', { sort: '-id', limit: 10 });\n  return { id, total: all.total, first: all.items[0].text, stars: db.get('notes', id).stars };\n}";

#[tokio::test]
async fn a_function_answers_at_its_address_once_it_is_published() {
    let app = app();
    file(&app, "_fn/hello.js", "export default function (req) { return { hello: req.query.name || 'world', method: req.method, path: req.path } }");
    assert_eq!(get_fn(&app, "/_fn/hello").await.0, StatusCode::NOT_FOUND, "a draft is not live");
    publish_all(&app);
    let (s, v) = get_fn(&app, "/_fn/hello?name=%E5%B0%8F%E7%8E%8B").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"hello": "小王", "method": "GET", "path": "/_fn/hello"}));
    assert_eq!(get_fn(&app, "/_fn/nope").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_source_of_a_function_is_never_served() {
    let app = app();
    file(&app, "_fn/hello.js", "export default () => 'secret logic'");
    file(&app, "shop/_fn/price.js", "export default () => 1");
    file(&app, "app.js", "console.log('a page script')");
    publish_all(&app);
    for path in ["/_fn/hello.js", "/shop/_fn/price.js"] {
        let (s, v) = get_fn(&app, path).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{path}: {v}");
        assert!(!v.to_string().contains("secret"), "{v}");
    }
    assert_eq!(get_fn(&app, "/app.js").await.0, StatusCode::OK, "ordinary scripts are still served");
    assert_eq!(ok(&app, &reader(), "check_page", json!({"path": "/_fn/hello.js"}))["status"], 404, "nor in the preview");
}

#[tokio::test]
async fn a_function_reads_and_writes_the_environments_data() {
    let app = app();
    notes(&app);
    file(&app, "_fn/add.js", ADD);
    file(&app, "_fn/edit.js", "export default function (req) {\n  db.update('notes', req.body.id, { stars: req.body.stars });\n  if (req.body.remove) db.delete('notes', req.body.remove);\n  return db.query('notes', { filter: {}, sort: 'id' }).items.map(n => [n.id, n.text, n.stars]);\n}");
    publish_all(&app);

    let (s, v) = post_fn(&app, "/_fn/add", json!({"text": "来自函数"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["total"].as_i64(), v["first"].as_str(), v["stars"].as_i64()), (Some(1), Some("来自函数"), Some(5)));
    let id = v["id"].as_i64().unwrap();
    assert_eq!(live_notes(&app), vec!["来自函数"], "live at once, like a visitor's submission");
    let actor: String = app.conn().query_row("SELECT actor FROM versions WHERE target = ?1", [format!("record:{id}")], |r| r.get(0)).unwrap();
    assert_eq!(actor, "fn:_fn/add", "history says which function wrote it");

    let second = post_fn(&app, "/_fn/add", json!({"text": "第二条"})).await.1["id"].as_i64().unwrap();
    let (s, v) = post_fn(&app, "/_fn/edit", json!({"id": id, "stars": 1, "remove": second})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!([[id, "来自函数", 1]]));
}

#[tokio::test]
async fn a_run_that_fails_or_refuses_leaves_nothing_behind() {
    let app = app();
    notes(&app);
    file(&app, "_fn/throws.js", "export default function (req) { db.create('notes', { text: '写了一半' }); throw new Error('后面出错了'); }");
    file(&app, "_fn/bad.js", "export default function (req) { db.create('notes', { text: '先写一条' }); db.create('notes', { nope: 1 }); }");
    file(&app, "_fn/refuse.js", "export default function (req) { db.create('notes', { text: '也写了' }); return reply(403, { error: '不行' }); }");
    file(&app, "_fn/created.js", "export default function (req) { const id = db.create('notes', { text: '成了' }); return reply(201, { id }); }");
    publish_all(&app);

    let (s, v) = post_fn(&app, "/_fn/throws", json!({})).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!v.to_string().contains("后面出错了"), "a visitor does not see the script's own error: {v}");
    let (s, _) = post_fn(&app, "/_fn/bad", json!({})).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    let (s, v) = post_fn(&app, "/_fn/refuse", json!({})).await;
    assert_eq!((s, &v), (StatusCode::FORBIDDEN, &json!({"error": "不行"})));
    assert!(live_notes(&app).is_empty(), "nothing any of the three wrote is kept: {:?}", live_notes(&app));

    let (s, v) = post_fn(&app, "/_fn/created", json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(live_notes(&app), vec!["成了"]);

    // What went wrong is on record for whoever builds, with the script's own words.
    let log = ok(&app, &reader(), "function_log", json!({})).to_string();
    assert!(log.contains("后面出错了") && log.contains("_fn/throws") && log.contains("nope"), "{log}");
}

#[tokio::test]
async fn a_function_that_runs_away_is_stopped_and_the_server_goes_on() {
    let app = app();
    notes(&app);
    file(&app, "_fn/spin.js", "export default function () { db.create('notes', { text: '转之前' }); while (true) {} }");
    file(&app, "_fn/grow.js", "export default function () { const a = []; for (;;) a.push('x'.repeat(1 << 20)); }");
    file(&app, "_fn/deep.js", "export default function () { const f = () => f(); return f(); }");
    file(&app, "_fn/regex.js", "export default function () { return /^(a+)+$/.test('a'.repeat(40) + 'b'); }");
    file(&app, "_fn/flood.js", "export default function () { for (let i = 0; i < 100000; i++) db.query('notes', {}); return 1; }");
    file(&app, "_fn/out.js", "export default function () { return [typeof fetch, typeof require, typeof process, typeof Deno, typeof XMLHttpRequest, typeof WebSocket] }");
    publish_all(&app);
    let started = std::time::Instant::now();
    for path in ["/_fn/spin", "/_fn/grow", "/_fn/deep", "/_fn/regex", "/_fn/flood"] {
        let (s, v) = get_fn(&app, path).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{path}: {v}");
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(8), "each is cut off, not waited out: {:?}", started.elapsed());
    assert!(live_notes(&app).is_empty());
    assert_eq!(get_fn(&app, "/_fn/out").await.1, json!(["undefined", "undefined", "undefined", "undefined", "undefined", "undefined"]), "no way out of the box");
    let log = ok(&app, &reader(), "function_log", json!({"path": "/_fn/spin"})).to_string();
    assert!(log.contains("时间"), "the log says it ran out of time: {log}");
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

#[tokio::test]
async fn a_function_knows_who_is_asking_and_sits_behind_its_ends_door() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(&app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "enter": "members", "accounts": "site", "note": "建老师端"}));
    file(&app, "teacher/_fn/who.js", "export default (req) => ({ email: req.member.email })");
    file(&app, "_fn/who.js", "export default (req) => ({ member: req.member })");
    publish_all(&app);
    let m = member(&app, "t@example.com").await;

    let (s, v) = get_fn(&app, "/teacher/_fn/who").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "a visitor is not let into the end's functions either: {v}");
    let (s, v) = call(&app, Method::GET, "/teacher/_fn/who", None, &[("cookie", &m)]).await;
    assert_eq!((s, &v), (StatusCode::OK, &json!({"email": "t@example.com"})));
    assert_eq!(get_fn(&app, "/_fn/who").await.1, json!({"member": null}), "outside an end, a visitor is simply nobody");
}

#[tokio::test]
async fn posts_are_checked_like_every_other_write() {
    let app = app();
    file(&app, "_fn/echo.js", "export default async (req) => await Promise.resolve({ got: req.body, method: req.method })");
    publish_all(&app);
    let (s, v) = post_fn(&app, "/_fn/echo", json!({"a": [1, 2]})).await;
    assert_eq!((s, &v), (StatusCode::OK, &json!({"got": {"a": [1, 2]}, "method": "POST"})), "an async function works too");
    let form = Request::post("/_fn/echo").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(axum::body::Body::from("name=%E5%B0%8F%E7%8E%8B&n=1")).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(form).await.unwrap();
    let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["got"], json!({"name": "小王", "n": "1"}), "a plain form arrives as its fields");

    let (s, _) = call(&app, Method::POST, "/_fn/echo", Some(json!({})), &[("origin", "https://evil.example")]).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "another site cannot post to a function");
    // JSON that is not reaches the function as nothing parsed, and it decides (its text is in req.raw).
    let bad = Request::post("/_fn/echo").header(header::CONTENT_TYPE, "application/json").body(axum::body::Body::from("{not json")).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(bad).await.unwrap();
    let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["got"], Value::Null);
}

#[tokio::test]
async fn the_builder_tries_a_draft_function_without_touching_the_data() {
    let app = app();
    notes(&app);
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    publish_all(&app);
    let m = member(&app, "s@example.com").await;
    let _ = m;
    // Not published: only the tool can run it.
    file(&app, "_fn/add.js", &ADD.replace("const id", "console.log('收到', req.body.text, req.member && req.member.email);\n  const id"));
    let r = ok(&app, &reader(), "run_function", json!({"path": "/_fn/add", "method": "POST", "body": {"text": "试一下"}, "member_id": 1}));
    assert_eq!((r["status"].as_i64(), r["dry_run"].as_bool()), (Some(200), Some(true)), "{r}");
    assert_eq!((r["body"]["first"].as_str(), r["body"]["total"].as_i64()), (Some("试一下"), Some(1)), "inside the run, its own write is there");
    assert!(r["logs"].to_string().contains("收到") && r["logs"].to_string().contains("s@example.com"), "what it logged, and who it ran as: {r}");
    assert!(live_notes(&app).is_empty(), "and afterwards nothing was written");
    assert_eq!(post_fn(&app, "/_fn/add", json!({"text": "访客"})).await.0, StatusCode::NOT_FOUND, "still not live");

    file(&app, "_fn/broken.js", "export default function (req) { return req.body.missing.deeper; }");
    let r = ok(&app, &reader(), "run_function", json!({"path": "/_fn/broken"}));
    assert_eq!(r["status"], 500);
    let e = r["error"].as_str().unwrap();
    assert!(e.contains("missing") && e.contains("_fn/broken.js:1"), "the script's own error with where it happened, for the builder: {r}");
    let r = ok(&app, &reader(), "run_function", json!({"path": "/_fn/none"}));
    assert_eq!(r["status"], 404);
    assert!(err(&app, &reader(), "run_function", json!({"path": "_fn/add"})).contains('/'));
}

#[tokio::test]
async fn a_function_file_is_checked_when_it_is_written() {
    let app = app();
    let e = err(&app, &builder(), "write_site_file", json!({"path": "_fn/bad.js", "content": "export default function ( {", "note": "x"}));
    assert!(e.contains("_fn/bad.js"), "{e}");
    let e = err(&app, &builder(), "write_site_file", json!({"path": "_fn/page.html", "content": "<p>x</p>", "note": "x"}));
    assert!(e.contains("_fn"), "only scripts live under _fn: {e}");
}

#[tokio::test]
async fn a_function_does_not_take_away_what_the_admin_has_waiting_in_a_draft() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "products", "title": "商品", "read": "public", "note": "x",
        "fields": [{"name": "name", "title": "名称", "type": "text", "required": true}, {"name": "stock", "title": "库存", "type": "number"}]}));
    let id = |name: &str| ok(&app, &builder(), "create_record", json!({"collection": "products", "data": {"name": name, "stock": 26}, "note": "上架"}))["id"].as_i64().unwrap();
    let (a, b) = (id("滤杯"), id("茶壶"));
    file(&app, "_fn/buy.js", "export default function (req) { const p = db.get('products', req.body.id); db.update('products', p.id, { stock: p.stock - 1 }); return { left: p.stock - 1 }; }");
    publish_all(&app);

    // The admin restocks one product and renames the other, both still drafts, when an order comes in for each.
    ok(&app, &builder(), "update_record", json!({"id": a, "data": {"stock": 100}, "note": "补货到 100"}));
    ok(&app, &builder(), "update_record", json!({"id": b, "data": {"name": "紫砂茶壶"}, "note": "改名"}));
    assert_eq!(post_fn(&app, "/_fn/buy", json!({"id": a})).await.1["left"], 25);
    assert_eq!(post_fn(&app, "/_fn/buy", json!({"id": b})).await.1["left"], 25);

    let draft = |id: i64| ok(&app, &reader(), "get_record", json!({"id": id}))["data"].clone();
    assert_eq!(draft(a)["stock"], 100, "the restock the admin has waiting is still there");
    assert_eq!((draft(b)["name"].as_str(), draft(b)["stock"].as_i64()), (Some("紫砂茶壶"), Some(25)), "a draft that left the stock alone follows the live stock");

    // The order changed the very field the restock changes: publishing does not put 100 over it unseen.
    let pending = ok(&app, &reader(), "list_pending", json!({}))["items"].to_string();
    assert!(pending.contains("stock") || pending.contains("库存"), "the pending change names the field: {pending}");
    let e = err(&app, &builder(), "publish", json!({"note": "上架"}));
    assert!(e.contains(&format!("record:{a}")) && e.contains("库存") && e.contains("25"), "{e}");
    // Written again, seeing the live stock, it is the admin's number again.
    ok(&app, &builder(), "update_record", json!({"id": a, "data": {"stock": 100}, "note": "补货到 100，确认过"}));
    publish_all(&app);
    let live = ok(&app, &reader(), "query_records", json!({"collection": "products", "status": ["published"], "sort": "id"}));
    assert_eq!((live["items"][0]["data"]["stock"].as_i64(), live["items"][1]["data"]["stock"].as_i64()), (Some(100), Some(25)));
}

#[test]
fn a_function_is_tried_as_a_member_who_does_not_exist_yet_and_meets_the_door() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(&app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "enter": "member.kind == 'teacher'", "accounts": "site", "note": "老师端"}));
    file(&app, "teacher/_fn/who.js", "export default function (req) { return { kind: req.member.kind, cls: req.member.class, email: req.member.email }; }");

    // Nobody has signed up (member login is not even published): the function is still tried as a teacher.
    let r = ok(&app, &reader(), "run_function", json!({"path": "/teacher/_fn/who", "member": {"email": "t@example.com", "kind": "teacher", "class": 3}}));
    assert_eq!((r["status"].as_i64(), r["body"]["kind"].as_str(), r["body"]["cls"].as_i64(), r["body"]["email"].as_str()), (Some(200), Some("teacher"), Some(3), Some("t@example.com")), "{r}");
    // The door of the surface answers before the function does, as it will when live.
    let r = ok(&app, &reader(), "run_function", json!({"path": "/teacher/_fn/who", "member": {"kind": "student"}}));
    assert_eq!(r["status"], 403, "{r}");
    let r = ok(&app, &reader(), "run_function", json!({"path": "/teacher/_fn/who"}));
    assert_eq!(r["status"], 401, "{r}");
    assert!(err(&app, &reader(), "run_function", json!({"path": "/teacher/_fn/who", "member": {"kind": "teacher"}, "member_id": 1})).contains("member"));
}

#[test]
fn a_trial_run_filters_a_collection_whose_index_is_not_made_yet() {
    let app = app();
    // Only a draft: a field's index is made when the collection is published.
    ok(&app, &builder(), "create_collection", json!({"name": "signups", "title": "报名", "note": "x",
        "fields": [{"name": "event", "title": "活动", "type": "number", "index": true}, {"name": "who", "title": "谁", "type": "text"}]}));
    file(&app, "_fn/count.js", "export default function () { db.create('signups', { event: 1, who: '小王' }); db.create('signups', { event: 2, who: '小李' });\n  return db.query('signups', { filter: { event: 1 }, sort: '-event' }); }");
    let r = ok(&app, &reader(), "run_function", json!({"path": "/_fn/count"}));
    assert_eq!((r["status"].as_i64(), r["error"].as_str(), r["body"]["total"].as_i64()), (Some(200), None, Some(1)), "{r}");
    assert_eq!(r["body"]["items"][0]["who"], "小王", "{r}");

    // Live, with a field the draft has only now marked for filtering: the same.
    notes(&app);
    ok(&app, &builder(), "update_collection", json!({"name": "notes", "change_fields": [{"name": "text", "index": true}], "note": "x"}));
    file(&app, "_fn/find.js", "export default function () { db.create('notes', { text: '找我' }); return db.query('notes', { filter: { text: '找我' } }); }");
    let r = ok(&app, &reader(), "run_function", json!({"path": "/_fn/find"}));
    assert_eq!((r["status"].as_i64(), r["error"].as_str(), r["body"]["total"].as_i64()), (Some(200), None, Some(1)), "{r}");
}

#[tokio::test]
async fn how_long_and_how_much_one_run_may_do_is_the_systems_own_to_say() {
    let app = app();
    notes(&app);
    file(&app, "_fn/count.js", "export default function () { for (let i = 0; i < 300; i++) db.create('notes', { text: '第' + i }); return 300; }");
    publish_all(&app);
    // Left unsaid it is the server's own: 200 data calls.
    let (s, v) = get_fn(&app, "/_fn/count").await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
    assert!(live_notes(&app).is_empty(), "a run that is stopped leaves nothing");
    file(&app, "_server/server.json", "{\"run\": {\"calls\": 0}}");
    assert!(ok(&app, &builder(), "check_system", json!({})).to_string().contains("run.calls"), "a number that says nothing is named by the check");
    // The system says more, and has it once that is published: no most of the environment's over it.
    file(&app, "_server/server.json", "{\"run\": {\"calls\": 100000, \"time_ms\": 600000}}");
    assert_eq!(get_fn(&app, "/_fn/count").await.0, StatusCode::INTERNAL_SERVER_ERROR, "a draft changes nothing live");
    publish_all(&app);
    let (s, v) = get_fn(&app, "/_fn/count").await;
    assert_eq!((s, &v), (StatusCode::OK, &json!(300)));
    assert_eq!(ok(&app, &reader(), "query_records", json!({"collection": "notes", "status": ["published"], "limit": 1}))["total"], json!(300));
}

/// A function that answers `{ v }`, and with `writes` makes a note first.
fn v_of(v: i64, writes: bool) -> String {
    let made = if writes { "db.create('notes', { text: 'n' }); " } else { "" };
    format!("export default function () {{ {made}return {{ v: {v} }}; }}")
}

/// What a call answered, as these tests compare it: its status, and the `v` it said.
fn v(got: (StatusCode, Value)) -> (StatusCode, Option<i64>) {
    (got.0, got.1["v"].as_i64())
}

/// Each answer that is not what it should be, said: every case of a test is looked at before it fails.
fn expect(wrong: &mut Vec<String>, what: &str, got: (StatusCode, Option<i64>), want: (StatusCode, Option<i64>)) {
    if got != want {
        wrong.push(format!("{what}: {got:?}, not {want:?}"));
    }
}

/// What a call's door and its function are read from is kept between calls (`func::Kept`), and the very next call
/// after a change sees it: a function published again, taken down, published anew; a surface made over its address,
/// its door shut to visitors; a member who signs up; the door open again. On a reader (a database in a file) and at
/// the writer (in memory, no readers), for a function that only reads and for one that writes.
#[tokio::test]
async fn the_next_call_sees_what_was_published_before_it() {
    const OK: StatusCode = StatusCode::OK;
    let mut wrong = vec![];
    for pooled in [true, false] {
        for writes in [false, true] {
            let at = format!("on {}, a function that {}", if pooled { "a reader" } else { "the writer" }, if writes { "writes" } else { "reads" });
            let app = if pooled { pooled_app() } else { app() };
            notes(&app);
            ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
            file(&app, "teacher/_fn/v.js", &v_of(1, writes));
            publish_all(&app);
            for _ in 0..3 {
                expect(&mut wrong, &format!("{at}: published"), v(get_fn(&app, "/teacher/_fn/v").await), (OK, Some(1)));
            }
            file(&app, "teacher/_fn/v.js", &v_of(2, writes));
            publish_all(&app);
            expect(&mut wrong, &format!("{at}: published again"), v(get_fn(&app, "/teacher/_fn/v").await), (OK, Some(2)));
            ok(&app, &builder(), "delete_site_file", json!({"path": "teacher/_fn/v.js", "note": "t"}));
            publish_all(&app);
            expect(&mut wrong, &format!("{at}: taken down"), (get_fn(&app, "/teacher/_fn/v").await.0, None), (StatusCode::NOT_FOUND, None));
            file(&app, "teacher/_fn/v.js", &v_of(3, writes));
            publish_all(&app);
            expect(&mut wrong, &format!("{at}: published anew"), v(get_fn(&app, "/teacher/_fn/v").await), (OK, Some(3)));
            ok(&app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "enter": "members", "accounts": "site", "note": "建"}));
            publish_all(&app);
            expect(&mut wrong, &format!("{at}: a surface made over it, for members"), (get_fn(&app, "/teacher/_fn/v").await.0, None), (StatusCode::UNAUTHORIZED, None));
            let m = member(&app, "t@example.com").await;
            expect(&mut wrong, &format!("{at}: a member who has just signed up"), v(call(&app, Method::GET, "/teacher/_fn/v", None, &[("cookie", &m)]).await), (OK, Some(3)));
            ok(&app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "enter": "public", "accounts": "site", "note": "开"}));
            publish_all(&app);
            expect(&mut wrong, &format!("{at}: open again"), v(get_fn(&app, "/teacher/_fn/v").await), (OK, Some(3)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same when the change is committed by another connection to the database, as another server on it or the
/// command line commits one: a call looks at what its door and its function were read from in its own view of
/// the database, not at what this server wrote.
#[tokio::test]
async fn the_next_call_sees_what_another_connection_committed() {
    const OK: StatusCode = StatusCode::OK;
    let mut wrong = vec![];
    for writes in [false, true] {
        let at = format!("a function that {}", if writes { "writes" } else { "reads" });
        let app = pooled_app();
        notes(&app);
        ok(&app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "enter": "public", "accounts": "site", "note": "建"}));
        file(&app, "teacher/_fn/v.js", &v_of(1, writes));
        publish_all(&app);
        for _ in 0..3 {
            expect(&mut wrong, &format!("{at}: published"), v(get_fn(&app, "/teacher/_fn/v").await), (OK, Some(1)));
        }
        let other = another_server(&app).unwrap();
        let door = |enter: &str| {
            let text: String = other.query_row("SELECT published FROM options WHERE key = 'ends'", [], |r| r.get(0)).unwrap();
            let mut ends: Value = serde_json::from_str(&text).unwrap();
            ends[0]["enter"] = json!(enter);
            other.execute("UPDATE options SET published = ?1 WHERE key = 'ends'", [ends.to_string()]).unwrap();
        };
        door("members");
        expect(&mut wrong, &format!("{at}: the door shut there"), (get_fn(&app, "/teacher/_fn/v").await.0, None), (StatusCode::UNAUTHORIZED, None));
        door("public");
        expect(&mut wrong, &format!("{at}: the door open there"), v(get_fn(&app, "/teacher/_fn/v").await), (OK, Some(1)));
        other.execute("UPDATE site_files SET published = replace(published, 'v: 1', 'v: 2') WHERE path = 'teacher/_fn/v.js'", []).unwrap();
        expect(&mut wrong, &format!("{at}: the function published again there"), v(get_fn(&app, "/teacher/_fn/v").await), (OK, Some(2)));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
