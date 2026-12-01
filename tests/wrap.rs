//! Wrapping: a project that already exists is brought into a surface whole, adapted on the way in, and the
//! environment says by itself whether it fits (`check_end`).

mod common;

use axum::http::{header, Request, StatusCode};
use base64::Engine;
use cms_harness::auth::Scope;
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::io::Write;
use tower::ServiceExt;

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn args(end: &str, title: Option<&str>, entries: &[(&str, &[u8])]) -> Value {
    json!({ "end": end, "title": title, "zip_base64": base64::engine::general_purpose::STANDARD.encode(zip_of(entries)), "note": "把现成的项目包进来" })
}

fn wrap(app: &Shared, end: &str, title: Option<&str>, entries: &[(&str, &[u8])]) -> Value {
    ok(app, &builder(), "wrap_project", args(end, title, entries))
}

/// The draft source of a site file.
fn src(app: &Shared, path: &str) -> String {
    ok(app, &reader(), "get_site_file", json!({ "path": path }))["content"].as_str().unwrap().to_string()
}

fn has_file(app: &Shared, path: &str) -> bool {
    cms_harness::tools::call(app, &reader(), "get_site_file", json!({ "path": path })).is_ok()
}

async fn status_and_text(app: &Shared, path: &str) -> (StatusCode, String) {
    let resp = cms_harness::api::router(app.clone()).oneshot(Request::get(path).body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    (status, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

/// The problems of a check, as (kind, what it says).
fn problems(check: &Value) -> Vec<(String, String)> {
    check["problems"].as_array().unwrap().iter().map(|p| (p["kind"].as_str().unwrap().to_string(), p["what"].as_str().unwrap().to_string())).collect()
}

fn has(check: &Value, kind: &str, mention: &str) -> bool {
    problems(check).iter().any(|(k, what)| k == kind && what.contains(mention))
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n....";

// ---- bringing it in ----

#[test]
fn a_project_goes_into_its_own_end_as_drafts() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[
        ("index.html", b"<!doctype html><html lang=\"zh\"><head><title>Shop</title><link rel=\"stylesheet\" href=\"assets/app.css\"></head><body><h1>Shop</h1><script src=\"assets/app.js\"></script></body></html>"),
        ("assets/app.css", b"h1 { color: teal }"),
        ("assets/app.js", b"console.log('shop')"),
        ("logo.png", PNG),
    ]);
    assert_eq!((out["end"].as_str(), out["path"].as_str(), out["files"].as_i64()), (Some("shop"), Some("/shop/"), Some(4)), "{out}");
    assert!(src(&app, "shop/index.html").contains("<h1>Shop</h1>"));
    assert!(has_file(&app, "shop/assets/app.js") && has_file(&app, "shop/logo.png"));

    let ends = ok(&app, &reader(), "list_ends", json!({}));
    let shop = ends.as_array().unwrap().iter().find(|e| e["name"] == "shop").unwrap_or_else(|| panic!("no shop in {ends}"));
    assert_eq!((shop["title"].as_str(), shop["status"].as_str(), shop["files"].as_i64()), (Some("商店"), Some("draft"), Some(4)), "a wrap is a draft like everything else");
    assert_eq!(out["check"]["ok"], true, "a project that needs nothing passes at once: {out}");
}

#[test]
fn paths_written_from_the_root_are_moved_under_the_end() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[
        ("index.html", b"<link rel=\"stylesheet\" href=\"/assets/app.css\"><a href=\"/about\">About</a><a href=\"/shop/cart\">Cart</a><img src=\"https://img.example.com/a.png\" alt=\"\"><script type=\"module\" src=\"/assets/app.js\"></script>"),
        ("about.html", b"<h1>About</h1>"),
        ("cart.html", b"<h1>Cart</h1>"),
        ("assets/app.css", b"body { background: url(/assets/bg.png) } .a { background: url(bg.png) }"),
        ("assets/app.js", b"const logo=\"/assets/logo.png\",api='/api/items',route=\"/about\",far=\"https://x.example.com/assets/logo.png\";"),
        ("assets/bg.png", PNG),
        ("assets/logo.png", PNG),
    ]);
    let html = src(&app, "shop/index.html");
    assert!(html.contains("href=\"/shop/assets/app.css\"") && html.contains("src=\"/shop/assets/app.js\""), "{html}");
    assert!(html.contains("href=\"/shop/about\""), "a link to the project's own page: {html}");
    assert!(html.contains("href=\"/shop/cart\"") && !html.contains("/shop/shop/"), "a path already under the 端 stays: {html}");
    assert!(html.contains("https://img.example.com/a.png"), "{html}");

    let css = src(&app, "shop/assets/app.css");
    assert!(css.contains("url(/shop/assets/bg.png)") && css.contains("url(bg.png)"), "{css}");

    let js = src(&app, "shop/assets/app.js");
    assert!(js.contains("logo=\"/shop/assets/logo.png\""), "a string that is exactly one of the project's files: {js}");
    assert!(js.contains("api='/api/items'") && js.contains("route=\"/about\"") && js.contains("\"https://x.example.com/assets/logo.png\""), "anything else is left alone: {js}");
    assert!(out["adapted"]["paths"].as_i64().unwrap() >= 5, "{out}");
}

