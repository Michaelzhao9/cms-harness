//! Which system a request is for: the 端 its host or its first path segment names (an 端's name is unique across
//! the environment), else system `site`. Paths every address shares (the API, accounts, the server's own) go by
//! the page they were sent from. Uploads of another system than `site` are at `/uploads/~<system>/`.
mod common;

use axum::http::{header, Method, Request, StatusCode};
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

/// What a request answers: status, the `Set-Cookie` it leaves, the body as text.
async fn ask(app: &Shared, method: Method, host: &str, path: &str, referer: Option<&str>, cookie: Option<&str>, body: Option<Value>) -> (StatusCode, String, String) {
    let mut r = Request::builder().method(method).uri(path).header(header::HOST, host);
    if let Some(from) = referer {
        r = r.header(header::REFERER, from);
    }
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
    let cookie = resp.headers().get(header::SET_COOKIE).and_then(|v| v.to_str().ok()).unwrap_or_default().split(';').next().unwrap_or_default().to_string();
    (status, cookie, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

async fn page(app: &Shared, host: &str, path: &str) -> (StatusCode, String) {
    let (s, _, t) = ask(app, Method::GET, host, path, None, None, None).await;
    (s, t)
}

/// The site (system `site`) with a home page and news of its own; system `b` with its 端 `bend`: a page, a
/// function that says what it reads and who asks, news of its own, member accounts anyone may make, an upload.
/// Returns where B's upload is.
fn two(app: &Shared) -> String {
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(app, &builder(), "create_system", json!({"name": "b", "title": "B", "note": "x"}));
    for sys in ["site", "b"] {
        ok(app, &builder(), "set_member_login", json!({"system": sys, "enabled": true, "note": "x"}));
        ok(app, &builder(), "create_collection", json!({"system": sys, "name": "news", "title": "新闻", "read": "public", "note": "x",
            "fields": [{"name": "title", "title": "标题", "type": "text", "required": true}]}));
        ok(app, &builder(), "create_record", json!({"system": sys, "collection": "news", "data": {"title": format!("{sys} 的新闻")}, "note": "x"}));
    }
    ok(app, &builder(), "write_site_file", json!({"path": "index.html", "content": "<h1>网站首页</h1>", "note": "x"}));
    ok(app, &builder(), "set_end", json!({"system": "b", "name": "bend", "title": "B 端", "signup": true, "note": "x"}));
    for (path, content) in [
        ("bend/index.html", "<h1>B 的页面</h1>"),
        ("bend/_fn/who.js", "export default function (req) { return { news: db.query('news').items.map(n => n.title), member: req.member ? req.member.email : null }; }"),
    ] {
        ok(app, &builder(), "write_site_file", json!({"system": "b", "path": path, "content": content, "note": "x"}));
    }
    let up = ok(app, &builder(), "upload_media", json!({"system": "b", "filename": "a.png", "data_base64": PNG}));
    for sys in ["site", "b"] {
        ok(app, &builder(), "publish", json!({"system": sys, "note": "发布"}));
    }
    up["path"].as_str().unwrap().to_string()
}

async fn signup(app: &Shared, host: &str, from: &str, email: &str) -> String {
    let (s, cookie, body) = ask(app, Method::POST, host, "/api/v1/members/signup", Some(from), None, Some(json!({"email": email, "password": "long-enough-1"}))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    cookie
}

#[tokio::test]
async fn an_end_of_another_system_by_its_folder_reaches_that_system() {
    let app = app_at("https://example.com");
    let upload = two(&app);
    let host = "example.com";
    assert!(page(&app, host, "/").await.1.contains("网站首页"));
    let (s, body) = page(&app, host, "/bend/").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body.contains("B 的页面"), "{body}");
    // Its function reads B's data.
    let (s, body) = page(&app, host, "/bend/_fn/who").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!({"news": ["b 的新闻"], "member": null}));
    // B's members: one made from B's page is B's, and is somebody on B's pages.
    let cookie = signup(&app, host, "https://example.com/bend/", "worker@b.test").await;
    let (_, _, body) = ask(&app, Method::GET, host, "/bend/_fn/who", None, Some(&cookie), None).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["member"], "worker@b.test");
    let (_, _, me) = ask(&app, Method::GET, host, "/api/v1/members/me", Some("https://example.com/bend/"), Some(&cookie), None).await;
    assert_eq!(serde_json::from_str::<Value>(&me).unwrap()["member"]["email"], "worker@b.test", "{me}");
    assert_eq!(ok(&app, &builder(), "list_members", json!({"system": "b"}))["total"], 1);
    assert_eq!(ok(&app, &builder(), "list_members", json!({}))["total"], 0, "none of the site's");
    // B's uploads, at B's own address.
    assert!(upload.starts_with("/uploads/~b/"), "{upload}");
    assert_eq!(page(&app, host, &upload).await.0, StatusCode::OK);
    assert_eq!(page(&app, host, &upload.replace("/~b/", "/")).await.0, StatusCode::NOT_FOUND, "not the site's");
    assert_eq!(page(&app, host, &upload.replace("/~b/", "/~nobody/")).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_end_of_another_system_by_its_subdomain_reaches_that_system() {
    let app = app_at("https://example.com");
    let upload = two(&app);
    let _ = app.env_end_subdomains.set(true);
    let host = "bend.example.com";
    let (s, body) = page(&app, host, "/").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body.contains("B 的页面"), "{body}");
    let (s, body) = page(&app, host, "/_fn/who").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["news"], json!(["b 的新闻"]));
    // A shared path on B's address is B's, whatever page asks.
    let cookie = signup(&app, host, "https://bend.example.com/", "worker@b.test").await;
    let (_, _, me) = ask(&app, Method::GET, host, "/api/v1/members/me", None, Some(&cookie), None).await;
    assert_eq!(serde_json::from_str::<Value>(&me).unwrap()["member"]["email"], "worker@b.test", "{me}");
    let (_, _, news) = ask(&app, Method::GET, host, "/api/v1/content/news", None, None, None).await;
    assert_eq!(serde_json::from_str::<Value>(&news).unwrap()["items"][0]["title"], "b 的新闻", "{news}");
    assert_eq!(page(&app, host, &upload).await.0, StatusCode::OK);
    // The site's own host is the site's.
    assert!(page(&app, "example.com", "/").await.1.contains("网站首页"));
}

