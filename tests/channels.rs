//! The chat-app clients against stand-ins for Tencent's iLink service and Telegram's Bot API: what each sends,
//! and what it makes of each answer. Nothing here has met the real services. One test walks both, since each is
//! found through the process's environment.
use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use cms_harness::channels::{telegram, weixin, Fault};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Seen {
    base: String,
    /// What the next status asks answer, in order; the last one repeats.
    statuses: Vec<Value>,
    /// Every request: (path, headers, query, body).
    calls: Vec<(String, HeaderMap, HashMap<String, String>, Value)>,
    /// What the next polls answer, in order.
    polls: Vec<Value>,
    codes: u32,
    /// Telegram: what each method answers next (status, body); methods not listed answer `{ok: true, result: true}`.
    telegram: HashMap<String, Vec<(u16, Value)>>,
}

type Shared = Arc<Mutex<Seen>>;

const KEY: [u8; 16] = *b"0123456789abcdef";
const TOKEN: &str = "42:secret-token";

fn sealed(plain: &[u8]) -> Vec<u8> {
    let pad = 16 - plain.len() % 16;
    let mut out = plain.to_vec();
    out.extend(std::iter::repeat_n(pad as u8, pad));
    let cipher = aes::Aes128::new(GenericArray::from_slice(&KEY));
    out.as_chunks_mut::<16>().0.iter_mut().for_each(|b| cipher.encrypt_block(GenericArray::from_mut_slice(b)));
    out
}

async fn weixin_post(State(s): State<Shared>, Path(method): Path<String>, h: HeaderMap, Query(q): Query<HashMap<String, String>>, Json(body): Json<Value>) -> Json<Value> {
    let mut s = s.lock().unwrap();
    s.calls.push((method.clone(), h, q, body));
    Json(match method.as_str() {
        "get_bot_qrcode" => {
            s.codes += 1;
            json!({ "qrcode": format!("code-{}", s.codes), "qrcode_img_content": format!("https://liteapp.weixin.qq.com/q/{}", s.codes) })
        }
        "getupdates" => {
            if s.polls.is_empty() {
                json!({ "ret": 0, "msgs": [] })
            } else {
                s.polls.remove(0)
            }
        }
        "getconfig" => json!({ "ret": 0, "typing_ticket": "ticket-1" }),
        _ => json!({ "ret": 0 }),
    })
}

async fn weixin_status(State(s): State<Shared>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let mut s = s.lock().unwrap();
    s.calls.push(("get_qrcode_status".into(), h, q, Value::Null));
    Json(if s.statuses.len() > 1 { s.statuses.remove(0) } else { s.statuses[0].clone() })
}

async fn weixin_media(Query(q): Query<HashMap<String, String>>) -> impl IntoResponse {
    match q["encrypted_query_param"].as_str() {
        "pic-1" => (StatusCode::OK, sealed(b"\x89PNG a picture")),
        "file-1" => (StatusCode::OK, sealed("报价单的内容".as_bytes())),
        _ => (StatusCode::NOT_FOUND, vec![]),
    }
}

async fn telegram_call(State(s): State<Shared>, Path((bot, method)): Path<(String, String)>, h: HeaderMap, Json(body): Json<Value>) -> impl IntoResponse {
    let mut s = s.lock().unwrap();
    s.calls.push((format!("tg:{method}"), h, HashMap::new(), body));
    if bot != format!("bot{TOKEN}") {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "ok": false, "error_code": 401, "description": "Unauthorized" })));
    }
    match s.telegram.get_mut(&method).filter(|q| !q.is_empty()).map(|q| q.remove(0)) {
        Some((status, body)) => (StatusCode::from_u16(status).unwrap(), Json(body)),
        None => (StatusCode::OK, Json(json!({ "ok": true, "result": true }))),
    }
}

async fn telegram_file(Path((bot, path)): Path<(String, String)>) -> impl IntoResponse {
    if bot == format!("bot{TOKEN}") && path == "documents/file_7.pdf" {
        (StatusCode::OK, b"%PDF-1.7 a file".to_vec())
    } else {
        (StatusCode::NOT_FOUND, vec![])
    }
}

