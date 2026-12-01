//! What a hunt through the members' code found, each as the request that went wrong: rules that could not name
//! a member's surface, an app's token that was nobody, an upgrade that moved people, a removed surface's accounts
//! coming back, a form sent as a visitor, a sign-up page on the wrong switch, and attributes retyped on saving.
mod common;
use axum::http::{header, HeaderMap, Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// A request with the headers given; the answer's status, headers and body.
async fn ask(app: &cms_harness::Shared, mut req: axum::http::request::Builder, headers: &[(header::HeaderName, String)], body: Option<Value>) -> (StatusCode, HeaderMap, String) {
    for (name, value) in headers {
        req = req.header(name, value);
    }
    let body = match body {
        Some(b) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            axum::body::Body::from(b.to_string())
        }
        None => axum::body::Body::empty(),
    };
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

/// What a browser on page `from` of this server sends, signed in with `cookie`.
fn browser(from: &str, cookie: Option<&str>) -> Vec<(header::HeaderName, String)> {
    let mut h = vec![(header::REFERER, format!("http://127.0.0.1:4200{from}"))];
    h.extend(cookie.map(|c| (header::COOKIE, c.to_string())));
    h
}

/// What an app with no page sends: its token, and nothing about where it is.
fn app_with(token: &str) -> Vec<(header::HeaderName, String)> {
    vec![(header::AUTHORIZATION, format!("Bearer {token}"))]
}

fn parsed(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or(Value::Null)
}

/// Signs `account` in from page `from`: the session cookie, or the refusal.
async fn sign_in(app: &cms_harness::Shared, from: &str, account: &str) -> Result<String, String> {
    let (s, h, body) = ask(app, Request::post("/api/v1/members/login"), &browser(from, None), Some(json!({ "email": account, "password": "abc12345" }))).await;
    match s {
        StatusCode::OK => Ok(h[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string()),
        _ => Err(body),
    }
}

const WHO: &str = "<p>who:{% if member %}{{ member.email }}@{{ member.end }}{% else %}nobody{% endif %}</p>";

/// A site with a shop surface for staff, whose accounts are its own: one account of each.
fn setup(app: &cms_harness::Shared) {
    let b = builder();
    ok(app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(app, &b, "set_end", json!({ "name": "shop", "title": "门店端", "enter": "members", "tags": ["店员"], "note": "n" }));
    for path in ["index.html", "shop/index.html"] {
        ok(app, &b, "write_site_file", json!({ "path": path, "content": WHO, "note": "n" }));
    }
    ok(app, &b, "create_member", json!({ "email": "visitor@example.com", "password": "abc12345", "name": "访客", "note": "n" }));
    ok(app, &b, "create_member", json!({ "email": "laozhou", "password": "abc12345", "name": "周", "end": "shop", "data": { "tag": "店员" }, "note": "n" }));
    publish_all(app);
}

fn collection(app: &cms_harness::Shared, name: &str, access: Value) {
    let mut def = json!({ "name": name, "title": name, "note": "n", "fields": [{ "name": "what", "title": "内容", "type": "text", "required": true }] });
    def.as_object_mut().unwrap().extend(access.as_object().unwrap().clone());
    ok(app, &builder(), "create_collection", def);
}

#[tokio::test]
async fn a_rule_keeps_a_collection_to_one_surfaces_accounts() {
    let app = app();
    setup(&app);
    // The shop's orders are the shop's people's; a notice is written by the site's own members.
    collection(&app, "orders", json!({ "read": "member.end == 'shop'", "create": "member.end == 'shop'" }));
    collection(&app, "notices", json!({ "read": "public", "create": "member and member.end == ''" }));
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "enter": "member.end == 'shop'", "note": "a door may say it too" }));
    publish_all(&app);
    let site = sign_in(&app, "/", "visitor@example.com").await.unwrap();
    let shop = sign_in(&app, "/shop/", "laozhou").await.unwrap();
    let send = |path: &'static str, from: &'static str, cookie: String| {
        let app = app.clone();
        async move { ask(&app, Request::post(path), &browser(from, Some(&cookie)), Some(json!({ "what": "一件" }))).await.0 }
    };
    assert_eq!(send("/api/v1/content/orders", "/shop/", shop.clone()).await, StatusCode::CREATED);
    assert_eq!(send("/api/v1/content/orders", "/", site.clone()).await, StatusCode::FORBIDDEN, "the site's account is not the shop's");
    assert_eq!(send("/api/v1/content/notices", "/", site.clone()).await, StatusCode::CREATED);
    assert_eq!(send("/api/v1/content/notices", "/shop/", shop.clone()).await, StatusCode::FORBIDDEN);
    let total = |from: &'static str, cookie: Option<String>| {
        let app = app.clone();
        async move { parsed(&ask(&app, Request::get("/api/v1/content/orders"), &browser(from, cookie.as_deref()), None).await.2)["total"].clone() }
    };
    assert_eq!(total("/shop/", Some(shop)).await, 1);
    assert_eq!(total("/", Some(site)).await, 0);
    assert_eq!(total("/", None).await, 0);
}

