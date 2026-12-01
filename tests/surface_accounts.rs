//! Each surface has its own accounts: an account signs in where it belongs and is nobody on any other surface,
//! its pages, its functions and the content they ask for alike. A surface can take another's accounts when the
//! very same people use both.
mod common;
use axum::http::{header, HeaderMap, Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// A request as a browser on page `from` of this server sends it.
async fn ask(app: &cms_harness::Shared, req: axum::http::request::Builder, from: &str, cookie: Option<&str>, body: Option<Value>) -> (StatusCode, HeaderMap, String) {
    let mut req = req.header(header::REFERER, format!("http://127.0.0.1:4200{from}"));
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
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

/// Signs `account` in from page `from`: the session cookie, or the refusal.
async fn sign_in(app: &cms_harness::Shared, from: &str, account: &str) -> Result<String, String> {
    let (s, h, body) = ask(app, Request::post("/api/v1/members/login"), from, None, Some(json!({ "email": account, "password": "abc12345" }))).await;
    match s {
        StatusCode::OK => Ok(h[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string()),
        _ => Err(body),
    }
}

/// A site with a shop surface for staff and a members' area that takes the site's accounts; every page says
/// who is signed in, and the shop has a function that does too.
fn setup(app: &cms_harness::Shared) {
    let b = builder();
    ok(app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(app, &b, "set_end", json!({ "name": "shop", "title": "门店端", "enter": "members", "tags": ["店员"], "note": "n" }));
    ok(app, &b, "set_end", json!({ "name": "club", "title": "会员中心", "enter": "members", "accounts": "site", "note": "n" }));
    for path in ["index.html", "shop/index.html", "club/index.html"] {
        ok(app, &b, "write_site_file", json!({ "path": path, "content": "<p>who:{% if member %}{{ member.email }}@{{ member.end }}{% else %}nobody{% endif %}</p>", "note": "n" }));
    }
    ok(app, &b, "write_site_file", json!({ "path": "shop/_fn/me.js", "content": "export default (req) => { const other = members.get(1); return { me: req.member ? req.member.email : null, other: other ? other.email : null }; }", "note": "n" }));
    ok(app, &b, "create_member", json!({ "email": "visitor@example.com", "password": "abc12345", "name": "访客", "note": "n" }));
    ok(app, &b, "create_member", json!({ "email": "laozhou", "password": "abc12345", "name": "周", "end": "shop", "data": { "tag": "店员" }, "note": "n" }));
    publish_all(app);
}

#[tokio::test]
async fn an_account_signs_in_where_it_belongs_and_is_nobody_elsewhere() {
    let app = app();
    setup(&app);
    // Each signs in from a page of its own surface, and from no other.
    let site = sign_in(&app, "/", "visitor@example.com").await.expect("the site's account on the site");
    let shop = sign_in(&app, "/shop/", "laozhou").await.expect("the shop's account on the shop");
    let wrong = sign_in(&app, "/shop/", "visitor@example.com").await.unwrap_err();
    assert_eq!(wrong, sign_in(&app, "/shop/", "nobody-at-all").await.unwrap_err(), "said as an account that is not there");
    assert!(sign_in(&app, "/", "laozhou").await.is_err());
    // Pages: an account is someone on its own surface and a visitor on another, sent to sign in at its door.
    let page = |path: &'static str, cookie: String| {
        let app = app.clone();
        async move { ask(&app, Request::get(path), path, Some(&cookie), None).await }
    };
    assert!(page("/", site.clone()).await.2.contains("who:visitor@example.com@"));
    assert!(page("/", shop.clone()).await.2.contains("who:nobody"));
    assert!(page("/shop/", shop.clone()).await.2.contains("who:laozhou@shop"));
    let (s, h, _) = page("/shop/", site.clone()).await;
    assert!(s.is_redirection() && h[header::LOCATION].to_str().unwrap().starts_with("/account/login"), "{s}");
    // A surface that takes the site's accounts: the site's account is someone there, the shop's is not.
    assert!(page("/club/", site.clone()).await.2.contains("who:visitor@example.com@"));
    let (s, _, body) = page("/club/", shop.clone()).await;
    assert!(s.is_redirection() && !body.contains("who:laozhou"), "{s} {body}");
    // A function knows only its own surface's accounts: the caller, and any it looks up.
    let (_, _, out) = ask(&app, Request::get("/shop/_fn/me"), "/shop/", Some(&shop), None).await;
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), json!({ "me": "laozhou", "other": null }), "account 1 is the site's");
    // Who am I, as the page asking takes accounts.
    let me = |from: &'static str, cookie: String| {
        let app = app.clone();
        async move { serde_json::from_str::<Value>(&ask(&app, Request::get("/api/v1/members/me"), from, Some(&cookie), None).await.2).unwrap() }
    };
    assert_eq!(me("/shop/", shop.clone()).await["member"]["email"], "laozhou");
    assert!(me("/", shop.clone()).await["member"].is_null());
}

