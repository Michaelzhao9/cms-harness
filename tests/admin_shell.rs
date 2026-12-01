mod common;
use axum::http::{header, HeaderMap, StatusCode};
use common::*;
use cms_harness::web::{admin, session};
use serde_json::{json, Value};

fn user(app: &cms_harness::Shared, cookie: &str) -> session::AdminUser {
    let mut h = HeaderMap::new();
    h.insert(header::COOKIE, cookie.parse().unwrap());
    session::from_cookie(&app.ledger().conn(), &h).unwrap()
}

fn nav_of(app: &cms_harness::Shared, cookie: &str) -> Value {
    let u = user(app, cookie);
    admin::nav(&app.site(), &app.conn(), &u, "web", false)
}

fn products(app: &cms_harness::Shared) {
    ok(app, &builder(), "create_collection", json!({ "name": "products", "title": "产品", "note": "n",
        "fields": [{ "name": "name", "title": "名称", "type": "text" }] }));
}

fn record(app: &cms_harness::Shared, collection: &str, title: &str) -> Value {
    ok(app, &editor(), "create_record", json!({ "collection": collection, "note": "n", "data": { "title": title } }))["id"].clone()
}

fn location(h: &HeaderMap) -> &str {
    h[header::LOCATION].to_str().unwrap()
}

/// Every admin page a test renders goes through here: only the external admin.js, and no inline styles the CSP would drop.
fn assert_clean(page: &str) {
    assert_only_admin_js(page);
}

