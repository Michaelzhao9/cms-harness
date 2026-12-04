//! Surfaces: the environment holds any number of them. Each is a named folder of site files with its own entry and its
//! own rule for who may come in; the site itself is the first one.

mod common;

use axum::http::{header, Request, StatusCode};
use common::*;
use cms_harness::Shared;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn member(app: &Shared, email: &str) -> String {
    let resp = cms_harness::api::router(app.clone())
        .oneshot(Request::post("/api/v1/members/signup").header(header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(json!({"email": email, "password": "long-enough-1"}).to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string()
}

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写页面"}));
}

/// A site with a home page and a members-only teachers' surface holding one page and one stylesheet, all published.
/// The teachers sign up on the site: the surface takes the site's accounts.
fn school(app: &Shared) {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    file(app, "index.html", "<h1>学校首页</h1>");
    ok(app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "enter": "members", "accounts": "site", "note": "建老师端"}));
    file(app, "teacher/index.html", "<h1>老师的工作台</h1>");
    file(app, "teacher/app.css", "h1 { color: teal }");
    publish_all(app);
}

fn end<'a>(list: &'a Value, name: &str) -> &'a Value {
    list.as_array().unwrap().iter().find(|e| e["name"] == name).unwrap_or_else(|| panic!("no end {name} in {list}"))
}

#[test]
fn the_site_is_the_first_end_and_new_ones_are_drafts_until_published() {
    let app = app();
    let list = ok(&app, &reader(), "list_ends", json!({}));
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert_eq!((end(&list, "")["path"].as_str(), end(&list, "")["enter"].as_str()), (Some("/"), Some("public")));

    ok(&app, &builder(), "set_end", json!({"name": "shop", "title": "商店", "note": "建商店端"}));
    file(&app, "shop/index.html", "<h1>商店</h1>");
    file(&app, "about.html", "<h1>关于</h1>");
    let list = ok(&app, &reader(), "list_ends", json!({}));
    let shop = end(&list, "shop");
    assert_eq!((shop["title"].as_str(), shop["path"].as_str(), shop["enter"].as_str(), shop["status"].as_str()), (Some("商店"), Some("/shop/"), Some("public"), Some("draft")));
    assert_eq!((shop["files"].as_i64(), end(&list, "")["files"].as_i64()), (Some(1), Some(1)), "each end counts its own files");

    publish_all(&app);
    assert_eq!(end(&ok(&app, &reader(), "list_ends", json!({})), "shop")["status"], "published");
}

#[tokio::test]
async fn a_members_end_lets_members_in_and_sends_visitors_to_log_in() {
    let app = app();
    school(&app);
    assert!(get_text(&app, "/").await.contains("学校首页"), "the site itself stays open");

    let (s, h, _) = get_with(&app, "/teacher/", None).await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert_eq!(h[header::LOCATION], "/account/login?next=%2Fteacher%2F");
    assert_ne!(get_with(&app, "/teacher/app.css", None).await.0, StatusCode::OK, "its files are behind the same door");

    let m = member(&app, "t@example.com").await;
    let (s, _, page) = get_with(&app, "/teacher/", Some(&m)).await;
    assert_eq!(s, StatusCode::OK);
    assert!(page.contains("老师的工作台"), "{page}");
    assert_eq!(get_with(&app, "/teacher/app.css", Some(&m)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn closing_an_end_to_visitors_takes_effect_on_pages_they_already_saw() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(&app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "note": "先公开"}));
    file(&app, "teacher/index.html", "<h1>老师的工作台</h1>");
    publish_all(&app);
    assert_eq!(get_with(&app, "/teacher/", None).await.0, StatusCode::OK);
    assert_eq!(get_with(&app, "/teacher/", None).await.0, StatusCode::OK, "served from the page cache");

    ok(&app, &builder(), "set_end", json!({"name": "teacher", "enter": "members", "note": "只给会员"}));
    assert_eq!(get_with(&app, "/teacher/", None).await.0, StatusCode::OK, "a draft changes nothing live");
    publish_all(&app);
    assert_eq!(get_with(&app, "/teacher/", None).await.0, StatusCode::SEE_OTHER, "not the cached page");
}

