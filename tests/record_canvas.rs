//! A record written on its own page: made from the preview, its title and body typed there, kept in that record.
mod common;
use axum::http::StatusCode;
use common::*;
use serde_json::{json, Value};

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
    assert!(page.contains(&format!("<h1 data-hc-src=\"news/_item.html#5\" data-hc-field=\"{id}:title\" data-hc-hint=\"标题\" data-hc-empty")), "{page}");
    assert!(page.contains(&format!("data-hc-field=\"{id}:body\" data-hc-hint=\"正文\" data-hc-empty")), "{page}");
    assert_eq!(page.matches("data-hc-field").count(), 2, "{page}");
    assert!(page.contains("<title></title>"), "{page}");

    // The title typed on the page goes into this record, and gives the record its address.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("tag", "h1"), ("field", &format!("{id}:title")), ("text", "一")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let out: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(out["path"], "/news/一-3", "{out}");
    assert!(out["entry"].is_i64(), "{out}");
    assert_eq!(data(&app, id)["title"], "一");

    // The body typed into the empty place: each line a paragraph, what was typed kept as text.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#6"), ("tag", "div"), ("field", &format!("{id}:body")), ("text", "第一段\n\n第二段 <b>")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(data(&app, id)["body"], "<p>第一段</p><p>第二段 &lt;b&gt;</p>");

    // Each paragraph is now an element of this record's body, and is changed there by its own name.
    let (_, _, page) = get_with(&app, &format!("{base}/news/一-3"), Some(&s.0)).await;
    let second = format!("_hc/r/{id}/body.html#2");
    assert!(page.contains(&format!("<p data-hc-src=\"{second}\">第二段 &lt;b&gt;</p>")), "{page}");
    assert!(!page.contains("data-hc-empty"), "{page}");
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", &second), ("tag", "p"), ("text", "改过的第二段")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(data(&app, id)["body"], "<p>第一段</p><p>改过的第二段</p>");
    // The element must still be what the person saw.
    let (status, _, _) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", &second), ("tag", "h2"), ("text", "x")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Nothing of this touched the two records with the same title, or the template.
    for other in others {
        assert_eq!(data(&app, other), json!({ "title": "一", "body": null, "day": null }));
    }
    assert_eq!(ok(&app, &reader(), "get_site_file", json!({ "path": "news/_item.html" }))["content"], ITEM);

    // Published, a visitor reads it, with none of the preview's marks.
    publish_all(&app);
    let live = get_text(&app, "/news/一-3").await;
    assert!(live.contains("<h1>一</h1><div class=\"body\">\n  <p>第一段</p><p>改过的第二段</p>\n</div>"), "{live}");
    assert!(!live.contains("data-hc-"), "{live}");
    // Once it has been live its address stays where it is when the title changes.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("field", &format!("{id}:title")), ("text", "开业")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(serde_json::from_str::<Value>(&body).unwrap()["path"].is_null(), "{body}");
}

#[tokio::test]
async fn what_cannot_be_written_on_a_page_is_refused() {
    let app = app();
    news_site(&app, true);
    let s = admin_session(&app, "editor").await;
    // A title that must be filled in starts as a placeholder, which the address does not keep.
    let (id, path) = made(&app, &s).await;
    assert_eq!(data(&app, id)["title"], "未命名");
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("field", &format!("{id}:title")), ("text", "开业")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(path, "/news/开业");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["path"], "/news/开业");
    // Emptied again, it is refused by the record's own rule, in words.
    let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("field", &format!("{id}:title")), ("text", " ")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("必填"), "{body}");
    // Only a text is typed on a page; a field or a record that is not there is said to be so.
    for field in [format!("{id}:day"), format!("{id}:nope"), "999:title".to_string(), "x".to_string()] {
        let (status, _, body) = post_form(&app, "/admin/canvas/text", Some(&s), &[("src", "news/_item.html#5"), ("field", &field), ("text", "x")]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {body}");
    }
    assert_eq!(post_form(&app, "/admin/canvas/text", Some(&s), &[("src", &format!("_hc/r/{id}/body.html#1")), ("text", "x")]).await.0, StatusCode::BAD_REQUEST);
    // A kind of content no page shows record by record is made in its list, not here.
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "便签", "note": "n", "fields": [{ "name": "text", "title": "内容", "type": "text" }] }));
    let (status, _, body) = post_form(&app, "/admin/canvas/record", Some(&s), &[("collection", "notes")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("还没有自己的网页"), "{body}");
    // The form's token is checked like everywhere.
    let bad = (s.0.clone(), "wrong".to_string());
    assert_ne!(post_form(&app, "/admin/canvas/record", Some(&bad), &[("collection", "news")]).await.0, StatusCode::OK);
}

#[tokio::test]
async fn the_page_offers_the_kinds_of_content_that_have_pages() {
    let app = app();
    news_site(&app, false);
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "便签", "note": "n", "fields": [{ "name": "text", "title": "内容", "type": "text" }] }));
    let s = admin_session(&app, "builder").await;
    let (status, _, page) = get_with(&app, "/admin", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("data-newrec=\"news\"") && !page.contains("data-newrec=\"notes\""), "{page}");
    // Where the workbench has no canvas (an editor's), it is not offered.
    let s = admin_session(&app, "editor").await;
    assert!(!get_with(&app, "/admin", Some(&s.0)).await.2.contains("data-newrec"));
}
