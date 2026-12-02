//! An account deleted for good: by the admin's tool, on the people page, and by a function of the system's own
//! (a "delete my account" a front end offers). Who it was can no longer sign in; what they made stays.
mod common;
use axum::http::StatusCode;
use common::*;
use serde_json::json;

fn write(app: &cms_harness::Shared, path: &str, content: &str) {
    // A back end's addresses are written with their description: no release adds one without it.
    if path == "_server/routes.json" {
        return write_routes(app, "site", content);
    }
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
}

fn people(app: &cms_harness::Shared) -> Vec<String> {
    let found = ok(app, &builder(), "list_members", json!({}));
    found["items"].as_array().unwrap().iter().map(|m| m["email"].as_str().unwrap().to_string()).collect()
}

fn member(app: &cms_harness::Shared, email: &str) -> i64 {
    ok(app, &builder(), "create_member", json!({ "email": email, "password": "secret1", "name": email, "note": "t" }))["id"].as_i64().unwrap()
}

#[tokio::test]
async fn an_account_is_deleted_for_good_and_what_it_made_stays() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "t" }));
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "笔记", "read": "public", "create": "members", "note": "t", "fields": [{ "name": "text", "title": "内容", "type": "text" }] }));
    write(&app, "_server/_fn/login.js", r#"export default (req) => ({ token: members.login(req.body.email, "secret1").token })"#);
    write(&app, "_server/_fn/me.js", r#"export default (req) => { const me = members.session(req.query.t); return me ? { id: me.id } : reply(401, { error: "nobody" }); }"#);
    write(&app, "_server/_fn/note.js", r#"export default (req) => ({ id: db.create("notes", { text: "安写的" }, { owner: Number(req.query.owner) }) })"#);
    write(&app, "_server/routes.json", r#"[{"method": "POST", "path": "/login", "fn": "login"}, {"path": "/me", "fn": "me"}, {"method": "POST", "path": "/note", "fn": "note"}]"#);
    publish_all(&app);
    let (ann, bob) = (member(&app, "ann@test.com"), member(&app, "bob@test.com"));
    let token = post_json(&app, "/login", None, json!({ "email": "ann@test.com" })).await.1["token"].as_str().unwrap().to_string();
    let note = post_json(&app, &format!("/note?owner={ann}"), None, json!({})).await.1;
    assert!(note["id"].is_i64(), "{note}");
    assert_eq!(get(&app, &format!("/me?t={token}"), None).await.0, StatusCode::OK);

    // Only the account that is meant: the number and the name must agree.
    let e = err(&app, &builder(), "delete_member", json!({ "id": ann, "confirm": "bob@test.com", "note": "删" }));
    assert!(e.contains("没有删") && people(&app).len() == 2, "{e}");
    let gone = ok(&app, &builder(), "delete_member", json!({ "id": ann, "confirm": "Ann@Test.com", "note": "删" }));
    assert_eq!((&gone["deleted"], &gone["email"]), (&json!(ann), &json!("ann@test.com")));
    assert_eq!(people(&app), ["bob@test.com"]);
    // Signed out where they were signed in, and never in again.
    assert_eq!(get(&app, &format!("/me?t={token}"), None).await.0, StatusCode::UNAUTHORIZED);
    assert_ne!(post_json(&app, "/login", None, json!({ "email": "ann@test.com" })).await.0, StatusCode::OK);
    assert!(err(&app, &builder(), "delete_member", json!({ "id": ann, "confirm": "ann@test.com", "note": "删" })).contains("没有编号"));
    // What they made is still there, and their number is nobody else's: the next account gets a new one.
    let kept = ok(&app, &builder(), "get_record", json!({ "id": note["id"], "live": true }));
    assert_eq!(kept["data"]["text"], "安写的", "{kept}");
    assert!(member(&app, "ann@test.com") > bob, "the same name may sign up again, as someone new");
}

#[tokio::test]
async fn a_function_deletes_an_account_of_its_own_system_and_the_people_page_asks_first() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "t" }));
    write(&app, "_server/_fn/leave.js", r#"
export default function (req) {
  const { token, member } = members.login(req.body.email, req.body.password);
  const gone = members.delete(member.id);
  return { gone: gone.email, again: members.get(member.id) };
}
"#);
    write(&app, "_server/routes.json", r#"[{"method": "DELETE", "path": "/api/me", "fn": "leave"}]"#);
    publish_all(&app);
    let (_ann, bob) = (member(&app, "ann@test.com"), member(&app, "bob@test.com"));
    // "Delete my account", as a front end offers it.
    let req = axum::http::Request::delete("/api/me").header(axum::http::header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(json!({ "email": "ann@test.com", "password": "secret1" }).to_string())).unwrap();
    let resp = tower::ServiceExt::oneshot(cms_harness::api::router(app.clone()), req).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&http_body_util::BodyExt::collect(resp.into_body()).await.unwrap().to_bytes()).unwrap();
    assert_eq!(body, json!({ "gone": "ann@test.com", "again": null }));
    assert_eq!(people(&app), ["bob@test.com"]);

    // On the people page: said what it means, then done with one press.
    let s = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/people", Some(&s.0)).await;
    assert!(page.contains(&format!("/admin/people/{bob}/delete")) && page.contains("再也登录不了"), "the page offers it and says what it does");
    let (status, _, _) = post_form(&app, &format!("/admin/people/{bob}/delete"), Some(&s), &[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(people(&app).is_empty());
    // Without the session's token nothing is deleted.
    let carl = member(&app, "carl@test.com");
    let (status, _, _) = post_form(&app, &format!("/admin/people/{carl}/delete"), None, &[]).await;
    assert_ne!(status, StatusCode::SEE_OTHER);
    assert_eq!(people(&app), ["carl@test.com"]);
}