#[test]
fn the_built_output_goes_in_and_the_rest_is_reported() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[
        ("myapp/package.json", b"{\"scripts\":{\"build\":\"vite build\"}}"),
        ("myapp/index.html", b"<script type=\"module\" src=\"/src/main.tsx\"></script>"),
        ("myapp/src/main.tsx", b"export {}"),
        ("myapp/src/App.tsx", b"export {}"),
        ("myapp/server/index.py", b"print('hi')"),
        ("myapp/node_modules/x/index.js", b"module.exports = 1"),
        ("myapp/.env", b"SECRET=1"),
        ("myapp/dist/index.html", b"<h1>built</h1><script type=\"module\" src=\"/assets/a.js\"></script>"),
        ("myapp/dist/assets/a.js", b"console.log(1)"),
    ]);
    assert_eq!((out["root"].as_str(), out["files"].as_i64()), (Some("myapp/dist/"), Some(2)), "{out}");
    assert!(src(&app, "shop/index.html").contains("built"));
    assert!(has_file(&app, "shop/assets/a.js"));
    assert!(!has_file(&app, "shop/src/main.tsx") && !has_file(&app, "shop/node_modules/x/index.js"));

    let left = out["left_out"].to_string();
    assert!(left.contains("src/") && left.contains("server/") && left.contains("package.json"), "what stayed outside is named: {left}");
    assert!(!left.contains("node_modules") && !left.contains(".env"), "dependencies and dot files are not worth a line: {left}");
    assert_eq!(out["left_out"].as_array().unwrap().iter().find(|l| l["path"] == "src/").unwrap()["files"], 2);
}

#[tokio::test]
async fn server_code_beside_the_pages_stays_out_and_is_named() {
    let app = app();
    let out = wrap(&app, "studio", Some("工作室"), &[
        ("studio/index.html", b"<h1>Studio</h1><script src=\"app.js\"></script>"),
        ("studio/app.js", b"import './lib/util.js'; fetch('data/work.json')"),
        ("studio/lib/util.js", b"export const u = 1"),
        ("studio/data/work.json", b"[]"),
        ("studio/server.js", b"const express = require('express'); require('./api/contact.js'); require('./routes/contact.js'); express().listen(3000)"),
        ("studio/api/contact.js", b"module.exports = (req, res) => res.json({ ok: true })"),
        ("studio/routes/contact.js", b"module.exports = (req, res) => res.json({ ok: true })"),
        ("studio/config.json", b"{\"db_password\": \"x\"}"),
        ("studio/package.json", b"{\"main\": \"server.js\", \"dependencies\": {\"express\": \"4\"}}"),
        ("studio/README.md", b"Run it with node server.js"),
    ]);
    for kept in ["studio/index.html", "studio/app.js", "studio/lib/util.js", "studio/data/work.json"] {
        assert!(has_file(&app, kept), "{kept} is what the pages use: {out}");
    }
    let left = format!("{}{}", out["left_out"], out["skipped"]);
    for gone in ["server.js", "api/contact.js", "routes/contact.js", "config.json", "package.json", "README.md"] {
        assert!(!has_file(&app, &format!("studio/{gone}")), "{gone} is not for browsers: {out}");
        assert!(left.contains(gone), "{gone} is named: {left}");
    }
    publish_all(&app);
    assert_eq!(status_and_text(&app, "/studio/server.js").await.0, StatusCode::NOT_FOUND);
}

#[test]
fn a_form_that_sends_where_nothing_takes_it_is_a_problem() {
    let app = app();
    let out = wrap(&app, "studio", Some("工作室"), &[(
        "index.html",
        b"<form action=\"/api/contact\" method=\"post\"><input name=\"email\"></form>\
          <form action=\"/studio/search\"><input name=\"q\"></form>\
          <form id=\"by-script\"><input name=\"x\"></form>\
          <form action=\"/api/v1/members/login\" method=\"post\"></form>",
    )]);
    let check = &out["check"];
    assert!(has(check, "form", "/api/contact"), "{check}");
    assert!(has(check, "form", "/studio/search"), "{check}");
    assert_eq!(problems(check).iter().filter(|(k, _)| k == "form").count(), 2, "a form with no address is sent by its script: {check}");

    ok(&app, &builder(), "write_site_file", json!({ "path": "studio/_fn/contact.js", "content": "export default (req) => ({ ok: true })", "note": "留言" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "studio/search.html", "content": "<h1>搜索</h1>", "note": "搜索" }));
    ok(&app, &builder(), "edit_site_file", json!({ "path": "studio/index.html", "find": "/api/contact", "replace": "/studio/_fn/contact", "note": "改" }));
    let check = ok(&app, &reader(), "check_end", json!({ "end": "studio" }));
    assert!(!problems(&check).iter().any(|(k, _)| k == "form"), "{check}");
}

