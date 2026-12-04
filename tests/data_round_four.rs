//! What round four's admin found managing a shop's data through the assistant: many-valued fields to filter on,
//! blank text that is not filled in, a field called total, exports of a choice, conflicts told all at once, the
//! live copy to look at, discarding many, handing records to another member, totals by the day, an agent's key
//! slowed and not shut out, and a long pending list told short.

mod common;

use axum::http::StatusCode;
use cms_harness::shield::{Shield, Verdict};
use common::*;
use cms_harness::Shared;
use serde_json::{json, Value};
use std::time::Instant;

/// Live products: tags (many values), a remark, a stock, a price; and orders with a number field called total and
/// a created date.
fn shop(app: &Shared) {
    ok(app, &builder(), "set_member_login", json!({"enabled": true, "note": "x"}));
    ok(app, &builder(), "create_collection", json!({"name": "products", "title": "商品", "read": "public", "note": "x", "fields": [
        {"name": "name", "title": "名称", "type": "text"},
        {"name": "tags", "title": "标签", "type": "select", "multiple": true, "options": ["清仓", "新品", "热卖"]},
        {"name": "remark", "title": "备注", "type": "text"},
        {"name": "stock", "title": "库存", "type": "number"}]}));
    ok(app, &builder(), "create_collection", json!({"name": "orders", "title": "订单", "read": "owner", "create": "members", "note": "x", "fields": [
        {"name": "total", "title": "总价", "type": "number"},
        {"name": "created", "title": "下单时间", "type": "date"}]}));
    for (name, tags, remark) in [("a", json!(["清仓"]), json!(null)), ("b", json!(["新品", "热卖"]), json!("")), ("c", json!([]), json!("  ")), ("d", json!(["清仓", "热卖"]), json!("好"))] {
        ok(app, &builder(), "create_record", json!({"collection": "products", "data": {"name": name, "tags": tags, "remark": remark, "stock": 5}, "note": "x"}));
    }
    for (total, created) in [(10, "2026-11-01T09:00:00Z"), (20, "2026-11-01T18:00:00Z"), (30, "2026-11-02T08:00:00Z")] {
        ok(app, &builder(), "create_record", json!({"collection": "orders", "data": {"total": total, "created": created}, "note": "x"}));
    }
    publish_all(app);
}

