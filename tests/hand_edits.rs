//! What a person changes by hand on the drafts is written down: the workbench lists each change, marks it on the
//! draft, and takes any of them back.
mod common;
use axum::http::StatusCode;
use common::*;
use serde_json::{json, Value};

const LAYOUT: &str = "<!doctype html><html><head><title>{% block title %}{% endblock %}站</title></head><body>\n<nav class=\"menu\">\n<a href=\"/\">首页</a>\n<a href=\"/about\">关于</a>\n</nav>\n<main>{% block main %}{% endblock %}</main></body></html>";
const HOME: &str = "{% extends \"layout.html\" %}\n{% block title %}首页 · {% endblock %}\n{% block main %}\n<h1>春季新品</h1>\n<p>第一段</p>\n<p>第二段</p>\n<a class=\"btn\" href=\"/about\">了解更多</a>\n{% endblock %}\n";

async fn setup() -> (cms_harness::Shared, (String, String), String) {
    let app = app();
    for (path, content) in [("layout.html", LAYOUT), ("index.html", HOME)] {
        ok(&app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "站点" }));
    }
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let base = preview_base(&app, &s.0).await;
    (app, s, base)
}

async fn post(app: &cms_harness::Shared, s: &(String, String), path: &str, fields: &[(&str, &str)]) -> Value {
    let (status, _, body) = post_form(app, path, Some(s), fields).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

async fn list(app: &cms_harness::Shared, s: &(String, String)) -> String {
    let (status, _, body) = get_with(app, "/admin/hand", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn draft(app: &cms_harness::Shared, path: &str) -> String {
    ok(app, &reader(), "get_site_file", json!({ "path": path }))["content"].as_str().unwrap().to_string()
}

/// The ids of the entries the list shows, newest first.
fn undo_ids(html: &str) -> Vec<String> {
    html.split("data-hand-undo=\"").skip(1).map(|s| s.split('"').next().unwrap().to_string()).collect()
}

#[tokio::test]
async fn a_style_edit_is_listed_marked_on_the_draft_and_taken_back() {
    let (app, s, base) = setup().await;
    // index.html: h1 is its first tag.
    let out = post(&app, &s, "/admin/canvas/style", &[("src", "index.html#1"), ("tag", "h1"), ("prop", "color"), ("value", "#ff0000")]).await;
    assert_eq!(out["hand"], 1);
    // A second property within the same action joins the same entry.
    let out = post(&app, &s, "/admin/canvas/style", &[("src", "index.html#1"), ("tag", "h1"), ("prop", "font-size"), ("value", "40px")]).await;
    assert_eq!(out["hand"], 1);

    let html = list(&app, &s).await;
    assert!(html.contains("改了样式") && html.contains("春季新品"), "{html}");
    assert!(html.contains("#ff0000") && html.contains("40px"), "{html}");

    // The draft marks the element as a change waiting to be published; the live site knows nothing of it.
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    assert!(preview.contains("data-hc-change=\"1\">春季新品"), "{preview}");
    let (_, _, live) = get_with(&app, "/", None).await;
    assert!(!live.contains("data-hc-change"), "{live}");

    let id = undo_ids(&html).remove(0);
    let out = post(&app, &s, &format!("/admin/hand/{id}/undo"), &[]).await;
    assert_eq!(out["hand"], 0);
    assert_eq!(out["pending"], 0, "the look is what is live again: nothing waits");
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    assert!(!preview.contains("data-hc-canvas") && !preview.contains("data-hc-change"), "{preview}");
}

#[tokio::test]
async fn setting_a_value_back_takes_the_entry_away_again() {
    let (app, s, _) = setup().await;
    let out = post(&app, &s, "/admin/canvas/style", &[("src", "index.html#1"), ("prop", "color"), ("value", "#ff0000")]).await;
    assert_eq!(out["hand"], 1);
    // What Cmd+Z in the workbench sends: the value it was before (none).
    let out = post(&app, &s, "/admin/canvas/style", &[("src", "index.html#1"), ("prop", "color"), ("value", "")]).await;
    assert_eq!(out["hand"], 0);
}

#[tokio::test]
async fn each_gesture_is_a_change_of_its_own_and_taking_one_back_says_what_it_was() {
    let (app, s, base) = setup().await;
    let style = |prop: &'static str, value: &'static str, action: &'static str| {
        [("src", "index.html#1"), ("tag", "h1"), ("prop", prop), ("value", value), ("action", action)]
    };
    // A drag: its width and place are one gesture, one change.
    let out = post(&app, &s, "/admin/canvas/style", &style("width", "200px", "g1")).await;
    assert_eq!(out["hand"], 1);
    let out = post(&app, &s, "/admin/canvas/style", &style("translate", "10px 0px", "g1")).await;
    assert_eq!(out["hand"], 1);
    // The next gesture on the same element, a second later, is a change of its own.
    let out = post(&app, &s, "/admin/canvas/style", &style("color", "#ff0000", "g2")).await;
    assert_eq!(out["hand"], 2);
    // Set back by a gesture of its own, the colour is a third change, not the second one gone.
    let out = post(&app, &s, "/admin/canvas/style", &style("color", "", "g3")).await;
    assert_eq!(out["hand"], 3);

    let ids = undo_ids(&list(&app, &s).await);
    assert_eq!(ids.len(), 3, "{ids:?}");
    // Taken back newest first, each says what it was; the gesture before is still there.
    for id in &ids[..2] {
        let out = post(&app, &s, &format!("/admin/hand/{id}/undo"), &[]).await;
        assert!(out["said"].as_str().is_some_and(|t| t.contains("改了样式") && t.contains("春季新品")), "{out}");
    }
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    assert!(preview.contains("200px") && !preview.contains("#ff0000"), "{preview}");
    let out = post(&app, &s, &format!("/admin/hand/{}/redo", ids[1]), &[]).await;
    assert!(out["said"].as_str().is_some_and(|t| t.contains("改了样式")), "{out}");
    let (_, _, preview) = get_with(&app, &format!("{base}/"), Some(&s.0)).await;
    assert!(preview.contains("#ff0000"), "{preview}");
}

#[tokio::test]
async fn text_removal_and_order_are_taken_back_one_by_one_or_together() {
    let (app, s, _) = setup().await;
    post(&app, &s, "/admin/canvas/text", &[("src", "index.html#1"), ("tag", "h1"), ("text", "夏季新品")]).await;
    post(&app, &s, "/admin/canvas/element", &[("src", "index.html#2"), ("tag", "p"), ("action", "later")]).await;
    let out = post(&app, &s, "/admin/canvas/element", &[("src", "index.html#4"), ("tag", "a"), ("action", "remove")]).await;
    assert_eq!(out["hand"], 3);
    let now = draft(&app, "index.html");
    assert!(now.contains("<h1>夏季新品</h1>\n<p>第二段</p>\n<p>第一段</p>\n\n{% endblock %}"), "{now}");

    let html = list(&app, &s).await;
    for said in ["改了文字", "往后移了一位", "删除了元素", "了解更多", "夏季新品"] {
        assert!(html.contains(said), "{said}: {html}");
    }
    let ids = undo_ids(&html);
    assert_eq!(ids.len(), 3);
    assert!(html.contains("data-along=\"2\""), "taking the first back takes the two after it: {html}");

    // The newest alone: the link is back, the rest stays.
    post(&app, &s, &format!("/admin/hand/{}/undo", ids[0]), &[]).await;
    let now = draft(&app, "index.html");
    assert!(now.contains("<p>第一段</p>\n<a class=\"btn\" href=\"/about\">了解更多</a>") && now.contains("夏季新品"), "{now}");
    // The oldest: everything by hand in that file goes, and nothing waits.
    let out = post(&app, &s, &format!("/admin/hand/{}/undo", ids[2]), &[]).await;
    assert_eq!((out["hand"].clone(), out["pending"].clone(), out["undone"].clone()), (json!(0), json!(0), json!(2)));
    assert_eq!(draft(&app, "index.html"), HOME);
}

#[tokio::test]
async fn an_entry_the_assistant_wrote_over_is_shown_but_not_taken_back() {
    let (app, s, _) = setup().await;
    post(&app, &s, "/admin/canvas/text", &[("src", "index.html#1"), ("text", "夏季新品")]).await;
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": HOME.replace("第一段", "对话改的"), "note": "对话", "replace_hand_edits": true }));
    let html = list(&app, &s).await;
    assert!(html.contains("改了文字") && html.contains("之后被改过") && undo_ids(&html).is_empty(), "{html}");
}

#[tokio::test]
async fn a_link_is_pointed_elsewhere_and_only_at_safe_addresses() {
    let (app, s, _) = setup().await;
    post(&app, &s, "/admin/canvas/link", &[("src", "index.html#4"), ("tag", "a"), ("href", "/contact")]).await;
    assert!(draft(&app, "index.html").contains("<a href=\"/contact\" class=\"btn\">了解更多</a>"));
    let html = list(&app, &s).await;
    assert!(html.contains("改了链接") && html.contains("about</s>") && html.contains("contact</b>"), "{html}");
    for bad in ["javascript:alert(1)", "//evil.example", "/a\" onclick=\"x", "/{{ site.name }}", ""] {
        let (status, _, body) = post_form(&app, "/admin/canvas/link", Some(&s), &[("src", "index.html#4"), ("href", bad)]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    // Not a link.
    let (status, _, _) = post_form(&app, "/admin/canvas/link", Some(&s), &[("src", "index.html#1"), ("href", "/x")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_new_page_is_made_like_the_home_page_and_linked_in_the_navigation() {
    let (app, s, base) = setup().await;
    let out = post(&app, &s, "/admin/pages/new", &[("title", "价格 & <方案>"), ("address", "/pricing"), ("nav", "1")]).await;
    assert_eq!(out["path"], "/pricing");
    assert_eq!(out["nav"], "", "{out}");
    assert_eq!(out["hand"], 2, "the page, and the link in the navigation");

    let page = draft(&app, "pricing.html");
    assert!(page.starts_with("{% extends \"layout.html\" %}\n{% block title %}价格 &amp; &lt;方案&gt; · {% endblock %}\n{% block main %}\n<section>\n<h1>价格 &amp; &lt;方案&gt;</h1>"), "{page}");
    assert!(draft(&app, "layout.html").contains("<a href=\"/about\">关于</a><a href=\"/pricing\">价格 &amp; &lt;方案&gt;</a>"), "{}", draft(&app, "layout.html"));
    let (status, _, shown) = get_with(&app, &format!("{base}/pricing"), Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(shown.contains("价格 &amp; &lt;方案&gt;"), "{shown}");
    // Nothing is live until it is published.
    assert_eq!(get_with(&app, "/pricing", None).await.0, StatusCode::NOT_FOUND);

    // The same address again, an address of the system's own, and a title of nothing are refused.
    for (title, address) in [("价格", "/pricing"), ("后台", "/admin/x"), ("", "/y"), ("带扩展名", "/y.html")] {
        let (status, _, body) = post_form(&app, "/admin/pages/new", Some(&s), &[("title", title), ("address", address)]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{address}: {body}");
    }

    // Taking the page back removes its file; the link is an entry of its own.
    let ids = undo_ids(&list(&app, &s).await);
    post(&app, &s, &format!("/admin/hand/{}/undo", ids[1]), &[]).await;
    err(&app, &reader(), "get_site_file", json!({ "path": "pricing.html" }));
    assert!(draft(&app, "layout.html").contains("/pricing"));
}

#[tokio::test]
async fn an_editor_reads_the_list_but_changes_nothing() {
    let (app, s, _) = setup().await;
    post(&app, &s, "/admin/canvas/text", &[("src", "index.html#1"), ("text", "夏季新品")]).await;
    let id = undo_ids(&list(&app, &s).await).remove(0);
    let editor = admin_session(&app, "editor").await;
    let html = list(&app, &editor).await;
    assert!(html.contains("改了文字") && undo_ids(&html).is_empty(), "{html}");
    for (path, fields) in [
        (format!("/admin/hand/{id}/undo"), vec![]),
        ("/admin/canvas/link".to_string(), vec![("src", "index.html#4"), ("href", "/x")]),
        ("/admin/pages/new".to_string(), vec![("title", "页"), ("address", "/p")]),
    ] {
        let (status, _, _) = post_form(&app, &path, Some(&editor), &fields).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    // And no form without the session's token.
    let forged = (s.0.clone(), "0".repeat(64));
    let (status, _, _) = post_form(&app, &format!("/admin/hand/{id}/undo"), Some(&forged), &[]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Several elements deleted at once (the canvas's group): the last in the file goes first, so each place named is
/// still the element meant; taken back newest first, the file is as it was, byte for byte, and done again in order.
#[tokio::test]
async fn several_deleted_at_once_last_in_the_file_first_come_back_newest_first() {
    let (app, s, _) = setup().await;
    for (src, tag) in [("index.html#4", "a"), ("index.html#3", "p"), ("index.html#2", "p")] {
        post(&app, &s, "/admin/canvas/element", &[("src", src), ("tag", tag), ("action", "remove")]).await;
    }
    let gone = draft(&app, "index.html");
    assert!(!gone.contains("第一段") && !gone.contains("第二段") && !gone.contains("了解更多") && gone.contains("春季新品"), "{gone}");
    let ids = undo_ids(&list(&app, &s).await);
    assert_eq!(ids.len(), 3, "{ids:?}");
    for id in &ids {
        post(&app, &s, &format!("/admin/hand/{id}/undo"), &[]).await;
    }
    assert_eq!(draft(&app, "index.html"), HOME);
    for id in ids.iter().rev() {
        post(&app, &s, &format!("/admin/hand/{id}/redo"), &[]).await;
    }
    assert_eq!(draft(&app, "index.html"), gone);
}
