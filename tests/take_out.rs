//! A system taken out of the harness: its front end, its data, its people and what its front end asks of a back
//! end, the addresses only the harness answered marked, and nothing of the harness.
mod common;
use common::*;
use serde_json::{json, Value};

#[tokio::test]
async fn a_system_on_the_new_path_carries_its_front_end_its_data_and_its_interface_and_nothing_else() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<!doctype html><html><body><h1>店</h1><script type=\"module\" src=\"/app.js\"></script></body></html>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "app.js", "content": "fetch('/api/products').then(r => r.json());", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-p.sql", "content": "CREATE TABLE products(id INTEGER PRIMARY KEY, name TEXT);", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/products.js", "content": "export default () => { sql.run(\"INSERT INTO products(name) VALUES ('鼓')\"); return { items: sql('SELECT * FROM products') }; }", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/stats.js", "content": "export default () => ({ n: 1 })", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": r#"[{"method":"GET","path":"/api/products","fn":"products"},{"method":"GET","path":"/api/stats","fn":"stats"}]"#, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/interface.md", "content": "# 接口\n- GET /api/products：全部产品\n- GET /api/stats：统计\n", "note": "t" }));
    publish_all(&app);
    let (status, _, _) = get(&app, "/api/products", None).await;
    assert_eq!(status.as_u16(), 200);
    let dir = std::env::temp_dir().join(format!("hc-take-out-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let t = cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let interface = std::fs::read_to_string(dir.join("INTERFACE.md")).unwrap();
    assert_eq!((t.tables, t.calls, t.harness, t.people), (1, 2, 0, 0), "{interface}");
    let index = std::fs::read_to_string(dir.join("site/index.html")).unwrap();
    assert!(index.contains("店") && !index.contains("/_hc/"), "the page as served, without the shield's trap link: {index}");
    assert!(interface.contains("### `GET /api/products`") && interface.contains("交给函数 `products`"), "what the page calls, with what answered it: {interface}");
    assert!(interface.contains("`GET /api/stats`：函数 `stats`"), "a route no page calls is listed too: {interface}");
    assert!(interface.contains("全部产品"), "what was written about the interface goes along");
    let data = rusqlite_count(&dir.join("data/app.db"));
    assert_eq!(data, 1, "the rows its back end wrote go with it");
    let tables = cms_harness::db::Connection::open(dir.join("data/app.db")).unwrap().tables().unwrap();
    assert_eq!(tables, ["products"], "its own tables and nothing of the harness's bookkeeping");
    // Nothing of the harness: no back-end code, no ledger, no keys.
    let all: Vec<String> = walk(&dir);
    assert!(all.iter().all(|p| !p.contains("_server") && !p.contains("ledger") && !p.contains("secret") && !p.ends_with("harness.db")), "{all:?}");
    assert!(!interface.contains("sql.run"), "no function code");
    // A folder that is not empty is refused.
    assert!(cms_harness::export::take_out(&app, &app.site(), &dir).await.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_system_on_the_old_path_carries_its_collections_its_people_and_the_harness_services_it_used() {
    let app = app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let b = builder();
    let on = |args: Value| {
        let mut a = args;
        a["system"] = json!("staff");
        a["note"] = json!("t");
        a
    };
    ok(&app, &b, "create_system", json!({ "name": "staff", "title": "员工", "note": "t" }));
    ok(&app, &b, "set_member_login", on(json!({ "enabled": true })));
    ok(&app, &b, "set_people", on(json!({ "tags": ["销售", "仓库"] })));
    ok(&app, &b, "set_end", on(json!({ "name": "office", "title": "办公室" })));
    ok(&app, &b, "create_collection", on(json!({ "name": "orders", "title": "订单", "fields": [{ "name": "item", "title": "货", "type": "text" }] })));
    ok(&app, &b, "publish", on(json!({})));
    for item in ["鼓", "镲"] {
        ok(&app, &b, "create_record", on(json!({ "collection": "orders", "data": { "item": item } })));
    }
    ok(&app, &b, "write_site_file", on(json!({ "path": "office/index.html", "content": "<!doctype html><html><body><h1>办公室</h1><form action=\"/orders/new\" method=\"post\"><input name=\"item\"></form><script type=\"module\" src=\"/office/app.js\"></script></body></html>" })));
    ok(&app, &b, "write_site_file", on(json!({ "path": "office/app.js", "content": "fetch('/api/v1/members/login', { method: 'POST', body: JSON.stringify({ email, password }) });\nfetch('/api/v1/content/orders').then(r => r.json());\nfetch(`./_fn/stock/${id}`).then(r => r.json());\nfetch('/api/report').then(r => r.json());" })));
    ok(&app, &b, "write_site_file", on(json!({ "path": "office/_fn/stock.js", "content": "export default () => ({ left: 3 })" })));
    ok(&app, &b, "publish", on(json!({})));
    let made = ok(&app, &b, "create_member", on(json!({ "email": "laowang", "password": "pass-123456", "name": "老王" })));
    ok(&app, &b, "set_member_tags", on(json!({ "id": made["id"], "tags": ["仓库"] })));

    let dir = std::env::temp_dir().join(format!("hc-take-out-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let t = cms_harness::export::take_out(&app, &app.system("staff").unwrap(), &dir).await.unwrap();
    assert_eq!((t.collections, t.people, t.calls, t.harness), (1, 1, 1, 4));

    // Its people, able to sign in where they go.
    let people: Value = serde_json::from_slice(&std::fs::read(dir.join("data/people.json")).unwrap()).unwrap();
    assert_eq!(people["tags"], json!(["销售", "仓库"]));
    let p = &people["people"][0];
    assert_eq!((p["account"].as_str(), p["name"].as_str(), p["status"].as_str()), (Some("laowang"), Some("老王"), Some("active")));
    assert_eq!(p["tags"], json!(["仓库"]));
    assert!(p["created"].is_string());
    let hash = p["password_hash"].as_str().unwrap();
    assert!(hash.starts_with("$argon2id$v=19$") && cms_harness::auth::verify_password(hash, "pass-123456"), "{hash}");

    // Its collections, every live record.
    let orders: Value = serde_json::from_slice(&std::fs::read(dir.join("data/collections/orders.json")).unwrap()).unwrap();
    assert_eq!(orders["definition"]["fields"][0]["name"], "item");
    let items: Vec<&str> = orders["records"].as_array().unwrap().iter().filter_map(|r| r["item"].as_str()).collect();
    assert_eq!(items, ["鼓", "镲"]);
    assert!(orders["records"][0]["id"].is_i64());

    // Every harness address its pages call, marked; its own address apart.
    let interface = std::fs::read_to_string(dir.join("INTERFACE.md")).unwrap();
    for at in ["/api/v1/members/login`", "/api/v1/content/orders`", "/office/_fn/stock`", "POST /orders/new`"] {
        assert!(interface.lines().any(|l| l.starts_with("### `") && l.contains(at) && l.ends_with("harness 服务，需要替换")), "{at}: {interface}");
    }
    assert!(interface.contains("data/collections/orders.json") && interface.contains("data/people.json"), "it says where the data went: {interface}");
    assert!(interface.contains("### `GET /api/report`\n") && interface.contains("原来就没有东西接它"), "{interface}");
    let readme = std::fs::read_to_string(dir.join("README.md")).unwrap();
    assert!(readme.contains("Argon2id") && readme.contains("data/people.json"), "{readme}");
    // Nothing of the harness's own ledger.
    let all = walk(&dir).join("\n");
    assert!(!all.contains("ledger") && !all.contains("harness.db"), "{all}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn rusqlite_count(path: &std::path::Path) -> i64 {
    let c = cms_harness::db::Connection::open(path).unwrap();
    c.query_row("SELECT count(*) FROM products", [], |r| r.get(0)).unwrap()
}

fn walk(dir: &std::path::Path) -> Vec<String> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() { out.extend(walk(&p)); } else { out.push(p.to_string_lossy().into_owned()); }
    }
    out
}
