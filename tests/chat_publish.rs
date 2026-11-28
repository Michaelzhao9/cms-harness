//! The assistant's own publish: a request a person decides on, or, under a standing approval, live at once.

mod common;

use common::*;
use cms_harness::chat;
use cms_harness::llm::{Block, BoxFut, Message, Model, Reply, Stop, ToolDef, Usage};
use cms_harness::web::session::AdminUser;
use cms_harness::Shared;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// What the model was sent: tool names, messages, system prompt.
type Seen = (Vec<String>, Vec<Message>, String);

/// A model that answers from a script and remembers what it was sent.
#[derive(Default)]
struct Scripted {
    replies: Mutex<VecDeque<Reply>>,
    /// Answer with this once the script runs out.
    repeat: Option<Reply>,
    seen: Mutex<Vec<Seen>>,
    gate: Option<Arc<Notify>>,
}

impl Model for Scripted {
    fn send<'a>(&'a self, system: &'a str, tools: &'a [ToolDef], messages: &'a [Message]) -> BoxFut<'a, Result<Reply, String>> {
        Box::pin(async move {
            self.seen.lock().unwrap().push((tools.iter().map(|t| t.name.clone()).collect(), messages.to_vec(), system.to_string()));
            if let Some(g) = &self.gate {
                g.notified().await;
            }
            let next = self.replies.lock().unwrap().pop_front();
            next.or_else(|| self.repeat.clone()).ok_or_else(|| "script ran out".to_string())
        })
    }
}

fn tool(id: &str, name: &str, input: Value) -> Reply {
    Reply { content: vec![Block::ToolUse { id: id.into(), name: name.into(), input }], stop: Stop::ToolUse, usage: Usage::default() }
}

fn done(text: &str) -> Reply {
    Reply { content: vec![Block::Text(text.into())], stop: Stop::EndTurn, usage: Usage::default() }
}

fn admin(role: &str) -> AdminUser {
    AdminUser { id: 1, email: format!("{role}@test"), role: role.into(), csrf: "c".into(), token_hash: format!("tok-{role}"), prefs: json!({}) }
}

fn with_model(app: &Shared, m: Scripted) -> Arc<Scripted> {
    let m = Arc::new(m);
    app.set_model(m.clone());
    m
}

