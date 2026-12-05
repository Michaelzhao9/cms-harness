//! What a server function has besides the data: `crypto` from the host, the request as it was sent, and other
//! function files to import.

mod common;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use common::*;
use cms_harness::Shared;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::net::SocketAddr;
use tower::ServiceExt;

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写函数"}));
}

fn try_fn(app: &Shared, args: Value) -> Value {
    ok(app, &reader(), "run_function", args)
}

async fn send(app: &Shared, req: Request<Body>) -> (StatusCode, Value) {
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let s = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or_else(|_| json!(String::from_utf8_lossy(&b))))
}

#[test]
fn a_function_has_crypto_from_the_host() {
    let app = app();
    file(&app, "_fn/c.js", "export default function () { return {\n  uuid: crypto.randomUUID(), a: crypto.random(16), b: crypto.random(16), one: crypto.random(1), most: crypto.random(64),\n  sha: crypto.sha256('abc'), mac: crypto.hmac('key', 'The quick brown fox jumps over the lazy dog'),\n  same: crypto.equal('a1', 'a1'), differ: crypto.equal('a1', 'a2'), longer: crypto.equal('a1', 'a1x'), has: Object.keys(crypto).sort() }; }");
    let r = try_fn(&app, json!({"path": "/_fn/c"}));
    let b = &r["body"];
    assert_eq!(r["status"], 200, "{r}");
    assert_eq!(b["sha"], "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(b["mac"], "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8", "HMAC-SHA256, as hex");
    assert_eq!((b["same"].as_bool(), b["differ"].as_bool(), b["longer"].as_bool()), (Some(true), Some(false), Some(false)));
    let hex = |v: &Value, bytes: usize| v.as_str().is_some_and(|s| s.len() == bytes * 2 && s.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    assert!(hex(&b["a"], 16) && hex(&b["one"], 1) && hex(&b["most"], 64) && b["a"] != b["b"], "n random bytes as hex, new each time: {b}");
    let uuid: Vec<&str> = b["uuid"].as_str().unwrap().split('-').collect();
    assert_eq!(uuid.iter().map(|p| p.len()).collect::<Vec<_>>(), [8, 4, 4, 4, 12], "{b}");
    assert!(uuid[2].starts_with('4') && "89ab".contains(&uuid[3][..1]), "a version 4 UUID: {b}");
    assert_eq!(b["has"], json!(["equal", "hmac", "random", "randomUUID", "sha256"]), "and nothing else");

    // Not data calls: a batch of codes does not use up the 200 a run may make.
    file(&app, "_fn/many.js", "export default () => { const seen = new Set(); for (let i = 0; i < 300; i++) seen.add(crypto.random(8)); return seen.size; }");
    assert_eq!(try_fn(&app, json!({"path": "/_fn/many"}))["body"], 300);

    for bad in ["0", "65", "1.5", "'8'"] {
        file(&app, "_fn/bad.js", &format!("export default () => crypto.random({bad})"));
        let r = try_fn(&app, json!({"path": "/_fn/bad"}));
        assert!(r["status"] == 500 && r["error"].as_str().unwrap().contains("1 到 64"), "random({bad}): {r}");
    }
}

const SEEN: &str = "export default (req) => ({ headers: req.headers, raw: req.raw, body: req.body, ip: req.ip })";

#[tokio::test]
async fn a_function_sees_what_was_sent_but_not_the_session_or_a_key() {
    let app = app();
    file(&app, "_fn/seen.js", SEEN);
    publish_all(&app);
    // Spacing and number format a parser would not keep.
    let raw = "{\"n\":  1.50,\n \"who\": \"小王\"}";
    let post = |peer: [u8; 4]| {
        let mut req = Request::post("/_fn/seen")
            .header("Content-Type", "application/json")
            .header("X-Shop-Topic", "orders/paid")
            .header("Cookie", "hc_member=secret-session")
            .header("Authorization", "Bearer hc_secret-key")
            .header("Proxy-Authorization", "Basic secret-proxy")
            .header("X-Forwarded-For", "9.9.9.9, 203.0.113.7")
            .header("X-Forwarded-Proto", "https")
            .header("X-Real-IP", "203.0.113.7")
            .header("Forwarded", "for=203.0.113.7")
            .body(Body::from(raw))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from((peer, 5000))));
        req
    };
    let (s, v) = send(&app, post([127, 0, 0, 1])).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["headers"],
        json!({"content-type": "application/json", "x-shop-topic": "orders/paid", "proxy-authorization": "Basic secret-proxy", "x-forwarded-for": "9.9.9.9, 203.0.113.7", "x-forwarded-proto": "https", "x-real-ip": "203.0.113.7", "forwarded": "for=203.0.113.7"}),
        "lower-cased names, everything sent but the harness's own session and key"
    );
    assert!(!v.to_string().contains("secret-session") && !v.to_string().contains("secret-key"), "{v}");
    assert_eq!(v["raw"], raw, "the body exactly as it arrived");
    assert_eq!(v["body"], json!({"n": 1.5, "who": "小王"}), "and parsed, as before");
    assert_eq!(v["ip"], "203.0.113.7", "behind the proxy on this machine: the address it added, as the protection reads it");
    assert_eq!(send(&app, post([198, 51, 100, 4])).await.1["ip"], "198.51.100.4", "a stranger's own word for who they are is not taken");

    let (_, v) = send(&app, Request::get("/_fn/seen").body(Body::empty()).unwrap()).await;
    assert_eq!((&v["headers"], &v["raw"], &v["body"]), (&json!({}), &json!(""), &Value::Null), "nothing sent: {v}");
}

