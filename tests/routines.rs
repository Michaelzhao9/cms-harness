//! Routines: an instruction the assistant carries out by itself at set times. Set by an admin, a draft until
//! published, and allowed to publish directly only on the admin's own words.

mod common;

use cms_harness::routines;
use common::*;
use serde_json::{json, Value};

fn daily(extra: Value) -> Value {
    let mut v = json!({"name": "summary", "instruction": "把昨天的订单汇总成一篇公告", "every_minutes": 1440, "at": "08:00", "tz_offset_minutes": 480, "note": "每天早上"});
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    v
}

#[test]
fn an_admin_sets_one_and_it_is_a_draft_until_published() {
    let app = app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_routine", daily(json!({})));
    let listed = ok(&app, &reader(), "list_routines", json!({}));
    assert_eq!(listed[0]["status"], "draft");
    assert_eq!(listed[0]["by"], "builder@test");
    assert!(routines::load(&app.conn(), false).is_empty());
    publish_all(&app);
    assert_eq!(routines::load(&app.conn(), false).len(), 1);
    ok(&app, &builder(), "delete_routine", json!({"name": "summary", "note": "不要了"}));
    assert_eq!(ok(&app, &reader(), "list_routines", json!({}))[0]["status"], "deleting");
}

#[test]
fn one_whose_admin_is_gone_cannot_go_live() {
    let app = app();
    ok(&app, &builder(), "set_routine", daily(json!({})));
    let e = err(&app, &builder(), "publish", json!({"note": "x"}));
    assert!(e.contains("不在了"), "{e}");
}

#[test]
fn a_key_cannot_set_one() {
    let app = app();
    let key = cms_harness::auth::Actor { name: "key:agent".into(), scopes: builder().scopes, admin: false, ends: None };
    assert!(err(&app, &key, "set_routine", daily(json!({}))).contains("管理员"));
}

#[test]
fn what_it_is_told_must_make_sense() {
    let app = app();
    for (bad, said) in [
        (json!({"at": "25:00"}), "at"),
        (json!({"every_minutes": 30}), "60"),
        (json!({"weekday": 1}), "weekday"),
        (json!({"instruction": ""}), "instruction"),
        (json!({"publish": "maybe"}), "publish"),
        (json!({"publish": "direct"}), "approval"),
        (json!({"name": "Bad Name"}), "name"),
    ] {
        let e = err(&app, &builder(), "set_routine", daily(bad.clone()));
        assert!(e.contains(said), "{bad}: {e}");
    }
    ok(&app, &builder(), "set_routine", daily(json!({"every_minutes": 10080, "weekday": 1})));
}

#[test]
fn a_weekly_one_falls_on_its_weekday_in_its_own_time_zone() {
    let anchor = cms_harness::timers::anchor(Some("09:00"), 480, Some(1));
    let now = 1_800_000_000; // a moment in 2027
    let slot = cms_harness::timers::slot(10080, anchor, now);
    let local = slot + 480 * 60;
    assert_eq!((local / 86_400 + 3).rem_euclid(7) + 1, 1, "a Monday"); // 1970-01-01 was a Thursday
    assert_eq!(local.rem_euclid(86_400), 9 * 3600, "at nine");
    assert!(slot <= now && now - slot < 7 * 86_400);
}
