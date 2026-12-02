//! The back office's one page for a surface's assistant: the model's address, key and name. Who may open it,
//! what saving checks, that the key is never shown or kept as it is, and the two lines that say whether the
//! surface is ready. The model service is a stand-in on this machine.
mod common;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use cms_harness::auth;
use common::assistant::*;
use common::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// A service that speaks the OpenAI-compatible chat API and takes one key.
async fn chat(State(seen): State<Seen>, headers: HeaderMap, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let key = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    seen.lock().unwrap().push((key.clone(), body.clone()));
    if key != format!("Bearer {KEY}") {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "Incorrect API key provided" } })));
    }
    if body["model"] != "shelf-model" {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": { "message": "The model does not exist" } })));
    }
    (StatusCode::OK, Json(json!({ "choices": [{ "finish_reason": "stop", "message": { "role": "assistant", "content": "好" } }], "usage": { "prompt_tokens": 2, "completion_tokens": 1 } })))
}

async fn service() -> (String, Seen) {
    let seen: Seen = Default::default();
    let router = Router::new().route("/v1/chat/completions", post(chat)).with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (base, seen)
}

type Session = (String, String);

async fn account(app: &cms_harness::Shared, email: &str, role: &str, ends: Option<&[&str]>) -> Session {
    auth::create_admin(&app.ledger().conn(), email, role, Some("secret-pass")).unwrap();
    if let Some(list) = ends {
        let id: i64 = app.ledger().conn().query_row("SELECT id FROM admins WHERE email = ?1", [email], |r| r.get(0)).unwrap();
        auth::set_ends(&app.ledger().conn(), id, Some(&list.iter().map(|s| s.to_string()).collect::<Vec<_>>())).unwrap();
    }
    let (status, headers, body) = post_form(app, "/admin/login", None, &[("email", email), ("password", "secret-pass")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "login failed: {body}");
    let cookie = headers[axum::http::header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let mut h = HeaderMap::new();
    h.insert(axum::http::header::COOKIE, cookie.parse().unwrap());
    let csrf = cms_harness::web::session::from_cookie(&app.ledger().conn(), &h).unwrap().csrf;
    (cookie, csrf)
}

fn nav_of(page: &str) -> &str {
    &page[page.find("<nav class=\"nav\"").expect("a sidebar")..page.find("</nav>").unwrap()]
}

fn row(app: &cms_harness::Shared, surface: &str) -> Option<String> {
    use cms_harness::db::OptionalExtension;
    app.conn().query_row("SELECT base_url || ' ' || model || ' ' || coalesce(api_key_sealed, '') FROM surface_assistants WHERE surface = ?1", [surface], |r| r.get(0)).optional().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_admin_who_has_the_surface_opens_its_page() {
    let app = app();
    shelf(&app);
    let top = account(&app, "top@test", "builder", None).await;
    let keeper = account(&app, "keeper@test", "builder", Some(&["shelf"])).await;
    let other = account(&app, "other@test", "builder", Some(&["club"])).await;
    let editor = account(&app, "writer@test", "editor", None).await;
    let marker = account(&app, "marker@test", "editor", Some(&["shelf"])).await;
    for (who, session, shelf_page, site_page) in [
        ("the top admin", &top, StatusCode::OK, StatusCode::OK),
        ("an admin with the shelf", &keeper, StatusCode::OK, StatusCode::NOT_FOUND),
        ("an admin of another surface", &other, StatusCode::NOT_FOUND, StatusCode::NOT_FOUND),
        ("an editor", &editor, StatusCode::NOT_FOUND, StatusCode::NOT_FOUND),
        ("an editor with the shelf", &marker, StatusCode::NOT_FOUND, StatusCode::NOT_FOUND),
    ] {
        assert_eq!(get_with(&app, "/admin/e/shelf/assistant", Some(&session.0)).await.0, shelf_page, "{who}, the shelf's page");
        assert_eq!(get_with(&app, "/admin/assistant", Some(&session.0)).await.0, site_page, "{who}, the site's page");
        // Saving is refused the same way, and saves nothing.
        let fields = [("base_url", "http://127.0.0.1:9/v1"), ("model", "m"), ("key", "k")];
        if shelf_page != StatusCode::OK {
            assert_eq!(post_form(&app, "/admin/e/shelf/assistant", Some(session), &fields).await.0, StatusCode::NOT_FOUND, "{who} saving");
        }
    }
    assert_eq!(get_with(&app, "/admin/e/nowhere/assistant", Some(&top.0)).await.0, StatusCode::NOT_FOUND, "no such surface");
    assert_eq!(row(&app, "shelf"), None);
    // Without the form's token nothing is saved either.
    assert_ne!(post_form(&app, "/admin/e/shelf/assistant", Some(&(top.0.clone(), "wrong".into())), &[("base_url", "http://127.0.0.1:9/v1")]).await.0, StatusCode::SEE_OTHER);

    // In the sidebar it is in the surface's 配置 folder, right below its people; the site has one too.
    let (_, _, page) = get_with(&app, "/admin/e/shelf/assistant", Some(&top.0)).await;
    let nav = nav_of(&page);
    let (people, ai) = (nav.find("/admin/e/shelf/people").expect("the shelf's people"), nav.find("/admin/e/shelf/assistant").expect("the shelf's assistant"));
    assert!(people < ai && !nav[people..ai].contains("class=\"sub\" href=\"/admin/c/"), "right below 人员");
    assert!(nav.contains("href=\"/admin/assistant\"") && nav.contains("AI 助理"));
    assert!(nav[ai..].contains("aria-current=\"page\""), "the page shown is marked");
    let (_, _, theirs) = get_with(&app, "/admin/e/shelf/assistant", Some(&keeper.0)).await;
    assert!(nav_of(&theirs).contains("/admin/e/shelf/assistant") && !nav_of(&theirs).contains("href=\"/admin/assistant\"") && !nav_of(&theirs).contains("/admin/e/club/assistant"));
    let (_, _, edits) = get_with(&app, "/admin", Some(&editor.0)).await;
    assert!(!nav_of(&edits).contains("/assistant"), "an editor is not shown it");
    assert_only_admin_js(&page);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_end_nobody_signs_in_to_has_no_assistant() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_end", json!({ "name": "info", "title": "介绍", "note": "n" }));
    let top = account(&app, "top@test", "builder", None).await;
    let (_, _, page) = get_with(&app, "/admin", Some(&top.0)).await;
    assert!(!nav_of(&page).contains("/assistant"), "no member login, no accounts: {}", nav_of(&page));
    // Its page still opens for whoever goes there, and is marked in the sidebar while open.
    let (status, _, page) = get_with(&app, "/admin/e/info/assistant", Some(&top.0)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(nav_of(&page).contains("/admin/e/info/assistant"));
    // Once visitors can sign in to the site, the site has one.
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    let (_, _, page) = get_with(&app, "/admin", Some(&top.0)).await;
    assert!(nav_of(&page).contains("href=\"/admin/assistant\"") && !nav_of(&page).contains("/admin/e/info/assistant"));
}

#[tokio::test(flavor = "multi_thread")]
async fn saving_checks_the_three_with_one_request_and_never_shows_the_key() {
    let app = app();
    shelf(&app);
    let (base, seen) = service().await;
    let top = account(&app, "top@test", "builder", None).await;
    let at = "/admin/e/shelf/assistant";
    let (_, _, page) = get_with(&app, at, Some(&top.0)).await;
    // Three fields and the two lines that say whether the surface is ready; nothing else to set.
    for field in ["name=\"base_url\"", "name=\"key\"", "name=\"model\""] {
        assert!(page.contains(field), "{field}");
    }
    assert_eq!(page.matches("<input class=\"in").count(), 3);
    assert!(page.contains("助理能用 3 个函数，1 个不让它用") && page.contains("页面里接上了对话框"), "the shelf is ready");
    assert!(!page.contains("关掉"), "nothing to turn off yet");
    let (_, _, club) = get_with(&app, "/admin/e/club/assistant", Some(&top.0)).await;
    assert!(club.contains("助理能用 1 个函数<") && club.contains("页面里还没有接对话框"));
    // The known services are offered for the address; an account's own sign-in is not among them.
    let known = &page[page.find("<datalist").unwrap()..page.find("</datalist>").unwrap()];
    assert!(known.contains("api.deepseek.com") && known.contains("api.anthropic.com") && !known.contains("chatgpt") && !known.contains("Claude Code"), "{known}");

    // A wrong key: said in plain words, the address and model kept in the form, nothing saved.
    let (status, _, refused) = post_form(&app, at, Some(&top), &[("base_url", &base), ("model", "shelf-model"), ("key", "sk-wrong")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(refused.contains("没有成功") && refused.contains("401") && refused.contains("Incorrect API key"), "{}", &refused[refused.find("note bad").unwrap_or(0)..][..300]);
    assert!(refused.contains(&format!("value=\"{}\"", base.replace('/', "&#x2f;"))) && refused.contains("value=\"shelf-model\"") && !refused.contains("sk-wrong"));
    assert_eq!(row(&app, "shelf"), None);
    // A model the service does not have, an address nothing answers at, and an address that is none.
    let (status, _, refused) = post_form(&app, at, Some(&top), &[("base_url", &base), ("model", "no-such"), ("key", KEY)]).await;
    assert!(status == StatusCode::BAD_REQUEST && refused.contains("The model does not exist"));
    let (status, _, refused) = post_form(&app, at, Some(&top), &[("base_url", "http://127.0.0.1:9/v1"), ("model", "shelf-model"), ("key", KEY)]).await;
    assert!(status == StatusCode::BAD_REQUEST && refused.contains("连不上模型接口"), "{status}");
    let (status, _, refused) = post_form(&app, at, Some(&top), &[("base_url", "ftp://x"), ("model", "shelf-model"), ("key", KEY)]).await;
    assert!(status == StatusCode::BAD_REQUEST && refused.contains("接口地址要以"));
    assert_eq!(row(&app, "shelf"), None);

    // The right three: one small request, then kept, the key sealed.
    let before = seen.lock().unwrap().len();
    let (status, headers, _) = post_form(&app, at, Some(&top), &[("base_url", &base), ("model", "shelf-model"), ("key", KEY)]).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "/admin/e/shelf/assistant?saved=on"));
    assert_eq!(seen.lock().unwrap().len(), before + 1, "one request");
    let kept = row(&app, "shelf").unwrap();
    assert!(kept.starts_with(&format!("{base} shelf-model ")) && !kept.contains(KEY) && kept.len() > base.len() + 30, "{kept}");
    assert!(cms_harness::assistant::on(&app.conn(), "shelf") && !cms_harness::assistant::on(&app.conn(), "club") && !cms_harness::assistant::on(&app.conn(), ""));
    // The page never shows the key again; the back office's own model setting is another thing and untouched.
    let (_, _, page) = get_with(&app, &format!("{at}?saved=on"), Some(&top.0)).await;
    assert!(page.contains("已保存") && page.contains("已保存，不显示") && page.contains("关掉") && !page.contains(KEY));
    assert!(cms_harness::llm::load_saved(&app.ledger().conn()).unwrap().is_none());
    // Saving again without typing the key keeps it, for the same address only.
    let (status, _, _) = post_form(&app, at, Some(&top), &[("base_url", &base), ("model", "shelf-model"), ("key", "")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(seen.lock().unwrap().last().unwrap().0, format!("Bearer {KEY}"));
    let (status, _, _) = post_form(&app, at, Some(&top), &[("base_url", &base.replace("127.0.0.1", "localhost")), ("model", "shelf-model"), ("key", "")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(seen.lock().unwrap().last().unwrap().0, "", "another address is not sent the key kept for this one");
    assert!(seen.lock().unwrap().iter().all(|(_, body)| !body.to_string().contains(KEY)), "the key is in no message");

    // An admin who has only some surfaces gives a public https address: nothing is asked of this machine or its
    // network for them, and nothing is kept.
    let keeper = account(&app, "keeper@test", "builder", Some(&["shelf"])).await;
    let before = seen.lock().unwrap().len();
    for address in [base.as_str(), &base.replace("http://", "https://"), "https://localhost/v1", "https://10.0.0.8/v1", "https://[::1]/v1"] {
        let (status, _, refused) = post_form(&app, at, Some(&keeper), &[("base_url", address), ("model", "shelf-model"), ("key", KEY)]).await;
        assert!(status == StatusCode::BAD_REQUEST && refused.contains("在公网上的地址"), "{address}: {status}");
    }
    assert_eq!(seen.lock().unwrap().len(), before, "no request went out");
    assert!(row(&app, "shelf").unwrap().starts_with(&base), "what was saved stays");

    // Empty turns it off.
    let (status, headers, _) = post_form(&app, at, Some(&top), &[("base_url", ""), ("model", ""), ("key", "")]).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "/admin/e/shelf/assistant?saved=off"));
    assert_eq!(row(&app, "shelf"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_site_has_one_too_and_check_end_says_how_ready_a_surface_is() {
    let app = app();
    shelf(&app);
    let (base, _) = service().await;
    let top = account(&app, "top@test", "builder", None).await;
    let (status, headers, _) = post_form(&app, "/admin/assistant", Some(&top), &[("base_url", &base), ("model", "shelf-model"), ("key", KEY)]).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "/admin/assistant?saved=on"));
    assert!(cms_harness::assistant::on(&app.conn(), "") && !cms_harness::assistant::on(&app.conn(), "shelf"));
    let (_, _, page) = get_with(&app, "/admin/assistant", Some(&top.0)).await;
    assert!(page.contains("助理能用 1 个函数<") && page.contains("页面里还没有接对话框"));
    // The button that turns it off.
    let (_, headers, _) = post_form(&app, "/admin/assistant", Some(&top), &[("base_url", &base), ("model", "shelf-model"), ("off", "1")]).await;
    assert_eq!(headers["location"].to_str().unwrap(), "/admin/assistant?saved=off");
    assert!(!cms_harness::assistant::on(&app.conn(), ""));

    // `check_end` says the same of the drafts, without making it a problem.
    let check = ok(&app, &builder(), "check_end", json!({ "end": "shelf" }));
    assert_eq!(check["assistant"]["functions"], 5, "the draft counts here: {}", check["assistant"]);
    assert_eq!((&check["assistant"]["usable"], &check["assistant"]["opted_out"]), (&json!(4), &json!(1)));
    assert_eq!((&check["assistant"]["about"], &check["assistant"]["calls_api"]), (&json!(true), &json!(true)));
    let club = ok(&app, &builder(), "check_end", json!({ "end": "club" }));
    assert_eq!((&club["assistant"]["calls_api"], &club["ok"]), (&json!(false), &json!(true)), "{club}");
    // A declaration that cannot be used is named there.
    ok(&app, &builder(), "write_site_file", json!({ "path": "club/_fn/odd.js", "content": "export const assistant = \"读\";\nexport default () => 1;", "note": "n" }));
    let club = ok(&app, &builder(), "check_end", json!({ "end": "club" }));
    assert_eq!(club["assistant"]["faults"][0]["file"], "club/_fn/odd.js");
    assert_eq!(club["assistant"]["usable"], 2, "offered all the same, with a written description");
}