#[test]
fn what_cannot_go_in_is_left_out_and_named_instead_of_refusing_the_project() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[
        ("index.html", b"<h1>hi</h1>"),
        ("style.css", b"h1 { color: red }"),
        ("manual.exe", b"MZ.."),
        ("my file.png", PNG),
    ]);
    assert_eq!(out["files"], 2, "{out}");
    let skipped = out["skipped"].to_string();
    assert!(skipped.contains("manual.exe") && skipped.contains("my file.png"), "{skipped}");
    assert!(has_file(&app, "shop/style.css"));
}

#[tokio::test]
async fn a_page_with_curly_braces_of_its_own_is_served_as_it_is() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[("index.html", b"<div id=\"app\">{{ message }} {% if x %}</div>")]);
    assert_eq!(out["adapted"]["raw_pages"], 1, "{out}");
    publish_all(&app);
    let (status, page) = status_and_text(&app, "/shop/").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("{{ message }} {% if x %}"), "another framework's braces are not this server's template: {page}");
}

#[test]
fn inline_scripts_move_into_files_because_the_site_never_runs_inline_script() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[(
        "index.html",
        b"<h1>hi</h1><script>window.started = 1</script><script type=\"application/ld+json\">{\"a\":1}</script><script type=\"module\">import './a.js'</script><script src=\"a.js\"></script>",
    ), ("a.js", b"export {}")]);
    let html = src(&app, "shop/index.html");
    assert!(!html.contains("window.started"), "{html}");
    assert!(html.contains("<script src=\"/shop/index.inline-1.js\"></script>"), "{html}");
    assert!(html.contains("<script type=\"module\" src=\"/shop/index.inline-2.js\"></script>"), "{html}");
    assert!(html.contains("<script type=\"application/ld+json\">{\"a\":1}</script>"), "data is not script: {html}");
    assert_eq!(src(&app, "shop/index.inline-1.js"), "window.started = 1");
    assert_eq!(out["adapted"]["inline_scripts"], 2, "{out}");
    assert_eq!(out["check"]["ok"], true, "{out}");
}

#[tokio::test]
async fn a_project_that_routes_itself_answers_every_address_with_its_home_page() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[
        ("index.html", b"<div id=\"root\"></div><script type=\"module\" src=\"/assets/app.js\"></script>"),
        ("assets/app.js", b"window.history.pushState({}, '', '/orders/12')"),
    ]);
    assert_eq!(out["adapted"]["fallback"], true, "{out}");
    publish_all(&app);
    let (status, page) = status_and_text(&app, "/shop/orders/12").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("id=\"root\""), "{page}");
    assert_eq!(status_and_text(&app, "/shop/assets/missing.js").await.0, StatusCode::NOT_FOUND, "a file that is not there is still not there");
    assert_eq!(status_and_text(&app, "/elsewhere/orders").await.0, StatusCode::NOT_FOUND, "only inside the 端");
}

#[test]
fn wrapping_again_replaces_the_old_build_and_keeps_what_was_added_here() {
    let app = app();
    wrap(&app, "shop", Some("商店"), &[("index.html", b"<script src=\"assets/a-111.js\"></script>"), ("assets/a-111.js", b"console.log(1)")]);
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/_fn/hello.js", "content": "export default function () { return { hi: 1 } }", "note": "接口" }));
    publish_all(&app);

    let mut again = args("shop", None, &[("index.html", b"<script src=\"assets/a-222.js\"></script>"), ("assets/a-222.js", b"console.log(2)")]);
    again["replace"] = json!(true);
    let out = ok(&app, &builder(), "wrap_project", again);
    assert_eq!(out["deleted"], 1, "{out}");
    let files = ok(&app, &reader(), "list_site_files", json!({}));
    let status = |p: &str| files.as_array().unwrap().iter().find(|f| f["path"] == p).map(|f| f["status"].as_str().unwrap().to_string());
    assert_eq!(status("shop/assets/a-111.js").as_deref(), Some("deleting"));
    assert_eq!(status("shop/_fn/hello.js").as_deref(), Some("published"), "functions written here are not part of the build");
    assert_eq!(status("shop/assets/a-222.js").as_deref(), Some("draft"));
}

#[test]
fn a_new_end_needs_a_title_and_the_site_itself_takes_a_project_as_it_is() {
    let app = app();
    let e = err(&app, &builder(), "wrap_project", args("shop", None, &[("index.html", b"<h1>hi</h1>")]));
    assert!(e.contains("title"), "{e}");
    assert!(!has_file(&app, "shop/index.html"), "nothing is written when the 端 cannot be made");

    let out = wrap(&app, "", None, &[("index.html", b"<link rel=\"stylesheet\" href=\"/assets/app.css\">"), ("assets/app.css", b"h1{}")]);
    assert_eq!((out["path"].as_str(), out["adapted"]["paths"].as_i64()), (Some("/"), Some(0)), "{out}");
    assert!(src(&app, "index.html").contains("href=\"/assets/app.css\""));

    let e = err(&app, &reader(), "wrap_project", args("docs", Some("文档"), &[("index.html", b"<h1>hi</h1>")]));
    assert!(e.contains("structure"), "{e}");
    let e = err(&app, &builder(), "wrap_project", json!({ "end": "docs", "title": "文档", "zip_base64": "bm90IGEgemlw", "note": "x" }));
    assert!(e.contains("zip"), "{e}");
}

