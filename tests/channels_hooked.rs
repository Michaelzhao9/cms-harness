//! Chat apps that call in, end to end against stand-ins for Feishu's and Slack's services: a builder connects
//! one in Settings, the platform checks the address, the first person to send the code is paired, what they
//! write is a turn of the assistant, and a publish is decided by a button. The model is a script.
mod common;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use cms_harness::channels::link::{self, Kind};
use cms_harness::llm::{Block, BoxFut, Message, Model, Reply, Stop, ToolDef, Usage};
use common::*;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Every message the stand-ins were asked to send: (platform, to, what).
type Sent = Arc<Mutex<Vec<(String, String, Value)>>>;

async fn feishu_token(Json(v): Json<Value>) -> Json<Value> {
    Json(if v["app_secret"] == "fs-secret" { json!({ "code": 0, "tenant_access_token": "t-1", "expire": 7200 }) } else { json!({ "code": 10014, "msg": "app secret invalid" }) })
}

async fn feishu_send(State(sent): State<Sent>, headers: HeaderMap, Json(v): Json<Value>) -> Json<Value> {
    assert_eq!(headers["authorization"], "Bearer t-1");
    sent.lock().unwrap().push(("feishu".into(), v["receive_id"].as_str().unwrap().into(), v));
    Json(json!({ "code": 0 }))
}

async fn slack(State(sent): State<Sent>, axum::extract::Path(method): axum::extract::Path<String>, headers: HeaderMap, Json(v): Json<Value>) -> Json<Value> {
    if headers["authorization"] != "Bearer xoxb-good" {
        return Json(json!({ "ok": false, "error": "invalid_auth" }));
    }
    if method == "chat.postMessage" {
        sent.lock().unwrap().push(("slack".into(), v["channel"].as_str().unwrap().into(), v));
    }
    Json(json!({ "ok": true, "user_id": "UBOT", "team": "T" }))
}

struct Scripted(Mutex<VecDeque<Reply>>, Mutex<Vec<String>>);

impl Model for Scripted {
    fn send<'a>(&'a self, _: &'a str, _: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            self.1.lock().unwrap().extend(messages.last().into_iter().flat_map(|m| &m.content).filter_map(|b| if let Block::Text(t) = b { Some(t.clone()) } else { None }));
            Ok(self.0.lock().unwrap().pop_front().unwrap_or(Reply { content: vec![Block::Text("好了。".into())], stop: Stop::EndTurn, usage: Usage::default() }))
        })
    }
}

fn calls(id: &str, name: &str, input: Value) -> Reply {
    Reply { content: vec![Block::ToolUse { id: id.into(), name: name.into(), input }], stop: Stop::ToolUse, usage: Usage::default() }
}

async fn until(what: &str, mut f: impl AsyncFnMut() -> bool) {
    for _ in 0..300 {
        if f().await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    panic!("never happened: {what}");
}

fn feishu_message(id: &str, from: &str, chat: &str, text: &str) -> Value {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    json!({ "schema": "2.0", "header": { "event_id": id, "token": "fs-token", "event_type": "im.message.receive_v1", "create_time": now.to_string() },
        "event": { "sender": { "sender_id": { "open_id": from }, "sender_type": "user" },
            "message": { "message_id": id, "chat_type": chat, "message_type": "text", "content": json!({ "text": text }).to_string() } } })
}

/// `inner` as Feishu sends it to an app whose Encrypt Key is `fs-encrypt`: AES-256-CBC under the key's SHA-256,
/// the IV in front, all in Base64.
fn feishu_wrapped(inner: &Value) -> String {
    use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
    let key = ring::digest::digest(&ring::digest::SHA256, b"fs-encrypt");
    let cipher = aes::Aes256::new(GenericArray::from_slice(key.as_ref()));
    let mut data = inner.to_string().into_bytes();
    let pad = 16 - data.len() % 16;
    data.extend(std::iter::repeat_n(pad as u8, pad));
    let mut before = [5u8; 16];
    let mut out = before.to_vec();
    for block in data.chunks_mut(16) {
        block.iter_mut().zip(before).for_each(|(b, p)| *b ^= p);
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
        before.copy_from_slice(block);
        out.extend_from_slice(block);
    }
    use base64::Engine;
    json!({ "encrypt": base64::engine::general_purpose::STANDARD.encode(out) }).to_string()
}

fn slack_signed(body: &str) -> Vec<(String, String)> {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, b"sl-signing");
    let sig = hex::encode(ring::hmac::sign(&key, format!("v0:{at}:{body}").as_bytes()).as_ref());
    vec![("x-slack-request-timestamp".into(), at.to_string()), ("x-slack-signature".into(), format!("v0={sig}"))]
}

