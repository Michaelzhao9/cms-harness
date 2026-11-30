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
    // Content comes first, and each is listed once.
    assert!(page.find("/admin/c/orders").unwrap() < page.find("class=\"group config\"").unwrap(), "{page}");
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
async fn a_surface_with_nothing_to_set_up_has_no_folder() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_end", json!({ "name": "blog", "title": "博客", "note": "n" }));
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "文章", "note": "n", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    ok(&app, &b, "write_site_file", json!({ "path": "blog/index.html", "content": "{% for p in collection('posts') %}{{ p.title }}{% endfor %}", "note": "n" }));
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(page.contains("/admin/c/posts") && !page.contains("class=\"group config\""), "{page}");
    // Marking it is all it takes, and unmarking puts it back with the content.
    ok(&app, &b, "update_collection", json!({ "name": "posts", "config": true, "note": "n" }));
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(page.contains("<details class=\"group config\" data-end=\"blog\""), "{page}");
    ok(&app, &b, "update_collection", json!({ "name": "posts", "config": false, "note": "n" }));
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(!page.contains("class=\"group config\""), "{page}");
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
    let made = ok(&app, &b, "create_member", json!({ "email": "laozhou", "password": "abc12345", "name": "周", "note": "n" }));
    ok(&app, &b, "set_member_tags", json!({ "id": made["id"], "end": "shop", "tags": ["店长"], "note": "n" }));
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/e/shop/people", Some(&cookie)).await;
    assert!(page.contains("<h1>员工</h1>") && page.contains("门店端 · 配置") && page.contains("aria-label=\"职责\""), "{page}");
    // How many carry each tag, before the list.
    assert!(page.contains("<li><b>1</b>店长</li><li><b>0</b>店员</li>"), "{page}");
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
    let id: i64 = app.conn().query_row("SELECT id FROM admins WHERE email = 'editor@test'", [], |r| r.get(0)).unwrap();
    let list: Vec<String> = ends.iter().map(|e| e.to_string()).collect();
    cms_harness::auth::set_ends(&app.conn(), id, Some(&list)).unwrap();
    s
}

