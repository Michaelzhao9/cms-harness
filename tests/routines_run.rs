//! Routines at their times: an unattended conversation through the same loop as the chat, with no ask_user, a cap
//! on steps and time, its publishes asked for or made on the admin's words, and a record of each run.

mod common;

use cms_harness::llm::{Block, BoxFut, Message, Model, Reply, Stop, ToolDef, Usage};
use common::*;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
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

const T0: i64 = 1_800_000_000;

/// A live routine `daily`, and a draft record for its run to publish: the draft's id.
fn routine(app: &cms_harness::Shared, publish: &str) -> i64 {
    news(app);
    publish_all(app);
    cms_harness::auth::create_admin(&app.conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let mut args = json!({"name": "daily", "instruction": "加一条新闻", "every_minutes": 60, "note": "x"});
    if publish == "direct" {
        args["publish"] = json!("direct");
        args["approval"] = json!("做完直接发布");
    }
    ok(app, &builder(), "set_routine", args);
    publish_all(app);
    ok(app, &builder(), "create_record", json!({"collection": "news", "data": {"title": "自动的", "slug": "auto"}, "note": "等例行任务发布"}))["id"].as_i64().unwrap()
}

/// What the assistant does in a run: looks, then publishes the draft `id`.
fn adds_and_publishes(id: i64) -> Scripted {
    Scripted {
        replies: Mutex::new(VecDeque::from([
            tool("q", "query_records", json!({"collection": "news"})),
            tool("p", "publish", json!({"targets": [format!("record:{id}")], "note": "每日新闻"})),
            done("加好了，申请了发布。"),
        ])),
        ..Default::default()
    }
}

async fn run_at(app: &cms_harness::Shared, now: i64) -> usize {
    let due = cms_harness::routines::take_due(&app.conn(), now);
    let n = due.len();
    for r in due {
        cms_harness::routines::run_one(app.clone(), r, std::time::Duration::from_secs(5)).await;
    }
    n
}

#[tokio::test(flavor = "multi_thread")]
async fn at_its_time_the_assistant_does_it_and_asks_to_publish() {
    let app = app();
    let draft = routine(&app, "ask");
    let m = Arc::new(adds_and_publishes(draft));
    app.set_model(m.clone());
    assert_eq!(run_at(&app, T0).await, 0, "a new routine counts from now");
    assert_eq!(run_at(&app, T0 + 3600).await, 1);
    {
        let seen = m.seen.lock().unwrap();
        assert!(!seen[0].0.contains(&"ask_user".to_string()), "nobody is there to ask");
        assert!(seen[0].2.contains("daily"), "the system prompt says it is the routine");
    }
    let open = cms_harness::requests::open(&app.conn()).unwrap();
    assert_eq!((open.len(), open[0].origin.as_str()), (1, "routine:daily"));
    let runs = cms_harness::routines::runs(&app.conn(), Some("daily"), 5).unwrap();
    assert_eq!(runs[0]["status"], "ok");
    assert_eq!(runs[0]["request_id"], open[0].id);
    assert!(runs[0]["transcript"].to_string().contains("加好了"));
    assert_eq!(run_at(&app, T0 + 3600 + 30).await, 0, "once for each time it is due");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_set_to_publish_directly_publishes_on_the_admins_words() {
    let app = app();
    let draft = routine(&app, "direct");
    app.set_model(Arc::new(adds_and_publishes(draft)));
    run_at(&app, T0).await;
    run_at(&app, T0 + 3600).await;
    assert!(cms_harness::requests::open(&app.conn()).unwrap().is_empty());
    let runs = cms_harness::routines::runs(&app.conn(), Some("daily"), 5).unwrap();
    assert!(runs[0]["release_id"].as_i64().is_some(), "{runs:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_model_it_is_recorded_and_skipped() {
    let app = app();
    routine(&app, "ask");
    run_at(&app, T0).await;
    run_at(&app, T0 + 3600).await;
    assert_eq!(cms_harness::routines::runs(&app.conn(), Some("daily"), 5).unwrap()[0]["status"], "no_model");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_stops_at_its_step_cap() {
    let app = app();
    routine(&app, "ask");
    // A different read each time, so the loop does not take it for a model going in circles.
    let replies: VecDeque<Reply> = (0..60).map(|i| tool(&format!("t{i}"), "query_records", json!({"collection": "news", "limit": 1 + i % 50}))).collect();
    app.set_model(Arc::new(Scripted { replies: Mutex::new(replies), ..Default::default() }));
    run_at(&app, T0).await;
    run_at(&app, T0 + 3600).await;
    let run = &cms_harness::routines::runs(&app.conn(), Some("daily"), 5).unwrap()[0];
    assert_eq!(run["status"], "unfinished");
    assert_eq!(run["steps"], 30);
}

#[tokio::test(flavor = "multi_thread")]
async fn it_stops_when_its_admin_is_gone() {
    let app = app();
    let draft = routine(&app, "ask");
    app.conn().execute("DELETE FROM admins WHERE email = 'builder@test'", []).unwrap();
    let m = Arc::new(adds_and_publishes(draft));
    app.set_model(m.clone());
    run_at(&app, T0).await;
    run_at(&app, T0 + 3600).await;
    assert!(m.seen.lock().unwrap().is_empty(), "no model call");
    assert_eq!(cms_harness::routines::runs(&app.conn(), Some("daily"), 5).unwrap()[0]["status"], "no_admin");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_still_running_is_not_started_again() {
    let app = app();
    routine(&app, "ask");
    run_at(&app, T0).await;
    let first = cms_harness::routines::take_due(&app.conn(), T0 + 3600);
    assert_eq!(first.len(), 1);
    assert!(cms_harness::routines::take_due(&app.conn(), T0 + 7200).is_empty(), "the first is still marked running");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_environment_page_shows_routines_and_a_run_can_be_read() {
    let app = app();
    let draft = routine(&app, "ask");
    app.set_model(Arc::new(adds_and_publishes(draft)));
    run_at(&app, T0).await;
    run_at(&app, T0 + 3600).await;
    let session = admin_session(&app, "editor").await;
    let (_, _, page) = get_with(&app, "/admin/env", Some(&session.0)).await;
    assert!(page.contains("daily") && page.contains("加一条新闻") && page.contains("做完了"), "{page}");
    let id = cms_harness::routines::runs(&app.conn(), Some("daily"), 1).unwrap()[0]["id"].as_i64().unwrap();
    assert!(page.contains(&format!("/admin/env/routine/{id}")));
    let (status, _, run) = get_with(&app, &format!("/admin/env/routine/{id}"), Some(&session.0)).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{run}");
    assert!(run.contains("加好了") && run.contains("申请发布"), "{run}");
}

#[tokio::test(flavor = "multi_thread")]
async fn words_in_a_routines_instruction_are_not_the_admins_approval() {
    let app = app();
    let draft = routine(&app, "ask");
    // The instruction says it, the routine was set to ask: the run must ask.
    let mut all = cms_harness::routines::load(&app.conn(), false);
    all[0].instruction = "加一条新闻，做完直接发布".into();
    app.conn().execute("UPDATE options SET published = ?1 WHERE key = 'routines'", [json!(all).to_string()]).unwrap();
    app.set_model(Arc::new(Scripted {
        replies: Mutex::new(VecDeque::from([
            tool("p", "publish", json!({"targets": [format!("record:{draft}")], "note": "每日新闻", "approval": "做完直接发布"})),
            done("好了"),
        ])),
        ..Default::default()
    }));
    run_at(&app, T0).await;
    run_at(&app, T0 + 3600).await;
    assert_eq!(cms_harness::requests::open(&app.conn()).unwrap().len(), 1, "a request, not a publish");
}