#[tokio::test]
async fn signing_up_is_open_only_where_it_is_said() {
    let app = app();
    setup(&app);
    let b = builder();
    let up = |from: &'static str, email: &'static str| {
        let app = app.clone();
        async move { ask(&app, Request::post("/api/v1/members/signup"), from, None, Some(json!({ "email": email, "password": "long-enough-1", "name": "x" }))).await.0 }
    };
    // The site's own sign-up is on wherever member login is (`set_member_signup`); a surface's is off unless said.
    assert_eq!(up("/", "a@example.com").await, StatusCode::OK);
    assert_eq!(up("/shop/", "b@example.com").await, StatusCode::NOT_FOUND);
    ok(&app, &b, "set_end", json!({ "name": "shop", "signup": true, "note": "n" }));
    publish_all(&app);
    assert_eq!(up("/shop/", "b@example.com").await, StatusCode::OK);
    let made = ok(&app, &b, "list_members", json!({ "end": "shop" }));
    assert!(made["items"].as_array().unwrap().iter().any(|m| m["email"] == "b@example.com" && m["end"] == "shop"), "{made}");
    // An app with no page says whose accounts it means.
    let (s, _, _) = ask(&app, Request::post("/api/v1/members/login"), "", None, Some(json!({ "email": "laozhou", "password": "abc12345", "end": "shop", "session": "token" }))).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn each_people_page_holds_its_own_surfaces_accounts() {
    let app = app();
    setup(&app);
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, site) = get_with(&app, "/admin/people", Some(&cookie)).await;
    assert!(site.contains("visitor@example.com") && !site.contains("laozhou") && site.contains("网站 · 配置"), "{site}");
    let (_, _, shop) = get_with(&app, "/admin/e/shop/people", Some(&cookie)).await;
    assert!(shop.contains("laozhou") && !shop.contains("visitor@example.com"), "{shop}");
    // A surface that takes another's accounts has no page of its own.
    assert_eq!(get_with(&app, "/admin/e/club/people", Some(&cookie)).await.0, StatusCode::NOT_FOUND);
    // The site's people are in the site's Setup folder; there is no list of everyone besides.
    let (_, _, nav) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(nav.contains("href=\"/admin/people\"") && !nav.contains("用户管理") && !nav.contains("href=\"/admin/members\""), "{nav}");
    let (s, h, _) = get_with(&app, "/admin/members", Some(&cookie)).await;
    assert_eq!((s, h[header::LOCATION].to_str().unwrap()), (StatusCode::PERMANENT_REDIRECT, "/admin/people"));
    // A page acts only on its own accounts: the site's account is nobody on the shop's page.
    let session = admin_session(&app, "editor").await;
    let id = ok(&app, &reader(), "list_members", json!({ "end": "site" }))["items"][0]["id"].as_i64().unwrap();
    let (s, _, body) = post_form(&app, &format!("/admin/e/shop/people/{id}/status"), Some(&session), &[("status", "disabled")]).await;
    assert!(s == StatusCode::BAD_REQUEST && body.contains(&format!("没有编号为 {id} 的用户。")), "{s} {body}");
    // Made there, an account is that surface's; its attributes are changed there too.
    assert_eq!(post_form(&app, "/admin/e/shop/people", Some(&session), &[("name", "小林"), ("account", "xiaolin"), ("password", "abc123")]).await.0, StatusCode::SEE_OTHER);
    let shop_people = ok(&app, &reader(), "list_members", json!({ "end": "shop" }));
    let lin = shop_people["items"].as_array().unwrap().iter().find(|m| m["email"] == "xiaolin").cloned().unwrap();
    let lin_id = lin["id"].as_i64().unwrap();
    assert_eq!(post_form(&app, &format!("/admin/e/shop/people/{lin_id}/data"), Some(&session), &[("k", "level"), ("v", "2")]).await.0, StatusCode::SEE_OTHER);
    let after = ok(&app, &reader(), "list_members", json!({ "end": "shop", "query": "xiaolin" }));
    assert_eq!(after["items"][0]["data"], json!({ "level": 2 }), "{after}");
    // The search finds by name or account.
    let (_, _, found) = get_with(&app, "/admin/e/shop/people?q=lin", Some(&cookie)).await;
    assert!(found.contains("xiaolin") && !found.contains("laozhou"), "{found}");
    // A tag's count shows its people alone.
    let (_, _, tagged) = get_with(&app, "/admin/e/shop/people?tag=%E5%BA%97%E5%91%98", Some(&cookie)).await;
    assert!(tagged.contains("laozhou") && !tagged.contains("xiaolin") && tagged.contains("aria-current"), "{tagged}");
}