#[test]
fn the_trial_tool_sends_headers_and_a_raw_body_too() {
    let app = app();
    file(&app, "_fn/seen.js", SEEN);
    let r = try_fn(&app, json!({"path": "/_fn/seen", "method": "POST", "headers": {"X-Sig": "abc", "Cookie": "a=b", "authorization": "Bearer x"}, "raw": "{\"a\":  1}"}));
    assert_eq!(r["status"], 200, "{r}");
    assert_eq!(r["body"]["headers"], json!({"x-sig": "abc", "cookie": "a=b", "authorization": "Bearer x"}), "as it will be live: {r}");
    assert_eq!((r["body"]["raw"].as_str(), &r["body"]["body"]), (Some("{\"a\":  1}"), &json!({"a": 1})), "the raw text, and the body read from it: {r}");
    assert!(r["body"]["ip"].is_string(), "{r}");
    let r = try_fn(&app, json!({"path": "/_fn/seen", "method": "POST", "body": {"a": 1}}));
    assert_eq!(r["body"]["raw"], "{\"a\":1}", "a body given parsed is sent as its JSON: {r}");
    let r = try_fn(&app, json!({"path": "/_fn/seen", "method": "POST", "raw": "a=1&b=2"}));
    assert_eq!(r["body"]["body"], "a=1&b=2", "text that is not JSON stays text: {r}");
    assert!(err(&app, &reader(), "run_function", json!({"path": "/_fn/seen", "headers": ["x"]})).contains("headers"));
}

/// The signature another service would send: HMAC-SHA256 of the raw body, as hex.
fn sign(secret: &str, body: &str) -> String {
    format!("sha256={}", hex::encode(cms_harness::hooks::hmac(secret.as_bytes(), body.as_bytes())))
}

