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
fn records_written_together_never_share_a_slug() {
    let app = app();
    codes(&app);
    let conn = app.conn();
    let def = changes::live_def(&conn, "items").unwrap();
    let write = |titles: &[&str]| -> Vec<String> {
        let docs: Vec<Value> = titles.iter().map(|t| json!({ "title": t })).collect();
        let ids = access::insert_live(&conn, &def, &docs, None, false, "test", "x").unwrap();
        ids.iter().map(|id| conn.query_row("SELECT slug FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap()).collect()
    };
    // The second "Post" is numbered past the name another title of the batch has as its own.
    assert_eq!(write(&["Post", "Post", "Post 2"]), ["post", "post-3", "post-2"]);
    // A title the database already has is numbered past another title of the batch too.
    write(&["Cat"]);
    assert_eq!(write(&["Cat", "Cat 2"]), ["cat-3", "cat-2"]);
    write(&["A", "A", "A 2", "A 2", "A 3", "A", "A 2 2", "A 4"]);
    // Past a thousand titles of the batch at once, not one name a lookup.
    let items: Vec<String> = ["Item".to_string()].into_iter().chain((1..=1000).map(|n| if n == 1 { "Item".into() } else { format!("Item {n}") })).collect();
    let slugs = write(&items.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!((slugs[1].as_str(), slugs[2].as_str()), ("item-1001", "item-2"));
    let (all, distinct): (i64, i64) = conn.query_row("SELECT count(*), count(DISTINCT slug) FROM records WHERE collection = 'items'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(all, distinct);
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

/// The triggers the release before this work (`fdaec04`) keeps as it finds them when it opens a database, by a
/// fingerprint of each one's SQL (the first 16 hex digits of its SHA-256). It drops the two search triggers that
/// write the index and makes its own each time, so those two are not here.
const PREVIOUS_TRIGGERS: &[(&str, &str)] = &[
    ("epochs_collections", "a6eccde0d46748d1"),
    ("epochs_files_delete", "ab047652984c8666"),
    ("epochs_files_insert", "d9e81b7912663882"),
    ("epochs_files_update", "ae176c7bad8ccb8d"),
    ("epochs_options", "2fd1bc9fdd76757c"),
    ("epochs_options_insert", "75b222898282a8f3"),
    ("epochs_records_delete", "1822019e55f885b6"),
    ("epochs_records_insert", "acf7416794a347c6"),
    ("epochs_records_update", "5bc378e8285778d5"),
    ("records_feed_delete", "fc1dc2210a5978b5"),
    ("records_feed_insert", "578dd03b76215e99"),
    ("records_feed_update", "5789e942a5f16d03"),
    ("records_search_delete", "399c66a1b1bdab1c"),
    ("records_slug_history", "59dce2acaf40b274"),
    ("records_version", "dbe6a09c9b9dec14"),
];

#[test]
fn the_previous_release_runs_on_what_this_one_stores() {
    use sha2::{Digest, Sha256};
    let app = pooled_app();
    let text = |name: &str| json!({ "name": name, "title": name, "type": "text" });
    ok(&app, &builder(), "create_collection", json!({ "name": "tags", "title": "Tags", "note": "x", "fields": [text("title"), { "name": "code", "title": "Code", "type": "text", "unique": true }] }));
    ok(&app, &builder(), "create_collection", json!({ "name": "posts", "title": "Posts", "note": "x", "fields": [
        text("title"), { "name": "tag", "title": "Tag", "type": "relation", "target": "tags" }, { "name": "body", "title": "Body", "type": "richtext" }
    ] }));
    publish_all(&app);
    // Written through every path this work changed: many records at once, one changed, one removed.
    let conn = app.conn();
    let (tags, posts) = (changes::live_def(&conn, "tags").unwrap(), changes::live_def(&conn, "posts").unwrap());
    let feed = || conn.query_row("SELECT count(*) FROM record_feed", [], |r| r.get::<_, i64>(0)).unwrap();
    let before = feed();
    let t = access::insert_live(&conn, &tags, &(0..3).map(|i| json!({ "title": format!("t{i}"), "code": format!("c{i}") })).collect::<Vec<_>>(), None, false, "test", "x").unwrap();
    let p = access::insert_live(&conn, &posts, &[json!({ "title": "p", "tag": t[0], "body": "<p>x</p>" })], None, false, "test", "x").unwrap()[0];
    assert_eq!(feed(), before + 4, "one line of the feed for each record");
    let stored = |id: i64| conn.query_row("SELECT published, version FROM records WHERE id = ?1", [id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).unwrap();
    let (old, version) = stored(p);
    let doc = json!({ "title": "q", "tag": t[0], "body": "<p>y</p>" });
    access::write_live(&conn, &posts, p, &old, None, &json!({ "title": "q", "body": "<p>y</p>" }), &doc, None, "test", "x").unwrap();
    assert_eq!((stored(p).1, feed()), (version + 1, before + 5), "one version and one line of the feed for a change");
    let (gone, _) = stored(t[2]);
    access::remove_live(&conn, &tags, t[2], &gone, "test", "x").unwrap();
    let path = conn.path().unwrap().to_string();
    drop(conn);

    // Opened as that release opens it: no functions of its own but the two the search triggers call.
    let raw = rusqlite::Connection::open(&path).unwrap();
    for f in ["hc_text", "hc_terms"] {
        raw.create_scalar_function(f, 1, rusqlite::functions::FunctionFlags::SQLITE_UTF8, |ctx| ctx.get::<Option<String>>(0)).unwrap();
    }
    let rows = |sql: &str| -> Vec<(String, String)> { raw.prepare(sql).unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect() };
    // Every trigger it keeps is the one it made, and there is none it does not know.
    let kept: Vec<(String, String)> = rows("SELECT name, sql FROM sqlite_master WHERE type = 'trigger' AND name NOT IN ('records_search_insert', 'records_search_update') ORDER BY name")
        .into_iter()
        .map(|(name, sql)| (name, hex::encode(Sha256::digest(sql))[..16].to_string()))
        .collect();
    assert_eq!(kept, PREVIOUS_TRIGGERS.iter().map(|(n, h)| (n.to_string(), h.to_string())).collect::<Vec<_>>());
    // Every write to every table and every read of every view compiles with only those functions: nothing stored
    // (a trigger, an index, a view) calls one that release does not have.
    for (kind, name) in rows("SELECT type, name FROM sqlite_master WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'") {
        let mut sqls = vec![format!("SELECT * FROM \"{name}\"")];
        if kind == "table" {
            let columns: Vec<String> = raw.prepare(&format!("SELECT name FROM pragma_table_info('{name}')")).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            let quoted: Vec<String> = columns.iter().map(|c| format!("\"{c}\"")).collect();
            sqls.push(format!("INSERT INTO \"{name}\"({}) VALUES ({})", quoted.join(", "), vec!["NULL"; quoted.len()].join(", ")));
            sqls.push(format!("UPDATE \"{name}\" SET {}", quoted.iter().map(|c| format!("{c} = {c}")).collect::<Vec<_>>().join(", ")));
            sqls.push(format!("DELETE FROM \"{name}\""));
        }
        for sql in sqls {
            raw.prepare(&sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
    }
}
