//! Accounts that are handed out, not signed up for (a company's staff): a function makes a member, gives one a
//! new password, turns one off and on again; and visitors' own sign-up can be closed while login stays.

mod common;

use axum::http::{header, Request, StatusCode};
use common::*;
use cms_harness::Shared;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn post(app: &Shared, path: &str, body: Value, cookie: Option<&str>) -> (StatusCode, Option<String>, Value) {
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

async fn page(app: &Shared, path: &str, cookie: Option<&str>) -> (StatusCode, String) {
    let (s, _, body) = get_with(app, path, cookie).await;
    (s, body)
}

async fn login(app: &Shared, email: &str, password: &str) -> StatusCode {
    post(app, "/api/v1/members/login", json!({"email": email, "password": password}), None).await.0
}

/// A sign-in to surface `end`'s accounts, as an app with no page says it.
async fn login_at(app: &Shared, end: &str, email: &str, password: &str) -> StatusCode {
    post(app, "/api/v1/members/login", json!({"email": email, "password": password, "end": end}), None).await.0
}

/// A staff screen's function: what went wrong comes back as `error`, as a page would show it.
const STAFF: &str = "export default (req) => { const b = req.body; try {
  if (b.do === 'create') return { member: members.create(b.data) };
  if (b.do === 'password') return { member: members.setPassword(b.id, b.password) };
  if (b.do === 'status') return { member: members.setStatus(b.id, b.status), found: members.get(b.id) };
  return reply(400, { error: '?' });
} catch (e) { return { error: String(e.message) } } }";

fn staff_site(app: &Shared) {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(app, &builder(), "write_site_file", json!({"path": "_fn/staff.js", "content": STAFF, "note": "发账号"}));
    publish_all(app);
}

