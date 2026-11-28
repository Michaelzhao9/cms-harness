//! What must not grow with how much a collection holds: a release checks what it changes, and what the admin and
//! the builder ask all the time (what waits, how many records) is answered from an index.

mod common;

use cms_harness::changes;
use cms_harness::db::Engine;
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};

fn collection(app: &Shared, def: Value) {
    ok(app, &builder(), "create_collection", def);
}

fn record(app: &Shared, collection: &str, data: Value) -> i64 {
    ok(app, &builder(), "create_record", json!({"collection": collection, "data": data, "note": "x"}))["id"].as_i64().unwrap()
}

/// Puts a live copy in place by hand that no release would have let through: it stands for the thousands of
/// records a release has no reason to read. Whoever reads it anyway trips over it.
fn spoil(app: &Shared, id: i64, live: Value) {
    app.conn().execute("UPDATE records SET published = ?1 WHERE id = ?2", cms_harness::db::params![live.to_string(), id]).unwrap();
}

#[test]
fn a_release_checks_the_records_it_puts_live_not_the_whole_collection() {
    let app = app();
    collection(&app, json!({"name": "articles", "title": "文章", "note": "x", "fields": [
        {"name": "title", "title": "标题", "type": "text", "required": true}, {"name": "code", "title": "编号", "type": "text", "unique": true}]}));
    let old = record(&app, "articles", json!({"title": "旧的", "code": "a"}));
    publish_all(&app);
    spoil(&app, old, json!({"code": "a"}));

    // One more record goes live: the release reads that record, not the ones already there.
    record(&app, "articles", json!({"title": "新的", "code": "b"}));
    publish_all(&app);

    // It is still checked against the others where the check is about the others: a value that must be unique.
    let twin = record(&app, "articles", json!({"title": "撞号的", "code": "z"}));
    spoil(&app, old, json!({"code": "z"}));
    let e = err(&app, &builder(), "publish", json!({"note": "x"}));
    assert!(e.contains(&format!("record:{twin}")) && e.contains("唯一"), "{e}");
    ok(&app, &builder(), "discard_draft", json!({"target": format!("record:{twin}")}));

    // A new definition is a reason to read them all: every live record must fit it.
    spoil(&app, old, json!({"title": "旧的", "code": "a"}));
    ok(&app, &builder(), "update_collection", json!({"name": "articles", "note": "x", "add_fields": [{"name": "body", "title": "正文", "type": "text"}]}));
    spoil(&app, old, json!({"code": "a"}));
    let e = err(&app, &builder(), "publish", json!({"note": "x"}));
    assert!(e.contains(&format!("record:{old}")), "{e}");
}

#[test]
fn a_release_checks_the_relations_it_could_have_broken() {
    let app = app();
    collection(&app, json!({"name": "sections", "title": "栏目", "note": "x", "fields": [{"name": "title", "title": "名称", "type": "text"}]}));
    collection(&app, json!({"name": "notes", "title": "短讯", "note": "x", "fields": [
        {"name": "title", "title": "标题", "type": "text"}, {"name": "section", "title": "栏目", "type": "relation", "target": "sections"}]}));
    let section = record(&app, "sections", json!({"title": "一"}));
    let stray = record(&app, "notes", json!({"title": "旧的", "section": section}));
    publish_all(&app);
    spoil(&app, stray, json!({"title": "旧的", "section": 9999}));

    // A new section breaks nobody's pointer: the notes that point into `sections` are not read again.
    let second = record(&app, "sections", json!({"title": "二"}));
    publish_all(&app);

    // A note that goes live is checked: it may only point at what is live.
    let unborn = record(&app, "sections", json!({"title": "还没上线"}));
    let note = record(&app, "notes", json!({"title": "新的", "section": unborn}));
    let e = err(&app, &builder(), "publish", json!({"targets": [format!("record:{note}")], "note": "x"}));
    assert!(e.contains(&format!("record:{note}")) && e.contains(&format!("record:{unborn}")), "{e}");
    publish_all(&app);

    // Taking a section away is a reason to read every note: one of them may point at it.
    spoil(&app, stray, json!({"title": "旧的", "section": second}));
    ok(&app, &builder(), "delete_record", json!({"id": second, "note": "x"}));
    let e = err(&app, &builder(), "publish", json!({"note": "x"}));
    assert!(e.contains(&format!("record:{stray}")) && e.contains(&format!("record:{second}")), "{e}");
}

/// The plan of `sql`, in the engine's own words, one step a line.
fn plan(conn: &cms_harness::db::Connection, sql: &str) -> Vec<String> {
    let (explain, column) = match conn.engine() {
        Engine::Sqlite => ("EXPLAIN QUERY PLAN", 3),
        Engine::Postgres => ("EXPLAIN", 0),
    };
    conn.prepare(&format!("{explain} {sql}")).unwrap().query_map([], |r| r.get::<_, String>(column)).unwrap().collect::<Result<_, _>>().unwrap()
}

#[test]
fn what_waits_and_how_many_there_are_is_read_from_an_index() {
    let app = app();
    let conn = app.conn();
    assert!(conn.has_index("records_pending"), "the records that wait are kept in an index of their own");
    // Postgres reads a table this small straight through whatever indexes it has; SQLite's plan does not depend
    // on how much there is, so it is the one asked.
    if conn.engine() != Engine::Sqlite {
        return;
    }
    let per_collection = format!("SELECT name, {}, {} FROM collections", changes::count_sql("name"), changes::waiting_sql("name"));
    for sql in [changes::pending_records_sql(conn.engine()), per_collection] {
        let sql = sql.as_str();
        let steps = plan(&conn, sql);
        let whole_table: Vec<&String> = steps.iter().filter(|s| s.contains("records") && !s.contains("INDEX")).collect();
        assert!(whole_table.is_empty(), "reads every record: {sql}\n{steps:#?}");
        assert!(steps.iter().any(|s| s.contains("records")), "{steps:#?}");
    }
}

/// Every login and every submission first clears the attempts that are too old to count. Under an attack there
/// are very many of them, and that is exactly when clearing must not read them all.
#[test]
fn clearing_old_attempts_goes_by_when_they_were_made() {
    let app = app();
    let conn = app.conn();
    for table in ["member_attempts", "login_attempts"] {
        assert!(conn.has_index(&format!("{table}_at")), "{table}");
        if conn.engine() == Engine::Sqlite {
            let steps = plan(&conn, &format!("DELETE FROM {table} WHERE at <= datetime('now', '-1 hour')"));
            assert!(steps.iter().all(|s| s.contains("INDEX")), "{steps:#?}");
        }
    }
}
