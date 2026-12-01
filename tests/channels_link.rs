//! A chat-app connection: what its paired person sends is a turn of their admin's assistant, publishing follows
//! the same rules as in the admin, and nobody else is heard. The model is a script; Telegram is a stand-in.
mod common;
use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use cms_harness::channels::link::{self, Incoming, Kind};
use cms_harness::llm::{Block, BoxFut, Message, Model, Reply, Stop, ToolDef, Usage};
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// A model that answers from a script and remembers what each person's message was.
#[derive(Default)]
struct Scripted {
    replies: Mutex<VecDeque<Reply>>,
    heard: Mutex<Vec<String>>,
}

impl Model for Scripted {
    fn send<'a>(&'a self, _: &'a str, _: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            let last: String = messages.last().into_iter().flat_map(|m| &m.content).map(|b| match b {
                Block::Text(t) => t.clone(),
                Block::ToolResult { content, .. } => content.clone(),
                _ => String::new(),
            }).collect();
            self.heard.lock().unwrap().push(last);
            self.replies.lock().unwrap().pop_front().ok_or_else(|| "script ran out".to_string())
        })
    }
}

fn tool(id: &str, name: &str, input: Value) -> Reply {
    Reply { content: vec![Block::ToolUse { id: id.into(), name: name.into(), input }], stop: Stop::ToolUse, usage: Usage::default() }
}

fn done(text: &str) -> Reply {
    Reply { content: vec![Block::Text(text.into())], stop: Stop::EndTurn, usage: Usage::default() }
}

fn script(app: &Shared, replies: Vec<Reply>) -> Arc<Scripted> {
    let m = Arc::new(Scripted { replies: Mutex::new(replies.into()), ..Default::default() });
    app.set_model(m.clone());
    m
}

/// An admin of `role` and a connection of theirs whose paired person is `5`.
fn connected(app: &Shared, role: &str) -> i64 {
    let conn = app.ledger().conn();
    cms_harness::auth::create_admin(&conn, &format!("{role}@test"), role, Some("secret-pass")).unwrap();
    let admin: i64 = conn.query_row("SELECT id FROM admins WHERE email = ?1", [format!("{role}@test")], |r| r.get(0)).unwrap();
    link::create(&conn, Kind::Telegram, admin, "5", &json!({ "token": "42:secret-token" })).unwrap()
}

async fn says(app: &Shared, id: i64, text: &str) -> Vec<link::Outgoing> {
    link::incoming(app, id, Incoming { text: text.into(), ..Default::default() }, || async {}).await
}

fn live(app: &Shared) -> i64 {
    app.conn().query_row("SELECT count(*) FROM records WHERE published IS NOT NULL", [], |r| r.get(0)).unwrap()
}

