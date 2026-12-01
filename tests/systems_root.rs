//! Only system `site` answers `/`: another system is its data and its named 端, with no "网站" of its own. Not in
//! its back office (no root 端, no root people or basics), not in its preview (it opens on its first 端, or says
//! there is none yet), and not by tool (no 端 with the empty name, no file outside its 端' folders).
mod common;

use axum::http::StatusCode;
use cms_harness::Shared;
use common::*;
use serde_json::json;

/// A zip holding `index.html` alone.
const ZIP_ROOT: &str = "UEsDBBQAAAAAAC16gV1SQcz9CgAAAAoAAAAKAAAAaW5kZXguaHRtbDxoMT54PC9oMT5QSwECFAMUAAAAAAAteoFdUkHM/QoAAAAKAAAACgAAAAAAAAAAAAAAgAEAAAAAaW5kZXguaHRtbFBLBQYAAAAAAQABADgAAAAyAAAAAAA=";

fn on_b(app: &Shared) {
    ok(app, &builder(), "create_system", json!({"name": "b", "title": "系统乙", "note": "x"}));
    ok(app, &builder(), "set_member_login", json!({"system": "b", "enabled": true, "note": "x"}));
}

#[tokio::test]
async fn another_system_has_no_site_of_its_own_by_tool() {
    let app = app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    on_b(&app);
    let b = |args: serde_json::Value| {
        let mut a = args;
        a["system"] = json!("b");
        a
    };
    // Nothing listed but its own 端, and none yet.
    assert!(ok(&app, &reader(), "list_ends", b(json!({}))).as_array().unwrap().is_empty());
    assert_eq!(ok(&app, &reader(), "list_ends", json!({}))[0]["name"], "", "the site's own is `site`'s");
    // No 端 with the empty name, no root file, no root account, no root check or wrap.
    for (tool, args) in [
        ("set_end", json!({"name": "", "title": "网站", "note": "x"})),
        ("write_site_file", json!({"path": "index.html", "content": "<h1>x</h1>", "note": "x"})),
        ("write_site_file", json!({"path": "bend/index.html", "content": "<h1>x</h1>", "note": "x"})),
        ("upload_site_bundle", json!({"zip_base64": ZIP_ROOT, "note": "x"})),
        ("wrap_project", json!({"end": "", "zip_base64": ZIP_ROOT, "note": "x"})),
        ("check_end", json!({"end": ""})),
    ] {
        let e = err(&app, &builder(), tool, b(args));
        assert!(e.contains("网站本身") && e.contains("set_end"), "{tool}: {e}");
    }
    // Inside an 端 it all works.
    ok(&app, &builder(), "set_end", b(json!({"name": "bend", "title": "乙端", "note": "x"})));
    ok(&app, &builder(), "write_site_file", b(json!({"path": "bend/index.html", "content": "<h1>乙</h1>", "note": "x"})));
    ok(&app, &builder(), "edit_site_file", b(json!({"path": "bend/index.html", "find": "乙", "replace": "乙的页面", "note": "x"})));
    ok(&app, &builder(), "create_member", b(json!({"end": "bend", "email": "a@b.test", "password": "long-enough-1", "note": "x"})));
    assert!(err(&app, &builder(), "write_site_file", b(json!({"path": "about.html", "content": "x", "note": "x"}))).contains("“about.html”不在任何端的文件夹里"));
    // The system's back end has a folder of its own at the root, in no 端 and never served.
    ok(&app, &builder(), "write_site_file", b(json!({"path": "_server/routes.json", "content": "[]", "note": "x"})));
    assert!(err(&app, &builder(), "write_site_file", b(json!({"path": "_serverx/a.json", "content": "{}", "note": "x"}))).contains("不在任何端"));
    ok(&app, &builder(), "write_site_file", json!({"path": "_server/secret.json", "content": "{\"secret\": 1}", "note": "x"}));
    ok(&app, &builder(), "publish", json!({"note": "x"}));
    let (s, _, body) = get_with(&app, "/_server/secret.json", None).await;
    assert!(s == StatusCode::NOT_FOUND && !body.contains("secret"), "{s} {body}");
    assert_eq!(ok(&app, &reader(), "list_ends", json!({}))[0]["files"], 0, "the back end's folder is not the site's own");
    assert_eq!(cms_harness::ends::list(&app.system("b").unwrap().read(), "", &|n| format!("/{n}/"), false).unwrap().as_array().unwrap().len(), 1);
    // `site` keeps its own.
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": "<h1>首页</h1>", "note": "x"}));
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "x"}));
    ok(&app, &builder(), "create_member", json!({"email": "a@site.test", "password": "long-enough-1", "note": "x"}));
}

#[tokio::test]
async fn another_system_has_no_site_of_its_own_in_the_back_office() {
    let app = app();
    let s = admin_session(&app, "builder").await;
    on_b(&app);
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "x"}));
    let (cookie, csrf) = (s.0.clone(), s.1.clone());
    let b = format!("{cookie}; hc_system=b");
    // `site` has the site's own basics and people.
    let (_, _, page) = get_with(&app, "/admin", Some(&cookie)).await;
    assert!(page.contains("href=\"/admin/basics\""), "{page}");
    // B with no 端 yet: the preview says so and how to make one; no page of the site's own.
    let (s, _, page) = get_with(&app, "/admin?system=b", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert!(page.contains("这个系统还没有端") && page.contains("href=\"/admin/new/end\""), "{page}");
    assert!(!page.contains("data-frame=\"draft\"") && !page.contains("href=\"/admin/basics\""), "{page}");
    // Its people are the system's, one list for all its 端: their page is B's own.
    assert!(page.contains("href=\"/admin/people\""), "{page}");
    assert_eq!(get_with(&app, "/admin/people", Some(&b)).await.0, StatusCode::OK);
    for path in ["/admin/basics", "/admin/assistant"] {
        assert_eq!(get_with(&app, path, Some(&b)).await.0, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(get_with(&app, path, Some(&cookie)).await.0, StatusCode::OK, "{path} is site's");
    }
    // A page made by hand outside an 端 is refused.
    let (s, _, body) = post_form_with(&app, "/admin/pages/new", Some(&(b.clone(), csrf.clone())), &[("title", "关于"), ("address", "/about")], &[("x-hc-fetch", "1")]).await;
    assert!(s.is_client_error() && body.contains("不在任何端的文件夹里"), "{s} {body}");
    // With an 端, the preview opens on it.
    ok(&app, &builder(), "set_end", json!({"system": "b", "name": "bend", "title": "乙端", "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"system": "b", "path": "bend/index.html", "content": "<h1>乙的页面</h1>", "note": "x"}));
    let (_, _, page) = get_with(&app, "/admin", Some(&b)).await;
    assert!(frame_src(&page, "draft").ends_with("/bend/"), "{}", frame_src(&page, "draft"));
    assert!(!page.contains("这个系统还没有端") && page.contains("href=\"/admin/e/bend/basics\"") && !page.contains("href=\"/admin/basics\""), "{page}");
    let (s, _, body) = post_form_with(&app, "/admin/pages/new", Some(&(b, csrf)), &[("title", "帮助"), ("address", "/bend/help")], &[("x-hc-fetch", "1")]).await;
    assert!(s.is_success() || s.is_redirection(), "{s} {body}");
}