fn names(app: &Shared, filter: Value) -> Vec<String> {
    let found = ok(app, &reader(), "query_records", json!({"collection": "products", "filter": filter, "sort": "name"}));
    found["items"].as_array().unwrap().iter().map(|i| i["data"]["name"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_field_of_many_values_is_filtered_by_what_it_holds() {
    let app = app();
    shop(&app);
    assert_eq!(names(&app, json!({"tags": "清仓"})), ["a", "d"]);
    assert_eq!(names(&app, json!({"tags": {"ne": "清仓"}})), ["b", "c"]);
    assert_eq!(names(&app, json!({"tags": {"in": ["新品", "清仓"]}})), ["a", "b", "d"]);
    assert_eq!(names(&app, json!({"tags": {"null": true}})), ["c"]);
    assert!(err(&app, &reader(), "query_records", json!({"collection": "products", "filter": {"tags": ["清仓"]}})).contains("in"));
    let out = ok(&app, &editor(), "change_records", json!({"collection": "products", "filter": {"tags": "清仓"}, "set": {"stock": 0}, "note": "清仓下架"}));
    assert_eq!(out["changed"], 2, "{out}");
}

#[test]
fn blank_text_is_not_filled_in() {
    let app = app();
    shop(&app);
    assert_eq!(names(&app, json!({"remark": {"null": true}})), ["a", "b", "c"], "missing, empty and only spaces");
    assert_eq!(names(&app, json!({"remark": {"null": false}})), ["d"]);
}

#[tokio::test]
async fn a_field_called_total_leaves_total_false_its_meaning() {
    let app = app();
    shop(&app);
    let k = key(&app, &[]);
    let (s, _, v) = get(&app, "/api/v1/content/orders?total=false", Some(&k)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v.get("total").is_none() && v["items"].as_array().map(Vec::len) == Some(3), "{v}");
}

#[test]
fn totals_go_by_the_day_or_the_month() {
    let app = app();
    shop(&app);
    let by_day = ok(&app, &reader(), "aggregate_records", json!({"collection": "orders", "group_by": "created:day", "sum": ["total"]}));
    let groups = by_day["groups"].as_array().unwrap();
    let day = |d: &str| groups.iter().find(|g| g["value"] == d || g["key"] == d || g["group"] == d).cloned().unwrap_or(Value::Null);
    assert_eq!(groups.len(), 2, "{by_day}");
    assert!(day("2026-11-01").to_string().contains("30") && day("2026-11-01").to_string().contains('2'), "{by_day}");
    let by_month = ok(&app, &reader(), "aggregate_records", json!({"collection": "orders", "group_by": "created:month"}));
    assert_eq!(by_month["groups"].as_array().map(Vec::len), Some(1), "{by_month}");
    assert!(err(&app, &reader(), "aggregate_records", json!({"collection": "orders", "group_by": "total:day"})).contains("日期"));
}

#[tokio::test]
async fn the_export_takes_the_records_the_address_chooses() {
    let app = app();
    shop(&app);
    let session = admin_session(&app, "builder").await;
    let (s, _, csv) = get_with(&app, "/admin/c/products/export.csv?tags=%E6%B8%85%E4%BB%93", Some(&session.0)).await;
    assert_eq!(s, StatusCode::OK);
    let lines: Vec<&str> = csv.trim().lines().collect();
    assert!(lines[0].starts_with("\u{feff}id,_status,"), "the record's state has a name of its own: {}", lines[0]);
    assert_eq!(lines.len(), 3, "the header and the two on clearance: {csv}");
}

#[test]
fn a_conflicting_batch_names_every_record_and_they_are_looked_at_and_dropped_at_once() {
    let app = app();
    shop(&app);
    ok(&app, &editor(), "change_records", json!({"collection": "products", "set": {"stock": 9}, "note": "补货"}));
    // The site sells from all four meanwhile (as a function would).
    app.conn().execute("UPDATE records SET published = replace(published, '\"stock\":5', '\"stock\":4') WHERE collection = 'products'", []).unwrap();
    let e = err(&app, &builder(), "publish", json!({"targets": ["records:products"], "note": "补货"}));
    let ids: Vec<i64> = {
        let found = ok(&app, &reader(), "query_records", json!({"collection": "products", "sort": "id"}));
        found["items"].as_array().unwrap().iter().map(|i| i["id"].as_i64().unwrap()).collect()
    };
    assert!(e.contains("4 条记录") && ids.iter().all(|id| e.contains(&format!("record:{id}"))), "every one named at once: {e}");
    let live = ok(&app, &reader(), "query_records", json!({"collection": "products", "live": true, "sort": "id"}));
    assert_eq!(live["items"][0]["data"]["stock"], 4, "the live copy: {live}");
    assert_eq!(ok(&app, &reader(), "get_record", json!({"id": ids[0], "live": true}))["data"]["stock"], 4);
    assert_eq!(ok(&app, &reader(), "get_record", json!({"id": ids[0]}))["data"]["stock"], 9, "the draft");
    let targets: Vec<String> = ids.iter().map(|id| format!("record:{id}")).collect();
    let dropped = ok(&app, &editor(), "discard_draft", json!({"targets": targets, "note": "留网站上的"}));
    assert_eq!(dropped["discarded"], 4, "{dropped}");
}

#[tokio::test]
async fn records_go_from_one_member_to_another() {
    let app = app();
    shop(&app);
    let (s, _) = post_json(&app, "/api/v1/members/signup", None, json!({"email": "a@example.com", "password": "long-enough-1"})).await;
    assert!(s.is_success());
    let (s, _) = post_json(&app, "/api/v1/members/signup", None, json!({"email": "b@example.com", "password": "long-enough-1"})).await;
    assert!(s.is_success());
    let members = ok(&app, &reader(), "list_members", json!({}));
    let id = |email: &str| members.as_array().or(members["items"].as_array()).unwrap().iter().find(|m| m["email"] == email).unwrap()["id"].as_i64().unwrap();
    let (a, b) = (id("a@example.com"), id("b@example.com"));
    let theirs = |m: i64| ok(&app, &reader(), "query_records", json!({"collection": "orders", "owner": m, "live": true}))["total"].as_i64();
    let out = ok(&app, &editor(), "change_records", json!({"collection": "orders", "owner_to": a, "note": "都给 A"}));
    assert_eq!(theirs(a), Some(0), "a draft: nothing is anyone's yet");
    let pending = ok(&app, &reader(), "list_pending", json!({}))["items"].to_string();
    assert!(pending.contains("提交人"), "the review says whose they become: {pending}");
    ok(&app, &builder(), "publish", json!({"targets": out["publish_targets"], "note": "都给 A"}));
    assert_eq!(theirs(a), Some(3));
    let out = ok(&app, &editor(), "change_records", json!({"collection": "orders", "owner": a, "filter": {"total": {"gte": 20}}, "owner_to": b, "note": "两单转给 B"}));
    assert_eq!(out["changed"], 2, "{out}");
    ok(&app, &builder(), "publish", json!({"targets": out["publish_targets"], "note": "两单转给 B"}));
    assert_eq!((theirs(a), theirs(b)), (Some(1), Some(2)));
    // A hand-over dropped with its draft goes too.
    ok(&app, &editor(), "change_records", json!({"collection": "orders", "owner_to": a, "note": "又都给 A"}));
    ok(&app, &editor(), "discard_draft", json!({"target": "records:orders"}));
    assert_eq!((theirs(a), theirs(b)), (Some(1), Some(2)));
    assert!(err(&app, &editor(), "change_records", json!({"collection": "orders", "owner_to": 99999, "note": "x"})).contains("99999"));
}

#[test]
fn a_long_pending_list_tells_a_collections_records_as_one_line() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "logs", "title": "日志", "read": "public", "note": "x", "fields": [{"name": "text", "title": "内容", "type": "text"}]}));
    publish_all(&app);
    for i in 0..25 {
        ok(&app, &editor(), "create_record", json!({"collection": "logs", "data": {"text": format!("第 {i} 条")}, "note": "x"}));
    }
    let pending = ok(&app, &reader(), "list_pending", json!({}))["items"].clone();
    let list = pending.as_array().unwrap();
    assert_eq!(list.len(), 1, "{pending}");
    assert_eq!((list[0]["target"].as_str(), list[0]["created"].as_i64()), (Some("records:logs"), Some(25)));
}

