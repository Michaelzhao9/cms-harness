//! Wrapping: a project that already exists is brought into a surface whole, every file as it came, and the
//! environment says by itself whether it fits (`check_end`). What it needs of the place it lives in is done when
//! it is served, never to what is stored.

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
    let (status, _, body) = served(app, None, path).await;
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// A live answer at `path`, on `host` when given: status, policy, body.
async fn served(app: &Shared, host: Option<&str>, path: &str) -> (StatusCode, String, Vec<u8>) {
    let mut req = Request::get(path);
    if let Some(h) = host {
        req = req.header(header::HOST, h);
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let csp = resp.headers().get(header::CONTENT_SECURITY_POLICY).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    (status, csp, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

/// How a browser names one inline script in a policy.
fn sha(code: &str) -> String {
    use sha2::Digest;
    format!("'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(code.as_bytes())))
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

#[tokio::test]
async fn paths_written_from_the_root_find_the_ends_own_files_when_served_and_are_never_rewritten() {
    let app = app();
    let index: &[u8] = b"<link rel=\"stylesheet\" href=\"/assets/app.css\"><a href=\"/about\">About</a><a href=\"/shop/cart\">Cart</a><a href=\"/contact\">Site</a><img src=\"https://img.example.com/a.png\" alt=\"\"><script type=\"module\" src=\"/assets/app.js\"></script>";
    let css: &[u8] = b"body { background: url(/assets/bg.png) } .a { background: url(bg.png) }";
    let js: &[u8] = b"const logo=\"/assets/logo.png\",api='/api/items',route=\"/about\",far=\"https://x.example.com/assets/logo.png\";";
    wrap(&app, "shop", Some("商店"), &[
        ("index.html", index), ("about.html", b"<h1>About</h1>"), ("cart.html", b"<h1>Cart</h1>"),
        ("assets/app.css", css), ("assets/app.js", js), ("assets/bg.png", PNG), ("assets/logo.png", PNG),
    ]);
    // Stored as it came.
    assert_eq!(src(&app, "shop/index.html").as_bytes(), index);
    assert_eq!(src(&app, "shop/assets/app.css").as_bytes(), css);
    assert_eq!(src(&app, "shop/assets/app.js").as_bytes(), js);
    publish_all(&app);

    // Under /shop/ on the shared address, its own files are found where it names them.
    let (_, html) = status_and_text(&app, "/shop/").await;
    assert!(html.contains("href=\"/shop/assets/app.css\"") && html.contains("src=\"/shop/assets/app.js\""), "{html}");
    assert!(html.contains("href=\"/shop/about\""), "a link to the project's own page: {html}");
    assert!(html.contains("href=\"/shop/cart\"") && !html.contains("/shop/shop/"), "a path already under the 端 stays: {html}");
    assert!(html.contains("href=\"/contact\""), "what the 端 does not have is the site's: {html}");
    assert!(html.contains("https://img.example.com/a.png"), "{html}");
    let (_, css) = status_and_text(&app, "/shop/assets/app.css").await;
    assert!(css.contains("url(/shop/assets/bg.png)") && css.contains("url(bg.png)"), "{css}");
    let (_, js) = status_and_text(&app, "/shop/assets/app.js").await;
    assert!(js.contains("logo=\"/shop/assets/logo.png\""), "a string that is exactly one of its files: {js}");
    assert!(js.contains("api='/api/items'") && js.contains("route=\"/about\"") && js.contains("\"https://x.example.com/assets/logo.png\""), "anything else is left alone: {js}");
    // Still nothing changed in what is stored.
    assert_eq!(src(&app, "shop/index.html").as_bytes(), index);
}

#[tokio::test]
async fn on_its_own_domain_a_wrapped_end_is_served_exactly_as_it_came() {
    let app = app_at("https://example.com");
    let index: &[u8] = b"<!doctype html><link rel=\"stylesheet\" href=\"/assets/app.css\"><h1>Shop</h1><script>window.go = 1</script><script src=\"/assets/app.js\"></script>";
    let css: &[u8] = b"body { background: url(/assets/bg.png) }";
    let js: &[u8] = b"const logo = \"/assets/bg.png\";";
    wrap(&app, "shop", Some("商店"), &[("index.html", index), ("assets/app.css", css), ("assets/app.js", js), ("assets/bg.png", PNG)]);
    publish_all(&app);
    let _ = app.env_end_subdomains.set(true);
    let host = Some("shop.example.com");
    let (status, csp, body) = served(&app, host, "/").await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, index), "{}", String::from_utf8_lossy(&body));
    assert!(csp.contains(&sha("window.go = 1")), "{csp}");
    assert_eq!(served(&app, host, "/assets/app.css").await.2, css);
    assert_eq!(served(&app, host, "/assets/app.js").await.2, js);
    assert_eq!(served(&app, host, "/assets/bg.png").await.2, PNG);
}

#[tokio::test]
async fn a_wrapped_site_comes_back_byte_for_byte_through_take_out() {
    let app = app();
    let files: &[(&str, &[u8])] = &[
        ("index.html", b"<!doctype html>\r\n<html><head><link rel=\"stylesheet\" href=\"/css/site.css\"></head><body onload=\"start()\"><div id=\"app\">{{ msg | money }} {% if %}</div>\r\n<script>function start() { document.title = 'ok' }</script><script src=\"/js/app.js\"></script></body></html>\n"),
        ("about.html", b"<h1>About</h1>\n\n"),
        ("css/site.css", b"h1 { color: teal }\n"),
        ("js/app.js", b"fetch('/api/items').then(r => r.json());\n"),
        ("logo.png", PNG),
    ];
    wrap(&app, "", None, files);
    for (path, bytes) in files.iter().filter(|(p, _)| !p.ends_with(".png")) {
        assert_eq!(src(&app, path).as_bytes(), *bytes, "{path} is stored as it came");
    }
    publish_all(&app);
    let dir = common::scratch::root().join(format!("hc-wrap-take-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    for (path, bytes) in files {
        assert_eq!(std::fs::read(dir.join("site").join(path)).unwrap_or_default(), *bytes, "{path} comes back as it went in");
    }
    let _ = std::fs::remove_dir_all(&dir);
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

/// A Next.js project zipped with its build (`next build`, `.next` beside the sources).
const NEXT_ROUTES: &str = r#"{
  "/_global-error/page": "/_global-error",
  "/_not-found/page": "/_not-found",
  "/page": "/",
  "/about/page": "/about",
  "/g/[id]/page": "/g/[id]",
  "/api/games/[id]/route": "/api/games/[id]",
  "/api/files/[...rest]/route": "/api/files/[...rest]"
}"#;

fn next_project() -> Vec<(&'static str, &'static [u8])> {
    vec![
        ("chess/package.json", b"{\"scripts\":{\"build\":\"next build\"},\"dependencies\":{\"next\":\"16\"}}"),
        ("chess/next.config.ts", b"export default { output: 'standalone' }"),
        ("chess/.env", b"DATABASE_URL=file:./db"),
        ("chess/src/app/page.tsx", b"export default function Page() {}"),
        ("chess/src/app/api/games/[id]/route.ts", b"export async function GET() {}"),
        ("chess/public/logo.svg", b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
        ("chess/public/404.html", b"<h1>public 404</h1>"),
        ("chess/.next/BUILD_ID", b"b1"),
        ("chess/.next/app-path-routes-manifest.json", NEXT_ROUTES.as_bytes()),
        ("chess/.next/server/pages-manifest.json", b"{\"/404\": \"pages/404.html\", \"/_app\": \"pages/_app.js\"}"),
        ("chess/.next/server/app/index.html", b"<!DOCTYPE html><html><body><h1>lobby</h1><script src=\"/_next/static/chunks/main.js\" async=\"\"></script></body></html>"),
        ("chess/.next/server/app/about.html", b"<h1>about</h1>"),
        ("chess/.next/server/app/_not-found.html", b"<h1>not found</h1>"),
        ("chess/.next/server/app/_global-error.html", b"<h1>error</h1>"),
        ("chess/.next/server/app/index.rsc", b"0:{}"),
        ("chess/.next/server/app/page.js", b"const secret = process.env.DATABASE_URL"),
        ("chess/.next/server/app/g/[id]/page.js", b"module.exports = {}"),
        ("chess/.next/server/pages/404.html", b"<h1>pages 404</h1>"),
        ("chess/.next/required-server-files.json", b"{\"config\":{}}"),
        ("chess/.next/standalone/server.js", b"require('next')"),
        ("chess/.next/cache/images/x.webp", b"RIFF"),
        ("chess/.next/static/chunks/main.js", b"self.TURBOPACK_CHUNK_BASE_PATH = \"/_next/\";"),
        // Asked for by the runtime under a name it puts together: no page names it.
        ("chess/.next/static/chunks/lazy-3f2a.js", b"console.log('lazy')"),
        ("chess/.next/static/b1/_buildManifest.js", b"self.__BUILD_MANIFEST = {}"),
        ("chess/node_modules/next/.next/BUILD_ID", b"not this one"),
    ]
}

#[tokio::test]
async fn a_next_build_goes_in_as_next_served_it_and_its_server_is_named() {
    let app = app();
    let out = wrap(&app, "", None, &next_project());
    let mut files: Vec<String> = ok(&app, &reader(), "list_site_files", json!({}))["items"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap().to_string()).collect();
    files.sort();
    assert_eq!(files, ["404.html", "_next/static/b1/_buildManifest.js", "_next/static/chunks/lazy-3f2a.js", "_next/static/chunks/main.js", "about.html", "index.html", "logo.svg"], "only what the build left for browsers, where Next served it: {out}");
    assert_eq!(src(&app, "404.html"), "<h1>not found</h1>", "the build's own not-found page, not the one in public/: {out}");
    assert!(out["skipped"].to_string().contains("public/404.html"), "the one left out is named: {out}");
    assert!(out["unreached"].as_array().unwrap().iter().all(|u| !u["path"].as_str().unwrap().starts_with("_next/static/")), "what Next serves from static is for browsers: {out}");
    let next = &out["next"];
    assert_eq!(next["build"], "chess/.next/", "{out}");
    assert_eq!(next["per_request_pages"], json!(["/g/[id]"]), "{out}");
    assert_eq!(next["server_routes"], json!(["/api/files/*", "/api/games/:id"]), "{out}");
    let left = out["left_out"].to_string();
    assert!(left.contains("src/") && !left.contains(".next") && !left.contains("standalone"), "{left}");
    let notes = out["notes"].to_string();
    assert!(notes.contains("/g/[id]") && notes.contains("server_routes"), "{notes}");

    publish_all(&app);
    // Its image optimizer's address sends the picture as it is; never another host's.
    assert_eq!(status_and_text(&app, "/_next/image?url=%2F%2Fevil.example%2Fx.svg&w=64&q=75").await.0, StatusCode::NOT_FOUND);
    for (path, body) in [("/", "lobby"), ("/about", "about"), ("/_next/static/chunks/lazy-3f2a.js", "lazy"), ("/_next/image?url=%2Flogo.svg&w=64&q=75", "<svg")] {
        let (status, text) = status_and_text(&app, path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(text.contains(body), "{path}: {text}");
    }
}

#[test]
fn the_sources_of_a_next_project_say_to_build_it_first() {
    let app = app();
    let out = wrap(&app, "", None, &[
        ("chess/package.json", b"{\"scripts\":{\"build\":\"next build\"}}"),
        ("chess/next.config.ts", b"export default {}"),
        ("chess/src/app/page.tsx", b"export default function Page() {}"),
        ("chess/public/logo.svg", b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
    ]);
    let notes = out["notes"].to_string();
    assert!(notes.contains("next build") && notes.contains(".next"), "{notes}");
    assert!(out.get("next").is_none_or(Value::is_null), "{out}");
}

#[tokio::test]
async fn files_no_page_reaches_are_kept_but_held_back_until_made_public() {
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
    ]);
    for kept in ["index.html", "app.js", "lib/util.js", "data/work.json", "server.js", "api/contact.js", "routes/contact.js", "config.json", "package.json"] {
        assert!(has_file(&app, &format!("studio/{kept}")), "{kept} goes in as it came: {out}");
    }
    assert_eq!(src(&app, "studio/config.json"), "{\"db_password\": \"x\"}", "kept as it came");
    let unreached = out["unreached"].to_string();
    for named in ["server.js", "api/contact.js", "routes/contact.js", "config.json", "package.json"] {
        assert!(unreached.contains(named), "{named} is named as reached by no page: {unreached}");
    }
    for used in ["\"app.js\"", "lib/util.js", "data/work.json"] {
        assert!(!unreached.contains(used), "{used} is what the pages use: {unreached}");
    }
    assert!(out["unreached"].as_array().unwrap().iter().all(|u| u["public"] == false), "{unreached}");
    assert!(out["check"]["unreached"].to_string().contains("studio/config.json"), "the check lists them too: {out}");
    publish_all(&app);

    // A take-out hands them back all the same.
    let kept: Vec<(String, Vec<u8>)> = cms_harness::site::held_back_files(&app.site().conn(), cms_harness::site::Mode::Live)
        .unwrap()
        .into_iter()
        .map(|(p, s)| (p.clone(), s.bytes(&p, &app.site().site_files()).unwrap()))
        .collect();
    assert!(kept.iter().any(|(p, b)| p == "studio/config.json" && b.as_slice() == b"{\"db_password\": \"x\"}"), "{kept:?}");
    assert!(!kept.iter().any(|(p, _)| p == "studio/app.js"));
    let dir = common::scratch::root().join(format!("hc-wrap-held-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert_eq!(std::fs::read(dir.join("held-back/studio/config.json")).unwrap(), b"{\"db_password\": \"x\"}", "the take-out folder has it as it came");
    assert!(!dir.join("site/studio/config.json").exists(), "beside the site, not in it");
    let _ = std::fs::remove_dir_all(&dir);
    // Visitors get the files the pages use, and nothing of what no page reaches.
    assert_eq!(status_and_text(&app, "/studio/data/work.json").await.0, StatusCode::OK);
    for held in ["config.json", "server.js", "package.json", "api/contact.js"] {
        assert_eq!(status_and_text(&app, &format!("/studio/{held}")).await.0, StatusCode::NOT_FOUND, "{held}");
    }
    // Made public on purpose (a file a script names in pieces, say): served from then on.
    let held = ok(&app, &reader(), "get_site_settings", json!({}))["held_back"]["value"].clone();
    let rest: Vec<Value> = held.as_array().unwrap().iter().filter(|p| *p != "studio/config.json").cloned().collect();
    ok(&app, &builder(), "set_site_settings", json!({ "held_back": rest, "note": "页面要用" }));
    publish_all(&app);
    let (status, body) = status_and_text(&app, "/studio/config.json").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "{\"db_password\": \"x\"}"));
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
    let page: &[u8] = b"<div id=\"app\">{{ message }} {% if x %} {{ a ? b : c }} {{ n | money }}</div>";
    let out = wrap(&app, "shop", Some("商店"), &[("index.html", page)]);
    assert_eq!(out["check"]["ok"], true, "{out}");
    assert_eq!(src(&app, "shop/index.html").as_bytes(), page);
    publish_all(&app);
    let (status, served) = status_and_text(&app, "/shop/").await;
    assert_eq!(status, StatusCode::OK, "{served}");
    assert_eq!(served.as_bytes(), page, "another framework's braces are not this server's template");
}

#[tokio::test]
async fn inline_scripts_stay_in_the_page_and_the_policy_lets_exactly_them_run() {
    let app = app();
    let page: &[u8] = b"<base href=\"/\"><h1>hi</h1><button onclick=\"go()\">Go</button><script>window.started = 1</script><script type=\"application/ld+json\">{\"a\":1}</script><script type=\"module\">import './a.js'</script><script src=\"a.js\"></script>";
    let out = wrap(&app, "shop", Some("商店"), &[("index.html", page), ("a.js", b"export {}")]);
    assert_eq!(src(&app, "shop/index.html").as_bytes(), page, "the page is not changed");
    assert!(!has_file(&app, "shop/index.inline-1.js"));
    assert_eq!(out["found"]["inline_scripts"], 2, "{out}");
    assert_eq!(out["check"]["ok"], true, "what it writes into itself runs: {out}");
    // A page of the site's own, with a script in it, is held to the policy as before.
    ok(&app, &builder(), "write_site_file", json!({ "path": "plain.html", "content": "<script>window.mine = 1</script>", "note": "x" }));
    publish_all(&app);

    let (status, csp, body) = served(&app, None, "/shop/").await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8(body).unwrap();
    assert!(body.contains("<script>window.started = 1</script>"), "{body}");
    for allowed in [sha("window.started = 1"), sha("import './a.js'"), sha("go()"), "'unsafe-hashes'".into()] {
        assert!(csp.contains(&allowed), "{allowed} in {csp}");
    }
    assert!(csp.contains("base-uri 'self'") && !csp.contains(&sha("window.mine = 1")), "{csp}");
    let (_, csp, _) = served(&app, None, "/plain").await;
    assert!(!csp.contains("sha256") && !csp.contains("unsafe-hashes") && csp.contains("base-uri 'none'"), "only the wrapped 端's pages: {csp}");
    let check = ok(&app, &reader(), "check_page", json!({ "path": "/plain" }));
    assert!(check["will_not_work"].to_string().contains("inline_script"), "{check}");
}

#[tokio::test]
async fn a_project_that_routes_itself_answers_every_address_with_its_home_page() {
    let app = app();
    let out = wrap(&app, "shop", Some("商店"), &[
        ("index.html", b"<div id=\"root\"></div><script type=\"module\" src=\"/assets/app.js\"></script>"),
        ("assets/app.js", b"window.history.pushState({}, '', '/orders/12')"),
    ]);
    assert_eq!(out["found"]["routes_itself"], true, "{out}");
    assert!(!has_file(&app, "shop/200.html"), "no page is added to it");
    publish_all(&app);
    let (status, page) = status_and_text(&app, "/shop/orders/12").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("id=\"root\"") && page.contains("src=\"/shop/assets/app.js\""), "{page}");
    assert_eq!(status_and_text(&app, "/shop/assets/missing.js").await.0, StatusCode::NOT_FOUND, "a file that is not there is still not there");
    assert_eq!(status_and_text(&app, "/elsewhere/orders").await.0, StatusCode::NOT_FOUND, "only inside the 端");
}

#[tokio::test]
async fn a_wrapped_end_goes_out_as_it_came_and_its_deep_links_still_answer() {
    let app = app();
    let files: &[(&str, &[u8])] = &[
        ("index.html", b"<div id=\"root\"></div><script type=\"module\" src=\"/assets/app.js\"></script>"),
        ("assets/app.js", b"window.history.pushState({}, '', '/orders/12')"),
    ];
    wrap(&app, "shop", Some("商店"), files);
    publish_all(&app);
    // Served under its 端's folder, the live site moves its addresses there: in its answer only.
    assert!(status_and_text(&app, "/shop/").await.1.contains("/shop/assets/app.js"));
    let dir = common::scratch::root().join(format!("hc-wrap-end-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    for (path, bytes) in files {
        assert_eq!(std::fs::read(dir.join("site/shop").join(path)).unwrap_or_default(), *bytes, "{path}: as it came, whatever the server's own settings");
    }
    // An address with no file of its own is the front end's to answer: its home page, as `200.html`.
    assert_eq!(std::fs::read(dir.join("site/shop/200.html")).unwrap(), files[0].1);
    let system: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("system.json")).unwrap()).unwrap();
    assert_eq!(system["as_is"]["shop"]["routes_itself"], true, "{system}");
    let readme = std::fs::read_to_string(dir.join("README.md")).unwrap();
    // At the root of an address of its own, which is what it was built for: its files' `/assets/…` reach them.
    assert!(readme.contains("root /<拿出来的文件夹>/site/shop; location / { try_files $uri $uri.html $uri/index.html /200.html; }"), "{readme}");
    let _ = std::fs::remove_dir_all(&dir);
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
    let files = ok(&app, &reader(), "list_site_files", json!({}))["items"].clone();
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
    assert_eq!(out["path"].as_str(), Some("/"), "{out}");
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
    assert!(has(check, "missing_file", "/assets/missing.png"), "{check}");
    assert!(has(check, "missing_file", "/shop/assets/gone.svg") || has(check, "missing_file", "/assets/gone.svg"), "{check}");
    assert!(has(check, "missing_file", "nope.png"), "{check}");
    assert!(has(check, "broken_link", "/nowhere.html"), "{check}");
    assert!(!has(check, "inline_handler", "onclick"), "a wrapped page runs its own handlers: {check}");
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
    assert_eq!(now, js, "nothing in it is changed");
    assert_eq!(out["found"]["calls"], 3, "{out}");

    // The check asks for a route in the system's back end, and shows the call as it stands in the script.
    let check = &out["check"];
    let p = check["problems"].as_array().unwrap().iter().find(|p| p["kind"] == "backend" && p["at"] == "/api/todos").unwrap_or_else(|| panic!("{check}"));
    assert!(p["fix"].as_str().unwrap().contains("_server/routes.json") && p["fix"].as_str().unwrap().contains("页面不改"), "{p}");
    assert!(p["near"].as_str().unwrap().contains("fetch(\"/api/todos\").then"), "{p}");
    // What cannot be told apart from a page of the app is said, and does not stand in the way.
    assert!(check["unsure"].to_string().contains("/todos"), "{check}");
    // The reader and the check say the same of it: in doubt in both, with the address it most likely means.
    let read = ok(&app, &reader(), "read_front_end", json!({ "end": "shop" }));
    let asked = |address: &str| read["asks"].as_array().unwrap().iter().find(|a| a["address"] == address).unwrap_or_else(|| panic!("{address}: {read:#}")).clone();
    assert_eq!((&asked("/todos")["maybe_page"], &asked("/todos")["full"]), (&json!(true), &json!("/api/todos")), "{read:#}");
    assert_eq!(asked("/about")["maybe_page"], true);
    assert!(asked("/api/todos").get("maybe_page").is_none(), "a fetch under /api is a call: {read:#}");
    let doubted = check["unsure"].as_array().unwrap().iter().find(|u| u["at"] == "/todos").unwrap_or_else(|| panic!("{check}"));
    assert_eq!(doubted["full"], "/api/todos");
    let in_doubt = |v: &Value, key: &str| { let mut l: Vec<String> = v.as_array().unwrap().iter().filter_map(|a| a[key].as_str().map(String::from)).collect(); l.sort(); l };
    let maybe: Vec<Value> = read["asks"].as_array().unwrap().iter().filter(|a| a["maybe_page"] == true).cloned().collect();
    assert_eq!(in_doubt(&json!(maybe), "address"), in_doubt(&check["unsure"], "at"), "what the reader doubts is what the check doubts");
    // The page of a front end taken in as it came is not told how to be written; the settings say it is kept so,
    // and tell a setting never set from one taken away.
    let page = ok(&app, &reader(), "check_page", json!({ "path": "/shop/" }));
    assert_eq!(page["warnings"], json!([]), "{page}");
    assert!(page["as_is"].as_str().is_some_and(|s| s.contains("原样")), "{page}");
    let settings = ok(&app, &reader(), "get_site_settings", json!({}));
    assert!(settings["as_is"]["value"].get("shop").is_some(), "{settings}");
    assert_eq!(settings["import_map"]["status"], "unset", "{settings}");
    assert_ne!(settings["as_is"]["status"], "unset");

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
    assert_eq!(out["found"]["routes_itself"], true);

    // Routing behind a # needs neither a base nor a page that answers for every address.
    let out = wrap(&app, "docs", Some("文档"), &[("index.html", page), ("assets/app.js", b"const at = location.hash.slice(1); history.pushState({}, '', '#/orders')")]);
    assert_eq!((out["check"]["ok"].as_bool(), out["found"]["routes_itself"].as_bool()), (Some(true), Some(false)), "{out}");

    // As the site itself it lives at the root it was built for.
    let out = wrap(&app, "", None, &[("index.html", page), ("assets/app.js", b"const at = location.pathname; history.pushState({}, '', '/orders')")]);
    assert_eq!((out["check"]["ok"].as_bool(), out["found"]["routes_itself"].as_bool()), (Some(true), Some(true)), "{out}");

    // On its own domain it lives at the root it was built for.
    let _ = app.env_end_subdomains.set(true);
    let out = wrap(&app, "shop", None, &[("index.html", page), ("assets/app.js", b"const at = location.pathname; history.pushState({}, '', '/orders')")]);
    assert!(!has(&out["check"], "base", "/shop/"), "{out}");
}

#[tokio::test]
async fn strings_in_a_script_are_found_by_reading_it_as_a_script() {
    let app = app();
    // An escape inside a string, quotes inside a regular expression and a comment: none of them is a string's edge.
    let js = "const s = \"a\\nb\"; fetch(`/api/todos`); const logo = \"/logo.png\"; const re = /[\"'`]/g; /* it's */ const base = `/shop`; history.pushState({}, '', base);";
    let out = wrap(&app, "shop", Some("商店"), &[("index.html", b"<script type=\"module\" src=\"app.js\"></script>"), ("app.js", js.as_bytes()), ("logo.png", PNG)]);
    assert_eq!(src(&app, "shop/app.js"), js);
    publish_all(&app);
    let (_, now) = status_and_text(&app, "/shop/app.js").await;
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

/// What a wrap leaves behind its call is waited for once the writer is let go: given when it is done in time, said
/// not finished when it is not, said broken when it panicked; a wrap that failed waits for nothing.
#[test]
fn what_a_wrap_leaves_behind_its_call_is_waited_for_within_its_time() {
    use cms_harness::recognize::{behind_call, waited_within};
    use std::time::Duration;
    let slow = || {
        std::thread::sleep(Duration::from_millis(300));
        json!({ "ok": true })
    };
    let waited = |budget: Duration| {
        let mut out: Result<Value, String> = Ok(json!({}));
        waited_within(&mut out, budget);
        out.unwrap()["check"].clone()
    };
    behind_call("check", "broke", slow);
    assert_eq!(waited(Duration::ZERO), json!({ "finished": false, "seconds": 0 }));
    behind_call("check", "broke", slow);
    assert_eq!(waited(Duration::from_secs(30)), json!({ "ok": true }));
    behind_call("check", "broke", || panic!("on purpose, in a test"));
    assert_eq!(waited(Duration::from_secs(30)), json!({ "error": "broke" }));
    behind_call("check", "broke", slow);
    let mut failed: Result<Value, String> = Err("no".into());
    waited_within(&mut failed, Duration::from_secs(30));
    assert_eq!(failed, Err("no".into()));
}

/// With readers, a wrap's check and `check_end` read apart from the writer: `check_end` answers while a write
/// holds it, on a page that lists a collection too, and the wrap's answer has its whole check.
#[test]
fn checking_a_surface_waits_for_no_write() {
    let app = pooled_app();
    ok(&app, &builder(), "create_collection", json!({ "name": "news", "title": "新闻", "read": "public", "note": "建", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "data": { "title": "开张" }, "note": "写" }));
    publish_all(&app);
    let wrapped = wrap(&app, "w", Some("W"), &[("index.html", b"<!doctype html><title>x</title><a href=\"gone.html\">gone</a>"), ("a.html", b"<p>a</p>")]);
    assert_eq!(wrapped["check"]["ok"], false, "{}", wrapped["check"]);
    assert!(has(&wrapped["check"], "broken_link", "gone"), "{}", wrapped["check"]);
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<!doctype html><title>i</title><a href=\"/news\">news</a>", "note": "写" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "news.html", "content": "<!doctype html><title>n</title>{% for n in collection('news') %}<h2>{{ n.title }}</h2>{% endfor %}<a href=\"/gone\">x</a>", "note": "写" }));
    let sys = app.site();
    let held = sys.conn();
    let (tx, rx) = std::sync::mpsc::channel();
    let a = app.clone();
    std::thread::spawn(move || {
        let _ = tx.send(cms_harness::tools::call(&a, &reader(), "check_end", json!({ "end": "" })));
    });
    let checked = rx.recv_timeout(std::time::Duration::from_secs(60)).expect("check_end waited for the writer").unwrap();
    drop(held);
    assert!(has(&checked, "broken_link", "/gone") && checked["problems"].as_array().unwrap().len() == 1, "{checked}");
}