#[tokio::test]
async fn a_raw_zip_wraps_over_http() {
    let app = app();
    let key = key(&app, &[Scope::Read, Scope::Structure]);
    let body = zip_of(&[("index.html", b"<h1>docs</h1>")]);
    let req = Request::post("/api/v1/ends/wrap?end=docs&title=%E6%96%87%E6%A1%A3&note=wrap")
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .body(axum::body::Body::from(body))
        .unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let out: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!((out["result"]["end"].as_str(), out["result"]["files"].as_i64()), (Some("docs"), Some(1)), "{out}");
    assert!(src(&app, "docs/index.html").contains("docs"));
}

// ---- does it fit ----

#[test]
fn the_check_names_everything_that_is_not_inside_yet() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[
        ("index.html", b"<!doctype html><html lang=\"zh\"><head><title>Shop</title>\
<script src=\"https://cdn.example.com/lib.js\"></script>\
<link rel=\"stylesheet\" href=\"https://fonts.example.com/css?family=A\">\
</head><body><h1>Shop</h1><img src=\"/assets/missing.png\" alt=\"\"><button onclick=\"go()\">Go</button>\
<a href=\"/nowhere.html\">x</a><iframe src=\"https://video.example.com/embed/1\"></iframe>\
<script type=\"module\" src=\"/assets/app.js\"></script></body></html>"),
        ("assets/app.js", b"import React from \"react\";\nimport \"./missing.js\";\nimport \"./style.css\";\n\
const icon = \"/assets/gone.svg\";\n\
fetch(\"/api/orders\").then(r => r.json());\n\
axios.post(\"https://api.example.com/users\", {});\n"),
        ("assets/style.css", b".a { background: url(nope.png) }"),
    ]);
    let check = &out["check"];
    assert_eq!(check["ok"], false, "{check}");
    assert!(has(check, "outside_script", "https://cdn.example.com"), "{check}");
    assert!(has(check, "outside_style", "https://fonts.example.com"), "{check}");
    assert!(has(check, "outside_frame", "https://video.example.com"), "{check}");
    assert!(has(check, "missing_file", "/shop/assets/missing.png"), "{check}");
    assert!(has(check, "missing_file", "/shop/assets/gone.svg") || has(check, "missing_file", "/assets/gone.svg"), "{check}");
    assert!(has(check, "missing_file", "nope.png"), "{check}");
    assert!(has(check, "broken_link", "/shop/nowhere.html"), "{check}");
    assert!(has(check, "inline_handler", "onclick"), "{check}");
    assert!(has(check, "backend", "/api/orders"), "{check}");
    assert!(has(check, "outside_call", "https://api.example.com"), "{check}");
    assert!(has(check, "bare_import", "react"), "{check}");
    assert!(has(check, "missing_import", "./missing.js"), "{check}");
    assert!(has(check, "not_script", "./style.css"), "{check}");
    for p in check["problems"].as_array().unwrap() {
        assert!(p["file"].as_str().is_some_and(|f| f.starts_with("shop/")) && !p["fix"].as_str().unwrap_or_default().is_empty(), "every problem says where and what to do: {p}");
    }

    // The same answer when asked again, by a key that may only read.
    let again = ok(&app, &reader(), "check_end", json!({ "end": "shop" }));
    assert_eq!(again["problems"].as_array().unwrap().len(), check["problems"].as_array().unwrap().len(), "{again}");
}

#[test]
fn mending_what_the_check_names_makes_it_pass() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[
        ("index.html", b"<h1>Shop</h1><script type=\"module\" src=\"app.js\"></script>"),
        ("app.js", b"import { h } from \"preact\";\nfetch(\"/api/orders\");\n"),
    ]);
    assert!(has(&out["check"], "backend", "/api/orders") && has(&out["check"], "bare_import", "preact"), "{out}");

    // What the builder does next: the system's back end answers the address as the page calls it, the package gets
    // an address. The project's own script is not touched.
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/_fn/orders.js", "content": "export default function () { return [] }", "note": "订单接口" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/routes.json", "content": r#"[{"method": "GET", "path": "/api/orders", "fn": "orders"}]"#, "note": "订单接口" }));
    ok(&app, &builder(), "set_site_settings", json!({ "import_map": { "imports": { "preact": "https://esm.sh/preact@10" } }, "note": "preact" }));
    let check = ok(&app, &reader(), "check_end", json!({ "end": "shop" }));
    assert_eq!(check["ok"], true, "{check}");
    assert_eq!(check["problems"], json!([]));
}

#[test]
fn an_end_without_a_home_page_or_that_does_not_exist_is_said_so() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[("about.html", b"<h1>About</h1>")]);
    assert!(has(&out["check"], "entry", "index.html"), "{out}");

    let e = err(&app, &reader(), "check_end", json!({ "end": "nothere" }));
    assert!(e.contains("nothere"), "{e}");

    // The site itself is checked with an empty name.
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>home</h1><img src=\"/x.png\" alt=\"\">", "note": "首页" }));
    let check = ok(&app, &reader(), "check_end", json!({ "end": "" }));
    assert!(has(&check, "missing_file", "/x.png"), "{check}");
    assert!(!problems(&check).iter().any(|(_, what)| what.contains("shop/")), "the site's check stays out of the other 端: {check}");
}

