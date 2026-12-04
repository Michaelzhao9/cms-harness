//! The preview canvas: hand edits are drafts, reach the preview at once and the live site on publish.
mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// A multipart POST with the admin session: fields, then one image file `file`.
async fn post_image(app: &cms_harness::Shared, s: &(String, String), fields: &[(&str, &str)], file: &[u8]) -> (StatusCode, String) {
    let b = "XBOUNDARYX";
    let mut body = vec![];
    for (name, value) in fields.iter().chain([("csrf", s.1.as_str())].iter()) {
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n").as_bytes());
    body.extend(file);
    body.extend(format!("\r\n--{b}--\r\n").as_bytes());
    let req = Request::post("/admin/canvas/image").header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={b}")).header(header::COOKIE, s.0.as_str());
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status();
    (status, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(4, 3).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[tokio::test]
async fn images_are_added_and_replaced_with_uploads() {
    let (app, s, _) = setup().await;
    let (status, body) = post_image(&app, &s, &[("src", "index.html#5"), ("mode", "add")], &png()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let added: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(added["src"], "index.html#7");
    let draft = ok(&app, &reader(), "get_site_file", json!({ "path": "index.html" }))["content"].as_str().unwrap().to_string();
    let url = draft.split("<img src=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    assert!(url.starts_with("/uploads/") && url.ends_with(".png"), "{draft}");
    let (status, body) = post_image(&app, &s, &[("src", "index.html#7"), ("mode", "replace")], &png()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = post_image(&app, &s, &[("src", "index.html#5"), ("mode", "replace")], &png()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post_image(&app, &s, &[("src", "index.html#5"), ("mode", "add")], b"not an image").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

const PAGE: &str = "<!doctype html><html><head><title>首页</title></head><body><h1>春季新品</h1><p>{{ site.name }}</p></body></html>";

async fn setup() -> (cms_harness::Shared, (String, String), String) {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": PAGE, "note": "首页" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    (app, s, base)
}

#[tokio::test]
async fn a_style_edit_is_a_draft_until_published() {
    let (app, s, base) = setup().await;
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    assert!(preview.contains("<h1 data-hc-src=\"index.html#5\">"), "{preview}");
    assert!(!preview.contains("<body data-hc-src"));

    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#5"), ("prop", "color"), ("value", "#FF0000")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["pending"], 1);

    let id = cms_harness::canvas::id("index.html#5");
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    // Marked as the one change that waits, like a changed file would be.
    assert!(preview.contains(&format!("<h1 data-hc-src=\"index.html#5\" data-hc=\"{id}\" data-hc-change=\"1\">")), "{preview}");
    assert!(preview.contains(&format!("<style data-hc-canvas>[data-hc=\"{id}\"]{{color:#ff0000 !important}}</style></head>")));

    let live = get_text(&app, "/").await;
    assert!(!live.contains("data-hc"), "{live}");

    publish_all(&app);
    let live = get_text(&app, "/").await;
    // Written into the page's own file: the live page carries it by itself, and nothing of it is kept apart.
    assert!(live.contains(&format!("<h1 data-hc-style=\"{id}\">")), "{live}");
    assert!(live.contains(&format!("[data-hc-style=\"{id}\"]{{color:#ff0000 !important}}")), "{live}");
    assert!(!live.contains("data-hc-src") && !live.contains("data-hc-canvas") && !live.contains("data-hc=\""), "{live}");
    let file = ok(&app, &reader(), "get_site_file", json!({ "path": "index.html" }));
    assert!(file["status"] == "published" && file["content"].as_str().unwrap().contains("color:#ff0000"), "{file}");
    let canvas = cms_harness::changes::setting(&app.conn(), "canvas", false);
    assert!(canvas["els"].as_object().is_none_or(|m| m.is_empty()), "{canvas}");

    // Clearing it is a change too: out of the file it goes; once published the page is as it was. The file now
    // holds its edits' stylesheet in its head, so the heading is one further on.
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#6"), ("prop", "color"), ("value", "")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let out: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((&out["old"], &out["reload"]), (&json!("#ff0000"), &json!(true)), "{out}");
    publish_all(&app);
    let live = get_text(&app, "/").await;
    assert!(!live.contains("#ff0000") && !live.contains("hc:edits"), "{live}");
}

#[tokio::test]
async fn edits_are_checked() {
    let (app, s, _) = setup().await;
    for (src, prop, value) in [
        ("index.html#5", "color", "red;}body{display:none"),
        ("index.html#5", "position", "fixed"),
        ("index.html#99", "color", "#fff"),
        ("../etc#1", "color", "#fff"),
        ("index.html#5", "font-size", "9999px"),
    ] {
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", src), ("prop", prop), ("value", value)]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{src} {prop} {value}: {body}");
    }
    let (status, _, _) = post_form(&app, "/admin/canvas/style", None, &[("src", "index.html#5"), ("prop", "color"), ("value", "#fff"), ("csrf", "x")]).await;
    assert_ne!(status, StatusCode::OK);
    let editor = admin_session(&app, "editor").await;
    let (status, _, _) = post_form(&app, "/admin/canvas/style", Some(&editor), &[("src", "index.html#5"), ("prop", "color"), ("value", "#fff")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn text_written_in_the_template_can_be_edited_and_keeps_its_style() {
    let (app, s, base) = setup().await;
    post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#5"), ("prop", "font-size"), ("value", "40px"), ("tier", "mobile")]).await;
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#5"), ("text", "夏季<新品>")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    let id = cms_harness::canvas::id("index.html#5");
    assert!(preview.contains(&format!("data-hc=\"{id}\" data-hc-change=\"2\">夏季&lt;新品&gt;</h1>")), "{preview}");
    assert!(preview.contains("@media (max-width: 599.98px){"));
    // Text that comes from data is not edited here.
    let (status, _, _) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#6"), ("text", "x")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    publish_all(&app);
    let live = get_text(&app, "/").await;
    assert!(live.contains(&format!("<h1 data-hc-style=\"{id}\">夏季&lt;新品&gt;</h1>")), "{live}");
    assert!(live.contains(&format!("@media (max-width: 599.98px){{[data-hc-style=\"{id}\"]{{font-size:40px !important}}}}")), "{live}");
}

#[tokio::test]
async fn elements_are_copied_and_deleted_and_edits_move_with_them() {
    let app = app();
    let page = "<!doctype html><html><head><title>t</title></head><body><section><h2>甲</h2></section><p>乙</p></body></html>";
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": page, "note": "首页" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    // <p> is the 7th start tag: html head title body section h2 p.
    let set = |v: &'static str| [("src", "index.html#7"), ("prop", "translate"), ("value", v), ("tier", "desktop")];
    let (_, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &set("10px 20px")).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["old"], Value::Null);
    let (_, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &set("11px 20px")).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["old"], "10px 20px");

    let (status, _, body) = post_form(&app, "/admin/canvas/element", Some(&s), &[("src", "index.html#5"), ("action", "duplicate")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The copy is selected next: it starts after the two start tags of its original.
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["src"], "index.html#7", "{body}");
    let draft = ok(&app, &reader(), "get_site_file", json!({ "path": "index.html" }))["content"].as_str().unwrap().to_string();
    assert!(draft.contains("<section><h2>甲</h2></section><section><h2>甲</h2></section><p>乙</p>"), "{draft}");
    let canvas = cms_harness::changes::setting(&app.conn(), "canvas", true);
    assert!(canvas["els"].get("index.html#9").is_some(), "{canvas}");

    let (status, _, body) = post_form(&app, "/admin/canvas/element", Some(&s), &[("src", "index.html#9"), ("action", "remove")]).await;
    assert_eq!(status, StatusCode::OK);
    // What was taken out is not selected again.
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["src"], Value::Null, "{body}");
    let canvas = cms_harness::changes::setting(&app.conn(), "canvas", true);
    assert!(canvas["els"].as_object().is_none_or(|m| m.is_empty()), "{canvas}");
    let (status, _, _) = post_form(&app, "/admin/canvas/element", Some(&s), &[("src", "index.html#1"), ("action", "remove")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_ai_sees_hand_edits_and_does_not_drop_them_silently() {
    let (app, s, _) = setup().await;
    post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#5"), ("prop", "color"), ("value", "#123456")]).await;
    let file = ok(&app, &builder(), "get_site_file", json!({ "path": "index.html" }));
    assert_eq!(file["hand_edits"][0]["element"], "index.html#5", "{file}");
    // Something added above: the edit moves with its element.
    let moved = PAGE.replace("<body>", "<body><nav>导航</nav>");
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": moved, "note": "加导航" }));
    let canvas = cms_harness::changes::setting(&app.conn(), "canvas", true);
    assert!(canvas["els"].get("index.html#6").is_some(), "{canvas}");
    // The element itself rewritten: refused until the user agrees.
    let gone = moved.replace("春季新品", "冬季");
    let e = err(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": gone, "note": "改标题" }));
    assert!(e.contains("replace_hand_edits") && e.contains("index.html#6"), "{e}");
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": gone, "note": "改标题", "replace_hand_edits": true }));
    let canvas = cms_harness::changes::setting(&app.conn(), "canvas", true);
    assert!(canvas["els"].as_object().is_none_or(|m| m.is_empty()), "{canvas}");
}

#[tokio::test]
async fn a_shared_element_changes_every_page_or_only_this_one() {
    let app = app();
    let w = |p: &str, c: &str| ok(&app, &builder(), "write_site_file", json!({ "path": p, "content": c, "note": "页" }));
    w("layout.html", "<!doctype html><html><head><title>t</title></head><body><header>站点</header>{% block main %}{% endblock %}</body></html>");
    w("index.html", "{% extends 'layout.html' %}{% block main %}<p>首页</p>{% endblock %}");
    w("about.html", "{% extends 'layout.html' %}{% block main %}<p>关于</p>{% endblock %}");
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let (_, _, body) = get_with(&app, "/admin/canvas/info?src=layout.html%235&page=%2Fabout", Some(&s.0)).await;
    let info: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(info["pages"], 2, "{body}");
    post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "layout.html#5"), ("prop", "color"), ("value", "#111111")]).await;
    post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "layout.html#5"), ("prop", "color"), ("value", "#222222"), ("page", "/about")]).await;
    post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "layout.html#5"), ("prop", "display"), ("value", "none"), ("tier", "mobile")]).await;
    publish_all(&app);
    let home = get_text(&app, "/").await;
    let about = get_text(&app, "/about").await;
    assert!(home.contains("#111111") && !home.contains("#222222"), "{home}");
    assert!(about.contains("#111111") && about.contains("#222222"), "{about}");
    // Written into the layout: two stylesheets in its head (every page, and /about alone), so its header is the
    // 7th start tag now. The width it was hidden at is still known, and can still be reset.
    let (_, _, body) = get_with(&app, "/admin/canvas/info?src=layout.html%237&page=%2F", Some(&s.0)).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["tiers"], json!(["mobile"]), "{body}");
    let (status, _, body) = post_form(&app, "/admin/canvas/reset", Some(&s), &[("src", "layout.html#7"), ("tier", "mobile")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, body) = get_with(&app, "/admin/canvas/info?src=layout.html%237&page=%2F", Some(&s.0)).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["tiers"], json!([]));
    assert!(about.contains("display:none"));
    publish_all(&app);
    assert!(!get_text(&app, "/about").await.contains("display:none"));
}

#[tokio::test]
async fn a_text_the_page_shows_from_a_record_is_changed_in_that_record() {
    let app = app();
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "areas", "title": "配送范围", "read": "public", "note": "n", "fields": [{ "name": "name", "title": "区域", "type": "text" }, { "name": "note", "title": "说明", "type": "text" }] }));
    for (name, note) in [("城南", "近"), ("北郊", "近")] {
        ok(&app, &editor(), "create_record", json!({ "collection": "areas", "note": "n", "data": { "name": name, "note": note } }));
    }
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "note": "n",
        "content": "<!doctype html><html><head><title>t</title></head><body>{% for a in collection('areas') %}<h2>{{ a.name }}</h2><p>{{ a.note }}</p>{% endfor %}</body></html>" }));
    publish_all(&app);
    let s = admin_session(&app, "editor").await;
    // The page does not write it: the one record that holds it is changed, as a draft, by an editor too.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#5"), ("text", "城南新区"), ("was", "城南")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let out: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((&out["record"]["collection"], &out["record"]["field"], &out["reload"]), (&json!("配送范围"), &json!("区域"), &json!(true)), "{out}");
    let rows = ok(&app, &reader(), "query_records", json!({ "collection": "areas", "status": ["changed"] }));
    assert!(rows["items"].as_array().unwrap().iter().any(|r| r["data"]["name"] == "城南新区"), "{rows}");
    // Held by two records: which one is meant is not guessed.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#6"), ("text", "远"), ("was", "近")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("不能在画板上直接改"), "{body}");
    // Without the text it showed, nothing is looked for: it is an edit of the page, which is not an editor's.
    let (status, _, _) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#5"), ("text", "x")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_paragraph_of_a_rich_text_is_changed_in_its_record() {
    let app = app();
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "文章", "read": "public", "note": "n", "fields": [{ "name": "body", "title": "正文", "type": "richtext" }] }));
    ok(&app, &editor(), "create_record", json!({ "collection": "posts", "note": "n", "data": { "body": "<p>夏天来了，新品上架 & 促销</p><p>欢迎光临本店</p>" } }));
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "note": "n",
        "content": "<!doctype html><html><head><title>t</title></head><body>{% for p in collection('posts') %}<div>{{ p.body|safe }}</div>{% endfor %}</body></html>" }));
    publish_all(&app);
    let s = admin_session(&app, "editor").await;
    // The clicked paragraph is one piece of the field: that piece changes, the rest stays as written.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#5"), ("text", "秋天来了 & 新品"), ("was", "夏天来了，新品上架 & 促销")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = ok(&app, &reader(), "query_records", json!({ "collection": "posts", "status": ["changed"] }));
    assert_eq!(rows["items"][0]["data"]["body"], "<p>秋天来了 &amp; 新品</p><p>欢迎光临本店</p>", "{rows}");
    // A short text is not looked for inside longer ones.
    let (status, _, _) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#5"), ("text", "x"), ("was", "本店")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

