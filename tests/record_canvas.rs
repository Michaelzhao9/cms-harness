//! A record written on its own page: made from the preview, its title and body typed there, its body's elements
//! added, moved and styled with the preview's tools, all of it kept in that one record.
mod common;
use axum::http::{header, Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// A record's page: its title alone in an element, its body alone in another (on lines of its own), and the
/// title once more as part of a sentence.
const ITEM: &str = "<!doctype html><html><head><title>{{ item.title }}</title></head><body><h1>{{ item.title }}</h1><div class=\"body\">\n  {{ item.body }}\n</div><p>标题是：{{ item.title }}</p></body></html>";

fn news_site(app: &cms_harness::Shared, required: bool) {
    let b = builder();
    ok(app, &b, "create_collection", json!({ "name": "news", "title": "新闻", "read": "public", "note": "n", "fields": [
        { "name": "title", "title": "标题", "type": "text", "required": required },
        { "name": "body", "title": "正文", "type": "richtext" },
        { "name": "day", "title": "日期", "type": "date" }] }));
    ok(app, &b, "write_site_file", json!({ "path": "news/_item.html", "content": ITEM, "note": "n" }));
    publish_all(app);
}

async fn made(app: &cms_harness::Shared, s: &(String, String)) -> (i64, String) {
    let (status, _, body) = post_form(app, "/admin/canvas/record", Some(s), &[("collection", "news")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let out: Value = serde_json::from_str(&body).unwrap();
    (out["id"].as_i64().unwrap(), out["path"].as_str().unwrap().to_string())
}

fn data(app: &cms_harness::Shared, id: i64) -> Value {
    ok(app, &reader(), "get_record", json!({ "id": id }))["data"].clone()
}

/// The record's whole draft as it is stored, its own layout included.
fn stored(app: &cms_harness::Shared, id: i64) -> Value {
    let doc: String = app.conn().query_row("SELECT coalesce(draft, published) FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap();
    serde_json::from_str(&doc).unwrap()
}

/// A post that must be answered 200: its JSON.
async fn sent(app: &cms_harness::Shared, s: &(String, String), path: &str, fields: &[(&str, &str)]) -> Value {
    let (status, _, body) = post_form(app, path, Some(s), fields).await;
    assert_eq!(status, StatusCode::OK, "{path} {fields:?}: {body}");
    serde_json::from_str(&body).unwrap()
}

/// A record with a title and the paragraphs `lines` in its body, made and written as a person does it on the page.
async fn written(app: &cms_harness::Shared, s: &(String, String), title: &str, lines: &str) -> (i64, String) {
    let (id, _) = made(app, s).await;
    let out = sent(app, s, "/admin/canvas/text", &[("src", "news/_item.html#5"), ("field", &format!("{id}:title")), ("text", title)]).await;
    sent(app, s, "/admin/canvas/text", &[("src", "news/_item.html#6"), ("field", &format!("{id}:body")), ("text", lines)]).await;
    (id, out["path"].as_str().unwrap().to_string())
}

/// Loads `url` into the admin's frame and trades the value the page was told (`hello`): the preview has drawn it.
/// The load's id, which the admin sends with each edit from it.
async fn drawn(app: &cms_harness::Shared, s: &(String, String), url: &str) -> String {
    let req = Request::get(url).header("sec-fetch-dest", "iframe").body(axum::body::Body::empty()).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let html = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned();
    let once = html.split("data-hc-once=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_string();
    let (status, _, body) = post_form(app, "/admin/canvas/hello", Some(s), &[("once", &once)]).await;
    assert_eq!(status, StatusCode::OK, "{url}: {body}");
    serde_json::from_str::<Value>(&body).unwrap()["drawn"].as_str().unwrap().to_string()
}

/// What the canvas writes from a page goes only where that page is. The preview told the server which page it drew
/// (`hello`), and the admin names that load with each edit: an element of a file its render did not read, or a field
/// of a record it did not print, is refused, whatever the page's script names, and so is an edit from no load of the
/// session. Another page drawn since does not widen it. A session whose preview drew no page is not checked here (no
/// canvas is open).
#[tokio::test]
async fn the_canvas_writes_only_into_what_the_page_drawn_is_made_of() {
    let app = app();
    news_site(&app, false);
    ok(&app, &builder(), "write_site_file", json!({ "path": "other.html", "content": "<!doctype html><html><body><h2>别的页</h2></body></html>", "note": "n" }));
    // A part the page pulls in by a name it works out: only the render knows it is there.
    ok(&app, &builder(), "write_site_file", json!({ "path": "pulled.html", "content": "{% set part = 'part' ~ '.html' %}<!doctype html><html><body>{% include part %}</body></html>", "note": "n" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "part.html", "content": "<p>拉进来的</p>", "note": "n" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let (one, path) = written(&app, &s, "第一条", "第一段").await;
    let (two, _) = written(&app, &s, "第二条", "第二段").await;
    let base = preview_base(&app, &s.0).await;
    let item = drawn(&app, &s, &format!("{base}{path}")).await;
    let (a, ss) = (&app, &s);
    let style = |src: &'static str, load: String| async move { post_form(a, "/admin/canvas/style", Some(ss), &[("src", src), ("prop", "color"), ("value", "#123456"), ("drawn", &load)]).await };
    let (status, _, body) = style("news/_item.html#5", item.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, body) = style("other.html#3", item.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "another page's file: {body}");
    let (status, _, body) = style("news/_item.html#5", String::new()).await;
    assert_eq!(status, StatusCode::CONFLICT, "from no load: {body}");
    let typed = |field: String, load: String| async move { post_form(a, "/admin/canvas/text", Some(ss), &[("src", "news/_item.html#5"), ("field", &field), ("text", "改过"), ("drawn", &load)]).await };
    let (status, _, body) = typed(format!("{two}:title"), item.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "a record the page did not print: {body}");
    assert_eq!(data(&app, two)["title"], "第二条");
    // The other page drawn after: each load answers for itself.
    let other = drawn(&app, &s, &format!("{base}/other")).await;
    let (status, _, body) = style("other.html#3", other.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, body) = style("other.html#3", item.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "still not the item's page: {body}");
    let (status, _, body) = typed(format!("{one}:title"), other).await;
    assert_eq!(status, StatusCode::CONFLICT, "the other page printed no record: {body}");
    let (status, _, body) = typed(format!("{one}:title"), item).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(data(&app, one)["title"], "改过");
    let pulled = drawn(&app, &s, &format!("{base}/pulled")).await;
    let (status, _, body) = style("part.html#1", pulled).await;
    assert_eq!(status, StatusCode::OK, "a part pulled in by a worked-out name: {body}");
    let fresh = admin_session(&app, "builder").await;
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&fresh), &[("src", "other.html#3"), ("prop", "color"), ("value", "#123456")]).await;
    assert_eq!(status, StatusCode::OK, "no page drawn, nothing to check against: {body}");
}

/// A record's rich text a load printed takes the edits made from that load, however the page printed it: as it is,
/// or read into a variable and printed after another field. Another record's rich text, which the load did not
/// print, does not.
#[tokio::test]
async fn a_record_s_rich_text_the_load_printed_takes_its_edits_however_the_page_printed_it() {
    let app = app();
    news_site(&app, false);
    let s = admin_session(&app, "builder").await;
    let (one, path) = written(&app, &s, "第一条", "第一段").await;
    let (two, _) = written(&app, &s, "第二条", "第二段").await;
    let base = preview_base(&app, &s.0).await;
    let (a, ss) = (&app, &s);
    let style = |id: i64, load: String| async move {
        post_form(a, "/admin/canvas/style", Some(ss), &[("src", &format!("_hc/r/{id}/body.html#1")), ("tag", "p"), ("prop", "color"), ("value", "#123456"), ("drawn", &load)]).await
    };
    let item = drawn(&app, &s, &format!("{base}{path}")).await;
    let (status, _, body) = style(one, item.clone()).await;
    assert_eq!(status, StatusCode::OK, "printed as it is: {body}");
    let (status, _, body) = style(two, item).await;
    assert_eq!(status, StatusCode::CONFLICT, "a record this load did not print: {body}");
    // The body read first, printed after the title: the title's print is the one marked as a field's value.
    let page = "{% set body = item.body %}<!doctype html><html><body><h1>{{ item.title }}</h1><article>{{ body }}</article></body></html>";
    ok(&app, &builder(), "write_site_file", json!({ "path": "news/_item.html", "content": page, "note": "n" }));
    let item = drawn(&app, &s, &format!("{base}{path}")).await;
    let (status, _, body) = style(one, item).await;
    assert_eq!(status, StatusCode::OK, "printed after another print: {body}");
    assert!(stored(&app, one).to_string().contains("#123456"), "{}", stored(&app, one));
}

/// A text the page shows that its template does not write is looked for in the records by its value, and only
/// among the fields the load it was typed on printed: one the page holds the same words as, but did not print,
/// is not changed. From a session whose preview drew no page nothing narrows it.
#[tokio::test]
async fn a_text_found_in_a_record_by_its_value_is_one_the_load_printed() {
    let app = app();
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "areas", "title": "配送范围", "read": "public", "note": "n", "fields": [
        { "name": "name", "title": "区域", "type": "text" }, { "name": "tip", "title": "提示", "type": "text" }] }));
    let id = ok(&app, &editor(), "create_record", json!({ "collection": "areas", "note": "n", "data": { "name": "城南", "tip": "送货上门" } }))["id"].as_i64().unwrap();
    // The page prints the name; the tip's words it writes itself, from pieces.
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "note": "n",
        "content": "<!doctype html><html><head><title>t</title></head><body>{% for a in collection('areas') %}<h2>{{ a.name }}</h2>{% endfor %}<h3>{{ '送货' ~ '上门' }}</h3></body></html>" }));
    publish_all(&app);
    let s = admin_session(&app, "editor").await;
    let base = preview_base(&app, &s.0).await;
    let load = drawn(&app, &s, &format!("{base}/")).await;
    let (a, ss) = (&app, &s);
    let typed = |src: &'static str, was: &'static str, text: &'static str, load: String| async move {
        post_form(a, "/admin/canvas/text", Some(ss), &[("src", src), ("was", was), ("text", text), ("drawn", &load)]).await
    };
    let (status, _, body) = typed("index.html#6", "送货上门", "自提", load.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a field the load did not print: {body}");
    assert_eq!(data(&app, id)["tip"], "送货上门");
    let (status, _, body) = typed("index.html#5", "城南", "城南新区", load).await;
    assert_eq!(status, StatusCode::OK, "a field the load printed: {body}");
    assert_eq!(data(&app, id)["name"], "城南新区");
    let fresh = admin_session(&app, "editor").await;
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&fresh), &[("src", "index.html#6"), ("was", "送货上门"), ("text", "自提")]).await;
    assert_eq!(status, StatusCode::OK, "no page drawn, nothing to narrow by: {body}");
    assert_eq!(data(&app, id)["tip"], "自提");
}

