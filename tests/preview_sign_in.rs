//! A page with its own sign-in, in the back office's preview: the admin is in from the start, as a stand-in who
//! has every role an 端 names, or as one of the system's people they picked; its functions run as them, as
//! trials that keep nothing; signing out shows the sign-in, and signing in (whatever is typed) lets them back.
mod common;
use common::*;
use serde_json::json;

#[tokio::test]
async fn the_preview_is_signed_in_as_a_stand_in_with_every_role() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(&app, &b, "set_end", json!({ "name": "shop", "title": "店", "enter": "members", "tags": ["销售", "仓库"], "note": "n" }));
    ok(&app, &b, "create_collection", json!({ "name": "things", "title": "东西", "note": "n", "fields": [{ "name": "title", "title": "名字", "type": "text" }] }));
    ok(&app, &b, "write_site_file", json!({ "path": "shop/_fn/me.js", "content": "export default function (req) { return { member: req.member, method: req.method } }", "note": "n" }));
    ok(&app, &b, "write_site_file", json!({ "path": "shop/_fn/add.js", "content": "export default function (req) { return { id: db.create('things', { title: req.body.title }) } }", "note": "n" }));
    let session = admin_session(&app, "builder").await;
    let cookie = session.0.clone();
    let base = preview_base(&app, &cookie).await;
    let me = || async { serde_json::from_str::<serde_json::Value>(&get_with(&app, &format!("{base}/shop/_fn/me"), None).await.2).unwrap() };

    assert_eq!(me().await["member"]["name"], "预览", "signed in from the start");
    post_json(&app, &format!("{base}/api/v1/members/logout"), None, json!({})).await;
    assert_eq!(me().await["member"], json!(null), "signed out on the page");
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
    // One of the system's people, picked in the workbench: the next preview is them, with their roles only.
    let id = ok(&app, &b, "create_member", json!({ "email": "lao", "password": "abc12345", "name": "老周", "end": "shop", "data": { "tag": "仓库" }, "note": "n" }))["id"].as_i64().unwrap();
    let (_, _, page) = get_with(&app, "/admin", Some(&cookie)).await;
    assert!(page.contains("name=\"as\" value=\"all\"") && page.contains(&format!("name=\"as\" value=\"{id}\"")), "the workbench offers them");
    assert_eq!(post_form(&app, "/admin/prefs", Some(&session), &[("as", &id.to_string())]).await.0, axum::http::StatusCode::SEE_OTHER);
    let base = preview_base(&app, &cookie).await;
    let m: serde_json::Value = serde_json::from_str(&get_with(&app, &format!("{base}/shop/_fn/me"), None).await.2).unwrap();
    assert_eq!((&m["member"]["name"], &m["member"]["tag"]), (&json!("老周"), &json!("仓库")), "{m}");
    assert_eq!(post_form(&app, "/admin/prefs", Some(&session), &[("as", "99999")]).await.0, axum::http::StatusCode::BAD_REQUEST, "only a person there is");
    assert_eq!(post_form(&app, "/admin/prefs", Some(&session), &[("as", "all")]).await.0, axum::http::StatusCode::SEE_OTHER);
    let base = preview_base(&app, &cookie).await;
    let m: serde_json::Value = serde_json::from_str(&get_with(&app, &format!("{base}/shop/_fn/me"), None).await.2).unwrap();
    assert_eq!(m["member"]["name"], "预览", "back to every role");
    // A role, picked in the workbench: a stand-in with that one role, to see what that role sees.
    let (_, _, page) = get_with(&app, "/admin", Some(&cookie)).await;
    assert!(page.contains("value=\"tag:销售\"") && page.contains("value=\"tag:仓库\""), "the workbench offers the roles");
    assert_eq!(post_form(&app, "/admin/prefs", Some(&session), &[("as", "tag:仓库")]).await.0, axum::http::StatusCode::SEE_OTHER);
    let base = preview_base(&app, &cookie).await;
    let m: serde_json::Value = serde_json::from_str(&get_with(&app, &format!("{base}/shop/_fn/me"), None).await.2).unwrap();
    assert_eq!((&m["member"]["tag"], &m["member"]["name"]), (&json!("仓库"), &json!("预览 · 仓库")), "{m}");
    assert_eq!(post_form(&app, "/admin/prefs", Some(&session), &[("as", "tag:会计")]).await.0, axum::http::StatusCode::BAD_REQUEST, "only a role the system has");
    // The site's own sign-in form, sent from the preview: in as the pick, back to the page it names.
    post_json(&app, &format!("{base}/api/v1/members/logout"), None, json!({})).await;
    assert_eq!(serde_json::from_str::<serde_json::Value>(&get_with(&app, &format!("{base}/shop/_fn/me"), None).await.2).unwrap()["member"], json!(null));
    let (status, headers, _) = post_form(&app, &format!("{base}/account/login"), None, &[("email", ""), ("password", ""), ("next", "/shop/")]).await;
    assert_eq!((status, headers[axum::http::header::LOCATION].to_str().unwrap()), (axum::http::StatusCode::SEE_OTHER, format!("{base}/shop/").as_str()));
    let m: serde_json::Value = serde_json::from_str(&get_with(&app, &format!("{base}/shop/_fn/me"), None).await.2).unwrap();
    assert_eq!(m["member"]["tag"], "仓库", "signed in again, as the pick");
    // Nobody signed in, picked in the workbench: the preview starts at the sign-in, to see and change it; signing
    // in on the page (whatever is typed) lets the admin in with every role, and the next preview starts out again.
    let (_, _, page) = get_with(&app, "/admin", Some(&cookie)).await;
    assert!(page.contains("name=\"as\" value=\"out\" aria-checked=\"false\""), "the workbench offers it");
    assert_eq!(post_form(&app, "/admin/prefs", Some(&session), &[("as", "out")]).await.0, axum::http::StatusCode::SEE_OTHER);
    let (_, _, page) = get_with(&app, "/admin", Some(&cookie)).await;
    assert!(page.contains("name=\"as\" value=\"out\" aria-checked=\"true\"") && page.contains("name=\"as\" value=\"all\" aria-checked=\"false\""), "and shows it picked");
    let base = preview_base(&app, &cookie).await;
    let me = || async { serde_json::from_str::<serde_json::Value>(&get_with(&app, &format!("{base}/shop/_fn/me"), None).await.2).unwrap() };
    assert_eq!(me().await["member"], json!(null), "signed out from the start");
    assert_eq!(get(&app, &format!("{base}/api/v1/members/me"), None).await.2["member"], json!(null));
    let (_, signed) = post_json(&app, &format!("{base}/api/v1/members/login"), None, json!({ "email": "", "password": "" })).await;
    assert_eq!(signed["member"]["tag"], "销售、仓库", "in with every role: {signed}");
    assert_eq!(me().await["member"]["name"], "预览");
    let base = preview_base(&app, &cookie).await;
    assert_eq!(serde_json::from_str::<serde_json::Value>(&get_with(&app, &format!("{base}/shop/_fn/me"), None).await.2).unwrap()["member"], json!(null), "the next preview starts out again");
    // A page in the frame asks before a JSON call (it is sandboxed): the preview says yes.
    let req = axum::http::Request::builder().method("OPTIONS").uri(format!("{base}/shop/_fn/add"));
    let (status, headers, _) = send(&app, req, None, axum::body::Body::empty()).await;
    assert_eq!((status, headers["access-control-allow-origin"].to_str().unwrap()), (axum::http::StatusCode::NO_CONTENT, "*"));
}