async fn staff(app: &Shared, body: Value) -> Value {
    let (s, _, v) = post(app, "/_fn/staff", body, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

fn members(app: &Shared) -> i64 {
    ok(app, &reader(), "list_members", json!({}))["total"].as_i64().unwrap()
}

#[tokio::test]
async fn a_function_makes_an_account_and_its_owner_logs_in() {
    let app = app();
    staff_site(&app);
    let made = staff(&app, json!({"do": "create", "data": {"email": " Li@Staff.Example ", "password": "abc123", "name": "老李", "tag": "仓库"}})).await;
    assert_eq!(made["member"], json!({"id": 1, "email": "li@staff.example", "name": "老李", "tag": "仓库", "end": "", "tags": ["仓库"]}), "who they are and their attributes, never the password");
    // Six characters will do for a password that is handed out; a visitor signing up still needs ten.
    assert_eq!(login(&app, "li@staff.example", "abc123").await, StatusCode::OK);
    assert_eq!(post(&app, "/api/v1/members/signup", json!({"email": "v@example.com", "password": "abc123"}), None).await.0, StatusCode::BAD_REQUEST);

    for (data, says) in [
        (json!({"email": "wang@staff.example", "password": "abc12"}), "6"),
        (json!({"email": "wang@staff.example"}), "密码"),
        (json!({"email": "wang@staff.example", "password": 123456}), "密码"),
        (json!({"email": "wang@nowhere", "password": "abc123"}), "邮箱"),
        (json!({"email": "wa ng", "password": "abc123"}), "账号"),
        (json!({"email": "li@staff.example", "password": "abc123"}), "已经有人用了"),
        (json!({"email": "wang@staff.example", "password": "abc123", "status": "x"}), "属性"),
        (json!({"email": "wang@staff.example", "password": "abc123", "tag": ["仓库"]}), "属性"),
    ] {
        let e = staff(&app, json!({"do": "create", "data": data})).await["error"].as_str().unwrap_or_default().to_string();
        assert!(e.contains(says), "{data}: {e}");
    }
    assert_eq!(members(&app), 1, "an account that was refused, even for its attributes, is not left behind");

    // Sign-up's pace (ten an hour from one address) is for visitors: a company takes on more than ten people.
    for i in 0..12 {
        let made = staff(&app, json!({"do": "create", "data": {"email": format!("p{i}@staff.example"), "password": "abc123"}})).await;
        assert!(made["member"]["id"].is_i64(), "{made}");
    }
    assert_eq!(members(&app), 13);
    // A trial run makes nobody.
    let tried = ok(&app, &reader(), "run_function", json!({"path": "/_fn/staff", "method": "POST", "body": {"do": "create", "data": {"email": "trial@staff.example", "password": "abc123"}}}));
    assert_eq!(tried["body"]["member"]["email"], "trial@staff.example", "{tried}");
    assert_eq!(members(&app), 13);
}

#[tokio::test]
async fn a_function_gives_a_new_password_and_turns_an_account_off_and_on() {
    let app = app();
    staff_site(&app);
    let (s, cookie, _) = post(&app, "/api/v1/members/signup", json!({"email": "m@example.com", "password": "long-enough-1"}), None).await;
    assert_eq!(s, StatusCode::OK);
    let cookie = cookie.unwrap();
    let me = |cookie: String| {
        let app = app.clone();
        async move { serde_json::from_str::<Value>(&page(&app, "/api/v1/members/me", Some(&cookie)).await.1).unwrap()["member"].clone() }
    };
    assert_eq!(me(cookie.clone()).await["id"], 1);

    // Forgotten: a new one is set for them, and wherever they were signed in ends.
    assert_eq!(staff(&app, json!({"do": "password", "id": 1, "password": "new456"})).await["member"]["email"], "m@example.com");
    assert_eq!(me(cookie.clone()).await, Value::Null, "the sessions they had are over");
    assert_eq!(login(&app, "m@example.com", "long-enough-1").await, StatusCode::UNAUTHORIZED);
    assert_eq!(login(&app, "m@example.com", "new456").await, StatusCode::OK);
    for (body, says) in [(json!({"do": "password", "id": 1, "password": "short"}), "6"), (json!({"do": "password", "id": 999, "password": "abc123"}), "999"), (json!({"do": "password", "id": "1", "password": "abc123"}), "编号")] {
        let e = staff(&app, body.clone()).await["error"].as_str().unwrap_or_default().to_string();
        assert!(e.contains(says), "{body}: {e}");
    }
    assert_eq!(login(&app, "m@example.com", "new456").await, StatusCode::OK, "a refused change changes nothing");

    // Off: they cannot log in and a function no longer finds them; on again: as before, attributes and all.
    ok(&app, &editor(), "set_member_data", json!({"id": 1, "data": {"tag": "销售"}, "note": "x"}));
    let (s, cookie, _) = post(&app, "/api/v1/members/login", json!({"email": "m@example.com", "password": "new456"}), None).await;
    assert_eq!(s, StatusCode::OK);
    let off = staff(&app, json!({"do": "status", "id": 1, "status": "disabled"})).await;
    assert_eq!((off["member"]["status"].as_str(), off["member"]["tag"].as_str(), off["found"].clone()), (Some("disabled"), Some("销售"), Value::Null), "{off}");
    assert_eq!(me(cookie.unwrap()).await, Value::Null);
    assert_eq!(login(&app, "m@example.com", "new456").await, StatusCode::FORBIDDEN);
    let on = staff(&app, json!({"do": "status", "id": 1, "status": "active"})).await;
    assert_eq!((on["member"]["status"].as_str(), on["found"]["tag"].as_str()), (Some("active"), Some("销售")), "{on}");
    assert_eq!(login(&app, "m@example.com", "new456").await, StatusCode::OK);
    assert!(staff(&app, json!({"do": "status", "id": 1, "status": "gone"})).await["error"].as_str().unwrap().contains("active"));
    assert!(staff(&app, json!({"do": "status", "id": 999, "status": "disabled"})).await["error"].as_str().unwrap().contains("999"));
}

#[tokio::test]
async fn sign_up_by_visitors_can_be_closed_while_login_stays() {
    let app = app();
    staff_site(&app);
    assert_eq!(post(&app, "/api/v1/members/signup", json!({"email": "early@example.com", "password": "long-enough-1"}), None).await.0, StatusCode::OK);
    assert!(page(&app, "/account/login", None).await.1.contains("/account/signup"), "the login page offers sign-up while it is open");
    assert!(err(&app, &editor(), "set_member_signup", json!({"enabled": false, "note": "x"})).contains("structure"));

    // A draft like any setting: nothing changes for visitors until it is published.
    assert_eq!(ok(&app, &builder(), "set_member_signup", json!({"enabled": false, "note": "账号都由后台发"}))["signup"], false);
    assert!(ok(&app, &reader(), "list_pending", json!({}))["items"].to_string().contains("member_signup"));
    assert_eq!(page(&app, "/account/signup", None).await.0, StatusCode::OK);
    publish_all(&app);

    assert_eq!(page(&app, "/account/signup", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, "/api/v1/members/signup", json!({"email": "late@example.com", "password": "long-enough-1"}), None).await.0, StatusCode::NOT_FOUND);
    let form = Request::post("/account/signup").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(axum::body::Body::from("email=late%40example.com&password=long-enough-1")).unwrap();
    assert_eq!(cms_harness::api::router(app.clone()).oneshot(form).await.unwrap().status(), StatusCode::NOT_FOUND);
    let (s, login_page) = page(&app, "/account/login", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(!login_page.contains("/account/signup"), "no link to a page that is not there");
    // Who has an account still logs in, and accounts are still handed out.
    assert_eq!(login(&app, "early@example.com", "long-enough-1").await, StatusCode::OK);
    assert_eq!(staff(&app, json!({"do": "create", "data": {"email": "li@staff.example", "password": "abc123"}})).await["member"]["email"], "li@staff.example");
    assert_eq!(login(&app, "li@staff.example", "abc123").await, StatusCode::OK);
    assert_eq!(members(&app), 2);

    ok(&app, &builder(), "set_member_signup", json!({"enabled": true, "note": "再打开"}));
    publish_all(&app);
    assert_eq!(post(&app, "/api/v1/members/signup", json!({"email": "late@example.com", "password": "long-enough-1"}), None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_surface_names_its_tags_and_the_admin_hands_out_accounts_under_it() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    for bad in [json!(["销售 仓库"]), json!(["销售、仓库"]), json!(["a,b"]), json!([""]), json!(["一二三四五六七八九十一二三四五六七八九十一"])] {
        assert!(err(&app, &builder(), "set_end", json!({"name": "staff", "title": "员工端", "tags": bad, "note": "x"})).contains("标签"), "{bad}");
    }
    let made = ok(&app, &builder(), "set_end", json!({"name": "staff", "title": "员工端", "tags": ["销售", "仓库", " 销售 "], "note": "x"}));
    assert_eq!(made["tags"], json!(["销售", "仓库"]), "trimmed, each once");
    ok(&app, &builder(), "set_end", json!({"name": "shop", "title": "门店", "tags": ["店员"], "note": "x"}));
    ok(&app, &builder(), "set_end", json!({"name": "plain", "title": "没有标签的端", "note": "x"}));
    publish_all(&app);

    // An account by hand: a plain name will do for someone with no mailbox, and six characters for a password.
    assert!(err(&app, &reader(), "create_member", json!({"email": "laoli", "password": "abc123", "note": "x"})).contains("write"));
    for (email, password, says) in [("a", "abc123", "账号"), ("lao li", "abc123", "账号"), ("lao@li", "abc123", "邮箱"), ("laoli", "abc12", "6")] {
        assert!(err(&app, &editor(), "create_member", json!({"email": email, "password": password, "note": "x"})).contains(says), "{email} {password}");
    }
    let li = ok(&app, &editor(), "create_member", json!({"email": " LaoLi ", "password": "abc123", "name": "老李", "end": "staff", "note": "新员工"}));
    assert_eq!((li["id"].as_i64(), li["email"].as_str(), li["name"].as_str(), li["status"].as_str()), (Some(1), Some("laoli"), Some("老李"), Some("active")), "{li}");
    assert!(!li.to_string().contains("abc123") && li.get("password").is_none());
    // Taken on its own surface, whatever its case.
    assert!(err(&app, &editor(), "create_member", json!({"email": "LAOLI", "password": "abc123", "end": "staff", "note": "x"})).contains("已经有人用了"));
    assert_eq!(login_at(&app, "staff", "LaoLi", "abc123").await, StatusCode::OK, "a plain account name logs in, whatever its case");
    assert_eq!(login_at(&app, "staff", "laoli", "abc124").await, StatusCode::UNAUTHORIZED);
    assert_eq!(login_at(&app, "staff", "nobody", "abc123").await, StatusCode::UNAUTHORIZED);
    // A visitor signing up is still asked for an email.
    assert_eq!(post(&app, "/api/v1/members/signup", json!({"email": "visitor", "password": "long-enough-1"}), None).await.0, StatusCode::BAD_REQUEST);

    // Tags: each surface's own, kept together in the member's `tag`.
    let tag = |app: &Shared| ok(app, &reader(), "list_members", json!({}))["items"][0]["data"]["tag"].clone();
    assert_eq!(ok(&app, &editor(), "set_member_tags", json!({"id": 1, "end": "staff", "tags": ["仓库", "销售"], "note": "x"}))["tags"], json!(["销售", "仓库"]), "in the surface's order");
    assert_eq!(tag(&app), "销售、仓库");
    ok(&app, &editor(), "set_member_tags", json!({"id": 1, "end": "shop", "tags": ["店员"], "note": "x"}));
    assert_eq!(tag(&app), "销售、仓库、店员");
    ok(&app, &editor(), "set_member_tags", json!({"id": 1, "end": "staff", "tags": ["仓库"], "note": "x"}));
    assert_eq!(tag(&app), "店员、仓库", "another surface's tags stay");
    assert!(err(&app, &editor(), "set_member_tags", json!({"id": 1, "end": "staff", "tags": ["店员"], "note": "x"})).contains("店员"));
    assert!(err(&app, &editor(), "set_member_tags", json!({"id": 1, "end": "nope", "tags": [], "note": "x"})).contains("nope"));
    assert!(err(&app, &editor(), "set_member_tags", json!({"id": 9, "end": "staff", "tags": [], "note": "x"})).contains("9"));
    ok(&app, &editor(), "set_member_tags", json!({"id": 1, "end": "shop", "tags": [], "note": "x"}));
    ok(&app, &editor(), "set_member_tags", json!({"id": 1, "end": "staff", "tags": [], "note": "x"}));
    assert_eq!(tag(&app), Value::Null, "no tags: the attribute is gone");
    ok(&app, &editor(), "set_member_password", json!({"id": 1, "password": "new456", "note": "忘了"}));
    assert_eq!(login_at(&app, "staff", "laoli", "new456").await, StatusCode::OK);

    // The People page: under each surface that names tags, in the nav and at its address.
    let session = admin_session(&app, "builder").await;
    let (s, _, people) = get_with(&app, "/admin/e/staff/people", Some(&session.0)).await;
    assert_eq!(s, StatusCode::OK);
    assert!(people.contains("老李") && people.contains("laoli") && people.contains("/admin/e/staff/people/1/tags") && people.contains("/admin/e/shop/people"), "the page, and the nav's link to the other surface's: {people}");
    assert!(!people.contains("/admin/e/plain/people"), "a surface with no tags has no People page");
    assert_eq!(get_with(&app, "/admin/e/plain/people", Some(&session.0)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(get_with(&app, "/admin/e/nope/people", Some(&session.0)).await.0, StatusCode::NOT_FOUND);
    assert_ne!(get_with(&app, "/admin/e/staff/people", None).await.0, StatusCode::OK, "the admin's, like every page of it");

    let (s, _, body) = post_form(&app, "/admin/e/staff/people", Some(&session), &[("name", "小周"), ("account", "xiaozhou"), ("password", "abc123"), ("tag", "销售"), ("tag", "仓库")]).await;
    assert_eq!(s, StatusCode::SEE_OTHER, "{body}");
    let zhou = ok(&app, &reader(), "list_members", json!({"query": "xiaozhou"}))["items"][0].clone();
    assert_eq!((zhou["id"].as_i64(), zhou["name"].as_str(), zhou["data"]["tag"].as_str()), (Some(2), Some("小周"), Some("销售、仓库")));
    assert_eq!(login_at(&app, "staff", "xiaozhou", "abc123").await, StatusCode::OK);
    // What goes wrong is said on the page, what was typed stays, and nobody is half made.
    let (s, _, body) = post_form(&app, "/admin/e/staff/people", Some(&session), &[("name", "小吴"), ("account", "xiaowu"), ("password", "abc"), ("tag", "仓库")]).await;
    assert!(s == StatusCode::BAD_REQUEST && body.contains("6") && body.contains("value=\"xiaowu\"") && !body.contains("value=\"abc\""), "{body}");
    let (s, _, _) = post_form(&app, "/admin/e/staff/people", Some(&session), &[("name", "小吴"), ("account", "xiaowu"), ("password", "abc123"), ("tag", "店员")]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(members(&app), 2);
    assert_eq!(post_form(&app, "/admin/e/staff/people", None, &[("name", "x"), ("account", "xx"), ("password", "abc123")]).await.0, StatusCode::UNAUTHORIZED, "the admin's alone");
    assert_eq!(members(&app), 2);

    // One tag by a click, the others as they were; a new password; off and on.
    let click = |tag: &'static str, on: &'static str| {
        let (app, session) = (app.clone(), session.clone());
        async move { post_form(&app, "/admin/e/staff/people/2/tags", Some(&session), &[("tag", tag), ("on", on)]).await.0 }
    };
    assert_eq!(click("销售", "0").await, StatusCode::SEE_OTHER);
    let of = |app: &Shared| ok(app, &reader(), "list_members", json!({"query": "xiaozhou"}))["items"][0]["data"]["tag"].clone();
    assert_eq!(of(&app), "仓库");
    assert_eq!(click("销售", "1").await, StatusCode::SEE_OTHER);
    assert_eq!(of(&app), "销售、仓库");
    assert_eq!(click("店员", "1").await, StatusCode::BAD_REQUEST, "not this surface's tag");
    assert_eq!(post_form(&app, "/admin/e/staff/people/2/password", Some(&session), &[("password", "fresh789")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!((login_at(&app, "staff", "xiaozhou", "abc123").await, login_at(&app, "staff", "xiaozhou", "fresh789").await), (StatusCode::UNAUTHORIZED, StatusCode::OK));
    assert_eq!(post_form(&app, "/admin/e/staff/people/2/status", Some(&session), &[("status", "disabled")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(login_at(&app, "staff", "xiaozhou", "fresh789").await, StatusCode::FORBIDDEN);
    assert_eq!(of(&app), "销售、仓库", "what they carried waits for them");
    assert_eq!(post_form(&app, "/admin/e/staff/people/2/status", Some(&session), &[("status", "active")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(login_at(&app, "staff", "xiaozhou", "fresh789").await, StatusCode::OK);
}

#[tokio::test]
async fn the_people_page_comes_by_itself_for_a_surface_that_deals_with_who_is_signed_in() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    // Nobody names tags or asks for a page: one surface's function reads the member, one keeps a door, one is
    // pages for anyone.
    ok(&app, &builder(), "set_end", json!({"name": "desk", "title": "前台", "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "desk/_fn/mine.js", "content": "export default (req) => req.member ? { name: req.member.name } : reply(401, {})", "note": "x"}));
    ok(&app, &builder(), "set_end", json!({"name": "club", "title": "会员区", "enter": "members", "note": "x"}));
    ok(&app, &builder(), "set_end", json!({"name": "leaflet", "title": "宣传页", "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "leaflet/index.html", "content": "<h1>欢迎</h1>", "note": "x"}));
    let session = admin_session(&app, "builder").await;
    let (s, _, page) = get_with(&app, "/admin/e/desk/people", Some(&session.0)).await;
    assert_eq!(s, StatusCode::OK, "drafts count: the page is there while the surface is being built");
    assert!(page.contains("/admin/e/club/people") && !page.contains("/admin/e/leaflet/people"), "the nav lists it under each surface that needs it: {page}");
    // Last under the surface: after the content its files use.
    let nav = &page[page.find("data-end=\"desk\"").unwrap()..];
    assert!(nav[..nav.find("</details>").unwrap()].trim_end().ends_with("</div>") && nav.find("/admin/e/desk/people").unwrap() < nav.find("</details>").unwrap());
    assert!(!page.contains("tagpick"), "no tags named: accounts only");
    assert_eq!(get_with(&app, "/admin/e/club/people", Some(&session.0)).await.0, StatusCode::OK);
    assert_eq!(get_with(&app, "/admin/e/leaflet/people", Some(&session.0)).await.0, StatusCode::NOT_FOUND);
    // An account made there carries no tag.
    assert_eq!(post_form(&app, "/admin/e/desk/people", Some(&session), &[("name", "小周"), ("account", "xiaozhou"), ("password", "abc123")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(ok(&app, &reader(), "list_members", json!({}))["items"][0]["data"], json!({}));
}

#[tokio::test]
async fn guesses_at_a_plain_account_name_are_counted_like_any_login() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    publish_all(&app);
    ok(&app, &editor(), "create_member", json!({"email": "laoli", "password": "abc123", "note": "x"}));
    // A name with no @ in it, and a name nobody has: neither is answered without being counted.
    for _ in 0..5 {
        assert_eq!(login(&app, "laoli", "abc124").await, StatusCode::UNAUTHORIZED);
        assert_eq!(login(&app, "nobody-here", "abc123").await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(login(&app, "laoli", "abc123").await, StatusCode::TOO_MANY_REQUESTS, "five wrong for the name from one address: even the right password waits");
    assert_eq!(login(&app, "nobody-here", "abc123").await, StatusCode::TOO_MANY_REQUESTS, "a name nobody has is counted the same");
}
