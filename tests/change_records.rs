//! The admin's assistant changing many records at once: chosen by a condition on any field, changed by the same
//! values or by a script, as one batch of drafts that goes to publish (and to a person's yes) as one line.

mod common;

use common::*;
use cms_harness::Shared;
use serde_json::{json, Value};

/// Eight live orders: numbers 1 to 8, the first five waiting to ship, prices 10 to 80, a remark on the even ones.
fn orders(app: &Shared) {
    ok(app, &builder(), "create_collection", json!({"name": "orders", "title": "订单", "read": "public", "note": "x", "fields": [
        {"name": "no", "title": "单号", "type": "text", "unique": true},
        {"name": "status", "title": "状态", "type": "text", "index": true},
        {"name": "price", "title": "价格", "type": "number"},
        {"name": "remark", "title": "备注", "type": "text"}]}));
    for i in 1..=8 {
        let mut data = json!({"no": format!("A{i}"), "status": if i <= 5 { "待发货" } else { "已完成" }, "price": i * 10});
        if i % 2 == 0 {
            data["remark"] = json!("加急");
        }
        ok(app, &builder(), "create_record", json!({"collection": "orders", "data": data, "note": "x"}));
    }
    publish_all(app);
}

fn find(app: &Shared, filter: Value) -> Vec<String> {
    let found = ok(app, &reader(), "query_records", json!({"collection": "orders", "filter": filter, "sort": "price", "limit": 100}));
    found["items"].as_array().unwrap().iter().map(|i| i["data"]["no"].as_str().unwrap().to_string()).collect()
}

fn live(app: &Shared, field: &str) -> Vec<Value> {
    let found = ok(app, &reader(), "query_records", json!({"collection": "orders", "status": ["published", "changed", "deleting"], "sort": "id", "limit": 100}));
    let ids: Vec<i64> = found["items"].as_array().unwrap().iter().map(|i| i["id"].as_i64().unwrap()).collect();
    let conn = app.conn();
    ids.iter()
        .map(|id| {
            let doc: String = conn.query_row("SELECT published FROM records WHERE id = ?1", [id], |r| r.get(0)).unwrap();
            serde_json::from_str::<Value>(&doc).unwrap()[field].clone()
        })
        .collect()
}

fn pending(app: &Shared) -> usize {
    ok(app, &reader(), "list_pending", json!({}))["items"].as_array().map_or(0, Vec::len)
}

#[test]
fn the_admins_tools_find_by_any_field_by_one_of_a_list_and_by_what_is_empty() {
    let app = app();
    orders(&app);
    assert_eq!(find(&app, json!({"remark": {"null": true}})), ["A1", "A3", "A5", "A7"], "no remark");
    assert_eq!(find(&app, json!({"remark": "加急", "price": {"gte": 40}})), ["A4", "A6", "A8"], "a field without an index");
    assert_eq!(find(&app, json!({"no": {"in": ["A2", "A7", "nope"]}})), ["A2", "A7"]);
    let found = ok(&app, &reader(), "query_records", json!({"collection": "orders", "limit": 1}));
    assert!(found["items"][0].get("updated_at").is_some() && found["items"][0].get("owner").is_some(), "{found}");
    assert!(err(&app, &reader(), "query_records", json!({"collection": "orders", "filter": {"no": {"in": []}}})).contains("in"));
}

#[test]
fn many_records_change_as_one_batch_and_go_to_publish_as_one_line() {
    let app = app();
    orders(&app);
    let out = ok(&app, &editor(), "change_records", json!({"collection": "orders", "filter": {"status": "待发货"}, "set": {"status": "已发货"}, "note": "发货"}));
    assert_eq!((out["matched"].as_i64(), out["changed"].as_i64()), (Some(5), Some(5)), "{out}");
    assert_eq!(out["sample"][0]["before"], json!({"status": "待发货"}), "only what changes: {out}");
    assert_eq!(out["sample"][0]["after"], json!({"status": "已发货"}));
    assert_eq!(out["publish_targets"], json!(["records:orders"]));
    assert_eq!(live(&app, "status")[0], json!("待发货"), "drafts: nothing live has moved");
    assert_eq!(pending(&app), 5);

    let shown = {
        let conn = app.conn();
        cms_harness::changes::describe(&conn, &cms_harness::changes::expand(&conn, &builder(), &["records:orders".to_string()]).unwrap())
    };
    assert_eq!(shown, ["records:orders（5 条记录）"], "a person is shown the batch as one line");

    ok(&app, &builder(), "publish", json!({"targets": out["publish_targets"], "note": "发货"}));
    assert_eq!(live(&app, "status").iter().filter(|s| *s == "已发货").count(), 5);
    assert_eq!(pending(&app), 0);
    assert!(err(&app, &builder(), "publish", json!({"targets": ["records:orders"], "note": "再来"})).contains("没有等待发布"));
}

#[test]
fn a_script_works_out_each_records_new_values() {
    let app = app();
    orders(&app);
    let script = "r => r.remark ? ({ price: Math.round(r.price * 0.9 * 100) / 100, remark: r.remark + '（已打折）' }) : null";
    let out = ok(&app, &editor(), "change_records", json!({"collection": "orders", "script": script, "note": "打九折"}));
    assert_eq!((out["matched"].as_i64(), out["changed"].as_i64()), (Some(8), Some(4)), "the ones it returned null for are left: {out}");
    publish_all(&app);
    assert_eq!(live(&app, "price"), [json!(10), json!(18), json!(30), json!(36), json!(50), json!(54), json!(70), json!(72)]);
    assert_eq!(live(&app, "remark")[1], json!("加急（已打折）"));
}