#[test]
fn calls_to_the_projects_own_back_end_are_left_as_they_are_and_answered_by_the_system() {
    let app = app();
    let js = "fetch(\"/api/todos\").then(r => r.json());\n\
fetch(`/api/todos/${id}/toggle`, { method: \"POST\" });\n\
const http = axios.create({ baseURL: \"/api\" });\n\
http.get(\"/todos\");\n\
router.get(\"/about\", show);\n\
fetch(\"/api/v1/content/news\");\n\
fetch(\"/data/list.json\");\n";
    let out = wrap(&app, "shop", Some("商店"), &[("index.html", b"<script type=\"module\" src=\"app.js\"></script>"), ("app.js", js.as_bytes()), ("data/list.json", b"[]")]);
    let now = src(&app, "shop/app.js");
    // The front end stays as it is: the back end grows to fit it.
    assert!(now.contains("fetch(\"/api/todos\")") && now.contains("fetch(`/api/todos/${id}/toggle`") && now.contains("baseURL: \"/api\""), "{now}");
    assert!(now.contains("fetch(\"/api/v1/content/news\")"), "the environment's own API is already here: {now}");
    assert!(now.contains("fetch(\"/shop/data/list.json\")"), "a file is a file: {now}");

    // The check asks for a route in the system's back end, and shows the call as it stands in the script.
    let check = &out["check"];
    let p = check["problems"].as_array().unwrap().iter().find(|p| p["kind"] == "backend" && p["at"] == "/api/todos").unwrap_or_else(|| panic!("{check}"));
    assert!(p["fix"].as_str().unwrap().contains("_server/routes.json") && p["fix"].as_str().unwrap().contains("页面不改"), "{p}");
    assert!(p["near"].as_str().unwrap().contains("fetch(\"/api/todos\").then"), "{p}");
    // What cannot be told apart from a page of the app is said, and does not stand in the way.
    assert!(check["unsure"].to_string().contains("/todos"), "{check}");

    // Routed in the back end, the calls are answered.
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/_fn/todos.js", "content": "export default function (req) { return { id: req.params.id ?? null } }", "note": "清单" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/routes.json", "content": r#"[{"method": "GET", "path": "/api/todos", "fn": "todos"}, {"method": "POST", "path": "/api/todos/:id/toggle", "fn": "todos"}]"#, "note": "清单" }));
    let again = ok(&app, &reader(), "check_end", json!({ "end": "shop" }));
    assert!(!again["problems"].as_array().unwrap().iter().any(|p| p["kind"] == "backend"), "{again}");

    // One function answers its address and everything below it.
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/_fn/api.js", "content": "export default function (req) { return { path: req.path, method: req.method } }", "note": "接口" }));
    let run = ok(&app, &reader(), "run_function", json!({ "path": "/shop/_fn/api/todos/12/toggle", "method": "POST" }));
    assert_eq!((run["status"].as_i64(), run["body"]["path"].as_str(), run["file"].as_str()), (Some(200), Some("/shop/_fn/api/todos/12/toggle"), Some("shop/_fn/api.js")), "{run}");

    // A function of its own for a deeper address wins over the one above it.
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/_fn/api/todos.js", "content": "export default function () { return { deeper: true } }", "note": "清单接口" }));
    assert_eq!(ok(&app, &reader(), "run_function", json!({ "path": "/shop/_fn/api/todos/12" }))["body"]["deeper"], true);
    assert_eq!(ok(&app, &reader(), "run_function", json!({ "path": "/shop/_fn/api/users" }))["file"], "shop/_fn/api.js");
    assert_eq!(ok(&app, &reader(), "run_function", json!({ "path": "/shop/_fn/api.js" }))["status"], 404, "a function's source is never an address");
}

#[test]
fn a_project_that_routes_itself_must_know_where_it_lives() {
    let app = app();
    let page: &[u8] = b"<div id=\"root\"></div><script type=\"module\" src=\"/assets/app.js\"></script>";
    // Built for the root of a site, put under /shop/: its own router will not find its pages there.
    let out = wrap(&app, "shop", Some("商店"), &[("index.html", page), ("assets/app.js", b"const at = location.pathname; history.pushState({}, '', '/orders')")]);
    assert!(has(&out["check"], "base", "/shop/"), "{out}");
    assert_eq!(out["check"]["ok"], false);
    let p = out["check"]["problems"].as_array().unwrap().iter().find(|p| p["kind"] == "base").unwrap();
    assert!(p["fix"].as_str().unwrap().contains("/shop/"), "the fix names the address to build for: {p}");

    // Built for /shop/: nothing to say.
    let out = wrap(&app, "shop", None, &[("index.html", page), ("assets/app.js", b"const base = \"/shop\"; history.pushState({}, '', base + '/orders')")]);
    assert_eq!(out["check"]["ok"], true, "{out}");
    assert_eq!(out["adapted"]["fallback"], true);

    // Routing behind a # needs neither a base nor a page that answers for every address.
    let out = wrap(&app, "docs", Some("文档"), &[("index.html", page), ("assets/app.js", b"const at = location.hash.slice(1); history.pushState({}, '', '#/orders')")]);
    assert_eq!((out["check"]["ok"].as_bool(), out["adapted"]["fallback"].as_bool()), (Some(true), Some(false)), "{out}");

    // As the site itself it lives at the root it was built for.
    let out = wrap(&app, "", None, &[("index.html", page), ("assets/app.js", b"const at = location.pathname; history.pushState({}, '', '/orders')")]);
    assert_eq!((out["check"]["ok"].as_bool(), out["adapted"]["fallback"].as_bool()), (Some(true), Some(true)), "{out}");
}

