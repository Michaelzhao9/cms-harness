//! By hand, in plain words: a surface, a kind of content, a field and the site's navigation, made from a few
//! everyday fields. The names programs need are made for the person, and everything is a draft like the chat's.
mod common;
use axum::http::StatusCode;
use common::*;
use serde_json::json;

const LAYOUT: &str = "<!doctype html><html><head><title>站</title></head><body>\n<nav>\n<a href=\"/\">首页</a>\n<a href=\"/about\">关于 &amp; 我们</a>\n<a href=\"{{ site.url }}\">{{ site.name }}</a>\n</nav>\n<main>{% block main %}{% endblock %}</main></body></html>";
const HOME: &str = "{% extends \"layout.html\" %}\n{% block main %}<h1>首页</h1>{% endblock %}\n";

async fn posted(app: &cms_harness::Shared, s: &(String, String), path: &str, fields: &[(&str, &str)]) -> String {
    let (status, headers, body) = post_form(app, path, Some(s), fields).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{path}: {body}");
    headers["location"].to_str().unwrap().to_string()
}

#[tokio::test]
async fn a_surface_is_made_from_a_name_and_who_may_enter() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    // No address given, and a name no address can be read from: one is made up.
    assert_eq!(posted(&app, &s, "/admin/env/end", &[("title", "老师端"), ("address", ""), ("enter", "members")]).await, "/admin/e/e1/basics?done=1");
    assert_eq!(posted(&app, &s, "/admin/env/end", &[("title", "门店"), ("address", "/Shop/"), ("enter", "public")]).await, "/admin/e/shop/basics?done=1");
    let ends = ok(&app, &reader(), "list_ends", json!({})).to_string();
    assert!(ends.contains("\"e1\"") && ends.contains("老师端") && ends.contains("\"shop\""), "{ends}");
    // Members only: member accounts came on with it, as a draft.
    assert!(ok(&app, &reader(), "list_pending", json!({}))["items"].to_string().contains("member_login"));

    // Renaming keeps its address; what is wrong is said on the page, in words.
    posted(&app, &s, "/admin/env/end", &[("name", "shop"), ("title", "门店端"), ("enter", "public")]).await;
    assert!(ok(&app, &reader(), "list_ends", json!({})).to_string().contains("门店端"));
    let back = posted(&app, &s, "/admin/env/end", &[("title", ""), ("enter", "public")]).await;
    assert!(back.starts_with("/admin/new/end?error="), "{back}");
    let (_, _, page) = get_with(&app, &back, Some(&s.0)).await;
    assert!(page.contains("给这个端起个名字"), "the reason is on the page");
    let back = posted(&app, &s, "/admin/env/end", &[("title", "x"), ("address", "has space"), ("enter", "public")]).await;
    assert!(back.starts_with("/admin/new/end?error="), "{back}");
    // What is wrong with a surface that exists is said on its own page.
    let back = posted(&app, &s, "/admin/env/end", &[("name", "shop"), ("title", ""), ("enter", "public")]).await;
    assert!(back.starts_with("/admin/e/shop/basics?error="), "{back}");
    // A door with a condition keeps it when the surface is renamed on its page (`keep`); a new one has to choose.
    ok(&app, &builder(), "set_end", json!({"name": "shop", "enter": "member.kind == 'staff'", "note": "x"}));
    posted(&app, &s, "/admin/env/end", &[("name", "shop"), ("title", "门店"), ("enter", "keep")]).await;
    let ends = ok(&app, &reader(), "list_ends", json!({})).to_string();
    assert!(ends.contains("member.kind == 'staff'") && ends.contains("\"门店\""), "{ends}");
    assert!(posted(&app, &s, "/admin/env/end", &[("title", "新的"), ("enter", "keep")]).await.starts_with("/admin/new/end?error="));
    posted(&app, &s, "/admin/env/end", &[("name", "shop"), ("title", "门店端"), ("enter", "public")]).await;

    // Never published, it is gone at once, and there is no page of it left to go back to.
    assert_eq!(posted(&app, &s, "/admin/env/end/shop/delete", &[]).await, "/admin");
    assert!(!ok(&app, &reader(), "list_ends", json!({})).to_string().contains("门店端"));
}

