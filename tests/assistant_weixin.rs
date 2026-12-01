//! A member's own WeChat for their surface's assistant, against a stand-in for Tencent's iLink service: they
//! connect it from the surface, what their paired account writes is what they say, a change is asked about in
//! the chat and only that account's reply decides it; turning the member off ends it; an admin's connections are
//! another thing and untouched. One test: the service is found through the process's environment.
mod common;
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use cms_harness::channels::link;
use common::assistant::*;
use common::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Service {
    /// What the next asks about the scan answer; the last one repeats.
    statuses: Vec<Value>,
    /// What the next polls answer, in order.
    polls: Vec<Value>,
    /// Every message sent: (to, text).
    sent: Vec<(String, String)>,
    codes: u32,
}

type Shared = Arc<Mutex<Service>>;

async fn ilink(State(s): State<Shared>, Path(method): Path<String>, Json(body): Json<Value>) -> Json<Value> {
    let polled = {
        let mut s = s.lock().unwrap();
        match method.as_str() {
            "get_bot_qrcode" => {
                s.codes += 1;
                return Json(json!({ "qrcode": format!("code-{}", s.codes), "qrcode_img_content": format!("https://liteapp.weixin.qq.com/q/{}", s.codes) }));
            }
            "getupdates" if !s.polls.is_empty() => Some(s.polls.remove(0)),
            "getupdates" => None,
            "sendmessage" => {
                let text = body["msg"]["item_list"][0]["text_item"]["text"].as_str().unwrap_or_default().to_string();
                s.sent.push((body["msg"]["to_user_id"].as_str().unwrap_or_default().to_string(), text));
                return Json(json!({ "ret": 0 }));
            }
            "getconfig" => return Json(json!({ "ret": 0, "typing_ticket": "ticket-1" })),
            _ => return Json(json!({ "ret": 0 })),
        }
    };
    match polled {
        Some(v) => Json(v),
        None => {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            Json(json!({ "ret": 0, "msgs": [] }))
        }
    }
}

async fn status(State(s): State<Shared>) -> Json<Value> {
    let mut s = s.lock().unwrap();
    Json(if s.statuses.len() > 1 { s.statuses.remove(0) } else { s.statuses.first().cloned().unwrap_or(json!({ "status": "wait" })) })
}

