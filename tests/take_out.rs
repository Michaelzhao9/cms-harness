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

#[tokio::test]
async fn every_end_goes_out_whatever_its_door_and_the_interface_says_who_may_enter() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "t" }));
    ok(&app, &b, "set_end", json!({ "name": "office", "title": "办公室", "enter": "members", "note": "t" }));
    ok(&app, &b, "set_end", json!({ "name": "boss", "title": "老板", "enter": "member.kind == 'boss'", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "office/index.html", "content": "<h1>办公室</h1><script src=\"/office/app.js\"></script>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "office/app.js", "content": "fetch('/api/orders').then(r => r.json());", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "boss/index.html", "content": "<h1>老板</h1>", "note": "t" }));
    publish_all(&app);
    let dir = out("doors");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert!(read(&dir, "site/index.html").contains("首页"));
    assert!(read(&dir, "site/office/index.html").contains("办公室"), "a members' end goes out whole");
    assert!(read(&dir, "site/office/app.js").contains("/api/orders"));
    assert!(read(&dir, "site/boss/index.html").contains("老板"), "so does one behind a rule");
    let interface = read(&dir, "INTERFACE.md");
    for said in ["`office`", "`members`", "`boss`", "`member.kind == 'boss'`", "/account/login"] {
        assert!(interface.contains(said), "the doors are said: {said} in {interface}");
    }
    // The doors stay shut on the live site: nothing drawn for the take-out is kept for the visitors after it.
    assert_eq!(get(&app, "/office/", None).await.0.as_u16(), 303);
    assert_eq!(get(&app, "/office/app.js", None).await.0.as_u16(), 303);
    assert_eq!(get(&app, "/boss/", None).await.0.as_u16(), 303);
    // A static export is still the public site alone.
    let public = out("doors-export");
    cms_harness::export::export(&app, &app.site(), &public).await.unwrap();
    assert!(public.join("index.html").exists() && !public.join("office/index.html").exists() && !public.join("office/app.js").exists());
    for d in [dir, public] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn members_uploads_go_out_beside_the_site_with_whose_they_are() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "t" }));
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "帖子", "fields": [{ "name": "pic", "title": "图", "type": "media" }], "note": "t" }));
    publish_all(&app);
    let made = ok(&app, &b, "create_member", json!({ "email": "a@example.com", "password": "pass-123456", "name": "甲", "note": "t" }));
    let sys = app.site();
    let (mine, open) = (format!("{}.png", "ab".repeat(16)), format!("{}.png", "cd".repeat(16)));
    std::fs::create_dir_all(sys.uploads().join("m")).unwrap();
    std::fs::write(sys.uploads().join("m").join(&mine), b"member's png").unwrap();
    std::fs::write(sys.uploads().join(&open), b"public png").unwrap();
    sys.conn().execute_batch(&format!("INSERT INTO member_files(name, member_id, bytes) VALUES ('{mine}', {}, 12)", made["id"])).unwrap();
    ok(&app, &b, "create_record", json!({ "collection": "posts", "data": { "pic": format!("/uploads/m/{mine}") }, "note": "t" }));
    publish_all(&app);
    let dir = out("member-files");
    cms_harness::export::take_out(&app, &sys, &dir).await.unwrap();
    assert_eq!(std::fs::read(dir.join("site/uploads").join(&open)).unwrap(), b"public png");
    assert_eq!(std::fs::read(dir.join("data/member-files").join(&mine)).unwrap(), b"member's png", "a member's file goes with the records that name it");
    assert!(!dir.join("site/uploads/m").exists(), "not where a static host would hand it to anyone");
    let list: Value = serde_json::from_str(&read(&dir, "data/member-files.json")).unwrap();
    let f = list["files"].as_array().unwrap().iter().find(|f| f["name"] == mine.as_str()).unwrap_or_else(|| panic!("{list}"));
    assert_eq!((f["owner"].clone(), f["address"].as_str()), (made["id"].clone(), Some(format!("/uploads/m/{mine}").as_str())));
    let interface = read(&dir, "INTERFACE.md");
    assert!(interface.contains("/uploads/m/") && interface.contains("data/member-files"), "{interface}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn records_keep_whose_they_are_their_address_their_version_and_their_old_addresses() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "t" }));
    ok(&app, &b, "create_collection", json!({ "name": "orders", "title": "订单", "fields": [{ "name": "item", "title": "货", "type": "text" }], "note": "t" }));
    publish_all(&app);
    ok(&app, &b, "create_record", json!({ "collection": "orders", "data": { "item": "鼓" }, "note": "t" }));
    publish_all(&app);
    let made = ok(&app, &b, "create_member", json!({ "email": "a@example.com", "password": "pass-123456", "name": "甲", "note": "t" }));
    let sys = app.site();
    let (id, version): (i64, i64) = sys.conn().query_row("SELECT id, version FROM records WHERE collection = 'orders'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    sys.conn()
        .execute_batch(&format!(
            "UPDATE records SET owner = {}, slug = 'drum', submitted_at = '2026-01-02 03:04:05' WHERE id = {id};
             INSERT INTO url_history(collection, slug, record_id) VALUES ('orders', 'old-drum', {id});",
            made["id"]
        ))
        .unwrap();
    let dir = out("records");
    cms_harness::export::take_out(&app, &sys, &dir).await.unwrap();
    let orders: Value = serde_json::from_str(&read(&dir, "data/collections/orders.json")).unwrap();
    let r = &orders["records"][0];
    assert_eq!(r["item"], "鼓");
    assert_eq!(r["id"], id);
    assert_eq!(r["_owner"], made["id"]);
    assert_eq!(r["_slug"], "drum");
    assert_eq!(r["_version"], version);
    assert_eq!(r["_submitted_at"], "2026-01-02T03:04:05Z");
    assert!(r["_updated_at"].is_string());
    assert!(r["_old_slugs"].as_array().unwrap().contains(&json!("old-drum")), "{r}");
    for key in ["id", "_owner", "_slug", "_version", "_submitted_at", "_updated_at", "_old_slugs", "_i18n"] {
        assert!(orders["about"][key].is_string(), "the file says what {key} is: {orders}");
    }
    let people: Value = serde_json::from_str(&read(&dir, "data/people.json")).unwrap();
    assert!(people["about"]["password_hash"].as_str().is_some_and(|s| s.contains("Argon2id")), "the file says its hash scheme: {people}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_interface_is_what_is_live_not_what_is_drafted() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<script src=\"/app.js\"></script>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "app.js", "content": "fetch('/api/live-one').then(r => r.json());", "note": "t" }));
    publish_all(&app);
    ok(&app, &b, "write_site_file", json!({ "path": "app.js", "content": "fetch('/api/drafted-one').then(r => r.json());", "note": "t" }));
    let dir = out("live-calls");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let interface = read(&dir, "INTERFACE.md");
    assert!(interface.contains("/api/live-one") && !interface.contains("/api/drafted-one"), "{interface}");
    assert!(read(&dir, "site/app.js").contains("/api/live-one"));
    assert!(read(&dir, "README.md").contains("1 个改动还没发布"), "what was left behind is said");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn taken_out_the_front_end_names_the_server_it_was_written_for() {
    let app = app();
    let b = builder();
    let script = "const HOST = \"https://api.teamnotes.example\";\nexport const status = () => fetch(HOST + \"/v1/status\").then(r => r.json());\n";
    let page = "<!doctype html><html><body><script>window.CONFIG = { api: \"https://api.teamnotes.example/v1\" };</script><script type=\"module\" src=\"/app.js\"></script></body></html>";
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": page, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "app.js", "content": script, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "config.json", "content": r#"{"apiUrl": "https://api.teamnotes.example"}"#, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/server.json", "content": r#"{"hosts": ["https://api.teamnotes.example"]}"#, "note": "t" }));
    publish_all(&app);
    assert!(get_text(&app, "/app.js").await.contains("const HOST = \"\";"), "live, this system answers in that server's place");
    let dir = out("hosts");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert_eq!(read(&dir, "site/app.js"), script, "taken out, it names its own server again");
    assert!(read(&dir, "site/index.html").contains("api: \"https://api.teamnotes.example/v1\""));
    assert_eq!(read(&dir, "site/config.json"), r#"{"apiUrl": "https://api.teamnotes.example"}"#);
    let readme = read(&dir, "README.md");
    assert!(readme.contains("https://api.teamnotes.example"), "{readme}");
    assert!(get_text(&app, "/app.js").await.contains("const HOST = \"\";"), "and live it still answers in its place");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_shape_of_the_system_goes_out_readable_and_its_secrets_stay() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "t" }));
    ok(&app, &b, "set_end", json!({ "name": "office", "title": "办公室", "enter": "members", "note": "t" }));
    ok(&app, &b, "create_collection", json!({ "name": "orders", "title": "订单", "fields": [{ "name": "item", "title": "货", "type": "text" }], "note": "t" }));
    ok(&app, &b, "set_view", json!({ "name": "order_log", "title": "订单记录", "collection": "orders", "columns": ["item"], "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "office/index.html", "content": "<h1>办公室</h1>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/_jobs/tick.js", "content": "export default () => ({ ticked: 'tick-code' })", "note": "t" }));
    ok(&app, &b, "set_timer", json!({ "name": "tick", "path": "/_fn/_jobs/tick", "every_minutes": 10, "note": "t" }));
    let routes = r#"[{"method":"GET","path":"/api/products","fn":"products"}]"#;
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": routes, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/interface.md", "content": "- GET /api/products：全部产品\n", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/products.js", "content": "export default () => ({ items: sql('SELECT * FROM products') })", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-p.sql", "content": "CREATE TABLE products(id INTEGER PRIMARY KEY, name TEXT);", "note": "t" }));
    let forms = r#"[{"table": "products", "title": "产品", "fields": [{"column": "name", "label": "名称", "kind": "text"}]}]"#;
    ok(&app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": forms, "note": "t" }));
    publish_all(&app);
    let sys = app.site();
    cms_harness::hooks::add(&sys.conn(), "https://hooks.example.com/x/HOOKPATH", "hook-signing-word", &["submit".to_string()]).unwrap();
    let pay = cms_harness::services::Form { name: "pay".into(), base: "https://pay.example.com".into(), auth: "bearer".into(), secret: "sk-test-0123456789".into(), ..Default::default() };
    cms_harness::services::save(&sys.conn(), &app.data_dir, &pay).unwrap();
    sys.conn().execute_batch("INSERT INTO fn_secrets(name, sealed) VALUES ('token', 'SEALED-VALUE')").unwrap();

    let dir = out("shape");
    cms_harness::export::take_out(&app, &sys, &dir).await.unwrap();
    let system: Value = serde_json::from_str(&read(&dir, "system.json")).unwrap();
    let office = system["ends"].as_array().unwrap().iter().find(|e| e["name"] == "office").unwrap_or_else(|| panic!("{system}"));
    assert_eq!(office["enter"], "members");
    assert_eq!(system["member_login"], true);
    assert_eq!(system["timers"][0]["name"], "tick");
    assert_eq!(system["timers"][0]["path"], "/_fn/_jobs/tick");
    assert_eq!((system["hooks"][0]["host"].as_str(), system["hooks"][0]["events"].clone()), (Some("hooks.example.com"), json!(["submit"])));
    assert_eq!((system["services"][0]["name"].as_str(), system["services"][0]["base"].as_str()), (Some("pay"), Some("https://pay.example.com")));
    assert_eq!(system["secrets"], json!(["token"]));
    let views: Value = serde_json::from_str(&read(&dir, "data/views.json")).unwrap();
    assert_eq!(views["order_log"]["collection"], "orders");
    assert_eq!(read(&dir, "back-end/routes.json"), routes);
    assert_eq!(read(&dir, "back-end/forms.json"), forms);
    assert!(read(&dir, "back-end/migrations/001-p.sql").contains("CREATE TABLE products"));

    let all = walk(&dir);
    let text: String = all.iter().filter(|p| !p.ends_with(".db")).map(|p| std::fs::read_to_string(p).unwrap_or_default()).collect();
    for kept in ["HOOKPATH", "hook-signing-word", "sk-test-0123456789", "SEALED-VALUE", "tick-code", "sql('SELECT"] {
        assert!(!text.contains(kept), "{kept} stays behind");
    }
    assert!(all.iter().all(|p| !p.contains("_server") && !p.contains("_fn")), "{all:?}");
    // Every file outside the front end is explained by the README, by its name.
    let readme = read(&dir, "README.md");
    for p in &all {
        let rel = p.strip_prefix(&*dir.to_string_lossy()).unwrap().trim_start_matches('/');
        let named = match rel.split('/').collect::<Vec<_>>().as_slice() {
            ["site", ..] => "site/".to_string(),
            ["data", "collections", ..] => "data/collections/".into(),
            ["back-end", "migrations", ..] => "back-end/migrations/".into(),
            _ => rel.to_string(),
        };
        assert!(readme.contains(&format!("`{named}`")), "README names {named}: {readme}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_take_out_that_fails_half_way_leaves_nothing_that_looks_done() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "keep.png", "content": "cG5n", "note": "t" }));
    ok(&app, &b, "set_site_settings", json!({ "held_back": ["keep.png"], "note": "t" }));
    publish_all(&app);
    app.site().conn().execute_batch("UPDATE site_files SET published = '\"%%% not base64\"' WHERE path = 'keep.png'").unwrap();
    let parent = out("half-way");
    std::fs::create_dir_all(&parent).unwrap();
    let dir = parent.join("taken");
    assert!(cms_harness::export::take_out(&app, &app.site(), &dir).await.is_err());
    assert!(walk(&parent).is_empty() && std::fs::read_dir(&parent).unwrap().next().is_none(), "nothing is left: {:?}", walk(&parent));
    let _ = std::fs::remove_dir_all(parent);
}

#[tokio::test]
async fn a_static_export_leaves_out_what_is_held_back_from_visitors_and_a_take_out_keeps_it() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_member_login", json!({ "enabled": true, "note": "t" }));
    ok(&app, &b, "set_end", json!({ "name": "club", "title": "俱乐部", "enter": "members", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "config.json", "content": "{\"db_password\": \"x\"}", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "club/notes.json", "content": "{\"members_only\": 1}", "note": "t" }));
    ok(&app, &b, "set_site_settings", json!({ "held_back": ["config.json", "club/notes.json"], "note": "t" }));
    publish_all(&app);
    assert_eq!(get(&app, "/config.json", None).await.0.as_u16(), 404);
    let public = out("held-export");
    cms_harness::export::export(&app, &app.site(), &public).await.unwrap();
    assert!(public.join("index.html").exists());
    assert!(!public.join("config.json").exists(), "what visitors never get is not put where they would: {:?}", walk(&public));
    assert!(!public.join("club").exists(), "nor what is behind a door: {:?}", walk(&public));
    let dir = out("held-take-out");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert_eq!(read(&dir, "site/config.json"), "{\"db_password\": \"x\"}", "a take-out hands back every file that came in");
    assert_eq!(read(&dir, "site/club/notes.json"), "{\"members_only\": 1}");
    for d in [public, dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test]
async fn a_system_whose_tables_are_on_a_server_goes_out_without_them_and_says_where_they_are() {
    // Nothing listens there: the take-out must not need it.
    std::env::set_var("HC_SYSTEM_DB_FARAWAY", "postgres://far-user:far-secret@127.0.0.1:1/far-db");
    let app = app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let b = builder();
    let on = |mut a: Value| {
        a["system"] = json!("faraway");
        a["note"] = json!("t");
        a
    };
    ok(&app, &b, "create_system", json!({ "name": "faraway", "title": "远处", "note": "t" }));
    ok(&app, &b, "set_end", on(json!({ "name": "far", "title": "远处" })));
    ok(&app, &b, "create_collection", on(json!({ "name": "notes", "title": "笔记", "fields": [{ "name": "text", "title": "内容", "type": "text" }] })));
    ok(&app, &b, "write_site_file", on(json!({ "path": "far/index.html", "content": "<h1>远处</h1>" })));
    ok(&app, &b, "publish", on(json!({})));
    ok(&app, &b, "create_record", on(json!({ "collection": "notes", "data": { "text": "在这里" } })));
    ok(&app, &b, "publish", on(json!({})));
    let dir = out("far");
    let t = cms_harness::export::take_out(&app, &app.system("faraway").unwrap(), &dir).await.unwrap();
    assert_eq!((t.tables, t.collections), (0, 1));
    assert!(!dir.join("data/app.db").exists());
    assert!(read(&dir, "data/collections/notes.json").contains("在这里"), "the rest goes out all the same");
    assert!(read(&dir, "site/far/index.html").contains("远处"));
    let readme = read(&dir, "README.md");
    assert!(readme.contains("HC_SYSTEM_DB_FARAWAY") && readme.contains("Postgres") && !readme.contains("`data/app.db`："), "it says where the tables are: {readme}");
    let all: String = walk(&dir).iter().map(|p| std::fs::read_to_string(p).unwrap_or_default()).collect();
    for secret in ["far-secret", "far-user", "far-db", "127.0.0.1:1"] {
        assert!(!all.contains(secret), "the address holds a password: {secret}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_take_out_makes_the_folders_it_goes_into() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1>", "note": "t" }));
    publish_all(&app);
    let parent = out("parents");
    let dir = parent.join("2026").join("shop");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert!(read(&dir, "site/index.html").contains("首页"));
    let _ = std::fs::remove_dir_all(parent);
}

#[cfg(unix)]
#[tokio::test]
async fn a_take_out_is_its_owner_s_alone() {
    use std::os::unix::fs::PermissionsExt;
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1>", "note": "t" }));
    publish_all(&app);
    let dir = out("private");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "password hashes are in it: nobody else on the machine opens it ({mode:o})");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_tags_people_can_carry_are_the_live_ones() {
    let app = app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let b = builder();
    let on = |mut a: Value| {
        a["system"] = json!("crew");
        a["note"] = json!("t");
        a
    };
    ok(&app, &b, "create_system", json!({ "name": "crew", "title": "班组", "note": "t" }));
    ok(&app, &b, "set_end", on(json!({ "name": "yard", "title": "场院" })));
    ok(&app, &b, "publish", on(json!({})));
    // One list of people never set on its own: its tags are what the 端 carry, live and drafted apart.
    app.system("crew").unwrap().conn().execute_batch("DELETE FROM site_settings WHERE key = 'people'; UPDATE options SET published = json_set(published, '$[0].tags', json('[\"装卸\"]')), draft = json_set(published, '$[0].tags', json('[\"装卸\", \"还没发布\"]')) WHERE key = 'ends';").unwrap();
    let dir = out("tags");
    cms_harness::export::take_out(&app, &app.system("crew").unwrap(), &dir).await.unwrap();
    let people: Value = serde_json::from_str(&read(&dir, "data/people.json")).unwrap();
    assert_eq!(people["tags"], json!(["装卸"]), "{people}");
    let _ = std::fs::remove_dir_all(dir);
}

fn out(what: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("hc-take-out-{what}-{:016x}", rand::random::<u64>()))
}

fn read(dir: &std::path::Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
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
