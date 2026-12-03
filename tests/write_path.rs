//! Records written to collections the way a function's `db.*` calls write them, at sizes the other tests do not
//! reach, and what such writes leave in the database for an older program.
mod common;
use cms_harness::{access, changes};
use common::*;
use serde_json::{json, Value};

fn codes(app: &cms_harness::Shared) {
    ok(app, &builder(), "create_collection", json!({ "name": "items", "title": "Items", "note": "x", "fields": [
        { "name": "title", "title": "Title", "type": "text" }, { "name": "code", "title": "Code", "type": "text", "unique": true }
    ] }));
    publish_all(app);
}

#[test]
fn more_records_at_once_than_a_result_has_columns() {
    let app = app();
    codes(&app);
    let conn = app.conn();
    let def = changes::live_def(&conn, "items").unwrap();
    let docs: Vec<Value> = (0..2001).map(|i| json!({ "title": "Same", "code": format!("c{i}") })).collect();
    assert_eq!(access::check_new(&conn, &def, &docs).unwrap(), None);
    let ids = access::insert_live(&conn, &def, &docs, None, false, "test", "x").unwrap();
    assert_eq!(ids.len(), 2001);
    // In the order given, numbered one after another, each with its slug.
    assert!(ids.windows(2).all(|w| w[1] == w[0] + 1));
    let slug = |id: i64| conn.query_row("SELECT slug FROM records WHERE id = ?1", [id], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!((slug(ids[0]), slug(ids[1]), slug(ids[2000])), ("same".into(), "same-2".into(), "same-2001".into()));
    // A value already there, and one given twice, are named by their place, past the first 2,000 too.
    let mut again: Vec<Value> = (0..2001).map(|i| json!({ "title": "x", "code": format!("n{i}") })).collect();
    again[2000]["code"] = json!("c5");
    assert_eq!(access::check_new(&conn, &def, &again).unwrap().map(|(i, _)| i), Some(2000));
    again[2000]["code"] = json!("n3");
    assert_eq!(access::check_new(&conn, &def, &again).unwrap().map(|(i, _)| i), Some(2000));
}
