//! An index over two or three fields together (`indexes`): a list filtered by one field and sorted by another, or
//! filtered by two, is read along it instead of along one field's index and sorted or sifted afterwards.

mod common;

use cms_harness::db::Engine;
use cms_harness::query;
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};

fn tasks(app: &Shared, indexes: Value) {
    ok(app, &builder(), "create_collection", json!({"name": "tasks", "title": "任务", "note": "x", "indexes": indexes, "fields": [
        {"name": "title", "title": "标题", "type": "text"},
        {"name": "org", "title": "组织", "type": "number", "index": true},
        {"name": "status", "title": "状态", "type": "select", "options": ["open", "done"], "index": true},
        {"name": "due", "title": "截止", "type": "date"},
        {"name": "tags", "title": "标签", "type": "select", "options": ["a", "b"], "multiple": true},
        {"name": "cover", "title": "封面", "type": "media"}]}));
}

#[test]
fn a_definition_names_fields_that_can_be_indexed_together() {
    let app = app();
    let refused = |indexes: Value| {
        let e = err(&app, &builder(), "create_collection", json!({"name": "t", "title": "t", "note": "x", "indexes": indexes, "fields": [
            {"name": "org", "title": "组织", "type": "number"}, {"name": "due", "title": "截止", "type": "date"},
            {"name": "tags", "title": "标签", "type": "select", "options": ["a"], "multiple": true}, {"name": "cover", "title": "封面", "type": "media"}]}));
        assert!(e.contains("indexes"), "{e}");
        e
    };
    assert!(refused(json!([["org"]])).contains("2"), "one field is a field's own index");
    refused(json!([["org", "due", "org"]]));
    refused(json!([["org", "nope"]]));
    refused(json!([["org", "tags"]]));
    refused(json!([["org", "cover"]]));
    refused(json!([["org", "due"], ["org", "due"]]));
    refused(json!([["org", "due", "org", "due"]]));
    refused(json!((0..6).map(|_| json!(["org", "due"])).collect::<Vec<_>>()));
    tasks(&app, json!([["org", "status"], ["org", "due"]]));
}

#[test]
fn it_is_made_when_the_collection_goes_live_and_dropped_when_it_is_left_out() {
    let app = app();
    tasks(&app, json!([["org", "status"], ["org", "due"]]));
    let name = |fields: &[&str]| query::index_name("tasks", &fields.join("+"));
    assert!(!app.conn().has_index(&name(&["org", "status"])), "a draft makes nothing");
    publish_all(&app);
    assert!(app.conn().has_index(&name(&["org", "status"])) && app.conn().has_index(&name(&["org", "due"])));

    ok(&app, &builder(), "update_collection", json!({"name": "tasks", "note": "x", "indexes": [["org", "due"]]}));
    publish_all(&app);
    assert!(!app.conn().has_index(&name(&["org", "status"])) && app.conn().has_index(&name(&["org", "due"])));

    // Taking a field away takes the indexes over it with it.
    ok(&app, &builder(), "update_collection", json!({"name": "tasks", "note": "x", "remove_fields": ["due"]}));
    let def = ok(&app, &builder(), "get_collection", json!({"name": "tasks"}));
    assert!(def["definition"].get("indexes").is_none_or(|i| i.as_array().unwrap().is_empty()), "{def}");
    publish_all(&app);
    assert!(!app.conn().has_index(&name(&["org", "due"])));
}

/// The SQLite plan of the live list `q` asks for. Postgres chooses its plan by what it has counted, so its plan
/// for a handful of records says nothing about many: only SQLite is asked.
fn plan(app: &Shared, q: &query::Query) -> Vec<String> {
    let conn = app.conn();
    let def = cms_harness::changes::live_def(&conn, "tasks").unwrap();
    let (sql, params) = query::live_sql(conn.engine(), &def, q);
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let steps: Vec<String> = stmt.query_map(cms_harness::db::params_from_iter(params), |r| r.get::<_, String>(3)).unwrap().collect::<Result<_, _>>().unwrap();
    steps
}

fn list(filters: Vec<(&str, query::Op, Value)>, sort: Option<(&str, bool)>) -> query::Query {
    query::Query {
        filters: filters.into_iter().map(|(f, op, v)| (f.to_string(), op, v)).collect(),
        status: vec![],
        sort: sort.map(|(f, d)| (f.to_string(), d)),
        limit: 20,
        offset: 0,
        owner: None,
        search: None,
        rule: None,
        ids: None,
        scan: false,
    }
}

