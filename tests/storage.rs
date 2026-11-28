//! A collection that holds a great many records nobody restores or searches (readings, logs) keeps one copy of
//! each: `history: false` keeps no versions of its records, `search: false` keeps them out of the full-text index.

mod common;

use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};

fn readings(app: &Shared, extra: Value) {
    let mut def = json!({"name": "readings", "title": "读数", "note": "x", "read": "public", "create": "public",
        "fields": [{"name": "word", "title": "词", "type": "text"}, {"name": "value", "title": "值", "type": "number"}]});
    def.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    ok(app, &builder(), "create_collection", def);
}

fn versions_of(app: &Shared, id: i64) -> i64 {
    app.conn().query_row("SELECT count(*) FROM versions WHERE target = ?1", [format!("record:{id}")], |r| r.get(0)).unwrap()
}

fn found(app: &Shared, word: &str) -> usize {
    ok(app, &builder(), "search", json!({"q": word})).as_array().unwrap().len()
}

fn written_by_a_function(app: &Shared) -> i64 {
    ok(app, &builder(), "write_site_file", json!({"path": "_fn/put.js", "note": "x", "content":
        "export default function (req) { const id = db.create('readings', { word: 'zebra', value: 1 }); db.update('readings', id, { value: 2 }); return { id }; }"}));
    publish_all(app);
    let out = ok(app, &builder(), "run_function", json!({"path": "/_fn/put", "method": "POST"}));
    assert_eq!(out["status"], 200, "{out}");
    // A trial run keeps nothing: called for real through the site.
    let conn = app.conn();
    let job = cms_harness::func::find(&conn, cms_harness::site::Mode::Live, "/_fn/put", false).unwrap();
    let call = cms_harness::func::Call { method: "POST".into(), path: "/_fn/put".into(), ..Default::default() };
    let done = cms_harness::func::run(&conn, &app.data_dir.join("uploads"), &job.0, &job.1, &call, false);
    done.body["id"].as_i64().unwrap()
}

#[test]
fn a_collection_that_keeps_no_history_writes_no_versions() {
    let app = app();
    readings(&app, json!({"history": false}));
    let by_publish = ok(&app, &builder(), "create_record", json!({"collection": "readings", "data": {"word": "a", "value": 1}, "note": "x"}))["id"].as_i64().unwrap();
    publish_all(&app);
    assert_eq!(versions_of(&app, by_publish), 0, "published: no version");
    let by_function = written_by_a_function(&app);
    assert_eq!(versions_of(&app, by_function), 0, "written and changed by a function: no version");
    assert!(ok(&app, &reader(), "list_versions", json!({"target": format!("record:{by_function}")})).as_array().unwrap().is_empty());

    // Another collection keeps its history as always.
    ok(&app, &builder(), "create_collection", json!({"name": "pages", "title": "页面", "note": "x", "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    let kept = ok(&app, &builder(), "create_record", json!({"collection": "pages", "data": {"title": "a"}, "note": "x"}))["id"].as_i64().unwrap();
    publish_all(&app);
    assert_eq!(versions_of(&app, kept), 1);
}

#[test]
fn a_collection_left_out_of_search_is_not_found_and_can_be_put_back() {
    let app = app();
    readings(&app, json!({"search": false}));
    ok(&app, &builder(), "create_record", json!({"collection": "readings", "data": {"word": "zebra", "value": 1}, "note": "x"}));
    publish_all(&app);
    written_by_a_function(&app);
    assert_eq!(found(&app, "zebra"), 0, "neither the published one nor the one a function wrote");

    // Put back into search: what it holds is found from then on.
    ok(&app, &builder(), "update_collection", json!({"name": "readings", "note": "x", "search": true}));
    publish_all(&app);
    assert_eq!(found(&app, "zebra"), 2);
    // And taken out again: what was in the index goes.
    ok(&app, &builder(), "update_collection", json!({"name": "readings", "note": "x", "search": false}));
    publish_all(&app);
    assert_eq!(found(&app, "zebra"), 0);
}

#[test]
fn both_are_said_in_the_definition_and_left_out_when_they_are_the_default() {
    let app = app();
    readings(&app, json!({"history": false, "search": false}));
    let def = ok(&app, &builder(), "get_collection", json!({"name": "readings"}))["definition"].clone();
    assert_eq!((def["history"].clone(), def["search"].clone()), (json!(false), json!(false)), "{def}");
    ok(&app, &builder(), "update_collection", json!({"name": "readings", "note": "x", "history": true, "search": true}));
    let def = ok(&app, &builder(), "get_collection", json!({"name": "readings"}))["definition"].clone();
    assert!(def.get("history").is_none() && def.get("search").is_none(), "{def}");
}
