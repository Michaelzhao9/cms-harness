//! surfaces on subdomains: every live surface at its own name under the site's host, the site at the host itself.

mod common;

use axum::http::{header, Method, Request, StatusCode};
use common::*;
use cms_harness::Shared;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";

async fn at(app: &Shared, method: Method, host: &str, path: &str, body: Option<Value>, cookie: Option<&str>) -> (StatusCode, String, String, String) {
    let mut r = Request::builder().method(method).uri(path).header(header::HOST, host).header(header::USER_AGENT, UA);
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    let body = match body {
        Some(b) => {
            r = r.header(header::CONTENT_TYPE, "application/json").header(header::ORIGIN, format!("https://{host}"));
            axum::body::Body::from(b.to_string())
        }
        None => axum::body::Body::empty(),
    };
    let resp = cms_harness::api::router(app.clone()).oneshot(r.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let get = |h: header::HeaderName| resp.headers().get(h).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let (location, cookie) = (get(header::LOCATION), get(header::SET_COOKIE));
    let text = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned();
    (status, location, cookie, text)
}

async fn page(app: &Shared, host: &str, path: &str) -> (StatusCode, String, String) {
    let (s, l, _, t) = at(app, Method::GET, host, path, None, None).await;
    (s, l, t)
}

/// A site with a home and an about page, and a teachers' surface with its home, a grade page and a function; published.
fn school(app: &Shared, enter: &str) {
    ok(app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "enter": enter, "accounts": "site", "note": "x"}));
    for (path, content) in [
        ("index.html", "<h1>首页</h1>"),
        ("about.html", "<h1>关于我们</h1>"),
        ("teacher/index.html", "<h1>老师首页</h1><a href=\"/about\">关于</a>"),
        ("teacher/grade.html", "<h1>打分</h1>"),
        ("teacher/_fn/hello.js", "export default function (req) { return { from: 'teacher', path: req.path }; }"),
        ("_fn/site.js", "export default function (req) { return { from: 'site' }; }"),
    ] {
        ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "x"}));
    }
    publish_all(app);
}

#[tokio::test]
async fn every_end_answers_on_its_own_subdomain() {
    let app = app_at("https://example.com");
    school(&app, "public");
    let _ = app.env_end_subdomains.set(true);

    assert!(page(&app, "teacher.example.com", "/").await.2.contains("老师首页"));
    assert!(page(&app, "teacher.example.com", "/grade").await.2.contains("打分"));
    assert!(page(&app, "teacher.example.com", "/teacher/grade").await.2.contains("打分"), "links written for its folder still work");
    assert!(page(&app, "example.com", "/").await.2.contains("首页"));
    let to = |r: (StatusCode, String, String)| (r.0, r.1);
    assert_eq!(to(page(&app, "example.com", "/teacher/grade?x=1").await), (StatusCode::TEMPORARY_REDIRECT, "https://teacher.example.com/grade?x=1".into()), "the old address leads there");
    assert_eq!(to(page(&app, "example.com", "/teacher").await).1, "https://teacher.example.com/");
    assert_eq!(to(page(&app, "teacher.example.com", "/about").await).1, "https://example.com/about", "a page the 端 does not have is the site's");
    assert_eq!(to(page(&app, "teacher.example.com", "/admin").await).1, "https://example.com/admin");
    assert_eq!(to(page(&app, "www.example.com", "/about").await).1, "https://example.com/about");
    assert_eq!(page(&app, "nope.example.com", "/").await.0, StatusCode::NOT_FOUND, "no such 端");
    let listed = ok(&app, &reader(), "list_ends", json!({}));
    assert_eq!(listed[1]["url"], "https://teacher.example.com/", "{listed}");
}