#[test]
fn strings_in_a_script_are_found_by_reading_it_as_a_script() {
    let app = app();
    // An escape inside a string, quotes inside a regular expression and a comment: none of them is a string's edge.
    let js = "const s = \"a\\nb\"; fetch(`/api/todos`); const logo = \"/logo.png\"; const re = /[\"'`]/g; /* it's */ const base = `/shop`; history.pushState({}, '', base);";
    let out = wrap(&app, "shop", Some("商店"), &[("index.html", b"<script type=\"module\" src=\"app.js\"></script>"), ("app.js", js.as_bytes()), ("logo.png", PNG)]);
    let now = src(&app, "shop/app.js");
    assert!(now.contains("fetch(`/api/todos`)") && now.contains("logo = \"/shop/logo.png\""), "{now}");
    assert!(now.contains("const s = \"a\\nb\";") && now.contains("const re = /[\"'`]/g; /* it's */ const base = `/shop`;"), "nothing else is touched: {now}");
    assert!(!has(&out["check"], "base", "/shop/"), "it names its own address, so it was built for it: {out}");
}

#[tokio::test]
async fn in_the_draft_preview_a_project_that_routes_itself_sees_the_address_it_will_have_when_live() {
    let app = app();
    wrap(&app, "shop", Some("商店"), &[
        ("index.html", b"<head><link rel=\"stylesheet\" href=\"app.css\"></head><div id=\"root\"></div><img src=\"./logo.png\" alt=\"\"><script type=\"module\" src=\"/assets/app.js\"></script>"),
        ("assets/app.js", b"const base = '/shop'; history.pushState({}, '', base + '/orders')"),
        ("app.css", b"h1{}"), ("logo.png", PNG),
    ]);
    ok(&app, &builder(), "write_site_file", json!({ "path": "plain/index.html", "content": "<head></head><img src=\"a.png\" alt=\"\">", "note": "别的页面" }));
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;

    // The preview's script is told to move the frame's address, and what the page wrote relative to itself is
    // made absolute first, so it still loads the drafts from under the preview.
    let (status, _, page) = get_with(&app, &format!("{base}/shop/orders/12"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("data-hc-live"), "{page}");
    assert!(page.contains(&format!("href=\"{base}/shop/orders/app.css\"")), "relative to the address asked for, as it would be when live: {page}");
    assert!(page.contains(&format!("src=\"{base}/shop/orders/./logo.png\"")) && page.contains(&format!("src=\"{base}/shop/assets/app.js\"")), "{page}");
    let (_, _, home) = get_with(&app, &format!("{base}/shop/"), None).await;
    assert!(home.contains("data-hc-live") && home.contains(&format!("href=\"{base}/shop/app.css\"")), "{home}");

    // Any other page is left exactly as it was.
    let (_, _, plain) = get_with(&app, &format!("{base}/plain/"), None).await;
    assert!(!plain.contains("data-hc-live") && plain.contains("src=\"a.png\""), "{plain}");
}

#[test]
fn a_file_is_mended_in_place_without_writing_all_of_it_again() {
    let app = app();
    wrap(&app, "shop", Some("商店"), &[("index.html", b"<script type=\"module\" src=\"app.js\"></script>"), ("app.js", b"const a = load(\"https://api.example.com/users\");\nconst b = load(\"https://api.example.com/users\");\nconst c = 1;\n")]);
    let e = err(&app, &builder(), "edit_site_file", json!({ "path": "shop/app.js", "find": "nothing like this", "replace": "x", "note": "改" }));
    assert!(e.contains("find"), "{e}");
    let e = err(&app, &builder(), "edit_site_file", json!({ "path": "shop/app.js", "find": "https://api.example.com/users", "replace": "/shop/_fn/users", "note": "改" }));
    assert!(e.contains('2'), "it says how many places match: {e}");
    assert!(src(&app, "shop/app.js").contains("https://api.example.com"), "nothing is written when the place is not one");

    let out = ok(&app, &builder(), "edit_site_file", json!({ "path": "shop/app.js", "find": "const c = 1;", "replace": "const c = 2;", "note": "改" }));
    assert_eq!(out["replaced"], 1, "{out}");
    let out = ok(&app, &builder(), "edit_site_file", json!({ "path": "shop/app.js", "find": "https://api.example.com/users", "replace": "/shop/_fn/users", "all": true, "note": "改" }));
    assert_eq!(out["replaced"], 2, "{out}");
    let now = src(&app, "shop/app.js");
    assert!(now.contains("const c = 2;") && now.matches("load(\"/shop/_fn/users\")").count() == 2, "{now}");

    // The result is checked like any write.
    let e = err(&app, &builder(), "edit_site_file", json!({ "path": "shop/app.js", "find": "const c = 2;", "replace": "const c = ;", "note": "改" }));
    assert!(e.contains("shop/app.js"), "{e}");
    assert!(err(&app, &reader(), "edit_site_file", json!({ "path": "shop/app.js", "find": "a", "replace": "b", "note": "改" })).contains("structure"));
}

// ---- from the admin ----

/// A multipart POST with the session cookie. Parts are `(name, Some(filename), bytes)` for files, `(name, None, text)` for fields.
async fn post_multipart(app: &Shared, path: &str, cookie: &str, parts: &[(&str, Option<&str>, &[u8])]) -> (StatusCode, String) {
    let boundary = "XBOUNDARYX";
    let mut body = vec![];
    for (name, file, bytes) in parts {
        let disposition = match file {
            Some(f) => format!("form-data; name=\"{name}\"; filename=\"{f}\"\r\nContent-Type: application/octet-stream"),
            None => format!("form-data; name=\"{name}\""),
        };
        body.extend(format!("--{boundary}\r\nContent-Disposition: {disposition}\r\n\r\n").as_bytes());
        body.extend(*bytes);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").as_bytes());
    let req = Request::post(path).header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}")).header(header::COOKIE, cookie);
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status();
    (status, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

#[tokio::test]
async fn a_builder_hands_a_project_over_on_the_new_surface_page_and_sees_how_it_fits() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    let (_, _, new) = get_with(&app, "/admin/new/end", Some(&s.0)).await;
    assert!(new.contains("action=\"/admin/env/wrap\"") && new.contains("enctype=\"multipart/form-data\""), "the hand-over form is on the page");
    assert!(get_with(&app, "/admin/basics", Some(&s.0)).await.2.contains("href=\"/admin/env/fit?end=\""), "the site itself can be checked too");

    let zip = zip_of(&[
        ("proj/src/main.ts", b"export {}"),
        ("proj/dist/index.html", b"<h1>Shop</h1><script type=\"module\" src=\"/assets/app.js\"></script>"),
        ("proj/dist/assets/app.js", b"fetch(\"/api/orders\")"),
    ]);
    // Without the form's token nothing is taken in.
    let (status, _) = post_multipart(&app, "/admin/env/wrap", &s.0, &[("end", None, b"shop"), ("title", None, "商店".as_bytes()), ("file", Some("proj.zip"), &zip)]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!has_file(&app, "shop/index.html"));

    let (status, page) = post_multipart(&app, "/admin/env/wrap", &s.0, &[("csrf", None, s.1.as_bytes()), ("end", None, b"shop"), ("title", None, "商店".as_bytes()), ("file", Some("proj.zip"), &zip)]).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    // Templates write a slash in text as an entity.
    let page = page.replace("&#x2f;", "/");
    assert!(has_file(&app, "shop/index.html") && has_file(&app, "shop/assets/app.js"));
    assert!(page.contains("商店") && page.contains("/shop/"), "{page}");
    assert!(page.contains("src/"), "what stayed outside is on the page: {page}");
    assert!(page.contains("/api/orders") && page.contains("shop/assets/app.js"), "what is still missing, and where: {page}");
    // Posted with the session's form token, never carried in an address: a link someone else wrote must not be
    // able to put words into the chat box.
    assert!(page.contains("name=\"text\" value=\"") && page.contains("check_end") && !page.contains("ask="), "one click hands the rest to the chat: {page}");

    // The same picture later, from the surface's own page.
    let (_, _, basics) = get_with(&app, "/admin/e/shop/basics", Some(&s.0)).await;
    assert!(basics.contains("href=\"/admin/env/fit?end=shop\""), "{basics}");
    let (status, _, fit) = get_with(&app, "/admin/env/fit?end=shop", Some(&s.0)).await;
    let fit = fit.replace("&#x2f;", "/");
    assert_eq!(status, StatusCode::OK);
    assert!(fit.contains("/api/orders") && !fit.contains("src/"), "the check, without the report of the hand-over: {fit}");
    assert_eq!(get_with(&app, "/admin/env/fit?end=nothere", Some(&s.0)).await.0, StatusCode::NOT_FOUND);

    // Once nothing is missing the page says so and offers nothing to mend.
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/assets/app.js", "content": "console.log(1)", "note": "不调后端了" }));
    let (_, _, fit) = get_with(&app, "/admin/env/fit?end=shop", Some(&s.0)).await;
    let fit = fit.replace("&#x2f;", "/");
    assert!(!fit.contains("check_end") && !fit.contains("/api/orders"), "{fit}");
}

#[tokio::test]
async fn an_editor_sees_the_check_but_cannot_hand_a_project_over() {
    let app = app();
    let s = admin_session(&app, "editor").await;
    assert_eq!(get_with(&app, "/admin/new/end", Some(&s.0)).await.0, StatusCode::NOT_FOUND, "no page to make a surface on");
    let zip = zip_of(&[("index.html", b"<h1>hi</h1>")]);
    let (status, _) = post_multipart(&app, "/admin/env/wrap", &s.0, &[("csrf", None, s.1.as_bytes()), ("end", None, b"shop"), ("title", None, b"Shop"), ("file", Some("p.zip"), &zip)]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!has_file(&app, "shop/index.html"));
    assert_eq!(get_with(&app, "/admin/env/fit?end=", Some(&s.0)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn the_fit_page_is_in_english_for_an_admin_who_reads_english() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    post_form(&app, "/admin/settings/appearance", Some(&s), &[("lang", "en")]).await;
    let zip = zip_of(&[
        ("proj/src/main.ts", b"export {}"),
        ("proj/dist/index.html", b"<a href=\"/gone.html\">x</a><div onclick=\"x()\">{{ a }}</div><script>var a = 1</script><script type=\"module\" src=\"/assets/app.js\"></script>"),
        ("proj/dist/assets/app.js", b"import 'vue'; history.pushState({}, '', '/a'); fetch(\"/api/orders\"); fetch('https://api.example.com/x')"),
        ("proj/dist/notes.docx", b"PK.."),
    ]);
    let (status, page) = post_multipart(&app, "/admin/env/wrap", &s.0, &[("csrf", None, s.1.as_bytes()), ("end", None, b"shop"), ("title", None, b"Shop"), ("file", Some("proj.zip"), &zip)]).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("<html lang=\"en\">"));
    let left: Vec<String> = page.replace("测试站", "").replace("语言 / Language", "").replace(">中文<", "><").split(['<', '>', '"']).filter(|piece| piece.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))).map(String::from).collect();
    assert_eq!(left, Vec::<String>::new(), "the fit page still shows Chinese");
    for path in ["/admin/new/end", "/admin/new/content", "/admin/e/shop/basics", "/admin/basics"] {
        let (status, _, page) = get_with(&app, path, Some(&s.0)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let left: Vec<String> = page.replace("测试站", "").replace("语言 / Language", "").replace(">中文<", "><").split(['<', '>', '"']).filter(|piece| piece.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))).map(String::from).collect();
        assert_eq!(left, Vec::<String>::new(), "{path} still shows Chinese");
    }
}