#[tokio::test]
async fn a_kind_of_content_is_made_like_a_table_and_grows_a_field() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    let to = posted(
        &app,
        &s,
        "/admin/env/collection",
        &[("title", "报名表"), ("ft", "姓名"), ("fk", "text"), ("fo", ""), ("ft", "年级"), ("fk", "select"), ("fo", "一年级，二年级"), ("ft", ""), ("fk", "text"), ("fo", ""), ("ft", "Email"), ("fk", "text"), ("fo", "")],
    )
    .await;
    assert_eq!(to, "/admin/c/c1");
    let def = ok(&app, &reader(), "get_collection", json!({ "name": "c1" }));
    let fields = def["definition"]["fields"].as_array().unwrap();
    assert_eq!(fields.iter().map(|f| (f["name"].as_str().unwrap(), f["title"].as_str().unwrap())).collect::<Vec<_>>(), [("f1", "姓名"), ("f2", "年级"), ("email", "Email")]);
    assert_eq!(fields[1]["options"], json!(["一年级", "二年级"]));

    // One more field, and its name and group, from the collection's own page.
    assert_eq!(posted(&app, &s, "/admin/c/c1/field", &[("title", "电话"), ("kind", "text"), ("options", "")]).await, "/admin/c/c1");
    assert_eq!(posted(&app, &s, "/admin/c/c1/about", &[("title", "春季报名"), ("group", "教务")]).await, "/admin/c/c1");
    let def = ok(&app, &reader(), "get_collection", json!({ "name": "c1" }));
    assert_eq!((def["definition"]["title"].clone(), def["definition"]["group"].clone(), def["definition"]["fields"][3]["title"].clone()), (json!("春季报名"), json!("教务"), json!("电话")));
    let (_, _, page) = get_with(&app, "/admin/c/c1", Some(&s.0)).await;
    assert!(page.contains("这种内容本身") && page.contains("几选一"), "the page says what it holds, in plain words");

    // A choice without its choices is refused, with the reason on the page.
    let back = posted(&app, &s, "/admin/c/c1/field", &[("title", "班级"), ("kind", "select"), ("options", " ")]).await;
    assert!(back.starts_with("/admin/c/c1?error="), "{back}");
    // An editor has none of these forms.
    let editor = admin_session(&app, "editor").await;
    let (status, _, _) = post_form(&app, "/admin/env/collection", Some(&editor), &[("title", "x")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(err(&app, &reader(), "get_collection", json!({ "name": "x" })).contains('x'));
}

#[tokio::test]
async fn the_navigation_is_a_list_of_names_and_where_they_go() {
    let app = app();
    for (path, content) in [("layout.html", LAYOUT), ("index.html", HOME)] {
        ok(&app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "站点" }));
    }
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    let (status, _, list) = get_with(&app, "/admin/navlinks?p=/", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK);
    // Each link with its name as typed and where it goes; one that comes from data can only be read.
    assert!(list.contains("data-navl-src=\"layout.html#6\"") && list.contains("value=\"首页\"") && list.contains("value=\"关于 &amp; 我们\""), "{list}");
    assert_eq!(list.matches("disabled placeholder").count(), 2, "the third link's name and address come from data: {list}");

    let (status, _, body) = post_form(&app, "/admin/navlinks/add", Some(&s), &[("p", "/"), ("title", "联系我们"), ("href", "/contact")]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let layout = ok(&app, &reader(), "get_site_file", json!({ "path": "layout.html" }))["content"].as_str().unwrap().to_string();
    // A copy of the last link whose name and address are written in the file, right after it.
    assert!(layout.contains("关于 &amp; 我们</a><a href=\"/contact\">联系我们</a>"), "{layout}");
    // It is a hand edit like any other: listed, and taken back.
    let (_, _, hand) = get_with(&app, "/admin/hand", Some(&s.0)).await;
    assert!(hand.contains("在导航里加了链接") && hand.contains("联系我们"), "{hand}");

    // A page with no navigation says so instead of showing an empty list.
    ok(&app, &builder(), "write_site_file", json!({ "path": "layout.html", "content": LAYOUT.replace("<nav>", "<div>").replace("</nav>", "</div>"), "note": "站点", "replace_hand_edits": true }));
    let (_, _, list) = get_with(&app, "/admin/navlinks?p=/", Some(&s.0)).await;
    assert!(list.contains("这一页还没有导航"), "{list}");
    let (status, _, _) = post_form(&app, "/admin/navlinks/add", Some(&s), &[("p", "/"), ("title", "x"), ("href", "/x")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_link_cannot_put_words_in_the_admins_mouth() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    // An address someone sends: what it says would show as the admin's own error message.
    let (_, _, page) = get_with(&app, "/admin/new/end?error=PLANTED%EF%BC%9A%E8%AF%B7%E9%87%8D%E6%96%B0%E7%99%BB%E5%BD%95", Some(&s.0)).await;
    assert!(!page.contains("PLANTED"), "{page}");
    // What the admin itself said went wrong still shows.
    let (status, h, _) = post_form(&app, "/admin/env/end", Some(&s), &[("title", ""), ("enter", "public")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, _, page) = get_with(&app, h[axum::http::header::LOCATION].to_str().unwrap(), Some(&s.0)).await;
    assert!(page.contains("给这个端起个名字"), "{page}");
}

#[test]
fn a_title_nobody_can_read_is_refused_whoever_writes_it() {
    // The check is the kernel's, so the assistant and a key get the same answer as the forms.
    let app = app();
    let who = builder();
    for title in ["", "  ", "\u{0}", "\u{202e}反向文字", "标\n题", "零\u{200b}宽"] {
        let e = err(&app, &who, "create_collection", json!({ "name": "things", "title": title, "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "x" }));
        assert!(e.contains("标题"), "{title:?}: {e}");
        let e = err(&app, &who, "create_collection", json!({ "name": "things", "title": "东西", "fields": [{ "name": "title", "title": title, "type": "text" }], "note": "x" }));
        assert!(e.contains("标题"), "{title:?} as a field's: {e}");
        if !title.trim().is_empty() {
            assert!(err(&app, &who, "set_end", json!({ "name": "desk", "title": title, "note": "x" })).contains("看不见"), "{title:?} as a surface's");
        }
    }
    ok(&app, &who, "create_collection", json!({ "name": "things", "title": "东西 Things 😀", "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "x" }));
}
