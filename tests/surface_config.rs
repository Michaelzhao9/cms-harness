//! A surface's configuration: what it is set up with (the collections whoever built it marked `config`, and its
//! people) is one folder under it in the admin, after its content, and its pages are drawn plainly.
mod common;
use axum::http::StatusCode;
use common::*;
use serde_json::json;

/// A shop surface: orders are its content; its settings (one record) and its delivery areas are configuration.
fn shop(app: &cms_harness::Shared) {
    let b = builder();
    ok(app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(app, &b, "set_end", json!({ "name": "shop", "title": "门店端", "tags": ["店长", "店员"], "people_title": "员工", "tags_title": "职责", "note": "n" }));
    ok(app, &b, "create_collection", json!({ "name": "orders", "title": "订单", "note": "n", "fields": [{ "name": "customer", "title": "顾客", "type": "text" }] }));
    ok(app, &b, "create_collection", json!({ "name": "shop_settings", "title": "门店设置", "single": true, "config": true, "note": "n", "fields": [
        { "name": "shop_name", "title": "门店名称", "type": "text", "required": true },
        { "name": "open", "title": "正在接单", "type": "boolean" },
        { "name": "delivery", "title": "配送方式", "type": "select", "options": ["自配送", "第三方"] }] }));
    ok(app, &b, "create_collection", json!({ "name": "areas", "title": "配送范围", "config": true, "note": "n", "fields": [
        { "name": "name", "title": "区域", "type": "text" }, { "name": "on", "title": "启用", "type": "boolean" }] }));
    let page = "{{ record('shop_settings').shop_name }}{% for a in collection('areas') %}{{ a.name }}{% endfor %}{% for o in collection('orders') %}{{ o.customer }}{% endfor %}";
    ok(app, &b, "write_site_file", json!({ "path": "shop/index.html", "content": page, "note": "n" }));
}

/// The part of the nav that is the shop's Configuration folder.
fn folder(page: &str) -> &str {
    let from = page.find("<details class=\"group config\" data-end=\"shop\" data-part=\"cfg\"").expect("the shop's Configuration folder");
    &page[from..from + page[from..].find("</details>").unwrap()]
}

#[tokio::test]
async fn a_surface_keeps_its_configuration_in_a_folder_after_its_content() {
    let app = app();
    shop(&app);
    let session = admin_session(&app, "builder").await;
    let cookie = session.0.clone();
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert_only_admin_js(&page);
    let cfg = folder(&page);
    // Its people under the name the surface gave the page, then what was marked as configuration.
    assert!(cfg.contains("href=\"/admin/e/shop/people\">员工</a>"), "{cfg}");
    assert!(cfg.contains("/admin/c/shop_settings") && cfg.contains("/admin/c/areas"), "{cfg}");
    assert!(!cfg.contains("/admin/c/orders"), "content is not configuration: {cfg}");
    // Its content is the system's data, listed once under 数据, after the 端; each is listed once.
    assert!(page.find("data-end=\"shop\" data-part=\"cfg\"").unwrap() < page.find("/admin/c/orders").unwrap(), "{page}");
    assert_eq!(page.matches("/admin/c/orders").count(), 1, "{page}");
    assert_eq!(page.matches("/admin/c/areas").count(), 1, "{page}");
    // Folded until opened; opened, it stays so; the page it holds opens it too.
    assert!(!cfg.starts_with("<details class=\"group config\" data-end=\"shop\" data-part=\"cfg\" open"), "{cfg}");
    assert_eq!(post_form(&app, "/admin/prefs", Some(&session), &[("end", "shop"), ("part", "cfg"), ("fold", "open")]).await.0, StatusCode::SEE_OTHER);
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&session.0)).await;
    assert!(folder(&page).contains("data-part=\"cfg\" open"), "{page}");
    // The surface's own fold is another thing: it was not opened by that.
    assert!(!page.contains("<details data-end=\"shop\" open"), "{page}");
    let (_, _, page) = get_with(&app, "/admin/c/areas", Some(&cookie)).await;
    assert!(folder(&page).contains("data-part=\"cfg\" open") && page.contains("<details data-end=\"shop\" open"), "{page}");
    assert_eq!(post_form(&app, "/admin/prefs", Some(&session), &[("end", "nope"), ("part", "cfg"), ("fold", "open")]).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn folded_narrow_the_nav_is_still_its_surfaces() {
    let app = app();
    shop(&app);
    // A collection no surface uses, to tell it from the ones a surface does.
    ok(&app, &builder(), "create_collection", json!({ "name": "spare", "title": "备用", "note": "n", "fields": [{ "name": "t", "title": "标题", "type": "text" }] }));
    let session = admin_session(&app, "builder").await;
    assert_eq!(post_form(&app, "/admin/prefs", Some(&session), &[("nav", "collapsed")]).await.0, StatusCode::SEE_OTHER);
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&session.0)).await;
    let nav = &page[page.find("<nav class=\"nav\"").unwrap()..page.find("</nav>").unwrap()];
    // The surface is there; what it is set up with stays in its folder, out of the narrow run.
    assert!(nav.contains("title=\"门店端\""), "{nav}");
    for theirs in ["/admin/c/shop_settings", "/admin/c/areas"] {
        assert!(!nav.contains(theirs), "{theirs} is the shop's set-up: {nav}");
    }
    // Its content is the system's data, listed one by one like any.
    assert!(nav.contains("/admin/c/orders"), "{nav}");
    // What no surface uses is still reached, as it is with the nav open; and there is no list of everyone.
    assert!(nav.contains("/admin/c/spare"), "{nav}");
    assert!(!nav.contains("内容与表单"), "{nav}");
}