#[tokio::test]
async fn nav_lists_collections_and_their_views() {
    let app = app();
    news(&app);
    products(&app);
    ok(&app, &builder(), "create_collection", json!({ "name": "old", "title": "旧集合", "note": "n",
        "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    publish_all(&app);
    record(&app, "news", "一");
    record(&app, "news", "二");
    publish_all(&app);
    record(&app, "news", "草稿");
    ok(&app, &builder(), "delete_collection", json!({ "name": "old", "note": "n" }));
    publish_all(&app);
    ok(&app, &builder(), "set_view", json!({ "name": "news_by_date", "title": "新闻（按日期）", "collection": "news", "note": "n",
        "columns": ["title", "date"], "sort": "-date" }));
    // A view whose collection is not listed is left out rather than shown loose.
    app.conn().execute("INSERT INTO views(name, draft) VALUES('stray', '{\"name\":\"stray\",\"title\":\"游离\",\"collection\":\"members\",\"columns\":[\"id\"]}')", []).unwrap();

    let s = admin_session(&app, "builder").await;
    let nav = nav_of(&app, &s.0);
    let names: Vec<&str> = nav["collections"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["news", "products"], "{nav}");
    let news_item = &nav["collections"][0];
    assert_eq!(news_item["title"], "新闻");
    assert_eq!(news_item["count"], 3, "drafts count, as in the content table");
    assert_eq!(news_item["views"], json!([{ "name": "news_by_date", "title": "新闻（按日期）" }]));
    assert_eq!(nav["collections"][1]["count"], 0);
    assert_eq!(nav["collections"][1]["views"], json!([]));
    assert_eq!(nav["members"], false);

    let (status, _, body) = get_with(&app, "/admin", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK);
    assert_clean(&body);
    for needle in [
        "href=\"/admin\"", "网站", "还没用上的内容", "href=\"/admin/c/news\"", "新闻", "href=\"/admin/c/products\"", "产品",
        "href=\"/admin/v/news_by_date\"", "新闻（按日期）",
        "href=\"/admin/settings\"", "设置", "aria-current=\"page\"",
    ] {
        assert!(body.contains(needle), "missing {needle}: {body}");
    }
    assert!(!body.contains("/admin/c/old") && !body.contains("stray"), "{body}");
    assert!(!body.contains("用户管理"), "member login is off");
    // Nav order: web, collections, back office, settings last.
    let at = |s: &str| body.find(s).unwrap();
    assert!(at("href=\"/admin/c/news\"") < at("href=\"/admin/v/news_by_date\""));
    assert!(at("href=\"/admin/v/news_by_date\"") < at("href=\"/admin/c/products\""));
    assert!(at("href=\"/admin/c/products\"") < at("href=\"/admin/settings\""));
    // Media and history are not in the nav until there is something to show (the_nav_keeps_only_what_is_useful).
    assert!(!body.contains("href=\"/admin/media\"") && !body.contains("href=\"/admin/releases\""));
    // The home page frames the site preview.
    assert!(frame_src(&body, "draft").starts_with("/_hc/preview/"), "{body}");

    // Editors see the same nav.
    let e = admin_session(&app, "editor").await;
    let (_, _, body) = get_with(&app, "/admin", Some(&e.0)).await;
    assert_clean(&body);
    assert!(body.contains("href=\"/admin/v/news_by_date\"") && body.contains("href=\"/admin/settings\""), "{body}");
}

#[tokio::test]
async fn nav_marks_collections_with_pending_changes() {
    let app = app();
    news(&app);
    products(&app);
    let s = admin_session(&app, "builder").await;
    let pending = |nav: &Value| -> Vec<bool> { nav["collections"].as_array().unwrap().iter().map(|c| c["pending"].as_bool().unwrap()).collect() };
    assert_eq!(pending(&nav_of(&app, &s.0)), [true, true], "draft definitions are pending");
    publish_all(&app);
    assert_eq!(pending(&nav_of(&app, &s.0)), [false, false]);
    let (_, _, body) = get_with(&app, "/admin", Some(&s.0)).await;
    assert_eq!(body.matches("class=\"mk\"").count(), 0, "{body}");

    // A draft record marks its collection only.
    let id = record(&app, "news", "一");
    assert_eq!(pending(&nav_of(&app, &s.0)), [true, false]);
    let (_, _, body) = get_with(&app, "/admin", Some(&s.0)).await;
    assert_clean(&body);
    assert_eq!(body.matches("class=\"mk\"").count(), 1, "{body}");
    publish_all(&app);
    assert_eq!(pending(&nav_of(&app, &s.0)), [false, false]);

    // A pending deletion counts too.
    ok(&app, &editor(), "delete_record", json!({ "id": id, "note": "n" }));
    assert_eq!(pending(&nav_of(&app, &s.0)), [true, false]);
    publish_all(&app);
    assert_eq!(pending(&nav_of(&app, &s.0)), [false, false]);

    // So does a changed definition.
    ok(&app, &builder(), "update_collection", json!({ "name": "products", "title": "货品", "note": "n" }));
    let nav = nav_of(&app, &s.0);
    assert_eq!(pending(&nav), [false, true]);
    assert_eq!(nav["collections"][1]["title"], "货品", "the draft title is shown");
}

#[tokio::test]
async fn collapsing_the_nav_is_remembered_for_the_session() {
    let app = app();
    let b = admin_session(&app, "builder").await;
    let e = admin_session(&app, "editor").await;
    let shell = |body: &str| if body.contains("class=\"shell chat-docked collapsed") { "collapsed" } else { "open" };
    let referer = |path: &str| format!("http://127.0.0.1:4200{path}");

    assert_eq!(shell(&get_with(&app, "/admin", Some(&b.0)).await.2), "open");
    let (status, h, _) = post_form_with(&app, "/admin/prefs", Some(&b), &[("nav", "collapsed")], &[("referer", &referer("/admin/c/news?page=2"))]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location(&h), "/admin/c/news?page=2");
    let (_, _, body) = get_with(&app, "/admin", Some(&b.0)).await;
    assert_clean(&body);
    assert_eq!(shell(&body), "collapsed");
    assert!(body.contains("aria-label=\"展开导航\""), "{body}");
    assert_eq!(user(&app, &b.0).prefs["nav"], "collapsed");
    // Only this session.
    assert_eq!(shell(&get_with(&app, "/admin", Some(&e.0)).await.2), "open");

    // A wrong token, a missing one or an unknown value changes nothing.
    let forged = (b.0.clone(), e.1.clone());
    assert_eq!(post_form(&app, "/admin/prefs", Some(&forged), &[("nav", "open")]).await.0, StatusCode::FORBIDDEN);
    assert_eq!(post_form(&app, "/admin/prefs", None, &[("nav", "open")]).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(post_form(&app, "/admin/prefs", Some(&b), &[("nav", "wide")]).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(user(&app, &b.0).prefs["nav"], "collapsed");

    // Only same-origin /admin referers are followed.
    for bad in [
        "https://evil.example/admin".to_string(),
        "http://127.0.0.1:4200.evil.example/admin".to_string(),
        referer("/"),
        referer("/administrator"),
        referer("//evil.example/admin"),
        "not a url".to_string(),
    ] {
        let (status, h, _) = post_form_with(&app, "/admin/prefs", Some(&b), &[("nav", "open")], &[("referer", &bad)]).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{bad}");
        assert_eq!(location(&h), "/admin", "{bad}");
    }
    let (_, h, _) = post_form(&app, "/admin/prefs", Some(&b), &[("nav", "open")]).await;
    assert_eq!(location(&h), "/admin", "no referer");
    let (_, _, body) = get_with(&app, "/admin", Some(&b.0)).await;
    assert_eq!(shell(&body), "open");
    assert!(body.contains("aria-label=\"收起导航\""), "{body}");
}

#[tokio::test]
async fn the_shell_has_no_script_tags() {
    let app = app();
    news(&app);
    publish_all(&app);
    record(&app, "news", "<script>alert(1)</script>");
    ok(&app, &builder(), "update_collection", json!({ "name": "news", "title": "<script>x</script>", "note": "n" }));
    assert_clean(&get_with(&app, "/admin/login", None).await.2);
    for role in ["builder", "editor"] {
        let s = admin_session(&app, role).await;
        for nav in ["open", "collapsed"] {
            post_form(&app, "/admin/prefs", Some(&s), &[("nav", nav)]).await;
            let (status, _, body) = get_with(&app, "/admin", Some(&s.0)).await;
            assert_eq!(status, StatusCode::OK);
            assert_clean(&body);
            assert!(body.contains("&lt;script&gt;x&lt;"), "titles are escaped: {body}");
        }
    }
}

#[tokio::test]
async fn stylesheet_is_served_with_cache_headers() {
    let app = app();
    let (status, h, css) = get_with(&app, "/admin/static/admin.css", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(h[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/css"));
    let cache = h[header::CACHE_CONTROL].to_str().unwrap();
    assert!(cache.contains("max-age=31536000") && cache.contains("immutable"), "{cache}");
    assert!(css.contains(".shell"));
    // Pages link a versioned URL, so a new build is fetched despite the long cache.
    let s = admin_session(&app, "builder").await;
    for page in [get_with(&app, "/admin/login", None).await.2, get_with(&app, "/admin", Some(&s.0)).await.2] {
        let start = page.find("/admin/static/admin.css?v=").unwrap_or_else(|| panic!("{page}"));
        let v: String = page[start + "/admin/static/admin.css?v=".len()..].chars().take_while(char::is_ascii_hexdigit).collect();
        assert_eq!(v.len(), 12, "{page}");
    }
}

#[tokio::test]
async fn the_nav_keeps_only_what_is_useful() {
    let app = app();
    news(&app);
    ok(&app, &builder(), "update_collection", json!({ "name": "news", "public_read": true, "note": "公开" }));
    ok(&app, &builder(), "create_collection", json!({ "name": "bookings", "title": "预约", "note": "n", "fields": [{ "name": "who", "title": "称呼", "type": "text" }] }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<ul>{% for n in collection('news') %}<li>{{ n.title }}</li>{% endfor %}</ul>", "note": "首页" }));
    publish_all(&app);
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin", Some(&cookie)).await;
    // Nothing uploaded, no member login, history lives in Publish and Settings.
    for gone in ["/admin/media\"", "/admin/releases\"", "/admin/members\""] {
        assert!(!page.contains(&format!("href=\"{gone}")), "{gone} in nav: {page}");
    }
    // Content the site uses is plain; the rest is marked and explained.
    assert!(page.contains("class=\"item\" href=\"/admin/c/news\""), "{page}");
    assert!(page.contains("class=\"item unused\" href=\"/admin/c/bookings\""), "{page}");
    let (_, _, list) = get_with(&app, "/admin/c/bookings", Some(&cookie)).await;
    assert!(list.contains("unused-note"), "{list}");
    let (_, _, list) = get_with(&app, "/admin/c/news", Some(&cookie)).await;
    assert!(!list.contains("unused-note"));
    let (_, _, settings) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(settings.contains("href=\"/admin/releases\""));
}

#[tokio::test]
async fn the_nav_follows_the_sites_sections_and_folds() {
    let app = app();
    let field = json!([{ "name": "title", "title": "名称", "type": "text" }]);
    for (name, title, group, position, single) in [
        ("rooms", "琴房租赁", Some("租赁业务"), 31, false),
        ("gear", "设备租赁", Some("租赁业务"), 30, false),
        ("about", "集团介绍", None, 10, true),
        ("news", "资讯", None, 50, false),
    ] {
        let mut args = json!({ "name": name, "title": title, "position": position, "single": single, "fields": field, "note": "建" });
        if let Some(g) = group {
            args["group"] = json!(g);
        }
        ok(&app, &builder(), "create_collection", args);
    }
    let about = ok(&app, &builder(), "create_record", json!({ "collection": "about", "data": { "title": "星河集团" }, "note": "写" }))["id"].as_i64().unwrap();
    // A group name longer than 40 characters is refused.
    assert!(!err(&app, &builder(), "update_collection", json!({ "name": "news", "group": "栏".repeat(41), "note": "x" })).is_empty());
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin", Some(&cookie)).await;
    let at = |s: &str| page.find(s).unwrap_or_else(|| panic!("{s} not in {page}"));
    // In the site's order: the About page (10), then the Rentals group (30, 31), then News (50).
    assert!(at(">集团介绍<") < at(">租赁业务<") && at(">租赁业务<") < at(">设备租赁<") && at(">设备租赁<") < at(">琴房租赁<") && at(">琴房租赁<") < at(">资讯<"), "{page}");
    // A group folds, and is closed while none of its collections is shown.
    assert!(page.contains("<details class=\"group\">"), "{page}");
    // A single-record collection opens its record.
    assert!(page.contains(&format!("href=\"/admin/r/{about}\"")), "{page}");
    // Showing one of its collections opens the group.
    let (_, _, page) = get_with(&app, "/admin/c/rooms", Some(&cookie)).await;
    assert!(page.contains("<details class=\"group\" open>"), "{page}");
    // A collection with an indexed position lists in that order in the admin too.
    ok(&app, &builder(), "update_collection", json!({ "name": "gear", "add_fields": [{ "name": "position", "title": "排序", "type": "number", "index": true }], "note": "排序" }));
    for (t, p) in [("二号", 2), ("一号", 1), ("三号", 3)] {
        ok(&app, &builder(), "create_record", json!({ "collection": "gear", "data": { "title": t, "position": p }, "note": "写" }));
    }
    let (_, _, list) = get_with(&app, "/admin/c/gear", Some(&cookie)).await;
    let at = |s: &str| list.find(s).unwrap_or_else(|| panic!("{s} not in {list}"));
    assert!(at(">一号<") < at(">二号<") && at(">二号<") < at(">三号<"), "{list}");
    // Taken out of its group, a collection stands on its own again.
    ok(&app, &builder(), "update_collection", json!({ "name": "rooms", "group": "", "note": "出组" }));
    ok(&app, &builder(), "update_collection", json!({ "name": "gear", "group": "", "note": "出组" }));
    let (_, _, page) = get_with(&app, "/admin", Some(&cookie)).await;
    assert!(!page.contains("class=\"group\""), "{page}");
}

/// A school: the site, a students' and a teachers' surface. Lessons are used by both surfaces, grades only by a
/// teachers' function, news by the site's home page, and the archive by nothing.
fn school(app: &cms_harness::Shared) {
    let field = json!([{ "name": "title", "title": "名称", "type": "text" }]);
    for (name, title) in [("lessons", "课程"), ("grades", "成绩"), ("news", "校园新闻"), ("archive", "旧档案")] {
        ok(app, &builder(), "create_collection", json!({ "name": name, "title": title, "public_read": true, "fields": field, "note": "建" }));
    }
    for (name, title) in [("student", "学生端"), ("teacher", "老师端")] {
        ok(app, &builder(), "set_end", json!({ "name": name, "title": title, "note": "建" }));
    }
    for (path, content) in [
        ("index.html", "{% for n in collection('news') %}{{ n.title }}{% endfor %}"),
        ("student/index.html", "{% for l in collection('lessons') %}{{ l.title }}{% endfor %}"),
        ("teacher/index.html", "{% for l in collection(\"lessons\") %}{{ l.title }}{% endfor %}"),
        ("teacher/_fn/grades.js", "export default () => db.aggregate('grades', {})"),
    ] {
        ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "写" }));
    }
    publish_all(app);
}

/// The part of `page` from surface `title`'s row to the end of what folds under it.
fn under<'a>(page: &'a str, title: &str) -> &'a str {
    let row = &page[..page.find(&format!(">{title}<")).unwrap_or_else(|| panic!("no {title} in {page}"))];
    let start = row.rfind("<div class=\"surface\">").unwrap_or_else(|| panic!("{title} does not fold: {page}"));
    let rest = &page[start..];
    &rest[..rest.find("</details>\n</div>").unwrap_or_else(|| panic!("{rest}"))]
}

#[tokio::test]
async fn each_surface_folds_open_to_the_content_its_files_use() {
    let app = app();
    school(&app);
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert_clean(&page);
    // Used by a surface's function only: under that surface, not under the site.
    assert!(under(&page, "老师端").contains("href=\"/admin/c/grades\""), "{page}");
    assert!(!under(&page, "学生端").contains("/admin/c/grades") && !under(&page, "网站").contains("/admin/c/grades"), "{page}");
    // Used by two surfaces: under both.
    assert!(under(&page, "老师端").contains("/admin/c/lessons") && under(&page, "学生端").contains("/admin/c/lessons"), "{page}");
    assert!(under(&page, "网站").contains("/admin/c/news") && !under(&page, "老师端").contains("/admin/c/news"), "{page}");
    // Used by none: in the last section, marked, and only there.
    assert_eq!(page.matches("/admin/c/archive").count(), 1, "{page}");
    let rest = &page[page.find(">还没用上的内容<").expect("the last section")..];
    assert!(rest.contains("class=\"item unused\" href=\"/admin/c/archive\""), "{rest}");
    assert!(!page.contains(">内容与表单<"), "{page}");
    // The surface's name still opens it in the workbench; the caret is its own control.
    assert!(under(&page, "老师端").contains("href=\"/admin?p=/teacher/\""), "{page}");
    assert!(page.contains("<details data-end=\"teacher\">\n<summary aria-label=\"老师端的内容\">"), "{page}");
    // Folded, none open on a page none of them holds.
    assert!(!page.contains("data-end=\"teacher\" open") && !page.contains("data-end=\"student\" open"), "{page}");
}

#[tokio::test]
async fn the_surface_holding_the_page_is_open_and_the_others_stay_as_left() {
    let app = app();
    school(&app);
    let b = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/c/grades", Some(&b.0)).await;
    assert!(page.contains("data-end=\"teacher\" open") && !page.contains("data-end=\"student\" open"), "{page}");
    // Lessons are under both surfaces: both open.
    let (_, _, page) = get_with(&app, "/admin/c/lessons", Some(&b.0)).await;
    assert!(page.contains("data-end=\"teacher\" open") && page.contains("data-end=\"student\" open"), "{page}");
    // So does the workbench showing a surface's pages.
    let (_, _, page) = get_with(&app, "/admin?p=/teacher/", Some(&b.0)).await;
    assert!(page.contains("data-end=\"teacher\" open") && !page.contains("data-end=\"student\" open"), "{page}");

    // A fold is remembered for this admin; the script gets no page back.
    let (status, _, _) = post_form_with(&app, "/admin/prefs", Some(&b), &[("end", "student"), ("fold", "open")], &[("x-hc-fetch", "1")]).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(user(&app, &b.0).prefs["end_student"], "open");
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&b.0)).await;
    assert!(page.contains("data-end=\"student\" open") && !page.contains("data-end=\"teacher\" open"), "{page}");
    // Without the script, the form goes back to the page.
    assert_eq!(post_form(&app, "/admin/prefs", Some(&b), &[("end", "student"), ("fold", "closed")]).await.0, StatusCode::SEE_OTHER);
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&b.0)).await;
    assert!(!page.contains("data-end=\"student\" open"), "{page}");
    // The site itself is a surface too; a made-up one or a made-up state is refused.
    assert_eq!(post_form(&app, "/admin/prefs", Some(&b), &[("end", ""), ("fold", "open")]).await.0, StatusCode::SEE_OTHER);
    assert!(get_with(&app, "/admin/settings", Some(&b.0)).await.2.contains("data-end=\"\" open"));
    assert_eq!(post_form(&app, "/admin/prefs", Some(&b), &[("end", "nobody"), ("fold", "open")]).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post_form(&app, "/admin/prefs", Some(&b), &[("end", "student"), ("fold", "wide")]).await.0, StatusCode::BAD_REQUEST);
    assert!(user(&app, &b.0).prefs.get("end_nobody").is_none());
}

#[tokio::test]
async fn a_folded_surface_still_shows_new_submissions() {
    let app = app();
    school(&app);
    let id = record(&app, "grades", "张三");
    publish_all(&app);
    app.conn().execute("UPDATE records SET submitted_at = '2026-01-01T00:00:00Z' WHERE id = ?1", [id.as_i64().unwrap()]).unwrap();
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(!page.contains("data-end=\"teacher\" open"), "{page}");
    let row = under(&page, "老师端");
    let row = &row[..row.find("<details").unwrap()];
    assert!(row.contains("<span class=\"fresh\">1 条新</span>"), "{row}");
    assert!(!under(&page, "学生端").contains("条新"), "{page}");
}

#[tokio::test]
async fn the_site_alone_is_a_surface_too_with_its_content_folded_under_it() {
    let app = app();
    news(&app);
    products(&app);
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<a href=\"/news/\">新闻</a>", "note": "首页" }));
    publish_all(&app);
    let b = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&b.0)).await;
    // One folder, open until this admin folds it: there is nothing else its content could be behind.
    let site = under(&page, "网站");
    assert!(site.contains("<details data-end=\"\" open>") && site.contains("class=\"item\" href=\"/admin/c/news\""), "{page}");
    assert!(!site.contains("/admin/c/products"), "what the site does not show is not under it: {site}");
    let rest = &page[page.find(">还没用上的内容<").expect("the last section")..];
    assert!(rest.contains("href=\"/admin/c/products\"") && !rest.contains("/admin/c/news"), "{rest}");
    assert!(!page.contains(">内容与表单<"), "the old flat list is gone: {page}");
    // With one surface the heading is there for its plus alone (this admin may make another); the page that
    // listed everything at once is gone.
    assert!(page.contains("data-ends") && page.contains("href=\"/admin/new/end\"") && !page.contains("href=\"/admin/env\""), "{page}");
    // Folded by the admin, it stays folded, and comes open for the page it holds.
    assert_eq!(post_form_with(&app, "/admin/prefs", Some(&b), &[("end", ""), ("fold", "closed")], &[("x-hc-fetch", "1")]).await.0, StatusCode::NO_CONTENT);
    assert!(!get_with(&app, "/admin/settings", Some(&b.0)).await.2.contains("data-end=\"\" open"));
    assert!(get_with(&app, "/admin/c/news", Some(&b.0)).await.2.contains("data-end=\"\" open"));
}