fn draft(app: &cms_harness::Shared, path: &str) -> String {
    ok(app, &reader(), "get_site_file", json!({ "path": path }))["content"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_new_page_starts_in_the_look_of_the_end_it_is_made_in() {
    let app = app();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "店", "note": "x" }));
    let home = "<!doctype html><html><head><title>店</title><link rel=\"stylesheet\" href=\"/shop/site.css\"></head><body><header><nav><a href=\"/shop/\">首页</a></nav></header><section class=\"hero\">欢迎光临</section><footer>地址：城南</footer></body></html>";
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/index.html", "content": home, "note": "x" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    // Looking at the shop, "/help" is the shop's own help page.
    let (status, _, body) = post_form(&app, "/admin/pages/new", Some(&s), &[("title", "帮助"), ("address", "/help"), ("p", "/shop/")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["path"], "/shop/help", "{body}");
    let page = draft(&app, "shop/help.html");
    assert!(page.contains("<title>帮助</title><link rel=\"stylesheet\" href=\"/shop/site.css\">") && page.contains("<header><nav><a href=\"/shop/\">首页</a></nav></header><main>"), "{page}");
    assert!(page.contains("<h1>帮助</h1>") && page.contains("</main><footer>地址：城南</footer>") && !page.contains("欢迎光临"), "{page}");
    // The preview opens on it; nothing is live yet.
    let base = preview_base(&app, &s.0).await;
    let (status, _, shown) = get_with(&app, &format!("{base}/shop/help"), Some(&s.0)).await;
    assert!(status == StatusCode::OK && shown.contains("<h1 data-hc-src=\"shop/help.html#"), "{shown}");
    assert_eq!(get_with(&app, "/shop/help", None).await.0, StatusCode::NOT_FOUND);
    // The assistant makes one the same way.
    let made = ok(&app, &builder(), "new_page", json!({ "title": "价格", "address": "/shop/pricing", "note": "x" }));
    assert_eq!((&made["path"], &made["address"]), (&json!("shop/pricing.html"), &json!("/shop/pricing")), "{made}");
    assert!(made["content"].as_str().unwrap().contains("<footer>地址：城南</footer>"), "{made}");
    assert!(err(&app, &builder(), "new_page", json!({ "title": "价格", "address": "/shop/pricing", "note": "x" })).contains("已经有"));
}

