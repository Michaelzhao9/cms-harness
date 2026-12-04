//! Timers: a function the environment calls by itself, a draft until published like everything else.

mod common;

use axum::http::StatusCode;
use common::*;
use cms_harness::timers::run_due;
use cms_harness::Shared;
use serde_json::{json, Value};

/// 2027-01-15 08:00:00 UTC, on the hour.
const T0: i64 = 1_800_000_000;
const MIN: i64 = 60;

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写函数"}));
}

fn timer(app: &Shared, args: Value) -> Value {
    ok(app, &builder(), "set_timer", args)
}

/// A live `log` collection the jobs write a line into, and what is in it.
fn log(app: &Shared) {
    ok(app, &builder(), "create_collection", json!({"name": "log", "title": "记录", "note": "x", "fields": [{"name": "line", "title": "内容", "type": "text"}]}));
}

fn lines(app: &Shared) -> Vec<String> {
    let found = ok(app, &reader(), "query_records", json!({"collection": "log", "status": ["published"], "sort": "id", "limit": 100}));
    found["items"].as_array().unwrap().iter().map(|i| i["data"]["line"].as_str().unwrap().to_string()).collect()
}

fn listed(app: &Shared, name: &str) -> Value {
    ok(app, &reader(), "list_timers", json!({})).as_array().unwrap().iter().find(|t| t["name"] == name).cloned().unwrap_or(Value::Null)
}

const TICK: &str = "export default function (req) {\n  db.create('log', { line: [req.method, req.path, req.timer.name, req.timer.due, String(req.member), JSON.stringify(req.headers)].join(' ') });\n}";

#[test]
fn a_timer_is_a_draft_until_it_is_published() {
    let app = app();
    let e = err(&app, &builder(), "set_timer", json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 10, "note": "清理"}));
    assert!(e.contains("/_fn/_jobs/sweep") && e.contains("write_site_file"), "what it calls must be there: {e}");
    log(&app);
    file(&app, "_fn/_jobs/sweep.js", TICK);
    for (bad, part) in [
        (json!({"name": "Sweep 1", "path": "/_fn/_jobs/sweep", "every_minutes": 10, "note": "x"}), "name"),
        (json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 0, "note": "x"}), "every_minutes"),
        (json!({"name": "sweep", "path": "_fn/_jobs/sweep", "every_minutes": 10, "note": "x"}), "path"),
        (json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 1440, "at": "25:00", "note": "x"}), "HH:MM"),
        (json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 90, "at": "03:00", "note": "x"}), "1440"),
        (json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 1440, "at": "03:00", "tz_offset_minutes": 5000, "note": "x"}), "tz_offset_minutes"),
        (json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 10, "note": " "}), "note"),
    ] {
        let e = err(&app, &builder(), "set_timer", bad.clone());
        assert!(e.contains(part), "{bad}: {e}");
    }
    assert!(err(&app, &editor(), "set_timer", json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 10, "note": "x"})).contains("structure"));

    let made = timer(&app, json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 10, "note": "每十分钟清理一次"}));
    assert_eq!((made["status"].as_str(), made["path"].as_str(), made["every_minutes"].as_i64()), (Some("draft"), Some("/_fn/_jobs/sweep"), Some(10)), "{made}");
    assert!(ok(&app, &reader(), "list_pending", json!({}))["items"].to_string().contains("setting:timers"), "it waits in the review like any change");
    assert_eq!(run_due(&app, T0), 0);
    assert_eq!(run_due(&app, T0 + 60 * MIN), 0, "a draft is never run");

    publish_all(&app);
    assert_eq!(listed(&app, "sweep")["status"], "published");
    timer(&app, json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 1440, "at": "03:00", "tz_offset_minutes": 480, "note": "改成每天凌晨"}));
    let t = listed(&app, "sweep");
    assert_eq!((t["status"].as_str(), t["at"].as_str(), t["tz_offset_minutes"].as_i64()), (Some("changed"), Some("03:00"), Some(480)), "{t}");

    let gone = ok(&app, &builder(), "delete_timer", json!({"name": "sweep", "note": "不要了"}));
    assert_eq!(gone["status"], "deleting", "{gone}");
    assert_eq!(listed(&app, "sweep")["status"], "deleting", "still running until the deletion is published");
    publish_all(&app);
    assert_eq!(ok(&app, &reader(), "list_timers", json!({})), json!([]));
    assert!(err(&app, &builder(), "delete_timer", json!({"name": "sweep", "note": "x"})).contains("sweep"));
}