#[tokio::test]
async fn a_surface_with_nothing_to_set_up_has_only_its_basics_in_the_folder() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_end", json!({ "name": "blog", "title": "博客", "note": "n" }));
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "文章", "note": "n", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    ok(&app, &b, "write_site_file", json!({ "path": "blog/index.html", "content": "{% for p in collection('posts') %}{{ p.title }}{% endfor %}", "note": "n" }));
    let (cookie, _) = admin_session(&app, "builder").await;
    // The folder of the blog as the nav of a page draws it.
    let folder = |page: &str| {
        let from = page.find("<details class=\"group config\" data-end=\"blog\"").expect("the blog's Configuration folder");
        page[from..from + page[from..].find("</details>").unwrap()].to_string()
    };
    // Its name, its door and its removal are a page of the folder; its content is not in it.
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(folder(&page).contains("href=\"/admin/e/blog/basics\"") && !folder(&page).contains("/admin/c/posts") && page.contains("/admin/c/posts"), "{page}");
    // The page it names comes with the folder open around it.
    let (_, _, basics) = get_with(&app, "/admin/e/blog/basics", Some(&cookie)).await;
    assert!(folder(&basics).contains("data-part=\"cfg\" open") && folder(&basics).contains("href=\"/admin/e/blog/basics\" aria-current=\"page\""), "{basics}");
    // Marking a collection is all it takes to put it there, and unmarking puts it back with the content.
    ok(&app, &b, "update_collection", json!({ "name": "posts", "config": true, "note": "n" }));
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(folder(&page).contains("/admin/c/posts"), "{page}");
    ok(&app, &b, "update_collection", json!({ "name": "posts", "config": false, "note": "n" }));
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(!folder(&page).contains("/admin/c/posts"), "{page}");
}