#[test]
fn one_record_that_does_not_fit_and_none_change() {
    let app = app();
    orders(&app);
    let e = err(&app, &editor(), "change_records", json!({"collection": "orders", "filter": {"status": "已完成"}, "set": {"no": "同一个"}, "note": "x"}));
    assert!(e.contains("记录") && e.contains("什么都没有改"), "a unique value given to three: {e}");
    let e = err(&app, &editor(), "change_records", json!({"collection": "orders", "script": "r => ({ price: 'free' })", "note": "x"}));
    assert!(e.contains("什么都没有改"), "{e}");
    let e = err(&app, &editor(), "change_records", json!({"collection": "orders", "script": "r => { db.delete('orders', r.id); return null; }", "note": "x"}));
    assert!(e.contains("只能"), "a script only computes: {e}");
    assert!(err(&app, &editor(), "change_records", json!({"collection": "orders", "set": {"status": "x"}, "delete": true, "note": "x"})).contains("四个里给一个"));
    assert_eq!(pending(&app), 0);
    assert_eq!(live(&app, "status").len(), 8);
}

#[test]
fn a_batch_is_marked_for_deletion_and_taken_back_as_one() {
    let app = app();
    orders(&app);
    let out = ok(&app, &editor(), "change_records", json!({"collection": "orders", "filter": {"price": {"lt": 30}}, "delete": true, "note": "清理"}));
    assert_eq!(out["changed"], 2, "{out}");
    assert_eq!(pending(&app), 2);
    let back = ok(&app, &editor(), "discard_draft", json!({"target": "records:orders"}));
    assert_eq!(back["discarded"], 2, "{back}");
    assert_eq!(pending(&app), 0);
}

/// A live function that sets one order's status, as a shop's own back end would.
fn status_function(app: &Shared) {
    ok(app, &builder(), "write_site_file", json!({"path": "_fn/status.js", "note": "x",
        "content": "export default function (req) { db.update('orders', req.body.id, { status: req.body.status }); return { ok: true }; }"}));
    publish_all(app);
}

fn id_of(app: &Shared, no: &str) -> i64 {
    let found = ok(app, &reader(), "query_records", json!({"collection": "orders", "filter": {"no": no}}));
    found["items"][0]["id"].as_i64().unwrap()
}

#[tokio::test]
async fn publishing_does_not_put_a_draft_over_what_the_site_changed_since() {
    let app = app();
    orders(&app);
    status_function(&app);
    let out = ok(&app, &editor(), "change_records", json!({"collection": "orders", "filter": {"status": "待发货"}, "set": {"status": "已发货"}, "note": "发货"}));
    assert_eq!(out["changed"], 5);
    // A customer cancels one while the batch waits for a yes.
    let a1 = id_of(&app, "A1");
    let (s, v) = post_json(&app, "/_fn/status", None, json!({"id": a1, "status": "已取消"})).await;
    assert!(s.is_success(), "{v}");
    let e = err(&app, &builder(), "publish", json!({"targets": ["records:orders"], "note": "发货"}));
    assert!(e.contains(&format!("record:{a1}")) && e.contains("状态") && e.contains("已取消"), "{e}");
    assert!(!e.contains("record:2 "), "only the one the site changed: {e}");
    // Looked at again: that order is left as it is now, the rest ship.
    ok(&app, &editor(), "discard_draft", json!({"target": format!("record:{a1}")}));
    ok(&app, &builder(), "publish", json!({"targets": ["records:orders"], "note": "发货"}));
    assert_eq!(live(&app, "status")[..5], [json!("已取消"), json!("已发货"), json!("已发货"), json!("已发货"), json!("已发货")]);
}

#[tokio::test]
async fn a_release_is_undone_as_one_and_what_changed_since_is_left() {
    let app = app();
    orders(&app);
    status_function(&app);
    ok(&app, &editor(), "change_records", json!({"collection": "orders", "filter": {"status": "待发货"}, "set": {"status": "已发货"}, "note": "发货"}));
    ok(&app, &builder(), "create_record", json!({"collection": "orders", "data": {"no": "A9", "status": "待发货", "price": 90}, "note": "x"}));
    let release = ok(&app, &builder(), "publish", json!({"note": "发货"}));
    assert_eq!(release["published"].as_array().map(Vec::len), Some(1), "told as one line: {release}");
    let id = release["release_id"].as_i64().unwrap();
    let listed = ok(&app, &reader(), "list_releases", json!({}));
    assert_eq!(listed[0]["id"], id, "{listed}");
    // After it went live, the site changed one of them again.
    let a2 = id_of(&app, "A2");
    assert!(post_json(&app, "/_fn/status", None, json!({"id": a2, "status": "已签收"})).await.0.is_success());
    assert_ne!(ok(&app, &reader(), "list_releases", json!({}))[0]["actor"].as_str().map(|a| a.starts_with("fn:")), Some(true), "the site's own writes are not listed");

    let undone = ok(&app, &editor(), "undo_release", json!({"release_id": id, "note": "发错了，撤回"}));
    assert_eq!(undone["left"], json!([format!("record:{a2}")]), "{undone}");
    ok(&app, &builder(), "publish", json!({"targets": undone["publish_targets"], "note": "撤回"}));
    assert_eq!(live(&app, "status")[..5], [json!("待发货"), json!("已签收"), json!("待发货"), json!("待发货"), json!("待发货")]);
    assert!(find(&app, json!({"no": "A9"})).is_empty(), "what it added is gone again");
}