#[tokio::test]
async fn an_admin_of_one_surface_looks_after_its_people_and_nobody_else() {
    let app = app();
    shop(&app);
    let b = builder();
    ok(&app, &b, "set_end", json!({ "name": "desk", "title": "客服端", "tags": ["客服"], "note": "n" }));
    ok(&app, &b, "set_end", json!({ "name": "plain", "title": "会员区", "enter": "members", "note": "n" }));
    let member = |account: &str, name: &str, tags: &[(&str, &str)]| {
        let id = ok(&app, &b, "create_member", json!({ "email": account, "password": "abc12345", "name": name, "note": "n" }))["id"].as_i64().unwrap();
        for (end, tag) in tags {
            ok(&app, &b, "set_member_tags", json!({ "id": id, "end": end, "tags": [tag], "note": "n" }));
        }
        id
    };
    let (zhou, wu, chen, zheng) = (member("zhou", "周店长", &[("shop", "店长")]), member("wu", "吴客服", &[("desk", "客服")]), member("chen", "陈两边", &[("shop", "店员"), ("desk", "客服")]), member("zheng", "郑路人", &[]));
    let s = session_with(&app, &["shop", "plain"]).await;
    let at = |id: i64, what: &str| format!("/admin/e/shop/people/{id}/{what}");

    // Their surface's people, and only those: who carries one of its tags.
    let (status, _, page) = get_with(&app, "/admin/e/shop/people", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("周店长") && page.contains("陈两边") && page.contains(">2 人<"), "{page}");
    assert!(!page.contains("吴客服") && !page.contains("郑路人") && !page.contains("客服"), "{page}");
    assert!(page.contains("href=\"/admin/e/shop/people\"") && !page.contains("/admin/e/plain/people") && !page.contains("/admin/members"), "{page}");
    // Another surface's page reads as a page that is not there, and so does that of a surface with no tags:
    // nothing would say which members are its people.
    let gone = get_with(&app, "/admin/e/nope/people", Some(&s.0)).await;
    let other = get_with(&app, "/admin/e/desk/people", Some(&s.0)).await;
    assert_eq!((other.0, &other.2), (StatusCode::NOT_FOUND, &gone.2));
    assert_eq!(get_with(&app, "/admin/e/plain/people", Some(&s.0)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(post_form(&app, "/admin/e/desk/people", Some(&s), &[("name", "x"), ("account", "xx"), ("password", "abc123"), ("tag", "客服")]).await.0, StatusCode::NOT_FOUND);

    // Someone who is not one of theirs is nobody: no tag is put on them, no password set, and they stay on.
    for who in [wu, zheng, 9999] {
        for (what, fields) in [("tags", vec![("tag", "店员"), ("on", "1")]), ("password", vec![("password", "taken-over")]), ("status", vec![("status", "disabled")])] {
            let (status, _, body) = post_form(&app, &at(who, what), Some(&s), &fields).await;
            assert!(status == StatusCode::BAD_REQUEST && body.contains(&format!("没有编号为 {who} 的用户。")), "{who} {what}: {status} {body}");
        }
    }
    let all = ok(&app, &b, "list_members", json!({}));
    let of = |id: i64| all["items"].as_array().unwrap().iter().find(|m| m["id"] == id).cloned().unwrap();
    assert_eq!((&of(wu)["data"]["tag"], &of(wu)["status"], &of(zheng)["data"]["tag"]), (&json!("客服"), &json!("active"), &json!(null)), "{all}");
    // One who also belongs elsewhere: their tags here are this admin's, the account itself is not.
    for (what, fields) in [("password", vec![("password", "taken-over")]), ("status", vec![("status", "disabled")])] {
        let (status, _, body) = post_form(&app, &at(chen, what), Some(&s), &fields).await;
        assert!(status == StatusCode::BAD_REQUEST && body.contains("请找最高管理员"), "{what}: {status} {body}");
    }
    assert_eq!(post_form(&app, &at(chen, "tags"), Some(&s), &[("tag", "店长"), ("on", "1")]).await.0, StatusCode::SEE_OTHER);
    // Their own: all of it.
    assert_eq!(post_form(&app, &at(zhou, "password"), Some(&s), &[("password", "fresh789")]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(post_form(&app, &at(zhou, "status"), Some(&s), &[("status", "disabled")]).await.0, StatusCode::SEE_OTHER);
    // A new account is one of the surface's people from the start, or it is not made.
    let (status, _, body) = post_form(&app, "/admin/e/shop/people", Some(&s), &[("name", "小林"), ("account", "xiaolin"), ("password", "abc123")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("先点选至少一个标签"), "{status} {body}");
    assert_eq!(post_form(&app, "/admin/e/shop/people", Some(&s), &[("name", "小林"), ("account", "xiaolin"), ("password", "abc123"), ("tag", "店员")]).await.0, StatusCode::SEE_OTHER);
    let all = ok(&app, &b, "list_members", json!({}));
    let rows = all["items"].as_array().unwrap();
    assert_eq!(rows.len(), 5, "{all}");
    let by = |account: &str| rows.iter().find(|m| m["email"] == account).cloned().unwrap();
    assert_eq!((&by("xiaolin")["data"]["tag"], &by("zhou")["status"], &by("chen")["data"]["tag"], &by("chen")["status"]), (&json!("店员"), &json!("disabled"), &json!("客服、店长、店员"), &json!("active")), "{all}");
    // The assistant of such an admin still has none of the members tools.
    let scoped = cms_harness::auth::admin_actor("editor@test", "editor", Some(vec!["shop".into()]));
    for t in ["list_members", "create_member", "set_member_password", "set_member_tags", "set_member_status"] {
        assert!(!cms_harness::tools::offered(&scoped, t), "{t}");
    }
}

#[tokio::test]
async fn a_tag_is_one_surfaces_and_a_shared_one_is_nobodys_to_an_admin_of_one() {
    let app = app();
    shop(&app);
    let b = builder();
    // A second surface may not name a tag the first has.
    let why = err(&app, &b, "set_end", json!({ "name": "desk", "title": "客服端", "tags": ["客服", "店长"], "note": "n" }));
    assert!(why.contains("标签“店长”已经是“门店端”的标签"), "{why}");
    ok(&app, &b, "set_end", json!({ "name": "desk", "title": "客服端", "tags": ["客服"], "note": "n" }));
    // Its own tags again are fine.
    ok(&app, &b, "set_end", json!({ "name": "shop", "tags": ["店长", "店员"], "note": "n" }));
    // Settings from before that rule: two surfaces naming one word. It is written as such settings were.
    let both = json!([{ "name": "shop", "title": "门店端", "enter": "public", "tags": ["店长", "管理"] }, { "name": "desk", "title": "客服端", "enter": "public", "tags": ["客服", "管理"] }]);
    app.conn().execute("UPDATE options SET draft = ?1 WHERE key = 'ends'", [both.to_string()]).unwrap();
    let id = |account: &str, tag: &str| {
        let id = ok(&app, &b, "create_member", json!({ "email": account, "password": "abc12345", "name": account, "note": "n" }))["id"].as_i64().unwrap();
        ok(&app, &b, "set_member_data", json!({ "id": id, "data": { "tag": tag }, "note": "n" }));
        id
    };
    let (boss, lead) = (id("boss", "管理"), id("lead", "店长、管理"));
    let s = session_with(&app, &["shop"]).await;
    let (_, _, page) = get_with(&app, "/admin/e/shop/people", Some(&s.0)).await;
    // Whoever carries only the shared word is not handed to this admin, and the word is not theirs to give.
    assert!(page.contains(">lead<") && !page.contains(">boss<") && !page.contains("value=\"管理\""), "{page}");
    for what in ["password", "status"] {
        let fields = [("password", "taken-over"), ("status", "disabled")];
        assert_eq!(post_form(&app, &format!("/admin/e/shop/people/{boss}/{what}"), Some(&s), &fields).await.0, StatusCode::BAD_REQUEST, "{what}");
        assert_eq!(post_form(&app, &format!("/admin/e/shop/people/{lead}/{what}"), Some(&s), &fields).await.0, StatusCode::BAD_REQUEST, "{what}");
    }
    assert_eq!(post_form(&app, &format!("/admin/e/shop/people/{lead}/tags"), Some(&s), &[("tag", "管理"), ("on", "0")]).await.0, StatusCode::BAD_REQUEST);
    // Taking their own tag off leaves the shared one where it was.
    assert_eq!(post_form(&app, &format!("/admin/e/shop/people/{lead}/tags"), Some(&s), &[("tag", "店长"), ("on", "0")]).await.0, StatusCode::SEE_OTHER);
    let all = ok(&app, &b, "list_members", json!({}));
    let tag = |id: i64| all["items"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap()["data"]["tag"].clone();
    assert_eq!((tag(boss), tag(lead)), (json!("管理"), json!("管理")), "{all}");
}
