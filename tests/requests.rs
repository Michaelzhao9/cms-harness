//! Publish requests: the assistant asks, a person decides. A request is made only of drafts that pass every check
//! of a real publish, and is approved only for exactly those drafts.

mod common;

use cms_harness::requests;
use common::*;
use serde_json::json;

fn drafted_title(app: &cms_harness::Shared, title: &str) -> i64 {
    ok(app, &builder(), "create_record", json!({"collection": "news", "data": {"title": title, "slug": title}, "note": "x"}))["id"].as_i64().unwrap()
}

fn live_titles(app: &cms_harness::Shared) -> Vec<String> {
    let v = ok(app, &builder(), "query_records", json!({"collection": "news", "status": ["published"]}));
    v["items"].as_array().unwrap().iter().map(|i| i["data"]["title"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_request_is_made_only_of_drafts_that_pass_the_checks() {
    let app = app();
    news(&app);
    let id = drafted_title(&app, "a");
    // The collection is not live yet: publishing the record alone would fail, so no request is made.
    let e = requests::create(&app.conn(), &app.ledger().read(), &builder(), &[format!("record:{id}")], "加一条", "chat:x").unwrap_err();
    assert!(e.contains("collection:news"), "{e}");
    assert!(requests::open(&app.conn()).unwrap().is_empty());
    let e = requests::create(&app.conn(), &app.ledger().read(), &builder(), &[], "空的", "chat:x").unwrap_err();
    assert!(e.contains("targets"), "{e}");
}

#[test]
fn an_approved_request_puts_live_exactly_what_was_asked_for() {
    let app = app();
    news(&app);
    publish_all(&app);
    let id = drafted_title(&app, "a");
    let other = drafted_title(&app, "b");
    let rid = requests::create(&app.conn(), &app.ledger().read(), &builder(), &[format!("record:{id}")], "加一条", "chat:x").unwrap();
    assert_eq!(requests::open(&app.conn()).unwrap().iter().map(|r| r.id).collect::<Vec<_>>(), [rid]);
    assert!(live_titles(&app).is_empty(), "nothing is live before a person says yes");

    let release = requests::approve(&app.conn(), &app.ledger().read(), &builder(), rid).unwrap();
    assert_eq!(release.published, [format!("record:{id}")]);
    assert_eq!(live_titles(&app), ["a"], "record:{other} was not asked for and stays a draft");
    let r = requests::get(&app.conn(), rid).unwrap().unwrap();
    assert_eq!((r.status.as_str(), r.release_id, r.decided_by.as_deref()), ("approved", Some(release.id), Some("builder@test")));
    assert!(requests::approve(&app.conn(), &app.ledger().read(), &builder(), rid).unwrap_err().contains("已经"), "decided once");
}

#[test]
fn a_request_whose_drafts_changed_is_void() {
    let app = app();
    news(&app);
    publish_all(&app);
    let id = drafted_title(&app, "a");
    let rid = requests::create(&app.conn(), &app.ledger().read(), &builder(), &[format!("record:{id}")], "加一条", "chat:x").unwrap();
    ok(&app, &builder(), "update_record", json!({"id": id, "data": {"title": "改过的"}, "note": "x"}));
    let e = requests::approve(&app.conn(), &app.ledger().read(), &builder(), rid).unwrap_err();
    assert!(e.contains("作废"), "{e}");
    assert_eq!(requests::get(&app.conn(), rid).unwrap().unwrap().status, "void");
    assert!(live_titles(&app).is_empty());
}

#[test]
fn an_editor_cannot_approve_a_change_of_structure() {
    let app = app();
    news(&app);
    let rid = requests::create(&app.conn(), &app.ledger().read(), &builder(), &["collection:news".to_string()], "新集合", "chat:x").unwrap();
    let e = requests::approve(&app.conn(), &app.ledger().read(), &editor(), rid).unwrap_err();
    assert!(e.contains("权限"), "{e}");
    assert_eq!(requests::get(&app.conn(), rid).unwrap().unwrap().status, "pending", "a builder can still say yes");
    requests::approve(&app.conn(), &app.ledger().read(), &builder(), rid).unwrap();
}

#[test]
fn a_declined_request_leaves_the_drafts_and_an_old_one_expires() {
    let app = app();
    news(&app);
    publish_all(&app);
    let id = drafted_title(&app, "a");
    let rid = requests::create(&app.conn(), &app.ledger().read(), &builder(), &[format!("record:{id}")], "加一条", "chat:x").unwrap();
    requests::decline(&app.conn(), &builder(), rid).unwrap();
    assert_eq!(requests::get(&app.conn(), rid).unwrap().unwrap().status, "declined");
    assert!(ok(&app, &builder(), "list_pending", json!({}))["items"].to_string().contains(&format!("record:{id}")), "the draft stays");

    let old = requests::create(&app.conn(), &app.ledger().read(), &builder(), &[format!("record:{id}")], "再来", "chat:x").unwrap();
    app.conn().execute("UPDATE publish_requests SET created_at = datetime('now', '-8 days') WHERE id = ?1", [old]).unwrap();
    assert!(requests::open(&app.conn()).unwrap().is_empty());
    assert_eq!(requests::get(&app.conn(), old).unwrap().unwrap().status, "expired");
    assert!(requests::approve(&app.conn(), &app.ledger().read(), &builder(), old).is_err());
}

#[test]
fn a_new_request_is_an_event_destinations_can_take() {
    assert!(cms_harness::hooks::EVENTS.iter().any(|(k, _)| *k == "publish_request"));
}
