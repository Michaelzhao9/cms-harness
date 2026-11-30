//! What both engines must answer alike where, left to themselves, they would not: the order of text and of
//! missing values, the case of what a person searches for, numbers against text, a document's fields read by
//! type. What is expected here is what SQLite answers; with `HC_TEST_DATABASE_URL` set the same test asks Postgres.

mod common;

use cms_harness::members::Member;
use cms_harness::{changes, rules};
use common::*;
use serde_json::{json, Value};

/// Six live records: names that sort differently by byte and by alphabet, numbers that sort differently as
/// text, and fields left out.
fn things(app: &cms_harness::Shared) -> Vec<i64> {
    ok(app, &builder(), "create_collection", json!({ "name": "things", "title": "东西", "note": "建", "fields": [
        { "name": "name", "title": "名", "type": "text", "index": true },
        { "name": "n", "title": "数", "type": "number", "index": true },
        { "name": "ok", "title": "好", "type": "boolean", "index": true }] }));
    let rows = [json!({ "name": "b", "n": 2, "ok": true }), json!({ "name": "B", "n": 10, "ok": false }), json!({ "name": "a", "n": 1.5 }),
        json!({ "name": "中", "n": -1, "ok": true }), json!({ "name": "é" }), json!({ "n": 3 })];
    let ids = rows.iter().map(|data| ok(app, &builder(), "create_record", json!({ "collection": "things", "note": "写", "data": data }))["id"].as_i64().unwrap()).collect();
    publish_all(app);
    ids
}

fn column(app: &cms_harness::Shared, args: Value, field: &str) -> Vec<Value> {
    let mut a = json!({ "collection": "things" });
    a.as_object_mut().unwrap().extend(args.as_object().cloned().unwrap());
    ok(app, &reader(), "query_records", a)["items"].as_array().unwrap().iter().map(|i| i["data"][field].clone()).collect()
}

#[test]
fn lists_sort_and_filter_alike() {
    let app = app();
    things(&app);
    // Text by its bytes (capitals first, then small letters, then everything past ASCII); nothing before anything.
    assert_eq!(column(&app, json!({ "sort": "name" }), "name"), [json!(null), json!("B"), json!("a"), json!("b"), json!("é"), json!("中")]);
    assert_eq!(column(&app, json!({ "sort": "-name" }), "name"), [json!("中"), json!("é"), json!("b"), json!("a"), json!("B"), json!(null)]);
    // Numbers as numbers: 10 after 3, and a fraction between the whole ones.
    assert_eq!(column(&app, json!({ "sort": "n" }), "n"), [json!(null), json!(-1), json!(1.5), json!(2), json!(3), json!(10)]);
    assert_eq!(column(&app, json!({ "sort": "-n" }), "n"), [json!(10), json!(3), json!(2), json!(1.5), json!(-1), json!(null)]);
    let count = |filter: Value| column(&app, json!({ "filter": filter }), "name").len();
    assert_eq!((count(json!({ "n": { "gte": 2 } })), count(json!({ "n": 1.5 })), count(json!({ "n": { "gt": 9 } })), count(json!({ "n": { "lt": 0 } }))), (3, 1, 1, 1));
    assert_eq!((count(json!({ "name": "b" })), count(json!({ "name": { "gt": "a" } })), count(json!({ "name": { "lt": "a" } }))), (1, 3, 1));
    // A record without the field is in no comparison, `ne` included.
    assert_eq!((count(json!({ "ok": true })), count(json!({ "ok": false })), count(json!({ "ok": { "ne": true } })), count(json!({ "name": { "ne": "b" } }))), (2, 1, 1, 4));
    // What a person types finds ASCII letters whatever their case, and other letters only as typed.
    assert_eq!((count(json!({ "name": { "contains": "B" } })), count(json!({ "name": { "contains": "É" } })), count(json!({ "name": { "contains": "é" } }))), (2, 0, 1));
    assert_eq!(column(&app, json!({ "search": "\"B\"" }), "name").len(), 2);
    // A wildcard typed is a character looked for.
    assert_eq!((count(json!({ "name": { "contains": "%" } })), count(json!({ "name": { "contains": "_" } })), count(json!({ "name": { "contains": "\\" } }))), (0, 0, 0));
}

#[test]
fn totals_add_up_and_group_alike() {
    let app = app();
    things(&app);
    let total = |args: Value| {
        let mut a = json!({ "collection": "things" });
        a.as_object_mut().unwrap().extend(args.as_object().cloned().unwrap());
        ok(&app, &reader(), "aggregate_records", a)
    };
    let all = total(json!({ "sum": ["n"], "avg": ["n"], "min": ["n"], "max": ["n"] }));
    assert_eq!((all["count"].as_i64(), all["sum"]["n"].as_f64(), all["avg"]["n"].as_f64(), all["min"]["n"].as_f64(), all["max"]["n"].as_f64()), (Some(6), Some(15.5), Some(3.1), Some(-1.0), Some(10.0)));
    let values = |by: &str| total(json!({ "group_by": by }))["groups"].as_array().unwrap().iter().map(|g| g["value"].clone()).collect::<Vec<_>>();
    // Groups of one size in the order of their values: nothing first, text by bytes, numbers as numbers.
    assert_eq!(values("name"), [json!(null), json!("B"), json!("a"), json!("b"), json!("é"), json!("中")]);
    assert_eq!(values("n"), [json!(null), json!(-1), json!(1.5), json!(2), json!(3), json!(10)]);
    // True and false are 1 and 0. The largest group first: three records say neither.
    assert_eq!(total(json!({ "group_by": "ok", "sum": ["n"] }))["groups"], json!([{ "value": null, "count": 3, "sum": { "n": 4.5 } }, { "value": 1, "count": 2, "sum": { "n": 1.0 } }, { "value": 0, "count": 1, "sum": { "n": 10.0 } }]));
}

