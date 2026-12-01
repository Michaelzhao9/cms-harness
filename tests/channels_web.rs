//! Settings → chat apps, against stand-ins for WeChat's and Telegram's services: connecting, what the page shows
//! on the way, and who may see or do what.
mod common;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use cms_harness::channels::link::{self, Kind};
use cms_harness::llm::{Block, BoxFut, Message, Model, Reply, Stop, ToolDef, Usage};
use common::*;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Services {
    base: String,
    /// What the next asks about the scan answer; the last one repeats.
    statuses: VecDeque<Value>,
    digits: Vec<String>,
}

type Shared = Arc<Mutex<Services>>;

async fn qr() -> Json<Value> {
    Json(json!({ "qrcode": "code-1", "qrcode_img_content": "https://liteapp.weixin.qq.com/q/one" }))
}

async fn status(State(s): State<Shared>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let mut s = s.lock().unwrap();
    if let Some(d) = q.get("verify_code") {
        s.digits.push(d.clone());
    }
    // Digits are wanted until the right ones come.
    if s.statuses.front().is_some_and(|v| v["status"] == "need_verifycode") {
        if q.get("verify_code").is_none_or(|d| d != "2468") {
            return Json(json!({ "status": "need_verifycode" }));
        }
        s.statuses.pop_front();
    }
    Json(if s.statuses.len() > 1 { s.statuses.pop_front().unwrap() } else { s.statuses.front().cloned().unwrap_or(json!({ "status": "wait" })) })
}

async fn weixin_other() -> Json<Value> {
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    Json(json!({ "ret": 0, "msgs": [] }))
}

async fn telegram(Path((bot, method)): Path<(String, String)>) -> (StatusCode, Json<Value>) {
    if bot != "bot42:secret-token" {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "ok": false, "error_code": 401 })));
    }
    match method.as_str() {
        "getMe" => (StatusCode::OK, Json(json!({ "ok": true, "result": { "id": 42, "username": "site_helper_bot", "first_name": "助手" } }))),
        "getUpdates" => {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            (StatusCode::OK, Json(json!({ "ok": true, "result": [] })))
        }
        _ => (StatusCode::OK, Json(json!({ "ok": true, "result": true }))),
    }
}

/// A model that says what it was told to, and keeps what it was given.
#[derive(Default)]
struct Scripted {
    replies: Mutex<VecDeque<Reply>>,
    tools: Mutex<Vec<String>>,
    results: Mutex<Vec<String>>,
}

impl Model for Scripted {
    fn send<'a>(&'a self, _: &'a str, tools: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            *self.tools.lock().unwrap() = tools.iter().map(|t| t.name.clone()).collect();
            self.results.lock().unwrap().extend(messages.last().into_iter().flat_map(|m| &m.content).filter_map(|b| match b {
                Block::ToolResult { content, .. } => Some(content.clone()),
                _ => None,
            }));
            let next = self.replies.lock().unwrap().pop_front();
            Ok(next.unwrap_or(Reply { content: vec![Block::Text("好了。".into())], stop: Stop::EndTurn, usage: Usage::default() }))
        })
    }
}

fn calls(name: &str, input: Value) -> Reply {
    Reply { content: vec![Block::ToolUse { id: format!("t-{name}"), name: name.into(), input }], stop: Stop::ToolUse, usage: Usage::default() }
}