fn add_news(n: &str) -> Reply {
    tool(n, "create_record", json!({ "collection": "news", "data": { "title": "开业" }, "note": "加一条" }))
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_paired_person_says_is_a_turn_and_they_decide_its_publish_there() {
    let app = app();
    news(&app);
    publish_all(&app);
    let id = connected(&app, "builder");
    let m = script(&app, vec![add_news("a"), tool("p", "publish", json!({ "targets": ["records:news"], "note": "加一条新闻" })), done("加好了，等你同意发布。")]);
    let out = says(&app, id, "加一条开业的新闻").await;
    assert_eq!(out[0].text, "加好了，等你同意发布。");
    assert!(out[1].text.contains("要发布 1 处改动：加一条新闻") && out[1].text.contains("回复「同意」"), "{out:?}");
    let request = out[1].buttons[0].1.strip_prefix("yes:").unwrap().to_string();
    assert_eq!(out[1].buttons.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(), ["同意发布", "先不发布"]);
    assert_eq!(live(&app), 0, "nothing is live before they say so");
    assert_eq!(m.heard.lock().unwrap()[0], "加一条开业的新闻", "their words, as typed in the admin");

    // A number that is not this conversation's request decides nothing; nor does nonsense.
    assert!(link::decide(&app, id, "yes:999999").await.contains("没有这张"));
    assert!(link::decide(&app, id, "yes:abc").await.contains("没看懂"));
    assert_eq!(live(&app), 0);
    // Their word, where there are no buttons, while the request waits.
    let out = says(&app, id, "同意").await;
    assert!(out[0].text.contains("已发布"), "{out:?}");
    assert_eq!(live(&app), 1);
    let status: String = app.conn().query_row("SELECT status FROM publish_requests WHERE id = ?1", [request.parse::<i64>().unwrap()], |r| r.get(0)).unwrap();
    assert_eq!(status, "approved");

    // With nothing waiting, the same word is a word for the assistant.
    m.replies.lock().unwrap().push_back(done("嗯，还要改什么？"));
    assert_eq!(says(&app, id, "好").await[0].text, "嗯，还要改什么？");
    // A request can be turned down the same way, and the drafts stay.
    m.replies.lock().unwrap().extend([add_news("b"), tool("p2", "publish", json!({ "targets": ["records:news"], "note": "再加一条" })), done("又加了一条。")]);
    let out = says(&app, id, "再加一条").await;
    assert!(link::decide(&app, id, &out[1].buttons[1].1).await.contains("先不发布"));
    assert_eq!(live(&app), 1);

    // A new conversation, and stopping when nothing runs.
    assert!(says(&app, id, "/new").await[0].text.contains("新的对话"));
    assert!(says(&app, id, "停").await[0].text.contains("没有在做的事"));
}

#[tokio::test(flavor = "multi_thread")]
async fn words_given_beforehand_publish_at_once_and_can_be_taken_back_there() {
    let app = app();
    news(&app);
    publish_all(&app);
    let id = connected(&app, "builder");
    script(&app, vec![add_news("a"), tool("p", "publish", json!({ "targets": ["records:news"], "note": "加一条新闻", "approval": "做完直接发布" })), done("加好并发布了。")]);
    let out = says(&app, id, "加一条开业的新闻，做完直接发布").await;
    assert_eq!(live(&app), 1, "{out:?}");
    assert!(out[1].text.contains("已经发布 1 处改动") && out[1].text.contains("做完直接发布"), "on what grounds: {out:?}");
    assert!(out[1].buttons[0].1.starts_with("undo:"));
    let out = says(&app, id, "撤回").await;
    assert!(out[0].text.contains("已撤回"), "{out:?}");
    assert_eq!(live(&app), 0);
    assert!(link::decide(&app, id, &format!("undo:{}", 1)).await.contains("没有这次直接发布"), "once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_is_put_with_its_options_and_a_number_answers_it() {
    let app = app();
    let id = connected(&app, "builder");
    let m = script(&app, vec![tool("q", "ask_user", json!({ "question": "标题用哪一个？", "options": ["盛大开业", "新店开张"] })), done("好，用「新店开张」。")]);
    let out = says(&app, id, "给首页写个标题").await;
    assert!(out.iter().any(|o| o.text.contains("标题用哪一个？") && o.text.contains("1. 盛大开业") && o.text.contains("2. 新店开张")), "{out:?}");
    assert_eq!(says(&app, id, "2").await[0].text, "好，用「新店开张」。");
    assert!(m.heard.lock().unwrap().last().unwrap().contains("新店开张"), "the option, not the digit");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_speaks_only_for_an_admin_who_is_still_there_and_keeps_its_secret_sealed() {
    let app = app();
    let id = connected(&app, "editor");
    let c = link::get(&app.ledger().conn(), id).unwrap();
    assert_eq!((c.kind, c.peer.as_str(), c.state.as_str()), (Kind::Telegram, "5", "on"));
    assert_eq!(c.secret().unwrap()["token"], "42:secret-token");
    let raw: String = app.ledger().conn().query_row("SELECT sealed FROM connections WHERE id = ?1", [id], |r| r.get(0)).unwrap();
    assert!(!raw.contains("secret-token"), "not readable in the database");
    // The admin is removed: the connection does nothing for anyone.
    app.ledger().conn().execute("DELETE FROM admins WHERE id = ?1", [c.admin_id]).unwrap();
    script(&app, vec![done("不该说到这里")]);
    assert!(says(&app, id, "加一条新闻").await[0].text.contains("账号已经不在了"));
    assert!(link::decide(&app, id, "yes:1").await.contains("已经断开"));
    assert!(link::get(&app.ledger().conn(), id).is_none(), "the connection went with the account");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_ends_with_its_admin_and_with_the_old_password() {
    let app = app();
    let id = connected(&app, "builder");
    let admin = link::get(&app.ledger().conn(), id).unwrap().admin_id;
    // Paired again, by whichever admin there is now.
    let again = |app: &Shared| {
        let conn = app.ledger().conn();
        let admin: i64 = conn.query_row("SELECT max(id) FROM admins", [], |r| r.get(0)).unwrap();
        link::create(&conn, Kind::Telegram, admin, "5", &json!({ "token": "42:secret-token" })).unwrap()
    };
    // A reset: whoever had the old password may have paired a chat app of their own.
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("another-pass")).unwrap();
    assert!(link::get(&app.ledger().conn(), id).is_none(), "a reset ends it, like the account's sessions");
    // The admin's own change of password.
    let id = again(&app);
    cms_harness::web::session::change_password(&app.ledger().conn(), admin, "another-pass", "a-third-pass", "").unwrap();
    assert!(link::get(&app.ledger().conn(), id).is_none(), "a new password ends it");
    // The account removed, and the next one made: SQLite gives it the same number (Postgres the next), and the
    // phone that was paired with the old account must not speak as the new one.
    let id = again(&app);
    app.ledger().conn().execute("DELETE FROM admins WHERE id = ?1", [admin]).unwrap();
    cms_harness::auth::create_admin(&app.ledger().conn(), "next@test", "builder", Some("secret-pass")).unwrap();
    script(&app, vec![done("不该说到这里")]);
    assert!(says(&app, id, "加一条新闻").await[0].text.contains("账号已经不在了"));
    assert!(link::list(&app.ledger().conn()).unwrap().is_empty());
    // A database made before the row was tied to its admin does not drop it by itself: making an admin does.
    let id = again(&app);
    let conn = app.ledger().conn();
    let next: i64 = conn.query_row("SELECT max(id) FROM admins", [], |r| r.get(0)).unwrap();
    if conn.engine() == cms_harness::db::Engine::Postgres {
        conn.execute_batch("ALTER TABLE connections DROP CONSTRAINT connections_admin_id_fkey;").unwrap();
        conn.execute("DELETE FROM admins WHERE id = ?1", [next]).unwrap();
    } else {
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute("DELETE FROM admins WHERE id = ?1", [next]).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    }
    assert!(link::get(&conn, id).is_some());
    cms_harness::auth::create_admin(&conn, "third@test", "builder", Some("secret-pass")).unwrap();
    assert!(link::get(&conn, id).is_none(), "left without its admin, it is gone before the number is given out again");
    drop(conn);
    // Ended from the admin's pages: the worker and the conversation go with the row.
    let id = again(&app);
    let conn = app.ledger().conn();
    let third: i64 = conn.query_row("SELECT max(id) FROM admins", [], |r| r.get(0)).unwrap();
    link::end(&app, &conn, &link::of_admin(&conn, third));
    drop(conn);
    assert!(link::get(&app.ledger().conn(), id).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_words_that_say_it_publish_and_a_question_that_waits_takes_the_word() {
    let app = app();
    news(&app);
    publish_all(&app);
    let id = connected(&app, "builder");
    let m = script(&app, vec![add_news("a"), tool("p", "publish", json!({ "targets": ["records:news"], "note": "加一条新闻" })), done("加好了。要我接着整理留言吗？"), done("好的，这就整理。")]);
    let out = says(&app, id, "加一条开业的新闻").await;
    assert!(out[1].text.contains("（record:"), "what would go live is named by the kernel, beside the assistant's note: {out:?}");
    // An everyday yes answers the assistant, whose question may be one that text it read put in its mouth.
    assert_eq!(says(&app, id, "好").await[0].text, "好的，这就整理。");
    assert_eq!(live(&app), 0, "and publishes nothing");
    // A question of the assistant's own waits: "同意" answers it.
    m.replies.lock().unwrap().extend([tool("q", "ask_user", json!({ "question": "同意把标题改成“清仓”吗？", "options": ["同意", "不同意"] })), done("没有改。")]);
    says(&app, id, "标题要不要改").await;
    assert_eq!(says(&app, id, "同意").await[0].text, "没有改。");
    assert_eq!(live(&app), 0);
    // Nothing is asked now: the word decides the request that still waits.
    assert!(says(&app, id, "同意").await[0].text.contains("已发布"));
    assert_eq!(live(&app), 1);
}

// ---- the Telegram worker, end to end ----

#[derive(Default)]
struct Tg {
    updates: VecDeque<Value>,
    sent: Vec<Value>,
    polls: usize,
}

async fn tg(State(s): State<Arc<Mutex<Tg>>>, Path((_, method)): Path<(String, String)>, Json(body): Json<Value>) -> Json<Value> {
    let next = {
        let mut s = s.lock().unwrap();
        match method.as_str() {
            "getUpdates" => {
                s.polls += 1;
                Some(s.updates.pop_front())
            }
            "sendMessage" => {
                s.sent.push(body);
                None
            }
            _ => None,
        }
    };
    match next {
        Some(Some(batch)) => Json(json!({ "ok": true, "result": batch })),
        Some(None) => {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            Json(json!({ "ok": true, "result": [] }))
        }
        None => Json(json!({ "ok": true, "result": true })),
    }
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("never happened: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_telegram_bot_pairs_by_its_link_once_and_then_hears_only_that_person() {
    let s: Arc<Mutex<Tg>> = Default::default();
    let router = Router::new().route("/{bot}/{method}", post(tg)).with_state(s.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    // Set before anything reads it; this is the only test in the file that does.
    std::env::set_var("HC_TELEGRAM_API", format!("http://{}", listener.local_addr().unwrap()));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let app = app();
    let m = script(&app, vec![done("你好，我在。想改什么？")]);
    let admin: i64 = {
        let conn = app.ledger().conn();
        cms_harness::auth::create_admin(&conn, "builder@test", "builder", Some("secret-pass")).unwrap();
        conn.query_row("SELECT id FROM admins WHERE email = 'builder@test'", [], |r| r.get(0)).unwrap()
    };
    let id = link::create(&app.ledger().conn(), Kind::Telegram, admin, "", &json!({ "token": "42:secret-token", "pair": "s3cret_-", "offset": 0 })).unwrap();
    let message = |n: i64, from: i64, text: &str| json!([{ "update_id": n, "message": { "chat": { "id": from, "type": "private" }, "from": { "id": from }, "text": text } }]);
    s.lock().unwrap().updates.extend([
        message(1, 99, "/start guessed"),
        message(2, 99, "加一条新闻"),
        message(3, 5, "/start s3cret_-"),
        message(4, 99, "/start s3cret_-"),
        message(5, 99, "把首页删了"),
        message(6, 5, "在吗 <b>"),
    ]);
    link::start(&app, id);
    until("the owner's message is answered", || s.lock().unwrap().sent.iter().any(|m| m["text"].as_str().is_some_and(|t| t.contains("你好，我在")))).await;
    let sent = s.lock().unwrap().sent.clone();
    let to = |chat: i64| sent.iter().filter(|m| m["chat_id"] == chat).map(|m| m["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(to(99).len(), 1, "a stranger is told once how pairing works, and nothing else: {:?}", to(99));
    assert!(to(99)[0].contains("还没有配对"));
    assert!(to(5)[0].contains("连上了") && to(5)[1].contains("你好，我在"), "{:?}", to(5));
    assert_eq!(*m.heard.lock().unwrap(), ["在吗 <b>"], "only the paired person reaches the assistant");
    let c = link::get(&app.ledger().conn(), id).unwrap();
    assert_eq!(c.peer, "5");
    let secret = c.secret().unwrap();
    assert!(secret["pair"].is_null() && secret["offset"] == 7, "the link pairs once, and what was read is not read again: {secret}");

    // Disconnected: the worker stops asking.
    assert!(link::disconnect(&app, id).unwrap());
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let polls = s.lock().unwrap().polls;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(s.lock().unwrap().polls, polls);
}
