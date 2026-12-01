//! A system taken out of the harness: its front end, its own data and what its front end asks of a back end, and
//! nothing of the harness.
mod common;
use common::*;
use serde_json::json;

#[tokio::test]
async fn a_system_taken_out_carries_its_front_end_its_data_and_its_interface_and_nothing_else() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<!doctype html><html><body><h1>店</h1><script type=\"module\" src=\"/app.js\"></script></body></html>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "app.js", "content": "fetch('/api/products').then(r => r.json());", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-p.sql", "content": "CREATE TABLE products(id INTEGER PRIMARY KEY, name TEXT);", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/products.js", "content": "export default () => { sql.run(\"INSERT INTO products(name) VALUES ('鼓')\"); return { items: sql('SELECT * FROM products') }; }", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": r#"[{"method":"GET","path":"/api/products","fn":"products"}]"#, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/interface.md", "content": "# 接口\n- GET /api/products：全部产品\n", "note": "t" }));
    publish_all(&app);
    let (status, _, _) = get(&app, "/api/products", None).await;
    assert_eq!(status.as_u16(), 200);
    let dir = std::env::temp_dir().join(format!("hc-take-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let t = cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert_eq!((t.tables, t.routes), (1, 1));
    assert!(std::fs::read_to_string(dir.join("site/index.html")).unwrap().contains("店"));
    assert!(std::fs::read_to_string(dir.join("INTERFACE.md")).unwrap().contains("/api/products"));
    let data = rusqlite_count(&dir.join("data/app.db"));
    assert_eq!(data, 1, "the rows its back end wrote go with it");
    // Nothing of the harness: no back-end code, no ledger, no keys.
    let all: Vec<String> = walk(&dir);
    assert!(all.iter().all(|p| !p.contains("_server") && !p.contains("ledger") && !p.contains("secret") && !p.ends_with("harness.db")), "{all:?}");
    // A folder that is not empty is refused.
    assert!(cms_harness::export::take_out(&app, &app.site(), &dir).await.is_err());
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