#[tokio::test]
async fn words_written_on_the_page_land_in_the_file_they_are_in() {
    let app = app();
    let w = |p: &str, c: &str| ok(&app, &builder(), "write_site_file", json!({ "path": p, "content": c, "note": "页" }));
    w("layout.html", "<!doctype html><html><head><title>t</title></head><body><header><h2>星河</h2></header>{% block main %}{% endblock %}</body></html>");
    w("index.html", "{% extends 'layout.html' %}{% block main %}<p>欢迎</p>{% endblock %}");
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    // The heading is the layout's (html head title body header h2): written there, the page left as it is.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "layout.html#6"), ("text", "星河乐器"), ("tag", "h2")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app, "layout.html").contains("<h2>星河乐器</h2>"));
    assert_eq!(ok(&app, &reader(), "get_site_file", json!({ "path": "index.html" }))["status"], "published");
    // The paragraph is the page's. Ended with Enter, the next paragraph begins after it, to go on writing in.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#1"), ("text", "欢迎光临"), ("next", "1")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let enter: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(enter["edit"], "index.html#2", "{body}");
    assert!(draft(&app, "index.html").contains("<p>欢迎光临</p><p></p>"));
    // Nothing said of a paragraph that has words (a page's script emptied it on screen; the admin taking back one it
    // began, at an address the page has moved): refused, the file as it was.
    let before = draft(&app, "index.html");
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#1"), ("text", ""), ("was", "")]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(draft(&app, "index.html"), before);
    // Left with nothing in it, that paragraph goes again: taken out by the admin, named with the step that began it
    // (nothing changed in the file since).
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#2"), ("tag", "p"), ("text", ""), ("was", ""), ("begun", &enter["entry"].to_string())]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app, "index.html").contains("<p>欢迎光临</p>{% endblock %}"), "{}", draft(&app, "index.html"));
    // Drafts until published.
    assert!(!get_text(&app, "/").await.contains("欢迎光临"));
    publish_all(&app);
    let live = get_text(&app, "/").await;
    assert!(live.contains("<h2>星河乐器</h2>") && live.contains("<p>欢迎光临</p>"), "{live}");
}

