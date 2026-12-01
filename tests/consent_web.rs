//! The person's side: a request is a card in the chat and a row on the publish page; saying yes publishes it as
//! them, "yes, and from now on" sets a standing approval for their conversation, and they can take it back.

mod common;

use cms_harness::requests;
use common::*;
use serde_json::json;

fn requested(app: &cms_harness::Shared, origin: &str) -> (i64, i64) {
    news(app);
    publish_all(app);
    let id = ok(app, &builder(), "create_record", json!({"collection": "news", "data": {"title": "a", "slug": "a"}, "note": "x"}))["id"].as_i64().unwrap();
    let rid = requests::create(&app.conn(), &app.ledger().read(), &builder(), &[format!("record:{id}")], "加一条", origin).unwrap();
    (id, rid)
}

fn token_hash(app: &cms_harness::Shared, cookie: &str) -> String {
    let mut h = axum::http::HeaderMap::new();
    h.insert(axum::http::header::COOKIE, cookie.parse().unwrap());
    cms_harness::web::session::from_cookie(&app.ledger().conn(), &h).unwrap().token_hash
}

#[tokio::test]
async fn yes_publishes_it_as_the_person_who_said_it() {
    let app = app();
    let session = admin_session(&app, "builder").await;
    let (_, rid) = requested(&app, "chat:someone");
    let (status, _, _) = post_form(&app, &format!("/admin/requests/{rid}/approve"), Some(&session), &[]).await;
    assert_eq!(status, axum::http::StatusCode::SEE_OTHER);
    let r = requests::get(&app.conn(), rid).unwrap().unwrap();
    assert_eq!((r.status.as_str(), r.decided_by.as_deref()), ("approved", Some("builder@test")));
}

#[tokio::test]
async fn a_form_without_its_token_is_refused() {
    let app = app();
    let (cookie, _) = admin_session(&app, "builder").await;
    let (_, rid) = requested(&app, "chat:someone");
    let (status, _, _) = post_form(&app, &format!("/admin/requests/{rid}/approve"), Some(&(cookie, "wrong".into())), &[]).await;
    assert_ne!(status, axum::http::StatusCode::SEE_OTHER);
    assert_eq!(requests::get(&app.conn(), rid).unwrap().unwrap().status, "pending");
}

#[tokio::test]
async fn yes_and_from_now_on_sets_a_standing_approval_for_that_conversation_only() {
    let app = app();
    let session = admin_session(&app, "builder").await;
    let mine = token_hash(&app, &session.0);
    let (_, rid) = requested(&app, &format!("chat:{mine}"));
    post_form(&app, &format!("/admin/requests/{rid}/approve"), Some(&session), &[("keep", "1")]).await;
    assert_eq!(app.chat.get(&mine).approval, Some(cms_harness::chat::Approval::Button));
    assert!(app.chat.get(&mine).notices.iter().any(|n| n.contains(&format!("#{rid}"))), "the model is told");
    post_form(&app, "/admin/chat/approval/revoke", Some(&session), &[]).await;
    assert_eq!(app.chat.get(&mine).approval, None);
}

#[tokio::test]
async fn no_leaves_the_drafts_and_the_model_is_told() {
    let app = app();
    let session = admin_session(&app, "builder").await;
    let mine = token_hash(&app, &session.0);
    let (_, rid) = requested(&app, &format!("chat:{mine}"));
    post_form(&app, &format!("/admin/requests/{rid}/decline"), Some(&session), &[]).await;
    assert_eq!(requests::get(&app.conn(), rid).unwrap().unwrap().status, "declined");
    assert!(app.chat.get(&mine).notices.iter().any(|n| n.contains("没有同意")));
}

#[tokio::test]
async fn the_publish_page_lists_what_waits_for_a_yes() {
    let app = app();
    let session = admin_session(&app, "builder").await;
    let (_, rid) = requested(&app, "routine:daily");
    let (_, _, page) = get_with(&app, "/admin/publish", Some(&session.0)).await;
    assert!(page.contains(&format!("/admin/requests/{rid}/approve")), "{page}");
    assert!(page.contains("加一条"));
}

#[tokio::test]
async fn an_editor_saying_yes_to_structure_is_told_why_not() {
    let app = app();
    let session = admin_session(&app, "editor").await;
    news(&app);
    let rid = requests::create(&app.conn(), &app.ledger().read(), &builder(), &["collection:news".to_string()], "新集合", "chat:x").unwrap();
    let (status, _, body) = post_form(&app, &format!("/admin/requests/{rid}/approve"), Some(&session), &[]).await;
    assert!(status != axum::http::StatusCode::SEE_OTHER || body.contains("权限"), "{status} {body}");
    assert_eq!(requests::get(&app.conn(), rid).unwrap().unwrap().status, "pending");
}