/// What a page asks the site's own API (its content, its search, its assistant) from the preview frame is
/// answered inside the preview: as whom the preview is seen as, the content of the drafts, and nothing is kept.
#[tokio::test]
async fn the_sites_own_api_answers_inside_the_preview() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(&app, &b, "set_end", json!({ "name": "shop", "title": "店", "enter": "members", "tags": ["销售"], "note": "n" }));
    ok(&app, &b, "create_collection", json!({ "name": "notices", "title": "通知", "read": "members", "create": "members", "note": "n", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    // A draft only: the live API has no such collection yet.
    ok(&app, &b, "create_record", json!({ "collection": "notices", "data": { "title": "还没发布的通知" }, "note": "n" }));
    assert_eq!(get(&app, "/api/v1/content/notices", None).await.0, axum::http::StatusCode::NOT_FOUND, "nothing of it is live");
    let session = admin_session(&app, "builder").await;
    let cookie = session.0.clone();
    let base = preview_base(&app, &cookie).await;

    // The stand-in is a member: they read the members' collection, as it is drafted.
    let (status, headers, list) = get(&app, &format!("{base}/api/v1/content/notices"), None).await;
    assert_eq!((status, list["total"].as_i64(), list["items"][0]["title"].as_str()), (axum::http::StatusCode::OK, Some(1), Some("还没发布的通知")), "{list}");
    assert_eq!(headers["access-control-allow-origin"], "*", "the frame is sandboxed: its request is cross-origin");
    let id = list["items"][0]["id"].as_i64().unwrap();
    assert_eq!(get(&app, &format!("{base}/api/v1/content/notices/{id}"), None).await.2["title"], "还没发布的通知");
    assert_eq!(get(&app, &format!("{base}/api/v1/content/notices/x"), None).await.0, axum::http::StatusCode::NOT_FOUND);
    // A related record is read as the list is: drafted, by the stand-in (whom a rule that asks who reads lets in).
    ok(&app, &b, "create_collection", json!({ "name": "teams", "title": "组", "read": "member.tag == '销售'", "note": "n", "fields": [{ "name": "title", "title": "名字", "type": "text" }] }));
    let team = ok(&app, &b, "create_record", json!({ "collection": "teams", "data": { "title": "销售组" }, "note": "n" }))["id"].clone();
    ok(&app, &b, "create_collection", json!({ "name": "duties", "title": "值班", "read": "members", "note": "n",
        "fields": [{ "name": "title", "title": "标题", "type": "text" }, { "name": "team", "title": "组", "type": "relation", "target": "teams" }] }));
    ok(&app, &b, "create_record", json!({ "collection": "duties", "data": { "title": "周一", "team": team }, "note": "n" }));
    let duties = get(&app, &format!("{base}/api/v1/content/duties?expand=team"), None).await.2;
    assert_eq!(duties["items"][0]["team"]["title"], "销售组", "{duties}");
    // Nothing changes in a preview, and what a page writes is answered and not kept.
    let (status, _, changes) = get(&app, &format!("{base}/api/v1/content/notices/changes?after=0"), None).await;
    assert_eq!((status, &changes["items"], &changes["more"]), (axum::http::StatusCode::OK, &json!([]), &json!(false)), "{changes}");
    let (status, made) = post_json(&app, &format!("{base}/api/v1/content/notices"), None, json!({ "title": "试" })).await;
    assert_eq!((status, &made["ok"], &made["preview"]), (axum::http::StatusCode::CREATED, &json!(true), &json!(true)), "{made}");
    assert_eq!(get(&app, &format!("{base}/api/v1/content/notices"), None).await.2["total"], 1, "a trial keeps nothing");
    // Its change stream opens (and stays quiet) instead of failing.
    let req = axum::http::Request::builder().uri(format!("{base}/api/v1/content/notices/changes/stream")).header("accept", "text/event-stream");
    let resp = tower::ServiceExt::oneshot(cms_harness::api::router(app.clone()), req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    assert_eq!((resp.status(), resp.headers()["content-type"].to_str().unwrap(), resp.headers()["access-control-allow-origin"].to_str().unwrap()), (axum::http::StatusCode::OK, "text/event-stream", "*"));
    // Search answers too; an assistant there is none of is not there, as on the live site.
    let (status, _, found) = get(&app, &format!("{base}/api/v1/search?q=%E9%80%9A%E7%9F%A5"), None).await;
    assert_eq!((status, found["items"].is_array()), (axum::http::StatusCode::OK, true), "{found}");
    assert_eq!(get(&app, &format!("{base}/api/v1/assistant"), None).await.0, axum::http::StatusCode::NOT_FOUND);
    // Signed out on the page, they are a visitor: the members' collection asks them to sign in.
    post_json(&app, &format!("{base}/api/v1/members/logout"), None, json!({})).await;
    assert_eq!(get(&app, &format!("{base}/api/v1/content/notices"), None).await.0, axum::http::StatusCode::UNAUTHORIZED);
    // The keyed API is not a page's to ask: it is not in the preview.
    assert_ne!(get(&app, &format!("{base}/api/v1/tools"), None).await.0, axum::http::StatusCode::OK);
    // The accounts are no collection of the content API, in the preview as live.
    post_json(&app, &format!("{base}/api/v1/members/login"), None, json!({})).await;
    assert_eq!(get(&app, &format!("{base}/api/v1/content/members"), None).await.0, axum::http::StatusCode::NOT_FOUND);

    // An admin with surfaces of their own is answered of the collections their surfaces show, and of no other.
    ok(&app, &b, "create_collection", json!({ "name": "ledgers", "title": "账", "read": "members", "note": "n", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    ok(&app, &b, "create_record", json!({ "collection": "ledgers", "data": { "title": "别的端的账" }, "note": "n" }));
    ok(&app, &b, "write_site_file", json!({ "path": "shop/index.html", "content": "<ul>{% for n in collection(\"notices\") %}<li>{{ n.title }}</li>{% endfor %}</ul>", "note": "n" }));
    assert_eq!(get(&app, &format!("{base}/api/v1/content/ledgers"), None).await.2["total"], 1, "the whole environment's admin reads it");
    let theirs = admin_session(&app, "editor").await;
    let id: i64 = app.ledger().conn().query_row("SELECT id FROM admins WHERE email = 'editor@test'", [], |r| r.get(0)).unwrap();
    cms_harness::auth::set_ends(&app.ledger().conn(), id, Some(&["shop".to_string()])).unwrap();
    let base = preview_base(&app, &theirs.0).await;
    assert_eq!(get(&app, &format!("{base}/api/v1/content/notices"), None).await.2["total"], 1, "their surface shows it");
    let (status, _, not_theirs) = get(&app, &format!("{base}/api/v1/content/ledgers"), None).await;
    let (_, _, none) = get(&app, &format!("{base}/api/v1/content/nothing"), None).await;
    assert_eq!((status, not_theirs["error"].as_str().map(|e| e.replace("ledgers", "nothing"))), (axum::http::StatusCode::NOT_FOUND, none["error"].as_str().map(String::from)), "answered as one there is none of");
    assert_eq!(get(&app, &format!("{base}/api/v1/content/members"), None).await.0, axum::http::StatusCode::NOT_FOUND);
}

/// A visitor's kept answer of the content API and the preview's reading of the drafts stay apart: the preview is
/// given no kept answer, and what it reads is kept for no visitor.
#[tokio::test]
async fn the_preview_neither_takes_nor_leaves_a_visitors_kept_answer() {
    let app = app();
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "文章", "read": "public", "note": "n", "fields": [{ "name": "title", "title": "标题", "type": "text" }] }));
    ok(&app, &b, "create_record", json!({ "collection": "posts", "data": { "title": "已发布" }, "note": "n" }));
    publish_all(&app);
    let read = |path: String| {
        let app = app.clone();
        async move {
            let (status, headers, list) = get(&app, &path, None).await;
            (status.as_u16(), headers.get("x-cms-cache").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default(), list["total"].as_i64())
        }
    };
    assert_eq!(read("/api/v1/content/posts".into()).await, (200, "miss".into(), Some(1)));
    assert_eq!(read("/api/v1/content/posts".into()).await, (200, "hit".into(), Some(1)));
    // A draft no visitor sees yet.
    ok(&app, &b, "create_record", json!({ "collection": "posts", "data": { "title": "草稿" }, "note": "n" }));
    let base = preview_base(&app, &admin_session(&app, "builder").await.0).await;
    assert_eq!(read(format!("{base}/api/v1/content/posts")).await, (200, String::new(), Some(2)), "the drafts, not the visitor's kept answer");
    assert_eq!(read(format!("{base}/api/v1/content/posts?limit=5")).await, (200, String::new(), Some(2)));
    assert_eq!(read("/api/v1/content/posts?limit=5".into()).await, (200, "miss".into(), Some(1)), "the preview left no answer behind");
    assert_eq!(read("/api/v1/content/posts".into()).await.2, Some(1));
}