#[tokio::test]
async fn the_environment_calls_a_live_timer_when_it_is_due() {
    let app = app();
    log(&app);
    ok(&app, &builder(), "set_member_login", json!({"enabled": true, "note": "登录"}));
    ok(&app, &builder(), "set_end", json!({"name": "staff", "title": "店员端", "enter": "members", "note": "建店员端"}));
    file(&app, "staff/_fn/_jobs/tick.js", TICK);
    timer(&app, json!({"name": "tick", "path": "/staff/_fn/_jobs/tick", "every_minutes": 10, "note": "每十分钟"}));
    publish_all(&app);

    assert_eq!(run_due(&app, T0 + MIN), 0, "a new timer counts from now: the time before it existed is not made up for");
    assert_eq!(run_due(&app, T0 + 10 * MIN - 1), 0, "not yet");
    assert_eq!(run_due(&app, T0 + 10 * MIN + 7), 1);
    // The environment is calling: no member, no request, and the door of the surface it is in is not in the way.
    assert_eq!(lines(&app), ["TIMER /staff/_fn/_jobs/tick tick 2027-01-15T08:10:00Z null {}"]);
    assert_eq!(run_due(&app, T0 + 10 * MIN + 37), 0, "once for each time it is due");
    assert_eq!(run_due(&app, T0 + 20 * MIN), 1);

    // The server was down for three hours: the timer runs once, for the latest time it was due.
    assert_eq!(run_due(&app, T0 + 200 * MIN + 5), 1);
    assert_eq!(lines(&app).len(), 3, "what was missed is not replayed: {:?}", lines(&app));
    assert!(lines(&app)[2].contains("2027-01-15T11:20:00Z"), "{:?}", lines(&app));
    let last = &listed(&app, "tick")["last_run"];
    assert_eq!((last["at"].as_str(), last["failed"].as_bool()), (Some("2027-01-15 11:20:05"), Some(false)), "{last}");

    // A file with no address is the job's alone: nobody outside can call it.
    let (s, _, _) = get(&app, "/staff/_fn/_jobs/tick", None).await;
    assert!(s == StatusCode::NOT_FOUND || s == StatusCode::UNAUTHORIZED, "{s}");

    // Changing when it runs starts the count again; it does not run at once for the new times.
    timer(&app, json!({"name": "tick", "path": "/staff/_fn/_jobs/tick", "every_minutes": 1440, "at": "20:00", "tz_offset_minutes": 480, "note": "每天晚上八点"}));
    publish_all(&app);
    assert_eq!(run_due(&app, T0 + 201 * MIN), 0);
    assert_eq!(run_due(&app, T0 + 4 * 60 * MIN - 1), 0, "20:00 in UTC+8 is 12:00 UTC");
    assert_eq!(run_due(&app, T0 + 4 * 60 * MIN), 1);
    assert!(lines(&app)[3].contains("2027-01-15T12:00:00Z"), "{:?}", lines(&app));
    assert_eq!(run_due(&app, T0 + 27 * 60 * MIN), 0);
    assert_eq!(run_due(&app, T0 + 28 * 60 * MIN + 1), 1, "and the next day");
}