#[test]
fn rules_compare_alike() {
    let app = app();
    let ids = things(&app);
    let (b, big_b, e_acute, nameless) = (ids[0], ids[1], ids[4], ids[5]);
    let conn = app.conn();
    let def = changes::live_def(&conn, "things").unwrap();
    let member = Member { id: 7, email: "m@test".into(), name: "M".into(), data: json!({ "level": 3, "nick": "b", "vip": true }), surface: String::new() };
    let allows = |rule: &str, id: i64| rules::allows(&conn, &def, rule, Some(&member), id, Some(&json!({ "n": 5, "name": "b" }))).unwrap_or_else(|e| panic!("{rule}: {e}"));
    for (rule, id, expected) in [
        ("record.n > 1", b, true),
        ("record.n > 1", e_acute, false),
        ("record.n >= 2 and record.n < 2.5", b, true),
        ("record.name == 'b'", b, true),
        ("record.name == 'b'", big_b, false),
        // By bytes: a capital comes before every small letter.
        ("record.name > 'a'", b, true),
        ("record.name > 'a'", big_b, false),
        // Text is never a number, and comes after every number.
        ("record.name != 1", b, true),
        ("record.name == 1", b, false),
        ("record.name > 5", b, true),
        ("record.n < 'x'", b, true),
        ("record.n == '2'", b, false),
        ("record.n >= 'x'", b, false),
        // Something missing is in no comparison, and is not true.
        ("record.name != 1", nameless, false),
        ("record.name > 5", nameless, false),
        ("record.name", nameless, false),
        ("not record.name", nameless, true),
        ("record.name == null", nameless, true),
        ("record.n != null", e_acute, false),
        ("record.ok", b, true),
        ("record.ok", big_b, false),
        ("not record.ok", e_acute, true),
        ("record.ok == true", b, true),
        ("record.ok == 1", b, true),
        ("record.ok == false", big_b, true),
        ("record.ok != true", e_acute, false),
        ("(record.n > 1) == true", b, true),
        ("(record.n > 1) == record.ok", big_b, false),
        // The member and what is sent, by what they hold.
        ("member.level >= 3 and record.name == member.nick", b, true),
        ("member.level > 'a'", b, false),
        ("member.nick > 2", b, true),
        ("member.vip and member.vip == true", b, true),
        ("member.nothing", b, false),
        ("member.nothing == null", b, true),
        ("member.nothing == record.name", b, false),
        ("member.name < 'a'", b, true),
        ("data.n > record.n", b, true),
        ("data.n > record.n", big_b, false),
        ("data.name == record.name", b, true),
        ("data.ok == null", b, true),
        ("record.owner == member.id", b, false),
        ("record.id == member.id or member.id == 7", b, true),
        ("null == null and not (null != null)", b, true),
    ] {
        assert_eq!(allows(rule, id), expected, "{rule} on record {id}");
    }
    assert!(rules::member_allows(&conn, "member.level > 2 and member.nick == 'b'", Some(&cms_harness::members::member_json(&member))).unwrap());
    assert!(!rules::member_allows(&conn, "member.level > 2", None).unwrap());
    assert!(rules::create_allows(&conn, &def, "data.n == 5 and data.name != 'B' and not data.ok", None, &json!({ "n": 5, "name": "b" })).unwrap());
}

#[test]
fn members_are_found_whatever_the_case_typed() {
    let app = app();
    let conn = app.conn();
    conn.execute("INSERT INTO members(email, password_hash, name) VALUES ('alice@test', 'x', 'Bob'), ('carol@test', 'x', '张三')", []).unwrap();
    let found = |q: &str| cms_harness::members::list(&conn, None, Some(q), 50, 0, None).unwrap()["total"].as_i64().unwrap();
    assert_eq!((found("bob"), found("ALICE"), found("张"), found("@TEST"), found("dave")), (1, 1, 1, 2, 0));
    // A wildcard or a backslash typed is a character looked for, on both engines, and there is none.
    assert_eq!((found("%"), found("B%o_"), found("\\")), (0, 0, 0));
}

#[test]
fn an_index_follows_its_field_to_another_type() {
    let app = app();
    things(&app);
    let conn = app.conn();
    let mut def = changes::live_def(&conn, "things").unwrap();
    let index = |conn: &cms_harness::db::Connection| conn.indexes().unwrap().into_iter().find(|(name, _)| name == "hc:things:name").unwrap().1;
    let before = index(&conn);
    def.fields[0].kind = cms_harness::schema::FieldType::Number;
    changes::sync_indexes(&conn, &def).unwrap();
    // Postgres's index says how the field is compared, so it is made again; SQLite's is the same for every type.
    let made_again = conn.engine() == cms_harness::db::Engine::Postgres;
    assert_eq!(index(&conn) != before, made_again, "{}", index(&conn));
    let (sql, params) = cms_harness::query::live_sql(conn.engine(), &def, &cms_harness::query::parse_params(&def, &[("name__gte".into(), "2".into())]).unwrap().0);
    assert!(conn.prepare(&sql).unwrap().query_map(cms_harness::db::params_from_iter(params), |r| r.get::<_, i64>(0)).unwrap().all(|r| r.is_ok()));
}