#[test]
fn a_list_is_read_along_the_index_that_fits_it_best() {
    let app = app();
    tasks(&app, json!([["org", "status"], ["org", "due"]]));
    publish_all(&app);
    if app.conn().engine() != Engine::Sqlite {
        return;
    }
    use query::Op::*;
    let along = |steps: &[String], index: &str| steps.iter().any(|s| s.contains(&format!("INDEX {}", query::index_name("tasks", index))));

    // Two fields compared for equality: the index over both.
    let steps = plan(&app, &list(vec![("org", Eq, json!(1)), ("status", Eq, json!("open"))], None));
    assert!(along(&steps, "org+status"), "{steps:#?}");
    // One compared, sorted by the other: read in order, nothing sorted afterwards.
    let steps = plan(&app, &list(vec![("org", Eq, json!(1))], Some(("due", true))));
    assert!(along(&steps, "org+due") && !steps.iter().any(|s| s.contains("TEMP B-TREE")), "{steps:#?}");
    // One compared, a range on the other.
    let steps = plan(&app, &list(vec![("org", Eq, json!(1)), ("due", Gte, json!("2026-01-01"))], None));
    assert!(along(&steps, "org+due"), "{steps:#?}");
    // Nothing compared for equality on the first field: the index does not fit, one field's does.
    let steps = plan(&app, &list(vec![("status", Eq, json!("open"))], Some(("due", false))));
    assert!(along(&steps, "status") && !along(&steps, "org+due"), "{steps:#?}");
    // Of two fields with indexes of their own, the one compared for equality goes first, wherever it is written.
    let steps = plan(&app, &list(vec![("org", Gte, json!(1)), ("status", Eq, json!("open"))], None));
    assert!(along(&steps, "status"), "{steps:#?}");
}

#[test]
fn what_is_read_along_it_is_what_the_list_holds() {
    let app = app();
    tasks(&app, json!([["org", "status"], ["org", "due"]]));
    for (i, (org, status, due)) in [(1, "open", "2026-03-01"), (1, "done", "2026-01-01"), (2, "open", "2026-02-01"), (1, "open", "2026-02-01"), (1, "open", Value::Null.to_string().as_str())].into_iter().enumerate() {
        let mut data = json!({"title": format!("t{i}"), "org": org, "status": status});
        if due != "null" {
            data["due"] = json!(due);
        }
        ok(&app, &builder(), "create_record", json!({"collection": "tasks", "data": data, "note": "x"}));
    }
    publish_all(&app);
    let titles = |filter: Value, sort: &str| -> Vec<String> {
        let v = ok(&app, &builder(), "query_records", json!({"collection": "tasks", "filter": filter, "sort": sort, "status": ["published"]}));
        v["items"].as_array().unwrap().iter().map(|i| i["data"]["title"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(titles(json!({"org": 1, "status": "open"}), "id"), ["t0", "t3", "t4"]);
    assert_eq!(titles(json!({"org": 1}), "-due"), ["t0", "t3", "t1", "t4"], "going down, the ones without a date come last");
    assert_eq!(titles(json!({"org": 1}), "due"), ["t4", "t1", "t3", "t0"], "going up, first");
    assert_eq!(titles(json!({"org": 1, "due": {"gte": "2026-02-01"}}), "id"), ["t0", "t3"]);
}

#[test]
fn the_live_view_read_along_it_holds_the_same() {
    let app = app();
    tasks(&app, json!([["org", "status"], ["org", "due"]]));
    for (i, (org, status, due)) in [(1, "open", Some("2026-03-01")), (1, "done", Some("2026-01-01")), (2, "open", Some("2026-02-01")), (1, "open", Some("2026-02-01")), (1, "open", None)].into_iter().enumerate() {
        let mut data = json!({"title": format!("t{i}"), "org": org, "status": status});
        if let Some(due) = due {
            data["due"] = json!(due);
        }
        ok(&app, &builder(), "create_record", json!({"collection": "tasks", "data": data, "note": "x"}));
    }
    publish_all(&app);
    use query::Op::*;
    let titles = |q: query::Query| -> Vec<String> {
        let conn = app.conn();
        let def = cms_harness::changes::live_def(&conn, "tasks").unwrap();
        let (rows, total) = query::run(&conn, &def, &q, true).unwrap();
        assert_eq!(total as usize, rows.len());
        rows.iter().map(|r| r.doc["title"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(titles(list(vec![("org", Eq, json!(1)), ("status", Eq, json!("open"))], Some(("id", false)))), ["t0", "t3", "t4"]);
    assert_eq!(titles(list(vec![("org", Eq, json!(1))], Some(("due", true)))), ["t0", "t3", "t1", "t4"]);
    assert_eq!(titles(list(vec![("org", Eq, json!(1))], Some(("due", false)))), ["t4", "t1", "t3", "t0"]);
    assert_eq!(titles(list(vec![("org", Eq, json!(1)), ("due", Gte, json!("2026-02-01"))], Some(("id", false)))), ["t0", "t3"]);
}