#[tokio::test]
async fn a_members_end_stays_out_of_the_sitemap() {
    let app = app();
    school(&app);
    file(&app, "teacher/classes.html", "<h1>班级</h1>");
    file(&app, "about.html", "<h1>关于</h1>");
    publish_all(&app);
    let map = get_text(&app, "/sitemap.xml").await;
    assert!(map.contains("/about"), "{map}");
    assert!(!map.contains("teacher"), "{map}");
}

#[test]
fn an_end_is_checked_before_it_is_kept() {
    let app = app();
    for bad in ["admin", "api", "account", "uploads", "_hc", "mcp", "Teacher", "老师", "a/b", ""] {
        let e = err(&app, &builder(), "set_end", json!({"name": bad, "title": "x", "note": "x"}));
        assert!(e.contains("name") || e.contains("名字"), "{bad}: {e}");
    }
    let e = err(&app, &builder(), "set_end", json!({"name": "teacher", "note": "x"}));
    assert!(e.contains("title"), "a new end needs a title: {e}");
    let e = err(&app, &builder(), "set_end", json!({"name": "teacher", "title": "老师端", "enter": "members", "note": "x"}));
    assert!(e.contains("set_member_login"), "members need accounts first: {e}");
    assert!(err(&app, &reader(), "set_end", json!({"name": "teacher", "title": "老师端", "note": "x"})).contains("structure"), "building is for builders");
}

