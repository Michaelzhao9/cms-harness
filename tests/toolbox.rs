//! Every tool by hand: what the assistant does through tools, a person does through the forms at /admin/tools.
mod common;
use axum::http::StatusCode;
use common::*;
use serde_json::json;

#[tokio::test]
async fn a_person_does_by_hand_what_the_assistant_does_through_tools() {
    let app = app();
    let s = admin_session(&app, "builder").await;

    // The page lists the tools, each a form made from its schema.
    let (status, _, page) = get_with(&app, "/admin/tools?tool=set_end&name=teacher", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK);
    for has in ["id=\"t-set_end\" name=\"tool\" open", "name=\"f.enter\"", "value=\"teacher\"", "id=\"t-create_collection\"", "id=\"t-set_timer\""] {
        assert!(page.contains(has), "{has}");
    }
    assert!(!page.contains("id=\"t-wrap_project\""), "uploads have forms of their own");

    // A tick is read as a yes: member accounts go on, which a surface for members needs.
    let (status, _, page) = post_form(&app, "/admin/tools/set_member_login", Some(&s), &[("f.enabled", "false"), ("f.enabled", "true"), ("f.note", "手动")]).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    // A surface, made by hand: a draft like the assistant's.
    let (status, _, page) = post_form(&app, "/admin/tools/set_end", Some(&s), &[("f.name", "teacher"), ("f.title", "老师端"), ("f.enter", "members"), ("f.note", "手动")]).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("做完了，结果在下面。"), "{page}");
    let ends = ok(&app, &reader(), "list_ends", json!({}));
    assert!(ends.to_string().contains("老师端"), "{ends}");

    // A collection, its fields given as JSON.
    let fields = r#"[{"name": "title", "title": "标题", "type": "text", "required": true}]"#;
    let (status, _, page) = post_form(&app, "/admin/tools/create_collection", Some(&s), &[("f.name", "notes"), ("f.title", "便签"), ("f.fields", fields), ("f.note", "手动")]).await;
    assert_eq!(status, StatusCode::OK, "{page}");

    // What a tool refuses is said on the form, with what was typed still in it.
    let (status, _, page) = post_form(&app, "/admin/tools/create_collection", Some(&s), &[("f.name", "bad name"), ("f.title", "x"), ("f.fields", "[oops"), ("f.note", "手动")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(page.contains("要填 JSON") && page.contains("value=\"bad name\""), "{page}");
}

#[tokio::test]
async fn a_file_written_by_hand_is_a_hand_edit_that_can_be_taken_back() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>旧</h1>", "note": "站点" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;

    // The source of the page being looked at opens ready to edit.
    let (status, headers, _) = get_with(&app, "/admin/source?p=/", Some(&s.0)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let to = headers["location"].to_str().unwrap().to_string();
    assert!(to.starts_with("/admin/tools?tool=write_site_file&path=index%2Ehtml"), "{to}");
    let (_, _, page) = get_with(&app, &to, Some(&s.0)).await;
    assert!(page.contains("&lt;h1&gt;旧&lt;&#x2f;h1&gt;"), "{page}");

    let (status, _, page) = post_form(&app, "/admin/tools/write_site_file", Some(&s), &[("f.path", "index.html"), ("f.content", "<h1>新</h1>\r\n"), ("f.note", "手动")]).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let (_, _, list) = get_with(&app, "/admin/hand", Some(&s.0)).await;
    assert!(list.contains("改了源码") && list.contains("index.html"), "{list}");
    let id = list.split("data-hand-undo=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let (status, _, body) = post_form(&app, &format!("/admin/hand/{id}/undo"), Some(&s), &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ok(&app, &reader(), "get_site_file", json!({ "path": "index.html" }))["status"], "published");
}

#[tokio::test]
async fn the_forms_run_as_the_admin_and_no_further() {
    let app = app();
    let builder = admin_session(&app, "builder").await;
    let editor = admin_session(&app, "editor").await;
    // An editor's page has the tools an editor may use, and a tool beyond the role is not run.
    let (_, _, page) = get_with(&app, "/admin/tools", Some(&editor.0)).await;
    assert!(page.contains("id=\"t-create_record\"") && !page.contains("id=\"t-create_collection\""), "structure is a builder's");
    let (status, _, _) = post_form(&app, "/admin/tools/set_end", Some(&editor), &[("f.name", "x"), ("f.note", "n")]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Nothing runs without the session's token, or without a session.
    let forged = (builder.0.clone(), "0".repeat(64));
    let (status, _, _) = post_form(&app, "/admin/tools/set_end", Some(&forged), &[("f.name", "x"), ("f.note", "n")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = get_with(&app, "/admin/tools", None).await;
    assert_ne!(status, StatusCode::OK);
    assert!(ok(&app, &reader(), "list_ends", json!({})).to_string().matches("\"name\"").count() <= 1, "no surface was made");
}

#[tokio::test]
async fn a_link_opens_a_form_and_names_what_it_is_about_but_writes_nothing_into_it() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    // A link someone left in the site's content: one press of the button would otherwise run it as written.
    let (_, _, page) = get_with(&app, "/admin/tools?tool=write_site_file&path=index.html&content=PLANTED&note=PLANTED", Some(&s.0)).await;
    assert!(page.contains("id=\"t-write_site_file\" name=\"tool\" open") && page.contains("value=\"index.html\""), "{page}");
    assert!(!page.contains("PLANTED"), "what to write and why are the person's to type");
    let (_, _, page) = get_with(&app, "/admin/tools?tool=publish&note=PLANTED", Some(&s.0)).await;
    assert!(!page.contains("PLANTED"));
}
