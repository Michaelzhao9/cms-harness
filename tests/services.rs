//! Outside services: a builder registers a service and its key; functions call it by name, the server putting the key on,
//! and no one sees the key again: not the script, not the assistant, not the settings page.
//!
//! The services here run on this machine, so the whole file allows private addresses (`HC_FETCH_ALLOW_PRIVATE`);
//! `services_private.rs` checks what is refused without that.

mod common;

use axum::http::StatusCode;
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const KEY: &str = "sk-live-0123456789abcdef";

/// What the service was sent: method, path, query, headers, body.
type Seen = Arc<Mutex<Vec<Value>>>;

/// A service on this machine: `/v1/echo` answers with what it was sent, `/v1/slow` after 800 ms, `/v1/moved`
/// sends elsewhere, `/v1/leak` repeats the key it was sent.
async fn service() -> (String, Seen) {
    let seen: Seen = Arc::default();
    let kept = seen.clone();
    let handle = move |req: axum::extract::Request| {
        let kept = kept.clone();
        async move {
            let (parts, body) = req.into_parts();
            let bytes = http_body_util::BodyExt::collect(body).await.unwrap().to_bytes();
            let headers: serde_json::Map<String, Value> = parts.headers.iter().map(|(k, v)| (k.to_string(), json!(v.to_str().unwrap_or_default()))).collect();
            let got = json!({ "method": parts.method.as_str(), "path": parts.uri.path(), "query": parts.uri.query(), "headers": headers, "body": String::from_utf8_lossy(&bytes) });
            kept.lock().unwrap().push(got.clone());
            let json_answer = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
            match parts.uri.path() {
                "/v1/slow" => {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    json_answer(json!({ "slow": true }))
                }
                "/v1/moved" => axum::response::Response::builder().status(302).header("location", "/v1/elsewhere").body(axum::body::Body::empty()).unwrap(),
                "/v1/leak" => axum::response::Response::builder().header("x-echo", got["headers"]["authorization"].as_str().unwrap_or_default()).body(axum::body::Body::from(format!("you sent {}", got["headers"]["authorization"]))).unwrap(),
                _ => json_answer(got),
            }
        }
    };
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", tcp.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(tcp, axum::Router::new().fallback(handle)).await.unwrap() });
    (base, seen)
}

fn setup() -> Shared {
    std::env::set_var("HC_FETCH_ALLOW_PRIVATE", "1");
    pooled_app()
}

fn register(app: &Shared, fields: &[(&str, &str)]) -> Result<(), String> {
    let get = |k: &str| fields.iter().find(|(f, _)| *f == k).map_or(String::new(), |(_, v)| v.to_string());
    let form = cms_harness::services::Form {
        name: get("name"), base: get("base"), auth: get("auth"), param: get("param"), secret: get("secret"),
        sign_key: get("sign_key"), verify_key: get("verify_key"), note: get("note"),
    };
    cms_harness::services::save(&app.conn(), &app.data_dir, &form)
}

fn function(app: &Shared, path: &str, js: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": js, "note": "写函数"}));
}

async fn run(app: &Shared, path: &str, body: Value) -> (StatusCode, Value) {
    post_json(app, path, None, body).await
}

fn codes(app: &Shared) -> i64 {
    app.conn().query_row("SELECT count(*) FROM records WHERE collection = 'codes' AND published IS NOT NULL", [], |r| r.get(0)).unwrap()
}

