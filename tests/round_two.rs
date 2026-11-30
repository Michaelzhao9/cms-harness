//! What a second round of testing found: one test for each thing it reported.

mod common;

use axum::http::{Request, StatusCode};
use cms_harness::timers::run_due;
use cms_harness::{changes, hooks, Shared};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写文件"}));
}

fn refused(app: &Shared, path: &str, content: &str) -> String {
    err(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写文件"}))
}

fn try_fn(app: &Shared, args: Value) -> Value {
    ok(app, &reader(), "run_function", args)
}

async fn status_and_text(app: &Shared, path: &str) -> (StatusCode, String) {
    let resp = cms_harness::api::router(app.clone()).oneshot(Request::get(path).body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    (status, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

// ---- 1: a module and the functions that import it ----

const TAX: &str = "export const tax = (n) => n / 10;";
const VAT: &str = "export const vat = (n) => n / 10;";
const PRICE: &str = "import { tax } from \"./_lib/tax.js\";\nexport default () => ({ tax: tax(100) })";
const PRICE_VAT: &str = "import { vat } from \"./_lib/tax.js\";\nexport default () => ({ tax: vat(100) })";

#[tokio::test]
async fn a_module_does_not_change_under_a_function_that_imports_it() {
    let app = app();
    file(&app, "_fn/_lib/tax.js", TAX);
    file(&app, "_fn/price.js", PRICE);
    publish_all(&app);
    assert_eq!(get(&app, "/_fn/price", None).await.2, json!({"tax": 10}));

    // In the drafts: a name a function imports cannot go from the module, by a write, an edit or a deletion.
    let e = refused(&app, "_fn/_lib/tax.js", VAT);
    assert!(e.contains("_fn/price.js") && e.contains("tax") && e.contains("_fn/_lib/tax.js"), "the function and the missing export: {e}");
    let e = err(&app, &builder(), "edit_site_file", json!({"path": "_fn/_lib/tax.js", "find": "const tax", "replace": "const vat", "note": "改名"}));
    assert!(e.contains("_fn/price.js") && e.contains("tax"), "{e}");
    let e = err(&app, &builder(), "delete_site_file", json!({"path": "_fn/_lib/tax.js", "note": "删掉"}));
    assert!(e.contains("_fn/price.js"), "{e}");
    // Nor may a function ask a module for what it does not export.
    let e = refused(&app, "_fn/price.js", PRICE_VAT);
    assert!(e.contains("_fn/price.js") && e.contains("vat") && e.contains("_fn/_lib/tax.js"), "{e}");
    assert_eq!(ok(&app, &reader(), "list_pending", json!({})), json!([]), "none of it was stored");

    // The drafts move over in steps that each fit together; the live function still imports the old name.
    file(&app, "_fn/_lib/tax.js", &format!("{VAT}\nexport const tax = vat;"));
    file(&app, "_fn/price.js", PRICE_VAT);
    file(&app, "_fn/_lib/tax.js", VAT);
    let e = err(&app, &builder(), "publish", json!({"targets": ["file:_fn/_lib/tax.js"], "note": "只发模块"}));
    assert!(e.contains("_fn/price.js") && e.contains("tax"), "the module alone would break the live function: {e}");
    let e = err(&app, &builder(), "publish", json!({"targets": ["file:_fn/price.js"], "note": "只发函数"}));
    assert!(e.contains("_fn/price.js") && e.contains("vat"), "and the function alone asks the live module for a name it lacks: {e}");
    assert_eq!(get(&app, "/_fn/price", None).await.2, json!({"tax": 10}), "nothing went live");
    publish_all(&app);
    assert_eq!(get(&app, "/_fn/price", None).await.2, json!({"tax": 10}));

    // The check fits the files together and runs none of them: one that never ends is written all the same.
    file(&app, "_fn/_lib/spin.js", "export const a = 1;\nwhile (true) {}");
    file(&app, "_fn/spin.js", "import { a } from './_lib/spin.js';\nexport default () => a");
    assert!(try_fn(&app, json!({"path": "/_fn/spin"}))["error"].as_str().unwrap().contains("时间上限"));
}

// ---- 2: a timer that fails ----

/// 2027-01-15 08:00:00 UTC.
const T0: i64 = 1_800_000_000;
const MIN: i64 = 60;

#[test]
fn a_timer_that_fails_tells_the_builder_once() {
    let app = app();
    let events: Vec<String> = vec!["timer".into(), "notify".into()];
    let to = hooks::add(&app.conn(), "https://example.com/ops", "", &events).unwrap();
    ok(&app, &builder(), "create_collection", json!({"name": "jobs", "title": "任务", "note": "x", "fields": [{"name": "line", "title": "内容", "type": "text"}]}));
    file(&app, "_fn/_jobs/sweep.js", "export default function () {\n  if (!db.query('jobs', { limit: 1 }).total) { notify('开始清理'); throw new Error('没有东西可清'); }\n  return {};\n}");
    ok(&app, &builder(), "set_timer", json!({"name": "sweep", "path": "/_fn/_jobs/sweep", "every_minutes": 5, "note": "每五分钟"}));
    publish_all(&app);
    let waiting = || -> Vec<(i64, String, String)> {
        let conn = app.conn();
        let mut st = conn.prepare("SELECT hook_id, event, text FROM hook_outbox ORDER BY id").unwrap();
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    };

    run_due(&app, T0);
    assert_eq!(run_due(&app, T0 + 5 * MIN), 1);
    let said = waiting();
    assert_eq!(said.len(), 1, "one message, and not the run's own notify(), which went with the run: {said:?}");
    assert!(said[0].0 == to && said[0].1 == "timer" && said[0].2.contains("sweep") && said[0].2.contains("没有东西可清"), "which timer and why: {said:?}");
    assert_eq!(run_due(&app, T0 + 10 * MIN), 1);
    assert_eq!(waiting().len(), 1, "still failing: nothing more");

    // It works again: nothing is said. It fails again: that is a new failure.
    let id = ok(&app, &builder(), "create_record", json!({"collection": "jobs", "data": {"line": "一条"}, "note": "x"}))["id"].as_i64().unwrap();
    publish_all(&app);
    assert_eq!(run_due(&app, T0 + 15 * MIN), 1);
    assert_eq!(waiting().len(), 1);
    ok(&app, &builder(), "delete_record", json!({"id": id, "note": "x"}));
    publish_all(&app);
    assert_eq!(run_due(&app, T0 + 20 * MIN), 1);
    assert_eq!(waiting().len(), 2);

    // The settings page offers it by name, in both languages.
    let offered = hooks::section(&app)["events"].as_array().unwrap().iter().find(|e| e["key"] == "timer").cloned().unwrap();
    let name = offered["name"].as_str().unwrap();
    assert!(name.contains("定时任务") && cms_harness::i18n::tr(cms_harness::i18n::Lang::En, name) != name, "{offered}");
}

// ---- 3: a filter given nothing ----

#[tokio::test]
async fn a_filter_given_nothing_gives_nothing() {
    let app = app();
    file(&app, "me.html", "<!doctype html><html><head><title>我的</title><meta name=\"viewport\" content=\"width=device-width\"></head><body><p>[{{ member.points|number }}][{{ member.balance|money }}][{{ member.joined|date }}][{{ member.photo|thumb(640) }}][{{ none|number(2) }}]</p></body></html>");
    let as_member = |member: Value| ok(&app, &reader(), "check_page", json!({"path": "/me", "member": member}));
    let r = as_member(json!({"name": "小王"}));
    assert!(r["status"] == 200 && r["ok"] == true, "a member without the attribute: {r}");
    publish_all(&app);
    let (status, page) = status_and_text(&app, "/me").await;
    assert!(status == StatusCode::OK && page.contains("<p>[][][][][]</p>"), "{status} {page}");

    // A value is formatted as before, and one of the wrong type is still an error.
    file(&app, "me.html", "<h1>{{ member.points|number }}</h1><h2>{{ member.joined|date }}</h2>");
    let r = as_member(json!({"points": 1234567, "joined": "2026-11-27"}));
    assert!(r["headings"][0] == "h1 1,234,567" && r["headings"][1].as_str().unwrap().contains("2026"), "{r}");
    let r = as_member(json!({"points": "很多"}));
    assert!(r["status"] == 500 && r["ok"] == false, "{r}");
    // The publish check draws it for a visitor, who has neither.
    publish_all(&app);
}

// ---- 4: what run_function says ----

#[test]
fn run_function_says_what_it_looked_for() {
    let app = app();
    let r = try_fn(&app, json!({"path": "/shop/_fn/api/todos"}));
    let e = r["error"].as_str().unwrap();
    assert!(r["status"] == 404 && e.contains("shop/_fn/api/todos.js") && e.contains("shop/_fn/api.js") && !e.contains("_fn/add"), "the files tried for this address: {r}");

    let r = try_fn(&app, json!({"path": "/sys/_fn/api/import.org"}));
    let e = r["error"].as_str().unwrap();
    assert!(r["status"] == 404 && e.contains("import.org") && e.contains("文件名") && !e.contains("_fn/add"), "an address ending in .something is a file name: {r}");

    file(&app, "_fn/_jobs/sweep.js", "export default (req) => ({ body: req.body, query: req.query })");
    for (given, name) in [(json!({"body": {"n": 1}}), "body"), (json!({"query": {"n": "1"}}), "query")] {
        let mut args = json!({"path": "/_fn/_jobs/sweep", "timer": true});
        args.as_object_mut().unwrap().extend(given.as_object().unwrap().clone());
        let e = err(&app, &reader(), "run_function", args);
        assert!(e.contains(name) && e.contains("timer"), "a timer has no request: {e}");
    }
    assert_eq!(try_fn(&app, json!({"path": "/_fn/_jobs/sweep", "timer": true}))["status"], 200);
}

// ---- 5: import() ----

#[test]
fn a_function_file_imports_only_at_its_top() {
    let app = app();
    file(&app, "_fn/_lib.js", "export const half = (n) => n / 2;");
    for source in [
        "export default async (req) => (await import('./' + req.query.m + '.js')).half(2)",
        "export default async () => (await import('./_lib.js')).half(2)",
    ] {
        let e = refused(&app, "_fn/dyn.js", source);
        assert!(e.contains("_fn/dyn.js") && e.contains("import(") && e.contains("from"), "only a static import is supported: {e}");
    }
    file(&app, "_fn/dyn.js", "import { half } from './_lib.js';\nexport default () => half(2)");
    let e = err(&app, &builder(), "edit_site_file", json!({"path": "_fn/dyn.js", "find": "half(2)", "replace": "import('./_lib.js')", "note": "改"}));
    assert!(e.contains("import("), "{e}");
    // The browser loads a page's own scripts: those import as they like.
    file(&app, "app.js", "export const load = () => import('./more.js');");
}

// ---- 6: a media field names an upload that is there ----

#[tokio::test]
async fn a_media_field_names_an_upload_that_exists() {
    use base64::Engine;
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "docs", "title": "文件", "read": "public", "create": "public", "note": "x", "fields": [
        {"name": "title", "title": "标题", "type": "text"}, {"name": "file", "title": "文件", "type": "media"}, {"name": "more", "title": "附件", "type": "media", "multiple": true}]}));
    let pdf = ok(&app, &editor(), "upload_media", json!({"filename": "a.pdf", "data_base64": base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.4 hi")}))["path"].as_str().unwrap().to_string();
    let gone = "/uploads/0123456789abcdef0123456789abcdef.pdf";

    // The tools (the admin's form goes through them).
    for missing in ["/uploads/nope.pdf", gone] {
        let e = err(&app, &editor(), "create_record", json!({"collection": "docs", "data": {"file": missing}, "note": "x"}));
        assert!(e.contains(missing) && e.contains("file"), "which file is missing: {e}");
    }
    let e = err(&app, &editor(), "create_record", json!({"collection": "docs", "data": {"more": [pdf, "/uploads/nope.pdf"]}, "note": "x"}));
    assert!(e.contains("/uploads/nope.pdf"), "{e}");
    let id = ok(&app, &editor(), "create_record", json!({"collection": "docs", "data": {"file": pdf, "more": [pdf, "https://example.com/b.pdf"]}, "note": "x"}))["id"].as_i64().unwrap();
    let e = err(&app, &editor(), "update_record", json!({"id": id, "data": {"file": "/uploads/nope.pdf"}, "note": "x"}));
    assert!(e.contains("/uploads/nope.pdf"), "{e}");
    ok(&app, &editor(), "update_record", json!({"id": id, "data": {"title": "别的字段照常改"}, "note": "x"}));
    publish_all(&app);

    // A visitor's submission.
    let (status, body) = post_json(&app, "/api/v1/content/docs", None, json!({"file": "/uploads/nope.pdf"})).await;
    assert!(status == StatusCode::BAD_REQUEST && body["error"].as_str().unwrap().contains("/uploads/nope.pdf"), "{status} {body}");
    assert_eq!(post_json(&app, "/api/v1/content/docs", None, json!({"file": pdf})).await.0, StatusCode::CREATED);

    // A function.
    file(&app, "_fn/attach.js", "export default (req) => db.create('docs', { file: req.query.file })");
    let r = try_fn(&app, json!({"path": "/_fn/attach", "query": {"file": "/uploads/nope.pdf"}}));
    assert!(r["status"] == 500 && r["error"].as_str().unwrap().contains("/uploads/nope.pdf"), "{r}");
    assert_eq!(try_fn(&app, json!({"path": "/_fn/attach", "query": {"file": pdf}}))["status"], 200);
}

// ---- 7: a fragment is no page ----

#[tokio::test]
async fn a_fragment_is_a_page_nowhere() {
    let app = app();
    file(&app, "index.html", "<!doctype html><html><head><title>首页</title><meta name=\"viewport\" content=\"width=device-width\"></head><body><h1>首页</h1>{% set w = 640 %}{% include \"parts/card.html\" %}</body></html>");
    // It stands only where its includer set `w`.
    file(&app, "parts/card.html", "<p>{{ \"卡片\"|thumb(w) }}</p>");
    let check = ok(&app, &reader(), "check_end", json!({"end": ""}));
    assert!(check["ok"] == true && check["pages"] == 1, "the per-surface check leaves it to its includer, as the publish check does: {check}");
    publish_all(&app);
    let (status, page) = status_and_text(&app, "/").await;
    assert!(status == StatusCode::OK && page.contains("<p>卡片</p>"), "{status} {page}");
    assert_eq!(status_and_text(&app, "/parts/card").await.0, StatusCode::NOT_FOUND, "its own address is nobody's page");
    let r = ok(&app, &reader(), "check_page", json!({"path": "/parts/card"}));
    assert!(r["status"] == 404 && r["error"].as_str().unwrap().contains("片段"), "and the builder is told why: {r}");
    // A page nobody pulls in that fails is still a failure.
    file(&app, "broken.html", "<p>{{ \"卡片\"|thumb(w) }}</p>");
    assert_eq!(ok(&app, &reader(), "check_page", json!({"path": "/broken"}))["status"], 500);
    assert_eq!(ok(&app, &reader(), "check_end", json!({"end": ""}))["ok"], false);
}

// ---- 8: long index names ----

#[test]
fn a_long_index_name_is_cut_the_same_on_both_engines() {
    let app = app();
    let (c, f) = ("c".repeat(40), "f".repeat(40));
    ok(&app, &builder(), "create_collection", json!({"name": c, "title": "长名字", "note": "x", "fields": [{"name": f, "title": "字段", "type": "text", "unique": true}]}));
    publish_all(&app);
    let conn = app.conn();
    let names = || -> Vec<String> { conn.indexes().unwrap().into_iter().map(|(name, _)| name).filter(|n| n.starts_with("hc:")).collect() };
    let made = names();
    assert_eq!(made.len(), 2, "one over what is live and one over the drafts: {made:?}");
    assert!(made.iter().all(|n| n.len() <= 63 && n.starts_with(&format!("hc:{c}:"))), "names Postgres keeps whole: {made:?}");
    // The live query names the index it reads along (SQLite): by the name it was made under.
    let def = changes::live_def(&conn, &c).unwrap();
    let (sql, params) = cms_harness::query::live_sql(conn.engine(), &def, &cms_harness::query::parse_params(&def, &[(f.clone(), "x".into())]).unwrap().0);
    let asked = || conn.prepare(&sql).unwrap().query_map(cms_harness::db::params_from_iter(params.clone()), |r| r.get::<_, i64>(0)).unwrap().all(|r| r.is_ok());
    assert!(asked(), "{sql}");
    if conn.engine() == cms_harness::db::Engine::Sqlite {
        assert!(made.iter().any(|n| sql.contains(&format!("INDEXED BY \"{n}\""))), "{sql}");
    }

    // A database from before has the long name (cut by Postgres, whole in SQLite): its indexes are made again.
    for name in &made {
        conn.execute(&format!("DROP INDEX \"{name}\""), []).unwrap();
    }
    conn.execute(&format!("CREATE INDEX \"hc:{c}:{f}\" ON records(id)"), []).unwrap();
    changes::sync_all_indexes(&conn).unwrap();
    assert_eq!(names(), made);
    assert!(asked());
}

// ---- 9: what the assistant is told ----

struct Quiet(std::sync::Mutex<String>);

impl cms_harness::llm::Model for Quiet {
    fn send<'a>(&'a self, system: &'a str, _: &'a [cms_harness::llm::ToolDef], _: &'a [cms_harness::llm::Message]) -> cms_harness::llm::BoxFut<'a, Result<cms_harness::llm::Reply, String>> {
        use cms_harness::llm::{Block, Reply, Stop, Usage};
        *self.0.lock().unwrap() = system.to_string();
        Box::pin(async { Ok(Reply { content: vec![Block::Text("好".into())], stop: Stop::EndTurn, usage: Usage::default() }) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_is_told_the_limits_testing_ran_into() {
    let app = app();
    let model = std::sync::Arc::new(Quiet(Default::default()));
    app.set_model(model.clone());
    let user = cms_harness::web::session::AdminUser { id: 1, email: "builder@test".into(), role: "builder".into(), csrf: "c".into(), token_hash: "tok".into(), prefs: json!({}), ends: None, top: false };
    cms_harness::chat::start(app.clone(), &user, "你好".into(), vec![], None).unwrap();
    for _ in 0..500 {
        if !app.chat.get("tok").running {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let rules = model.0.lock().unwrap().clone();
    for said in ["每 30 秒", "出错时会发一条通知", "limit 最多 100", "只认 cookie"] {
        assert!(rules.contains(said), "{said}");
    }
}