#[tokio::test]
async fn a_function_on_an_ends_subdomain_is_its_own_or_else_the_sites() {
    let app = app_at("https://example.com");
    school(&app, "public");
    let _ = app.env_end_subdomains.set(true);
    let (s, _, _, body) = at(&app, Method::POST, "teacher.example.com", "/_fn/hello", Some(json!({})), None).await;
    assert_eq!(s, StatusCode::OK, "a write from the 端's own address is let in: {body}");
    assert!(body.contains("teacher") && body.contains("/teacher/_fn/hello"), "{body}");
    let (_, _, _, body) = at(&app, Method::POST, "teacher.example.com", "/_fn/site", Some(json!({})), None).await;
    assert!(body.contains("\"site\""), "{body}");
    // Another surface's function is not reached from this one's address: only the site's own are.
    ok(&app, &builder(), "set_end", json!({"name": "student", "title": "学生端", "accounts": "site", "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "student/_fn/mine.js", "content": "export default function () { return { from: 'student' }; }", "note": "x"}));
    publish_all(&app);
    let (s, _, _, body) = at(&app, Method::POST, "teacher.example.com", "/student/_fn/mine", Some(json!({})), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn the_door_and_a_members_login_hold_on_every_address() {
    let app = app_at("https://example.com");
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "x"}));
    school(&app, "members");
    let _ = app.env_end_subdomains.set(true);
    let (s, location, _) = page(&app, "teacher.example.com", "/grade").await;
    assert_eq!((s, location.as_str()), (StatusCode::SEE_OTHER, "/account/login?next=%2Fteacher%2Fgrade"), "a visitor logs in first, on the 端's own address");
    let (s, _, cookie, body) = at(&app, Method::POST, "teacher.example.com", "/api/v1/members/signup", Some(json!({"email": "t@example.com", "password": "long-enough-1"})), None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(cookie.contains("Domain=example.com") && cookie.contains("Secure"), "one login for the site and every 端: {cookie}");
    let session = cookie.split(';').next().unwrap();
    let (s, _, _, body) = at(&app, Method::GET, "teacher.example.com", "/grade", None, Some(session)).await;
    assert!(s.is_success() && body.contains("打分"), "{s} {body}");
}

#[tokio::test]
async fn switched_off_an_ends_subdomain_leads_back_to_its_folder() {
    let app = app_at("https://example.com");
    school(&app, "public");
    let _ = app.env_end_subdomains.set(false);
    let (s, location, _) = page(&app, "teacher.example.com", "/grade?x=1").await;
    assert_eq!((s, location.as_str()), (StatusCode::TEMPORARY_REDIRECT, "https://example.com/teacher/grade?x=1"));
    assert!(page(&app, "example.com", "/teacher/grade").await.2.contains("打分"), "the folder is where it lives");
    assert_eq!(ok(&app, &reader(), "list_ends", json!({}))[1]["url"], "/teacher/");
}

#[tokio::test]
async fn the_builder_turns_it_on_once_the_wildcard_record_is_there() {
    // A name under localhost reaches this machine with no record: the switch goes through.
    let app = app_at("http://localhost:4300");
    school(&app, "public");
    let builder_session = admin_session(&app, "builder").await;
    let (s, _, body) = post_form(&app, "/admin/settings/subdomains", Some(&builder_session), &[("mode", "on")]).await;
    assert!(s.is_success(), "{s} {body}");
    assert!(body.contains("teacher.localhost:4300") && body.contains("已切换"), "{body}");
    assert!(page(&app, "teacher.localhost:4300", "/").await.2.contains("老师首页"));
    let (s, _, _) = post_form(&app, "/admin/settings/subdomains", Some(&builder_session), &[("mode", "off")]).await;
    assert!(s.is_success());
    assert_eq!(page(&app, "teacher.localhost:4300", "/").await.1, "http://localhost:4300/teacher/");

    // A real domain without the record: refused, and nothing changes.
    let app = app_at("https://no-wildcard.invalid");
    let session = admin_session(&app, "builder").await;
    let (_, _, body) = post_form(&app, "/admin/settings/subdomains", Some(&session), &[("mode", "on")]).await;
    assert!(body.contains("通配解析"), "{body}");
    assert!(!cms_harness::ends::on_subdomains(&app));
}