#[tokio::test]
async fn the_shared_api_goes_by_the_page_it_was_sent_from() {
    let app = app_at("https://example.com");
    two(&app);
    let news = |from: Option<&'static str>| {
        let app = app.clone();
        async move {
            let (s, _, body) = ask(&app, Method::GET, "example.com", "/api/v1/content/news", from, None, None).await;
            assert_eq!(s, StatusCode::OK, "{body}");
            serde_json::from_str::<Value>(&body).unwrap()["items"][0]["title"].as_str().unwrap().to_string()
        }
    };
    assert_eq!(news(Some("https://example.com/bend/list")).await, "b 的新闻");
    assert_eq!(news(None).await, "site 的新闻");
    assert_eq!(news(Some("https://example.com/about")).await, "site 的新闻");
    // An 端 no system has falls to the site.
    assert_eq!(news(Some("https://example.com/nobody/")).await, "site 的新闻");
    assert_eq!(page(&app, "example.com", "/nobody/").await.0, StatusCode::NOT_FOUND);
    // A form's post from B's page is B's: the content API's submit.
    ok(&app, &builder(), "update_collection", json!({"system": "b", "name": "news", "create": "public", "note": "x"}));
    ok(&app, &builder(), "publish", json!({"system": "b", "note": "x"}));
    let (s, _, body) = ask(&app, Method::POST, "example.com", "/api/v1/content/news", Some("https://example.com/bend/"), None, Some(json!({"title": "访客写的"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert_eq!(ok(&app, &reader(), "query_records", json!({"system": "b", "collection": "news"}))["total"], 2);
    assert_eq!(ok(&app, &reader(), "query_records", json!({"collection": "news"}))["total"], 1);
}

#[tokio::test]
async fn a_member_of_one_system_is_a_visitor_on_another() {
    let app = app_at("https://example.com");
    two(&app);
    // The site's own accounts: sign-up is open there.
    let cookie = signup(&app, "example.com", "https://example.com/", "someone@site.test").await;
    let (_, _, me) = ask(&app, Method::GET, "example.com", "/api/v1/members/me", Some("https://example.com/"), Some(&cookie), None).await;
    assert_eq!(serde_json::from_str::<Value>(&me).unwrap()["member"]["email"], "someone@site.test");
    let (_, _, who) = ask(&app, Method::GET, "example.com", "/bend/_fn/who", None, Some(&cookie), None).await;
    assert_eq!(serde_json::from_str::<Value>(&who).unwrap()["member"], Value::Null, "{who}");
    let (_, _, me) = ask(&app, Method::GET, "example.com", "/api/v1/members/me", Some("https://example.com/bend/"), Some(&cookie), None).await;
    assert_eq!(serde_json::from_str::<Value>(&me).unwrap()["member"], Value::Null, "{me}");
}

#[test]
fn an_ends_name_is_one_across_the_environment() {
    let app = app();
    two(&app);
    let e = err(&app, &builder(), "set_end", json!({"name": "bend", "title": "又一个", "note": "x"}));
    assert!(e.contains("系统“b”"), "{e}");
    // Its own system may change it as before.
    ok(&app, &builder(), "set_end", json!({"system": "b", "name": "bend", "title": "改名", "note": "x"}));
}

#[tokio::test]
async fn the_tools_take_their_system_over_the_api() {
    let app = app();
    two(&app);
    let key = key(&app, &[cms_harness::auth::Scope::Read]);
    let (s, v) = post_json(&app, "/api/v1/tools/query_records", Some(&key), json!({"system": "b", "collection": "news"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["result"]["items"][0]["data"]["title"], "b 的新闻", "{v}");
    let (_, v) = post_json(&app, "/api/v1/tools/query_records", Some(&key), json!({"collection": "news"})).await;
    assert_eq!(v["result"]["items"][0]["data"]["title"], "site 的新闻", "{v}");
    let (_, v) = post_json(&app, "/mcp", Some(&key), json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "query_records", "arguments": {"system": "b", "collection": "news"}}})).await;
    assert!(v.to_string().contains("b 的新闻"), "{v}");
}

#[tokio::test]
async fn another_system_s_routes_answer_its_pages_and_its_account_pages_sign_in_there() {
    let app = app_at("https://example.com");
    two(&app);
    for (path, content) in [
        ("_server/_fn/orders.js", "export default function () { return { orders: 'b 的订单' }; }"),
        ("_server/routes.json", r#"[{"method": "GET", "path": "/orders", "fn": "orders"}, {"method": "GET", "path": "/*", "fn": "orders"}]"#),
        ("_server/interface.md", "- GET /orders：订单\n- GET /*：其余的地址\n"),
    ] {
        ok(&app, &builder(), "write_site_file", json!({"system": "b", "path": path, "content": content, "note": "x"}));
    }
    ok(&app, &builder(), "publish", json!({"system": "b", "note": "x"}));
    // Asked by B's page in its folder: B's route.
    let (s, _, body) = ask(&app, Method::GET, "example.com", "/orders", Some("https://example.com/bend/"), None, None).await;
    assert_eq!((s, body.contains("b 的订单")), (StatusCode::OK, true), "{body}");
    // Asked by nobody's page, or a harness address under B's catch-all: never B's.
    let (_, _, body) = ask(&app, Method::GET, "example.com", "/orders", None, None, None).await;
    assert!(!body.contains("b 的订单"), "{body}");
    let (_, _, body) = ask(&app, Method::GET, "example.com", "/_hc/anything", Some("https://example.com/bend/"), None, None).await;
    assert!(!body.contains("b 的订单"), "{body}");
    // On B's own address the route is matched as the page asked it.
    let _ = app.env_end_subdomains.set(true);
    let (s, _, body) = ask(&app, Method::GET, "bend.example.com", "/orders", None, None, None).await;
    assert_eq!((s, body.contains("b 的订单")), (StatusCode::OK, true), "{body}");
    let _ = app.env_end_subdomains.set(false);
    // A route may claim the harness's public addresses: B's catch-all takes this one, and the harness's own
    // answer is at `/_hc/…`.
    let (_, _, body) = ask(&app, Method::GET, "example.com", "/api/v1/content/news", Some("https://example.com/bend/"), None, None).await;
    assert!(body.contains("b 的订单"), "{body}");
    // An app without pages names its 端.
    let req = Request::builder().uri("/_hc/api/v1/content/news").header(header::HOST, "example.com").header("x-hc-end", "bend").body(axum::body::Body::empty()).unwrap();
    let news = String::from_utf8_lossy(&cms_harness::api::router(app.clone()).oneshot(req).await.unwrap().into_body().collect().await.unwrap().to_bytes()).into_owned();
    assert_eq!(serde_json::from_str::<Value>(&news).unwrap()["items"][0]["title"], "b 的新闻", "{news}");
    // The built-in sign-in page, sent for B's page, signs in to B.
    signup(&app, "example.com", "https://example.com/bend/", "worker@b.test").await;
    let req = Request::builder().method(Method::POST).uri("/account/login").header(header::HOST, "example.com")
        .header(header::REFERER, "https://example.com/account/login?next=%2Fbend%2F").header(header::ORIGIN, "https://example.com")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(axum::body::Body::from("email=worker%40b.test&password=long-enough-1&next=%2Fbend%2F")).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "signed in, sent back to B's page");
    assert_eq!(resp.headers()[header::LOCATION], "/bend/");
}

/// A system just opened, its 端 not read yet, asked while every reader of it is out (many requests at once): the
/// request still goes to the system whose 端 its path names, once a reader is back, never to `site` for want of one.
#[test]
fn an_end_is_found_while_its_system_s_readers_are_all_out_before_it_was_ever_read() {
    let dir = common::scratch::root().join(format!("cms-harness-ends-cold-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let open = || {
        let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
        let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
        cms_harness::systems::open_all(&app).unwrap();
        app
    };
    {
        let app = open();
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        ok(&app, &builder(), "create_system", json!({ "name": "shop", "title": "店", "note": "x" }));
        ok(&app, &builder(), "set_end", json!({ "system": "shop", "name": "s", "title": "店面", "note": "x" }));
        ok(&app, &builder(), "publish", json!({ "system": "shop", "note": "x" }));
    }
    let app = open();
    let shop = app.system("shop").unwrap();
    let out: Vec<_> = std::iter::from_fn(|| shop.read_now()).take(1000).collect();
    assert!(shop.read_now().is_none(), "every reader of shop is out");
    std::thread::scope(|s| {
        let asked = s.spawn(|| cms_harness::ends::find(&app, "s").map(|(sys, end)| (sys.name.clone(), end.name)));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!asked.is_finished(), "it waits for a reader rather than answer that no system has the 端");
        drop(out);
        assert_eq!(asked.join().unwrap(), Some(("shop".to_string(), "s".to_string())));
    });
    drop(shop);
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}