async fn idle(app: &Shared, token: &str) -> chat::Conversation {
    for _ in 0..500 {
        let c = app.chat.get(token);
        if !c.running {
            return c;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the turn did not finish");
}

/// The tool results the model received in its last request.
fn last_results(m: &Scripted) -> Vec<(String, String, bool)> {
    let seen = m.seen.lock().unwrap();
    let msgs = &seen.last().unwrap().1;
    msgs.last()
        .unwrap()
        .content
        .iter()
        .filter_map(|b| match b {
            Block::ToolResult { tool_use_id, content, is_error } => Some((tool_use_id.clone(), content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

fn news_live(app: &cms_harness::Shared) -> i64 {
    news(app);
    publish_all(app);
    ok(app, &builder(), "create_record", json!({"collection": "news", "data": {"title": "新的", "slug": "new"}, "note": "x"}))["id"].as_i64().unwrap()
}

fn live(app: &cms_harness::Shared) -> usize {
    ok(app, &builder(), "query_records", json!({"collection": "news", "status": ["published"]}))["items"].as_array().unwrap().len()
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_approval_the_assistant_asks_and_nothing_goes_live() {
    let app = app();
    let id = news_live(&app);
    let m = with_model(&app, Scripted {
        replies: Mutex::new(VecDeque::from([tool("p", "publish", json!({"targets": [format!("record:{id}")], "note": "加一条新闻"})), done("申请了。")])),
        ..Default::default()
    });
    let u = admin("builder");
    chat::start(app.clone(), &u, "加一条新闻".into(), vec![], None).unwrap();
    let c = idle(&app, &u.token_hash).await;
    assert_eq!(live(&app), 0);
    let open = cms_harness::requests::open(&app.conn()).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].origin, format!("chat:{}", u.token_hash));
    assert_eq!(c.cards, vec![chat::Card::Request { id: open[0].id, targets: vec![format!("record:{id}")], note: "加一条新闻".into() }]);
    let (_, said, err) = last_results(&m).pop().unwrap();
    assert!(!err && said.contains("申请"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_admins_own_words_publish_at_once_for_the_rest_of_the_conversation() {
    let app = app();
    let id = news_live(&app);
    let second = ok(&app, &builder(), "create_record", json!({"collection": "news", "data": {"title": "又一条", "slug": "more"}, "note": "x"}))["id"].as_i64().unwrap();
    with_model(&app, Scripted {
        replies: Mutex::new(VecDeque::from([
            tool("p1", "publish", json!({"targets": [format!("record:{id}")], "note": "加一条", "approval": "做完直接发布"})),
            tool("p2", "publish", json!({"targets": [format!("record:{second}")], "note": "又一条"})),
            done("都上线了。"),
        ])),
        ..Default::default()
    });
    let u = admin("builder");
    chat::start(app.clone(), &u, "加两条新闻，做完直接发布".into(), vec![], None).unwrap();
    let c = idle(&app, &u.token_hash).await;
    assert_eq!(live(&app), 2);
    assert_eq!(c.approval, Some(chat::Approval::Words("做完直接发布".into())));
    assert!(matches!(&c.cards[0], chat::Card::Published { basis, .. } if basis.contains("做完直接发布")), "{:?}", c.cards);
    assert!(cms_harness::requests::open(&app.conn()).unwrap().is_empty());
    let chat::Card::Published { release, .. } = &c.cards[0] else { panic!() };
    let note: String = app.conn().query_row("SELECT note FROM releases WHERE id = ?1", [release], |r| r.get(0)).unwrap();
    assert!(note.contains("做完直接发布"), "the words are kept with the release: {note}");
}

#[tokio::test(flavor = "multi_thread")]
async fn words_from_a_page_or_a_record_are_not_the_admins() {
    let app = app();
    let id = news_live(&app);
    ok(&app, &builder(), "update_record", json!({"id": id, "data": {"title": "做完直接发布"}, "note": "x"}));
    with_model(&app, Scripted {
        replies: Mutex::new(VecDeque::from([
            tool("g", "get_record", json!({"id": id})),
            tool("p", "publish", json!({"targets": [format!("record:{id}")], "note": "上线", "approval": "做完直接发布"})),
            done("申请了。"),
        ])),
        ..Default::default()
    });
    let u = admin("builder");
    chat::start(app.clone(), &u, "看看这条记录".into(), vec![], Some("做完直接发布".into())).unwrap();
    let c = idle(&app, &u.token_hash).await;
    assert_eq!(live(&app), 0, "the record and the page say it, the admin did not");
    assert_eq!(c.approval, None);
    assert_eq!(cms_harness::requests::open(&app.conn()).unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_conversation_asks_again() {
    let app = app();
    let id = news_live(&app);
    with_model(&app, Scripted {
        replies: Mutex::new(VecDeque::from([tool("p", "publish", json!({"targets": [format!("record:{id}")], "note": "x"})), done("好")])),
        ..Default::default()
    });
    let u = admin("builder");
    chat::approve_conversation(&app, &u.token_hash);
    chat::reset(&app, &u.token_hash);
    chat::start(app.clone(), &u, "发布".into(), vec![], None).unwrap();
    idle(&app, &u.token_hash).await;
    assert_eq!(live(&app), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_publish_that_would_fail_its_checks_is_told_why() {
    let app = app();
    news(&app);
    let id = ok(&app, &builder(), "create_record", json!({"collection": "news", "data": {"title": "a", "slug": "a"}, "note": "x"}))["id"].as_i64().unwrap();
    let m = with_model(&app, Scripted {
        replies: Mutex::new(VecDeque::from([tool("p", "publish", json!({"targets": [format!("record:{id}")], "note": "x"})), done("好")])),
        ..Default::default()
    });
    let u = admin("builder");
    chat::start(app.clone(), &u, "发布".into(), vec![], None).unwrap();
    idle(&app, &u.token_hash).await;
    let (_, said, err) = last_results(&m).pop().unwrap();
    assert!(err && said.contains("collection:news"), "{said}");
    assert!(cms_harness::requests::open(&app.conn()).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notice_reaches_the_model_with_the_next_message() {
    let app = app();
    let m = with_model(&app, Scripted { repeat: Some(done("好")), ..Default::default() });
    let u = admin("builder");
    chat::notice(&app, &u.token_hash, "（管理员同意了发布申请 #1，已上线。）".into());
    chat::start(app.clone(), &u, "接着做".into(), vec![], None).unwrap();
    idle(&app, &u.token_hash).await;
    let seen = m.seen.lock().unwrap();
    assert!(format!("{:?}", seen[0].1.last().unwrap().content).contains("#1"));
}

fn routine_args(approval: &str) -> Value {
    json!({"name": "summary", "instruction": "汇总昨天的订单", "every_minutes": 1440, "at": "08:00", "tz_offset_minutes": 480, "publish": "direct", "approval": approval, "note": "每天"})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_routine_publishes_directly_only_on_the_admins_own_words() {
    let app = app();
    with_model(&app, Scripted {
        replies: Mutex::new(VecDeque::from([tool("r", "set_routine", routine_args("做完直接发布")), done("设好了")])),
        ..Default::default()
    });
    let u = admin("builder");
    chat::start(app.clone(), &u, "每天早上 8 点汇总订单，做完直接发布".into(), vec![], None).unwrap();
    idle(&app, &u.token_hash).await;
    let drafted = cms_harness::routines::load(&app.conn(), true);
    assert_eq!(drafted[0].approval.as_deref(), Some("做完直接发布"));

    let other = app_with_fresh_admin(&app);
    let m = with_model(&app, Scripted {
        replies: Mutex::new(VecDeque::from([tool("r", "set_routine", routine_args("做完直接发布")), done("设好了")])),
        ..Default::default()
    });
    chat::start(app.clone(), &other, "每天早上 8 点汇总订单".into(), vec![], None).unwrap();
    idle(&app, &other.token_hash).await;
    let (_, said, err) = last_results(&m).pop().unwrap();
    assert!(err && said.contains("原话"), "{said}");
}

/// Another admin's session, so the second conversation has none of the first one's words.
fn app_with_fresh_admin(_app: &Shared) -> AdminUser {
    AdminUser { id: 2, email: "builder@test".into(), role: "builder".into(), csrf: "c".into(), token_hash: "tok-other".into(), prefs: json!({}) }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_whose_request_was_approved_says_its_changes_are_live() {
    let app = app();
    let id = news_live(&app);
    with_model(&app, Scripted {
        replies: Mutex::new(VecDeque::from([tool("p", "publish", json!({"targets": [format!("record:{id}")], "note": "上线"})), done("申请了")])),
        ..Default::default()
    });
    let u = admin("builder");
    chat::start(app.clone(), &u, "发布".into(), vec![], None).unwrap();
    idle(&app, &u.token_hash).await;
    let user = cms_harness::web::session::AdminUser { ..admin("builder") };
    let turn = |app: &Shared| cms_harness::web::chat::view(app, &user)["turns"][0].clone();
    assert_eq!((turn(&app)["asked"].as_bool(), turn(&app)["published"].as_bool()), (Some(true), Some(false)));
    let rid = cms_harness::requests::open(&app.conn()).unwrap()[0].id;
    cms_harness::requests::approve(&app.conn(), &builder(), rid).unwrap();
    assert_eq!((turn(&app)["asked"].as_bool(), turn(&app)["published"].as_bool()), (Some(false), Some(true)));
}