#[tokio::test]
async fn a_record_made_from_the_preview_is_written_on_its_own_page() {
    let app = app();
    news_site(&app, false);
    // Two records that share a one-letter title: finding a record by the text it shows could not tell them apart.
    let others: Vec<i64> = (0..2).map(|_| ok(&app, &editor(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "一" } }))["id"].as_i64().unwrap()).collect();
    // Writing content is an editor's.
    let s = admin_session(&app, "editor").await;
    let base = preview_base(&app, &s.0).await;
    let (id, path) = made(&app, &s).await;
    // With no title yet it lives at its number, and it is a draft: the live site has no such page.
    assert_eq!(path, format!("/news/{id}"));
    assert_eq!(get_with(&app, &path, None).await.0, StatusCode::NOT_FOUND);

    // Its page says which record and field each text is, where that text is all the element holds, and that
    // there is nothing there yet. A text inside a sentence, or in the head, is not marked.
    let (status, _, page) = get_with(&app, &format!("{base}{path}"), Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(&format!("<h1 data-hc-src=\"news/_item.html#5\" data-hc-field=\"{id}:title\" data-hc-own=\"text\" data-hc-hint=\"标题\" data-hc-empty")), "{page}");
    assert!(page.contains(&format!("data-hc-field=\"{id}:body\" data-hc-own=\"rich\" data-hc-hint=\"正文\" data-hc-empty")), "{page}");
    assert_eq!(page.matches("data-hc-field").count(), 2, "{page}");
    assert!(page.contains("<title></title>"), "{page}");
    assert!(!page.chars().any(|c| ('\u{E000}'..='\u{F8FF}').contains(&c)), "{page}");

    // The title typed on the page goes into this record, and gives the record its address.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("tag", "h1"), ("field", &format!("{id}:title")), ("text", "一")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let out: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(out["path"], "/news/一-3", "{out}");
    assert!(out["entry"].is_i64(), "{out}");
    assert_eq!(data(&app, id)["title"], "一");

    // The body typed into the empty place: each line a paragraph, what was typed kept as text.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#6"), ("tag", "div"), ("field", &format!("{id}:body")), ("text", "第一段\n\n第二段 <b> 50%")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(data(&app, id)["body"], "<p>第一段</p><p>第二段 &lt;b&gt; 50%</p>");

    // Each paragraph is now an element of this record's body, and is changed there by its own name.
    let (_, _, page) = get_with(&app, &format!("{base}/news/一-3"), Some(&s.0)).await;
    let second = format!("_hc/r/{id}/body.html#2");
    assert!(page.contains(&format!("<p data-hc-src=\"{second}\">第二段 &lt;b&gt; 50%</p>")), "{page}");
    assert!(!page.contains("data-hc-empty"), "{page}");
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", &second), ("tag", "p"), ("text", "改过的第二段，打 {8} 折")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(data(&app, id)["body"], "<p>第一段</p><p>改过的第二段，打 {8} 折</p>");
    // The element must still be what the person saw.
    let (status, _, _) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", &second), ("tag", "h2"), ("text", "x")]).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Nothing of this touched the two records with the same title, or the template.
    for other in others {
        assert_eq!(data(&app, other), json!({ "title": "一", "body": null, "day": null }));
    }
    assert_eq!(ok(&app, &reader(), "get_site_file", json!({ "path": "news/_item.html" }))["content"], ITEM);

    // Published, a visitor reads it, with none of the preview's marks.
    publish_all(&app);
    let live = get_text(&app, "/news/一-3").await;
    assert!(live.contains("<h1>一</h1><div class=\"body\">\n  <p>第一段</p><p>改过的第二段，打 {8} 折</p>\n</div>"), "{live}");
    assert!(!live.contains("data-hc-"), "{live}");
    // Once it has been live its address stays where it is when the title changes.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("field", &format!("{id}:title")), ("text", "开业")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(serde_json::from_str::<Value>(&body).unwrap()["path"].is_null(), "{body}");
}