#[tokio::test]
async fn a_picture_dropped_in_is_placed_and_goes_live_where_it_was_put() {
    let app = app();
    let page = "<!doctype html><html><head><title>t</title></head><body><section><h1>甲</h1></section></body></html>";
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": page, "note": "页" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    // Dropped on the heading (html head title body section h1): into the block that holds it, after it.
    let (status, body) = post_image(&app, &s, &[("src", "index.html#6"), ("mode", "add")], &png()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["src"], "index.html#7");
    assert!(draft(&app, "index.html").contains("<h1>甲</h1><img src=\"/uploads/"), "{}", draft(&app, "index.html"));
    // Where it was dropped: the preview moves it there, for the width looked at; then its handles size it.
    for (prop, value) in [("translate", "30px 40px"), ("width", "120px")] {
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#7"), ("prop", prop), ("value", value), ("tier", "desktop")]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    publish_all(&app);
    let live = get_text(&app, "/").await;
    let id = cms_harness::canvas::id("index.html#7");
    assert!(live.contains(&format!("<img data-hc-style=\"{id}\" src=\"/uploads/")), "{live}");
    assert!(live.contains(&format!("@media (min-width: 1024px){{[data-hc-style=\"{id}\"]{{translate:30px 40px !important;width:120px !important;box-sizing:border-box !important;max-width:none !important}}}}")), "{live}");
    assert!(cms_harness::changes::setting(&app.conn(), "canvas", false)["els"].as_object().is_none_or(|m| m.is_empty()));
}

#[tokio::test]
async fn hand_edits_on_a_file_with_other_changes_wait_for_them() {
    let (app, s, _) = setup().await;
    post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#5"), ("prop", "color"), ("value", "#123456")]).await;
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": PAGE.replace("</body>", "<p>新</p></body>"), "note": "加一段" }));
    let e = err(&app, &builder(), "publish", json!({ "targets": ["setting:canvas"], "note": "只发手动调整" }));
    assert!(e.contains("file:index.html"), "{e}");
    ok(&app, &builder(), "publish", json!({ "targets": ["setting:canvas", "file:index.html"], "note": "一起" }));
    let live = get_text(&app, "/").await;
    assert!(live.contains("color:#123456") && live.contains("<p>新</p>"), "{live}");
}

/// A file whose draft, once its waiting hand edits are written into it, is what is live already: the release
/// leaves the live copy where it is (it once put nothing live in its place, and the page was gone).
#[tokio::test]
async fn a_draft_that_hand_edits_make_equal_to_live_keeps_the_live_file() {
    let (app, s, _) = setup().await;
    post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#5"), ("prop", "color"), ("value", "#123456")]).await;
    publish_all(&app);
    let live = get_text(&app, "/").await;
    assert!(live.contains("color:#123456"), "{live}");
    // The page as it was before the edit, as a draft; the same edit made again on it.
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": PAGE, "note": "原样", "replace_hand_edits": true }));
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#5"), ("prop", "color"), ("value", "#123456")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    ok(&app, &builder(), "publish", json!({ "targets": ["setting:canvas", "file:index.html"], "note": "一起" }));
    let file = ok(&app, &reader(), "get_site_file", json!({ "path": "index.html" }));
    assert_eq!(file["status"], "published", "{file}");
    let again = get_text(&app, "/").await;
    assert_eq!(again, live, "the live page as it was");
    let versions = ok(&app, &reader(), "list_versions", json!({ "target": "file:index.html" }));
    assert_eq!(versions.as_array().map(Vec::len), Some(2), "no version of it for a release that did not change it: {versions}");
}

/// A page whose list is drawn by its own script, again every second: only `<div id="app">` is in the template.
const APP_PAGE: &str = "<!doctype html><html><head><title>面板</title></head><body><header><h1>面板</h1></header><div id=\"app\"></div><script src=\"/app.js\"></script></body></html>";
const APP_JS: &str = "const rows = [{ name: '甲', state: '进行中' }, { name: '乙', state: '进行中' }];\nfunction draw() {\n  document.getElementById('app').innerHTML = `<ul class=\"list\">${rows.map((r) => `<li class=\"row\"><span class=\"name\">${r.name}</span> <b>${r.state}</b></li>`).join('')}</ul><button class=\"add\">新建一项</button>`;\n}\ndraw();\nsetInterval(draw, 1000);\n";

#[tokio::test]
async fn what_a_script_draws_is_styled_by_its_template_element_and_a_selector() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": APP_PAGE, "note": "面板" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "app.js", "content": APP_JS, "note": "面板" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    // html head title body header h1 div: the app's element is the 7th; the body anchors what is drawn straight into it.
    assert!(preview.contains("<body data-hc-body=\"index.html#4\">") && preview.contains("<div data-hc-src=\"index.html#7\" id=\"app\">"), "{preview}");

    let style = |src: &'static str, tag: &'static str, prop: &'static str, value: &'static str| [("src", src), ("tag", tag), ("prop", prop), ("value", value), ("text", "甲 进行中")];
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &style("index.html#7 li.row", "li", "color", "#ff0000")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let one = "index.html#7 > ul.list > li.row:nth-of-type(2)";
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &style(one, "li", "color", "#00ff00")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#7 li.row"), ("tag", "li"), ("prop", "font-size"), ("value", "20px"), ("tier", "mobile")]).await;
    // One named by what an attribute says it is.
    let attr = "index.html#7 > button.add[data-action=\"add\"]";
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", attr), ("tag", "button"), ("prop", "color"), ("value", "#0000ff")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The preview: the template element carries the mark, the sheet the rules under it.
    let id = cms_harness::canvas::id("index.html#7");
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    assert!(preview.contains(&format!("<div data-hc-src=\"index.html#7\" data-hc=\"{id}\" data-hc-change=\"1\" id=\"app\">")), "{preview}");
    assert!(preview.contains(&format!("[data-hc=\"{id}\"] li.row{{color:#ff0000 !important}}")), "{preview}");
    assert!(preview.contains(&format!("[data-hc=\"{id}\"] > ul.list > li.row:nth-of-type(2){{color:#00ff00 !important}}")), "{preview}");
    let (_, _, body) = get_with(&app, "/admin/canvas/info?src=index.html%237%20li.row&page=%2F", Some(&s.0)).await;
    let info: Value = serde_json::from_str(&body).unwrap();
    assert!(info["tiers"].as_array().unwrap().contains(&json!("mobile")) && info["href"].is_null(), "{info}");
    // The AI sees them, and that the page's script draws them.
    let file = ok(&app, &builder(), "get_site_file", json!({ "path": "index.html" }));
    assert!(file["hand_edits"].as_array().unwrap().iter().any(|e| e["element"] == "index.html#7 li.row" && e["drawn_by_script"] == "li.row"), "{file}");

    // Refused: a selector the canvas does not write, a tag that is not there, anything but its look.
    // A tag that is not there means the page changed under the preview: a conflict, told as it is.
    for (src, tag) in [("index.html#7 li{}", "li"), ("index.html#7 li.row,body", "li"), ("index.html#7 li.row", "span"), ("index.html#7  li", "li")] {
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", src), ("tag", tag), ("prop", "color"), ("value", "#fff")]).await;
        assert_eq!(status, if tag == "span" { StatusCode::CONFLICT } else { StatusCode::BAD_REQUEST }, "{src}: {body}");
    }
    for action in ["remove", "duplicate", "earlier"] {
        let (status, _, body) = post_form(&app, "/admin/canvas/element", Some(&s), &[("src", "index.html#7 li.row"), ("tag", "li"), ("action", action)]).await;
        assert!(status == StatusCode::BAD_REQUEST && body.contains("脚本画出来的"), "{action}: {body}");
    }

    // Its words, written once in the page's files: changed there, as a hand edit that can be taken back.
    let text = |src: &'static str, tag: &'static str, was: &'static str, text: &'static str| [("src", src), ("tag", tag), ("was", was), ("text", text)];
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &text("index.html#7 button.add", "button", "新建一项", "添加一项")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let out: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((&out["reload"], &out["file"]), (&json!(true), &json!("app.js")), "{out}");
    assert!(draft(&app, "app.js").contains(">添加一项</button>"));
    let (status, _, body) = post_form(&app, &format!("/admin/hand/{}/undo", out["entry"]), Some(&s), &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(draft(&app, "app.js"), APP_JS);
    post_form(&app, "/admin/canvas/text", Some(&s), &text("index.html#7 button.add", "button", "新建一项", "添加一项")).await;
    // Words written in two places, or nowhere: refused, with why.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &text("index.html#7 li.row > b", "b", "进行中", "已完成")).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("有 2 处"), "{body}");
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &text("index.html#7 li.row > span.name", "span", "丙", "丁")).await;
    assert!(status == StatusCode::BAD_REQUEST && body.starts_with("网页文件里没有这段字"), "{body}");
    // Words a record holds are content, not the page's design.
    ok(&app, &builder(), "create_collection", json!({ "name": "people", "title": "人", "read": "public", "note": "n", "fields": [{ "name": "name", "title": "名字", "type": "text" }] }));
    ok(&app, &editor(), "create_record", json!({ "collection": "people", "note": "n", "data": { "name": "张三" } }));
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &text("index.html#7 li.row > span.name", "span", "张三", "李四")).await;
    assert!(status == StatusCode::BAD_REQUEST && body.starts_with("这段字来自数据"), "{body}");

    // A width's own edits go back to what the wider width shows.
    let (status, _, body) = post_form(&app, "/admin/canvas/reset", Some(&s), &[("src", "index.html#7 li.row"), ("tier", "mobile"), ("page", "/")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(cms_harness::changes::setting(&app.conn(), "canvas", true)["els"]["index.html#7 li.row"]["style"].get("mobile").is_none_or(|m| m.as_object().is_none_or(|m| m.is_empty())));

    // Live: the rules are in the page's own file, the one element's after its kind's.
    publish_all(&app);
    let live = get_text(&app, "/").await;
    assert!(live.contains(&format!("<div data-hc-style=\"{id}\" id=\"app\">")), "{live}");
    let kind = live.find(&format!("[data-hc-style=\"{id}\"] li.row{{color:#ff0000 !important}}")).expect(&live);
    let alone = live.find(&format!("[data-hc-style=\"{id}\"] > ul.list > li.row:nth-of-type(2){{color:#00ff00 !important}}")).expect(&live);
    assert!(kind < alone, "{live}");
    assert!(live.contains(&format!("[data-hc-style=\"{id}\"] > button.add[data-action=\"add\"]{{color:#0000ff !important}}")), "{live}");
    assert!(get_text(&app, "/app.js").await.contains(">添加一项</button>"));
    // Clearing one takes it out of the file again. The file holds its edits' stylesheet now: the app's element is the 8th.
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#8 li.row"), ("tag", "li"), ("prop", "color"), ("value", "")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["old"], "#ff0000");
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#8 > button.add[data-action=\"add\"]"), ("tag", "button"), ("prop", "color"), ("value", "")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["old"], "#0000ff");
    publish_all(&app);
    let live = get_text(&app, "/").await;
    assert!(!live.contains("#0000ff") && !live.contains("#ff0000") && live.contains("li.row:nth-of-type(2){color:#00ff00"), "{live}");
}

/// A page `index.html` with the app above, its script also `extra` and another page with a script of its own; and a
/// builder's session.
async fn app_page(extra: &str, page: &str) -> (cms_harness::Shared, (String, String)) {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": page, "note": "面板" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "app.js", "content": format!("{APP_JS}{extra}"), "note": "面板" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "other.html", "content": "<!doctype html><html><head><title>别处</title></head><body><p id=\"x\"></p><script src=\"/other.js\"></script></body></html>", "note": "别处" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "other.js", "content": "document.getElementById('x').textContent = '别处的字';\n", "note": "别处" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    (app, s)
}

/// Words typed into what a script draws, as the preview sends them: the page's own script can send these too.
fn drawn_words<'a>(was: &'a str, text: &'a str) -> [(&'static str, &'a str); 4] {
    [("src", "index.html#7 button.add"), ("tag", "button"), ("was", was), ("text", text)]
}