async fn until(what: &str, mut f: impl AsyncFnMut() -> bool) {
    for _ in 0..200 {
        if f().await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("never happened: {what}");
}

fn section(page: &str) -> &str {
    let start = page.find("id=\"s-channels\"").expect("the chat-apps section");
    &page[start..start + page[start..].find("id=\"s-hooks\"").unwrap()]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_builder_connects_wechat_by_qr_code_and_telegram_by_its_token() {
    let s: Shared = Default::default();
    let router = Router::new()
        .route("/ilink/bot/get_bot_qrcode", post(qr))
        .route("/ilink/bot/get_qrcode_status", get(status))
        .route("/ilink/bot/{method}", post(weixin_other))
        .route("/{bot}/{method}", post(telegram))
        .with_state(s.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    s.lock().unwrap().base = base.clone();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // Set before anything reads them; this file's one test is the only one that does.
    std::env::set_var("HC_WEIXIN_API", &base);
    std::env::set_var("HC_TELEGRAM_API", &base);

    let app = app();
    let boss = admin_session(&app, "builder").await;
    let editor = admin_session(&app, "editor").await;
    let page = |cookie: String| {
        let app = app.clone();
        async move { get_with(&app, "/admin/settings", Some(&cookie)).await.2 }
    };
    let first = page(boss.0.clone()).await;
    assert!(section(&first).contains("连接微信") && section(&first).contains("连接 Telegram") && !section(&first).contains("data-watch"), "nothing to wait for yet");
    assert!(!page(editor.0.clone()).await.contains("id=\"s-channels\""), "builders only");
    for path in ["/admin/settings/channels/weixin", "/admin/settings/channels/telegram", "/admin/settings/channels/1/delete"] {
        assert_eq!(post_form(&app, path, Some(&editor), &[("token", "42:secret-token")]).await.0, StatusCode::FORBIDDEN, "{path}");
        assert_ne!(post_form(&app, path, Some(&(boss.0.clone(), "wrong".into())), &[]).await.0, StatusCode::SEE_OTHER, "{path} without the form's token");
    }

    // ---- WeChat: the code, the scan, the digits, connected ----
    s.lock().unwrap().statuses = VecDeque::from([json!({ "status": "wait" })]);
    assert_eq!(post_form(&app, "/admin/settings/channels/weixin", Some(&boss), &[]).await.0, StatusCode::SEE_OTHER);
    let shown = page(boss.0.clone()).await;
    assert!(section(&shown).contains("<svg") && section(&shown).contains("用手机微信扫这个码") && section(&shown).contains("data-watch"), "{}", section(&shown));
    assert!(!section(&shown).contains("liteapp.weixin.qq.com"), "the code is drawn, its content is not written out");
    let state = |cookie: String| {
        let app = app.clone();
        async move { serde_json::from_str::<Value>(&get_with(&app, "/admin/settings/channels/state", Some(&cookie)).await.2).unwrap()["rev"].as_str().unwrap().to_string() }
    };
    let before = state(boss.0.clone()).await;
    s.lock().unwrap().statuses = VecDeque::from([json!({ "status": "scaned" }), json!({ "status": "need_verifycode" }), json!({ "status": "confirmed", "bot_token": "bot-token-1", "ilink_bot_id": "abc@im.bot", "baseurl": base, "ilink_user_id": "owner@im.wechat" })]);
    until("the page is asked for the digits", async || section(&page(boss.0.clone()).await).contains("name=\"digits\"")).await;
    assert_ne!(state(boss.0.clone()).await, before, "the page is told that something moved");
    assert!(post_form(&app, "/admin/settings/channels/pin", Some(&boss), &[("digits", "")]).await.2.contains("请填手机微信上显示的那几位数字"));
    post_form(&app, "/admin/settings/channels/pin", Some(&boss), &[("digits", "1357")]).await;
    until("wrong digits are asked for again", async || s.lock().unwrap().digits.contains(&"1357".to_string()) && section(&page(boss.0.clone()).await).contains("name=\"digits\"")).await;
    post_form(&app, "/admin/settings/channels/pin", Some(&boss), &[("digits", "24 68")]).await;
    until("it is connected", async || section(&page(boss.0.clone()).await).contains("微信连上了")).await;
    let all = link::list(&app.ledger().conn()).unwrap();
    let boss_id: i64 = app.ledger().conn().query_row("SELECT id FROM admins WHERE email = 'builder@test'", [], |r| r.get(0)).unwrap();
    assert_eq!((all.len(), all[0].kind, all[0].peer.as_str(), all[0].admin_id), (1, Kind::Weixin, "owner@im.wechat", boss_id), "whoever scanned, for whoever was signed in");
    let secret = all[0].secret().unwrap();
    assert_eq!((secret["token"].as_str(), secret["bot_id"].as_str()), (Some("bot-token-1"), Some("abc@im.bot")));
    let done = page(boss.0.clone()).await;
    assert!(!done.contains("bot-token-1") && section(&done).contains("builder@test"), "whose it is, and never its token");
    post_form(&app, "/admin/settings/channels/dismiss", Some(&boss), &[]).await;
    assert!(!section(&page(boss.0.clone()).await).contains("微信连上了"));

    // ---- Telegram: the token once, then the pairing link for the admin who added it ----
    let (status, _, body) = post_form(&app, "/admin/settings/channels/telegram", Some(&boss), &[("token", "1:not-a-token")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("Telegram 不认这个口令") && !body.contains("not-a-token"), "{status}");
    assert_eq!(post_form(&app, "/admin/settings/channels/telegram", Some(&boss), &[("token", " 42:secret-token ")]).await.0, StatusCode::SEE_OTHER);
    let shown = page(boss.0.clone()).await;
    let tg = link::list(&app.ledger().conn()).unwrap().into_iter().find(|c| c.kind == Kind::Telegram).unwrap();
    let pair = tg.secret().unwrap()["pair"].as_str().unwrap().to_string();
    assert!(section(&shown).contains(&format!("https:&#x2f;&#x2f;t.me&#x2f;site_helper_bot?start={pair}")) && section(&shown).contains("data-watch"), "{}", section(&shown));
    assert!(!shown.contains("secret-token"), "the token is not put back into any page");
    // Another builder sees that the connection exists, and not the link that would pair them with this admin.
    cms_harness::auth::create_admin(&app.ledger().conn(), "second@test", "builder", Some("secret-pass")).unwrap();
    let (_, headers, _) = post_form(&app, "/admin/login", None, &[("email", "second@test"), ("password", "secret-pass")]).await;
    let second = headers["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    let theirs = page(second).await;
    assert!(section(&theirs).contains("Telegram") && !section(&theirs).contains("builder@test") && !theirs.contains(&pair), "nor whose it is: who the other admins are is the top account's to know");

    // ---- disconnecting ----
    assert_eq!(post_form(&app, &format!("/admin/settings/channels/{}/delete", tg.id), Some(&boss), &[]).await.0, StatusCode::SEE_OTHER);
    assert!(link::get(&app.ledger().conn(), tg.id).is_none());
    assert!(!section(&page(boss.0.clone()).await).contains("site_helper_bot"));

    // ---- the assistant does it from the chat: a card to scan or to fill, never a secret through the model ----
    let model = Arc::new(Scripted::default());
    app.set_model(model.clone());
    let fetch = [("x-hc-fetch", "1")];
    let chat = |cookie: String| {
        let app = app.clone();
        async move {
            let page = get_with(&app, "/admin", Some(&cookie)).await.2;
            page.find("class=\"consent connect\"").map(|at| page[at..].to_string()).unwrap_or_default()
        }
    };
    model.replies.lock().unwrap().push_back(calls("connect_chat_app", json!({ "app": "telegram" })));
    assert!(post_form_with(&app, "/admin/chat", Some(&boss), &[("text", "帮我连一下 Telegram")], &fetch).await.0.is_success());
    until("the card asks for the token", async || chat(boss.0.clone()).await.contains("name=\"token\"")).await;
    let (status, _, body) = post_form_with(&app, "/admin/settings/channels/telegram", Some(&boss), &[("token", "1:not-a-token")], &fetch).await;
    assert!(status == StatusCode::BAD_REQUEST && body.starts_with("Telegram 不认这个口令") && !body.contains('<'), "words for the card, not a page: {status} {body}");
    assert_eq!(post_form_with(&app, "/admin/settings/channels/telegram", Some(&boss), &[("token", "42:secret-token")], &fetch).await.0, StatusCode::NO_CONTENT);
    let card = chat(boss.0.clone()).await;
    assert!(card.contains("t.me&#x2f;site_helper_bot?start=") && card.contains("data-watch") && !card.contains("name=\"token\""), "{card}");

    s.lock().unwrap().statuses = VecDeque::from([json!({ "status": "wait" })]);
    model.replies.lock().unwrap().extend([calls("connect_chat_app", json!({ "app": "weixin" })), calls("list_chat_apps", json!({}))]);
    assert!(post_form_with(&app, "/admin/chat", Some(&boss), &[("text", "微信也连上")], &fetch).await.0.is_success());
    until("the model was told what is connected", async || model.results.lock().unwrap().iter().any(|r| r.contains("weixin_sign_in"))).await;
    let told = model.results.lock().unwrap().join("\n");
    assert!(told.contains("\"weixin_sign_in\":\"wait\"") && told.contains("\"waiting_for_pairing\":true"), "{told}");
    assert!(!told.contains("secret-token") && !told.contains("bot-token-1") && !told.contains("liteapp"), "no token and no code reaches the model: {told}");
    let page = get_with(&app, "/admin", Some(&boss.0)).await.2;
    assert!(page.contains("用手机微信扫这个码") && page.matches("class=\"consent connect\"").count() == 2);
    post_form_with(&app, "/admin/settings/channels/dismiss", Some(&boss), &[], &fetch).await;

    // An editor's assistant has no such tool: connections are a builder's setting.
    assert!(model.tools.lock().unwrap().iter().any(|t| t == "connect_chat_app"));
    assert!(post_form_with(&app, "/admin/chat", Some(&editor), &[("text", "连一下微信")], &fetch).await.0.is_success());
    until("the editor's turn reached the model", async || !model.tools.lock().unwrap().iter().any(|t| t == "disconnect_chat_app")).await;
    assert!(!model.tools.lock().unwrap().iter().any(|t| t.contains("chat_app")));
    assert_eq!(serde_json::from_str::<Value>(&get_with(&app, "/admin/settings/channels/state", Some(&editor.0)).await.2).unwrap()["rev"], "");
}