#[test]
fn an_agent_on_the_key_api_is_slowed_never_shut_out() {
    let (s, t) = (Shield::default(), Instant::now());
    let call = |at: Instant| s.check("7.7.7.7", None, "POST", "/api/v1/tools/query_records", "agent", None, false, at);
    for minute in 0..4u64 {
        let at = t + std::time::Duration::from_secs(61 * minute);
        let limited = (0..2000).filter(|_| call(at) == Verdict::Limited).count();
        assert!(limited > 0, "slowed in minute {minute}");
    }
    assert_eq!(call(t + std::time::Duration::from_secs(61 * 5)), Verdict::Pass, "and not shut out after");
    // Shut out for a scanner's path, the address still reaches the key API.
    assert!(matches!(s.check("8.8.8.8", None, "GET", "/.env", "x", None, false, t), Verdict::Blocked(_)));
    assert_eq!(s.check("8.8.8.8", None, "POST", "/api/v1/tools/publish", "agent", None, false, t), Verdict::Pass);
}

#[test]
fn the_assistant_looks_through_data_without_holding_up_the_sites_writes() {
    let app = pooled_app();
    shop(&app);
    let (a, (held, hold)) = (app.clone(), std::sync::mpsc::channel::<()>());
    let holder = std::thread::spawn(move || {
        let _w = a.conn();
        held.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(800));
    });
    hold.recv().unwrap();
    let started = Instant::now();
    let found = cms_harness::tools::call(&app, &reader(), "query_records", json!({"collection": "products"})).unwrap();
    let took = started.elapsed();
    holder.join().unwrap();
    assert_eq!(found["total"], 4);
    assert!(took < std::time::Duration::from_millis(500), "it read beside the writer: {took:?}");
}

#[test]
fn a_batch_takes_the_first_so_many_in_an_order() {
    let app = app();
    shop(&app);
    let out = ok(&app, &editor(), "change_records", json!({"collection": "products", "limit": 2, "set": {"stock": 1}, "note": "最早的两件"}));
    assert_eq!(out["changed"], 2, "{out}");
    let firsts = ok(&app, &reader(), "query_records", json!({"collection": "products", "filter": {"stock": 1}, "sort": "name"}));
    let names: Vec<&str> = firsts["items"].as_array().unwrap().iter().map(|i| i["data"]["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["a", "b"], "the oldest, by id");
    let out = ok(&app, &editor(), "change_records", json!({"collection": "products", "sort": "-name", "limit": 1, "set": {"stock": 2}, "note": "名字最后的一件"}));
    assert_eq!(out["sample"][0]["id"], ok(&app, &reader(), "query_records", json!({"collection": "products", "filter": {"name": "d"}}))["items"][0]["id"]);
    assert!(err(&app, &editor(), "change_records", json!({"collection": "products", "limit": 0, "set": {"stock": 3}, "note": "x"})).contains("limit"));
}

#[test]
fn a_look_through_a_large_collection_need_not_count_it() {
    let app = app();
    shop(&app);
    let page = ok(&app, &reader(), "query_records", json!({"collection": "products", "limit": 3, "total": false}));
    assert_eq!((page["items"].as_array().map(Vec::len), page["more"].as_bool(), page.get("total").is_none()), (Some(3), Some(true), true), "{page}");
}