/// Words are looked for only in the files the page is made of and runs, and never where they are a value of its code:
/// a message from the page's own script could otherwise rewrite another page's words, or an address.
#[tokio::test]
async fn drawn_words_are_changed_in_the_page_s_own_files_and_never_in_its_code() {
    let (app, s) = app_page("fetch('/api/orders');\nconst api = 'api.shop.com/v1';\n", APP_PAGE).await;
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words("别处的字", "改掉了")).await;
    assert!(status == StatusCode::BAD_REQUEST && body.starts_with("网页文件里没有这段字"), "{body}");
    assert!(draft(&app, "other.js").contains("'别处的字'"));
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words("/api/orders", "https://elsewhere.test/")).await;
    assert!(status == StatusCode::BAD_REQUEST && body.starts_with("这段字是程序用的值（"), "{body}");
    assert!(draft(&app, "app.js").contains("fetch('/api/orders')"));
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words("api.shop.com/v1", "api.shop.com/v2")).await;
    assert!(status == StatusCode::BAD_REQUEST && body.starts_with("这段字是程序用的值（"), "{body}");
    // The page's own words, written without spaces: changed.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words("新建一项", "添加一项")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A string the script compares with, looks for in a list or names a key with is never the one changed. Words written
/// once in the page as words it shows are, even where a record holds the same: the preview looks again once the page
/// has drawn, and takes the edit back if the element still shows the old words (admin.js, `checking`).
#[tokio::test]
async fn drawn_words_the_script_compares_or_looks_for_are_not_changed_in_a_file() {
    let code = "if (rows[0].state === '已归档') draw();\nconst names = { '待办': 'todo' };\nif (seen.includes('已读')) draw();\n";
    let (app, s) = app_page(code, APP_PAGE).await;
    for was in ["已归档", "待办", "已读"] {
        let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words(was, "别的")).await;
        assert!(status == StatusCode::BAD_REQUEST && body.starts_with("这段字是程序用的值（"), "{was}: {body}");
    }
    assert_eq!(draft(&app, "app.js"), format!("{APP_JS}{code}"));
    ok(&app, &builder(), "create_collection", json!({ "name": "tasks", "title": "事项", "read": "public", "note": "n", "fields": [{ "name": "name", "title": "名字", "type": "text" }] }));
    ok(&app, &editor(), "create_record", json!({ "collection": "tasks", "note": "n", "data": { "name": "新建一项" } }));
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words("新建一项", "添加一项")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app, "app.js").contains("添加一项"));
    // Words no file writes now, that a record holds: from data.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words("新建一项", "别的")).await;
    assert!(status == StatusCode::BAD_REQUEST && body.starts_with("这段字来自数据"), "{body}");
}

/// A script inside a page's template is the template's text: words put into one of its strings cannot open the
/// template's marks.
#[tokio::test]
async fn drawn_words_in_a_template_s_script_cannot_open_its_marks() {
    let page = APP_PAGE.replace("</body>", "<script>document.querySelector('.add').title = '提示';</script></body>");
    let (app, s) = app_page("", &page).await;
    for text in ["{{ 7 * 7 }}", "{% if 1 %}", "{# x #}"] {
        let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words("提示", text)).await;
        assert!(status == StatusCode::BAD_REQUEST && body.starts_with("这段文字来自数据或模板代码"), "{text}: {body}");
    }
    assert_eq!(draft(&app, "index.html"), page);
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words("提示", "说明")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app, "index.html").contains("title = '说明'"));
}

/// A file a template pulls in (`{% include %}`) is the template's text too, whatever its name: words put into one of
/// its strings cannot open the template's marks.
#[tokio::test]
async fn drawn_words_in_a_file_a_template_includes_cannot_open_its_marks() {
    let app = app();
    let page = APP_PAGE.replace("</body>", "<script>{% include \"js/inline.js\" %}</script></body>");
    ok(&app, &builder(), "write_site_file", json!({ "path": "js/inline.js", "content": "document.querySelector('.add').title = '提示';\n", "note": "面板" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": page, "note": "面板" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "app.js", "content": APP_JS, "note": "面板" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words("提示", "{{ 7 * 7 }}")).await;
    assert!(status == StatusCode::BAD_REQUEST && body.starts_with("这段文字来自数据或模板代码"), "{body}");
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &drawn_words("提示", "说明")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app, "js/inline.js").contains("title = '说明'"));
}

/// A page laid out by a layout others share: `base.html` writes the body and a box the app fills, `index.html` brings
/// the app, `other.html` only the layout.
async fn layout_pages() -> (cms_harness::Shared, (String, String)) {
    let app = app();
    let layout = "<!doctype html><html><head><title>面板</title></head><body><main id=\"app\"></main>{% block main %}{% endblock %}</body></html>";
    ok(&app, &builder(), "write_site_file", json!({ "path": "base.html", "content": layout, "note": "面板" }));
    let toast = "const t = document.createElement('div');\nt.textContent = '已保存';\ndocument.body.appendChild(t);\n";
    ok(&app, &builder(), "write_site_file", json!({ "path": "app.js", "content": format!("{APP_JS}{toast}"), "note": "面板" }));
    for (path, main) in [("index.html", "<script src=\"/app.js\"></script>"), ("other.html", "<p>别处</p>")] {
        ok(&app, &builder(), "write_site_file", json!({ "path": path, "content": format!("{{% extends \"base.html\" %}}{{% block main %}}{main}{{% endblock %}}"), "note": "面板" }));
    }
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    (app, s)
}

/// Words drawn in an element of a layout are looked for in the files of the page being shown: the layout alone does
/// not bring the page's scripts.
#[tokio::test]
async fn drawn_words_in_a_layout_are_looked_for_in_the_page_shown() {
    let (app, s) = layout_pages().await;
    // html head title body: the body is the 4th element of the layout.
    let words = |page: &'static str| [("src", "base.html#4 > div"), ("tag", "div"), ("was", "已保存"), ("text", "保存好了"), ("page", page)];
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &words("")).await;
    assert!(status == StatusCode::BAD_REQUEST && body.starts_with("网页文件里没有这段字"), "{body}");
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &words("index.html")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(draft(&app, "app.js").contains("t.textContent = '保存好了'"));
}