#[tokio::test]
async fn a_surface_with_one_section_lists_its_content_without_a_second_folder() {
    let app = app();
    school(&app);
    // Both of the teachers' collections are in one section; the students' surface uses one of them.
    for name in ["lessons", "grades"] {
        ok(&app, &builder(), "update_collection", json!({ "name": name, "group": "教务", "note": "归到一组" }));
    }
    // The site uses two sections, so there the sections stay.
    ok(&app, &builder(), "update_collection", json!({ "name": "news", "group": "校园", "note": "归到一组" }));
    ok(&app, &builder(), "create_collection", json!({ "name": "events", "title": "活动", "group": "活动", "public_read": true, "fields": [{ "name": "title", "title": "名称", "type": "text" }], "note": "建" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "events.html", "content": "{% for e in collection('events') %}{{ e.title }}{% endfor %}", "note": "写" }));
    publish_all(&app);
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    let teacher = under(&page, "老师端");
    assert!(teacher.contains("/admin/c/lessons") && teacher.contains("/admin/c/grades"), "{teacher}");
    assert!(!teacher.contains("class=\"group\"") && !teacher.contains(">教务<"), "the surface is the folder: {teacher}");
    let site = under(&page, "网站");
    assert!(site.contains(">校园<") && site.contains(">活动<") && site.matches("class=\"group\"").count() == 2, "{site}");
}