#[tokio::test]
async fn an_app_with_a_token_is_its_account_on_the_json_api() {
    let app = app();
    setup(&app);
    collection(&app, "notes", json!({ "read": "owner", "create": "members" }));
    publish_all(&app);
    // An app says whose accounts it means once, when it signs in: its token is that account from then on.
    let (s, _, body) = ask(&app, Request::post("/api/v1/members/login"), &[], Some(json!({ "email": "laozhou", "password": "abc12345", "end": "shop", "session": "token" }))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let token = parsed(&body)["token"].as_str().unwrap().to_string();
    let (_, _, me) = ask(&app, Request::get("/api/v1/members/me"), &app_with(&token), None).await;
    assert_eq!(parsed(&me)["member"]["email"], "laozhou", "{me}");
    let (s, _, made) = ask(&app, Request::post("/api/v1/content/notes"), &app_with(&token), Some(json!({ "what": "记一笔" }))).await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    let (s, _, mine) = ask(&app, Request::get("/api/v1/content/notes"), &app_with(&token), None).await;
    assert_eq!((s, parsed(&mine)["total"].clone()), (StatusCode::OK, json!(1)), "the note is theirs: {mine}");
    // A browser's page still says where it is: on the site's pages the shop's account is a visitor.
    let shop = sign_in(&app, "/shop/", "laozhou").await.unwrap();
    let (_, _, me) = ask(&app, Request::get("/api/v1/members/me"), &browser("/", Some(&shop)), None).await;
    assert!(parsed(&me)["member"].is_null(), "{me}");
}

#[test]
fn a_surfaces_own_address_says_whose_page_a_request_came_from() {
    use cms_harness::web::members::{at_surface, sent_from, AT_SURFACE};
    let mut h = HeaderMap::new();
    h.insert(header::REFERER, "https://teacher.example.com/grade?x=1".parse().unwrap());
    // Only the front door says it: what a client sends under that name is not heard.
    h.insert(AT_SURFACE, "shop".parse().unwrap());
    at_surface(&mut h, None);
    assert_eq!(sent_from(&h), "/grade");
    // On the surface's own address its pages have no folder in their paths: the address says it.
    at_surface(&mut h, Some("https://teacher.example.com"));
    assert_eq!(sent_from(&h), "/teacher/grade");
    h.remove(header::REFERER);
    assert_eq!(sent_from(&h), "/teacher/");
    // No page at all (an app): nothing, which `members::at` reads as the account's own surface.
    assert_eq!(sent_from(&HeaderMap::new()), "");
}

/// The same through the front door. It passes once `web::security_headers` calls `members::at_surface` (see that
/// function): take the `ignore` away then.
#[tokio::test]
async fn on_its_own_subdomain_a_surfaces_account_is_itself_on_the_json_api() {
    let app = app_at("https://example.com");
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(&app, &b, "set_end", json!({ "name": "teacher", "title": "老师端", "enter": "members", "note": "n" }));
    ok(&app, &b, "write_site_file", json!({ "path": "teacher/grade.html", "content": WHO, "note": "n" }));
    ok(&app, &b, "create_member", json!({ "email": "wang", "password": "abc12345", "end": "teacher", "note": "n" }));
    publish_all(&app);
    let _ = app.env_end_subdomains.set(true);
    let at = |cookie: Option<&str>| {
        let mut h = vec![(header::HOST, "teacher.example.com".to_string()), (header::ORIGIN, "https://teacher.example.com".to_string()), (header::REFERER, "https://teacher.example.com/grade".to_string())];
        h.extend(cookie.map(|c| (header::COOKIE, c.to_string())));
        h
    };
    let (s, h, body) = ask(&app, Request::post("/api/v1/members/login"), &at(None), Some(json!({ "email": "wang", "password": "abc12345" }))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let cookie = h[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let (_, _, me) = ask(&app, Request::get("/api/v1/members/me"), &at(Some(&cookie)), None).await;
    assert_eq!(parsed(&me)["member"]["email"], "wang", "{me}");
}

#[tokio::test]
async fn an_upgrade_gives_a_surface_its_people_where_its_tags_tell_them_and_shuts_nobody_out() {
    // A database a second connection can open: the upgrade is a newer server opening it.
    let old = pooled_app();
    let b = builder();
    ok(&old, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(&old, &b, "set_end", json!({ "name": "shop", "title": "门店端", "enter": "members", "tags": ["店员"], "note": "n" }));
    ok(&old, &b, "set_end", json!({ "name": "teacher", "title": "老师端", "enter": "member.kind == 'teacher'", "note": "n" }));
    for path in ["index.html", "shop/index.html", "teacher/index.html"] {
        ok(&old, &b, "write_site_file", json!({ "path": path, "content": WHO, "note": "n" }));
    }
    ok(&old, &b, "create_member", json!({ "email": "visitor@example.com", "password": "abc12345", "note": "n" }));
    ok(&old, &b, "create_member", json!({ "email": "laozhou", "password": "abc12345", "data": { "tag": "店员" }, "note": "n" }));
    ok(&old, &b, "create_member", json!({ "email": "wang@example.com", "password": "abc12345", "data": { "kind": "teacher" }, "note": "n" }));
    publish_all(&old);
    // As an older environment had them: one list of accounts for every surface, and no word of whose each is.
    // (The index that names the column goes first, or SQLite will not let the column go.)
    old.conn().execute_batch("DROP INDEX IF EXISTS members_account; ALTER TABLE members DROP COLUMN surface").unwrap();
    // The first server is kept to the end: on Postgres a test's database is gone when the connection that
    // made it closes (`Connection::open_scratch`).
    let app = app_on(another_server(&old).expect("a database a second server can open"));

    // The shop's man, told by the shop's tag, is the shop's now: he signs in there and nowhere else.
    sign_in(&app, "/shop/", "laozhou").await.unwrap();
    for from in ["/", "/teacher/"] {
        assert!(sign_in(&app, from, "laozhou").await.is_err(), "laozhou from {from}");
    }
    // The teachers' surface has no tags to tell its people by: it goes on taking the site's list, so the site's
    // people sign in from the site and from there, as they did.
    for account in ["visitor@example.com", "wang@example.com"] {
        for from in ["/", "/teacher/"] {
            sign_in(&app, from, account).await.unwrap_or_else(|e| panic!("{account} from {from}: {e}"));
        }
    }
    let page = |path: &'static str, cookie: String| {
        let app = app.clone();
        async move { ask(&app, Request::get(path), &browser(path, Some(&cookie)), None).await }
    };
    let (zhou, wang) = (sign_in(&app, "/shop/", "laozhou").await.unwrap(), sign_in(&app, "/teacher/", "wang@example.com").await.unwrap());
    assert!(page("/shop/", zhou.clone()).await.2.contains("who:laozhou@shop"));
    assert!(page("/", zhou).await.2.contains("who:nobody"));
    assert!(page("/teacher/", wang.clone()).await.2.contains("who:wang@example.com@"), "the door's condition is asked of them, as before");
    assert!(page("/shop/", wang).await.0.is_redirection(), "the site's account is nobody on the shop");
    // Where each one is now, and nothing waits to be published.
    assert_eq!(ok(&app, &reader(), "list_members", json!({ "end": "site" }))["total"], 2);
    assert_eq!(ok(&app, &reader(), "list_members", json!({ "end": "shop" }))["total"], 1);
    let ends = ok(&app, &reader(), "list_ends", json!({}));
    let end = |name: &str| ends.as_array().unwrap().iter().find(|e| e["name"] == name).cloned().unwrap();
    for (name, accounts) in [("shop", Value::Null), ("teacher", json!(""))] {
        let e = end(name);
        assert_eq!((&e["accounts"], &e["status"], &e["pending"]), (&accounts, &json!("published"), &json!(false)), "{e}");
    }
    // A surface made from now on has accounts of its own.
    assert!(ok(&app, &b, "set_end", json!({ "name": "depot", "title": "仓库端", "note": "n" }))["accounts"].is_null());
    drop(old);
}

#[tokio::test]
async fn a_surface_others_take_accounts_from_stays_and_a_name_with_accounts_is_not_given_out_again() {
    let app = app();
    setup(&app);
    let b = builder();
    ok(&app, &b, "set_end", json!({ "name": "desk", "title": "前台", "enter": "members", "accounts": "shop", "note": "n" }));
    // Removing the shop would leave the desk's people signing in with accounts nobody can look after.
    let refused = err(&app, &b, "delete_end", json!({ "name": "shop", "note": "n" }));
    assert!(refused.contains("desk"), "{refused}");
    ok(&app, &b, "set_end", json!({ "name": "desk", "accounts": "desk", "note": "n" }));
    // Removed and not yet published, it is put back as it was: its accounts are still its own.
    ok(&app, &b, "delete_end", json!({ "name": "shop", "note": "n" }));
    ok(&app, &b, "set_end", json!({ "name": "shop", "title": "门店端", "enter": "members", "tags": ["店员"], "note": "n" }));
    ok(&app, &b, "delete_end", json!({ "name": "shop", "note": "n" }));
    publish_all(&app);
    // Gone from the site, its accounts are still there. A new surface under the name would let them all in.
    let refused = err(&app, &b, "set_end", json!({ "name": "shop", "title": "新门店", "note": "n" }));
    assert!(refused.contains("shop") && refused.contains('1'), "{refused}");
    // Turned off, they are nobody's way in: the name is free, and they are on its People page to see.
    let id = ok(&app, &reader(), "list_members", json!({ "end": "shop" }))["items"][0]["id"].clone();
    ok(&app, &b, "set_member_status", json!({ "id": id, "status": "disabled", "note": "n" }));
    ok(&app, &b, "set_end", json!({ "name": "shop", "title": "新门店", "note": "n" }));
}

#[tokio::test]
async fn a_form_is_sent_by_the_member_of_the_page_it_was_on() {
    let app = app();
    setup(&app);
    collection(&app, "asks", json!({ "read": "owner", "create": "members" }));
    publish_all(&app);
    let shop = sign_in(&app, "/shop/", "laozhou").await.unwrap();
    // The form is on a page of the shop and goes back to the site's home page afterwards.
    let (s, _, body) = post_form_with(&app, "/asks/new", None, &[("what", "要一箱"), ("next", "/")], &[("referer", "http://127.0.0.1:4200/shop/order"), ("cookie", &shop)]).await;
    assert_eq!(s, StatusCode::SEE_OTHER, "{body}");
    let (_, _, mine) = ask(&app, Request::get("/api/v1/content/asks"), &browser("/shop/", Some(&shop)), None).await;
    assert_eq!(parsed(&mine)["total"], 1, "it is theirs: {mine}");
}

#[tokio::test]
async fn the_sign_up_page_is_there_where_signing_up_is_open() {
    let app = app();
    setup(&app);
    let b = builder();
    let page = |path: &'static str| {
        let app = app.clone();
        async move { get_with(&app, path, None).await }
    };
    // The site lets visitors sign up, the shop hands its accounts out: no sign-up page for the shop, and its
    // login page does not point at one.
    assert_eq!(page("/account/signup").await.0, StatusCode::OK);
    assert_eq!(page("/account/signup?next=%2Fshop%2F").await.0, StatusCode::NOT_FOUND);
    assert!(page("/account/login").await.2.contains("/account/signup"));
    assert!(!page("/account/login?next=%2Fshop%2F").await.2.contains("/account/signup"));
    // Nor does the page a wrong password comes back to.
    let (s, _, body) = post_form(&app, "/account/login", None, &[("email", "laozhou"), ("password", "not-this-one"), ("next", "/shop/")]).await;
    assert!(s == StatusCode::UNAUTHORIZED && !body.contains("/account/signup"), "{s} {body}");
    // The other way round.
    ok(&app, &b, "set_member_signup", json!({ "enabled": false, "note": "n" }));
    ok(&app, &b, "set_end", json!({ "name": "shop", "signup": true, "note": "n" }));
    publish_all(&app);
    assert_eq!(page("/account/signup").await.0, StatusCode::NOT_FOUND);
    assert_eq!(page("/account/signup?next=%2Fshop%2F").await.0, StatusCode::OK);
    // A sign-up refused there (a short password) shows the page again, still the shop's.
    let (s, _, body) = post_form(&app, "/account/signup", None, &[("email", "new@example.com"), ("password", "short"), ("next", "/shop/")]).await;
    assert!(s == StatusCode::BAD_REQUEST && body.contains("action=\"/account/signup\""), "{s} {body}");
}

#[tokio::test]
async fn saving_one_attribute_leaves_the_others_as_they_were() {
    let app = app();
    setup(&app);
    let session = admin_session(&app, "builder").await;
    // A function kept a staff code and a phone number as text.
    let lin = ok(&app, &builder(), "create_member", json!({ "email": "xiaolin", "password": "abc12345", "end": "shop", "data": { "code": "007", "phone": "13800138000", "on": "true" }, "note": "n" }));
    let id = lin["id"].as_i64().unwrap();
    // The admin adds a level and a nickname; the form sends every attribute back as the text it showed.
    let sent = [("k", "code"), ("v", "007"), ("k", "phone"), ("v", "13800138000"), ("k", "on"), ("v", "true"), ("k", "level"), ("v", "2"), ("k", "nick"), ("v", "nan")];
    assert_eq!(post_form(&app, &format!("/admin/e/shop/people/{id}/data"), Some(&session), &sent).await.0, StatusCode::SEE_OTHER);
    let after = ok(&app, &reader(), "list_members", json!({ "end": "shop", "query": "xiaolin" }));
    assert_eq!(after["items"][0]["data"], json!({ "code": "007", "phone": "13800138000", "on": "true", "level": 2, "nick": "nan" }), "{after}");
    // A text attribute that is changed is still text.
    let sent = [("k", "code"), ("v", "008"), ("k", "level"), ("v", "3")];
    assert_eq!(post_form(&app, &format!("/admin/e/shop/people/{id}/data"), Some(&session), &sent).await.0, StatusCode::SEE_OTHER);
    let after = ok(&app, &reader(), "list_members", json!({ "end": "shop", "query": "xiaolin" }));
    assert_eq!(after["items"][0]["data"], json!({ "code": "008", "level": 3 }), "{after}");
}

#[tokio::test]
async fn a_way_back_with_a_question_in_it_still_means_its_surface() {
    let app = app();
    setup(&app);
    let (s, h, body) = post_form(&app, "/account/login", None, &[("email", "laozhou"), ("password", "abc12345"), ("next", "/shop?tab=1")]).await;
    assert_eq!(s, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(h[header::LOCATION], "/shop?tab=1");
}