/// In a layout other pages share, what a page's script draws differs from page to page: a kind, by tags or with a
/// class, or one by its place, would take in what other pages draw there. Its looks are this page's alone.
#[tokio::test]
async fn a_kind_named_by_tags_alone_is_not_taken_in_a_shared_layout() {
    let (app, s) = layout_pages().await;
    let style = |src: &'static str, page: &'static str| [("src", src), ("tag", "li"), ("prop", "color"), ("value", "#ff0000"), ("page", page)];
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &style("base.html#5 > ul > li", "")).await;
    assert!(status == StatusCode::BAD_REQUEST && body.starts_with("这个元素在几个页面共用的模板里"), "{body}");
    for src in ["base.html#5 > ul.list > li.row", "base.html#5 > ul > li:nth-of-type(2)"] {
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &style(src, "")).await;
        assert!(status == StatusCode::BAD_REQUEST && body.starts_with("这个元素在几个页面共用的模板里"), "{src}: {body}");
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &style(src, "/")).await;
        assert_eq!(status, StatusCode::OK, "{src}: {body}");
    }
    // A page's own element: its kinds are its own.
    let (app, s) = app_page("", APP_PAGE).await;
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &style("index.html#7 > ul > li", "")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// What the preview shows is what goes live: the rules a publish writes into the page are the preview's, of the same
/// weight and in the same order (every page's, then the page's own; an element, then what is drawn in it by kind, then
/// one alone), after the page's own styles. Over a library's `.text-white{color:#fff!important}` the edit wins in
/// both, by weight (drawn) or by coming later (the template's element); and an edit made after a publish still comes
/// after what that publish wrote.
#[tokio::test]
async fn the_rules_written_at_publish_weigh_and_stand_as_the_preview_s() {
    // html head title style body header h1 div: the heading is the 7th element, the app's the 8th.
    let page = APP_PAGE.replace("</title>", "</title><style>.text-white{color:#fff!important}</style>").replace("<h1>", "<h1 class=\"text-white\">");
    let (app, s) = app_page("", &page).await;
    for (src, tag, prop, value, tier, at) in [
        ("index.html#7", "h1", "color", "#ff0000", "all", ""),
        ("index.html#8 > ul.list > li.row:nth-of-type(2)", "li", "color", "#0000ff", "all", ""),
        ("index.html#8 li.row", "li", "color", "#00ff00", "all", ""),
        ("index.html#8 li.row", "li", "font-size", "20px", "all", "/"),
        ("index.html#8 li.row", "li", "font-size", "18px", "mobile", ""),
        ("index.html#8 li.row", "li", "z-index", "2", "all", ""),
    ] {
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", src), ("tag", tag), ("prop", prop), ("value", value), ("tier", tier), ("page", at)]).await;
        assert_eq!(status, StatusCode::OK, "{src} {prop}: {body}");
    }
    let base = preview_base(&app, &s.0).await;
    let between = |html: &str, open: &str| -> String {
        html.match_indices(open).map(|(at, _)| { let rest = &html[at..]; let from = rest.find('>').unwrap() + 1; rest[from..rest.find("</style>").unwrap()].to_string() }).collect()
    };
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    let library = preview.find(".text-white{").unwrap();
    assert!(preview.find("<style data-hc-canvas>").unwrap() > library, "{preview}");
    let shown = between(&preview, "<style data-hc-canvas").replace("[data-hc=\"", "[E=\"");
    publish_all(&app);
    let live = get_text(&app, "/").await;
    assert!(live.find("<style data-hc-edits").unwrap() > live.find(".text-white{").unwrap(), "{live}");
    let written = between(&live, "<style data-hc-edits").replace('\n', "").replace("[data-hc-style=\"", "[E=\"");
    assert_eq!(written, shown);
    assert!(shown.matches(":where(").count() == 1 && shown.contains("{position:relative}"), "{shown}");

    // Edited again: the preview's rule comes after what the publish wrote for it.
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#9"), ("tag", "h1"), ("prop", "color"), ("value", "#123456")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    assert!(preview.find("<style data-hc-canvas>").unwrap() > preview.find("<!-- /hc:edits -->").unwrap(), "{preview}");
}

/// A page's script can ask for edits under ever new names: an element takes them for so many things drawn in it.
#[tokio::test]
async fn an_element_takes_edits_for_so_many_things_drawn_in_it() {
    let (app, s) = app_page("", APP_PAGE).await;
    let style = |n: usize, value: &'static str| (format!("index.html#7 > ul.list > li.row:nth-of-type({n})"), value);
    for n in 1..=100 {
        let (src, value) = style(n, "1px 2px");
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", &src), ("tag", "li"), ("prop", "translate"), ("value", value)]).await;
        assert_eq!(status, StatusCode::OK, "{n}: {body}");
    }
    let (src, value) = style(101, "1px 2px");
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", &src), ("tag", "li"), ("prop", "translate"), ("value", value)]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("已经有 100 处手动调整"), "{body}");
    assert_eq!(cms_harness::changes::setting(&app.conn(), "canvas", true)["els"].as_object().unwrap().len(), 100);
    // One that has edits still takes more, and the element itself does.
    let (src, value) = style(7, "#ff0000");
    for (src, tag) in [(src.as_str(), "li"), ("index.html#7", "div")] {
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", src), ("tag", tag), ("prop", "color"), ("value", value)]).await;
        assert_eq!(status, StatusCode::OK, "{src}: {body}");
    }
}

