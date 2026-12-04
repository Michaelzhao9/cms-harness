//! What a hunt through the assistant's side found: the conversation loop, the model clients, the chat apps, wrap.
//! Each test is the smallest thing that went wrong before its fix: a history a provider would refuse, a worker
//! that could not be stopped or spun, a lock taken twice, a page read as the wrong text.
mod common;

use axum::extract::{Path, State};
use axum::routing::{get as route_get, post};
use axum::{Json, Router};
use cms_harness::channels::link::{self, Kind};
use cms_harness::chat;
use cms_harness::llm::{Anthropic, Block, BoxFut, Message, Model, Provider, Reply, Role, Settings, Stop, ToolDef, Usage, DEFAULT_MODEL};
use cms_harness::web::session::AdminUser;
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::Notify;

// ---- what the tests share ----

/// What this file points elsewhere through the environment, set once before any test reads it: the stand-ins'
/// addresses are bound here and served by the one test that uses each.
struct Env {
    telegram: Mutex<Option<std::net::TcpListener>>,
    pages: Mutex<Option<std::net::TcpListener>>,
    /// Where the stand-in for `claude` writes down how it was started.
    claude_log: std::path::PathBuf,
}

fn env() -> &'static Env {
    static ENV: OnceLock<Env> = OnceLock::new();
    ENV.get_or_init(|| {
        let listen = || {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.set_nonblocking(true).unwrap();
            l
        };
        let (telegram, pages) = (listen(), listen());
        std::env::set_var("HC_TELEGRAM_API", format!("http://{}", telegram.local_addr().unwrap()));
        std::env::set_var("HC_FETCH_ALLOW_PRIVATE", "1");
        let dir = common::scratch::root().join(format!("hc-bughunt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (fake, claude_log) = (dir.join("claude"), dir.join("log.jsonl"));
        std::fs::write(&fake, format!("#!/bin/sh\nexec python3 -I {}/tests/fake_claude.py \"$@\"\n", env!("CARGO_MANIFEST_DIR"))).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::env::set_var("HC_CLAUDE_BIN", &fake);
        std::env::set_var("FAKE_LOG", &claude_log);
        Env { telegram: Mutex::new(Some(telegram)), pages: Mutex::new(Some(pages)), claude_log }
    })
}

fn served(kept: &Mutex<Option<std::net::TcpListener>>, router: Router) {
    let listener = tokio::net::TcpListener::from_std(kept.lock().unwrap().take().expect("one test serves each stand-in")).unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
}

/// What the model was sent each time it was asked.
type Seen = Vec<Vec<Message>>;

/// A model that answers from a script and remembers what it was sent; with a gate, it waits there first.
#[derive(Default)]
struct Scripted {
    replies: Mutex<VecDeque<Reply>>,
    seen: Mutex<Seen>,
    gate: Option<Arc<Notify>>,
}

impl Model for Scripted {
    fn send<'a>(&'a self, _: &'a str, _: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            self.seen.lock().unwrap().push(messages.to_vec());
            if let Some(g) = &self.gate {
                g.notified().await;
            }
            self.replies.lock().unwrap().pop_front().ok_or_else(|| "script ran out".to_string())
        })
    }
}

fn says(content: Vec<Block>, stop: Stop) -> Reply {
    Reply { content, stop, usage: Usage::default() }
}

fn call(id: &str, name: &str, input: Value) -> Block {
    Block::ToolUse { id: id.into(), name: name.into(), input }
}

fn done(text: &str) -> Reply {
    says(vec![Block::Text(text.into())], Stop::EndTurn)
}

fn script(app: &Shared, replies: Vec<Reply>) -> Arc<Scripted> {
    let m = Arc::new(Scripted { replies: Mutex::new(replies.into()), ..Default::default() });
    app.set_model(m.clone());
    m
}

fn admin() -> AdminUser {
    AdminUser { id: 1, email: "builder@test".into(), role: "builder".into(), csrf: "c".into(), token_hash: "tok-builder".into(), prefs: json!({}), ends: None, top: false }
}

