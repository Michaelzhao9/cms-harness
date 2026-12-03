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

#[test]
fn a_removal_asks_only_what_links() {
    let conn = store();
    // Both tables are read along their indexes of what links, not row by row.
    let plan: Vec<String> = conn
        .prepare(&format!("EXPLAIN QUERY PLAN SELECT published FROM records WHERE {0} AND published LIKE ?1 ESCAPE '\\' AND id <> ?2 UNION ALL SELECT published FROM site_files WHERE {0} AND published LIKE ?1 ESCAPE '\\'", cms_harness::routes::LINKING))
        .unwrap()
        .query_map(["%x%", "1"], |r| r.get(3))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(plan.iter().any(|p| p.contains("records_links")) && plan.iter().any(|p| p.contains("site_files_links")), "{plan:?}");
}

#[test]
fn a_record_something_live_needs_is_not_removed() {
    let app = app();
    let text = |name: &str| json!({ "name": name, "title": name, "type": "text" });
    ok(&app, &builder(), "create_collection", json!({ "name": "tags", "title": "Tags", "note": "x", "fields": [text("title")] }));
    ok(&app, &builder(), "create_collection", json!({ "name": "posts", "title": "Posts", "note": "x", "fields": [
        text("title"), { "name": "tags", "title": "Tags", "type": "relation", "target": "tags", "multiple": true }, { "name": "body", "title": "Body", "type": "richtext" }
    ] }));
    publish_all(&app);
    let conn = app.conn();
    let (tags, posts) = (changes::live_def(&conn, "tags").unwrap(), changes::live_def(&conn, "posts").unwrap());
    let t = access::insert_live(&conn, &tags, &(0..5).map(|i| json!({ "title": format!("t{i}") })).collect::<Vec<_>>(), None, false, "test", "x").unwrap();
    let body = format!("<p><a href=\"/_r/{}\">x</a> <a href=\"/_r/{}0\">y</a></p>", t[1], t[2]);
    access::insert_live(&conn, &posts, &[json!({ "title": "p", "tags": [t[4], t[0]], "body": body })], None, false, "test", "x").unwrap();
    drop(conn);
    ok(&app, &builder(), "write_site_file", json!({ "path": "about.html", "content": format!("<a href=\"/_r/{}\">z</a>", t[3]), "note": "x" }));
    publish_all(&app);
    let conn = app.conn();
    let remove = |id: i64| {
        let text: String = conn.query_row("SELECT published FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap();
        access::remove_live(&conn, &tags, id, &text, "test", "x").map_err(|(_, e)| e)
    };
    assert!(remove(t[0]).unwrap_err().contains("用到"), "in a relation of many values");
    assert!(remove(t[1]).unwrap_err().contains("链接"), "linked from a record");
    assert!(remove(t[3]).unwrap_err().contains("链接"), "linked from a site file");
    // A link to a longer number (`/_r/<id>0`) is not a link to this one.
    remove(t[2]).unwrap();
}

#[test]
fn a_change_that_leaves_the_text_keeps_its_place_in_the_index() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({ "name": "cups", "title": "Cups", "read": "public", "note": "x", "fields": [
        { "name": "title", "title": "Title", "type": "text" }, { "name": "stock", "title": "Stock", "type": "number" }
    ] }));
    let id = ok(&app, &builder(), "create_record", json!({ "collection": "cups", "note": "x", "data": { "title": "青釉茶壶", "stock": 3 } }))["id"].as_i64().unwrap();
    publish_all(&app);
    let found = |q: &str| cms_harness::search::search(&app.conn(), q, None, access::Viewer::Anon, 5).unwrap().into_iter().map(|h| h.id).collect::<Vec<_>>();
    assert_eq!(found("茶壶"), vec![id]);
    ok(&app, &builder(), "update_record", json!({ "id": id, "note": "x", "data": { "stock": 2 } }));
    publish_all(&app);
    assert_eq!(found("茶壶"), vec![id], "only a number changed");
    ok(&app, &builder(), "update_record", json!({ "id": id, "note": "x", "data": { "title": "白瓷杯" } }));
    publish_all(&app);
    assert_eq!((found("茶壶"), found("白瓷")), (vec![], vec![id]));
}