async fn until(what: &str, mut f: impl AsyncFnMut() -> bool) {
    for _ in 0..400 {
        if f().await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("never happened: {what}");
}

fn says_in_wechat(s: &Shared, id: &str, from: &str, text: &str) {
    s.lock().unwrap().polls.push(json!({ "ret": 0, "msgs": [
        { "message_id": id, "from_user_id": from, "to_user_id": "shelf@im.bot", "message_type": 1, "context_token": format!("ctx-{id}"), "item_list": [{ "type": 1, "text_item": { "text": text } }] }
    ] }));
}

fn sent(s: &Shared) -> Vec<(String, String)> {
    s.lock().unwrap().sent.clone()
}

fn rows(app: &cms_harness::Shared, table: &str) -> i64 {
    // Admins' chat apps are the ledger's; members' the site's.
    let conn = if table == "connections" { app.ledger().conn() } else { app.conn() };
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_connects_their_own_wechat_says_is_asked_and_approves_there() {
    let s: Shared = Default::default();
    let router = Router::new().route("/ilink/bot/get_qrcode_status", get(status)).route("/ilink/bot/{method}", post(ilink)).with_state(s.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // Set before anything reads it; this file's one test is the only one that does.
    std::env::set_var("HC_WEIXIN_API", &base);

    let app = app();
    let (book, _) = shelf(&app);
    let model = Scripted::new(vec![]);
    turn_on(&app, "shelf", model.clone());
    let (reader_id, reader) = member(&app, "shelf", "xiaoli", "读者").await;
    let (_, keeper) = member(&app, "shelf", "laowang", "管理员").await;
    // An admin's own connection, from before any of this.
    cms_harness::auth::create_admin(&app.ledger().conn(), "boss@test", "builder", Some("secret-pass")).unwrap();
    let admins = link::create(&app.ledger().conn(), link::Kind::Telegram, 1, "5", &json!({ "token": "42:secret-token" })).unwrap();
    let wx = |method: &str, cookie: String, body: Option<Value>| {
        let (app, req) = (app.clone(), match method { "POST" => Request::post("/api/v1/assistant/weixin"), "DELETE" => Request::delete("/api/v1/assistant/weixin"), _ => Request::get("/api/v1/assistant/weixin") });
        async move { ask(&app, req, "/shelf/", Some(&cookie), body).await }
    };

    // Nothing yet; nobody without a session of this surface starts one.
    assert_eq!(wx("GET", reader.clone(), None).await, (StatusCode::OK, json!({ "state": "none", "stage": "none", "say": "", "since": null, "svg": null, "qr": null })));
    assert_eq!(ask(&app, Request::post("/api/v1/assistant/weixin"), "/shelf/", None, None).await.0, StatusCode::UNAUTHORIZED);
    // They start: the surface is told what to draw, and where the scan stands as it goes.
    s.lock().unwrap().statuses = vec![json!({ "status": "wait" }), json!({ "status": "need_verifycode" })];
    let (status, begun) = wx("POST", reader.clone(), None).await;
    assert_eq!((status, &begun["state"], &begun["qr"]), (StatusCode::OK, &json!("waiting"), &json!("https://liteapp.weixin.qq.com/q/1")), "{begun}");
    assert!(begun["svg"].as_str().unwrap().starts_with("<svg") && begun["say"].as_str().unwrap().contains("扫"));
    until("the phone asks for digits", async || wx("GET", reader.clone(), None).await.1["state"] == "code").await;
    // Another member's state is their own.
    assert_eq!(wx("GET", keeper.clone(), None).await.1, json!({ "state": "none", "stage": "none", "say": "", "since": null, "svg": null, "qr": null }));
    assert_eq!(wx("POST", keeper.clone(), Some(json!({ "digits": "2468" }))).await.0, StatusCode::CONFLICT, "they have no sign-in under way");
    // The digits go on, and the phone confirms: connected, as this member's, the bot's token sealed.
    s.lock().unwrap().statuses = vec![json!({ "status": "confirmed", "bot_token": "bot-token-1", "ilink_bot_id": "shelf@im.bot", "baseurl": format!("{base}/"), "ilink_user_id": "xiaoli@im.wechat" })];
    assert_eq!(wx("POST", reader.clone(), Some(json!({ "digits": "2468" }))).await.0, StatusCode::OK);
    until("connected", async || wx("GET", reader.clone(), None).await.1["state"] == "connected").await;
    let (member_id, surface, peer, sealed): (i64, String, String, String) = app.conn().query_row("SELECT member_id, surface, peer, sealed FROM member_connections", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap();
    assert_eq!((member_id, surface.as_str(), peer.as_str()), (reader_id, "shelf", "xiaoli@im.wechat"));
    assert!(!sealed.contains("bot-token-1"));
    assert!(ask(&app, Request::get("/api/v1/assistant"), "/shelf/", Some(&reader), None).await.1["weixin"]["since"].is_string());

    // What the paired account writes is what the member says: a read runs, a change is asked about in the chat,
    // with the model's sentence, the call itself, and how to decide.
    model.then(vec![call("r", "read_books", json!({})), call("c", "change_books", json!({ "summary": "借一本《三体》", "body": { "action": "borrow", "id": book } }))]);
    says_in_wechat(&s, "m1", "xiaoli@im.wechat", "帮我借一本三体");
    until("the change is asked about", async || sent(&s).iter().any(|(_, text)| text.contains("回复「同意」"))).await;
    let (to, asked) = sent(&s).last().unwrap().clone();
    assert_eq!(to, "xiaoli@im.wechat");
    assert!(asked.contains("借一本《三体》") && asked.contains("books") && asked.contains("action：borrow") && asked.contains(&format!("id：{book}")) && asked.contains("「不要」"), "{asked}");
    assert_eq!(stock(&app, book), (2, 0));
    assert!(model.heard.lock().unwrap()[0][0].content.iter().any(|b| matches!(b, cms_harness::llm::Block::Text(t) if t == "帮我借一本三体")));

    // Someone else's 同意 is not heard at all; nor is the browser's conversation this one.
    says_in_wechat(&s, "m2", "stranger@im.wechat", "同意");
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    assert_eq!(stock(&app, book), (2, 0));
    let browser = ask(&app, Request::get("/api/v1/assistant"), "/shelf/", Some(&reader), None).await.1;
    assert_eq!((browser["messages"].as_array().unwrap().len(), &browser["pending"]), (0, &Value::Null), "the browser's conversation is another one");
    // The paired account's reply runs it, once, and the turn carries on.
    model.then(vec![done("借好了，还剩 1 本。")]);
    says_in_wechat(&s, "m3", "xiaoli@im.wechat", "同意");
    until("it is done and said", async || sent(&s).iter().any(|(_, text)| text == "借好了，还剩 1 本。")).await;
    assert_eq!(stock(&app, book), (1, 1));
    // With nothing waiting, the same word is a word for the assistant.
    // (Said with Markdown marks: WeChat gets the words, without the marks.)
    model.then(vec![done("**现在**没有等你同意的事。")]);
    says_in_wechat(&s, "m4", "xiaoli@im.wechat", "同意");
    until("it is only a word now", async || sent(&s).iter().any(|(_, text)| text == "现在没有等你同意的事。")).await;
    assert_eq!(stock(&app, book), (1, 1));
    // 不要 drops what waits.
    model.then(vec![call("c2", "change_books", json!({ "summary": "再借一本", "body": { "action": "borrow", "id": book } }))]);
    says_in_wechat(&s, "m5", "xiaoli@im.wechat", "再借一本");
    until("asked again", async || sent(&s).iter().filter(|(_, text)| text.contains("回复「同意」")).count() == 2).await;
    says_in_wechat(&s, "m6", "xiaoli@im.wechat", "不要");
    until("declined", async || sent(&s).iter().any(|(_, text)| text == "好，这一步不做。")).await;
    assert_eq!(stock(&app, book), (1, 1));

    // Another member starts and thinks better of it.
    s.lock().unwrap().statuses = vec![json!({ "status": "wait" })];
    assert_eq!(wx("POST", keeper.clone(), None).await.1["state"], "waiting");
    assert_eq!(wx("DELETE", keeper.clone(), None).await.1, json!({ "ok": true, "disconnected": true }));
    assert_eq!(wx("GET", keeper.clone(), None).await.1, json!({ "state": "none", "stage": "none", "say": "", "since": null, "svg": null, "qr": null }));

    // The member is turned off: the connection ends, and what the account writes then is answered by nobody.
    ok(&app, &builder(), "set_member_status", json!({ "id": reader_id, "status": "disabled", "note": "n" }));
    until("the connection is gone", async || rows(&app, "member_connections") == 0).await;
    let before = sent(&s).len();
    says_in_wechat(&s, "m7", "xiaoli@im.wechat", "还在吗");
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    assert_eq!(sent(&s).len(), before);

    // The admin's connection was never touched by any of it.
    assert_eq!(rows(&app, "connections"), 1);
    assert!(link::get(&app.ledger().conn(), admins).is_some_and(|c| c.admin_id == 1 && c.peer == "5" && c.state == "on"));

    // An admin's own WeChat gets the back office's assistant's Markdown as plain text too.
    let chat = Scripted::new(vec![done("## 改好了\n**首页标题**已经改短，`草稿`还没发布。")]);
    app.set_model(chat);
    let boss = link::create(&app.ledger().conn(), link::Kind::Weixin, 1, "boss@im.wechat", &json!({ "token": "bot-token-2", "bot_id": "admin@im.bot", "base_url": base, "cursor": "" })).unwrap();
    link::start(&app, boss);
    says_in_wechat(&s, "a1", "boss@im.wechat", "把首页标题改短");
    until("the admin is answered in plain text", async || sent(&s).iter().any(|(to, text)| to == "boss@im.wechat" && text == "【改好了】\n首页标题已经改短，草稿还没发布。")).await;
}
