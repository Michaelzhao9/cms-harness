//! Writing records live: a function's `db.create` given a list writes them together, the checks of each first,
//! and keeps every rule a record written alone keeps.

mod common;

use cms_harness::func::{run, Call, Outcome};
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};

/// A live run of `source` as the function `_fn/t.js`, for member 7.
fn call(app: &Shared, source: &str, body: Value) -> Outcome {
    let call = Call { method: "POST".into(), path: "/_fn/t".into(), body, member: Some(json!({"id": 7, "email": "m@example.com", "name": ""})), ..Default::default() };
    run(&app.conn(), &app.data_dir.join("uploads"), "_fn/t.js", source, &call, false)
}

fn ids(out: &Outcome) -> Vec<i64> {
    assert_eq!((out.status, &out.error), (200, &None), "{:?}", out.body);
    out.body.as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect()
}

/// The error a run gave, when its script reports what `db.create` threw.
fn refused(app: &Shared, collection: &str, list: Value) -> String {
    let out = call(app, &format!("export default (req) => {{ try {{ db.create('{collection}', req.body); return null }} catch (e) {{ return e.message }} }}"), list);
    assert_eq!(out.status, 200, "{:?}", out.error);
    out.body.as_str().unwrap_or_else(|| panic!("not refused: {}", out.body)).to_string()
}

fn count(app: &Shared, sql: &str) -> i64 {
    app.conn().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn five_hundred_records_fit_in_one_run() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "kinds", "title": "类别", "note": "x", "fields": [{"name": "name", "title": "名字", "type": "text"}]}));
    ok(&app, &builder(), "create_collection", json!({"name": "parts", "title": "零件", "note": "x", "read": "public", "fields": [
        {"name": "name", "title": "名字", "type": "text", "unique": true},
        {"name": "kind", "title": "类别", "type": "relation", "target": "kinds"},
        {"name": "note", "title": "备注", "type": "text"}]}));
    let kind = ok(&app, &builder(), "create_record", json!({"collection": "kinds", "data": {"name": "螺丝"}, "note": "x"}))["id"].as_i64().unwrap();
    publish_all(&app);
    let file = format!("/uploads/m/{}.png", "a".repeat(32));

    // A unique field, a relation, and a member's file in every other one: the most a record asks to be checked.
    let out = call(&app, "export default (req) => db.create('parts', Array.from({ length: 500 }, (_, i) => ({ name: 'p' + i, kind: req.body.kind, note: i % 2 ? req.body.file : '' })))", json!({"kind": kind, "file": file}));
    let ids = ids(&out);
    assert_eq!(ids.len(), 500);
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "the ids come back in the order given");

    let conn = app.conn();
    let rows: Vec<(i64, String, String, Option<i64>)> = conn
        .prepare("SELECT id, published, slug, owner FROM records WHERE collection = 'parts' ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows.len(), 500);
    for (i, (id, doc, slug, owner)) in rows.iter().enumerate() {
        let doc: Value = serde_json::from_str(doc).unwrap();
        assert_eq!((*id, doc["name"].as_str().unwrap(), slug.as_str(), *owner), (ids[i], format!("p{i}").as_str(), format!("p{i}").as_str(), Some(7)));
    }
    drop(conn);
    // A line of history for each, as written, and the file held by the ones that hold it.
    let written = count(&app, "SELECT count(*) FROM versions v JOIN records r ON v.target = 'record:' || r.id WHERE r.collection = 'parts' AND v.doc = r.published AND v.prev IS NULL AND v.actor = 'fn:_fn/t' AND v.note = '函数写入'");
    assert_eq!(written, 500);
    assert_eq!(count(&app, "SELECT count(DISTINCT release_id) FROM versions WHERE actor = 'fn:_fn/t'"), 500, "one release each, as when written one by one");
    assert_eq!(count(&app, &format!("SELECT count(*) FROM file_uses WHERE name = '{}'", &file["/uploads/m/".len()..])), 250);
}

