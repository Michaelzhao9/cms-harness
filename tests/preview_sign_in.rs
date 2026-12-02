//! A page with its own sign-in, in the back office's preview: pressing its sign-in lets the admin in as a stand-in
//! who has every role an 端 names, whatever is typed; its functions run as that stand-in, as trials that keep
//! nothing; signing out lets go. Nothing of it is a real account.
mod common;
use common::*;
use serde_json::json;

#[tokio::test]
async fn the_preview_signs_in_as_a_stand_in_with_every_role() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(&app, &b, "set_end", json!({ "name": "shop", "title": "店", "enter": "members", "tags": ["销售", "仓库"], "note": "n" }));
    ok(&app, &b, "create_collection", json!({ "name": "things", "title": "东西", "note": "n", "fields": [{ "name": "title", "title": "名字", "type": "text" }] }));
    ok(&app, &b, "write_site_file", json!({ "path": "shop/_fn/me.js", "content": "export default function (req) { return { member: req.member, method: req.method } }", "note": "n" }));
    ok(&app, &b, "write_site_file", json!({ "path": "shop/_fn/add.js", "content": "export default function (req) { return { id: db.create('things', { title: req.body.title }) } }", "note": "n" }));
    let (cookie, _) = admin_session(&app, "builder").await;
    let base = preview_base(&app, &cookie).await;
    let me = || async { serde_json::from_str::<serde_json::Value>(&get_with(&app, &format!("{base}/shop/_fn/me"), None).await.2).unwrap() };

    assert_eq!(me().await["member"], json!(null), "not signed in yet");
    assert_eq!(post_json(&app, &format!("{base}/api/v1/members/me"), None, json!({})).await.0, axum::http::StatusCode::NOT_FOUND, "me is read, not posted");
    // Signing in with nothing typed lets the admin in.
    let (status, signed) = post_json(&app, &format!("{base}/api/v1/members/login"), None, json!({ "email": "", "password": "" })).await;
    assert_eq!((status, &signed["ok"], &signed["member"]["name"]), (axum::http::StatusCode::OK, &json!(true), &json!("预览")), "{signed}");
    let m = me().await;
    assert_eq!((&m["member"]["name"], &m["member"]["tag"], &m["member"]["id"]), (&json!("预览"), &json!("销售、仓库"), &json!(0)), "{m}");
    let (_, _, who) = get(&app, &format!("{base}/api/v1/members/me"), None).await;
    assert_eq!(who["member"]["name"], "预览", "{who}");
    // A function that writes runs as a trial: it answers, and nothing is kept.
    let (status, added) = post_json(&app, &format!("{base}/shop/_fn/add"), None, json!({ "title": "试" })).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{added}");
    assert_eq!(ok(&app, &reader(), "query_records", json!({ "collection": "things" }))["total"], 0, "a trial keeps nothing");
    // Another account action is not in the preview; the live sign-in is untouched.
    assert_eq!(post_json(&app, &format!("{base}/api/v1/members/password"), None, json!({})).await.0, axum::http::StatusCode::NOT_FOUND);
    assert_ne!(post_json(&app, "/api/v1/members/login", None, json!({ "email": "", "password": "" })).await.0, axum::http::StatusCode::OK, "only the preview lets anyone in");
    // Signing out lets go.
    post_json(&app, &format!("{base}/api/v1/members/logout"), None, json!({})).await;
    assert_eq!(me().await["member"], json!(null));
    // A page in the frame asks before a JSON call (it is sandboxed): the preview says yes.
    let req = axum::http::Request::builder().method("OPTIONS").uri(format!("{base}/shop/_fn/add"));
    let (status, headers, _) = send(&app, req, None, axum::body::Body::empty()).await;
    assert_eq!((status, headers["access-control-allow-origin"].to_str().unwrap()), (axum::http::StatusCode::NO_CONTENT, "*"));
}
