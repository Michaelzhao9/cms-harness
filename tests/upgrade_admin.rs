//! Who may rehearse, switch and go back: a builder who manages the whole environment, signed in in a browser,
//! with the session's token on the form. Nobody else, and no API key. The assistant has the one tool that
//! rehearses, and only when it speaks for such a builder.
mod common;
use axum::http::StatusCode;
use cms_harness::auth::{Actor, Scope};
use common::*;
use serde_json::json;

const POSTS: [&str; 3] = ["/admin/upgrade/rehearse", "/admin/upgrade/switch", "/admin/upgrade/back"];

#[tokio::test]
async fn only_a_builder_of_the_whole_environment_starts_them() {
    let app = app();
    let builder = admin_session(&app, "builder").await;
    let editor = admin_session(&app, "editor").await;
    for path in POSTS {
        let (status, _, said) = post_form(&app, path, Some(&editor), &[("version", "99.0.0"), ("confirm", "yes")]).await;
        assert!(status == StatusCode::FORBIDDEN && said.contains("搭建者"), "{path}: {status} {said}");
        // The session's token is asked for, as on every form of the admin.
        let (status, _, _) = post_form(&app, path, Some(&(builder.0.clone(), "not-the-token".into())), &[("version", "99.0.0"), ("confirm", "yes")]).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        // Signed in to nothing: sent to the login page, whatever key comes along.
        let key = key(&app, &[Scope::Write, Scope::Structure, Scope::Publish]);
        let (status, _) = post_json(&app, path, Some(&key), json!({ "version": "99.0.0", "confirm": "yes" })).await;
        assert!(status == StatusCode::SEE_OTHER || status == StatusCode::UNAUTHORIZED, "{path}: {status}");
    }
    assert_eq!(get_with(&app, "/admin/upgrade/report", Some(&editor.0)).await.0, StatusCode::FORBIDDEN);

    // A builder who was given surfaces manages those, not the environment.
    let (status, _, page) = get_with(&app, "/admin/upgrade/report", Some(&builder.0)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    // (To them the admin answers for what is the whole environment's as for what is not there.)
    app.conn().execute("UPDATE admins SET ends = '[\"shop\"]' WHERE email = 'builder@test'", []).unwrap();
    let refused = |status: StatusCode| status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND;
    assert!(refused(get_with(&app, "/admin/upgrade/report", Some(&builder.0)).await.0));
    for path in POSTS {
        assert!(refused(post_form(&app, path, Some(&builder), &[("version", "99.0.0"), ("confirm", "yes")]).await.0), "{path}");
    }
}

#[tokio::test]
async fn the_report_says_where_things_stand_and_what_is_refused_says_why() {
    let app = app();
    let builder = admin_session(&app, "builder").await;
    let me = env!("CARGO_PKG_VERSION");
    let (status, _, page) = get_with(&app, "/admin/upgrade/report", Some(&builder.0)).await;
    let now: serde_json::Value = serde_json::from_str(&page).unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(now, json!({ "current": me, "installed": me, "rehearsing": null, "report": null, "back": [], "floor": null, "bad": [] }));

    // Nothing to rehearse or switch to: each says so, and starts nothing.
    let (status, _, said) = post_form(&app, "/admin/upgrade/rehearse", Some(&builder), &[("version", "99.0.0")]).await;
    assert!(status == StatusCode::CONFLICT && said.contains("99.0.0"), "a version that was never kept: {status} {said}");
    let (status, _, said) = post_form(&app, "/admin/upgrade/rehearse", Some(&builder), &[("version", "../x")]).await;
    assert!(status == StatusCode::CONFLICT && said.contains("版本号"), "{status} {said}");
    let (status, _, said) = post_form(&app, "/admin/upgrade/switch", Some(&builder), &[("version", "99.0.0")]).await;
    assert!(status == StatusCode::CONFLICT && said.contains("确认"), "{status} {said}");
    let (_, _, page) = get_with(&app, "/admin/upgrade/report", Some(&builder.0)).await;
    assert!(page.contains("\"rehearsing\":null"), "{page}");
}

#[tokio::test]
async fn the_assistant_rehearses_for_such_a_builder_and_a_key_does_not() {
    let app = app();
    let by_key = Actor { name: "key".into(), scopes: vec![Scope::Read, Scope::Write, Scope::Structure, Scope::Publish], admin: false, ends: None };
    assert!(err(&app, &by_key, "rehearse_upgrade", json!({ "version": "99.0.0" })).contains("不能演练"));
    let scoped = Actor { ends: Some(vec!["shop".into()]), ..builder() };
    assert!(err(&app, &scoped, "rehearse_upgrade", json!({ "version": "99.0.0" })).contains("不能演练"));
    assert!(err(&app, &editor(), "rehearse_upgrade", json!({ "version": "99.0.0" })).contains("structure"), "an editor changes no structure");
    // For the builder it gets as far as the version, which is not kept here.
    assert!(err(&app, &builder(), "rehearse_upgrade", json!({ "version": "99.0.0" })).contains("99.0.0"));
    assert!(cms_harness::rehearse::busy().is_none(), "nothing was left under way");

    // Listed where it can be called: in the chat of such a builder, not for a key.
    let offered = |actor: &Actor| cms_harness::chat::chat_tools(actor).iter().any(|t| t.name == "rehearse_upgrade");
    assert!(offered(&builder()) && !offered(&scoped) && !offered(&editor()));
    let key = key(&app, &[Scope::Write, Scope::Structure, Scope::Publish]);
    let (status, _, listed) = get(&app, "/api/v1/tools", Some(&key)).await;
    let names: Vec<&str> = listed["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(status == StatusCode::OK && names.contains(&"check_page") && !names.contains(&"rehearse_upgrade"), "{names:?}");
    let (status, said) = post_json(&app, "/api/v1/tools/rehearse_upgrade", Some(&key), json!({ "version": "99.0.0" })).await;
    assert!(status == StatusCode::BAD_REQUEST && said.to_string().contains("不能演练"), "{status} {said}");
}