/// Says `text` as the admin and waits for the turn to end.
async fn turn(app: &Shared, text: &str) -> chat::Conversation {
    let u = admin();
    chat::start(app.clone(), &u, text.into(), vec![], None).unwrap();
    for _ in 0..500 {
        let c = app.chat.get(&u.token_hash);
        if !c.running {
            return c;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the turn did not finish");
}

fn is_result(b: &Block) -> bool {
    matches!(b, Block::ToolResult { .. })
}

/// A history every provider takes: no message without content, every tool call answered in the message after it,
/// and in a message of answers the answers first.
fn sound(messages: &[Message]) {
    let short: Vec<String> = messages.iter().map(|m| format!("{:?}{:?}", m.role, m.content.iter().map(|b| format!("{b:?}").chars().take(60).collect::<String>()).collect::<Vec<_>>())).collect();
    for (i, m) in messages.iter().enumerate() {
        assert!(!m.content.is_empty(), "message {i} is empty: {short:#?}");
        let answered: Vec<&str> = messages.get(i + 1).into_iter().flat_map(|next| &next.content).filter_map(|b| if let Block::ToolResult { tool_use_id, .. } = b { Some(tool_use_id.as_str()) } else { None }).collect();
        for b in &m.content {
            if let Block::ToolUse { id, .. } = b {
                assert!(answered.contains(&id.as_str()), "call {id} of message {i} has no answer: {short:#?}");
            }
        }
        let (last_result, first_other) = (m.content.iter().rposition(is_result), m.content.iter().position(|b| !is_result(b)));
        assert!(last_result.zip(first_other).is_none_or(|(r, o)| r < o), "message {i} has words before an answer: {short:#?}");
    }
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never happened: {what}");
}

// ---- the conversation ----

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_cut_short_leaves_no_call_unanswered_in_the_history() {
    env();
    let app = app();
    // Cut off in the middle of writing a file: the call is half there, and it is not what the reply stopped for.
    let cut = says(vec![Block::Text("我来写首页。".into()), call("t1", "write_site_file", json!({ "_raw": "{\"path\": \"index.html\", \"content\": \"<h1>" }))], Stop::MaxTokens);
    let refused = says(vec![call("t2", "delete_site_file", json!({ "path": "index.html", "note": "删" }))], Stop::Refusal(None));
    let m = script(&app, vec![cut, done("好，分两步。"), refused, done("在。")]);
    let c = turn(&app, "做一个首页").await;
    assert!(c.error.as_deref().is_some_and(|e| e.contains("截断")), "{:?}", c.error);
    assert!(c.steps.is_empty(), "a call the reply did not stop for is not run: {:?}", c.steps);
    assert_eq!(turn(&app, "那分几步做").await.error, None);
    assert!(turn(&app, "把首页删了").await.error.is_some());
    turn(&app, "还在吗").await;
    let seen = m.seen.lock().unwrap();
    sound(&seen[1]);
    sound(&seen[3]);
    assert!(seen[1].iter().any(|m| m.content.contains(&Block::Text("我来写首页。".into()))), "what it said before the cut is kept");
}

#[test]
fn an_answer_that_calls_tools_stopped_for_them_whatever_the_service_calls_it() {
    let answer = |finish: &str| json!({ "choices": [{ "finish_reason": finish, "message": { "role": "assistant", "content": null,
        "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "get_record", "arguments": "{\"id\": 1}" } }] } }] });
    assert_eq!(cms_harness::llm::parse_openai(answer("tool_calls")).unwrap().stop, Stop::ToolUse);
    assert_eq!(cms_harness::llm::parse_openai(answer("stop")).unwrap().stop, Stop::ToolUse, "some services say stop on an answer that calls");
    assert_eq!(cms_harness::llm::parse_openai(answer("length")).unwrap().stop, Stop::MaxTokens, "cut short is cut short");
    let plain = json!({ "choices": [{ "finish_reason": "stop", "message": { "role": "assistant", "content": "好" } }] });
    assert_eq!(cms_harness::llm::parse_openai(plain).unwrap().stop, Stop::EndTurn);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_with_nothing_in_it_is_not_kept() {
    env();
    let app = app();
    // Nothing at all; then "I stopped to call tools" with no call in it.
    let m = script(&app, vec![says(vec![], Stop::EndTurn), done("在。"), says(vec![Block::Text("我看看。".into())], Stop::ToolUse), done("看完了。")]);
    assert_eq!(turn(&app, "在吗").await.error, None);
    turn(&app, "在吗？").await;
    sound(&m.seen.lock().unwrap()[1]);
    turn(&app, "看看首页").await;
    assert_eq!(m.seen.lock().unwrap().len(), 3, "a reply that calls nothing ends the turn: the model is not asked again with no answers");
    turn(&app, "怎么样").await;
    sound(&m.seen.lock().unwrap()[3]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_too_long_for_the_model_is_cut_and_says_so() {
    env();
    let app = app();
    // Three bytes a character, after a few of one: a cut by bytes alone would land inside a character.
    let big = format!("/* {} */", "样式".repeat(150_000));
    ok(&app, &builder(), "write_site_file", json!({ "path": "big.css", "content": big, "note": "很大的样式" }));
    let m = script(&app, vec![says(vec![call("t1", "get_site_file", json!({ "path": "big.css" }))], Stop::ToolUse), done("太大了，不整个读。")]);
    assert_eq!(turn(&app, "看看 big.css").await.error, None);
    let seen = m.seen.lock().unwrap();
    let Some(Block::ToolResult { content, is_error, .. }) = seen[1].last().unwrap().content.first() else { panic!("{:?}", seen[1].last()) };
    assert!(!is_error && content.len() < 250_000, "{} bytes went to the model", content.len());
    assert!(content.starts_with("{\"") && content.contains("太长") && content.contains("edit_site_file"), "it says what was left out and what to do: …{}", content.chars().rev().take(120).collect::<String>().chars().rev().collect::<String>());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_happened_meanwhile_is_said_after_the_answers_to_the_models_calls() {
    env();
    let app = app();
    news(&app);
    let id = ok(&app, &builder(), "create_record", json!({ "collection": "news", "data": { "title": "旧闻" }, "note": "种子" }))["id"].as_i64().unwrap();
    let asks = says(vec![call("g1", "get_record", json!({ "id": id })), call("q1", "ask_user", json!({ "question": "确定删掉这条吗？", "options": ["删", "不删"] }))], Stop::ToolUse);
    let m = script(&app, vec![asks, done("没有删。")]);
    assert!(turn(&app, "把旧闻删了").await.question.is_some());
    // Decided on a card while the question waits.
    chat::notice(&app, "tok-builder", "（管理员同意了发布申请 #1，已经上线：第 1 次发布。）".into());
    assert_eq!(turn(&app, "不删").await.error, None);
    let seen = m.seen.lock().unwrap();
    sound(&seen[1]);
    let answer = seen[1].last().unwrap();
    assert_eq!(answer.content.iter().filter(|b| is_result(b)).count(), 2);
    assert!(answer.content.iter().any(|b| matches!(b, Block::Text(t) if t.contains("发布申请 #1"))), "and the notice is still said: {answer:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_left_behind_is_forgotten_and_one_in_use_is_not() {
    env();
    let app = app();
    // A session that was never logged out of, a chat app's conversation, and a turn that is running.
    chat::notice(&app, "tok-gone", "（留下的一句）".into());
    chat::notice(&app, "channel:7", "（聊天软件里的一句）".into());
    let gate = Arc::new(Notify::new());
    app.set_model(Arc::new(Scripted { gate: Some(gate), ..Default::default() }));
    chat::start(app.clone(), &admin(), "慢慢做".into(), vec![], None).unwrap();
    app.chat.forget_idle(Duration::ZERO);
    assert_eq!(app.chat.version("tok-gone"), (0, 0, false), "nothing has changed in it for that long");
    assert!(app.chat.version("channel:7").0 != 0, "a chat app's goes with its connection");
    assert!(app.chat.version("tok-builder").2, "one that is running is in use");
    chat::stop(&app, "tok-builder");
}

// ---- the model clients ----

#[tokio::test]
async fn a_tool_call_cut_off_by_the_limit_is_a_reply_cut_short_not_bad_json() {
    env();
    let stream = |stop: &str| {
        let events = [
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 9}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "我来写首页。"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "tu_1", "name": "write_site_file", "input": {}}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"path\": \"index.html\", \"content\": \"<h1>"}}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 16000}}),
            json!({"type": "message_stop"}),
        ];
        let body: String = events.iter().map(|e| format!("event: {}\ndata: {}\n\n", e["type"].as_str().unwrap(), e)).collect();
        ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], body)
    };
    let replies = Arc::new(Mutex::new(VecDeque::from([stream("max_tokens"), stream("tool_use")])));
    let router = Router::new().route("/v1/messages", post(move || {
        let replies = replies.clone();
        async move { replies.lock().unwrap().pop_front().unwrap() }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let model = Anthropic::new(Settings { provider: Provider::Anthropic, api_key: Some("sk-test".into()), model: DEFAULT_MODEL.into(), base_url: base });
    let asked = [Message::user_text("做一个首页")];
    let ask = || model.stream("", &[], &asked, Arc::new(|_: &str| {}));
    let reply = ask().await.expect("cut short at the limit is an answer, not an error");
    assert_eq!((reply.stop, reply.content), (Stop::MaxTokens, vec![Block::Text("我来写首页。".into())]), "without the call that was never finished");
    // Anywhere else, arguments that do not read are the model's mistake and are said as one.
    assert!(ask().await.unwrap_err().contains("不是合法 JSON"));
}

/// The stand-in `claude` waits for its tools' answers. A turn that ended without bringing them (the admin pressed
/// Stop while they ran) leaves it waiting for good: it goes when the conversation moves on without it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_code_nobody_will_answer_is_let_go_when_the_conversation_moves_on() {
    let log = &env().claude_log;
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 is not here: the stand-in for claude cannot run, so this test checks nothing");
        return;
    }
    let tools: Vec<ToolDef> = ["get_record", "list_records"].map(|name| ToolDef { name: name.into(), description: "读记录".into(), input_schema: json!({"type": "object"}) }).to_vec();
    let model = cms_harness::claude_code::Client { model: "sonnet".into(), data_dir: log.with_file_name("data"), files_as_text: false.into() };
    let sink: cms_harness::llm::TextSink = Arc::new(|_: &str| {});
    let unanswered = |reply: &Reply, said: &str| Message { role: Role::User, content: reply.tool_uses().map(|(id, ..)| Block::ToolResult { tool_use_id: id.into(), content: said.into(), is_error: true }).collect() };

    let mut history = vec![Message::user_text("第 7 条写了什么")];
    let reply = model.stream("", &tools, &history, sink.clone()).await.unwrap();
    assert_eq!(reply.stop, Stop::ToolUse);
    // Where the first process listens for its tools' answers: gone with the process.
    let started: Value = serde_json::from_str(std::fs::read_to_string(log).unwrap().lines().next().unwrap()).unwrap();
    let args: Vec<&str> = started["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    let servers: Value = serde_json::from_str(args[args.iter().position(|a| *a == "--mcp-config").unwrap() + 1]).unwrap();
    let folder = std::path::Path::new(servers["mcpServers"]["harness"]["args"][1].as_str().unwrap()).parent().unwrap().to_path_buf();
    assert!(folder.exists());

    // The admin stopped the turn: the chat wrote the answers into the history itself and never came back with them.
    history.push(unanswered(&reply, "管理员让这一轮停下了，这一步没有做。"));
    history.insert(1, reply.into_message());
    history.push(Message::user_text("算了，换一件事"));
    let reply = model.stream("", &tools, &history, sink.clone()).await.unwrap();
    assert!(!folder.exists(), "the process that will never be answered is ended, not kept for two hours");

    // The new one is answered, so that nothing of this test is left running.
    history.push(reply.clone().into_message());
    history.push(Message { role: Role::User, content: reply.tool_uses().map(|(id, ..)| Block::ToolResult { tool_use_id: id.into(), content: "标题：开业".into(), is_error: false }).collect() });
    assert_eq!(model.stream("", &tools, &history, sink).await.unwrap().stop, Stop::EndTurn);
}

// ---- chat apps ----

#[derive(Default)]
struct Tg {
    updates: Vec<Value>,
    sent: Vec<Value>,
    /// The number each poll asked from.
    asked: Vec<i64>,
}

/// Telegram, as far as a worker sees it: a poll gets what is numbered from where it asks, at once when there is
/// any, and what is sent is kept.
async fn tg(State(s): State<Arc<Mutex<Tg>>>, Path((_, method)): Path<(String, String)>, Json(body): Json<Value>) -> Json<Value> {
    match method.as_str() {
        "getUpdates" => {
            let from = body["offset"].as_i64().unwrap_or(0);
            let batch: Vec<Value> = {
                let mut s = s.lock().unwrap();
                s.asked.push(from);
                s.updates.iter().filter(|u| u["update_id"].as_i64() >= Some(from)).cloned().collect()
            };
            if batch.is_empty() {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            Json(json!({ "ok": true, "result": batch }))
        }
        "sendMessage" => {
            s.lock().unwrap().sent.push(body);
            Json(json!({ "ok": true, "result": true }))
        }
        _ => Json(json!({ "ok": true, "result": true })),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_telegram_worker_moves_past_what_it_does_not_hear_and_hears_stop_while_a_turn_runs() {
    let s: Arc<Mutex<Tg>> = Default::default();
    served(&env().telegram, Router::new().route("/{bot}/{method}", post(tg)).with_state(s.clone()));
    let app = app();
    let gate = Arc::new(Notify::new());
    let m = Arc::new(Scripted { gate: Some(gate.clone()), ..Default::default() });
    app.set_model(m.clone());
    let id = {
        let conn = app.ledger().conn();
        cms_harness::auth::create_admin(&conn, "builder@test", "builder", Some("secret-pass")).unwrap();
        let admin: i64 = conn.query_row("SELECT id FROM admins WHERE email = 'builder@test'", [], |r| r.get(0)).unwrap();
        link::create(&conn, Kind::Telegram, admin, "5", &json!({ "token": "42:secret-token", "offset": 0 })).unwrap()
    };
    let message = |n: i64, from: Value, chat: Value, text: &str| json!({ "update_id": n, "message": { "chat": chat, "from": from, "text": text } });

    // An anonymous admin of a group the bot was added to: not a person, so nothing to hear, and still read.
    s.lock().unwrap().updates.push(message(10, json!({ "id": 1087968824, "is_bot": true }), json!({ "id": -9, "type": "group" }), "/x"));
    link::start(&app, id);
    tokio::time::sleep(Duration::from_millis(800)).await;
    let asked = s.lock().unwrap().asked.clone();
    assert_eq!(asked.last(), Some(&11), "the next poll asks from after it");
    assert!(asked.len() < 15, "and is not the same poll over and over: {} polls in under a second", asked.len());

    // A turn that takes long, and the person's "停" while it runs.
    let me = || (json!({ "id": 5 }), json!({ "id": 5, "type": "private" }));
    s.lock().unwrap().updates.push(message(11, me().0, me().1, "慢慢做一件事"));
    until("the turn reached the model", || !m.seen.lock().unwrap().is_empty()).await;
    s.lock().unwrap().updates.push(message(12, me().0, me().1, "停"));
    until("the stop was heard while the turn ran", || s.lock().unwrap().sent.iter().any(|m| m["text"].as_str().is_some_and(|t| t.contains("停下了")))).await;
    until("the turn ended there", || !app.chat.get(&format!("channel:{id}")).running).await;
    assert!(link::disconnect(&app, id).unwrap());
}

/// With no reader to be had (a database in memory, `HC_READERS=0`) a read holds the writer. Run by hand: a turn
/// that hangs on a lock is left behind when this fails, instead of being waited for.
#[test]
fn the_assistant_disconnects_a_chat_app_where_reads_use_the_writer() {
    env();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let (app, id, out) = {
        let _in = rt.enter();
        let app = app();
        let (admin, id) = {
            let conn = app.ledger().conn();
            cms_harness::auth::create_admin(&conn, "builder@test", "builder", Some("secret-pass")).unwrap();
            let admin: i64 = conn.query_row("SELECT id FROM admins WHERE email = 'builder@test'", [], |r| r.get(0)).unwrap();
            (admin, link::create(&conn, Kind::Telegram, admin, "5", &json!({ "token": "42:secret-token" })).unwrap())
        };
        let which = json!({ "id": id });
        let asked = cms_harness::channels::assist::call(&app, admin, cms_harness::channels::assist::DISCONNECT, &which);
        let out = rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), asked).await });
        (app, id, out)
    };
    rt.shutdown_background();
    assert!(matches!(out, Ok(Ok(_))), "it waited for the writer it was already holding: {:?}", out.map(|r| r.map(|(said, _)| said)));
    assert!(link::get(&app.ledger().conn(), id).is_none());
}