#[tokio::test]
async fn an_older_environments_accounts_are_split_where_their_tags_tell_them_apart() {
    let app = app();
    setup(&app);
    let b = builder();
    // Teachers and students share some people; a notice board has no tags at all.
    ok(&app, &b, "set_end", json!({ "name": "teach", "title": "老师端", "enter": "members", "tags": ["老师"], "note": "n" }));
    ok(&app, &b, "set_end", json!({ "name": "learn", "title": "学生端", "enter": "members", "tags": ["学生", "家长"], "note": "n" }));
    ok(&app, &b, "set_end", json!({ "name": "board", "title": "公告板", "enter": "members", "note": "n" }));
    ok(&app, &b, "create_member", json!({ "email": "wang", "password": "abc12345", "data": { "tag": "老师、家长" }, "note": "n" }));
    ok(&app, &b, "create_member", json!({ "email": "xiaoming", "password": "abc12345", "data": { "tag": "学生" }, "note": "n" }));
    publish_all(&app);
    let conn = app.conn();
    // As an older environment had them: one list, every account the site's, every surface taking it.
    conn.execute_batch("UPDATE members SET surface = ''").unwrap();
    for column in ["published", "draft"] {
        conn.execute(&format!("UPDATE options SET {column} = replace({column}, '\"accounts\":\"\"', '\"x\":0') WHERE key = 'ends'"), []).unwrap();
    }
    cms_harness::ends::split_old_list(&conn).unwrap();
    let where_: Vec<(String, String)> = conn.prepare("SELECT email, surface FROM members ORDER BY id").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    // The shop's man is the shop's; the teacher who is also a parent ties teachers and students together, so they
    // stay on the site's list with everyone else.
    assert_eq!(where_, vec![("visitor@example.com".into(), "".into()), ("laozhou".into(), "shop".into()), ("wang".into(), "".into()), ("xiaoming".into(), "".into())]);
    let accounts = |name: &str| cms_harness::ends::load(&conn, true).into_iter().find(|e| e.name == name).unwrap().accounts;
    assert_eq!(accounts("shop"), None, "its own");
    for shared in ["teach", "learn", "board"] {
        assert_eq!(accounts(shared), Some(String::new()), "{shared} takes the site's, so nobody is shut out");
    }
    assert_eq!(accounts("club"), Some("".into()), "as it was");
}

