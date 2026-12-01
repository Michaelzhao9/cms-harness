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
    // Members' tries are counted in the site's database, admins' in the ledger.
    for table in ["member_attempts", "login_attempts"] {
        let conn = if table == "login_attempts" { app.ledger().conn() } else { app.conn() };
        assert!(conn.has_index(&format!("{table}_at")), "{table}");
        if conn.engine() == Engine::Sqlite {
            let steps = plan(&conn, &format!("DELETE FROM {table} WHERE at <= datetime('now', '-1 hour')"));
            assert!(steps.iter().all(|s| s.contains("INDEX")), "{steps:#?}");
        }
    }
}

// ---- a list that does not count ----

async fn content(app: &Shared, path: &str) -> Value {
    let (status, _, v) = get(app, path, None).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{v}");
    v
}

#[tokio::test]
async fn a_list_can_leave_out_the_total_and_say_whether_there_is_more() {
    let app = app();
    collection(&app, json!({"name": "notes", "title": "短讯", "note": "x", "read": "public", "fields": [{"name": "n", "title": "序号", "type": "number", "index": true}]}));
    for n in 0..5 {
        record(&app, "notes", json!({"n": n}));
    }
    publish_all(&app);
    let ids = |v: &Value| v["items"].as_array().unwrap().iter().map(|i| i["n"].as_i64().unwrap()).collect::<Vec<_>>();

    let counted = content(&app, "/api/v1/content/notes?sort=n&limit=2").await;
    assert_eq!((counted["total"].as_i64(), counted["more"].as_bool()), (Some(5), Some(true)), "a counted list says both: {counted}");
    let first = content(&app, "/api/v1/content/notes?sort=n&limit=2&total=false").await;
    assert!(first.get("total").is_none(), "{first}");
    assert_eq!((ids(&first), first["more"].as_bool()), (vec![0, 1], Some(true)));
    let last = content(&app, "/api/v1/content/notes?sort=n&limit=2&offset=3&total=false").await;
    assert_eq!((ids(&last), last["more"].as_bool()), (vec![3, 4], Some(false)), "exactly the last two: nothing more");
    let past = content(&app, "/api/v1/content/notes?sort=n&limit=2&offset=5&total=false").await;
    assert_eq!((ids(&past), past["more"].as_bool()), (vec![], Some(false)));
    // Filters and the rest work as they always do.
    let some = content(&app, "/api/v1/content/notes?n__gte=2&sort=-n&limit=10&total=false").await;
    assert_eq!((ids(&some), some["more"].as_bool()), (vec![4, 3, 2], Some(false)));
}

#[tokio::test]
async fn a_field_called_total_is_still_a_field() {
    let app = app();
    collection(&app, json!({"name": "orders", "title": "订单", "note": "x", "read": "public", "fields": [{"name": "total", "title": "金额", "type": "text", "index": true}]}));
    record(&app, "orders", json!({"total": "false"}));
    record(&app, "orders", json!({"total": "12"}));
    publish_all(&app);
    let v = content(&app, "/api/v1/content/orders?total=false").await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1, "it filters by the field: {v}");
    assert_eq!(v["total"], 1);
}

#[test]
fn a_function_lists_without_counting_too() {
    let app = app();
    collection(&app, json!({"name": "notes", "title": "短讯", "note": "x", "fields": [{"name": "n", "title": "序号", "type": "number", "index": true}]}));
    for n in 0..3 {
        record(&app, "notes", json!({"n": n}));
    }
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/list.js", "note": "x",
        "content": "export default function (req) { return db.query('notes', { sort: 'n', limit: 2, total: false }); }"}));
    publish_all(&app);
    let out = ok(&app, &builder(), "run_function", json!({"path": "/_fn/list"}));
    let body = &out["body"];
    assert!(body.get("total").is_none() && body["more"] == true && body["items"].as_array().unwrap().len() == 2, "{out}");
}

/// A release of more records than one trip to the database reads still finds what is wrong with any of them: a value
/// another record holds, a relation to a record that is not live, a link to one.
#[test]
fn a_large_release_is_checked_in_batches_and_misses_nothing() {
    let app = app();
    collection(&app, json!({"name": "tags", "title": "标签", "note": "x", "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    collection(&app, json!({"name": "items", "title": "条目", "note": "x", "fields": [
        {"name": "title", "title": "标题", "type": "text", "required": true}, {"name": "code", "title": "编号", "type": "text", "unique": true},
        {"name": "tag", "title": "标签", "type": "relation", "target": "tags"}]}));
    let live = record(&app, "tags", json!({"title": "a"}));
    publish_all(&app);
    let draft_only = record(&app, "tags", json!({"title": "b"}));
    app.conn()
        .execute(
            &format!("WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < 1200) INSERT INTO records(collection, draft, draft_actor, draft_note) \
             SELECT 'items', '{{\"title\":\"t' || i || '\",\"code\":\"c' || i || '\",\"tag\":{live},\"body\":\"/_r/{live}\"}}', 'x', 'x' FROM k"),
            [],
        )
        .unwrap();
    let ids: Vec<i64> = {
        let conn = app.conn();
        let mut stmt = conn.prepare("SELECT id FROM records WHERE collection = 'items' ORDER BY id").unwrap();
        stmt.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    let set = |id: i64, doc: Value| {
        app.conn().execute("UPDATE records SET draft = ?1 WHERE id = ?2", cms_harness::db::params![doc.to_string(), id]).unwrap();
    };
    set(ids[1100], json!({"title": "dup", "code": "c1", "tag": live}));
    set(ids[700], json!({"title": "pointing", "code": "p", "tag": draft_only}));
    set(ids[1199], json!({"title": "linking", "code": "l", "body": format!("/_r/{draft_only}")}));
    let only: Vec<String> = ids.iter().map(|id| format!("record:{id}")).collect();
    let e = err(&app, &builder(), "publish", json!({"targets": only, "note": "x"}));
    assert!(e.contains(&format!("record:{}", ids[1100])) && e.contains("必须唯一"), "{e}");
    assert!(e.contains(&format!("record:{} 的字段“tag”指向 record:{draft_only}", ids[700])), "{e}");
    assert!(e.contains(&format!("record:{} 链接到 record:{draft_only}", ids[1199])), "{e}");
    // Put right, the same release goes live, every record with its history.
    set(ids[1100], json!({"title": "dup", "code": "c1101", "tag": live}));
    set(ids[700], json!({"title": "pointing", "code": "p", "tag": live}));
    set(ids[1199], json!({"title": "linking", "code": "l"}));
    ok(&app, &builder(), "publish", json!({"targets": only, "note": "x"}));
    let (live_n, versions): (i64, i64) = {
        let conn = app.conn();
        (
            conn.query_row("SELECT count(*) FROM records WHERE collection = 'items' AND published IS NOT NULL AND draft IS NULL", [], |r| r.get(0)).unwrap(),
            conn.query_row("SELECT count(*) FROM versions WHERE target LIKE 'record:%' AND doc IS NOT NULL AND release_id = (SELECT max(id) FROM releases)", [], |r| r.get(0)).unwrap(),
        )
    };
    assert_eq!((live_n, versions), (1200, 1200));
    let held: String = app.conn().query_row("SELECT doc FROM versions WHERE target = ?1 ORDER BY id DESC LIMIT 1", [format!("record:{}", ids[700])], |r| r.get(0)).unwrap();
    assert!(held.contains("pointing"), "{held}");
}