#[tokio::test]
async fn a_collection_with_one_screen_of_its_own_name_is_one_row() {
    let app = app();
    news(&app);
    ok(&app, &builder(), "set_view", json!({ "name": "news", "collection": "news", "title": "新闻", "layout": "table", "columns": ["title"], "note": "建" }));
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    let title = page.matches(">新闻<").count();
    assert!(page.contains("href=\"/admin/v/news\"") && !page.contains("class=\"sub\" href=\"/admin/v/news\""), "{page}");
    assert_eq!(title, 1, "said once: {page}");
    // On that screen the row is the current one.
    let (_, _, page) = get_with(&app, "/admin/v/news", Some(&cookie)).await;
    assert!(page.contains("href=\"/admin/v/news\" aria-current=\"page\""), "{page}");
    // A screen under another name is a second way to look at it, and gets its row.
    ok(&app, &builder(), "set_view", json!({ "name": "news_by_date", "collection": "news", "title": "新闻（按日期）", "layout": "table", "columns": ["title"], "note": "建" }));
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(page.contains("href=\"/admin/c/news\"") && page.contains("class=\"sub\" href=\"/admin/v/news\"") && page.contains("class=\"sub\" href=\"/admin/v/news_by_date\""), "{page}");
}

#[tokio::test]
async fn on_a_phone_the_conversation_is_the_bar_at_the_bottom() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    let phone = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
    let desk = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";
    // A column on a computer, as always; on a phone there is no side to dock it to.
    let (_, _, page) = get_as(&app, "/admin/releases", &s.0, desk).await;
    assert!(page.contains("class=\"shell chat-docked\""), "{page}");
    let (_, _, page) = get_as(&app, "/admin/releases", &s.0, phone).await;
    assert!(page.contains("class=\"shell chat-floating\""), "{page}");
    // On Settings the conversation steps aside to its small button, on either.
    let (_, _, page) = get_as(&app, "/admin/settings", &s.0, phone).await;
    assert!(page.contains("class=\"shell chat-mini\"") && page.contains("data-chat-aside"), "{page}");
    // The phone's nav is one bar that a tick opens, with no script.
    assert!(page.contains("<input type=\"checkbox\" id=\"nav-open\" class=\"navopen sr\"") && page.contains("<label for=\"nav-open\" class=\"ib navburger\""), "{page}");
    // Chosen as a column for the account: still the bar on the phone, and the computer is not changed by it.
    assert_eq!(post_form(&app, "/admin/prefs", Some(&s), &[("chat", "docked")]).await.0, StatusCode::SEE_OTHER);
    assert!(get_as(&app, "/admin/releases", &s.0, phone).await.2.contains("class=\"shell chat-floating\""));
    assert!(get_as(&app, "/admin/releases", &s.0, desk).await.2.contains("class=\"shell chat-docked\""));
    // Folded to its round button on the phone, it stays folded.
    assert_eq!(post_form(&app, "/admin/prefs", Some(&s), &[("chat", "mini")]).await.0, StatusCode::SEE_OTHER);
    assert!(get_as(&app, "/admin/releases", &s.0, phone).await.2.contains("class=\"shell chat-mini\""));
}