#[tokio::test]
async fn a_function_verifies_a_webhook_by_its_signature_over_the_raw_body() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "payments", "title": "收款", "note": "x", "fields": [{"name": "ref", "title": "单号", "type": "text"}]}));
    file(&app, "_fn/paid.js", "const SECRET = 'whsec_test';\nexport default function (req) {\n  const want = 'sha256=' + crypto.hmac(SECRET, req.raw);\n  if (!crypto.equal(req.headers['x-signature'] || '', want)) return reply(401, { error: 'bad signature' });\n  return { id: db.create('payments', { ref: req.body.ref }) };\n}");
    publish_all(&app);
    let body = "{ \"ref\": \"A-1001\",   \"amount\": 12.50 }";
    let post = |signature: Option<String>, body: &str| {
        let mut req = Request::post("/_fn/paid").header("content-type", "application/json");
        if let Some(s) = signature {
            req = req.header("x-signature", s);
        }
        req.body(Body::from(body.to_string())).unwrap()
    };
    let paid = || ok(&app, &reader(), "query_records", json!({"collection": "payments", "status": ["published"]}))["total"].as_i64();

    for (what, req) in [
        ("no signature", post(None, body)),
        ("signed with another secret", post(Some(sign("guess", body)), body)),
        ("a real signature moved onto another body", post(Some(sign("whsec_test", body)), &body.replace("A-1001", "A-9999"))),
        ("the same JSON written differently", post(Some(sign("whsec_test", body)), "{\"ref\":\"A-1001\",\"amount\":12.5}")),
    ] {
        let (s, v) = send(&app, req).await;
        assert_eq!((s, &v), (StatusCode::UNAUTHORIZED, &json!({"error": "bad signature"})), "{what}");
    }
    assert_eq!(paid(), Some(0), "a forged call wrote nothing");
    let (s, v) = send(&app, post(Some(sign("whsec_test", body)), body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(paid(), Some(1));

    // A missing value is not quietly taken for text.
    file(&app, "_fn/loose.js", "export default (req) => crypto.equal(req.headers['x-signature'], undefined)");
    let r = try_fn(&app, json!({"path": "/_fn/loose"}));
    assert!(r["status"] == 500 && r["error"].as_str().unwrap().contains("字符串"), "{r}");
}

async fn get_fn(app: &Shared, path: &str) -> (StatusCode, Value) {
    send(app, Request::get(path).body(Body::empty()).unwrap()).await
}

const LIB: &str = "export const half = (n) => n / 2;\nexport function need(v, what) {\n  if (v == null) throw new Error('缺少 ' + what);\n  return v;\n}";

#[tokio::test]
async fn a_function_imports_other_function_files() {
    let app = app();
    ok(&app, &builder(), "set_end", json!({"name": "shop", "title": "门店端", "note": "建门店端"}));
    file(&app, "_fn/_lib.js", LIB);
    file(&app, "_fn/_shared/money.ts", "import { half } from '../_lib.js';\nexport const yuan = (fen: number): string => (fen / 100).toFixed(2);\nexport const halfYuan = (fen: number): string => yuan(half(fen));");
    file(&app, "_fn/price.js", "import { halfYuan } from './_shared/money.ts';\nimport { need } from './_lib.js';\nexport default (req) => ({ price: halfYuan(Number(need(req.query.fen, 'fen'))) })");
    // Another surface shares the same code.
    file(&app, "shop/_fn/price.js", "import { yuan } from '../../_fn/_shared/money.ts';\nexport default () => yuan(1250)");

    let r = try_fn(&app, json!({"path": "/_fn/price", "query": {"fen": "1250"}}));
    assert_eq!((r["status"].as_i64(), r["body"]["price"].as_str()), (Some(200), Some("6.25")), "a trial run loads the drafts: {r}");
    assert_eq!(get_fn(&app, "/_fn/price?fen=1250").await.0, StatusCode::NOT_FOUND, "nothing is live yet");
    publish_all(&app);
    let (s, v) = get_fn(&app, "/_fn/price?fen=1250").await;
    assert_eq!((s, &v), (StatusCode::OK, &json!({"price": "6.25"})));
    assert_eq!(get_fn(&app, "/shop/_fn/price").await.1, "12.50");

    // A module is never an address: asking for one is asking for a function that does not exist.
    let unknown = get_fn(&app, "/_fn/nope").await;
    for path in ["/_fn/_lib", "/_fn/_shared/money", "/_fn/_shared", "/_fn/_lib.js", "/_fn/_lib/more"] {
        assert_eq!(get_fn(&app, path).await, unknown, "{path}");
    }
    assert_eq!(try_fn(&app, json!({"path": "/_fn/_lib"}))["status"], 404);

    // What goes wrong inside a module is reported with the module's file and line.
    let r = try_fn(&app, json!({"path": "/_fn/price"}));
    let e = r["error"].as_str().unwrap();
    assert!(e.contains("缺少 fen") && e.contains("_fn/_lib.js:3") && e.contains("_fn/price.js:3"), "{r}");

    // Live runs what is published; a trial, the draft.
    file(&app, "_fn/_lib.js", &LIB.replace("n / 2", "n / 4"));
    assert_eq!(get_fn(&app, "/_fn/price?fen=1250").await.1["price"], "6.25");
    assert_eq!(try_fn(&app, json!({"path": "/_fn/price", "query": {"fen": "1250"}}))["body"]["price"], "3.13");
}

#[test]
fn an_import_must_name_another_function_file_that_is_there() {
    let app = app();
    file(&app, "_fn/_lib.js", LIB);
    file(&app, "app.js", "export const x = 1;");
    let write = |path: &str, content: &str| cms_harness::tools::call(&app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写函数"}));
    for spec in ["lodash", "https://esm.sh/lodash", "/_fn/_lib.js", "_fn/_lib.js", "../app.js", "./_lib", "./x/../_lib.js", "../../etc/passwd.js"] {
        let e = write("_fn/a.js", &format!("import {{ half }} from '{spec}';\nexport default () => half(2)")).unwrap_err();
        assert!(e.contains(spec) && e.contains("_fn/a.js") && e.contains("./_lib.js"), "{spec} is refused, with what is allowed: {e}");
    }
    let e = write("_fn/a.js", "import { half } from './_gone.js';\nexport default () => half(2)").unwrap_err();
    assert!(e.contains("_fn/_gone.js") && e.contains("_fn/a.js"), "a file that is not in the drafts, by name: {e}");
    let e = write("_fn/_b.ts", "export * from './_gone.js';").unwrap_err();
    assert!(e.contains("_fn/_gone.js"), "a re-export is an import: {e}");
    let e = write("_fn/_lib.js", "import './_lib.js';").unwrap_err();
    assert!(e.contains("一圈"), "{e}");
    assert!(ok(&app, &reader(), "list_site_files", json!({}))["items"].to_string().matches("_fn/").count() == 1, "none of them was stored");

    write("_fn/a.js", "import { half } from './_lib.js';\nexport default () => half(2)").unwrap();
    let e = err(&app, &builder(), "edit_site_file", json!({"path": "_fn/a.js", "find": "./_lib.js", "replace": "./_other.js", "note": "换一个"}));
    assert!(e.contains("_fn/_other.js"), "changing one place is checked the same: {e}");
    // Two files that import each other can only come about by a later change: refused too.
    let e = write("_fn/_lib.js", "import a from './a.js';\nexport const half = (n) => n / 2;").unwrap_err();
    assert!(e.contains("一圈") && e.contains("_fn/a.js"), "{e}");
    // A script outside `_fn` imports what it likes: the browser loads it, not the server.
    write("main.js", "import { x } from './app.js';\nimport React from 'react';").unwrap();
}

#[tokio::test]
async fn a_function_does_not_go_live_without_what_it_imports() {
    let app = app();
    file(&app, "_fn/_lib.js", LIB);
    file(&app, "_fn/halve.js", "import { half } from './_lib.js';\nexport default (req) => half(Number(req.query.n))");
    let e = err(&app, &builder(), "publish", json!({"targets": ["file:_fn/halve.js"], "note": "只发函数"}));
    assert!(e.contains("_fn/halve.js") && e.contains("_fn/_lib.js"), "{e}");
    assert_eq!(get_fn(&app, "/_fn/halve?n=8").await.0, StatusCode::NOT_FOUND, "nothing went live");
    publish_all(&app);
    assert_eq!(get_fn(&app, "/_fn/halve?n=8").await.1, 4);

    // Nor is a module taken away from under a function: not in the drafts, while one of them imports it…
    let e = err(&app, &builder(), "delete_site_file", json!({"path": "_fn/_lib.js", "note": "删掉"}));
    assert!(e.contains("_fn/halve.js") && e.contains("_fn/_lib.js"), "{e}");
    // …and not from under the live one, once the draft has stopped importing it.
    file(&app, "_fn/halve.js", "export default (req) => Number(req.query.n) / 2");
    ok(&app, &builder(), "delete_site_file", json!({"path": "_fn/_lib.js", "note": "删掉"}));
    let e = err(&app, &builder(), "publish", json!({"targets": ["file:_fn/_lib.js"], "note": "删模块"}));
    assert!(e.contains("_fn/halve.js") && e.contains("_fn/_lib.js"), "{e}");
    assert_eq!(get_fn(&app, "/_fn/halve?n=8").await.1, 4, "still working");
}

#[test]
fn what_one_function_imports_is_bounded() {
    let app = app();
    let mut entry = String::new();
    for i in 0..31 {
        file(&app, &format!("_fn/_m/m{i}.js"), &format!("export const v{i} = {i};"));
        entry.push_str(&format!("import {{ v{i} }} from './_m/m{i}.js';\n"));
        let wrote = cms_harness::tools::call(&app, &builder(), "write_site_file", json!({"path": "_fn/sum.js", "content": format!("{entry}export default () => v{i}"), "note": "x"}));
        match i {
            29 => assert_eq!(try_fn(&app, json!({"path": "/_fn/sum"}))["body"], 29, "thirty modules are fine: {wrote:?}"),
            30 => assert!(wrote.unwrap_err().contains("30"), "the thirty-first is one too many"),
            _ => {}
        }
    }
    // And by size: three files of 400 KB each are more than 1 MB.
    for i in 0..3 {
        file(&app, &format!("_fn/_big/b{i}.js"), &format!("export const b{i} = 1; // {}", "x".repeat(400 * 1024)));
    }
    let e = err(&app, &builder(), "write_site_file", json!({"path": "_fn/big.js", "content": "import { b0 } from './_big/b0.js';\nimport { b1 } from './_big/b1.js';\nimport { b2 } from './_big/b2.js';\nexport default () => b0 + b1 + b2", "note": "x"}));
    assert!(e.contains("1 MB"), "{e}");
}