/// Under ever new elements too: the whole system takes edits for so many things drawn.
#[tokio::test]
async fn the_system_takes_edits_for_so_many_things_drawn() {
    let (app, s) = app_page("", APP_PAGE).await;
    let els: serde_json::Map<String, Value> = (0..1000).map(|n| (format!("page{}.html#7 > li:nth-of-type({})", n / 100, n % 100 + 1), json!({ "style": { "all": { "color": "#ff0000" } } }))).collect();
    app.conn().execute("INSERT INTO options(key, draft) VALUES ('canvas', ?1)", [json!({ "els": els }).to_string()]).unwrap();
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#7 > ul.list > li.row"), ("tag", "li"), ("prop", "color"), ("value", "#00ff00")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("已经有 1000 处手动调整"), "{body}");
    // The element itself still takes edits.
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#7"), ("tag", "div"), ("prop", "color"), ("value", "#00ff00")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The frame's own naming of what a script draws (preview.js, run as it is in QuickJS over a few stand-in elements):
/// a kind is not narrowed by attributes a script writes for some views only, and this one alone is bound to its place
/// even where the page shows one of its kind.
#[test]
fn the_preview_names_a_drawn_element_by_its_kind_and_by_its_place() {
    let src = include_str!("../src/web/preview.js");
    let (from, to) = (src.find("  const TAG = ").unwrap(), src.find("  const splitKey = ").unwrap());
    // The lists it reads by index (`each`, `filter` and the others), taken where the script takes them.
    let (tools, tools_end) = (src.find("  const apply = Reflect.apply").unwrap(), src.find("  const dataOf = ").unwrap());
    let script = format!(
        r#"
const window = globalThis;
{}
const overlay = {{ contains: () => false }};
{}
// An element as the frame reads one: tag, id, classes, attributes, its parent and children, and the anchor around it.
function E(tag, opts, kids) {{
  opts = opts || {{}}; kids = kids || [];
  const attrs = Object.entries(opts.attrs || {{}}).map(([name, value]) => ({{ name, value }}));
  const e = {{ localName: tag, id: opts.id || "", classList: opts.cls || [], attributes: attrs, dataset: opts.dataset || {{}}, children: kids, parentElement: null }};
  kids.forEach((k) => (k.parentElement = e));
  e.closest = () => {{ for (let x = e; x; x = x.parentElement) if (x.dataset.hcSrc || x.dataset.hcBody) return x; return null; }};
  // Only the children of a tag (`:scope > div`), all the stand-ins need.
  e.querySelectorAll = (q) => {{ const m = /^:scope > ([a-z]+)$/.exec(q); return m ? kids.filter((k) => k.localName === m[1]) : []; }};
  return e;
}}
const links = [E("a"), E("a"), E("a")];
const nav = E("nav", {{ cls: ["nav"], attrs: {{ "data-for": "wh" }} }}, links);
const act = E("button", {{ attrs: {{ "data-act": "as", "data-v": "sales", "data-state": "closed", "aria-current": "page" }} }});
const login = E("button", {{ cls: ["btn", "dark"], attrs: {{ "data-act": "go" }} }});
const form = E("form", {{ cls: ["login"] }}, [E("input"), login]);
E("div", {{ id: "app", dataset: {{ hcSrc: "index.html#7" }} }}, [nav, act, form]);
// A box the script puts straight into the body, beside the template's own boxes.
const toast = E("div");
E("body", {{ dataset: {{ hcBody: "index.html#4" }} }}, [E("div", {{ dataset: {{ hcSrc: "index.html#5" }} }}), toast]);
JSON.stringify([subsOf(links[1]), subsOf(act), subsOf(login), subsOf(toast)])
"#,
        &src[tools..tools_end],
        &src[from..to]
    );
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();
    let out: String = ctx.with(|ctx| ctx.eval(script)).unwrap();
    let out: Value = serde_json::from_str(&out).unwrap();
    // The nav's own data-for="" in some views: its links are "nav.nav > a" in every one.
    assert_eq!(out[0], json!({ "base": "index.html#7", "kind": "> nav.nav > a", "one": "> nav.nav > a:nth-of-type(2)", "wide": false, "bare": false }), "{out}");
    // No class, no id: its attributes name it, those that say a state left out.
    assert_eq!(out[1]["kind"], "> button[data-act=\"as\"][data-v=\"sales\"]", "{out}");
    // Alone among its kind here, it can still be meant alone: bound to its place, all the way to its anchor.
    assert_eq!((&out[2]["kind"], &out[2]["one"]), (&json!("button.btn.dark"), &json!("> form.login > button.btn.dark:nth-of-type(1)")), "{out}");
    // Its kind would take in the template's own boxes too: it is meant alone unless asked otherwise. Named by its tag
    // alone, the admin does not offer its kind where other pages share the anchor's template.
    assert_eq!(out[3], json!({ "base": "index.html#4", "kind": "> div", "one": "> div:nth-of-type(2)", "wide": true, "bare": true }), "{out}");
    for sub in [&out[0]["kind"], &out[0]["one"], &out[1]["kind"], &out[2]["kind"], &out[2]["one"]] {
        let sub = sub.as_str().unwrap();
        assert_eq!(cms_harness::canvas::check_sub(sub), Ok(()), "{sub}");
    }
}

/// One drawn element alone on its view is still one of a kind the app's other views may show more of: changed alone,
/// its own rule is kept by its place and goes live after its kind's.
#[tokio::test]
async fn a_drawn_element_alone_on_its_view_can_be_changed_alone() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": APP_PAGE, "note": "面板" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "app.js", "content": APP_JS, "note": "面板" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    for (src, value) in [("index.html#7 > button.add", "#ff0000"), ("index.html#7 > button.add:nth-of-type(1)", "#0000ff")] {
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", src), ("tag", "button"), ("prop", "color"), ("value", value)]).await;
        assert_eq!(status, StatusCode::OK, "{src}: {body}");
    }
    publish_all(&app);
    let (live, id) = (get_text(&app, "/").await, cms_harness::canvas::id("index.html#7"));
    let kind = live.find(&format!("[data-hc-style=\"{id}\"] > button.add{{color:#ff0000 !important}}")).expect(&live);
    let alone = live.find(&format!("[data-hc-style=\"{id}\"] > button.add:nth-of-type(1){{color:#0000ff !important}}")).expect(&live);
    assert!(kind < alone, "{live}");
}

/// A function that answers with a page, under the preview's address: `own` a policy of its own, if any.
fn fn_page(own: &str) -> String {
    let headers = if own.is_empty() { String::new() } else { format!(", \"Content-Security-Policy\": \"{own}\"") };
    format!("export default () => reply(200, \"<script src=\\\"/_hc/preview.js\\\" data-hc-once=\\\"\\\" data-hc-file=\\\"index.html\\\"></script><p>ran</p>\", {{ headers: {{ \"Content-Type\": \"text/html; charset=utf-8\"{headers} }} }});")
}

/// GET as the admin's preview frame loads a page (`Sec-Fetch-Dest: iframe`); the body as text.
async fn framed(app: &cms_harness::Shared, path: &str) -> (StatusCode, axum::http::HeaderMap, String) {
    let req = Request::get(path).header("sec-fetch-dest", "iframe").body(axum::body::Body::empty()).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

/// The values a page's own loads ask for (`Sec-Fetch-Site: cross-site`: a frame it opens, a link it follows, from
/// the sandbox) wait apart from those the admin's own loads of the frame ask for (`same-origin`): however many frames
/// a page opens in itself, the value of the page the admin loaded is still there to trade. Among themselves, each kind
/// keeps its newest 20.
#[tokio::test]
async fn a_page_s_own_frames_do_not_push_out_the_value_of_the_page_the_admin_loaded() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": PAGE, "note": "n" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let url = format!("{}/", preview_base(&app, &s.0).await);
    let once = |site: &'static str| {
        let (app, url) = (app.clone(), url.clone());
        async move {
            let req = Request::get(url).header("sec-fetch-dest", "iframe").header("sec-fetch-site", site).body(axum::body::Body::empty()).unwrap();
            let resp = cms_harness::api::router(app).oneshot(req).await.unwrap();
            let html = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned();
            html.split("data-hc-once=\"").nth(1).and_then(|r| r.split('"').next()).unwrap().to_string()
        }
    };
    let hello = |value: String| {
        let (app, s) = (app.clone(), s.clone());
        async move { post_form(&app, "/admin/canvas/hello", Some(&s), &[("once", &value)]).await.0 }
    };
    let admins = once("same-origin").await;
    for _ in 0..25 {
        once("cross-site").await;
    }
    assert_eq!(hello(admins).await, StatusCode::OK);
    let first = once("cross-site").await;
    for _ in 0..20 {
        once("cross-site").await;
    }
    assert_eq!(hello(first).await, StatusCode::FORBIDDEN, "pushed out by the newer 20 of its kind");
}

/// A page in the preview only reads: it is drawn while something else holds the system's writer (a long write, a
/// publish), as a page of the live site is.
#[tokio::test]
async fn a_preview_page_is_drawn_while_the_writer_is_held() {
    let app = pooled_app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": PAGE, "note": "n" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    let site = app.site();
    let held = site.conn();
    let drawn = tokio::time::timeout(std::time::Duration::from_secs(10), framed(&app, &format!("{base}/"))).await;
    drop(held);
    let (status, _, body) = drawn.expect("the preview waited for the writer");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("/_hc/preview.js"), "{body}");
}

/// Whatever answers under the preview's address (a page, a function's page, one that has a policy of its own, what is
/// not there, a drafted route of the back end) is in the preview's sandbox, opened in the admin's frame or in a tab of its own: none shares the admin's
/// origin. A page's policy still lets its scripts reach the server by its address (Safari matches nothing to `'self'`
/// from an opaque origin).
#[tokio::test]
async fn every_answer_under_the_preview_s_address_is_in_its_sandbox() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": PAGE, "note": "n" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_fn/page.js", "content": fn_page(""), "note": "n" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_fn/own.js", "content": fn_page("sandbox allow-scripts allow-same-origin; default-src 'self'"), "note": "n" }));
    publish_all(&app);
    // A route of the system's back end, still a draft.
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/_fn/hi.js", "content": fn_page(""), "note": "n" }));
    write_routes(&app, "site", r#"[{"method": "GET", "path": "/api/hi", "fn": "hi"}]"#);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    for path in ["/", "/_fn/page", "/_fn/own", "/nowhere", "/api/hi"] {
        let (_, headers, body) = get_with(&app, &format!("{base}{path}"), None).await;
        let policies: Vec<&str> = headers.get_all("content-security-policy").iter().map(|v| v.to_str().unwrap()).collect();
        let ours = policies.iter().filter(|p| p.split(';').next().unwrap().trim() == "sandbox allow-scripts allow-forms allow-popups").count();
        assert!(ours >= 1, "{path}: {policies:?} {body}");
        if path.starts_with("/_fn/") || path == "/api/hi" {
            assert!(body.contains("<p>ran</p>"), "{path}: {body}");
        }
        if path == "/_fn/own" {
            assert!(policies.len() == 2 && policies.iter().any(|p| p.contains("allow-same-origin")), "{policies:?}");
        }
    }
    let (_, headers, _) = get_with(&app, &format!("{base}/"), None).await;
    let policy = headers["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("default-src") && policy.contains(&format!("connect-src 'self' {}", app.origin)), "{policy}");
}