async fn stand_in() -> Shared {
    let s: Shared = Default::default();
    let app = Router::new()
        .route("/ilink/bot/get_qrcode_status", get(weixin_status))
        .route("/ilink/bot/{method}", post(weixin_post))
        .route("/c2c/download", get(weixin_media))
        .route("/{bot}/{method}", post(telegram_call))
        .route("/file/{bot}/{*path}", get(telegram_file))
        .with_state(s.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    s.lock().unwrap().base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    s
}

fn last(s: &Shared, method: &str) -> (HeaderMap, HashMap<String, String>, Value) {
    let s = s.lock().unwrap();
    let c = s.calls.iter().rev().find(|c| c.0 == method).unwrap_or_else(|| panic!("no call to {method}"));
    (c.1.clone(), c.2.clone(), c.3.clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chat_app_clients_speak_their_services_protocols() {
    let s = stand_in().await;
    let base = s.lock().unwrap().base.clone();
    // Set before anything reads them; this file's one test is the only one that does.
    std::env::set_var("HC_WEIXIN_API", &base);
    std::env::set_var("HC_WEIXIN_CDN", format!("{base}/c2c"));
    std::env::set_var("HC_TELEGRAM_API", &base);

    // ======== WeChat: signing in by QR code ========
    let confirmed = json!({ "status": "confirmed", "bot_token": "bot-token-1", "ilink_bot_id": "abc@im.bot", "baseurl": format!("{base}/"), "ilink_user_id": "owner@im.wechat" });
    s.lock().unwrap().statuses = vec![json!({ "status": "wait" }), json!({ "status": "scaned" }), json!({ "status": "confirmed_but_need_verifycode" }), json!({ "status": "need_verifycode" }), json!({ "status": "scaned" }), confirmed.clone()];
    let mut login = weixin::Login::start().await.unwrap();
    assert_eq!(login.show, "https://liteapp.weixin.qq.com/q/1", "what the phone scans is the link, not the code");
    let (h, q, body) = last(&s, "get_bot_qrcode");
    assert_eq!((q["bot_type"].as_str(), &body), ("3", &json!({ "local_token_list": [] })));
    assert_eq!((h["authorizationtype"].to_str().unwrap(), h["ilink-app-id"].to_str().unwrap(), h["ilink-app-clientversion"].to_str().unwrap()), ("ilink_bot_token", "bot", "132106"));
    let uin = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(&h["x-wechat-uin"]).unwrap()).unwrap();
    assert!(uin.parse::<u32>().is_ok() && !h.contains_key("authorization"), "a random number, and no token yet");

    assert_eq!(login.poll().await.unwrap(), weixin::Scan::Waiting);
    let (h, q, _) = last(&s, "get_qrcode_status");
    assert_eq!(q, HashMap::from([("qrcode".to_string(), "code-1".to_string())]), "asked by the code, with no digits");
    assert!(h.contains_key("ilink-app-id") && !h.contains_key("authorizationtype") && !h.contains_key("x-wechat-uin"));
    assert_eq!(login.poll().await.unwrap(), weixin::Scan::Scanned);
    // The phone shows digits: they go with the next ask, wrong ones are asked for again, right ones are dropped.
    assert_eq!(login.poll().await.unwrap(), weixin::Scan::NeedsDigits);
    login.pin("12 34");
    assert_eq!(login.poll().await.unwrap(), weixin::Scan::NeedsDigits, "those were wrong");
    assert_eq!(last(&s, "get_qrcode_status").1["verify_code"], "1234");
    login.pin("5678");
    assert_eq!(login.poll().await.unwrap(), weixin::Scan::Scanned);
    assert_eq!(last(&s, "get_qrcode_status").1["verify_code"], "5678");
    let account = match login.poll().await.unwrap() {
        weixin::Scan::Confirmed(a) => a,
        other => panic!("{other:?}"),
    };
    assert!(!last(&s, "get_qrcode_status").1.contains_key("verify_code"), "accepted digits are not sent again");
    assert_eq!((account.token.as_str(), account.bot_id.as_str(), account.user_id.as_str(), account.base_url.as_str()), ("bot-token-1", "abc@im.bot", "owner@im.wechat", base.as_str()));
    assert!(!format!("{account:?}").contains("bot-token-1"), "the token is never printed");

    // A code that runs out is replaced three times, then the person is asked to start again.
    s.lock().unwrap().statuses = vec![json!({ "status": "expired" })];
    let mut login = weixin::Login::start().await.unwrap();
    let first = login.show.clone();
    for _ in 0..3 {
        assert_eq!(login.poll().await.unwrap(), weixin::Scan::NewCode);
    }
    assert_ne!(login.show, first, "a new code to draw");
    assert_eq!(login.poll().await.unwrap(), weixin::Scan::GaveUp);
    // A sign-in that points anywhere but Tencent is not taken.
    s.lock().unwrap().statuses = vec![json!({ "status": "confirmed", "bot_token": "t", "ilink_bot_id": "b", "baseurl": "https://evil.example", "ilink_user_id": "u" })];
    assert!(weixin::Login::start().await.unwrap().poll().await.is_err());
    s.lock().unwrap().statuses = vec![json!({ "status": "binded_redirect" })];
    assert_eq!(weixin::Login::start().await.unwrap().poll().await.unwrap(), weixin::Scan::AlreadyBound);

    // ======== WeChat: messages ========
    let media = |param: &str| json!({ "encrypt_query_param": param, "aes_key": base64::engine::general_purpose::STANDARD.encode(hex::encode(KEY)), "encrypt_type": 1 });
    s.lock().unwrap().polls = vec![
        json!({ "ret": 0, "get_updates_buf": "cursor-2", "longpolling_timeout_ms": 1000, "msgs": [
            { "message_id": "9007199254740993", "from_user_id": "owner@im.wechat", "to_user_id": "abc@im.bot", "message_type": 1, "context_token": "ctx-1",
              "item_list": [{ "type": 1, "text_item": { "text": "把首页标题改短" } }, { "type": 2, "image_item": { "media": media("pic-1") } }, { "type": 4, "file_item": { "media": media("file-1"), "file_name": "报价.txt", "len": "18" } },
                            { "type": 3, "voice_item": { "media": media("voice-1"), "text": "语音里说的话" } }] },
            { "message_id": 12, "from_user_id": "abc@im.bot", "message_type": 2, "item_list": [{ "type": 1, "text_item": { "text": "the bot's own" } }] },
            { "message_id": 13, "from_user_id": "abc@im.bot", "message_type": 1, "item_list": [{ "type": 1, "text_item": { "text": "from the bot's id" } }] },
            { "message_id": 14, "from_user_id": "stranger@im.wechat", "group_id": "room-1", "message_type": 1, "context_token": "ctx-2", "item_list": [{ "type": 1, "text_item": { "text": "路过" } }] },
        ] }),
        json!({ "ret": 0, "msgs": [] }),
        json!({ "ret": 0, "errcode": -14, "errmsg": "session expired" }),
        json!({ "ret": -2, "errmsg": "freq limit" }),
    ];
    let polled = weixin::updates(&account, "", None).await.unwrap();
    let (h, _, body) = last(&s, "getupdates");
    assert_eq!(h["authorization"].to_str().unwrap(), "Bearer bot-token-1");
    assert_eq!(body["get_updates_buf"], "");
    assert!(body["base_info"]["channel_version"].as_str().unwrap().starts_with("2.4.10/cms-harness-"), "{}", body["base_info"]);
    assert_eq!((polled.cursor.as_deref(), polled.hold), (Some("cursor-2"), Some(std::time::Duration::from_secs(1))));
    assert_eq!(polled.updates.len(), 2, "what the bot said itself is not a message from a person");
    let (mine, theirs) = (&polled.updates[0], &polled.updates[1]);
    assert_eq!((mine.id.as_str(), mine.from.as_str(), mine.context.as_str(), mine.text.as_str(), mine.in_group), ("9007199254740993", "owner@im.wechat", "ctx-1", "把首页标题改短", false));
    assert_eq!(mine.sent.iter().map(|x| x.kind).collect::<Vec<_>>(), [weixin::Kind::Picture, weixin::Kind::File, weixin::Kind::Voice]);
    assert_eq!((mine.sent[1].name.as_deref(), mine.sent[2].transcript.as_deref()), (Some("报价.txt"), Some("语音里说的话")));
    assert_eq!((theirs.from.as_str(), theirs.in_group), ("stranger@im.wechat", true), "who may speak is decided above this module");
    // What was sent in is fetched and opened with its key.
    assert_eq!(weixin::download(&mine.sent[0]).await.unwrap(), b"\x89PNG a picture");
    assert_eq!(weixin::download(&mine.sent[1]).await.unwrap(), "报价单的内容".as_bytes());
    assert!(weixin::download(&mine.sent[2]).await.is_err(), "one the service does not have");
    // The next poll starts where the last left off; no news is no error.
    let polled = weixin::updates(&account, "cursor-2", polled.hold).await.unwrap();
    assert_eq!(last(&s, "getupdates").2["get_updates_buf"], "cursor-2");
    assert!(polled.updates.is_empty() && polled.cursor.is_none());
    assert_eq!(weixin::updates(&account, "cursor-2", None).await.unwrap_err(), Fault::SignedOut, "scan again");
    assert_eq!(weixin::updates(&account, "cursor-2", None).await.unwrap_err(), Fault::Slow(30));

    // An answer goes to the person with the token of their latest message.
    weixin::send(&account, "owner@im.wechat", "ctx-1", "改好了，等你同意发布。").await.unwrap();
    let msg = last(&s, "sendmessage").2["msg"].clone();
    assert_eq!((&msg["to_user_id"], &msg["context_token"], &msg["message_type"], &msg["message_state"]), (&json!("owner@im.wechat"), &json!("ctx-1"), &json!(2), &json!(2)));
    assert_eq!(msg["item_list"], json!([{ "type": 1, "text_item": { "text": "改好了，等你同意发布。" } }]));
    assert!(msg["client_id"].as_str().unwrap().len() > 10);
    weixin::typing(&account, "owner@im.wechat", "ctx-1", true).await;
    assert_eq!(last(&s, "sendtyping").2["typing_ticket"], "ticket-1");
    assert_eq!(last(&s, "sendtyping").2["status"], 1);

    // ======== Telegram ========
    s.lock().unwrap().telegram.insert("getMe".into(), vec![(200, json!({ "ok": true, "result": { "id": 42, "is_bot": true, "first_name": "站点助手", "username": "site_helper_bot" } }))]);
    let bot = telegram::me(TOKEN).await.unwrap();
    assert_eq!((bot.id, bot.username.as_str()), (42, "site_helper_bot"));
    assert_eq!(telegram::pairing_link(&bot, "s3cret_-"), "https://t.me/site_helper_bot?start=s3cret_-");
    // A token that is not one: said as signed out, and the token is in no error.
    let e = telegram::me("1:wrong").await.unwrap_err();
    assert_eq!(e, Fault::SignedOut);
    std::env::set_var("HC_TELEGRAM_API", "http://127.0.0.1:1");
    let e = telegram::me(TOKEN).await.unwrap_err();
    assert!(matches!(&e, Fault::Other(said) if !said.contains("secret-token") && !said.contains("bot42")), "{e:?}");
    std::env::set_var("HC_TELEGRAM_API", &base);

    s.lock().unwrap().telegram.insert("getUpdates".into(), vec![
        (200, json!({ "ok": true, "result": [
            { "update_id": 100, "message": { "chat": { "id": 5, "type": "private" }, "from": { "id": 5 }, "text": "/start s3cret_-" } },
            { "update_id": 101, "message": { "chat": { "id": 5, "type": "private" }, "from": { "id": 5 }, "caption": "这份报价放到产品页", "document": { "file_id": "f7", "file_name": "报价.pdf" } } },
            { "update_id": 102, "edited_message": { "chat": { "id": 5 } } },
            { "update_id": 103, "callback_query": { "id": "q1", "from": { "id": 5 }, "message": { "chat": { "id": 5 } }, "data": "yes:3" } },
        ] })),
        (429, json!({ "ok": false, "error_code": 429, "description": "Too Many Requests", "parameters": { "retry_after": 7 } })),
    ]);
    let events = telegram::updates(TOKEN, 0).await.unwrap();
    let body = last(&s, "tg:getUpdates").2;
    assert_eq!((&body["offset"], &body["allowed_updates"]), (&json!(0), &json!(["message", "callback_query"])));
    assert_eq!(events.iter().map(|e| e.0).collect::<Vec<_>>(), [100, 101, 103], "what is not a message or a press is passed over");
    assert_eq!(events[0].1, telegram::Event::Message { chat: 5, from: 5, private: true, text: "/start s3cret_-".into(), sent: vec![] });
    let telegram::Event::Message { sent, .. } = &events[1].1 else { panic!() };
    s.lock().unwrap().telegram.insert("getFile".into(), vec![(200, json!({ "ok": true, "result": { "file_id": "f7", "file_path": "documents/file_7.pdf" } })), (200, json!({ "ok": true, "result": { "file_path": "../../etc/passwd" } }))]);
    assert_eq!(telegram::download(TOKEN, &sent[0]).await.unwrap(), b"%PDF-1.7 a file");
    assert!(telegram::download(TOKEN, &sent[0]).await.is_err(), "a path that leaves the files folder is not asked for");
    assert_eq!(telegram::updates(TOKEN, 104).await.unwrap_err(), Fault::Slow(7));

    telegram::send(TOKEN, 5, &format!("改好了：<b>{}</b>", telegram::plain("标题 <新>")), &[("同意发布", "yes:3"), ("先不发布", "no:3")]).await.unwrap();
    let body = last(&s, "tg:sendMessage").2;
    assert_eq!((&body["chat_id"], &body["parse_mode"], &body["text"]), (&json!(5), &json!("HTML"), &json!("改好了：<b>标题 &lt;新&gt;</b>")));
    assert_eq!(body["reply_markup"]["inline_keyboard"], json!([[{ "text": "同意发布", "callback_data": "yes:3" }, { "text": "先不发布", "callback_data": "no:3" }]]));
    telegram::send(TOKEN, 5, "没有按钮", &[]).await.unwrap();
    assert!(last(&s, "tg:sendMessage").2.get("reply_markup").is_none());
    telegram::answer(TOKEN, "q1", "已发布").await;
    assert_eq!(last(&s, "tg:answerCallbackQuery").2, json!({ "callback_query_id": "q1", "text": "已发布" }));
    telegram::typing(TOKEN, 5).await;
    assert_eq!(last(&s, "tg:sendChatAction").2["action"], "typing");
    telegram::commands(TOKEN, &[("new", "开始一段新对话"), ("stop", "停下")]).await.unwrap();
    assert_eq!(last(&s, "tg:setMyCommands").2["commands"][1], json!({ "command": "stop", "description": "停下" }));
}
