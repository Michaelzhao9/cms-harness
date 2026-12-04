//! What a read of the back office found wrong, each as the action that showed it: hand edits that landed on the
//! wrong element or were lost, a workbench that would not open, a publish form that published too soon, a page
//! check that called sound links broken.
mod common;
use axum::http::StatusCode;
use cms_harness::canvas;
use common::*;
use serde_json::{json, Value};

/// A site of one page with `body` in it, and a builder signed in.
async fn site(body: &str) -> (cms_harness::Shared, (String, String)) {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": format!("<!doctype html><html><head><title>站</title></head><body>{body}</body></html>"), "note": "站点" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    (app, s)
}

async fn post(app: &cms_harness::Shared, s: &(String, String), path: &str, fields: &[(&str, &str)]) -> Value {
    let (status, _, body) = post_form(app, path, Some(s), fields).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

/// The elements that have hand styles in the drafts.
fn edited(app: &cms_harness::Shared) -> Vec<String> {
    let doc = cms_harness::changes::setting(&app.conn(), canvas::KEY, true);
    doc["els"].as_object().map(|els| els.keys().cloned().collect()).unwrap_or_default()
}

/// The position of the `nth` `<name>` (from 0) among the tags of the home page's draft, as its `src`.
fn src_of(app: &cms_harness::Shared, name: &str, nth: usize) -> String {
    let file = ok(app, &reader(), "get_site_file", json!({ "path": "index.html" }))["content"].as_str().unwrap().to_string();
    let tag = canvas::tags(&file).into_iter().filter(|t| t.name == name).nth(nth).unwrap_or_else(|| panic!("no {name} #{nth} in {file}"));
    format!("index.html#{}", tag.n)
}

#[test]
fn a_wide_space_inside_a_tag_is_read_not_a_panic() {
    // A full-width space from a Chinese keyboard, a pasted non-breaking one, and a file cut off inside a tag.
    for src in ["<a href=\"/x\"\u{3000}class=\"btn\">去</a>", "<a\u{a0}href=\"/x\" class=\"btn\">去</a>", "<a class\u{3000}=\u{3000}\"btn\">去</a>", "<p>甲</p><img alt=\"产品图"] {
        for tag in canvas::tags(src) {
            canvas::attrs(src, &tag);
            canvas::fingerprint(src, &tag);
        }
    }
    let src = "<a href=\"/x\"\u{3000}class=\"btn\">去</a>";
    assert!(canvas::attrs(src, &canvas::tags(src)[0]).iter().any(|a| a.name == "href" && a.value == "/x"));
}

#[tokio::test]
async fn taking_a_line_break_out_of_a_text_keeps_the_styles_of_what_follows() {
    let (app, s) = site("<p>第一行<br>第二行</p><h2>小标题</h2><h3>再小一点</h3>").await;
    for tag in ["h2", "h3"] {
        post(&app, &s, "/admin/canvas/style", &[("src", &src_of(&app, tag, 0)), ("tag", tag), ("prop", "color"), ("value", "#ff0000")]).await;
    }
    post(&app, &s, "/admin/canvas/text", &[("src", &src_of(&app, "p", 0)), ("tag", "p"), ("text", "一行")]).await;
    // The heading right after the text moved up by the one `<br>` that went; its colour went with it.
    assert_eq!(edited(&app), [src_of(&app, "h2", 0), src_of(&app, "h3", 0)]);
    // And a break put in moves them down again.
    post(&app, &s, "/admin/canvas/text", &[("src", &src_of(&app, "p", 0)), ("tag", "p"), ("text", "一\n二\n三")]).await;
    assert_eq!(edited(&app), [src_of(&app, "h2", 0), src_of(&app, "h3", 0)]);
}

#[tokio::test]
async fn blocks_that_look_alike_keep_their_own_styles_when_they_trade_places() {
    let (app, s) = site("<div class=\"card\"><h3>甲</h3></div><div class=\"card\"><h3>乙</h3></div>").await;
    let first = src_of(&app, "div", 0);
    post(&app, &s, "/admin/canvas/style", &[("src", &first), ("tag", "div"), ("prop", "color"), ("value", "#ff0000")]).await;
    let moved = post(&app, &s, "/admin/canvas/element", &[("src", &first), ("tag", "div"), ("action", "later")]).await;
    assert!(ok(&app, &reader(), "get_site_file", json!({ "path": "index.html" }))["content"].as_str().unwrap().contains("<h3>乙</h3></div><div class=\"card\"><h3>甲</h3>"));
    // The card that was styled is the second one now, and it is the one selected next.
    let second = src_of(&app, "div", 1);
    assert_eq!(edited(&app), std::slice::from_ref(&second));
    assert_eq!(moved["src"], second.as_str());
    // Taken back and done again, the style stays with its card.
    post(&app, &s, &format!("/admin/hand/{}/undo", moved["entry"]), &[]).await;
    assert_eq!(edited(&app), std::slice::from_ref(&first));
    post(&app, &s, &format!("/admin/hand/{}/redo", moved["entry"]), &[]).await;
    assert_eq!(edited(&app), std::slice::from_ref(&second));
    let back = post(&app, &s, "/admin/canvas/element", &[("src", &second), ("tag", "div"), ("action", "earlier")]).await;
    assert_eq!(back["src"], first.as_str());
    assert_eq!(edited(&app), [first]);
}

#[tokio::test]
async fn taking_a_copy_back_does_not_leave_its_style_on_the_one_it_was_copied_from() {
    let (app, s) = site("<main><a class=\"btn\" href=\"/x\">去看看</a></main>").await;
    let copied = post(&app, &s, "/admin/canvas/element", &[("src", &src_of(&app, "a", 0)), ("tag", "a"), ("action", "duplicate")]).await;
    post(&app, &s, "/admin/canvas/style", &[("src", &src_of(&app, "a", 1)), ("tag", "a"), ("prop", "color"), ("value", "#ff0000")]).await;
    assert_eq!(edited(&app), [src_of(&app, "a", 1)]);
    post(&app, &s, &format!("/admin/hand/{}/undo", copied["entry"]), &[]).await;
    assert_eq!(edited(&app), Vec::<String>::new(), "the copy is gone, and its colour with it");

    // Two that look alike written into one by something else: the first keeps what is its own.
    let old = "<p class=\"a\">x</p><p class=\"a\">x</p>";
    let fp = canvas::fingerprint(old, &canvas::tags(old)[0]);
    let doc = canvas::set_style(&json!({}), "a.html#1", &fp, None, "all", "color", Some("#111")).unwrap();
    let doc = canvas::set_style(&doc, "a.html#2", &fp, None, "all", "color", Some("#222")).unwrap();
    let (kept, lost) = canvas::remap(&doc, "a.html", old, "<p class=\"a\">x</p>");
    assert_eq!(lost, ["a.html#2"]);
    assert_eq!(kept["els"]["a.html#1"]["style"]["all"]["color"], "#111");
}

#[tokio::test]
async fn an_admin_whose_surfaces_are_all_gone_still_opens_the_workbench() {
    let app = app();
    // The first account is the top one, which has everything; the next can be given surfaces.
    admin_session(&app, "builder").await;
    let s = admin_session(&app, "editor").await;
    let id: i64 = app.ledger().conn().query_row("SELECT id FROM admins WHERE email = 'editor@test'", [], |r| r.get(0)).unwrap();
    // Given a surface that has since been deleted.
    cms_harness::auth::set_ends(&app.ledger().conn(), id, Some(&["teacher".to_string()])).unwrap();
    let (status, _, page) = get_with(&app, "/admin", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
}

#[tokio::test]
async fn a_page_whose_address_is_not_ascii_opens_in_the_preview() {
    let (app, s) = site("<p>首页</p>").await;
    // As a record's "see it on the site" link asks for it.
    let (_, _, page) = get_with(&app, "/admin?p=%2Fnews%2F%E4%BD%A0%E5%A5%BD", Some(&s.0)).await;
    assert!(frame_src(&page, "draft").ends_with("/news/%E4%BD%A0%E5%A5%BD"), "{}", frame_src(&page, "draft"));
    // Still never another site, the back office, or anything that could end the attribute it is written into.
    for bad in ["%2F%2Fevil.example%2F", "https%3A%2F%2Fevil.example", "%2Fadmin%2Fsettings", "%2Fa%22b", "%2Fa%20b", "%2Fa%3Cb"] {
        let (_, _, page) = get_with(&app, &format!("/admin?p={bad}"), Some(&s.0)).await;
        assert!(frame_src(&page, "draft").ends_with('/') && !page.contains("evil.example"), "{bad}: {}", frame_src(&page, "draft"));
    }
}

#[tokio::test]
async fn a_time_typed_into_the_publish_form_schedules_it_whichever_button_the_browser_takes() {
    let app = app();
    news(&app);
    publish_all(&app);
    let id = ok(&app, &editor(), "create_record", json!({ "collection": "news", "note": "新建", "data": { "title": "晚点上线" } }))["id"].as_i64().unwrap();
    let s = admin_session(&app, "builder").await;
    let at: String = app.conn().query_row("SELECT datetime('now', '+2 hours')", [], |r| r.get(0)).unwrap();
    let at = at.replace(' ', "T")[..16].to_string();
    // Enter in the time field sends the form to its first button, "publish now": the time still decides.
    let (code, h, body) = post_form(&app, "/admin/publish", Some(&s), &[("target", &format!("record:{id}")), ("at", &at), ("tz", "0")]).await;
    assert_eq!(code, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(h["location"], "/admin/publish?scheduled=1");
    assert_eq!(ok(&app, &reader(), "get_record", json!({ "id": id }))["status"], "draft", "nothing went live");
    // With no time, it publishes as before.
    let (code, h, _) = post_form(&app, "/admin/publish", Some(&s), &[("target", &format!("record:{id}")), ("at", ""), ("tz", "0")]).await;
    assert_eq!(code, StatusCode::SEE_OTHER);
    assert!(h["location"].to_str().unwrap().starts_with("/admin/publish?done="));
}

#[test]
fn a_picture_with_too_many_pixels_is_not_opened_up_for_the_assistant() {
    // 48 million pixels of one grey: small as a file, large once decoded.
    let mut out = std::io::Cursor::new(Vec::new());
    image::GrayImage::new(8000, 6000).write_to(&mut out, image::ImageFormat::Png).unwrap();
    let big = out.into_inner();
    // Handed on as it is, for the upload's own check to refuse; never decoded to be made smaller.
    assert_eq!(cms_harness::media::for_model(&big).map(|(_, bytes)| bytes.len()), Some(big.len()));
    let app = app();
    assert!(cms_harness::media::store_upload(&app, "big.png", &big).unwrap_err().contains("像素"));
}

#[test]
fn the_page_check_follows_links_as_a_browser_does() {
    let app = app();
    let file = |path: &str, content: &str| ok(&app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "写页面" }));
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(4, 4).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let own = cms_harness::media::store_member_upload(&app, 7, "a.png", &png.into_inner()).unwrap();
    file("style.css", "body{}");
    file("about.html", "<!doctype html><html lang=\"zh\"><head><meta name=\"viewport\" content=\"width=device-width\"><title>关于</title></head><body><h1>关于</h1></body></html>");
    file(
        "shop/item.html",
        &format!(
            "<!doctype html><html lang=\"zh\"><head><meta name=\"viewport\" content=\"width=device-width\"><title>货</title><link rel=\"stylesheet\" href=\"../style.css\"></head>\
             <body><h1>货</h1><a href=\"../about\">关于</a> <a href=\"./../about\">也是</a> <a href=\"../../../nowhere\">没有</a><img src=\"{own}\" alt=\"会员传的\"><img src=\"/uploads/m/{}.png\" alt=\"没传过\"></body></html>",
            "0".repeat(32)
        ),
    );
    let v = ok(&app, &reader(), "check_page", json!({ "path": "/shop/item" }));
    let list = |v: &Value| v.as_array().unwrap().iter().map(|x| x.to_string()).collect::<Vec<_>>().join(" ");
    let (links, files) = (list(&v["broken_links"]), list(&v["missing_files"]));
    assert!(!links.contains("about") && links.contains("nowhere"), "{v}");
    assert!(!files.contains("style.css") && !files.contains(&own) && files.contains(&"0".repeat(32)), "{v}");
}

#[tokio::test]
async fn the_members_screen_keeps_its_links_and_reads_the_member_it_changes() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "网站加登录" }));
    ok(&app, &builder(), "set_view", json!({ "name": "members", "title": "会员", "collection": "_members", "columns": ["name", "email"], "note": "精简" }));
    publish_all(&app);
    {
        let conn = app.conn();
        for i in 0..230 {
            conn.execute("INSERT INTO members(email, password_hash, name) VALUES (?1, 'x', ?2)", cms_harness::db::params![format!("m{i}@example.com"), format!("会员{i}")]).unwrap();
        }
        conn.execute("UPDATE members SET data = '{\"kind\":\"teacher\",\"class\":3}'", []).unwrap();
    }
    let s = admin_session(&app, "builder").await;
    // Its tabs, its pages and its search stay on this screen, with what was asked.
    let (_, _, page) = get_with(&app, "/admin/v/members?q=example", Some(&s.0)).await;
    let page = page.replace("&#x2f;", "/").replace("&amp;", "&");
    for link in ["href=\"/admin/v/members?status=active&q=example\"", "href=\"/admin/v/members?q=example&page=2\""] {
        assert!(page.contains(link), "{link}");
    }
    assert!(!page.contains("href=\"/admin/members"), "the old address forgets what was asked");

    // An attribute left out goes, for the first member and for the last alike.
    let ids: Vec<i64> = {
        let conn = app.conn();
        let mut q = conn.prepare("SELECT min(id) FROM members UNION ALL SELECT max(id) FROM members").unwrap();
        q.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    for id in ids {
        let (status, h, body) = post_form(&app, &format!("/admin/members/{id}/data"), Some(&s), &[("k", "kind"), ("v", "teacher")]).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
        assert_eq!(h["location"], "/admin/v/members", "back to the screen it was changed on");
        let data: String = app.conn().query_row("SELECT data FROM members WHERE id = ?1", [id], |r| r.get(0)).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&data).unwrap(), json!({ "kind": "teacher" }), "member {id}");
    }
}

#[tokio::test]
async fn a_text_from_a_record_is_saved_without_the_wrap_the_template_wrote_around_it() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({ "name": "areas", "title": "配送范围", "read": "public", "note": "n", "fields": [{ "name": "name", "title": "区域", "type": "text" }] }));
    ok(&app, &editor(), "create_record", json!({ "collection": "areas", "note": "n", "data": { "name": "城南" } }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "n",
        "content": "<!doctype html><html><head><title>t</title></head><body>{% for a in collection('areas') %}<h2>\n  {{ a.name }}\n</h2>{% endfor %}</body></html>" }));
    publish_all(&app);
    let s = admin_session(&app, "editor").await;
    // As the element held it: the line wrap and the indentation the file has around `{{ … }}`.
    post(&app, &s, "/admin/canvas/text", &[("src", "index.html#5"), ("text", "\n  城南新区\n"), ("was", "\n  城南\n")]).await;
    let rows = ok(&app, &reader(), "query_records", json!({ "collection": "areas" }));
    assert_eq!(rows["items"][0]["data"]["name"], "城南新区", "{rows}");
}