#[tokio::test]
async fn a_sheet_of_settings_is_the_form_itself() {
    let app = app();
    shop(&app);
    let session = admin_session(&app, "builder").await;
    // Nobody has filled it in: the page is the form, not an empty list with a button.
    let (s, _, page) = get_with(&app, "/admin/c/shop_settings", Some(&session.0)).await;
    assert_eq!(s, StatusCode::OK);
    assert_only_admin_js(&page);
    assert!(page.contains("class=\"content cfg one\"") && page.contains("门店端 · 配置"), "{page}");
    assert!(page.contains("action=\"/admin/c/shop_settings/new\"") && page.contains("name=\"shop_name\""), "{page}");
    // None of what a list of content has: tabs, search, a sheet to export, a table.
    for gone in ["class=\"tabs\"", "name=\"q\"", "export.csv", "<table", "name=\"_slug\"", "for=\"f-note\""] {
        assert!(!page.contains(gone), "{gone} in {page}");
    }
    // A choice of a few is a row of pills, and the note a change carries is sent without being asked for.
    assert!(page.contains("type=\"radio\" name=\"delivery\" value=\"自配送\"") && page.contains("type=\"hidden\" name=\"note\""), "{page}");
    let fields = [("shop_name", "城南店"), ("open", "false"), ("open", "true"), ("delivery", ""), ("delivery", "第三方"), ("note", "后台新建")];
    let (s, h, body) = post_form(&app, "/admin/c/shop_settings/new", Some(&session), &fields).await;
    assert_eq!(s, StatusCode::SEE_OTHER, "{body}");
    let at = h["location"].to_str().unwrap().split('?').next().unwrap().to_string();
    let (_, _, page) = get_with(&app, &at, Some(&session.0)).await;
    assert!(page.contains("class=\"content cfg one\"") && page.contains("value=\"城南店\"") && page.contains("value=\"第三方\" checked"), "{page}");
    assert!(!page.contains("<table") && !page.contains("/delete\""), "one record: nothing to list, nothing to delete: {page}");
    let saved = ok(&app, &editor(), "query_records", json!({ "collection": "shop_settings" }));
    assert_eq!(saved["items"][0]["data"], json!({ "shop_name": "城南店", "open": true, "delivery": "第三方" }), "{saved}");
}

#[tokio::test]
async fn a_list_of_configuration_is_a_plain_table() {
    let app = app();
    shop(&app);
    for (name, on) in [("城南", true), ("高新区", false)] {
        ok(&app, &editor(), "create_record", json!({ "collection": "areas", "note": "n", "data": { "name": name, "on": on } }));
    }
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/c/areas", Some(&cookie)).await;
    assert!(page.contains("class=\"content cfg\"") && page.contains("门店端 · 配置") && page.contains("<table"), "{page}");
    assert!(page.contains("<span class=\"yn y\">是</span>") && page.contains("<span class=\"yn\">否</span>"), "{page}");
    assert!(!page.contains("class=\"tabs\"") && !page.contains("export.csv"), "{page}");
    // Content is drawn as it always was.
    let (_, _, page) = get_with(&app, "/admin/c/orders", Some(&cookie)).await;
    assert!(page.contains("class=\"content\"") && page.contains("class=\"tabs\"") && !page.contains("· 配置"), "{page}");
}

#[tokio::test]
async fn the_people_page_is_called_what_the_surface_calls_it() {
    let app = app();
    shop(&app);
    let b = builder();
    let made = ok(&app, &b, "create_member", json!({ "email": "laozhou", "password": "abc12345", "name": "周", "end": "shop", "note": "n" }));
    ok(&app, &b, "set_member_tags", json!({ "id": made["id"], "end": "shop", "tags": ["店长"], "note": "n" }));
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/e/shop/people", Some(&cookie)).await;
    assert!(page.contains("<h1>员工</h1>") && page.contains("门店端 · 配置") && page.contains("aria-label=\"职责\""), "{page}");
    // How many carry each tag, before the list.
    assert!(page.contains("><b>1</b>店长</a></li>") && page.contains("><b>0</b>店员</a></li>"), "{page}");
    // A name is a few words; an empty one puts the admin's own word back.
    let why = err(&app, &b, "set_end", json!({ "name": "shop", "people_title": "这个名字实在是太长太长太长了", "note": "n" }));
    assert!(why.contains("最多 12 个字"), "{why}");
    let end = ok(&app, &b, "set_end", json!({ "name": "shop", "people_title": "", "note": "n" }));
    assert_eq!((&end["people_title"], &end["tags_title"]), (&json!(null), &json!("职责")), "{end}");
    let (_, _, page) = get_with(&app, "/admin/e/shop/people", Some(&cookie)).await;
    assert!(page.contains("<h1>人员</h1>"), "{page}");
}