#[tokio::test]
async fn deleting_an_end_takes_its_files_with_it_once_published() {
    let app = app();
    school(&app);
    let m = member(&app, "t@example.com").await;
    let done = ok(&app, &builder(), "delete_end", json!({"name": "teacher", "note": "不要老师端了"}));
    assert_eq!(done["files"], 2, "{done}");
    assert_eq!(get_with(&app, "/teacher/", Some(&m)).await.0, StatusCode::OK, "still there until published");
    let pending = ok(&app, &reader(), "list_pending", json!({}))["items"].to_string();
    assert!(pending.contains("teacher/index.html") && pending.contains("teacher/app.css"), "{pending}");

    publish_all(&app);
    assert_eq!(get_with(&app, "/teacher/", Some(&m)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(get_with(&app, "/teacher/", None).await.0, StatusCode::NOT_FOUND, "no door left either");
    assert_eq!(ok(&app, &reader(), "list_ends", json!({})).as_array().unwrap().len(), 1);
    assert!(err(&app, &builder(), "delete_end", json!({"name": "teacher", "note": "x"})).contains("teacher"));
}

#[tokio::test]
async fn the_admin_lists_every_end_and_opens_each_in_the_workbench() {
    let app = app();
    school(&app);
    file(&app, "teacher/classes.html", "<h1>班级</h1>");
    let (cookie, _) = admin_session(&app, "builder").await;

    let (_, _, home) = get_with(&app, "/admin", Some(&cookie)).await;
    assert!(home.contains("href=\"/admin?p=/teacher/\""), "the nav links to the end: {home}");
    // The plus beside the list's heading makes a surface; each surface's basics are in its own Setup folder.
    assert!(home.contains("老师端") && home.contains("data-ends") && home.contains("href=\"/admin/new/end\""));
    assert!(home.contains("href=\"/admin/e/teacher/basics\"") && home.contains("href=\"/admin/basics\""), "{home}");

    let (s, _, basics) = get_with(&app, "/admin/e/teacher/basics", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK);
    // The teachers' surface is published but one of its pages is not yet: its page says so.
    for text in ["老师端", "/teacher/", "<span class=\"kind pending\">有改动</span>", "action=\"/admin/env/end/teacher/delete\""] {
        assert!(basics.replace("&#x2f;", "/").contains(text), "{text} missing from its basics: {basics}");
    }
    assert!(get_with(&app, "/admin/e/teacher/basics", None).await.0 != StatusCode::OK, "the page needs a session");
    assert_eq!(get_with(&app, "/admin/e/nothere/basics", Some(&cookie)).await.0, StatusCode::NOT_FOUND);
    // The site is a surface too: its page is there, with nothing to rename or remove on it.
    let (s, _, site) = get_with(&app, "/admin/basics", Some(&cookie)).await;
    assert!(s == StatusCode::OK && site.contains("测试站") && site.contains("所有人都能进") && !site.contains("/delete\""), "{site}");
    // The page that listed everything is gone: its address opens the back office.
    let (s, h, _) = get_with(&app, "/admin/env", Some(&cookie)).await;
    assert!(s.is_redirection() && h["location"] == "/admin", "{s}");
    assert!(get_with(&app, "/admin/env", None).await.0 != StatusCode::OK);

    // Who may enter is said as it is: a door with a condition is not "open to everyone", and saving the page
    // keeps the condition.
    ok(&app, &builder(), "set_end", json!({"name": "staff", "title": "教务端", "enter": "member.kind == 'staff'", "note": "x"}));
    let (_, _, staff) = get_with(&app, "/admin/e/staff/basics", Some(&cookie)).await;
    assert!(staff.contains("member.kind == &#x27;staff&#x27;") && staff.contains("value=\"keep\" checked") && !staff.contains("所有人都能进"), "{staff}");
}

#[tokio::test]
async fn an_environment_with_one_end_keeps_its_plain_nav() {
    let app = app();
    file(&app, "index.html", "<h1>首页</h1>");
    publish_all(&app);
    // Nothing to switch between: no heading over the one surface, unless this admin may make another.
    let (cookie, _) = admin_session(&app, "editor").await;
    let (_, _, home) = get_with(&app, "/admin", Some(&cookie)).await;
    assert!(!home.contains("data-ends") && !home.contains("/admin/env") && !home.contains("/admin/new/"), "{home}");
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, home) = get_with(&app, "/admin", Some(&cookie)).await;
    assert!(home.contains("data-ends") && home.contains("href=\"/admin/new/end\"") && !home.contains("/admin/env\""), "{home}");
}

#[tokio::test]
async fn a_condition_that_is_true_of_nobody_still_sends_a_visitor_to_log_in() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    // Each is true when asked of no one at all; the last does not even mention the member.
    let doors = [("nokind", "member.kind == null"), ("notstaff", "not member.staff"), ("always", "1 == 1")];
    for (name, enter) in doors {
        ok(&app, &builder(), "set_end", json!({"name": name, "title": "里面", "enter": enter, "accounts": "site", "note": "建"}));
        file(&app, &format!("{name}/index.html"), "<h1>里面</h1>");
        file(&app, &format!("{name}/app.css"), "h1 { color: teal }");
        file(&app, &format!("{name}/_fn/hi.js"), "export default function () { return { ok: true }; }");
    }
    publish_all(&app);
    for (name, enter) in doors {
        let (s, h, body) = get_with(&app, &format!("/{name}/"), None).await;
        assert_eq!(s, StatusCode::SEE_OTHER, "{enter}: {body}");
        assert_eq!(h[header::LOCATION], format!("/account/login?next=%2F{name}%2F"));
        assert_eq!(get_with(&app, &format!("/{name}/app.css"), None).await.0, StatusCode::SEE_OTHER, "{enter}: its files");
        assert_eq!(get_with(&app, &format!("/{name}/_fn/hi"), None).await.0, StatusCode::UNAUTHORIZED, "{enter}: its functions");
        // The builder is told the same before anything is live.
        assert_eq!(ok(&app, &reader(), "check_page", json!({"path": format!("/{name}/")}))["door"], "login", "{enter}");
        assert_eq!(ok(&app, &reader(), "run_function", json!({"path": format!("/{name}/_fn/hi")}))["status"], 401, "{enter}");
    }
    // A member the condition is true of comes in, and what they saw is not handed to the next visitor.
    let m = member(&app, "m@example.com").await;
    for (name, _) in doors {
        assert_eq!(get_with(&app, &format!("/{name}/"), Some(&m)).await.0, StatusCode::OK);
        assert_eq!(get_with(&app, &format!("/{name}/_fn/hi"), Some(&m)).await.0, StatusCode::OK);
        assert_eq!(get_with(&app, &format!("/{name}/"), None).await.0, StatusCode::SEE_OTHER);
    }
    let map = get_text(&app, "/sitemap.xml").await;
    assert!(!doors.iter().any(|(name, _)| map.contains(name)), "{map}");
}