#[tokio::test]
async fn an_account_is_moved_to_another_surface_and_signs_in_there() {
    let app = app();
    setup(&app);
    let b = builder();
    let id = ok(&app, &reader(), "list_members", json!({ "end": "site" }))["items"][0]["id"].as_i64().unwrap();
    let before = sign_in(&app, "/", "visitor@example.com").await.unwrap();
    // By hand, from the site's People page: the shop is offered, the club (which takes the site's) is not.
    let session = admin_session(&app, "editor").await;
    let (_, _, page) = get_with(&app, "/admin/people", Some(&session.0)).await;
    assert!(page.contains("value=\"shop\"") && !page.contains("value=\"club\""), "{page}");
    assert_eq!(post_form(&app, &format!("/admin/people/{id}/move"), Some(&session), &[("to", "shop")]).await.0, StatusCode::SEE_OTHER);
    assert!(sign_in(&app, "/shop/", "visitor@example.com").await.is_ok() && sign_in(&app, "/", "visitor@example.com").await.is_err());
    let page = |path: &'static str, cookie: String| {
        let app = app.clone();
        async move { ask(&app, Request::get(path), path, Some(&cookie), None).await.2 }
    };
    assert!(page("/", before).await.contains("who:nobody"), "signed out where it was");
    // A name the surface already has is not moved onto it; the AI moves it back.
    ok(&app, &b, "create_member", json!({ "email": "laozhou", "password": "abc12345", "note": "n" }));
    let lz = ok(&app, &reader(), "list_members", json!({ "end": "shop", "query": "laozhou" }))["items"][0]["id"].as_i64().unwrap();
    assert!(err(&app, &b, "move_member", json!({ "id": lz, "end": "site", "note": "n" })).contains("已经有叫 laozhou"));
    ok(&app, &b, "move_member", json!({ "id": id, "end": "site", "note": "n" }));
    assert!(sign_in(&app, "/", "visitor@example.com").await.is_ok());
}

#[tokio::test]
async fn an_account_name_is_unique_on_its_surface_only() {
    let app = app();
    setup(&app);
    let b = builder();
    // The site and the shop may each have a `laozhou`; one surface may not have two.
    ok(&app, &b, "create_member", json!({ "email": "laozhou", "password": "abc12345", "name": "网站的周", "note": "n" }));
    let again = err(&app, &b, "create_member", json!({ "email": "laozhou", "password": "abc12345", "end": "shop", "note": "n" }));
    assert!(again.contains("已经有人用了"), "{again}");
    assert!(sign_in(&app, "/", "laozhou").await.is_ok() && sign_in(&app, "/shop/", "laozhou").await.is_ok());
}

#[test]
fn an_older_database_keeps_its_accounts_and_sessions_when_names_go_per_surface() {
    let app = app();
    let conn = app.conn();
    // As an older version made the table: the name unique everywhere, in the table itself.
    let old = if conn.engine() == cms_harness::db::Engine::Postgres {
        "DROP INDEX members_account; ALTER TABLE members ADD CONSTRAINT members_email_key UNIQUE(email);"
    } else {
        "PRAGMA foreign_keys = OFF;
         CREATE TABLE old(id INTEGER PRIMARY KEY AUTOINCREMENT, email TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL, name TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','disabled')), created_at TEXT NOT NULL DEFAULT (datetime('now')), last_login TEXT, data TEXT NOT NULL DEFAULT '{}', surface TEXT NOT NULL DEFAULT '');
         DROP TABLE members; ALTER TABLE old RENAME TO members;
         PRAGMA foreign_keys = ON;"
    };
    conn.execute_batch(old).unwrap();
    conn.execute_batch(
        "INSERT INTO members(email, password_hash, surface) VALUES ('laozhou', 'x', 'shop');
         INSERT INTO member_sessions(token_hash, member_id, expires_at) SELECT 't', id, datetime('now', '+1 day') FROM members WHERE email = 'laozhou';",
    )
    .unwrap();
    let id: i64 = conn.query_row("SELECT id FROM members WHERE email = 'laozhou'", [], |r| r.get(0)).unwrap();
    cms_harness::members::one_name_per_surface(&conn).unwrap();
    let sessions: i64 = conn.query_row("SELECT count(*) FROM member_sessions WHERE member_id = ?1", [id], |r| r.get(0)).unwrap();
    assert_eq!(sessions, 1, "the account's session is still there");
    conn.execute_batch("INSERT INTO members(email, password_hash, surface) VALUES ('laozhou', 'y', '')").unwrap();
    assert!(conn.execute_batch("INSERT INTO members(email, password_hash, surface) VALUES ('laozhou', 'z', 'shop')").is_err());
    // Numbers are not given twice: the next comes after the last there was.
    let next: i64 = conn.query_row("SELECT max(id) FROM members", [], |r| r.get(0)).unwrap();
    assert!(next > id);
    // Run again, it changes nothing.
    cms_harness::members::one_name_per_surface(&conn).unwrap();
}