/// A session for an admin given these surfaces, made after the top account: (cookie, csrf).
async fn session_with(app: &cms_harness::Shared, ends: &[&str]) -> (String, String) {
    admin_session(app, "builder").await;
    let s = admin_session(app, "editor").await;
    let id: i64 = app.ledger().conn().query_row("SELECT id FROM admins WHERE email = 'editor@test'", [], |r| r.get(0)).unwrap();
    let list: Vec<String> = ends.iter().map(|e| e.to_string()).collect();
    cms_harness::auth::set_ends(&app.ledger().conn(), id, Some(&list)).unwrap();
    // A surface's people are an admin's to look after.
    cms_harness::auth::set_role(&app.ledger().conn(), id, "admin").unwrap();
    s
}

#[tokio::test]
async fn an_admin_of_one_surface_looks_after_its_own_accounts_and_nobody_elses() {
    let app = app();
    shop(&app);
    let b = builder();
    ok(&app, &b, "set_end", json!({ "name": "desk", "title": "客服端", "tags": ["客服"], "note": "n" }));
    let made = |account: &str, end: &str| ok(&app, &b, "create_member", json!({ "email": account, "password": "abc12345", "name": account, "end": end, "note": "n" }))["id"].as_i64().unwrap();
    let (zhou, wu, zheng) = (made("zhou", "shop"), made("wu", "desk"), made("zheng", "site"));
    let s = session_with(&app, &["shop"]).await;
    // Their surface's accounts, and only those.
    let (status, _, page) = get_with(&app, "/admin/e/shop/people", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(">zhou<") && !page.contains(">wu<") && !page.contains(">zheng<"), "{page}");
    assert!(page.contains("href=\"/admin/e/shop/people\"") && !page.contains("/admin/e/desk/people") && !page.contains("href=\"/admin/people\""), "{page}");
    // Another surface's page, and the site's, read as a page that is not there.
    let gone = get_with(&app, "/admin/e/nope/people", Some(&s.0)).await;
    let other = get_with(&app, "/admin/e/desk/people", Some(&s.0)).await;
    assert_eq!((other.0, &other.2), (StatusCode::NOT_FOUND, &gone.2));
    assert_eq!(get_with(&app, "/admin/people", Some(&s.0)).await.0, StatusCode::NOT_FOUND);
    // Someone else's account is nobody: no tag, no password, not turned off.
    for who in [wu, zheng, 9999] {
        for (what, fields) in [("tags", vec![("tag", "店员"), ("on", "1")]), ("password", vec![("password", "taken-over")]), ("status", vec![("status", "disabled")])] {
            let (status, _, body) = post_form(&app, &format!("/admin/e/shop/people/{who}/{what}"), Some(&s), &fields).await;
            assert!(status == StatusCode::BAD_REQUEST && body.contains(&format!("没有编号为 {who} 的用户。")), "{who} {what}: {status} {body}");
        }
    }
    // Their own: all of it, the whole account.
    assert_eq!(post_form(&app, &format!("/admin/e/shop/people/{zhou}/password"), Some(&s), &[("password", "fresh789")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(post_form(&app, &format!("/admin/e/shop/people/{zhou}/status"), Some(&s), &[("status", "disabled")]).await.0, StatusCode::SEE_OTHER);
    // What they make is their surface's.
    assert_eq!(post_form(&app, "/admin/e/shop/people", Some(&s), &[("name", "小林"), ("account", "xiaolin"), ("password", "abc123")]).await.0, StatusCode::SEE_OTHER);
    let shop_people = ok(&app, &b, "list_members", json!({ "end": "shop" }));
    assert_eq!(shop_people["total"], 2, "{shop_people}");
    // The assistant of such an admin still has none of the members tools.
    let scoped = cms_harness::auth::admin_actor("editor@test", "editor", Some(vec!["shop".into()]));
    for t in ["list_members", "create_member", "set_member_password", "set_member_tags", "set_member_status"] {
        assert!(!cms_harness::tools::offered(&scoped, t), "{t}");
    }
}