// ---- pages from the web, and a wrapped project ----

#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_is_not_utf8_is_read_as_what_it_says() {
    let page = "<html><head><title>公司简介</title></head><body><p>成立于二〇〇一年，主营打击乐器。</p></body></html>";
    let (gbk, _, _) = encoding_rs::GBK.encode(page);
    let gbk = gbk.into_owned();
    assert!(std::str::from_utf8(&gbk).is_err());
    let listener = &env().pages;
    let at = format!("http://{}/about", listener.lock().unwrap().as_ref().unwrap().local_addr().unwrap());
    served(listener, Router::new().route("/about", route_get(move || {
        let gbk = gbk.clone();
        async move { ([(axum::http::header::CONTENT_TYPE, "text/html")], gbk) }
    })));
    let read = cms_harness::websearch::fetch(&at).await.unwrap();
    assert_eq!((read["title"].as_str().unwrap(), read["text"].as_str().unwrap()), ("公司简介", "成立于二〇〇一年，主营打击乐器。"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_whose_name_ends_in_index_is_checked_at_its_own_address() {
    env();
    let app = app();
    let page = |body: &str| format!("<!doctype html><html lang=\"zh\"><head><meta charset=\"utf-8\"><title>页</title></head><body>{body}</body></html>");
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": page("<a href=\"/reindex\">重建索引</a>"), "note": "首页" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "reindex.html", "content": page("<a href=\"/nowhere\">去</a>"), "note": "另一页" }));
    let check = ok(&app, &builder(), "check_end", json!({ "end": "" }));
    let found = check["problems"].as_array().unwrap().iter().any(|p| p["kind"] == "broken_link" && p["file"] == "reindex.html" && p["at"] == "/nowhere");
    assert!(found, "reindex.html is the page at /reindex, not the one at /re: {check}");
}