#[tokio::test]
async fn a_draft_waits_for_what_it_must_have_and_publishing_asks_for_it() {
    let app = app();
    news_site(&app, true);
    let s = admin_session(&app, "editor").await;
    // A title that must be filled in is not made up: the draft has none yet.
    let (id, path) = made(&app, &s).await;
    assert_eq!((data(&app, id)["title"].clone(), path.clone()), (Value::Null, format!("/news/{id}")));
    // Publishing says what is missing, and nothing goes live.
    let why = err(&app, &builder(), "publish", json!({ "note": "发布" }));
    assert!(why.contains(&format!("record:{id}")) && why.contains("必填"), "{why}");
    assert_eq!(get_with(&app, &path, None).await.0, StatusCode::NOT_FOUND);
    // Written on the page, it goes live.
    let out = sent(&app, &s, "/admin/canvas/text", &[("src", "news/_item.html#5"), ("field", &format!("{id}:title")), ("text", "open")]).await;
    assert_eq!(out["path"], "/news/open");
    publish_all(&app);
    assert!(get_text(&app, "/news/open").await.contains("<h1>open</h1>"));
    // What visitors write to the site is still whole or refused: only a draft waits.
    ok(&app, &builder(), "update_collection", json!({ "name": "news", "create": "public", "note": "访客可以投稿" }));
    publish_all(&app);
    let (status, answer) = post_json(&app, "/api/v1/content/news", None, json!({ "body": "<p>没有标题</p>" })).await;
    assert!(status.is_client_error() && answer.to_string().contains("必填"), "{status} {answer}");
}

#[tokio::test]
async fn what_cannot_be_written_on_a_page_is_refused() {
    let app = app();
    news_site(&app, false);
    let s = admin_session(&app, "editor").await;
    let (id, _) = made(&app, &s).await;
    // Only a text is typed on a page; a field or a record that is not there is said to be so.
    for field in [format!("{id}:day"), format!("{id}:nope"), "999:title".to_string(), "x".to_string()] {
        let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("field", &field), ("text", "x")]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {body}");
    }
    assert_eq!(post_form(&app, "/admin/canvas/text", Some(&s), &[("src", &format!("_hc/r/{id}/body.html#1")), ("text", "x")]).await.0, StatusCode::BAD_REQUEST);
    // A page in another of the site's languages shows translations: what is typed there is not written into the
    // default language's text.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("field", &format!("{id}:title@en")), ("text", "Opening")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("另一种语言"), "{body}");
    assert_eq!(data(&app, id)["title"], Value::Null);
    // A kind of content no page shows record by record is made in its list, not here.
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "便签", "note": "n", "fields": [{ "name": "text", "title": "内容", "type": "text" }] }));
    let (status, _, body) = post_form(&app, "/admin/canvas/record", Some(&s), &[("collection", "notes")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("还没有自己的网页"), "{body}");
    // The form's token is checked like everywhere.
    let bad = (s.0.clone(), "wrong".to_string());
    assert_ne!(post_form(&app, "/admin/canvas/record", Some(&bad), &[("collection", "news")]).await.0, StatusCode::OK);
}