#[test]
fn records_written_together_get_the_slugs_they_would_get_one_by_one() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "posts", "title": "文章", "note": "x", "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
    publish_all(&app);
    for title in ["same", "same", "old"] {
        call(&app, "export default (req) => db.create('posts', { title: req.body })", json!(title));
    }
    let slugs = |ids: &[i64]| -> Vec<String> {
        ids.iter().map(|id| app.conn().query_row("SELECT slug FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap()).collect()
    };
    let list = "export default (req) => db.create('posts', req.body)";
    let made = ids(&call(&app, list, json!([{"title": "same"}, {"title": "same"}, {"title": "Other!"}, {"title": "same"}, {}])));
    assert_eq!(slugs(&made), ["same-3", "same-4", "other", "same-5", &made[4].to_string()]);

    // A slug a record is about to have, or used to have, is taken too.
    let old = app.conn().query_row("SELECT id FROM records WHERE slug = 'old'", [], |r| r.get::<_, i64>(0)).unwrap();
    ok(&app, &builder(), "update_record", json!({"id": old, "note": "x", "data": {}, "slug": "moved"}));
    assert_eq!(slugs(&ids(&call(&app, list, json!([{"title": "moved"}])))), ["moved-2"]);
    publish_all(&app);
    assert_eq!(slugs(&ids(&call(&app, list, json!([{"title": "old"}, {"title": "moved"}])))), ["old-2", "moved-3"]);
}

#[test]
fn a_list_is_refused_at_the_first_record_that_fails_and_none_is_written() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "kinds", "title": "类别", "note": "x", "fields": [{"name": "name", "title": "名字", "type": "text"}]}));
    ok(&app, &builder(), "create_collection", json!({"name": "parts", "title": "零件", "note": "x", "fields": [
        {"name": "code", "title": "编号", "type": "text", "unique": true},
        {"name": "kind", "title": "类别", "type": "relation", "target": "kinds"},
        {"name": "qty", "title": "数量", "type": "number"}]}));
    let kind = ok(&app, &builder(), "create_record", json!({"collection": "kinds", "data": {"name": "螺丝"}, "note": "x"}))["id"].as_i64().unwrap();
    publish_all(&app);
    call(&app, "export default () => db.create('parts', { code: 'taken' })", json!(null));
    let before = count(&app, "SELECT count(*) FROM records");

    // What is stored refuses the second, before the third is found not to fit.
    let said = refused(&app, "parts", json!([{"code": "a"}, {"code": "taken"}, {"qty": "many"}]));
    assert!(said.starts_with("第 2 条：") && said.contains("“编号”这个值已经有人用过了"), "{said}");
    let said = refused(&app, "parts", json!([{"code": "a"}, {"code": "b", "kind": 99999}, {"code": "a"}]));
    assert!(said.starts_with("第 2 条：") && said.contains("“类别”选的内容不存在"), "{said}");
    // Unique among themselves, and the one that fits on its own comes first.
    let said = refused(&app, "parts", json!([{"code": "a", "kind": kind}, {"code": "b"}, {"code": "a"}, {"code": "c", "kind": 99999}]));
    assert!(said.starts_with("第 3 条：") && said.contains("编号"), "{said}");
    let said = refused(&app, "parts", json!([{"code": "a"}, {"qty": "many"}, {"code": "a"}]));
    assert!(said.starts_with("第 2 条：") && said.contains("“qty”"), "{said}");
    // A record given alone is not numbered.
    let said = refused(&app, "parts", json!({"code": "taken"}));
    assert!(said.starts_with("“编号”"), "{said}");
    assert_eq!(count(&app, "SELECT count(*) FROM records"), before, "nothing of a refused list is written");
}

#[test]
fn a_list_in_a_collection_that_keeps_no_history_writes_none() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "readings", "title": "读数", "note": "x", "history": false, "fields": [{"name": "value", "title": "值", "type": "number"}]}));
    publish_all(&app);
    let (releases, versions) = (count(&app, "SELECT count(*) FROM releases"), count(&app, "SELECT count(*) FROM versions"));
    assert_eq!(ids(&call(&app, "export default () => db.create('readings', [{ value: 1 }, { value: 2 }, { value: 3 }])", json!(null))).len(), 3);
    assert_eq!((count(&app, "SELECT count(*) FROM releases"), count(&app, "SELECT count(*) FROM versions")), (releases, versions));
    assert_eq!(count(&app, "SELECT count(*) FROM records WHERE collection = 'readings' AND published IS NOT NULL"), 3);
}

#[test]
fn a_slug_is_found_in_a_few_lookups_however_many_records_share_its_name() {
    use cms_harness::routes::{free, free_all};
    use std::collections::HashSet;
    let in_a_row: HashSet<String> = std::iter::once("订单".to_string()).chain((2..=100_000).map(|n| format!("订单-{n}"))).collect();
    let holes: HashSet<String> = in_a_row.iter().filter(|s| !s.ends_with('7')).cloned().collect();
    for taken in [in_a_row, holes, HashSet::new()] {
        let mut lookups = 0;
        let found = free_all(&["订单", "新的"], |asked| {
            lookups += 1;
            Ok(asked.iter().filter(|s| taken.contains(*s)).cloned().collect())
        })
        .unwrap();
        // What `free` gives, asking one name at a time.
        let alone = free("订单", |s| Ok(taken.contains(s))).unwrap();
        assert_eq!(if found[0] == 1 { "订单".to_string() } else { format!("订单-{}", found[0]) }, alone);
        assert_eq!(found[1], 1, "a name nobody has is itself");
        assert!(lookups <= 5, "{lookups} lookups for {alone}");
    }
}

#[test]
fn no_statement_begins_after_the_deadline_but_what_undoes_work() {
    let conn = store();
    conn.execute_batch("CREATE TABLE t(n INTEGER)").unwrap();
    let work = conn.savepoint("t").unwrap();
    conn.execute("INSERT INTO t(n) VALUES (1)", []).unwrap();
    let mut later = conn.prepare("INSERT INTO t(n) VALUES (3)").unwrap();
    conn.stop_at(Some(std::time::Instant::now())).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2));
    // Each a statement too short for the engine to be asked to stop it.
    assert!(conn.execute("INSERT INTO t(n) VALUES (2)", []).is_err());
    assert!(conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0)).is_err());
    assert!(conn.execute_batch("SELECT 1").is_err());
    assert!(later.execute([]).is_err(), "one prepared before");
    drop(later);
    drop(work);
    // The deadline went with the transaction it was set in.
    assert_eq!(conn.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "undone all the same");
    conn.stop_at(None).unwrap();
}