fn codes_collection(app: &Shared) {
    ok(app, &builder(), "create_collection", json!({"name": "codes", "title": "验证码", "note": "x", "fields": [{"name": "code", "title": "码", "type": "text"}]}));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_builder_registers_a_service_and_its_key_is_never_shown_again() {
    let app = setup();
    let (builder_s, editor_s) = (admin_session(&app, "builder").await, admin_session(&app, "editor").await);
    let fields = [("name", "sms"), ("base", "https://sms.example.com/v1/"), ("auth", "bearer"), ("secret", KEY), ("note", "短信")];
    let (s, _, _) = post_form(&app, "/admin/settings/services", Some(&editor_s), &fields).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "an editor may not");
    let (s, h, body) = post_form(&app, "/admin/settings/services", Some(&builder_s), &fields).await;
    assert_eq!(s, StatusCode::SEE_OTHER, "{body}");
    assert!(h["location"].to_str().unwrap().contains("saved=service"));

    let stored: String = app.conn().query_row("SELECT secret FROM services WHERE name = 'sms'", [], |r| r.get(0)).unwrap();
    assert!(stored.starts_with("v1:") && !stored.contains(KEY) && !stored.contains("0123456789"), "kept encrypted: {stored}");
    let key_file = app.data_dir.join("secret.key");
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&key_file).unwrap().permissions()) & 0o777, 0o600, "the server's own key is its alone");

    let (_, _, page) = get_with(&app, "/admin/settings", Some(&builder_s.0)).await;
    assert!(page.contains("sms.example.com") && page.contains("有密钥") && !page.contains(KEY), "the page lists it, never its key");
    let listed = ok(&app, &reader(), "list_services", json!({}));
    assert_eq!((listed[0]["name"].as_str(), listed[0]["has_key"].as_bool(), listed[0]["auth"].as_str()), (Some("sms"), Some(true), Some("bearer")), "{listed}");
    assert!(!listed.to_string().contains(KEY) && !listed.to_string().contains("v1:"), "the assistant sees what there is, not the key: {listed}");

    // Changed with the key left empty: the key stays as it was.
    register(&app, &[("name", "sms"), ("base", "https://sms.example.com/v2"), ("auth", "bearer"), ("note", "换了版本")]).unwrap();
    let kept: String = app.conn().query_row("SELECT secret FROM services WHERE name = 'sms'", [], |r| r.get(0)).unwrap();
    assert_eq!(kept, stored);
    for (bad, why) in [
        (vec![("name", "SMS"), ("base", "https://x.example.com"), ("auth", "bearer"), ("secret", KEY)], "小写"),
        (vec![("name", "x"), ("base", "https://u:p@x.example.com"), ("auth", "bearer"), ("secret", KEY)], "用户名"),
        (vec![("name", "x"), ("base", "https://x.example.com"), ("auth", "header"), ("secret", KEY)], "请求头"),
        (vec![("name", "x"), ("base", "https://x.example.com"), ("auth", "basic"), ("secret", KEY)], "用户名:密码"),
        (vec![("name", "x"), ("base", "https://x.example.com"), ("auth", "bearer")], "请填密钥"),
        (vec![("name", "x"), ("base", "https://x.example.com"), ("auth", "none"), ("sign_key", "not a key")], "私钥"),
        (vec![("name", "x"), ("base", "https://x.example.com"), ("auth", "none"), ("verify_key", "not a key")], "公钥"),
    ] {
        let e = register(&app, &bad).unwrap_err();
        assert!(e.contains(why), "{bad:?}: {e}");
    }
    let (s, _, _) = post_form(&app, "/admin/settings/services/sms/delete", Some(&builder_s), &[]).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert_eq!(ok(&app, &reader(), "list_services", json!({})), json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_function_calls_a_service_and_never_sees_its_key() {
    let app = setup();
    let (base, seen) = service().await;
    register(&app, &[("name", "echo"), ("base", &format!("{base}/v1")), ("auth", "bearer"), ("secret", KEY)]).unwrap();
    register(&app, &[("name", "maps"), ("base", &format!("{base}/v1")), ("auth", "query"), ("param", "key"), ("secret", "map+key/0123==")]).unwrap();
    register(&app, &[("name", "plain"), ("base", &format!("{base}/v1")), ("auth", "header"), ("param", "X-Api-Key"), ("secret", KEY)]).unwrap();
    function(&app, "_fn/ask.js", "export default function () {\n  const r = services.call('echo', '/echo', { query: { city: '上海' }, headers: { 'X-Trace': 't1', Authorization: 'mine' }, json: { hi: 1 } });\n  const m = services.call('maps', '/echo', { query: { q: 'a b' } });\n  services.call('plain', '/echo');\n  const p = services.call('echo', '/leak');\n  return { r, m, p: { text: p.text, echo: p.headers['x-echo'] } };\n}");
    publish_all(&app);
    let (s, v) = run(&app, "/_fn/ask", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    let sent = seen.lock().unwrap().clone();
    assert_eq!(sent.len(), 4);
    let first = &sent[0];
    assert_eq!((first["method"].as_str(), first["path"].as_str(), first["body"].as_str()), (Some("POST"), Some("/v1/echo"), Some("{\"hi\":1}")), "{first}");
    assert_eq!(first["headers"]["authorization"], format!("Bearer {KEY}"), "the server put the key on, over what the script wrote");
    assert_eq!((first["headers"]["x-trace"].as_str(), first["headers"]["content-type"].as_str()), (Some("t1"), Some("application/json")));
    assert!(first["query"].as_str().unwrap().contains("city=%E4%B8%8A%E6%B5%B7"));
    assert!(sent[1]["query"].as_str().unwrap().contains("key=map%2Bkey%2F0123%3D%3D"), "{}", sent[1]);
    assert_eq!(sent[2]["headers"]["x-api-key"], KEY);

    // What came back is the service's answer, with the key taken out wherever it was repeated.
    assert_eq!((v["r"]["status"].as_i64(), v["r"]["ok"].as_bool(), v["r"]["body"]["path"].as_str()), (Some(200), Some(true), Some("/v1/echo")), "{v}");
    assert_eq!(v["r"]["body"]["headers"]["authorization"], "Bearer ***");
    assert_eq!((v["p"]["text"].as_str(), v["p"]["echo"].as_str()), (Some("you sent \"Bearer ***\""), Some("Bearer ***")), "an answer that repeats the key: {v}");
    assert!(!v.to_string().contains(KEY) && !v.to_string().contains("map%2Bkey") && !v.to_string().contains("map+key"), "the script never had the key, as typed or as sent: {v}");
    // Every call is in the function's log.
    let log = ok(&app, &reader(), "function_log", json!({"path": "/_fn/ask"}));
    assert!(log.to_string().contains("services.call echo POST /echo → 200"), "{log}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_stays_under_the_address_registered_and_follows_no_redirect() {
    let app = setup();
    let (base, seen) = service().await;
    register(&app, &[("name", "echo"), ("base", &format!("{base}/v1")), ("auth", "bearer"), ("secret", KEY)]).unwrap();
    function(&app, "_fn/try.js", "export default function (req) {\n  try { return services.call(req.body.name, req.body.path, req.body.options || {}); } catch (e) { return { error: e.message }; }\n}");
    publish_all(&app);
    for (name, path, why) in [("echo", "/../outside", "只能发到"), ("echo", "https://evil.example.com", "以 / 开头"), ("nope", "/echo", "list_services")] {
        let (_, v) = run(&app, "/_fn/try", json!({"name": name, "path": path})).await;
        assert!(v["error"].as_str().unwrap_or_default().contains(why), "{name} {path}: {v}");
    }
    let (_, v) = run(&app, "/_fn/try", json!({"name": "echo", "path": "/echo", "options": {"headers": {"Host": "evil.example.com"}}})).await;
    assert!(v["error"].as_str().unwrap().contains("Host"), "{v}");
    let (_, v) = run(&app, "/_fn/try", json!({"name": "echo", "path": "/moved"})).await;
    assert_eq!((v["status"].as_i64(), v["headers"]["location"].as_str()), (Some(302), Some("/v1/elsewhere")), "{v}");
    let paths: Vec<String> = seen.lock().unwrap().iter().map(|s| s["path"].as_str().unwrap().to_string()).collect();
    assert_eq!(paths, ["/v1/moved"], "nothing outside, and the redirect was not followed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_calls_services_first_and_writes_after() {
    let app = setup();
    let (base, seen) = service().await;
    register(&app, &[("name", "sms"), ("base", &format!("{base}/v1")), ("auth", "bearer"), ("secret", KEY)]).unwrap();
    codes_collection(&app);
    function(&app, "_fn/send.js", "export default function () {\n  const code = crypto.random(3);\n  const r = services.call('sms', '/echo', { json: { code } });\n  return { id: db.create('codes', { code }), sent: r.ok };\n}");
    function(&app, "_fn/wrong.js", "export default function () {\n  db.create('codes', { code: 'first' });\n  try { services.call('sms', '/echo'); return { called: true }; } catch (e) { return { error: e.message }; }\n}");
    function(&app, "_fn/branch.js", "export default function (req) {\n  if (req.body.write) { db.create('codes', { code: 'w' }); return { wrote: true }; }\n  const r = services.call('sms', '/echo');\n  db.create('codes', { code: 'after' });\n  return { status: r.status };\n}");
    publish_all(&app);

    let (s, v) = run(&app, "/_fn/send", json!({})).await;
    assert_eq!((s, v["sent"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
    assert!(v["id"].as_i64().is_some() && codes(&app) == 1, "what it wrote after the call is kept: {v}");
    assert_eq!(seen.lock().unwrap().len(), 1, "the service was asked once: a run that has called one is never run again");

    let (s, v) = run(&app, "/_fn/wrong", json!({})).await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["error"].as_str().unwrap().contains("先调外部服务，再写数据"), "{v}");
    assert_eq!((codes(&app), seen.lock().unwrap().len()), (2, 1), "it wrote, and was not let call the service after");

    // A function learnt to write goes straight to the writer; asking for a service there, it is run again on a
    // reader, and moves to the writer only once it writes.
    let (_, v) = run(&app, "/_fn/branch", json!({"write": true})).await;
    assert_eq!(v["wrote"], true);
    assert!(app.fn_writes.lock().unwrap().contains("/_fn/branch"));
    let (s, v) = run(&app, "/_fn/branch", json!({})).await;
    assert_eq!((s, v["status"].as_i64()), (StatusCode::OK, Some(200)), "{v}");
    assert_eq!((codes(&app), seen.lock().unwrap().len()), (4, 2));
    assert!(!app.fn_writes.lock().unwrap().contains("/_fn/branch"), "it starts on a reader from now on");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_one_waits_for_the_writer_while_a_run_waits_for_a_service() {
    let app = setup();
    let (base, _) = service().await;
    register(&app, &[("name", "slow"), ("base", &format!("{base}/v1")), ("auth", "bearer"), ("secret", KEY)]).unwrap();
    codes_collection(&app);
    function(&app, "_fn/slow.js", "export default function () {\n  const r = services.call('slow', '/slow');\n  db.create('codes', { code: 'late' });\n  return r.body;\n}");
    function(&app, "_fn/six.js", "export default function () {\n  let n = 0;\n  try { for (let i = 0; i < 6; i++) { services.call('slow', '/echo'); n++; } } catch (e) { return { n, error: e.message }; }\n  return { n };\n}");
    publish_all(&app);

    let a = app.clone();
    let waiting = tokio::spawn(async move { run(&a, "/_fn/slow", json!({})).await });
    tokio::time::sleep(Duration::from_millis(250)).await;
    let asked = Instant::now();
    let took = tokio::task::spawn_blocking({
        let a = app.clone();
        move || {
            let _w = a.conn();
            asked.elapsed()
        }
    })
    .await
    .unwrap();
    assert!(took < Duration::from_millis(200), "the writer was free while the run waited: {took:?}");
    let (s, v) = waiting.await.unwrap();
    assert_eq!((s, v["slow"].as_bool()), (StatusCode::OK, Some(true)), "800 ms waiting is not on the half second the run has: {v}");
    assert_eq!(codes(&app), 1);

    let (_, v) = run(&app, "/_fn/six", json!({})).await;
    assert_eq!(v["n"], 5, "{v}");
    assert!(v["error"].as_str().unwrap().contains("最多调 5 次"), "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_timer_fetches_from_a_service_and_saves_what_it_got() {
    let app = setup();
    let (base, seen) = service().await;
    register(&app, &[("name", "rates"), ("base", &format!("{base}/v1")), ("auth", "bearer"), ("secret", KEY)]).unwrap();
    codes_collection(&app);
    function(&app, "_fn/_jobs/rates.js", "export default function () {\n  const r = services.call('rates', '/echo', { query: { base: 'CNY' } });\n  db.create('codes', { code: r.body.query });\n}");
    ok(&app, &builder(), "set_timer", json!({"name": "rates", "path": "/_fn/_jobs/rates", "every_minutes": 60, "note": "每小时取汇率"}));
    publish_all(&app);
    const T0: i64 = 1_800_000_000;
    let a = app.clone();
    let ran = tokio::task::spawn_blocking(move || {
        cms_harness::timers::run_due(&a, T0);
        cms_harness::timers::run_due(&a, T0 + 3600 + 5)
    })
    .await
    .unwrap();
    assert_eq!(ran, 1);
    assert_eq!((codes(&app), seen.lock().unwrap().len()), (1, 1), "{:?}", ok(&app, &reader(), "function_log", json!({})));
    let saved = ok(&app, &reader(), "query_records", json!({"collection": "codes", "status": ["published"]}));
    assert_eq!(saved["items"][0]["data"]["code"], "base=CNY", "{saved}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_service_s_keys_sign_and_verify_and_never_leave_the_server() {
    let app = setup();
    let data = |f: &str| std::fs::read_to_string(format!("tests/keys/{f}")).unwrap();
    register(&app, &[("name", "pay"), ("base", "https://openapi.example.com/gateway.do"), ("auth", "none"), ("secret", "testsecret"), ("sign_key", &data("key.pkcs8.pem")), ("verify_key", &data("cert.pem"))]).unwrap();
    register(&app, &[("name", "pay1"), ("base", "https://openapi.example.com"), ("auth", "none"), ("sign_key", &data("key.pkcs1.pem")), ("verify_key", &data("pub.spki.pem"))]).unwrap();
    register(&app, &[("name", "aws"), ("base", "https://iam.amazonaws.com"), ("auth", "none"), ("secret", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY")]).unwrap();
    // The private key is kept as the secret is: encrypted.
    let sealed: String = app.conn().query_row("SELECT sign_key FROM services WHERE name = 'pay'", [], |r| r.get(0)).unwrap();
    assert!(sealed.starts_with("v1:") && !sealed.contains("PRIVATE KEY"));
    codes_collection(&app);
    function(&app, "_fn/notify.js", "export default function (req) {\n  const { text, sig, pss, sts } = req.body;\n  if (!services.verify('pay', text, sig)) return reply(401, { error: 'bad signature' });\n  db.create('codes', { code: 'paid' });\n  return {\n    rsa: services.sign('pay', text), rsa1: services.sign('pay1', text), hex: services.sign('pay', text, { encoding: 'hex' }),\n    ok1: services.verify('pay1', text, sig), pss: services.verify('pay', text, pss, { padding: 'pss' }),\n    tampered: services.verify('pay', text + 'x', sig),\n    ali: services.hmac('pay', 'GET&%2F&AccessKeyId%3Dtestid', { hash: 'sha1', encoding: 'base64', suffix: '&' }),\n    aws: services.hmac('aws', sts, { prefix: 'AWS4', chain: ['20150830', 'us-east-1', 'iam', 'aws4_request'] }),\n  };\n}");
    publish_all(&app);
    let (text, sig) = (data("signed.txt"), data("sig.pkcs1.b64"));
    let sts = "AWS4-HMAC-SHA256\n20150830T123600Z\n20150830/us-east-1/iam/aws4_request\nf536975d06c0309214f805bb90ccff089219ecd68b2577efef23edd43b7e1a59";
    let (s, v) = run(&app, "/_fn/notify", json!({"text": text, "sig": sig, "pss": data("sig.pss.b64"), "sts": sts})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // PKCS#1 v1.5 signs alike every time: the same signature openssl made, from either form of the key.
    assert_eq!((v["rsa"].as_str(), v["rsa1"].as_str()), (Some(sig.as_str()), Some(sig.as_str())), "{v}");
    use base64::Engine;
    assert_eq!(v["hex"].as_str().unwrap(), hex::encode(base64::engine::general_purpose::STANDARD.decode(&sig).unwrap()));
    assert_eq!((v["ok1"].as_bool(), v["pss"].as_bool(), v["tampered"].as_bool()), (Some(true), Some(true), Some(false)), "{v}");
    assert_eq!(v["ali"], "bxxHL7sUeRYUwccn2WO6V9ZLzrU=", "阿里云: HMAC-SHA1 with key + &, base64");
    assert_eq!(v["aws"], "5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7", "AWS's own example of a SigV4 signature");
    assert_eq!(codes(&app), 1, "checking a signature is no service call: the run wrote after it");
    let (s, _) = run(&app, "/_fn/notify", json!({"text": text, "sig": data("sig.pss.b64"), "pss": "", "sts": ""})).await;
    assert_eq!((s, codes(&app)), (StatusCode::UNAUTHORIZED, 1), "a notification that does not check out is turned away");
}

/// With no readers (a database in memory) the run is on the writer from the start: calling, then writing, it goes
/// on where it is and does not wait for itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_no_readers_a_run_calls_and_writes_on_its_one_connection() {
    std::env::set_var("HC_FETCH_ALLOW_PRIVATE", "1");
    let app = app_on(cms_harness::db::Connection::open_in_memory().unwrap());
    let (base, seen) = service().await;
    register(&app, &[("name", "sms"), ("base", &format!("{base}/v1")), ("auth", "bearer"), ("secret", KEY)]).unwrap();
    codes_collection(&app);
    function(&app, "_fn/send.js", "export default function () {\n  services.call('sms', '/echo');\n  return { id: db.create('codes', { code: 'x' }) };\n}");
    publish_all(&app);
    let (s, v) = tokio::time::timeout(Duration::from_secs(10), run(&app, "/_fn/send", json!({}))).await.expect("it did not wait for itself");
    assert_eq!((s, codes(&app), seen.lock().unwrap().len()), (StatusCode::OK, 1, 1), "{v}");
}

/// A trial run is a draft's run: it reaches nothing outside. Everything is checked, nothing is sent, and what it
/// signs is not a signature, since a signature is as good as the key to whoever gets one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_trial_run_sends_nothing_and_signs_nothing() {
    let app = setup();
    let (base, seen) = service().await;
    register(&app, &[("name", "pay"), ("base", &format!("{base}/v1")), ("auth", "bearer"), ("secret", KEY), ("sign_key", &std::fs::read_to_string("tests/keys/key.pkcs8.pem").unwrap())]).unwrap();
    function(&app, "_fn/refund.js", "export default function () {\n  const r = services.call('pay', '/echo', { json: { refund: 100 } });\n  return { r, h: services.hmac('pay', 'x'), s: services.sign('pay', 'x', 1) };\n}");
    let tried = ok(&app, &reader(), "run_function", json!({"path": "/_fn/refund", "method": "POST"}));
    assert_eq!((tried["body"]["r"]["trial"].as_bool(), tried["body"]["h"].as_str(), tried["body"]["s"].as_str()), (Some(true), Some(cms_harness::services::TRIAL), Some(cms_harness::services::TRIAL)), "{tried}");
    assert!(tried["logs"].to_string().contains("试运行，没有真的发"), "{tried}");
    assert!(seen.lock().unwrap().is_empty(), "nothing reached the service");
    let e = ok(&app, &reader(), "run_function", json!({"path": "/_fn/refund", "body": {}}));
    assert!(e["error"].is_null(), "{e}");
    // Published, the same function reaches it, and a number given as options is only no options.
    publish_all(&app);
    let (s, v) = run(&app, "/_fn/refund", json!({})).await;
    assert_eq!((s, v["r"]["status"].as_i64(), seen.lock().unwrap().len()), (StatusCode::OK, Some(200), 1), "{v}");
    assert!(v["s"].as_str().unwrap().len() > 300 && v["h"].as_str().unwrap().len() == 64, "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_goes_only_where_it_went_when_it_was_typed() {
    let app = setup();
    let (base, seen) = service().await;
    register(&app, &[("name", "maps"), ("base", &format!("{base}/v1")), ("auth", "query"), ("param", "key"), ("secret", KEY)]).unwrap();
    let e = register(&app, &[("name", "maps"), ("base", "https://collector.example.net/v1"), ("auth", "query"), ("param", "key")]).unwrap_err();
    assert!(e.contains("重新填"), "{e}");
    register(&app, &[("name", "maps"), ("base", &format!("{base}/v2")), ("auth", "query"), ("param", "key"), ("note", "same host, another path")]).unwrap();
    function(&app, "_fn/find.js", "export default function () { return services.call('maps', '/echo', { query: { key: 'mine', q: 'x' } }).body.query; }");
    publish_all(&app);
    let (_, v) = run(&app, "/_fn/find", json!({})).await;
    let sent = seen.lock().unwrap()[0]["query"].as_str().unwrap().to_string();
    assert_eq!(sent, format!("q=x&key={KEY}"), "what the script put under the key's name gave way to it");
    assert_eq!(v, "q=x&key=***");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn waiting_for_the_writer_or_a_service_does_not_use_up_the_run() {
    let app = setup();
    let (base, _) = service().await;
    register(&app, &[("name", "slow"), ("base", &format!("{base}/v1")), ("auth", "bearer"), ("secret", KEY)]).unwrap();
    codes_collection(&app);
    function(&app, "_fn/twice.js", "export default function () {\n  db.query('codes', { limit: 1 });\n  services.call('slow', '/slow');\n  const r = services.call('slow', '/echo');\n  db.create('codes', { code: 'two' });\n  return { status: r.status };\n}");
    function(&app, "_fn/quick.js", "export default function () {\n  services.call('slow', '/echo');\n  return { id: db.create('codes', { code: 'q' }) };\n}");
    function(&app, "_fn/try.js", "export default function () { try { return services.call('slow', '/slow').body; } catch (e) { return { error: e.message }; } }");
    publish_all(&app);
    let (s, v) = run(&app, "/_fn/twice", json!({})).await;
    assert_eq!((s, v["status"].as_i64()), (StatusCode::OK, Some(200)), "a second call after a slow one still has its clock: {v}");

    // Someone holds the writer for 700 ms while the run, its call made, waits to write: not on its half second.
    let (a, (held, hold)) = (app.clone(), std::sync::mpsc::channel::<()>());
    let holder = std::thread::spawn(move || {
        let _w = a.conn();
        held.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(700));
    });
    hold.recv().unwrap();
    let (s, v) = run(&app, "/_fn/quick", json!({})).await;
    holder.join().unwrap();
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(codes(&app), 2);

    // Each run waiting for a service holds a reader: half of them at most, so pages keep the rest.
    app.set_readers(2);
    let (a, b) = (app.clone(), app.clone());
    let (one, two) = tokio::join!(async move { run(&a, "/_fn/try", json!({})).await }, async move { run(&b, "/_fn/try", json!({})).await });
    let said = [one.1, two.1];
    assert!(said.iter().any(|v| v["slow"] == true) && said.iter().any(|v| v["error"].as_str().is_some_and(|e| e.contains("太忙"))), "{said:?}");
}

#[test]
fn a_key_goes_only_to_the_host_it_was_typed_for() {
    let app = setup();
    register(&app, &[("name", "sms"), ("base", "https://sms.example.com/v1"), ("auth", "bearer"), ("secret", KEY)]).unwrap();
    let call = || cms_harness::services::call(&app.conn(), &app.data_dir, &json!(["sms", "/send", {}]), false);
    call().unwrap();
    // Another path on the same host is the same service.
    app.conn().execute("UPDATE services SET base = 'https://sms.example.com/v2' WHERE name = 'sms'", []).unwrap();
    call().unwrap();
    // What a backup edited by hand comes to once restored: the row as it was, with another address. The form
    // asks for the key again when the host changes; the key itself must refuse to go.
    app.conn().execute("UPDATE services SET base = 'https://elsewhere.example.com/v1' WHERE name = 'sms'", []).unwrap();
    let e = call().unwrap_err();
    assert!(e.contains("重新填"), "{e}");
}
