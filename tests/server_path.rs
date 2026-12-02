//! A front end running on a system's own back end (`_server/`) alone: signing in and out, the people, live
//! signals, answers that are not JSON, cookies and files, and addresses the harness answers too.
mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

fn write(app: &cms_harness::Shared, path: &str, content: &str) {
    // A back end's addresses are written with their description: no release adds one without it.
    if path == "_server/routes.json" {
        return write_routes(app, "site", content);
    }
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
}

/// Sends a request and hands back the status, the headers and the body as bytes.
async fn raw(app: &cms_harness::Shared, req: Request<axum::body::Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

/// A back end that signs people in with a cookie of its own, at the address the harness's own login has.
fn accounts(app: &cms_harness::Shared) {
    ok(app, &builder(), "set_member_login", json!({ "enabled": true, "note": "t" }));
    for (email, tag) in [("ann", "teacher、admin"), ("bob", "student"), ("cat", "teacher")] {
        ok(app, &builder(), "create_member", json!({ "email": email, "password": "secret1", "name": email, "data": { "tag": tag }, "note": "t" }));
    }
    write(app, "_server/_fn/login.js", r#"
export default function (req) {
  try {
    const { token, member } = members.login(req.body.email, req.body.password);
    return reply(200, { ok: true, member }, { headers: { "Set-Cookie": `sid=${token}; HttpOnly; Path=/` } });
  } catch (e) {
    return reply(401, { ok: false, error: e.message });
  }
}
"#);
    write(app, "_server/_fn/me.js", r#"
export default function (req) {
  if (req.method === "DELETE") { members.logout(req.cookies.sid); return reply(200, { ok: true }, { headers: { "Set-Cookie": "sid=; Max-Age=0; Path=/" } }); }
  const me = members.session(req.cookies.sid);
  return me ? { me, cookies: req.cookies, auth: req.headers.authorization ?? null } : reply(401, { error: "请先登录" });
}
"#);
    write(app, "_server/_fn/people.js", "export default (req) => members.list({ tag: req.query.tag, q: req.query.q });");
    write(app, "_server/routes.json", r#"[
  {"method": "POST", "path": "/api/v1/members/login", "fn": "login"},
  {"method": "*", "path": "/api/me", "fn": "me"},
  {"path": "/api/people", "fn": "people"}
]"#);
    publish_all(app);
}

fn login(email: &str, password: &str) -> Request<axum::body::Body> {
    Request::post("/api/v1/members/login").header(header::CONTENT_TYPE, "application/json").body(json!({ "email": email, "password": password }).to_string().into()).unwrap()
}

#[tokio::test]
async fn a_front_end_signs_in_with_a_cookie_of_its_own_at_the_address_it_was_written_for() {
    let app = app();
    accounts(&app);
    let (status, headers, body) = raw(&app, login("ann", "secret1")).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let body = json_of(&body);
    assert_eq!(body["member"]["tags"], json!(["teacher", "admin"]), "{body}");
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    assert!(cookie.starts_with("sid="), "{cookie}");
    // Its own cookie, read back by its own functions; the harness's cookie never reaches them.
    let me = Request::get("/api/me").header(header::COOKIE, format!("{cookie}; hc_member=secret; theme=dark")).header(header::AUTHORIZATION, "Bearer own-token").body(axum::body::Body::empty()).unwrap();
    let (status, _, body) = raw(&app, me).await;
    let body = json_of(&body);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["me"]["email"], "ann");
    assert_eq!(body["cookies"]["theme"], "dark");
    assert!(body["cookies"].get("hc_member").is_none(), "{body}");
    assert_eq!(body["auth"], "Bearer own-token", "a front end's own Authorization is its own: {body}");
    // The harness's API keys are not.
    let k = key(&app, &[cms_harness::auth::Scope::Read]);
    let keyed = Request::get("/api/me").header(header::COOKIE, cookie.clone()).header(header::AUTHORIZATION, format!("Bearer {k}")).body(axum::body::Body::empty()).unwrap();
    assert_eq!(json_of(&raw(&app, keyed).await.2)["auth"], Value::Null);
    // Signing out ends the session.
    let out = Request::delete("/api/me").header(header::COOKIE, cookie.clone()).body(axum::body::Body::empty()).unwrap();
    assert_eq!(raw(&app, out).await.0, 200);
    let again = Request::get("/api/me").header(header::COOKIE, cookie).body(axum::body::Body::empty()).unwrap();
    assert_eq!(raw(&app, again).await.0, 401);
    // The harness's own login is still there, at its other address.
    let (status, _, body) = raw(&app, Request::post("/_hc/api/v1/members/login").header(header::CONTENT_TYPE, "application/json").body(json!({ "email": "bob", "password": "secret1" }).to_string().into()).unwrap()).await;
    assert_eq!((status, json_of(&body)["member"]["email"].clone()), (StatusCode::OK, json!("bob")));
}

#[tokio::test]
async fn a_function_s_login_locks_out_as_the_site_s_own_does_whatever_it_answers() {
    let app = app();
    accounts(&app);
    // Five wrong passwords, each answered 401 by the function: its run is undone, its count is not.
    for _ in 0..5 {
        let (status, _, body) = raw(&app, login("cat", "wrong-one")).await;
        assert_eq!((status, json_of(&body)["error"].clone()), (StatusCode::UNAUTHORIZED, json!(cms_harness::members::BAD_LOGIN)));
    }
    let (status, _, body) = raw(&app, login("cat", "secret1")).await;
    assert_eq!((status, json_of(&body)["error"].clone()), (StatusCode::UNAUTHORIZED, json!(cms_harness::members::LOCKED)), "the right password is held off too");
}

#[tokio::test]
async fn a_function_lists_the_system_s_people_by_tag_without_their_passwords() {
    let app = app();
    accounts(&app);
    let (_, _, body) = get(&app, "/api/people?tag=teacher", None).await;
    let emails: Vec<&str> = body["items"].as_array().unwrap().iter().map(|m| m["email"].as_str().unwrap()).collect();
    assert_eq!((emails, body["total"].clone()), (vec!["ann", "cat"], json!(2)), "{body}");
    assert!(!body.to_string().contains("password"), "{body}");
    assert_eq!(body["items"][0]["status"], "active");
    let (_, _, body) = get(&app, "/api/people?q=bo", None).await;
    assert_eq!(body["items"][0]["tags"], json!(["student"]), "{body}");
}

#[tokio::test]
async fn a_reply_may_be_text_bytes_or_a_redirect_but_never_set_the_harness_s_cookies() {
    let app = app();
    write(&app, "_server/migrations/001-n.sql", "CREATE TABLE n(id INTEGER PRIMARY KEY);");
    write(&app, "_server/_fn/out.js", r#"
export default function (req) {
  const kind = req.params.kind;
  if (kind === "csv") return reply(200, "a,b\n1,2", { headers: { "Content-Type": "text/csv; charset=utf-8", "Cache-Control": "max-age=60", "Content-Disposition": "attachment; filename=x.csv" } });
  if (kind === "bytes") return reply(200, new Uint8Array([137, 80, 78, 71]), { headers: { "Content-Type": "image/png" } });
  if (kind === "go") return reply(302, null, { headers: { Location: "/somewhere" } });
  if (kind === "theirs") { sql.run("INSERT INTO n DEFAULT VALUES"); return reply(200, {}, { headers: { "Set-Cookie": "__Secure-HC_admin=x" } }); }
  if (kind === "header") return reply(200, {}, { headers: { "X-Powered-By": "me", "Access-Control-Allow-Origin": "*", "X-Frame-Options": "ALLOWALL" } });
  if (kind === "framing") { sql.run("INSERT INTO n DEFAULT VALUES"); return reply(200, {}, { headers: { "Content-Length": "1" } }); }
  return { n: sql.one("SELECT count(*) AS n FROM n").n };
}
"#);
    write(&app, "_server/routes.json", r#"[{"path": "/out/:kind", "fn": "out"}]"#);
    publish_all(&app);
    let get_raw = |path: &str| Request::get(path).body(axum::body::Body::empty()).unwrap();
    let (status, headers, body) = raw(&app, get_raw("/out/csv")).await;
    assert_eq!((status, &body[..]), (StatusCode::OK, &b"a,b\n1,2"[..]));
    assert_eq!((headers[header::CONTENT_TYPE].to_str().unwrap(), headers[header::CACHE_CONTROL].to_str().unwrap()), ("text/csv; charset=utf-8", "max-age=60"));
    assert!(headers[header::CONTENT_DISPOSITION].to_str().unwrap().contains("x.csv"));
    let (_, headers, body) = raw(&app, get_raw("/out/bytes")).await;
    assert_eq!((headers[header::CONTENT_TYPE].to_str().unwrap(), &body[..]), ("image/png", &[137u8, 80, 78, 71][..]));
    let (status, headers, _) = raw(&app, get_raw("/out/go")).await;
    assert_eq!((status.as_u16(), headers[header::LOCATION].to_str().unwrap()), (302, "/somewhere"));
    // Any header of its own, the harness's defaults included.
    let (status, headers, _) = raw(&app, get_raw("/out/header")).await;
    assert_eq!(status, 200);
    assert_eq!((headers["x-powered-by"].to_str().unwrap(), headers["access-control-allow-origin"].to_str().unwrap(), headers["x-frame-options"].to_str().unwrap()), ("me", "*", "ALLOWALL"));
    // Refused before anything it wrote is kept: the harness's cookies, and how the answer is framed.
    for refused in ["/out/theirs", "/out/framing"] {
        let (status, headers, _) = raw(&app, get_raw(refused)).await;
        assert_eq!(status, 500, "{refused}");
        assert!(headers.get(header::SET_COOKIE).is_none());
    }
    assert_eq!(get(&app, "/out/count", None).await.2["n"], 0);
    let log = ok(&app, &builder(), "function_log", json!({}));
    assert!(log.to_string().contains("hc_ 开头的是 harness 自己的"), "{log}");
}

#[tokio::test]
async fn files_sent_with_a_form_reach_the_function() {
    let app = app();
    write(&app, "_server/_fn/upload.js", r#"
export default function (req) {
  const f = req.files[0];
  return { title: req.body.title, field: f.field, name: f.name, type: f.type, size: f.size, text: files.text(f) };
}
"#);
    write(&app, "_server/routes.json", r#"[{"method": "POST", "path": "/api/v1/media", "fn": "upload"}]"#);
    publish_all(&app);
    let sent = "--XX\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\n名单\r\n--XX\r\nContent-Disposition: form-data; name=\"doc\"; filename=\"a.csv\"\r\nContent-Type: text/csv\r\n\r\nname\nann\r\n--XX--\r\n";
    let req = Request::post("/api/v1/media").header(header::CONTENT_TYPE, "multipart/form-data; boundary=XX").body(sent.into()).unwrap();
    let (status, _, body) = raw(&app, req).await;
    let body = json_of(&body);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({ "title": "名单", "field": "doc", "name": "a.csv", "type": "text/csv", "size": 8, "text": "name\nann" }));
}

#[tokio::test]
async fn any_method_and_any_body_reach_the_function_whole() {
    let app = app();
    write(&app, "_server/_fn/echo.js", r#"
export default function (req) {
  const b = req.bytes();
  return { method: req.method, body: req.body, raw: req.raw, bytes: Array.from(b), cookie: req.headers.cookie ?? null };
}
"#);
    write(&app, "_server/routes.json", r#"[{"method": "*", "path": "/echo", "fn": "echo"}, {"method": "OPTIONS", "path": "/pre", "fn": "echo"}]"#);
    publish_all(&app);
    // Bytes that are no text: no parsed body, every byte there.
    let req = Request::put("/echo").header(header::CONTENT_TYPE, "application/octet-stream").header(header::COOKIE, "hc_member=x; a=1").body(vec![0u8, 255, 7].into()).unwrap();
    let (status, _, body) = raw(&app, req).await;
    let body = json_of(&body);
    assert_eq!(status, 200, "{body}");
    assert_eq!((body["method"].clone(), body["body"].clone(), body["raw"].clone(), body["bytes"].clone(), body["cookie"].clone()), (json!("PUT"), Value::Null, json!(""), json!([0, 255, 7]), json!("a=1")));
    // JSON that is not: the function sees what came and decides.
    let req = Request::patch("/echo").header(header::CONTENT_TYPE, "application/json").body("{oops".into()).unwrap();
    let body = json_of(&raw(&app, req).await.2);
    assert_eq!((body["body"].clone(), body["raw"].clone()), (Value::Null, json!("{oops")));
    let (status, _, body) = raw(&app, Request::options("/pre").body(axum::body::Body::empty()).unwrap()).await;
    assert_eq!((status, json_of(&body)["method"].clone()), (StatusCode::OK, json!("OPTIONS")));
    // A body larger than the default, once the system says it takes one that large.
    let big = vec![b'a'; 21 * 1024 * 1024];
    let send_big = || Request::post("/echo").header(header::CONTENT_TYPE, "text/plain").body(big.clone().into()).unwrap();
    assert_eq!(raw(&app, send_big()).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    write(&app, "_server/_fn/size.js", "export default (req) => ({ n: req.raw.length });");
    write(&app, "_server/routes.json", r#"[{"method": "POST", "path": "/echo", "fn": "size"}]"#);
    write(&app, "_server/server.json", r#"{"max_body_mb": 30}"#);
    publish_all(&app);
    let (status, _, body) = raw(&app, send_big()).await;
    assert_eq!((status, json_of(&body)["n"].clone()), (StatusCode::OK, json!(21 * 1024 * 1024)));
}

#[tokio::test]
async fn a_stream_route_sends_a_signal_once_the_run_that_sent_it_is_kept() {
    let app = app();
    write(&app, "_server/_fn/order.js", r#"
export default function (req) {
  signal("orders", { id: req.body.id });
  signal("other", "x");
  return req.body.fail ? reply(400, { error: "no" }) : { ok: true };
}
"#);
    write(&app, "_server/routes.json", r#"[{"method": "POST", "path": "/api/orders", "fn": "order"}, {"path": "/api/live", "stream": "orders"}]"#);
    publish_all(&app);
    let resp = cms_harness::api::router(app.clone()).oneshot(Request::get("/api/live").body(axum::body::Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "text/event-stream");
    let (status, _) = post_json(&app, "/api/orders", None, json!({ "id": 1, "fail": true })).await;
    assert_eq!(status, 400);
    let (status, _) = post_json(&app, "/api/orders", None, json!({ "id": 2 })).await;
    assert_eq!(status, 200);
    let mut body = resp.into_body();
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), body.frame()).await.expect("an event").unwrap().unwrap();
    let text = String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap();
    assert_eq!(text.trim(), "data: {\"id\":2}", "only the kept run's signal, and only the one the route names");
}

#[tokio::test]
async fn the_harness_s_own_addresses_stay_its_own_where_no_route_claims_them() {
    let app = app();
    write(&app, "_server/_fn/x.js", "export default () => ({ mine: true });");
    write(&app, "_server/routes.json", r#"[{"path": "/api/v1/content/:c", "fn": "x"}]"#);
    publish_all(&app);
    assert_eq!(get(&app, "/api/v1/content/posts", None).await.2, json!({ "mine": true }));
    // At `/_hc/…` the harness answers, whatever a route claims.
    let (_, _, theirs) = get(&app, "/_hc/api/v1/content/posts", None).await;
    assert_ne!(theirs, json!({ "mine": true }), "{theirs}");
    // An address nobody claims is the harness's as before.
    let (status, _, _) = get(&app, "/api/v1/search?q=x", None).await;
    assert_eq!(status, 200);
}

#[test]
fn a_rule_asks_whether_a_member_carries_a_tag() {
    let conn = db();
    let allows = |member: Value| cms_harness::rules::member_allows(&conn, "'teacher' in member.tags", Some(&member)).unwrap();
    assert!(allows(json!({ "id": 1, "tag": "admin、teacher" })), "from the text the tags are kept in");
    assert!(allows(json!({ "id": 1, "tags": ["teacher"] })));
    assert!(!allows(json!({ "id": 1, "tag": "teachers" })));
    assert!(!cms_harness::rules::member_allows(&conn, "'teacher' in member.tags", None).unwrap());
    assert!(cms_harness::rules::member_allows(&conn, "'teacher' in member.tags or member.id == 2", Some(&json!({ "id": 2 }))).unwrap());
}

#[tokio::test]
async fn what_a_visitor_sends_can_never_pass_for_a_reply_with_headers() {
    // A function that hands back what it was sent: whatever that holds, it goes out as JSON, nothing more. Only what
    // reply() itself made sets headers (it is known by identity, not by its shape), and the marker between a run and
    // the web layer is made at start from random bytes.
    let app = app();
    write(&app, "_server/migrations/001-n.sql", "CREATE TABLE n(id INTEGER PRIMARY KEY);");
    write(&app, "_server/_fn/echo.js", "export default function (req) { return req.params.how === 'wrapped' ? reply(200, req.body) : req.body; }");
    write(&app, "_server/routes.json", r#"[{"method": "POST", "path": "/echo/:how", "fn": "echo"}]"#);
    publish_all(&app);
    let forged = [
        json!({ "__reply": true, "status": 200, "body": "<script>alert(1)</script>", "headers": { "Content-Type": "text/html" } }),
        json!({ "__hc_http": { "headers": { "Content-Type": "text/html" }, "body": "<script>alert(1)</script>" } }),
        json!({ "reply": { "status": 200, "body": "<script>alert(1)</script>", "headers": { "Content-Type": "text/html" }, "bin": false } }),
        json!({ "__bytes": "PHNjcmlwdD4=" }),
    ];
    for how in ["plain", "wrapped"] {
        for sent in &forged {
            let req = Request::post(format!("/echo/{how}")).header(header::CONTENT_TYPE, "application/json").body(sent.to_string().into()).unwrap();
            let (status, headers, body) = raw(&app, req).await;
            assert_eq!(status, StatusCode::OK, "{how} {sent}");
            assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("application/json"), "{how} {sent}: {:?}", headers[header::CONTENT_TYPE]);
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap(), *sent, "{how}: sent back as it came");
        }
    }
}