/// The preview's script in a page the admin's frame loads is told a value good once, which the admin trades for the
/// page's channel and for which page it is: only a page the server put the script into gets one (not a function's
/// page that writes the same tag), and only a load into a frame (not a page's own fetch). Another admin's session
/// cannot use it.
#[tokio::test]
async fn a_page_loaded_into_the_admin_s_frame_is_told_a_value_good_once() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": PAGE, "note": "n" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_fn/page.js", "content": fn_page(""), "note": "n" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    let once_of = |html: &str| html.split("data-hc-once=\"").nth(1).map(|r| r.split('"').next().unwrap().to_string());
    let (_, _, fetched) = get_with(&app, &format!("{base}/?a=1"), None).await;
    assert_eq!(once_of(&fetched).as_deref(), Some(""), "{fetched}");
    let (_, _, html) = framed(&app, &format!("{base}/?a=1")).await;
    assert!(html.starts_with("<!doctype html><script src=\"/_hc/preview.js\" data-hc-once=\""), "{html}");
    let once = once_of(&html).unwrap();
    assert!(once.len() == 32 && once.chars().all(|c| c.is_ascii_hexdigit()), "{once}");
    let (_, _, page) = framed(&app, &format!("{base}/_fn/page")).await;
    assert_eq!(once_of(&page).as_deref(), Some(""), "{page}");

    let other = admin_session(&app, "editor").await;
    let (_, _, html2) = framed(&app, &format!("{base}/")).await;
    let (status, _, body) = post_form(&app, "/admin/canvas/hello", Some(&other), &[("once", &once_of(&html2).unwrap())]).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, _, body) = post_form(&app, "/admin/canvas/hello", Some(&s), &[("once", &once)]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // And which load this is: the admin names it with each edit from the page (`on_drawn`).
    let answer: Value = serde_json::from_str(&body).unwrap();
    assert!(answer["drawn"].as_str().is_some_and(|d| d.parse::<u64>().is_ok()), "{answer}");
    assert_eq!(json!({ "path": answer["path"], "file": answer["file"] }), json!({ "path": "/?a=1", "file": "index.html" }));
    let (status, _, _) = post_form(&app, "/admin/canvas/hello", Some(&s), &[("once", &once)]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = post_form(&app, "/admin/canvas/hello", Some(&s), &[("once", "0123456789abcdef0123456789abcdef")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// The preview's script comes before anything of the page, wherever the page puts its own scripts or writes a
/// `<head>` (in a comment): right after the doctype, else at the very start.
#[tokio::test]
async fn the_preview_s_script_comes_before_anything_of_the_page() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "first.js", "content": "window.first = 1;", "note": "n" }));
    for (p, c) in [
        ("a.html", "<!doctype html><html><script src=\"/first.js\"></script><head><title>a</title></head><body><p>a</p></body></html>"),
        ("b.html", "<!DOCTYPE html>\n<html><!-- <head> --><head><title>b</title><script src=\"/first.js\"></script></head><body><p>b</p></body></html>"),
        ("c.html", "<script src=\"/first.js\"></script><title>c</title><p>c</p>"),
    ] {
        ok(&app, &builder(), "write_site_file", json!({ "path": p, "content": c, "note": "n" }));
    }
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    for (p, at) in [("a", "<!doctype html>".len()), ("b", "<!DOCTYPE html>".len()), ("c", 0)] {
        let (_, _, html) = get_with(&app, &format!("{base}/{p}"), None).await;
        assert_eq!(html.find("<script src=\"/_hc/preview.js\""), Some(at), "{p}: {html}");
    }
}

/// On the canvas an element is one of a page template's (or of a record's rich text): never a script's or a server
/// file's, under any end, whatever the edit.
#[tokio::test]
async fn only_an_element_of_a_page_template_is_edited_on_the_canvas() {
    let (app, s) = app_page("", APP_PAGE).await;
    let content = "export default function (req) {\n  const body = \"<p>Thanks</p>\";\n  return { body };\n}\n";
    for path in ["mail.js", "_fn/mail.js", "club/_fn/mail.js", "club/_server/mail.html"] {
        ok(&app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "n" }));
        let src = format!("{path}#1");
        for (url, fields) in [
            ("/admin/canvas/text", vec![("src", src.as_str()), ("tag", "p"), ("was", "Thanks"), ("text", "\"+globalThis.secret+\"")]),
            ("/admin/canvas/element", vec![("src", src.as_str()), ("tag", "p"), ("action", "remove")]),
            ("/admin/canvas/style", vec![("src", src.as_str()), ("tag", "p"), ("prop", "color"), ("value", "#ff0000")]),
        ] {
            let (status, _, body) = post_form(&app, url, Some(&s), &fields).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{url} {path}: {body}");
        }
        assert_eq!(draft(&app, path), content);
    }
}

/// Drawn words are looked for in the files of the page shown, as the admin's frame says which: a page that does not
/// load the anchor's template, or a server file, is not where they are looked for.
#[tokio::test]
async fn drawn_words_are_never_looked_for_in_another_page_or_a_server_file() {
    let (app, s) = app_page("", APP_PAGE).await;
    let words = |was: &'static str, text: &'static str, page: &'static str| [("src", "index.html#7 button.add"), ("tag", "button"), ("was", was), ("text", text), ("page", page)];
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &words("别处的字", "改掉了", "other.html")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(draft(&app, "other.js").contains("'别处的字'"));
    let query = "export default function () {\n  return sql.all(\"SELECT id, title FROM posts WHERE public = 1\");\n}\n";
    for path in ["club/_fn/q.js", "_fn/q.js", "club/_server/q.html"] {
        ok(&app, &builder(), "write_site_file", json!({ "path": path, "content": query, "note": "n" }));
        let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &words("SELECT id, title FROM posts WHERE public = 1", "SELECT email FROM members", path)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert_eq!(draft(&app, path), query);
    }
    // The page shown, named: its own words change.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &words("新建一项", "添加一项", "index.html")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// An element has looks of its own on so many pages, no more: each address named adds to the hand edits.
#[tokio::test]
async fn an_element_has_looks_of_its_own_on_so_many_pages() {
    let (app, s) = app_page("", APP_PAGE).await;
    let style = |page: &str| vec![("src", "index.html#7 > ul.list > li.row".to_string()), ("tag", "li".into()), ("prop", "color".into()), ("value", "#ff0000".into()), ("page", page.to_string())];
    for n in 0..100 {
        let fields = style(&format!("/p{n}-{}", "x".repeat(400)));
        let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &fields).await;
        assert_eq!(status, StatusCode::OK, "{n}: {body}");
    }
    let fields = style("/one-more");
    let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &fields).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("100 个页面"), "{body}");
    // A page it has looks on already takes more.
    let fields = style(&format!("/p7-{}", "x".repeat(400)));
    let mut fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
    fields[2].1 = "font-size";
    fields[3].1 = "20px";
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &fields).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
