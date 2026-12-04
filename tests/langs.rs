mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn fetch(app: &cms_harness::Shared, path: &str, host: Option<&str>) -> (StatusCode, String) {
    let (p, q) = path.split_once('?').map_or((path, String::new()), |(p, q)| (p, format!("?{q}")));
    let mut req = Request::get(format!("{}{q}", cms_harness::routes::encode(p)).as_str());
    if let Some(h) = host {
        req = req.header(header::HOST, h);
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    (status, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned().replace("&#x2f;", "/"))
}

fn write(app: &cms_harness::Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "页面" }));
}

fn languages(app: &cms_harness::Shared) {
    ok(app, &builder(), "set_site_settings", json!({ "note": "多语言", "languages": { "list": [
        { "code": "zh", "name": "中文" },
        { "code": "en", "name": "English" },
        { "code": "ja", "name": "日本語", "domain": "example.jp", "fallback": ["en"] },
    ] }, "strings": { "en": { "最新消息": "Latest news" } } }));
}

fn news(app: &cms_harness::Shared, untranslated: &str) {
    ok(app, &builder(), "create_collection", json!({ "name": "news", "title": "新闻", "read": "public", "untranslated": untranslated, "note": "建",
        "fields": [{ "name": "title", "title": "标题", "type": "text" }, { "name": "body", "title": "正文", "type": "richtext" },
                   { "name": "date", "title": "日期", "type": "date" }, { "name": "code", "title": "编号", "type": "text", "translate": false }] }));
    write(app, "news/_item.html", "<h1>{{ item.title }}</h1>{{ item.body }}<time>{{ item.date|date }}</time><b>{{ item.code }}</b>\
        <nav>{% for l in languages %}<a class=\"{{ 'on' if l.current }}\" href=\"{{ l.url }}\">{{ l.name }}</a>{% endfor %}</nav><html-lang>{{ lang }}|{{ dir }}</html-lang>");
    write(app, "index.html", "<h2>{{ \"最新消息\"|t }}</h2>{% for n in collection('news') %}<a href=\"{{ n.url }}\">{{ n.title }}</a>{% endfor %}");
}

fn add(app: &cms_harness::Shared) -> i64 {
    ok(app, &builder(), "create_record", json!({ "collection": "news", "note": "写", "data": { "title": "鼓手大赛", "body": "<p>欢迎报名</p>", "date": "2026-11-24", "code": "N-1" } }))["id"].as_i64().unwrap()
}

#[tokio::test]
async fn one_record_many_languages() {
    let app = app();
    languages(&app);
    news(&app, "fallback");
    let id = add(&app);
    let r = ok(&app, &builder(), "set_translation", json!({ "id": id, "lang": "en", "note": "翻译", "data": { "title": "Drum Contest", "body": "<p>Sign up now</p>" } }));
    assert_eq!(r["slug"], "drum-contest");
    publish_all(&app);

    let (s, zh) = fetch(&app, "/news/鼓手大赛", None).await;
    assert_eq!(s, StatusCode::OK, "{zh}");
    assert!(zh.contains("<h1>鼓手大赛</h1>") && zh.contains("2026年11月24日") && zh.contains("<b>N-1</b>") && zh.contains("zh|ltr"), "{zh}");
    // Search engines see the same page in every language.
    assert!(zh.contains("hreflang=\"en\" href=\"http://127.0.0.1:4200/en/news/drum-contest\"") && zh.contains("hreflang=\"x-default\""), "{zh}");

    let (s, en) = fetch(&app, "/en/news/drum-contest", None).await;
    assert_eq!(s, StatusCode::OK, "{en}");
    assert!(en.contains("<h1>Drum Contest</h1>") && en.contains("<p>Sign up now</p>") && en.contains("Nov 24, 2026"), "{en}");
    assert!(en.contains("<b>N-1</b>"), "shared fields stay shared");
    assert!(en.contains("class=\"on\" href=\"http://127.0.0.1:4200/en/news/drum-contest\">English"), "{en}");
    // The Chinese address in English redirects to the English one.
    let (s, _) = fetch(&app, "/en/news/鼓手大赛", None).await;
    assert_eq!(s, StatusCode::MOVED_PERMANENTLY);

    // Japanese has no translation: its fallback (English) shows, at the Chinese slug, on its own domain.
    let (s, ja) = fetch(&app, "/news/鼓手大赛", Some("example.jp")).await;
    assert_eq!(s, StatusCode::OK, "{ja}");
    assert!(ja.contains("<h1>Drum Contest</h1>") && ja.contains("ja|ltr") && ja.contains("2026年11月24日"), "{ja}");
    assert!(zh.contains("href=\"http://example.jp/news/"), "the Japanese alternate is on its domain: {zh}");

    // Lists and template text follow the language too.
    let (_, home) = fetch(&app, "/en", None).await;
    assert!(home.contains("<h2>Latest news</h2>") && home.contains("href=\"/en/news/drum-contest\">Drum Contest"), "{home}");
    let (_, home) = fetch(&app, "/", None).await;
    assert!(home.contains("<h2>最新消息</h2>") && home.contains("鼓手大赛"), "{home}");
}