#[test]
fn a_long_job_works_in_slices_and_a_failed_run_is_on_record() {
    let app = app();
    log(&app);
    for i in 0..25 {
        ok(&app, &builder(), "create_record", json!({"collection": "log", "data": {"line": format!("旧的 {i}")}, "note": "x"}));
    }
    // One record a slice, to make the job long.
    file(&app, "_fn/_jobs/clean.js", "export default function (req) {\n  const left = db.query('log', { limit: 1 });\n  if (!left.total) return { again: false };\n  db.delete('log', left.items[0].id);\n  return { again: true, left: left.total - 1 };\n}");
    file(&app, "_fn/_jobs/broken.js", "export default function (req) { db.create('log', { line: '写了一半' }); throw new Error('清不动了'); }");
    timer(&app, json!({"name": "clean", "path": "/_fn/_jobs/clean", "every_minutes": 60, "note": "每小时清理"}));
    publish_all(&app);
    assert_eq!(lines(&app).len(), 25);

    run_due(&app, T0);
    assert_eq!(run_due(&app, T0 + 60 * MIN), 1);
    assert_eq!(lines(&app).len(), 5, "twenty slices in one round, each a transaction of its own");
    // What the list says of it: how long the round took, and that it had work left when the round ran out.
    let last = &listed(&app, "clean")["last_run"];
    assert!(last["ms"].as_u64().is_some() && last["slices"] == 20 && last["unfinished"] == true, "{last}");
    assert_eq!(run_due(&app, T0 + 60 * MIN + 30), 1, "a job that asked for more goes on in the next round");
    let last = &listed(&app, "clean")["last_run"];
    assert!(last["slices"] == 6 && last["unfinished"] == false, "five records and the slice that found none: {last}");
    assert!(lines(&app).is_empty());
    assert_eq!(run_due(&app, T0 + 61 * MIN), 0, "and rests once it says it is done");
    assert_eq!(listed(&app, "clean")["last_run"]["failed"], false);

    timer(&app, json!({"name": "broken", "path": "/_fn/_jobs/broken", "every_minutes": 5, "note": "会出错的"}));
    publish_all(&app);
    run_due(&app, T0 + 61 * MIN);
    assert_eq!(run_due(&app, T0 + 65 * MIN), 1);
    assert!(lines(&app).is_empty(), "a run that fails keeps nothing, as for any function");
    assert_eq!(listed(&app, "broken")["last_run"]["failed"], true);
    let logged = ok(&app, &reader(), "function_log", json!({"path": "/_fn/_jobs/broken"}));
    assert!(logged[0]["method"] == "TIMER" && logged[0]["error"].as_str().unwrap().contains("清不动了"), "the reason is in the function log: {logged}");
    assert_eq!(run_due(&app, T0 + 66 * MIN), 0, "it is not tried again before its next time");
}

#[test]
fn a_timer_does_not_go_live_without_the_function_it_calls() {
    let app = app();
    file(&app, "_fn/_jobs/sweep.js", "export default () => 1");
    timer(&app, json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 10, "note": "x"}));
    let e = err(&app, &builder(), "publish", json!({"targets": ["setting:timers"], "note": "只发定时任务"}));
    assert!(e.contains("sweep") && e.contains("/_fn/_jobs/sweep"), "{e}");
    publish_all(&app);
    ok(&app, &builder(), "delete_site_file", json!({"path": "_fn/_jobs/sweep.js", "note": "删掉"}));
    let e = err(&app, &builder(), "publish", json!({"note": "删函数"}));
    assert!(e.contains("sweep"), "nor is its function taken away from under it: {e}");
}

#[test]
fn a_function_is_tried_the_way_a_timer_would_call_it() {
    let app = app();
    file(&app, "_fn/_jobs/sweep.js", "export default (req) => ({ again: true, method: req.method, timer: req.timer, member: req.member })");
    let r = ok(&app, &reader(), "run_function", json!({"path": "/_fn/_jobs/sweep", "timer": true}));
    assert_eq!((r["status"].as_i64(), r["body"]["method"].as_str(), r["body"]["again"].as_bool()), (Some(200), Some("TIMER"), Some(true)), "{r}");
    assert!(r["body"]["timer"]["name"].is_string() && r["body"]["timer"]["due"].as_str().unwrap().ends_with('Z') && r["body"]["member"].is_null(), "{r}");
    let r = ok(&app, &reader(), "run_function", json!({"path": "/_fn/_jobs/sweep"}));
    assert!(r["status"] == 404 && r["error"].as_str().unwrap().contains("timer"), "a visitor cannot reach it, and the answer says how to try it: {r}");
    assert!(err(&app, &reader(), "run_function", json!({"path": "/_fn/_jobs/sweep", "timer": true, "member": {"kind": "x"}})).contains("member"));
}

