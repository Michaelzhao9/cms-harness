//! What round four's small-server tester found: a trial run of an order function before the products are
//! published, a timer's own records counted as visitors' submissions, and where a timer goes to be published.

mod common;

use common::*;
use serde_json::json;

#[test]
fn a_trial_run_reads_the_drafts_the_site_will_have() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "products", "title": "商品", "read": "public", "note": "x", "fields": [{"name": "name", "title": "名称", "type": "text"}]}));
    let id = ok(&app, &builder(), "create_record", json!({"collection": "products", "data": {"name": "茶壶"}, "note": "x"}))["id"].as_i64().unwrap();
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/look.js", "note": "x",
        "content": "export default function (req) { const p = db.get('products', req.body.id); return { found: p ? p.name : null, listed: db.query('products', {}).total }; }"}));
    let out = ok(&app, &reader(), "run_function", json!({"path": "/_fn/look", "method": "POST", "body": {"id": id}}));
    assert_eq!((out["body"]["found"].as_str(), out["body"]["listed"].as_i64()), (Some("茶壶"), Some(1)), "nothing is published yet: {out}");
}

#[tokio::test]
async fn what_a_timer_writes_is_no_visitors_submission() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "logs", "title": "日志", "read": "public", "create": "public", "note": "x", "fields": [{"name": "text", "title": "内容", "type": "text"}]}));
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/_jobs/fill.js", "note": "x",
        "content": "export default function () { db.create('logs', [{ text: 'a' }, { text: 'b' }]); return {}; }"}));
    let timer = ok(&app, &builder(), "set_timer", json!({"name": "fill", "path": "/_fn/_jobs/fill", "every_minutes": 60, "note": "x"}));
    assert_eq!(timer["publish_target"], "setting:timers", "{timer}");
    publish_all(&app);
    let out = ok(&app, &reader(), "run_function", json!({"path": "/_fn/_jobs/fill", "timer": true}));
    assert_eq!(out["status"], 200, "{out}");
    // The trial writes nothing; run it for real as the environment does.
    let conn = app.conn();
    let (name, source) = cms_harness::func::find(&conn, cms_harness::site::Mode::Live, "/_fn/_jobs/fill", true).unwrap();
    let call = cms_harness::func::Call { method: "TIMER".into(), path: "/_fn/_jobs/fill".into(), timer: Some(json!({"name": "fill"})), ..Default::default() };
    let ran = cms_harness::func::run(&conn, &app.data_dir.join("uploads"), &name, &source, &call, false);
    assert!(ran.error.is_none(), "{:?}", ran.error);
    drop(conn);
    assert_eq!(cms_harness::access::new_submissions(&app.conn(), "logs", None), 0, "two records, no visitor's");
    let (s, _) = post_json(&app, "/api/v1/content/logs", None, json!({"text": "访客写的"})).await;
    assert!(s.is_success());
    assert_eq!(cms_harness::access::new_submissions(&app.conn(), "logs", None), 1);
}