#[tokio::test]
async fn collections_can_leave_untranslated_records_out() {
    let app = app();
    languages(&app);
    news(&app, "hide");
    let id = add(&app);
    publish_all(&app);
    assert_eq!(fetch(&app, "/en/news/鼓手大赛", None).await.0, StatusCode::NOT_FOUND);
    let (_, home) = fetch(&app, "/en", None).await;
    assert!(!home.contains("鼓手大赛"), "{home}");
    ok(&app, &builder(), "set_translation", json!({ "id": id, "lang": "en", "note": "翻译", "data": { "title": "Drum Contest" } }));
    publish_all(&app);
    assert_eq!(fetch(&app, "/en/news/drum-contest", None).await.0, StatusCode::OK);
    // A record can also be left out of one language on purpose.
    ok(&app, &builder(), "set_translation", json!({ "id": id, "lang": "en", "note": "不在英文站", "hide": true }));
    publish_all(&app);
    assert_eq!(fetch(&app, "/en/news/drum-contest", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(fetch(&app, "/news/鼓手大赛", None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn translations_know_when_their_source_changed() {
    let app = app();
    languages(&app);
    news(&app, "fallback");
    let id = add(&app);
    let status = |app: &cms_harness::Shared| ok(app, &reader(), "translation_status", json!({ "collection": "news", "lang": "en" }))[0].clone();
    assert_eq!(status(&app)["missing_ids"], json!([id]));
    ok(&app, &builder(), "set_translation", json!({ "id": id, "lang": "en", "note": "翻译", "data": { "title": "Drum Contest", "body": "<p>Sign up</p>" } }));
    let s = status(&app);
    assert_eq!((s["done"].clone(), s["missing"].clone(), s["stale"].clone()), (json!(1), json!(0), json!(0)));
    // The Chinese title changes: the English one is now out of date, the body is not.
    ok(&app, &builder(), "update_record", json!({ "id": id, "note": "改标题", "data": { "title": "鼓手大赛（决赛）" } }));
    assert_eq!(status(&app)["stale_ids"], json!([id]));
    let r = ok(&app, &builder(), "set_translation", json!({ "id": id, "lang": "en", "note": "更新翻译", "data": { "title": "Drum Contest Final" } }));
    assert_eq!(r["status"], json!({ "title": "done", "body": "done" }));
    // Translations ride along with the record: kept through edits and versions.
    let rec = ok(&app, &reader(), "get_record", json!({ "id": id }));
    assert_eq!(rec["data"]["title"], "鼓手大赛（决赛）");
}

#[test]
fn translation_rules() {
    let app = app();
    assert!(err(&app, &builder(), "set_translation", json!({ "id": 1, "lang": "en", "note": "x", "data": {} })).contains("还没有设置多种语言"));
    languages(&app);
    news(&app, "fallback");
    let id = add(&app);
    let e = |args: Value| err(&app, &builder(), "set_translation", args);
    assert!(e(json!({ "id": id, "lang": "zh", "note": "x", "data": {} })).contains("不是要翻译的语言"));
    assert!(e(json!({ "id": id, "lang": "fr", "note": "x", "data": {} })).contains("不是要翻译的语言"));
    assert!(e(json!({ "id": id, "lang": "en", "note": "x", "data": { "code": "X" } })).contains("不翻译"));
    assert!(e(json!({ "id": id, "lang": "en", "note": "x", "data": { "date": "2026-01-01" } })).contains("不翻译"));
    for bad in [json!({ "list": [] }), json!({ "list": [{ "code": "EN", "name": "x" }] }), json!({ "list": [{ "code": "zh", "name": "中文", "fallback": ["xx"] }] })] {
        assert!(!err(&app, &builder(), "set_site_settings", json!({ "note": "x", "languages": bad })).is_empty());
    }
}

#[tokio::test]
async fn search_sitemap_and_export_speak_every_language() {
    let app = app();
    languages(&app);
    news(&app, "fallback");
    let id = add(&app);
    ok(&app, &builder(), "set_translation", json!({ "id": id, "lang": "en", "note": "翻译", "data": { "title": "Drum Contest", "body": "<p>Sign up now</p>" } }));
    write(&app, "search.html", "{% for r in search(request.query.q or '') %}<li>{{ r.title }}|{{ r.url }}</li>{% endfor %}");
    publish_all(&app);
    let (_, en) = fetch(&app, "/en/search?q=drum", None).await;
    assert!(en.contains("<li>Drum Contest|/en/news/drum-contest</li>"), "{en}");
    let (_, zh) = fetch(&app, "/search?q=%E9%BC%93%E6%89%8B", None).await; // "drummer" in Chinese
    assert!(zh.contains("<li>鼓手大赛|"), "{zh}");

    let xml = get_text(&app, "/sitemap.xml").await;
    assert!(xml.contains("<loc>http://127.0.0.1:4200/en/news/drum-contest</loc>"), "{xml}");
    assert!(xml.contains("hreflang=\"ja\" href=\"http://example.jp/news/"), "{xml}");

    let dir = common::scratch::root().join(format!("hc-export-langs-{:016x}", rand::random::<u64>()));
    cms_harness::export::export(&app, &app.site(), &dir).await.unwrap();
    assert!(std::fs::read_to_string(dir.join("en/news/drum-contest.html")).unwrap().contains("<h1>Drum Contest</h1>"));
    assert!(std::fs::read_to_string(dir.join("news/鼓手大赛.html")).unwrap().contains("<h1>鼓手大赛</h1>"));
    assert!(std::fs::read_to_string(dir.join("example.jp/news/鼓手大赛.html")).unwrap().contains("ja|ltr"), "a domain language is its own folder");
}

#[tokio::test]
async fn the_admin_edits_languages_and_translations() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    let (code, _, body) = post_form(&app, "/admin/settings/languages", Some(&s), &[("code", "zh"), ("name", "中文"), ("domain", ""), ("fallback", ""),
        ("code", "en"), ("name", "English"), ("domain", ""), ("fallback", ""), ("code", ""), ("name", ""), ("domain", ""), ("fallback", ""), ("sync", "1")]).await;
    assert_eq!(code, StatusCode::SEE_OTHER, "{body}");
    let langs = cms_harness::langs::load(&app.conn(), true).unwrap();
    assert_eq!((langs.list.len(), langs.sync), (2, true));
    news(&app, "fallback");
    let id = add(&app);
    let (_, _, page) = get_with(&app, &format!("/admin/r/{id}"), Some(&s.0)).await;
    assert!(page.contains("id=\"tr-en\"") && page.contains("缺翻译") && page.contains("name=\"tr.title\""), "{page}");
    let (code, _, body) = post_form(&app, &format!("/admin/r/{id}/translation/en"), Some(&s), &[("tr.title", "Drum Contest"), ("tr.body", "<p>Hi</p>"), ("slug", ""), ("note", "翻译")]).await;
    assert_eq!(code, StatusCode::SEE_OTHER, "{body}");
    let (_, _, page) = get_with(&app, &format!("/admin/r/{id}"), Some(&s.0)).await;
    assert!(page.contains("已翻译") && page.contains("value=\"Drum Contest\""), "{page}");
    // The chat is told about the languages and the sync promise.
    let tools: Vec<String> = cms_harness::chat::chat_tools(&builder()).into_iter().map(|t| t.name).collect();
    assert!(tools.iter().any(|t| t == "set_translation") && tools.iter().any(|t| t == "translation_status"));
}

#[tokio::test]
async fn links_written_in_templates_stay_in_the_language() {
    let app = app();
    languages(&app);
    news(&app, "fallback");
    add(&app);
    write(&app, "about.html", "<a href=\"/\">首页</a><a href=\"/about?x=1#top\">关于</a><a href=\"/style.css\">样式</a>\
        <a href=\"/uploads/a.jpg\">图</a><a href=\"/en/about\">已在英文</a><a href=\"//cdn.example/x\">外站</a>\
        <a href=\"https://example.com/\">外站</a><a href=\"{{ '/news/x' }}\">转义</a><a hreflang=\"zh\" href=\"/about\">中文</a>\
        <form action=\"/search\"></form><script>var s = '<a href=\"/raw\">';</script>");
    publish_all(&app);
    let (s, en) = fetch(&app, "/en/about", None).await;
    assert_eq!(s, StatusCode::OK, "{en}");
    for kept in ["href=\"/en/\"", "href=\"/en/about?x=1#top\"", "href=\"/style.css\"", "href=\"/uploads/a.jpg\"", "href=\"/en/about\">已在英文",
                 "href=\"//cdn.example/x\"", "href=\"https://example.com/\"", "href=\"/en/news/x\"", "hreflang=\"zh\" href=\"/about\"",
                 "action=\"/en/search\"", "'<a href=\"/raw\">'"] {
        assert!(en.contains(kept), "{kept}: {en}");
    }
    // The default language is left as it is.
    let (_, zh) = fetch(&app, "/about", None).await;
    assert!(zh.contains("<a href=\"/about?x=1#top\">") && zh.contains("action=\"/search\""), "{zh}");
}

#[tokio::test]
async fn what_a_form_posts_to_is_the_servers_own_address_in_every_language() {
    let app = app();
    languages(&app);
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "登录" }));
    ok(&app, &builder(), "create_collection", json!({ "name": "messages", "title": "留言", "create": "public", "note": "建",
        "fields": [{ "name": "name", "title": "名字", "type": "text" }] }));
    write(&app, "contact.html", "<form method=\"post\" action=\"/messages/new\"><input type=\"hidden\" name=\"next\" value=\"{{ request.path }}\"><input name=\"name\"></form>\
        <form action=\"/account/logout\" method=POST></form><form action=\"/_fn/find\"></form><a href=\"/_fn/export\">导出</a>\
        <form action=\"/search\"></form><a href=\"/account/login\">登录</a>");
    publish_all(&app);
    let (s, en) = fetch(&app, "/en/contact", None).await;
    assert_eq!(s, StatusCode::OK, "{en}");
    // Addresses the server answers on have no language; pages a visitor goes to do.
    for kept in ["action=\"/messages/new\"", "value=\"/en/contact\"", "action=\"/account/logout\"", "action=\"/_fn/find\"", "href=\"/_fn/export\"",
                 "action=\"/en/search\"", "href=\"/en/account/login\""] {
        assert!(en.contains(kept), "{kept}: {en}");
    }
    // The form goes through, and the visitor is back on the page they were on, in their language.
    let (s, h, body) = post_form(&app, "/messages/new", None, &[("name", "Li"), ("next", "/en/contact")]).await;
    assert_eq!(s, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(h[header::LOCATION], "/en/contact?sent=1");
    // The built-in login page too.
    let (s, login) = fetch(&app, "/en/account/login", None).await;
    assert_eq!(s, StatusCode::OK, "{login}");
    assert!(login.contains("action=\"/account/login\""), "{login}");
}

#[test]
fn a_language_domain_is_a_host_name() {
    let app = app();
    let with = |domain: &str| json!({ "note": "x", "languages": { "list": [{ "code": "zh", "name": "中文" }, { "code": "ja", "name": "日本語", "domain": domain }] } });
    // An export makes a folder of the domain: `..` would be the folder above the one it was told to write.
    for bad in ["..", "a..b", ".example.jp", "example.jp.", "ex ample.jp", "example.jp\\x", "-a.jp"] {
        assert!(err(&app, &builder(), "set_site_settings", with(bad)).contains("不是域名"), "{bad}");
    }
    ok(&app, &builder(), "set_site_settings", with("shop.example.jp"));
}

#[test]
fn text_that_becomes_rich_text_is_escaped_in_every_language() {
    let app = app();
    languages(&app);
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "便签", "note": "建", "fields": [{ "name": "body", "title": "正文", "type": "text" }] }));
    let id = ok(&app, &editor(), "create_record", json!({ "collection": "notes", "note": "写", "data": { "body": "1 < 2" } }))["id"].as_i64().unwrap();
    ok(&app, &editor(), "set_translation", json!({ "id": id, "lang": "en", "note": "翻译", "data": { "body": "<img src=x onerror=alert(1)>" } }));
    publish_all(&app);
    ok(&app, &builder(), "update_collection", json!({ "name": "notes", "note": "改成富文本", "change_fields": [{ "name": "body", "type": "richtext" }] }));
    publish_all(&app);
    let live: String = app.conn().query_row("SELECT published FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap();
    let live: serde_json::Value = serde_json::from_str(&live).unwrap();
    assert!(live["body"].as_str().unwrap().contains("&lt;"), "{live}");
    let en = live["_i18n"]["en"]["body"].as_str().unwrap();
    assert!(!en.contains("<img") && en.contains("&lt;img"), "the translation was plain text and stays text: {en}");

    // The version from before the change still holds the translation as it was typed. Put back, it is a value of
    // a rich text field now, and is cleaned like one: an editor cannot bring a script in by way of the history.
    let old: i64 = app.conn().query_row("SELECT min(id) FROM versions WHERE target = ?1", [format!("record:{id}")], |r| r.get(0)).unwrap();
    ok(&app, &editor(), "restore_version", json!({ "target": format!("record:{id}"), "version_id": old, "note": "恢复旧版本" }));
    publish_all(&app);
    let live: String = app.conn().query_row("SELECT published FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap();
    let live: serde_json::Value = serde_json::from_str(&live).unwrap();
    let en = live["_i18n"]["en"]["body"].as_str().unwrap_or_default();
    assert!(!en.contains("onerror"), "{en}");
}
