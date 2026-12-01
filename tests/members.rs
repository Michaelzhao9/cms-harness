mod common;

use axum::http::{header, HeaderMap, Request, StatusCode};
use common::*;
use cms_harness::Shared;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// POST JSON from the site; returns status, the member cookie pair if one was set, and the body.
async fn api(app: &Shared, path: &str, body: Value, cookie: Option<&str>) -> (StatusCode, Option<String>, Value) {
    let mut req = Request::post(path).header(header::CONTENT_TYPE, "application/json");
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = resp.status();
    let set = resp.headers().get(header::SET_COOKIE).map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, set, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn login_on(app: &Shared) {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "网站加登录"}));
    publish_all(app);
}

async fn signup(app: &Shared, email: &str) -> String {
    let (s, cookie, v) = api(app, "/api/v1/members/signup", json!({"email": email, "password": "long-enough-1", "name": "小王"}), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    cookie.expect("a member cookie")
}

#[tokio::test]
async fn everything_is_404_until_member_login_is_live() {
    let app = app();
    let (s, _, _) = api(&app, "/api/v1/members/signup", json!({"email": "a@b.co", "password": "long-enough-1"}), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(get_with(&app, "/account/login", None).await.0, StatusCode::NOT_FOUND);
    // A draft is not live yet.
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "草稿"}));
    assert_eq!(api(&app, "/api/v1/members/signup", json!({"email": "a@b.co", "password": "long-enough-1"}), None).await.0, StatusCode::NOT_FOUND);
    publish_all(&app);
    let (s, _, page) = get_with(&app, "/account/login", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(page.contains("action=\"/account/login\""));
}

#[tokio::test]
async fn signup_login_me_and_logout() {
    let app = app();
    login_on(&app);
    let cookie = signup(&app, " Wang@Example.COM ").await;
    assert!(cookie.starts_with("hc_member="));
    let (s, _, me) = get(&app, "/api/v1/members/me", None).await;
    assert_eq!((s, me["member"].clone()), (StatusCode::OK, Value::Null));
    let (_, _, body) = get_with(&app, "/api/v1/members/me", Some(&cookie)).await;
    let me: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(me["member"]["email"], "wang@example.com");

    let (s, _, _) = api(&app, "/api/v1/members/logout", json!({}), Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let (_, _, body) = get_with(&app, "/api/v1/members/me", Some(&cookie)).await;
    assert!(serde_json::from_str::<Value>(&body).unwrap()["member"].is_null(), "the session is gone");

    let (s, again, v) = api(&app, "/api/v1/members/login", json!({"email": "wang@example.com", "password": "long-enough-1"}), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(again.is_some());
    let (s, _, v) = api(&app, "/api/v1/members/login", json!({"email": "wang@example.com", "password": "wrong-password"}), None).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::UNAUTHORIZED, Some(cms_harness::members::BAD_LOGIN)));
}