#[test]
fn an_end_that_is_only_an_api_has_no_home_page_to_miss() {
    let app = app();
    ok(&app, &builder(), "set_end", json!({ "name": "devices", "title": "设备接口", "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "devices/_fn/ping.js", "note": "x", "content": "export default function () { return { ok: true }; }" }));
    let check = ok(&app, &reader(), "check_end", json!({ "end": "devices" }));
    assert!(!has(&check, "entry", "index.html"), "{check}");
    assert!(check["notes"].to_string().contains("函数"), "it says why there is no page to look at: {check}");
    // An end with nothing in it at all is still missing its home page.
    ok(&app, &builder(), "set_end", json!({ "name": "empty", "title": "空", "note": "x" }));
    assert!(has(&ok(&app, &reader(), "check_end", json!({ "end": "empty" })), "entry", "index.html"));
}

// ---- into a system other than site ----

/// A project goes into the system named: by the tools API, by the raw-zip address and by the new-surface page of
/// that system. Nothing of it lands in `site`.
#[tokio::test]
async fn a_project_is_taken_into_another_system() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    ok(&app, &builder(), "create_system", json!({ "name": "shop", "title": "小店", "note": "x" }));
    let in_sys = |sys: &str, path: &str| cms_harness::tools::call(&app, &reader(), "get_site_file", json!({ "system": sys, "path": path })).is_ok();
    let key = key(&app, &[Scope::Read, Scope::Structure]);
    // The tools API.
    let mut a = args("one", Some("一"), &[("index.html", b"<h1>one</h1>")]);
    a["system"] = json!("shop");
    let (status, out) = post_json(&app, "/api/v1/tools/wrap_project", Some(&key), a).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    // The raw zip.
    let req = Request::post("/api/v1/ends/wrap?system=shop&end=two&title=%E4%BA%8C&note=wrap")
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .body(axum::body::Body::from(zip_of(&[("index.html", b"<h1>two</h1>")])))
        .unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    // The new-surface page of system shop.
    let zip = zip_of(&[("index.html", b"<h1>three</h1>")]);
    let (status, page) = post_multipart(&app, "/admin/env/wrap?system=shop", &s.0, &[("csrf", None, s.1.as_bytes()), ("end", None, b"three"), ("title", None, "三".as_bytes()), ("file", Some("p.zip"), &zip)]).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    for end in ["one", "two", "three"] {
        let path = format!("{end}/index.html");
        assert!(in_sys("shop", &path) && !in_sys("site", &path), "{end}");
    }
}