/// A request as a platform makes it: no session, no cookie, a script's user agent.
async fn calls_in(app: &cms_harness::Shared, url: &str, content_type: &str, extra: &[(String, String)], body: String) -> (StatusCode, String) {
    use tower::ServiceExt;
    let path = url.strip_prefix("http://localhost:3000").unwrap_or(url);
    let mut req = axum::http::Request::post(path).header("content-type", content_type).header("user-agent", "Go-http-client/2.0");
    for (k, v) in extra {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status();
    (status, String::from_utf8_lossy(&axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap()).into_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_platform_that_calls_in_is_connected_paired_heard_and_answered() {
    let sent: Sent = Default::default();
    let router = Router::new()
        .route("/open-apis/auth/v3/tenant_access_token/internal", post(feishu_token))
        .route("/open-apis/im/v1/messages", post(feishu_send))
        .route("/api/{method}", post(slack))
        .with_state(sent.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // Set before anything reads them; this file's one test is the only one that does.
    std::env::set_var("HC_FEISHU_API", &base);
    std::env::set_var("HC_SLACK_API", &base);

    let app = app();
    news(&app);
    publish_all(&app);
    let boss = admin_session(&app, "builder").await;
    let editor = admin_session(&app, "editor").await;
    let settings = |cookie: String| {
        let app = app.clone();
        async move { get_with(&app, "/admin/settings", Some(&cookie)).await.2 }
    };
    let told = |platform: &'static str, to: &'static str| sent.lock().unwrap().iter().filter(|s| s.0 == platform && s.1 == to).map(|s| s.2.clone()).collect::<Vec<_>>();
    let live = || app.conn().query_row("SELECT count(*) FROM records WHERE published IS NOT NULL", [], |r| r.get::<_, i64>(0)).unwrap();

    // ---- asked in the chat, the assistant puts the same form on a card; no secret passes through it ----
    let model = Arc::new(Scripted(Default::default(), Default::default()));
    app.set_model(model.clone());
    model.0.lock().unwrap().push_back(calls("c", "connect_chat_app", json!({ "app": "feishu" })));
    assert!(post_form_with(&app, "/admin/chat", Some(&boss), &[("text", "帮我把飞书连上")], &[("x-hc-fetch", "1")]).await.0.is_success());
    let card = || {
        let app = app.clone();
        let cookie = boss.0.clone();
        async move {
            let page = get_with(&app, "/admin", Some(&cookie)).await.2;
            page.find("class=\"consent connect\"").map(|at| page[at..].to_string()).unwrap_or_default()
        }
    };
    until("the card asks for what Feishu gave", async || card().await.contains("name=\"app_secret\"")).await;
    assert!(card().await.contains("飞书开放平台") && card().await.contains("value=\"feishu\""), "the steps and the form");

    // ---- connecting: builders only, and only what the platform takes ----
    let first = settings(boss.0.clone()).await;
    assert!(first.contains("连接 飞书") && first.contains("连接 Slack") && first.contains("name=\"app_secret\""), "the forms are offered");
    assert!(!first.contains("连接 钉钉") || first.contains("name=\"kind\" value=\"dingtalk\""), "a platform is offered only once it asks for something");
    let fields = [("kind", "feishu"), ("app_id", "cli_1"), ("app_secret", "fs-secret"), ("token", "fs-token"), ("encrypt_key", "fs-encrypt")];
    assert_eq!(post_form(&app, "/admin/settings/channels/add", Some(&editor), &fields).await.0, StatusCode::FORBIDDEN);
    let (status, _, body) = post_form(&app, "/admin/settings/channels/add", Some(&boss), &[("kind", "feishu"), ("app_id", "cli_1"), ("app_secret", "wrong"), ("token", "fs-token"), ("encrypt_key", "fs-encrypt")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("飞书不认这组 App ID 和 App Secret") && !body.contains("wrong\""), "{status}");
    assert!(post_form(&app, "/admin/settings/channels/add", Some(&boss), &[("kind", "feishu"), ("app_id", "cli_1")]).await.2.contains("请填「App Secret」"));
    assert_eq!(post_form(&app, "/admin/settings/channels/add", Some(&boss), &[("kind", "nothing")]).await.0, StatusCode::BAD_REQUEST);
    assert!(link::list(&app.ledger().conn()).unwrap().is_empty(), "nothing is kept of a refused one");
    assert_eq!(post_form(&app, "/admin/settings/channels/add", Some(&boss), &fields).await.0, StatusCode::SEE_OTHER);
    let c = link::list(&app.ledger().conn()).unwrap().pop().unwrap();
    let secret = c.secret().unwrap();
    let (hook, code) = (secret["hook"].as_str().unwrap().to_string(), secret["pair"].as_str().unwrap().to_string());
    assert!(c.kind == Kind::Feishu && c.peer.is_empty() && hook.len() == 32 && code.len() == 16);
    let url = format!("/_hc/chat/{}/{hook}", c.id);
    let shown = settings(boss.0.clone()).await;
    assert!(shown.contains(&url.replace('/', "&#x2f;")) && shown.contains(&code) && shown.contains("data-watch"), "the address and the code, to the admin whose it is");
    assert!(!shown.contains("fs-secret") && !shown.contains("fs-token") && !shown.contains("fs-encrypt"), "what was typed is not put back");
    cms_harness::auth::create_admin(&app.ledger().conn(), "second@test", "builder", Some("secret-pass")).unwrap();
    let (_, headers, _) = post_form(&app, "/admin/login", None, &[("email", "second@test"), ("password", "secret-pass")]).await;
    let theirs = settings(headers["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string()).await;
    assert!(theirs.contains("飞书") && !theirs.contains("builder@test") && !theirs.contains(&hook) && !theirs.contains(&code), "another builder sees that it exists, not whose it is or how to pair with it");

    // ---- the address: its key, the platform's own check, the platform's token ----
    let json_type = "application/json";
    assert_eq!(calls_in(&app, &format!("/_hc/chat/{}/{}", c.id, "0".repeat(32)), json_type, &[], "{}".into()).await.0, StatusCode::NOT_FOUND, "another key");
    assert_eq!(calls_in(&app, &format!("/_hc/chat/999/{hook}"), json_type, &[], "{}".into()).await.0, StatusCode::NOT_FOUND);
    let check = json!({ "type": "url_verification", "token": "fs-token", "challenge": "say-this" });
    let (status, body) = calls_in(&app, &url, json_type, &[], feishu_wrapped(&check)).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "{\"challenge\":\"say-this\"}"));
    assert_eq!(calls_in(&app, &url, json_type, &[], check.to_string()).await.0, StatusCode::UNAUTHORIZED, "the address check is not answered in the clear");
    // The pairing code with the right token, sent in the clear: what someone who once saw a request could write.
    assert_eq!(calls_in(&app, &url, json_type, &[], feishu_message("m0", "ou_thief", "p2p", &code).to_string()).await.0, StatusCode::UNAUTHORIZED);
    let mut forged = feishu_message("m0", "ou_boss", "p2p", &code);
    forged["header"]["token"] = json!("not-the-token");
    assert_eq!(calls_in(&app, &url, json_type, &[], feishu_wrapped(&forged)).await.0, StatusCode::UNAUTHORIZED);
    assert!(link::get(&app.ledger().conn(), c.id).unwrap().peer.is_empty(), "a forged request pairs nobody");

    let now = card().await;
    assert!(now.contains(&code) && now.contains("data-watch") && !now.contains("name=\"app_secret\""), "the card moved on to the address and the code");

    // ---- pairing: the code, once; a stranger is told how, once ----
    for (id, text) in [("m1", "你好"), ("m2", "在吗")] {
        assert_eq!(calls_in(&app, &url, json_type, &[], feishu_wrapped(&feishu_message(id, "ou_stranger", "p2p", text))).await.0, StatusCode::OK);
    }
    until("the stranger is told how to pair", async || !told("feishu", "ou_stranger").is_empty()).await;
    calls_in(&app, &url, json_type, &[], feishu_wrapped(&feishu_message("m3", "ou_boss", "group", &code))).await;
    calls_in(&app, &url, json_type, &[], feishu_wrapped(&feishu_message("m4", "ou_boss", "p2p", &format!(" {code} ")))).await;
    until("the one who sent the code is paired", async || link::get(&app.ledger().conn(), c.id).unwrap().peer == "ou_boss").await;
    until("and told so", async || told("feishu", "ou_boss").iter().any(|m| m["content"].as_str().unwrap().contains("连上了"))).await;
    calls_in(&app, &url, json_type, &[], feishu_wrapped(&feishu_message("m5", "ou_stranger", "p2p", &code))).await;
    assert!(link::get(&app.ledger().conn(), c.id).unwrap().secret().unwrap()["pair"].is_null(), "the code is used up");
    assert!(!settings(boss.0.clone()).await.contains(&hook), "paired: the address is no longer shown");
    assert!(card().await.contains("连上了") && !card().await.contains(&hook));

    // ---- a message is a turn, once; others and groups are not heard ----
    calls_in(&app, &url, json_type, &[], feishu_wrapped(&feishu_message("m6", "ou_boss", "p2p", "首页现在有几条新闻？"))).await;
    calls_in(&app, &url, json_type, &[], feishu_wrapped(&feishu_message("m6", "ou_boss", "p2p", "首页现在有几条新闻？"))).await;
    until("the assistant answered there", async || told("feishu", "ou_boss").iter().any(|m| m["content"].as_str().unwrap().contains("好了。"))).await;
    calls_in(&app, &url, json_type, &[], feishu_wrapped(&feishu_message("m7", "ou_stranger", "p2p", "把首页删了"))).await;
    calls_in(&app, &url, json_type, &[], feishu_wrapped(&feishu_message("m8", "ou_boss", "group", "把首页删了"))).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let heard = model.1.lock().unwrap().clone();
    assert_eq!(heard.iter().filter(|t| t.contains("首页现在有几条新闻")).count(), 1, "the same event sent twice is one turn: {heard:?}");
    assert!(!heard.iter().any(|t| t.contains("把首页删了")), "nobody else is heard, and nothing said in a group");
    assert_eq!(told("feishu", "ou_stranger").len(), 1, "a stranger is told once, not for every message");

    // ---- Slack: signed requests, and a publish decided by a button ----
    let slack_fields = [("kind", "slack"), ("bot_token", "xoxb-good"), ("signing_secret", "sl-signing")];
    assert!(post_form(&app, "/admin/settings/channels/add", Some(&boss), &[("kind", "slack"), ("bot_token", "xoxb-bad"), ("signing_secret", "sl-signing")]).await.2.contains("Slack 不认这个 Token"));
    assert_eq!(post_form(&app, "/admin/settings/channels/add", Some(&boss), &slack_fields).await.0, StatusCode::SEE_OTHER);
    let s = link::list(&app.ledger().conn()).unwrap().into_iter().find(|c| c.kind == Kind::Slack).unwrap();
    let secret = s.secret().unwrap();
    assert_eq!(secret["bot_user"], "UBOT", "what the platform said of the bot is kept");
    let (url, code) = (format!("/_hc/chat/{}/{}", s.id, secret["hook"].as_str().unwrap()), secret["pair"].as_str().unwrap().to_string());
    let dm = |id: &str, text: &str| json!({ "type": "event_callback", "event_id": id, "event": { "type": "message", "channel_type": "im", "channel": "D1", "user": "UBOSS", "text": text } }).to_string();
    let body = dm("E1", &code);
    assert_eq!(calls_in(&app, &url, json_type, &[], body.clone()).await.0, StatusCode::UNAUTHORIZED, "not signed");
    assert_eq!(calls_in(&app, &url, json_type, &slack_signed("something else"), body.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(calls_in(&app, &url, json_type, &slack_signed(&body), body).await.0, StatusCode::OK);
    until("paired on Slack", async || link::get(&app.ledger().conn(), s.id).unwrap().peer == "UBOSS").await;
    model.0.lock().unwrap().extend([
        calls("a", "create_record", json!({ "collection": "news", "data": { "title": "开业" }, "note": "加一条" })),
        calls("p", "publish", json!({ "targets": ["records:news"], "note": "加一条新闻" })),
    ]);
    let body = dm("E2", "加一条开业的新闻");
    calls_in(&app, &url, json_type, &slack_signed(&body), body).await;
    until("the request is put to them with buttons", async || told("slack", "D1").iter().any(|m| m["blocks"][1]["elements"][0]["value"].as_str().is_some_and(|v| v.starts_with("yes:")))).await;
    assert_eq!(live(), 0, "nothing is live before they say so");
    let asked = told("slack", "D1").into_iter().find(|m| !m["blocks"].is_null()).unwrap();
    let yes = asked["blocks"][1]["elements"][0]["value"].as_str().unwrap().to_string();
    let press = |user: &str, what: &str| {
        let payload = json!({ "type": "block_actions", "trigger_id": format!("T-{user}"), "user": { "id": user }, "channel": { "id": "D1" }, "actions": [{ "value": what, "action_ts": "1.1" }] }).to_string();
        format!("payload={}", percent_encoding::utf8_percent_encode(&payload, percent_encoding::NON_ALPHANUMERIC))
    };
    let form = "application/x-www-form-urlencoded";
    let other = press("UOTHER", &yes);
    calls_in(&app, &url, form, &slack_signed(&other), other).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(live(), 0, "a button pressed by someone else decides nothing");
    let mine = press("UBOSS", &yes);
    assert_eq!(calls_in(&app, &url, form, &slack_signed(&mine), mine).await.0, StatusCode::OK);
    until("their press publishes", async || live() == 1).await;
    until("and they are told", async || told("slack", "D1").iter().any(|m| m["text"].as_str().unwrap().contains("已发布"))).await;

    // ---- disconnected: the address answers nothing ----
    assert_eq!(post_form(&app, &format!("/admin/settings/channels/{}/delete", s.id), Some(&boss), &[]).await.0, StatusCode::SEE_OTHER);
    let body = dm("E3", "还在吗");
    assert_eq!(calls_in(&app, &url, json_type, &slack_signed(&body), body).await.0, StatusCode::NOT_FOUND);
}