#[tokio::test]
async fn the_timers_page_lists_the_timers() {
    let app = app();
    let session = admin_session(&app, "builder").await;
    let cookie = session.0.clone();
    let (_, _, env) = get_with(&app, "/admin/timers", Some(&cookie)).await;
    assert!(!env.contains("t-timers") && env.contains("还没有定时任务"), "no timers, no list: {env}");

    file(&app, "_fn/_jobs/sweep.js", "export default () => 1");
    file(&app, "_fn/_jobs/broken.js", "export default () => { throw new Error('x') }");
    timer(&app, json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 10, "note": "x"}));
    timer(&app, json!({"name": "broken", "path": "/_fn/_jobs/broken", "every_minutes": 10, "note": "x"}));
    publish_all(&app);
    timer(&app, json!({"name": "nightly", "path": "/_fn/_jobs/sweep", "every_minutes": 1440, "at": "03:30", "tz_offset_minutes": 480, "note": "x"}));
    run_due(&app, T0);
    run_due(&app, T0 + 10 * MIN);

    let (_, _, home) = get_with(&app, "/admin", Some(&cookie)).await;
    // The page is in the nav, directly above the operations page.
    let at = home.find("href=\"/admin/timers\"").expect("the page is in the nav");
    assert!(at < home.find("href=\"/admin/ops\"").unwrap() && home[at..home.find("href=\"/admin/ops\"").unwrap()].matches("<a ").count() == 1, "{home}");
    let (s, _, env) = get_with(&app, "/admin/timers", Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK);
    let row = |name: &str| {
        let list = &env[env.find("t-timers").unwrap()..];
        let row = &list[list.find(&format!("<span class=\"name\">{name}</span>")).unwrap_or_else(|| panic!("{name} is listed: {list}"))..];
        row[..row.find("</li>").unwrap()].to_string()
    };
    let sweep = row("sweep");
    // Slashes are escaped by the template, as on the surfaces' rows.
    assert!(sweep.replace("&#x2f;", "/").contains("<code>/_fn/_jobs/sweep</code>") && sweep.contains("每 10 分钟一次") && sweep.contains("2027-01-15 08:10:00") && sweep.contains("<span class=\"kind\">已发布</span>"), "{sweep}");
    assert!(!sweep.contains("bad"), "{sweep}");
    assert!(row("broken").contains("class=\"by bad\""), "a run that failed is said so: {}", row("broken"));
    let nightly = row("nightly");
    assert!(nightly.contains("每天 03:30（UTC+8）") && nightly.contains("还没有运行过") && nightly.contains("<span class=\"kind pending\">草稿</span>"), "{nightly}");
    assert_only_admin_js(&env);

    // In English, nothing of the list is left in Chinese.
    assert_eq!(post_form(&app, "/admin/settings/appearance", Some(&session), &[("lang", "en")]).await.0, StatusCode::SEE_OTHER);
    let (_, _, en) = get_with(&app, "/admin/timers", Some(&cookie)).await;
    let part = &en[en.find("<h1>").unwrap()..en.find("</main>").unwrap()];
    assert!(part.contains("Timers") && part.contains("Every 10 min") && part.contains("Daily at 03:30 (UTC+8)"), "{part}");
    assert!(!part.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c) || "，。（）".contains(c)), "{part}");
}

#[test]
fn the_chat_may_set_timers_but_they_stay_drafts_until_a_person_consents() {
    let names: Vec<String> = cms_harness::chat::chat_tools(&builder()).into_iter().map(|t| t.name).collect();
    for tool in ["set_timer", "delete_timer", "list_timers"] {
        assert!(names.iter().any(|n| n == tool), "{tool}");
    }
    // Its own publish, which asks a person (`chat_publish`), not the key API's.
    let publish = cms_harness::chat::chat_tools(&builder()).into_iter().find(|t| t.name == "publish").expect("the chat's publish");
    assert!(publish.description.contains("申请"), "{}", publish.description);
}

#[test]
fn a_round_stopped_between_two_slices_is_written_down_unfinished() {
    let app = app();
    log(&app);
    for i in 0..3 {
        ok(&app, &builder(), "create_record", json!({"collection": "log", "data": {"line": format!("旧的 {i}")}, "note": "x"}));
    }
    file(&app, "_fn/_jobs/clean.js", "export default function (req) {\n  const left = db.query('log', { limit: 1 });\n  if (!left.total) return { again: false };\n  db.delete('log', left.items[0].id);\n  return { again: true };\n}");
    timer(&app, json!({"name": "clean", "path": "/_fn/_jobs/clean", "every_minutes": 60, "note": "每小时清理"}));
    publish_all(&app);
    // What each slice wrote down, in its own commit: were the server stopped after it, that is what would stay.
    app.conn().execute_batch("CREATE TABLE seen(more, slices); CREATE TRIGGER seen AFTER UPDATE OF ran_at ON timer_runs BEGIN INSERT INTO seen VALUES (NEW.more, NEW.slices); END").unwrap();
    run_due(&app, T0);
    assert_eq!(run_due(&app, T0 + 60 * MIN), 1);
    let seen: Vec<(bool, i64)> = app.conn().prepare("SELECT more, slices FROM seen ORDER BY rowid").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    assert_eq!(seen, [(true, 1), (true, 2), (true, 3), (false, 4)], "unfinished until the slice that says it is done");
}