#[tokio::test]
async fn an_editor_writes_paragraph_after_paragraph_and_styles_stay_a_builders() {
    let app = app();
    news_site(&app, false);
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "便签", "note": "n", "fields": [{ "name": "text", "title": "内容", "type": "text" }] }));
    // The "+" offers an editor the kinds of content that have a page for each record, and no new page.
    let s = admin_session(&app, "editor").await;
    let (status, _, page) = get_with(&app, "/admin", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("data-newrec=\"news\"") && !page.contains("data-newrec=\"notes\"") && !page.contains("name=\"address\""), "{page}");
    let (id, _) = made(&app, &s).await;
    let body = |n: usize| format!("_hc/r/{id}/body.html#{n}");
    // Ended with Enter, a text is followed by the next paragraph, which the page goes on writing in.
    let out = sent(&app, &s, "/admin/canvas/text", &[("src", "news/_item.html#6"), ("field", &format!("{id}:body")), ("text", "一"), ("next", "1")]).await;
    assert_eq!((out["edit"].as_str(), data(&app, id)["body"].as_str()), (Some(body(2).as_str()), Some("<p>一</p><p></p>")), "{out}");
    let out = sent(&app, &s, "/admin/canvas/text", &[("src", &body(2)), ("tag", "p"), ("text", "二"), ("next", "1")]).await;
    assert_eq!((out["edit"].as_str(), data(&app, id)["body"].as_str()), (Some(body(3).as_str()), Some("<p>一</p><p>二</p><p></p>")), "{out}");
    // Enter in the middle: the new paragraph comes right after the one it was pressed in.
    let out = sent(&app, &s, "/admin/canvas/text", &[("src", &body(1)), ("tag", "p"), ("text", "一"), ("next", "1")]).await;
    assert_eq!((out["edit"].as_str(), data(&app, id)["body"].as_str()), (Some(body(2).as_str()), Some("<p>一</p><p></p><p>二</p><p></p>")), "{out}");
    // A paragraph left with nothing in it goes.
    sent(&app, &s, "/admin/canvas/text", &[("src", &body(4)), ("tag", "p"), ("text", "")]).await;
    sent(&app, &s, "/admin/canvas/text", &[("src", &body(2)), ("tag", "p"), ("text", " ")]).await;
    assert_eq!(data(&app, id)["body"], "<p>一</p><p>二</p>");
    // Styles, the pen, copying and deleting are layout: a builder's.
    for (path, fields) in [
        ("/admin/canvas/style", vec![("src", body(1)), ("prop", "color".to_string()), ("value", "#ff0000".to_string())]),
        ("/admin/canvas/add", vec![("src", body(1)), ("kind", "rect".to_string())]),
        ("/admin/canvas/element", vec![("src", body(1)), ("action", "remove".to_string())]),
    ] {
        let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        assert_eq!(post_form(&app, path, Some(&s), &fields).await.0, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(stored(&app, id).get("_page"), None);
}

/// What the admin sends to take out the paragraph Enter began, once the person left it without a word: the
/// paragraph's place as that load had it, and the step of the line that began it (`dropBegun`).
async fn drop_begun(app: &cms_harness::Shared, s: &(String, String), src: &str, entry: &str) -> (StatusCode, String) {
    let (status, _, body) = post_form(app, "/admin/canvas/text", Some(s), &[("src", src), ("tag", "p"), ("text", ""), ("was", ""), ("begun", entry)]).await;
    (status, body)
}

/// The paragraph Enter began goes when the admin takes it out only while it is still the one begun: nothing changed
/// in the text since the step that began it. Once it went another way (deleted, or the Enter taken back), what sits
/// at its place now stays, a paragraph that holds only a picture too.
#[tokio::test]
async fn the_paragraph_enter_began_is_taken_out_only_while_it_is_still_the_one_begun() {
    let app = app();
    news_site(&app, false);
    let s = admin_session(&app, "builder").await;
    let (id, _) = made(&app, &s).await;
    let pic = "<p>一</p><p><img src=\"/uploads/a.png\" alt=\"图\"></p>";
    ok(&app, &editor(), "update_record", json!({ "id": id, "data": { "body": pic }, "note": "n" }));
    assert_eq!(data(&app, id)["body"], pic);
    let body = |n: usize| format!("_hc/r/{id}/body.html#{n}");
    let enter = || async { sent(&app, &s, "/admin/canvas/text", &[("src", &body(1)), ("tag", "p"), ("text", "一"), ("next", "1")]).await };
    let out = enter().await;
    assert_eq!(out["edit"].as_str(), Some(body(2).as_str()), "{out}");
    // Deleted with the bar: the picture's paragraph is at its place now.
    sent(&app, &s, "/admin/canvas/element", &[("src", &body(2)), ("tag", "p"), ("action", "remove")]).await;
    assert_eq!(data(&app, id)["body"], pic);
    let (status, said) = drop_begun(&app, &s, &body(2), &out["entry"].to_string()).await;
    assert_eq!((status, data(&app, id)["body"].as_str()), (StatusCode::CONFLICT, Some(pic)), "after a delete: {said}");
    // The Enter taken back.
    let out = enter().await;
    let (status, _, said) = post_form(&app, &format!("/admin/hand/{}/undo", out["entry"]), Some(&s), &[]).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(data(&app, id)["body"], pic);
    let (status, said) = drop_begun(&app, &s, &body(2), &out["entry"].to_string()).await;
    assert_eq!((status, data(&app, id)["body"].as_str()), (StatusCode::CONFLICT, Some(pic)), "after the Enter was taken back: {said}");
    // Without the step, nothing says it is the one begun.
    let out = enter().await;
    let (status, said) = drop_begun(&app, &s, &body(2), "").await;
    assert_eq!(status, StatusCode::CONFLICT, "{said}");
    // Still the one begun: it goes.
    let (status, said) = drop_begun(&app, &s, &body(2), &out["entry"].to_string()).await;
    assert_eq!((status, data(&app, id)["body"].as_str()), (StatusCode::OK, Some(pic)), "{said}");
}

/// A multipart POST with the admin session: fields, then one image file `file`.
async fn post_image(app: &cms_harness::Shared, s: &(String, String), fields: &[(&str, &str)]) -> Value {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(4, 3).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let b = "XBOUNDARYX";
    let mut body = vec![];
    for (name, value) in fields.iter().chain([("csrf", s.1.as_str())].iter()) {
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n").as_bytes());
    body.extend(png.into_inner());
    body.extend(format!("\r\n--{b}--\r\n").as_bytes());
    let req = Request::post("/admin/canvas/image").header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={b}")).header(header::COOKIE, s.0.as_str());
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status();
    let text = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned();
    assert_eq!(status, StatusCode::OK, "{text}");
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
async fn the_previews_tools_reach_a_records_body_and_its_layout_is_its_own() {
    let app = app();
    news_site(&app, false);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    let (other, _) = written(&app, &s, "other", "别的一条").await;
    let (id, path) = written(&app, &s, "mine", "一\n二").await;
    assert_eq!(path, "/news/mine");
    let body = |n: usize| format!("_hc/r/{id}/body.html#{n}");
    let field = format!("{id}:body");

    // The pen, clicked on the page around the body: what it adds is this record's, at the end of its body.
    let out = sent(&app, &s, "/admin/canvas/add", &[("src", "news/_item.html#5"), ("field", &field), ("kind", "text")]).await;
    assert_eq!(out["src"], body(3));
    // Clicked on a paragraph: right after it. A shape is the element alone; its look is in the record's layout.
    let out = sent(&app, &s, "/admin/canvas/add", &[("src", &body(1)), ("field", &field), ("kind", "rect")]).await;
    assert_eq!(out["src"], body(2));
    assert_eq!(data(&app, id)["body"], "<p>一</p><div></div><p>二</p><p>双击改文字</p>");
    assert_eq!(stored(&app, id)["_page"]["els"][body(2)]["style"]["all"], json!({ "width": "160px", "height": "100px", "border-radius": "8px", "background-color": "#e5e5ea" }));
    assert_eq!(ok(&app, &reader(), "get_site_file", json!({ "path": "news/_item.html" }))["content"], ITEM);

    // Dragged and resized at the width of a desktop, coloured for every width.
    sent(&app, &s, "/admin/canvas/style", &[("src", &body(2)), ("tag", "div"), ("tier", "desktop"), ("prop", "translate"), ("value", "40px 12px")]).await;
    sent(&app, &s, "/admin/canvas/style", &[("src", &body(2)), ("tag", "div"), ("tier", "desktop"), ("prop", "width"), ("value", "320px")]).await;
    sent(&app, &s, "/admin/canvas/style", &[("src", &body(1)), ("tag", "p"), ("prop", "color"), ("value", "#ff0000")]).await;
    let (_, _, info) = get_with(&app, &format!("/admin/canvas/info?src={}&page=%2Fnews%2Fmine", body(2).replace('#', "%23")), Some(&s.0)).await;
    assert_eq!(serde_json::from_str::<Value>(&info).unwrap(), json!({ "pages": 1, "tiers": ["desktop"], "href": null, "alt": null, "image": null, "record": null, "imported": false }));

    // A copy looks like what it copies; what moves takes its look along; what goes takes it away.
    sent(&app, &s, "/admin/canvas/element", &[("src", &body(2)), ("tag", "div"), ("action", "duplicate")]).await;
    assert_eq!(stored(&app, id)["_page"]["els"][body(3)]["style"], stored(&app, id)["_page"]["els"][body(2)]["style"]);
    sent(&app, &s, "/admin/canvas/element", &[("src", &body(1)), ("tag", "p"), ("action", "later")]).await;
    assert_eq!(data(&app, id)["body"], "<div></div><p>一</p><div></div><p>二</p><p>双击改文字</p>");
    assert_eq!(stored(&app, id)["_page"]["els"][body(2)]["style"]["all"]["color"], "#ff0000");
    let gone = sent(&app, &s, "/admin/canvas/element", &[("src", &body(3)), ("tag", "div"), ("action", "remove")]).await;
    assert_eq!(data(&app, id)["body"], "<div></div><p>一</p><p>二</p><p>双击改文字</p>");
    assert_eq!(stored(&app, id)["_page"]["els"].as_object().unwrap().keys().collect::<Vec<_>>(), [&body(1), &body(2)]);
    // Taken back, the element and its look are there again, as one.
    sent(&app, &s, &format!("/admin/hand/{}/undo", gone["entry"]), &[]).await;
    assert_eq!(data(&app, id)["body"], "<div></div><p>一</p><div></div><p>二</p><p>双击改文字</p>");
    assert_eq!(stored(&app, id)["_page"]["els"][body(3)]["style"]["desktop"]["width"], "320px");
    sent(&app, &s, &format!("/admin/hand/{}/redo", gone["entry"]), &[]).await;
    assert_eq!(data(&app, id)["body"], "<div></div><p>一</p><p>二</p><p>双击改文字</p>");

    // A button and where it goes; a picture, and another put in its place.
    let button = sent(&app, &s, "/admin/canvas/add", &[("src", &body(4)), ("field", &field), ("kind", "button")]).await;
    assert_eq!(button["src"], body(5));
    sent(&app, &s, "/admin/canvas/link", &[("src", &body(5)), ("tag", "a"), ("href", "/about")]).await;
    let picture = post_image(&app, &s, &[("src", "news/_item.html#6"), ("field", &field), ("mode", "add")]).await;
    assert_eq!(picture["src"], body(6));
    post_image(&app, &s, &[("src", &body(6)), ("tag", "img"), ("mode", "replace")]).await;
    let html = data(&app, id)["body"].as_str().unwrap().to_string();
    assert!(html.contains("<a href=\"/about\"") && html.contains("<img src=\"/uploads/") && !html.contains("style="), "{html}");
    assert_eq!(stored(&app, id)["_page"]["els"][body(6)]["style"]["all"], json!({ "width": "240px" }));
    // Words between the tags of a paragraph change, the tags stay.
    ok(&app, &editor(), "update_record", json!({ "id": id, "note": "n", "data": { "body": html.replace("<p>二</p>", "<p>二<strong>重</strong>点</p>") } }));
    sent(&app, &s, "/admin/canvas/text", &[("src", &body(3)), ("tag", "p"), ("text", "x"), ("pieces", "[\"两\",\"要\",\"点\"]")]).await;
    assert!(data(&app, id)["body"].as_str().unwrap().contains("<p>两<strong>要</strong>点</p>"));

    // Its page in the preview: the layout is one stylesheet for this page, placement at the width it was made at.
    let (_, _, page) = get_with(&app, &format!("{base}/news/mine"), Some(&s.0)).await;
    let hc = |html: &str, n: usize| html.split(&format!("data-hc-src=\"{}\" data-hc=\"", body(n))).nth(1).map(|rest| rest[..10].to_string());
    let (shape, para) = (hc(&page, 1).expect(&page), hc(&page, 2).expect(&page));
    assert!(page.contains(&format!("[data-hc=\"{para}\"]{{color:#ff0000 !important}}")), "{page}");
    assert!(page.contains("@media (min-width: 1024px){") && page.contains("translate:40px 12px !important") && page.contains("width:320px !important"), "{page}");
    // Narrower than that the shape is where the reading order puts it, at the size it was added with.
    assert_eq!(page.matches("translate:").count(), 1, "{page}");
    assert!(page.contains("width:160px !important") && page.find("width:160px").unwrap() < page.find("@media").unwrap(), "{page}");
    // The other record's page has none of it.
    let (_, _, theirs) = get_with(&app, &format!("{base}/news/other"), Some(&s.0)).await;
    assert!(!theirs.contains("data-hc-canvas") && !theirs.contains("data-hc=\""), "{theirs}");
    assert_eq!(stored(&app, other).get("_page"), None);
    // Nothing of it is a hand edit of the site: the records alone wait to be published.
    let pending: Vec<String> = ok(&app, &reader(), "list_pending", json!({}))["items"].as_array().unwrap().iter().map(|p| p["target"].as_str().unwrap().to_string()).collect();
    assert!(!pending.iter().any(|t| t.starts_with("setting:") || t.starts_with("file:")), "{pending:?}");

    // Published: a visitor gets the layout with the record, and nothing of the preview.
    publish_all(&app);
    let live = get_text(&app, "/news/mine").await;
    assert!(live.contains(&format!("<div data-hc=\"{shape}\"></div><p data-hc=\"{para}\">一</p>")) && live.contains("translate:40px 12px") && !live.contains("data-hc-src"), "{live}");
    assert!(!get_text(&app, "/news/other").await.contains("data-hc"));
    // What reads the record gets its fields, not its layout.
    let (_, _, api) = get(&app, &format!("/api/v1/content/news/{id}"), None).await;
    assert!(api.to_string().contains("<div></div>") && !api.to_string().contains("_page"), "{api}");

    // A writer that knows nothing of the layout (the form, the assistant, a key) keeps it.
    ok(&app, &editor(), "update_record", json!({ "id": id, "note": "改日期", "data": { "day": "2026-12-20" } }));
    assert_eq!(stored(&app, id)["_page"]["els"][body(1)]["style"]["desktop"]["width"], "320px");
    publish_all(&app);
    assert!(get_text(&app, "/news/mine").await.contains("translate:40px 12px"));
    // Its versions hold it: an older one put back brings its layout back with its text.
    sent(&app, &s, "/admin/canvas/style", &[("src", &body(1)), ("tag", "div"), ("tier", "desktop"), ("prop", "translate"), ("value", "0px 300px")]).await;
    publish_all(&app);
    let versions = ok(&app, &reader(), "list_versions", json!({ "target": format!("record:{id}") }));
    let first = versions.as_array().unwrap().iter().map(|v| v["id"].as_i64().unwrap()).min().unwrap();
    ok(&app, &editor(), "restore_version", json!({ "target": format!("record:{id}"), "version_id": first, "note": "回到第一版" }));
    assert_eq!(stored(&app, id)["_page"]["els"][body(1)]["style"]["desktop"]["translate"], "40px 12px");
}

#[tokio::test]
async fn an_element_of_the_template_is_styled_for_one_record_alone() {
    let app = app();
    news_site(&app, false);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    let (a, _) = written(&app, &s, "a", "甲").await;
    let (b, _) = written(&app, &s, "b", "乙").await;
    publish_all(&app);
    // On a record's own page the bar is told so: an edit there is this record's unless said otherwise.
    let (_, _, info) = get_with(&app, "/admin/canvas/info?src=news%2F_item.html%235&page=%2Fnews%2Fa", Some(&s.0)).await;
    assert_eq!(serde_json::from_str::<Value>(&info).unwrap()["record"], a);
    assert_eq!(serde_json::from_str::<Value>(&info).unwrap()["imported"], false, "a template's element is no page that came in as it was");
    // The title of this one record, moved and coloured on its own page.
    for (tier, prop, value) in [("mobile", "font-size", "28px"), ("all", "color", "#0044cc"), ("all", "font-size", "72px"), ("all", "letter-spacing", "0.02em")] {
        sent(&app, &s, "/admin/canvas/style", &[("src", "news/_item.html#5"), ("tag", "h1"), ("tier", tier), ("prop", prop), ("value", value), ("page", "/news/a")]).await;
    }
    assert_eq!(stored(&app, a)["_page"]["els"]["news/_item.html#5"]["style"], json!({ "all": { "color": "#0044cc", "font-size": "72px", "letter-spacing": "0.02em" }, "mobile": { "font-size": "28px" } }));
    assert_eq!(stored(&app, b).get("_page"), None);
    assert!(!ok(&app, &reader(), "list_pending", json!({}))["items"].to_string().contains("setting:canvas"));
    let (_, _, info) = get_with(&app, "/admin/canvas/info?src=news%2F_item.html%235&page=%2Fnews%2Fa", Some(&s.0)).await;
    assert_eq!(serde_json::from_str::<Value>(&info).unwrap()["tiers"], json!(["mobile"]));
    let (_, _, mine) = get_with(&app, &format!("{base}/news/a"), Some(&s.0)).await;
    let (_, _, theirs) = get_with(&app, &format!("{base}/news/b"), Some(&s.0)).await;
    assert!(mine.contains("color:#0044cc") && mine.contains("<h1 data-hc-src=\"news/_item.html#5\" data-hc=\""), "{mine}");
    // Large type set for every width scales down with a narrow screen, unless a size was set for that width.
    assert!(mine.contains("font-size:min(72px,12vw) !important") && mine.contains("font-size:28px !important"), "{mine}");
    assert!(!theirs.contains("#0044cc") && !theirs.contains("data-hc=\""), "{theirs}");
    // That width put back as the wider ones have it, from this record's page.
    sent(&app, &s, "/admin/canvas/reset", &[("src", "news/_item.html#5"), ("tier", "mobile"), ("page", "/news/a")]).await;
    assert_eq!(stored(&app, a)["_page"]["els"]["news/_item.html#5"]["style"], json!({ "all": { "color": "#0044cc", "font-size": "72px", "letter-spacing": "0.02em" } }));
    // Said otherwise (no page), the edit is the template's, for every record: a hand edit of the site.
    sent(&app, &s, "/admin/canvas/style", &[("src", "news/_item.html#5"), ("tag", "h1"), ("prop", "font-weight"), ("value", "900")]).await;
    assert!(ok(&app, &reader(), "list_pending", json!({}))["items"].to_string().contains("setting:canvas"));
    publish_all(&app);
    let (live_a, live_b) = (get_text(&app, "/news/a").await, get_text(&app, "/news/b").await);
    assert!(live_a.contains("color:#0044cc") && live_a.contains("font-weight:900"), "{live_a}");
    assert!(!live_b.contains("#0044cc") && live_b.contains("font-weight:900"), "{live_b}");
}

#[tokio::test]
async fn a_text_a_template_hides_when_empty_keeps_its_place_on_the_records_own_page() {
    let app = app();
    news_site(&app, false);
    ok(&app, &builder(), "write_site_file", json!({ "path": "news/_item.html", "note": "n",
        "content": "<!doctype html><html><head><title>t</title></head><body><h1>{{ item.title or '无题' }}</h1>{% if item.body %}<div class=\"b\">{{ item.body|safe }}</div>{% endif %}</body></html>" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "n",
        "content": "<!doctype html><html><head><title>t</title></head><body>{% for n in collection('news') %}<a href=\"{{ n.url }}\">{{ n.title }}</a>{% if n.body %}<i>{{ n.body|safe }}</i>{% endif %}{% endfor %}</body></html>" }));
    let s = admin_session(&app, "editor").await;
    let base = preview_base(&app, &s.0).await;
    let (id, path) = made(&app, &s).await;
    // In the preview, on the record's own page, there is a place to write each of them.
    let (_, _, page) = get_with(&app, &format!("{base}{path}"), Some(&s.0)).await;
    assert!(page.contains(&format!("data-hc-field=\"{id}:title\" data-hc-own=\"text\" data-hc-hint=\"标题\" data-hc-empty")) && !page.contains("无题"), "{page}");
    assert!(page.contains(&format!("class=\"b\" data-hc-field=\"{id}:body\" data-hc-own=\"rich\" data-hc-hint=\"正文\" data-hc-empty")), "{page}");
    // A page that lists it shows what a visitor would: nothing for what is empty, and no name of a field.
    let (_, _, list) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    assert!(!list.contains("<i") && !list.contains("data-hc-hint"), "{list}");
    // Visitors see nothing of an empty text, as the template says.
    publish_all(&app);
    let live = get_text(&app, &path).await;
    assert!(live.contains("<h1>无题</h1>") && !live.contains("class=\"b\""), "{live}");
}

#[tokio::test]
async fn the_assistants_tool_lays_out_one_record_and_nothing_else() {
    let app = app();
    news_site(&app, false);
    let s = admin_session(&app, "builder").await;
    let (a, _) = written(&app, &s, "a", "甲\n乙").await;
    let (b, _) = written(&app, &s, "b", "丙").await;
    publish_all(&app);
    let body = |n: usize| format!("_hc/r/{a}/body.html#{n}");
    // Asked without anything to set, it says what the page is made of: the record's own text, and the template.
    let seen = ok(&app, &builder(), "layout_record", json!({ "page": "/news/a" }));
    assert_eq!((&seen["id"], &seen["page"], &seen["changed"]), (&json!(a), &json!("/news/a"), &json!(false)), "{seen}");
    let els = seen["elements"].as_array().unwrap();
    assert!(els.contains(&json!({ "element": body(2), "in": "正文（body）", "tag": "p", "text": "乙" })), "{seen}");
    assert!(els.iter().any(|e| e["element"] == "news/_item.html#5" && e["in"] == "模板" && e["tag"] == "h1"), "{seen}");
    assert!(!els.iter().any(|e| e["tag"] == "html" || e["tag"] == "title"), "{seen}");
    // It lays this record out: an element of the template and one of the body, by width.
    let done = ok(&app, &builder(), "layout_record", json!({ "id": a, "note": "标题下移，第二段标红", "set": [
        { "element": "news/_item.html#5", "width": "desktop", "style": { "translate": "0px 40px", "font-size": "64px" } },
        { "element": body(2), "style": { "color": "#aa0000", "opacity": 0.8 } }] }));
    assert_eq!((&done["changed"], &done["status"]), (&json!(true), &json!("changed")), "{done}");
    assert!(done["elements"].as_array().unwrap().contains(&json!({ "element": body(2), "in": "正文（body）", "tag": "p", "text": "乙", "style": { "all": { "color": "#aa0000", "opacity": "0.8" } } })), "{done}");
    assert_eq!(stored(&app, a)["_page"]["els"]["news/_item.html#5"]["style"], json!({ "desktop": { "translate": "0px 40px", "font-size": "64px" } }));
    // Nothing else changed: not the other record, not the template, not the site's own hand edits, not its fields.
    assert_eq!(stored(&app, b).get("_page"), None);
    assert_eq!(ok(&app, &reader(), "get_site_file", json!({ "path": "news/_item.html" }))["content"], ITEM);
    let pending: Vec<String> = ok(&app, &reader(), "list_pending", json!({}))["items"].as_array().unwrap().iter().map(|p| p["target"].as_str().unwrap().to_string()).collect();
    assert_eq!(pending, [format!("record:{a}")]);
    assert_eq!(data(&app, a)["body"], "<p>甲</p><p>乙</p>");
    // The preview shows it on this record's page, and a person goes on from there with the canvas.
    let base = preview_base(&app, &s.0).await;
    let (_, _, page) = get_with(&app, &format!("{base}/news/a"), Some(&s.0)).await;
    assert!(page.contains("color:#aa0000") && page.contains("translate:0px 40px"), "{page}");
    sent(&app, &s, "/admin/canvas/style", &[("src", &body(2)), ("tag", "p"), ("prop", "color"), ("value", "")]).await;
    assert_eq!(stored(&app, a)["_page"]["els"][body(2)]["style"], json!({ "all": { "opacity": "0.8" } }));
    // The checks of a hand edit: an element that is there, a property and a value from the lists, a note.
    for (args, why) in [
        (json!({ "id": a, "note": "n", "set": [{ "element": body(9), "style": { "color": "#000000" } }] }), "没有元素"),
        (json!({ "id": a, "note": "n", "set": [{ "element": "index.html#1", "style": { "color": "#000000" } }] }), "没有元素"),
        (json!({ "id": a, "note": "n", "set": [{ "element": body(1), "style": { "position": "fixed" } }] }), "position"),
        (json!({ "id": a, "note": "n", "set": [{ "element": body(1), "style": { "color": "red; background: url(x)" } }] }), "color"),
        (json!({ "id": a, "note": "n", "set": [{ "element": body(1), "width": "watch", "style": { "color": "#000000" } }] }), "watch"),
        (json!({ "id": a, "set": [{ "element": body(1), "style": { "color": "#000000" } }] }), "note"),
        (json!({ "page": "/nowhere" }), "不是哪一条记录"),
        (json!({}), "哪一条"),
    ] {
        let said = err(&app, &builder(), "layout_record", args.clone());
        assert!(said.contains(why), "{args}: {said}");
    }
    // Laying a page out is a builder's, as on the canvas.
    assert!(err(&app, &editor(), "layout_record", json!({ "id": a })).contains("权限"));
    // Put back as it was, the record has no layout of its own left.
    ok(&app, &builder(), "layout_record", json!({ "id": a, "note": "都恢复", "set": [
        { "element": "news/_item.html#5", "width": "desktop", "style": { "translate": null, "font-size": null } },
        { "element": body(2), "style": { "opacity": null } }] }));
    assert_eq!(stored(&app, a).get("_page"), None);
}

#[tokio::test]
async fn a_record_with_no_page_of_its_own_is_written_on_the_systems_page() {
    let app = app();
    let fields = json!([{ "name": "title", "title": "标题", "type": "text" }, { "name": "body", "title": "正文", "type": "richtext" }]);
    ok(&app, &builder(), "create_collection", json!({ "name": "tips", "title": "小贴士", "read": "public", "note": "n", "fields": fields }));
    ok(&app, &builder(), "create_collection", json!({ "name": "memos", "title": "内部备忘", "note": "n", "fields": fields }));
    publish_all(&app);
    let id = ok(&app, &editor(), "create_record", json!({ "collection": "tips", "note": "n", "data": { "title": "一" } }))["id"].as_i64().unwrap();
    let memo = ok(&app, &editor(), "create_record", json!({ "collection": "memos", "note": "n", "data": { "title": "二" } }))["id"].as_i64().unwrap();
    let s = admin_session(&app, "editor").await;
    let base = preview_base(&app, &s.0).await;
    // Its form leads to the page; the HTML itself is behind "advanced", closed.
    let (status, _, form) = get_with(&app, &format!("/admin/r/{id}"), Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(form.contains(&format!("href=\"/admin?p=/_r/{id}\"")) && form.contains("<details class=\"rt-adv\">") && form.contains("name=\"body\""), "{form}");
    // No page shows it record by record: in the preview the system's own page draws it, to be written on.
    let (status, _, page) = get_with(&app, &format!("{base}/_r/{id}"), Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(&format!("<h1 data-hc-src=\"_hc/record.html#1\" data-hc-field=\"{id}:title\" data-hc-own=\"text\"")), "{page}");
    assert!(page.contains(&format!("data-hc-field=\"{id}:body\" data-hc-own=\"rich\" data-hc-hint=\"正文\" data-hc-empty")), "{page}");
    sent(&app, &s, "/admin/canvas/text", &[("src", "_hc/record.html#2"), ("tag", "div"), ("field", &format!("{id}:body")), ("text", "写在系统的页面上")]).await;
    assert_eq!(data(&app, id)["body"], "<p>写在系统的页面上</p>");
    let (_, _, page) = get_with(&app, &format!("{base}/_r/{id}"), Some(&s.0)).await;
    assert!(page.contains(&format!("<p data-hc-src=\"_hc/r/{id}/body.html#1\">写在系统的页面上</p>")), "{page}");
    // The system's page itself is not anyone's to restyle; what is in the body is the record's, as on any page.
    let b = admin_session(&app, "builder").await;
    let (status, _, why) = post_form(&app, "/admin/canvas/style", Some(&b), &[("src", "_hc/record.html#1"), ("prop", "color"), ("value", "#ff0000")]).await;
    assert!(status == StatusCode::BAD_REQUEST && why.contains("系统自带"), "{why}");
    sent(&app, &b, "/admin/canvas/style", &[("src", &format!("_hc/r/{id}/body.html#1")), ("tag", "p"), ("prop", "color"), ("value", "#ff0000")]).await;
    let (_, _, page) = get_with(&app, &format!("{base}/_r/{id}"), Some(&s.0)).await;
    assert!(page.contains("color:#ff0000"), "{page}");
    // Visitors have no such page, published or not.
    publish_all(&app);
    assert_eq!(get_with(&app, &format!("/_r/{id}"), None).await.0, StatusCode::NOT_FOUND);
    // What visitors may not read the preview does not draw: its form says so and shows the HTML at once.
    assert_eq!(get_with(&app, &format!("{base}/_r/{memo}"), Some(&s.0)).await.0, StatusCode::NOT_FOUND);
    let (_, _, form) = get_with(&app, &format!("/admin/r/{memo}"), Some(&s.0)).await;
    assert!(!form.contains("/admin?p=/_r/") && form.contains("<details class=\"rt-adv\" open>"), "{form}");
}

#[tokio::test]
async fn a_records_text_takes_headings_a_quote_a_list_and_a_divider_and_refuses_what_a_text_cannot_hold() {
    let app = app();
    news_site(&app, false);
    let s = admin_session(&app, "builder").await;
    let (id, _) = written(&app, &s, "mine", "一").await;
    let field = format!("{id}:body");
    let body = |n: usize| format!("_hc/r/{id}/body.html#{n}");
    // Each goes after what is there; a list brings its items, and what comes after it is counted from after them.
    let mut at = 2;
    for (kind, tags) in [("heading", 1), ("list", 4), ("quote", 1), ("divider", 1), ("subheading", 1), ("link", 2), ("spacer", 1)] {
        let out = sent(&app, &s, "/admin/canvas/add", &[("src", "news/_item.html#5"), ("field", &field), ("kind", kind)]).await;
        assert_eq!(out["src"], body(at), "{kind}");
        at += tags;
    }
    assert_eq!(
        data(&app, id)["body"],
        "<p>一</p><h2>标题</h2><ul><li>第一项</li><li>第二项</li><li>第三项</li></ul><blockquote>一句值得引用的话。</blockquote><hr><h3>小标题</h3><p><a href=\"#\" rel=\"noopener noreferrer\">链接</a></p><div></div>"
    );
    // The space is as tall as it was made, in the record's own layout.
    assert_eq!(stored(&app, id)["_page"]["els"][body(12)]["style"]["all"], json!({ "height": "48px" }));
    // A card, columns, a piece of code: a page's, not a text's.
    for kind in ["card", "columns2", "section", "triangle", "embed"] {
        let (status, _, body) = post_form(&app, "/admin/canvas/add", Some(&s), &[("src", "news/_item.html#5"), ("field", &field), ("kind", kind), ("markup", "<b>x</b>")]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{kind}: {body}");
    }
}

/// A page's script may mark the element a person types in as another one (`data-hc-src`, `data-hc-field`) before
/// the edit ends. The words are written only where what is shown now is what the person saw when they began
/// (`was`, which the preview sends with every edit): the script can at most send them to a place that shows the same.
#[tokio::test]
async fn words_typed_go_only_where_what_the_person_saw_is_shown() {
    let app = app();
    news_site(&app, false);
    let page = "<!doctype html><html><head><title>Shop</title></head><body><h1>Welcome &amp; hello</h1><p>Open daily</p></body></html>";
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": page, "note": "n" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let (a, _) = written(&app, &s, "Spring sale", "Big & small").await;
    let (b, _) = written(&app, &s, "Old news", "Other words").await;
    let page_now = |app: &cms_harness::Shared| ok(app, &reader(), "get_site_file", json!({ "path": "index.html" }))["content"].as_str().unwrap().to_string();
    let refused = |status: StatusCode, body: &str| assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // The title of one record shown, the element marked as another record's title or body.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("tag", "h1"), ("field", &format!("{b}:title")), ("was", "Spring sale"), ("text", "Typed")]).await;
    refused(status, &body);
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#6"), ("tag", "div"), ("field", &format!("{b}:body")), ("was", "Big & small"), ("text", "Typed")]).await;
    refused(status, &body);
    assert_eq!((data(&app, b)["title"].as_str(), data(&app, b)["body"].as_str()), (Some("Old news"), Some("<p>Other words</p>")));
    // A paragraph of one record's body, marked as the other's.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", &format!("_hc/r/{b}/body.html#1")), ("tag", "p"), ("was", "Big & small"), ("text", "Typed")]).await;
    refused(status, &body);
    assert_eq!(data(&app, b)["body"], "<p>Other words</p>");
    // Where it is what was seen, the words go in: a field, and a paragraph of the body, entities read as the browser does.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("tag", "h1"), ("field", &format!("{a}:title")), ("was", " Spring  sale\n"), ("text", "Spring days")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", &format!("_hc/r/{a}/body.html#1")), ("tag", "p"), ("was", "Big & small"), ("text", "Bigger")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((data(&app, a)["title"].as_str(), data(&app, a)["body"].as_str()), (Some("Spring days"), Some("<p>Bigger</p>")));

    // An element of a page: the heading seen, the paragraph marked as it. Neither its words nor its removal go in.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#6"), ("tag", "p"), ("was", "Welcome & hello"), ("text", "Typed")]).await;
    refused(status, &body);
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#6"), ("tag", "p"), ("was", "Welcome & hello"), ("text", "")]).await;
    refused(status, &body);
    assert_eq!(page_now(&app), page);
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "index.html#5"), ("tag", "h1"), ("was", "Welcome & hello"), ("text", "Typed")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(page_now(&app).contains("<h1>Typed</h1><p>Open daily</p>"), "{}", page_now(&app));
}

#[tokio::test]
async fn what_the_pen_places_in_a_list_shows_once_after_it_or_in_the_items_own_text() {
    let app = app();
    news_site(&app, false);
    // A list of the news: each item a card with its title and its body. html 1, body 2, h1 3, section 4, card 5,
    // h2 6, the body's div 7, p 8.
    let list = "<!doctype html><html><body><h1>News</h1><section>{% for n in collection('news') %}<div class=\"card\"><h2>{{ n.title }}</h2><div class=\"text\">{{ n.body }}</div></div>{% endfor %}<p>end</p></section></body></html>";
    ok(&app, &builder(), "write_site_file", json!({ "path": "list.html", "content": list, "note": "n" }));
    let s = admin_session(&app, "builder").await;
    let (a, _) = written(&app, &s, "甲", "第一段").await;
    let (b, _) = written(&app, &s, "乙", "第二段").await;
    let draft = |app: &cms_harness::Shared| ok(app, &reader(), "get_site_file", json!({ "path": "list.html" }))["content"].as_str().unwrap().to_string();

    // Into a card, nothing of a record near: after the list, once, and the answer says so.
    let out = sent(&app, &s, "/admin/canvas/add", &[("src", "list.html#5"), ("kind", "heading")]).await;
    assert_eq!(out["landed"], "list", "{out}");
    let now = draft(&app);
    assert!(now.contains("{% endfor %}<h2 style") && now.matches("<h2").count() == 2, "{now}");
    assert_eq!(out["src"], "list.html#8", "the new element's place, after the cards");
    // Shown once on the page, with two records in the list.
    let base = preview_base(&app, &s.0).await;
    let (_, _, page) = get_with(&app, &format!("{base}/list"), Some(&s.0)).await;
    assert_eq!(page.matches("class=\"card\"").count(), 2, "{page}");
    assert_eq!(page.matches(">标题</h2>").count(), 1, "{page}");
    // Near a record's title (plain text): the template, after the list, as above.
    let out = sent(&app, &s, "/admin/canvas/add", &[("src", "list.html#6"), ("kind", "divider"), ("near", &format!("{a}:title"))]).await;
    assert_eq!(out["landed"], "list", "{out}");
    // Near a record's body (rich text): that record's own, and no one else's.
    let before = draft(&app);
    let was_a = stored(&app, a);
    let out = sent(&app, &s, "/admin/canvas/add", &[("src", "list.html#7"), ("kind", "text"), ("near", &format!("{b}:body"))]).await;
    assert_eq!(out["landed"], "record", "{out}");
    assert_eq!(draft(&app), before, "the template is as it was");
    assert!(data(&app, b)["body"].as_str().unwrap().contains("<p>第二段</p><p>"), "{}", data(&app, b));
    // Only that record changed: the other one is as it was, its draft and its layout.
    assert_eq!(stored(&app, a), was_a);
    let (_, _, page) = get_with(&app, &format!("{base}/list"), Some(&s.0)).await;
    assert_eq!(page.matches("第二段</p><p ").count(), 1, "{page}");
    assert_eq!(page.matches("第一段</p></div>").count(), 1, "the other record's text ends where it ended: {page}");
    // Outside the loop, a place is kept and nothing is said.
    let out = sent(&app, &s, "/admin/canvas/add", &[("src", "list.html#3"), ("kind", "text")]).await;
    assert_eq!(out["landed"], "", "{out}");
}