#[tokio::test]
async fn bad_signups_are_refused() {
    let app = app();
    login_on(&app);
    signup(&app, "dup@example.com").await;
    let (s, _, v) = api(&app, "/api/v1/members/signup", json!({"email": "DUP@example.com", "password": "long-enough-1"}), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, _, v) = api(&app, "/api/v1/members/signup", json!({"email": "x@example.com", "password": "short"}), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("10"));
    assert_eq!(api(&app, "/api/v1/members/signup", json!({"email": "not-an-email", "password": "long-enough-1"}), None).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn failed_logins_lock_the_address() {
    let app = app();
    login_on(&app);
    signup(&app, "lock@example.com").await;
    for _ in 0..5 {
        api(&app, "/api/v1/members/login", json!({"email": "lock@example.com", "password": "nope-nope-nope"}), None).await;
    }
    let (s, _, _) = api(&app, "/api/v1/members/login", json!({"email": "lock@example.com", "password": "long-enough-1"}), None).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "even the right password waits");
}

#[tokio::test]
async fn disabled_members_are_locked_out_and_their_sessions_end() {
    let app = app();
    login_on(&app);
    let cookie = signup(&app, "gone@example.com").await;
    let id = ok(&app, &builder(), "list_members", json!({}))["items"][0]["id"].as_i64().unwrap();
    ok(&app, &editor(), "set_member_status", json!({"id": id, "status": "disabled", "note": "违规"}));
    let (_, _, body) = get_with(&app, "/api/v1/members/me", Some(&cookie)).await;
    assert!(serde_json::from_str::<Value>(&body).unwrap()["member"].is_null());
    let (s, _, _) = api(&app, "/api/v1/members/login", json!({"email": "gone@example.com", "password": "long-enough-1"}), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_member_cookie_opens_nothing_in_the_admin_and_hashes_never_leave() {
    let app = app();
    login_on(&app);
    let cookie = signup(&app, "m@example.com").await;
    let (s, h, _) = get_with(&app, "/admin", Some(&cookie)).await;
    assert!(s == StatusCode::SEE_OTHER || s == StatusCode::FOUND, "{s}");
    assert!(h[header::LOCATION].to_str().unwrap().contains("/admin/login"));
    let list = ok(&app, &reader(), "list_members", json!({}));
    let text = list.to_string();
    assert!(text.contains("m@example.com") && !text.contains("argon2") && !text.contains("password"));
}

#[tokio::test]
async fn the_admin_nav_follows_member_login_both_ways() {
    let app = app();
    let session = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin", Some(&session.0)).await;
    assert!(!page.contains("href=\"/admin/people\""), "no login, no members");
    assert_eq!(get_with(&app, "/admin/people", Some(&session.0)).await.0, StatusCode::NOT_FOUND);

    // Turning login on (even as a draft) brings it; the page lists members.
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "加登录"}));
    // They are the site's: its People page, in its Setup folder.
    let (_, _, page) = get_with(&app, "/admin", Some(&session.0)).await;
    assert!(page.contains("href=\"/admin/people\""), "{page}");
    publish_all(&app);
    signup(&app, "list@example.com").await;
    let (s, _, page) = get_with(&app, "/admin/people", Some(&session.0)).await;
    assert_eq!(s, StatusCode::OK);
    assert!(page.contains("list@example.com") && page.contains("停用"));

    // The chat can reshape it like any screen.
    ok(&app, &builder(), "set_view", json!({"name": "members", "title": "会员", "collection": "_members", "columns": ["name", "email"], "note": "精简"}));
    let (_, _, page) = get_with(&app, "/admin/v/members", Some(&session.0)).await;
    assert!(page.contains("<h1>会员</h1>") && !page.contains("注册时间"));

    // Off again: gone.
    ok(&app, &builder(), "set_member_login", json!({"enabled": false, "note": "不要登录了"}));
    let (_, _, page) = get_with(&app, "/admin", Some(&session.0)).await;
    assert!(!page.contains("href=\"/admin/people\""));
}

#[tokio::test]
async fn admins_can_disable_from_the_members_page() {
    let app = app();
    login_on(&app);
    signup(&app, "x@example.com").await;
    let session = admin_session(&app, "builder").await;
    let id = ok(&app, &builder(), "list_members", json!({}))["items"][0]["id"].as_i64().unwrap().to_string();
    let (s, _, _) = post_form(&app, &format!("/admin/members/{id}/status"), Some(&session), &[("status", "disabled")]).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert_eq!(ok(&app, &builder(), "list_members", json!({}))["items"][0]["status"], "disabled");
}

#[tokio::test]
async fn site_forms_log_in_and_pages_see_the_member() {
    let app = app();
    login_on(&app);
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": "<p>{% if member %}你好 {{ member.email }}{% else %}请登录{% endif %}</p>", "note": "首页"}));
    publish_all(&app);
    let (s, h, _) = post_form(&app, "/account/signup", None, &[("email", "page@example.com"), ("password", "long-enough-1"), ("next", "//evil.example/x")]).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert_eq!(h[header::LOCATION], "/", "next may not leave the site");
    let cookie = h[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    assert!(h[header::SET_COOKIE].to_str().unwrap().contains("SameSite=Lax"));
    let (_, hh, page) = get_with(&app, "/", Some(&cookie)).await;
    assert!(page.contains("你好 page@example.com"));
    assert!(hh[header::CACHE_CONTROL].to_str().unwrap().contains("private"));
    let (_, _, anon) = get_with(&app, "/", None).await;
    assert!(anon.contains("请登录"));
    // A wrong password shows the form again with the error.
    let (s, _, page) = post_form(&app, "/account/login", None, &[("email", "page@example.com"), ("password", "wrong-password")]).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(page.contains(cms_harness::members::BAD_LOGIN) && page.contains("page@example.com"));
    let _ = HeaderMap::new();
}

#[tokio::test]
async fn a_real_collection_called_members_lives_beside_user_management() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "members", "title": "会员名录", "read": "public", "note": "x",
        "fields": [{"name": "phone", "title": "电话", "type": "text"}]}));
    let r = ok(&app, &builder(), "create_record", json!({"collection": "members", "data": {"phone": "123"}, "note": "x"}));
    login_on(&app);
    // The real collection keeps its own definition and records.
    ok(&app, &builder(), "update_record", json!({"id": r["id"], "data": {"phone": "456"}, "note": "改电话"}));
    ok(&app, &builder(), "update_collection", json!({"name": "members", "title": "会员名录二", "note": "改名"}));
    let def = ok(&app, &builder(), "get_collection", json!({"name": "members"}))["definition"].clone();
    assert_eq!(def["fields"][0]["name"], "phone");
    publish_all(&app);
    let (s, _, list) = get(&app, "/api/v1/content/members", None).await;
    assert_eq!((s, list["items"][0]["phone"].clone()), (StatusCode::OK, json!("456")));
    // Members is separate.
    signup(&app, "m@example.com").await;
    let session = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/people", Some(&session.0)).await;
    assert!(page.contains("m@example.com"));
    assert!(err(&app, &builder(), "create_collection", json!({"name": "_members", "title": "x", "fields": [], "note": "x"})).contains("不合法"));
}