#[tokio::test]
async fn a_record_page_inside_a_closed_end_is_behind_its_door_however_the_address_is_spelled() {
    let app = app();
    school(&app);
    ok(&app, &builder(), "create_collection", json!({"name": "lessons", "title": "教案", "read": "public", "url": "/teacher/{slug}", "note": "建",
        "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    file(&app, "lessons/_item.html", "<h1>教案 {{ item.title }}</h1>");
    ok(&app, &builder(), "create_record", json!({"collection": "lessons", "data": {"title": "fractions"}, "note": "写"}));
    publish_all(&app);
    let m = member(&app, "t@example.com").await;
    assert!(get_with(&app, "/teacher/fractions", Some(&m)).await.2.contains("教案 fractions"));
    for path in ["/teacher/fractions", "/%74eacher/fractions", "/teache%72/fractions"] {
        let (s, _, body) = get_with(&app, path, None).await;
        assert_ne!(s, StatusCode::OK, "{path}: {body}");
        assert!(!body.contains("教案"), "{path}: {body}");
    }
    // Nor is it listed for search engines, in one language or in several.
    assert!(!get_text(&app, "/sitemap.xml").await.contains("fractions"));
    ok(&app, &builder(), "set_site_settings", json!({"note": "多语言", "languages": {"list": [{"code": "zh", "name": "中文"}, {"code": "en", "name": "English"}]}}));
    publish_all(&app);
    let map = get_text(&app, "/sitemap.xml").await;
    assert!(!map.contains("fractions") && !map.contains("teacher"), "{map}");
    assert_ne!(get_with(&app, "/en/%74eacher/fractions", None).await.0, StatusCode::OK);
}

#[test]
fn a_comparison_with_an_attribute_the_member_does_not_have_is_not_true() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    let door = |enter: &str, member: Value| {
        ok(&app, &builder(), "set_end", json!({"name": "staff", "title": "员工端", "enter": enter, "note": "改条件"}));
        ok(&app, &reader(), "check_page", json!({"path": "/staff/", "member": member}))["door"].as_str().unwrap().to_string()
    };
    // What the assistant's rules say about conditions.
    assert_eq!(door("member.kind != 'guest'", json!({"name": "小王"})), "refused", "no kind: neither equal nor unequal");
    assert_eq!(door("not (member.kind == 'guest')", json!({"name": "小王"})), "refused");
    assert_eq!(door("member.kind == null or member.kind != 'guest'", json!({"name": "小王"})), "open");
    assert_eq!(door("member.kind != 'guest'", json!({"name": "小王", "kind": "teacher"})), "open");
}

#[test]
fn a_surface_takes_the_sites_accounts_by_either_spelling_and_its_own_back_by_its_own_name() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_end", json!({ "name": "club", "title": "会员中心", "note": "建" }));
    ok(&app, &b, "set_end", json!({ "name": "shop", "title": "门店", "note": "建" }));
    let accounts = |name: &str| cms_harness::ends::load(&app.conn(), true).into_iter().find(|e| e.name == name).unwrap().accounts;
    assert_eq!(accounts("club"), None, "left out: its own");
    // "" and "site" are the same thing: the site's accounts, kept as the empty name.
    for site in ["", "site", "网站"] {
        ok(&app, &b, "set_end", json!({ "name": "club", "accounts": "shop", "note": "借门店的" }));
        assert_eq!(accounts("club"), Some("shop".to_string()));
        ok(&app, &b, "set_end", json!({ "name": "club", "accounts": site, "note": "借网站的" }));
        assert_eq!(accounts("club"), Some(String::new()), "{site:?} is the site's");
    }
    // Its own name gives it its own accounts again; what the tool tells its caller says so, and not that "" does.
    ok(&app, &b, "set_end", json!({ "name": "club", "accounts": "club", "note": "用回自己的" }));
    assert_eq!(accounts("club"), None);
    let spec = cms_harness::tools::specs().iter().find(|s| s.name == "set_end").unwrap();
    let told = spec.schema["properties"]["accounts"]["description"].as_str().unwrap().split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(told.contains("\"\" is the site's too") && told.contains("write this surface's own name") && !told.contains("\"\" gives it"), "{told}");
    assert!(spec.description.contains("要换回它自己的账号，就写它自己的名字"));
}