#[tokio::test]
async fn member_forms_refuse_other_sites() {
    let app = app();
    login_on(&app);
    signup(&app, "attacker@example.com").await;
    for path in ["/account/login", "/account/logout", "/account/signup", "/news/new"] {
        let (s, h, _) = post_form_with(&app, path, None, &[("email", "attacker@example.com"), ("password", "long-enough-1")], &[("origin", "https://evil.example")]).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{path}");
        assert!(h.get(header::SET_COOKIE).is_none(), "{path} must not set a cookie");
    }
}

#[test]
fn behind_a_local_proxy_each_visitor_gets_their_own_rate_limit_key() {
    use cms_harness::web::client_key;
    let mut h = HeaderMap::new();
    h.insert("x-forwarded-for", "203.0.113.9".parse().unwrap());
    let local: std::net::SocketAddr = "127.0.0.1:50000".parse().unwrap();
    let remote: std::net::SocketAddr = "198.51.100.7:50000".parse().unwrap();
    assert_eq!(client_key(&h, Some(local), false), "203.0.113.9", "the proxy on loopback reports the visitor");
    assert_eq!(client_key(&h, Some(remote), false), "198.51.100.7", "a direct caller cannot pick its own key");
    assert_eq!(client_key(&HeaderMap::new(), Some(local), false), "127.0.0.1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_wrong_passwords_still_lock_after_five() {
    let app = app();
    login_on(&app);
    signup(&app, "burst@example.com").await;
    let mut tasks = vec![];
    for _ in 0..12 {
        let a = app.clone();
        tasks.push(tokio::spawn(async move { api(&a, "/api/v1/members/login", json!({"email": "burst@example.com", "password": "wrong-password-x"}), None).await.0 }));
    }
    let mut wrong = 0;
    for t in tasks {
        if t.await.unwrap() == StatusCode::UNAUTHORIZED {
            wrong += 1;
        }
    }
    assert!(wrong <= 5, "{wrong} guesses got through; the limit is 5");
}

#[tokio::test]
async fn a_no_referrer_page_on_the_site_can_still_post_its_forms() {
    let app = app();
    login_on(&app);
    let same = [("origin", "null"), ("sec-fetch-site", "same-origin")];
    let (s, _, _) = post_form_with(&app, "/account/signup", None, &[("email", "nr@example.com"), ("password", "long-enough-1")], &same).await;
    assert_eq!(s, StatusCode::SEE_OTHER, "our own page with a no-referrer policy");
    let framed = [("origin", "null"), ("sec-fetch-site", "cross-site")];
    let (s, _, body) = post_form_with(&app, "/account/login", None, &[("email", "nr@example.com"), ("password", "long-enough-1")], &framed).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(body.contains("预览框"));
}

#[tokio::test]
async fn the_member_search_reads_what_a_person_types_as_it_is() {
    let app = app();
    login_on(&app);
    for email in ["sales_reader@example.com", "sales.writer@example.com", "salesxreader@example.com"] {
        signup(&app, email).await;
    }
    let found = |q: &str| ok(&app, &reader(), "list_members", json!({"query": q}))["total"].as_i64();
    assert_eq!(found("sales"), Some(3));
    assert_eq!(found("sales_reader"), Some(1), "an underscore is an underscore, not any one character");
    assert_eq!(found("%"), Some(0), "and a percent sign is not everything");
    assert_eq!(found("  "), Some(3), "nothing typed: everyone");
}
