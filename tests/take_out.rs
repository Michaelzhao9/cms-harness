//! A system taken out of the harness: its front end, its data, its people and what its front end asks of a back
//! end, the addresses only the harness answered marked, and nothing of the harness.
mod common;
use common::*;
use serde_json::{json, Value};

/// The bytes a thread has allocated and not freed while it counts (`counting`), and the most there were at once.
/// Each thread its own: another test, or a thread the harness runs in the background, is not counted. SQLite's own
/// memory is not either: it asks the system, not Rust.
struct Counting;

thread_local! {
    static ON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static NOW: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    static TOP: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

fn counted(bytes: isize) {
    if ON.try_with(std::cell::Cell::get).unwrap_or(false) {
        let now = NOW.with(|n| {
            n.set(n.get() + bytes);
            n.get()
        });
        TOP.with(|t| t.set(t.get().max(now)));
    }
}

unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { std::alloc::System.alloc(layout) };
        if !p.is_null() {
            counted(layout.size() as isize);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { std::alloc::System.alloc_zeroed(layout) };
        if !p.is_null() {
            counted(layout.size() as isize);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(p, layout) };
        counted(-(layout.size() as isize));
    }
    unsafe fn realloc(&self, p: *mut u8, layout: std::alloc::Layout, size: usize) -> *mut u8 {
        let q = unsafe { std::alloc::System.realloc(p, layout, size) };
        if !q.is_null() {
            counted(size as isize - layout.size() as isize);
        }
        q
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// The most bytes `f` held at once on this thread (a test's own runtime runs it there), past what it held when it
/// began.
async fn counting<T>(f: impl std::future::Future<Output = T>) -> (T, isize) {
    NOW.with(|n| n.set(0));
    TOP.with(|t| t.set(0));
    ON.with(|o| o.set(true));
    let out = f.await;
    ON.with(|o| o.set(false));
    (out, TOP.with(std::cell::Cell::get))
}

/// A take-out holds a record at a time, never a collection's records at once nor every collection's: two collections
/// of 1,200 records of 16 KB each (about 38 MB of text), each record with an old address, go out in far less, from
/// data.db and from a system's own database alike. Each record is in its file and in the database beside it, with
/// its own old address: a third collection of 5,000 small ones too, more than a piece of them (4,096).
#[tokio::test]
async fn a_take_out_holds_a_record_at_a_time_never_a_collection() {
    for own in [false, true] {
        a_take_out_holds_a_record_at_a_time_never_a_collection_made(own).await;
    }
}

async fn a_take_out_holds_a_record_at_a_time_never_a_collection_made(own: bool) {
    const MOST: isize = 16 << 20;
    const EACH: i64 = 1200;
    const TAGS: i64 = 5000;
    let (env, app) = on_disk();
    as_before(&app, "site");
    let b = builder();
    for name in ["notes", "logs", "tags"] {
        ok(&app, &b, "create_collection", json!({ "name": name, "title": name, "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "t" }));
    }
    publish_all(&app);
    let sys = app.system("site").unwrap();
    for (name, each, size) in [("notes", EACH, 16000), ("logs", EACH, 16000), ("tags", TAGS, 1)] {
        sys.conn()
            .execute_batch(&format!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {each})
                 INSERT INTO records(collection, published, slug) SELECT '{name}', json_object('title', printf('%.{size}c', 'x') || i), '{name}-' || i FROM n;
                 INSERT INTO url_history(collection, slug, record_id) SELECT collection, 'old-' || slug, id FROM records WHERE collection = '{name}';"
            ))
            .unwrap();
    }
    if own {
        cms_harness::owncoll::moved::move_in(&sys).unwrap();
    }
    assert_eq!(cms_harness::owncoll::moved::is_moved(&sys.read()).unwrap(), own);
    let dir = out("many-records");
    let (taken, most) = counting(cms_harness::export::take_out(&app, &sys, &dir)).await;
    taken.unwrap();
    eprintln!("own {own}: the take-out held {} KB at once", most >> 10);
    let file = if own { "data/app.db" } else { "data/collections.db" };
    let db = cms_harness::db::Connection::open(dir.join(file)).unwrap();
    for name in ["notes", "logs"] {
        let listed: Value = serde_json::from_str(&read(&dir, &format!("data/collections/{name}.json"))).unwrap();
        let records = listed["records"].as_array().unwrap();
        assert_eq!(records.len() as i64, EACH, "{name}");
        assert_eq!(records[0]["_old_slugs"], json!([format!("old-{name}-1")]), "{name}");
        assert_eq!(records[0]["title"].as_str().map(str::len), Some(16001));
        let rows: i64 = db.query_row(&format!("SELECT count(*) FROM {name}"), [], |r| r.get(0)).unwrap();
        let old: i64 = db.query_row("SELECT count(*) FROM _old_slugs WHERE collection = ?1", [name], |r| r.get(0)).unwrap();
        assert_eq!((rows, old), (EACH, EACH), "{name}");
    }
    // Past a piece: each record once, each with its own old address, in the file and in the database.
    let listed: Value = serde_json::from_str(&read(&dir, "data/collections/tags.json")).unwrap();
    let records = listed["records"].as_array().unwrap();
    let ids: std::collections::BTreeSet<i64> = records.iter().filter_map(|r| r["id"].as_i64()).collect();
    assert_eq!((records.len() as i64, ids.len() as i64), (TAGS, TAGS));
    assert!(records.iter().all(|r| r["_old_slugs"] == json!([format!("old-{}", r["_slug"].as_str().unwrap())])));
    let one = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(one("SELECT count(DISTINCT id) FROM tags"), TAGS);
    assert_eq!(one("SELECT count(*) FROM _old_slugs o JOIN tags t ON t.id = o.id WHERE o.collection = 'tags' AND o.slug = 'old-' || t._slug"), TAGS);
    assert!(!dir.join(".rows.db").exists(), "the file of rows is gone");
    assert!(most < MOST, "the take-out held {} MB at once", most >> 20);
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(env);
}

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
    let dir = common::scratch::root().join(format!("hc-take-out-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let t = cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let interface = std::fs::read_to_string(dir.join("INTERFACE.md")).unwrap();
    assert_eq!((t.tables, t.calls, t.harness, t.people), (1, 2, 0, 0), "{interface}");
    let index = std::fs::read_to_string(dir.join("site/index.html")).unwrap();
    assert!(index.contains("店") && !index.contains("/_hc/"), "the page as served, without the shield's trap link: {index}");
    assert!(interface.contains("### `GET /api/products`") && interface.contains("交给函数 `products`"), "what the page calls, with what answered it: {interface}");
    assert!(interface.contains("`GET /api/stats`：交给函数 `stats`（代码在 `back-end/_server/_fn/stats.js`）"), "a route no page calls is listed too: {interface}");
    assert!(interface.contains("全部产品"), "what was written about the interface goes along");
    let data = rusqlite_count(&dir.join("data/app.db"));
    assert_eq!(data, 1, "the rows its back end wrote go with it");
    let tables = cms_harness::db::Connection::open(dir.join("data/app.db")).unwrap().tables().unwrap();
    assert_eq!(tables, ["products"], "its own tables and nothing of the harness's bookkeeping");
    // Its functions' code goes with it, as it is (the owner, 2026-12-03: "带走没问题"); nothing of the harness: no
    // ledger, no keys.
    assert!(read(&dir, "back-end/_server/_fn/products.js").contains("sql.run(\"INSERT INTO products(name) VALUES ('鼓')\")"));
    assert!(read(&dir, "back-end/_server/_fn/stats.js").contains("n: 1"));
    let all: Vec<String> = walk(&dir);
    assert!(all.iter().all(|p| (!p.contains("_server") || p.contains("/back-end/_server/")) && !p.contains("ledger") && !p.contains("secret") && !p.ends_with("harness.db")), "{all:?}");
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

    let dir = common::scratch::root().join(format!("hc-take-out-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let t = cms_harness::export::take_out(&app, &app.system("staff").unwrap(), &dir).await.unwrap();
    // A 端's function answers at its own address: the system's own back end, its code taken out.
    assert_eq!((t.collections, t.people, t.calls, t.harness), (1, 1, 2, 3));
    assert_eq!(read(&dir, "back-end/office/_fn/stock.js"), "export default () => ({ left: 3 })");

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
    for at in ["/api/v1/members/login`", "/api/v1/content/orders`", "POST /orders/new`"] {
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
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &b, "set_routine", json!({ "name": "summary", "instruction": "汇总订单", "every_minutes": 1440, "at": "08:00", "publish": "direct", "approval": "做完直接发布就行", "note": "t" }));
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
    assert_eq!(system["routines"][0]["instruction"], "汇总订单", "{system}");
    assert!(!system.to_string().contains("builder@test"), "no admin's account goes out, not even as whom a routine works for");
    assert!(!system.to_string().contains("做完直接发布"), "nor an admin's own words a routine publishes on: {system}");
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
    assert_eq!(read(&dir, "back-end/_server/routes.json"), routes);
    assert_eq!(read(&dir, "back-end/_server/forms.json"), forms);
    assert!(read(&dir, "back-end/_server/migrations/001-p.sql").contains("CREATE TABLE products"));

    let all = walk(&dir);
    let text: String = all.iter().filter(|p| !p.ends_with(".db")).map(|p| std::fs::read_to_string(p).unwrap_or_default()).collect();
    for kept in ["HOOKPATH", "hook-signing-word", "sk-test-0123456789", "SEALED-VALUE"] {
        assert!(!text.contains(kept), "{kept} stays behind");
    }
    // The functions go, as they are: what a timer and a route name is there.
    assert!(read(&dir, "back-end/_server/_fn/products.js").contains("sql('SELECT"));
    assert!(read(&dir, "back-end/_fn/_jobs/tick.js").contains("tick-code"));
    // Every file outside the front end is explained by the README, by its name.
    let readme = read(&dir, "README.md");
    for p in &all {
        let rel = p.strip_prefix(&*dir.to_string_lossy()).unwrap().trim_start_matches('/');
        let named = match rel.split('/').collect::<Vec<_>>().as_slice() {
            ["site", ..] => "site/".to_string(),
            ["data", "collections", ..] => "data/collections/".into(),
            ["back-end", "_server", "migrations", ..] => "back-end/_server/migrations/".into(),
            ["templates", ..] => "templates/".into(),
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
    assert_eq!(read(&dir, "held-back/config.json"), "{\"db_password\": \"x\"}", "a take-out hands back every file that came in");
    assert_eq!(read(&dir, "held-back/club/notes.json"), "{\"members_only\": 1}");
    assert!(!dir.join("site/config.json").exists() && !dir.join("site/club/notes.json").exists(), "never where putting the site on a host would publish them");
    assert!(read(&dir, "README.md").contains("`held-back/config.json`"));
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
    for p in walk(&dir.join("data")).iter().chain(&[dir.join("data").to_string_lossy().into_owned()]) {
        let mode = std::fs::metadata(p).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{p} ({mode:o}): moved out of the folder, it is still the owner's alone");
    }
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

#[tokio::test]
async fn the_page_sources_go_out_and_the_pages_are_said_to_be_as_they_were() {
    let app = app();
    let b = builder();
    let home = "{% include \"parts/nav.html\" %}<ul>{% for p in collection('posts') %}<li>{{ p.title }}</li>{% endfor %}</ul>";
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "文章", "public_read": true, "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": home, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "parts/nav.html", "content": "<nav>导航</nav>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "200.html", "content": "<p>{{ 1 + 1 }}</p>", "note": "t" }));
    publish_all(&app);
    let dir = out("templates");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert_eq!(read(&dir, "templates/index.html"), home, "the source, to draw the pages again from");
    assert_eq!(read(&dir, "templates/parts/nav.html"), "<nav>导航</nav>");
    assert_eq!(read(&dir, "templates/200.html"), "<p>{{ 1 + 1 }}</p>");
    assert!(read(&dir, "site/index.html").contains("<nav>导航</nav>"), "and the page as drawn");
    assert_eq!(read(&dir, "site/200.html"), "<p>2</p>", "what answered an address with no file");
    let readme = read(&dir, "README.md");
    assert!(readme.contains("新加的记录没有页面") && readme.contains("`TEMPLATES.md`"), "{readme}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn collections_go_out_as_a_plain_database_with_their_schema_and_links_anyone_can_follow() {
    let app = app();
    let b = builder();
    let fields = json!([
        { "name": "title", "title": "标题", "type": "text", "required": true },
        { "name": "price", "title": "价格", "type": "number" },
        { "name": "on", "title": "上架", "type": "boolean" },
        { "name": "tags", "title": "标签", "type": "select", "multiple": true, "options": ["新", "旧"] },
        { "name": "body", "title": "介绍", "type": "richtext" },
    ]);
    ok(&app, &b, "create_collection", json!({ "name": "drums", "title": "鼓", "public_read": true, "fields": fields, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "drums/_item.html", "content": "<h1>{{ record.title }}</h1>", "note": "t" }));
    publish_all(&app);
    let first = ok(&app, &b, "create_record", json!({ "collection": "drums", "data": { "title": "小军鼓", "price": 120.5, "on": true, "tags": ["新"] }, "note": "t" }));
    publish_all(&app);
    let link = format!("<p>配 <a href=\"/_r/{}\">小军鼓</a></p>", first["id"]);
    ok(&app, &b, "create_record", json!({ "collection": "drums", "data": { "title": "底鼓", "body": link, "on": false }, "note": "t" }));
    publish_all(&app);
    let dir = out("collections-db");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let db = cms_harness::db::Connection::open(dir.join("data/collections.db")).unwrap();
    type Row = (i64, String, Option<f64>, Option<i64>, Option<String>, Option<String>, i64);
    let rows: Vec<Row> = db
        .prepare("SELECT id, title, price, \"on\", tags, body, _version FROM drums ORDER BY id").unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).unwrap()
        .collect::<Result<_, _>>().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!((rows[0].0, rows[0].1.as_str(), rows[0].2, rows[0].3, rows[0].4.as_deref()), (first["id"].as_i64().unwrap(), "小军鼓", Some(120.5), Some(1), Some("[\"新\"]")));
    assert_eq!(rows[1].3, Some(0));
    let body = rows[1].5.clone().unwrap();
    assert!(!body.contains("/_r/") && body.contains("href=\"/drums/"), "a link this program alone understood is the record's page: {body}");
    let def: String = db.query_row("SELECT definition FROM _collections WHERE name = 'drums'", [], |r| r.get(0)).unwrap();
    assert!(def.contains("\"price\""));
    let json: Value = serde_json::from_str(&read(&dir, "data/collections/drums.json")).unwrap();
    assert!(!json["records"][1]["body"].as_str().unwrap().contains("/_r/"), "the same in the JSON");
    let schema: Value = serde_json::from_str(&read(&dir, "data/schema.json")).unwrap();
    assert!(schema["properties"]["fields"].is_object(), "{schema}");
    for doc in ["RULES.md", "CONTENT-API.md"] {
        assert!(!read(&dir, doc).trim().is_empty(), "{doc}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn what_the_server_ran_on_its_own_is_said() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": r#"[{"path":"/api/live","stream":"news"}]"#, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/interface.md", "content": "- GET /api/live：新闻\n", "note": "t" }));
    publish_all(&app);
    app.site().conn().execute_batch("INSERT INTO fn_waits(key, sealed, set_by, last_at, last_error) VALUES ('poll-orders', 'SEALED-WAIT', '_fn/poll', '2026-12-01 08:00:00', 'password authentication failed for user shop')").unwrap();
    let dir = out("server-ran");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let interface = read(&dir, "INTERFACE.md");
    assert!(interface.contains("`GET /api/live`：事件流") && interface.contains("signal('news'") && !interface.contains("函数 ``"), "{interface}");
    let system: Value = serde_json::from_str(&read(&dir, "system.json")).unwrap();
    assert_eq!((system["waits"][0]["key"].as_str(), system["waits"][0]["set_by"].as_str()), (Some("poll-orders"), Some("_fn/poll")), "{system}");
    assert!(system.get("routines").is_none(), "a system without routines has no routines key, not a null one: {system}");
    assert!(!walk(&dir).iter().any(|p| std::fs::read_to_string(p).unwrap_or_default().contains("SEALED-WAIT")));
    assert!(!read(&dir, "system.json").contains("password authentication failed"), "a wait's error is the function's own text, never shown to visitors");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_site_without_a_home_page_goes_out_without_the_harness_s_welcome() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "about.html", "content": "<h1>关于</h1>", "note": "t" }));
    publish_all(&app);
    let welcome = get_text(&app, "/").await;
    assert!(welcome.contains("网站已经跑起来了"), "the live site welcomes its builder, with a way to the back office: {welcome}");
    let dir = out("no-home");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert!(read(&dir, "site/about.html").contains("关于"));
    assert!(!dir.join("site/index.html").exists(), "nothing of the harness's own in the site: {:?}", walk(&dir));
    let _ = std::fs::remove_dir_all(dir);
}

/// The type a plain static host gives a file by its name, as nginx's default `mime.types` has it (the part that
/// matters here: TypeScript is not a script to it).
fn static_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html",
        "js" | "mjs" => "application/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "ts" => "video/mp2t",
        _ => "application/octet-stream",
    }
}

#[tokio::test]
async fn a_typescript_front_end_goes_out_with_its_source_and_loads_from_a_plain_host() {
    let app = app();
    let b = builder();
    let main = "import { hi } from './lib.ts';\nconst n: number = 1;\ndocument.title = hi(n);\n";
    let lib = "export function hi(n: number): string { return `hi ${n}`; }\n";
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1><script type=\"module\" src=\"/app.ts\"></script>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "app.ts", "content": main, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "lib.ts", "content": lib, "note": "t" }));
    publish_all(&app);
    let dir = out("typescript");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert_eq!(read(&dir, "site/app.ts"), main, "the source as it came");
    assert_eq!(read(&dir, "site/lib.ts"), lib);
    // Serve `site/` as a plain host does: every module the page loads, and every one they import, is a script to it.
    let page = read(&dir, "site/index.html");
    let mut todo: Vec<String> = page.split("src=\"").skip(1).filter_map(|s| s.split('"').next()).map(|s| s.trim_start_matches('/').to_string()).collect();
    assert!(!todo.is_empty(), "{page}");
    let mut seen = 0;
    while let Some(path) = todo.pop() {
        assert_eq!(static_type(&path), "application/javascript", "{path} is loaded as a module: {page}");
        let js = read(&dir, &format!("site/{path}"));
        assert!(!js.contains(": number"), "built, not the source: {js}");
        for q in ['\'', '"'] {
            todo.extend(js.split(&format!("from {q}")).skip(1).filter_map(|s| s.split(q).next()).map(|s| s.trim_start_matches("./").to_string()));
        }
        seen += 1;
    }
    assert_eq!(seen, 2, "the page's script and what it imports");
    let _ = std::fs::remove_dir_all(dir);
}

/// What the take-out's documents say as plain text that no constant gives them (`export::fill` gives the rest), each
/// with the line of code that makes it so: `<file> | <part of a line as it is in the file> | <what the documents
/// say>`. A change to that line fails here: read what the documents say about it again, then change the pin.
const PINS: &str = include_str!("take_out_pins.txt");

/// The libraries whose own behaviour the documents describe (escaping, password hashes, SSE, request limits, JSON
/// depth, SQLite's ordering), as `Cargo.lock` has them: another version, and the documents are read again.
const LIBRARIES: [(&str, &str); 10] = [
    ("argon2", "0.5.3"), ("password-hash", "0.5.0"), ("axum", "0.8.9"), ("axum-core", "0.5.6"), ("libsqlite3-sys", "0.35.0"),
    ("minijinja", "2.24.0"), ("serde_json", "1.0.154"), ("rquickjs-core", "0.14.0"), ("rquickjs-sys", "0.14.0"), ("tungstenite", "0.29.0"),
];

/// HOST-API.md says a function has the language and the host's objects, nothing more: no timers, network or process.
#[tokio::test]
async fn a_function_has_no_timers_network_or_process() {
    let app = app();
    let names = ["setTimeout", "setInterval", "fetch", "require", "process", "XMLHttpRequest", "WebSocket"];
    let body = format!("export default function () {{ return [{}] }}", names.map(|n| format!("typeof {n}")).join(", "));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_fn/env.js", "content": body, "note": "t" }));
    publish_all(&app);
    let got: Value = serde_json::from_str(&get_text(&app, "/_fn/env").await).unwrap();
    assert_eq!(got, json!(names.map(|_| "undefined")));
}

#[test]
fn what_the_documents_say_is_still_what_the_code_does() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut stale = vec![];
    for pin in PINS.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts = pin.splitn(3, " | ");
        let (file, line, claim) = (parts.next().unwrap(), parts.next().unwrap_or_else(|| panic!("{pin}")), parts.next().unwrap_or_else(|| panic!("{pin}")));
        let text = std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
        if !text.contains(line) {
            stale.push(format!("{file} no longer has `{line}`: the documents say {claim}"));
        }
    }
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    for (name, version) in LIBRARIES {
        if !lock.contains(&format!("name = \"{name}\"\nversion = \"{version}\"")) {
            stale.push(format!("{name} is no longer {version}: the documents say what that version does"));
        }
    }
    assert!(stale.is_empty(), "{}", stale.join("\n"));
}

/// An answer: its status, its headers (names in lower case, values as the bytes sent) and its body.
type Answer = (u16, Vec<(String, Vec<u8>)>, Vec<u8>);

fn header<'a>(a: &'a Answer, name: &str) -> Option<&'a [u8]> {
    a.1.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_slice())
}

/// One exchange with a server on this machine. HTTP/1.0, so the answer ends with the connection and comes in one piece.
fn exchange_raw(port: u16, method: &str, path: &str, body: &[u8]) -> Answer {
    exchange_with(port, method, path, &[("Content-Type", "application/json")], body)
}

/// `exchange_raw` with these request headers, after `Host: localhost`.
fn exchange_with(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Answer {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    // A server that stopped answering fails the test here instead of holding it for good.
    s.set_read_timeout(Some(std::time::Duration::from_secs(20))).unwrap();
    let lines: String = headers.iter().map(|(n, v)| format!("{n}: {v}\r\n")).collect();
    write!(s, "{method} {path} HTTP/1.0\r\nHost: localhost\r\n{lines}Content-Length: {}\r\n\r\n", body.len()).unwrap();
    s.write_all(body).unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).unwrap();
    let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or_else(|| panic!("{method} {path}: {}", String::from_utf8_lossy(&out)));
    let mut lines = out[..at].split(|b| *b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let status = String::from_utf8_lossy(lines.next().unwrap()).split(' ').nth(1).unwrap().parse().unwrap();
    let headers = lines
        .filter_map(|l| {
            let colon = l.iter().position(|b| *b == b':')?;
            Some((String::from_utf8_lossy(&l[..colon]).to_ascii_lowercase(), l[colon + 1..].trim_ascii().to_vec()))
        })
        .collect();
    (status, headers, out[at + 4..].to_vec())
}

/// `exchange_raw` with its body as text.
fn exchange(port: u16, method: &str, path: &str, body: &str) -> (u16, String) {
    let (status, _, body) = exchange_raw(port, method, path, body.as_bytes());
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// The same asked of the harness.
async fn in_harness(app: &cms_harness::Shared, method: &str, path: &str, body: &[u8]) -> Answer {
    in_harness_with(app, method, path, &[("content-type", "application/json")], body).await
}

/// `in_harness` with these request headers.
async fn in_harness_with(app: &cms_harness::Shared, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Answer {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let req = headers.iter().fold(axum::http::Request::builder().method(method).uri(path), |r, (n, v)| r.header(*n, *v)).body(axum::body::Body::from(body.to_vec())).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let headers = resp.headers().iter().map(|(n, v)| (n.as_str().to_string(), v.as_bytes().to_vec())).collect();
    (status, headers, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

/// This machine's address on its network, when it has one: where a server listening on every interface answers too.
fn outward_ip() -> Option<std::net::IpAddr> {
    let probe = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // Nothing is sent: a UDP socket only picks the way out.
    probe.connect("192.0.2.1:9").ok()?;
    let ip = probe.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// `standalone/server.mjs` started on free ports of the take-out at `dir`, killed when dropped: the site's port, and
/// each wrapped 端's own.
struct Standalone {
    child: common::scratch::Running,
    port: u16,
    ends: Vec<(String, u16)>,
    /// Where what it says on stderr goes (beside the take-out), and is printed from when a test fails.
    err: std::path::PathBuf,
}

impl Standalone {
    /// Started as a person starts it; `RUN_OPTIONS` passes through, to run every test with a Node's option refused.
    fn start(dir: &std::path::Path) -> Standalone {
        Standalone::start_with(dir, std::env::var("RUN_OPTIONS").ok().as_deref())
    }

    /// Started with these options for its run processes in place of its own (`RUN_OPTIONS`), or its own.
    fn start_with(dir: &std::path::Path, run_options: Option<&str>) -> Standalone {
        use std::io::BufRead;
        let err = dir.with_extension("err");
        let mut command = std::process::Command::new("node");
        match run_options {
            Some(options) => command.env("RUN_OPTIONS", options),
            None => command.env_remove("RUN_OPTIONS"),
        };
        let mut child = common::scratch::Running(command
            .arg(dir.join("standalone/server.mjs"))
            .arg("0")
            .current_dir(std::env::temp_dir())
            .stdout(std::process::Stdio::piped())
            .stderr(std::fs::File::create(&err).unwrap())
            .spawn()
            .unwrap());
        let mut said = std::io::BufReader::new(child.stdout.take().unwrap());
        let port_of = |line: &str| line.trim().rsplit(':').next().unwrap().parse::<u16>().unwrap_or_else(|_| panic!("server.mjs did not start: {line:?}"));
        let mut ends = vec![];
        loop {
            let mut line = String::new();
            said.read_line(&mut line).unwrap();
            match line.split_once(": http://") {
                Some((end, _)) => ends.push((end.to_string(), port_of(&line))),
                None => return Standalone { child, port: port_of(&line), ends, err },
            }
        }
    }

    /// What it has said on stderr so far.
    fn said(&self) -> String {
        std::fs::read_to_string(&self.err).unwrap_or_default()
    }
}

impl Drop for Standalone {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            eprintln!("server.mjs said:\n{}", self.said());
        }
        let _ = std::fs::remove_file(&self.err);
    }
}

/// The standalone back end sends a file of the site and an upload as it reads them, whatever their size: one past
/// what Node reads into memory in one go (2 GiB, `fs.readFileSync`'s limit) is answered, its length said before a
/// byte of it is sent. Sparse files: nothing of them is on the disk.
#[tokio::test]
async fn the_standalone_back_end_sends_a_file_of_any_size_as_it_reads_it() {
    if !has_node("the_standalone_back_end_sends_a_file_of_any_size_as_it_reads_it") {
        return;
    }
    const BIG: u64 = (2 << 30) + 1;
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>店</h1>", "note": "t" }));
    publish_all(&app);
    let dir = out("big-files");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let upload = format!("{}{:032x}.png", app.site().upload_url(), 1);
    for rel in ["film.mp4", upload.trim_start_matches('/')] {
        let at = dir.join("site").join(rel);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::File::create(at).unwrap().set_len(BIG).unwrap();
    }
    let server = Standalone::start(&dir);
    for path in ["/film.mp4", upload.as_str()] {
        assert_eq!(head_of(server.port, path), (200, Some(BIG)), "{path}: {}", server.said());
    }
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// The status and the length an answer says, read up to the end of its headers alone: then the connection is closed.
fn head_of(port: u16, path: &str) -> (u16, Option<u64>) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(20))).unwrap();
    write!(s, "GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n").unwrap();
    let (mut got, mut piece) = (vec![], [0u8; 4096]);
    while !got.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut piece) {
            Ok(n) if n > 0 => got.extend_from_slice(&piece[..n]),
            _ => break,
        }
    }
    let head = String::from_utf8_lossy(&got).to_ascii_lowercase();
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok());
    (status, length)
}

/// Whether `node` 22.13 or later is on this machine (`node:sqlite` without a flag); says which, past the capture.
fn has_node(test: &str) -> bool {
    let (version, numbers) = node();
    let here = numbers.len() >= 2 && (numbers[0], numbers[1]) >= (22, 13);
    tell(&if here {
        format!("RAN with node {version}: {test}")
    } else {
        format!("SKIPPED: {test}: no `node` 22.13 or later on this machine ({version:?}), so standalone/server.mjs was not tried.")
    });
    here
}

fn zip_of(entries: &[(&str, &[u8])]) -> String {
    use base64::Engine;
    use std::io::Write;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in entries {
        w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(data).unwrap();
    }
    base64::engine::general_purpose::STANDARD.encode(w.finish().unwrap().into_inner())
}

#[tokio::test]
async fn the_standalone_back_end_sends_the_picture_a_next_page_asks_its_image_optimizer_for() {
    if !has_node("the_standalone_back_end_sends_the_picture_a_next_page_asks_its_image_optimizer_for") {
        return;
    }
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<img src=\"/_next/image?url=%2Flogo.svg&amp;w=64&amp;q=75\">", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "logo.svg", "content": "<svg xmlns=\"http://www.w3.org/2000/svg\"/>", "note": "t" }));
    publish_all(&app);
    let dir = out("next-image");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let server = Standalone::start(&dir);
    let (status, text) = exchange(server.port, "GET", "/_next/image?url=%2Flogo.svg&w=64&q=75", "");
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("<svg"), "{text}");
    for elsewhere in ["/_next/image?url=%2F%2Fevil.example%2Fx.svg", "/_next/image?url=https%3A%2F%2Fevil.example%2Fx.svg", "/_next/image?url=%2F%5Cevil.example"] {
        let (status, text) = exchange(server.port, "GET", elsewhere, "");
        assert!(status == 404 && !text.contains("<svg"), "{elsewhere}: {status} {text}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn the_standalone_back_end_answers_what_the_harness_answered() {
    if !has_node("the_standalone_back_end_answers_what_the_harness_answered") {
        return;
    }
    let app = app();
    let b = builder();
    let fields = json!([{ "name": "item", "title": "货", "type": "text", "required": true }, { "name": "qty", "title": "数量", "type": "number", "index": true }]);
    ok(&app, &b, "create_collection", json!({ "name": "orders", "title": "订单", "public_read": true, "fields": fields, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<h1>店</h1><script>fetch('/api/order', { method: 'POST', body: JSON.stringify({ qty: 2 }) });</script>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-stock.sql", "content": "CREATE TABLE stock(id INTEGER PRIMARY KEY, name TEXT NOT NULL, n INTEGER NOT NULL);", "note": "t" }));
    let order = "export default (req) => {
        const qty = Number(req.body?.qty);
        sql.run('INSERT INTO stock(name, n) VALUES (?, ?)', ['鼓', qty]);
        db.create('orders', { item: '鼓', qty });
        if (!(qty > 0)) return reply(400, { error: '数量不对' });
        const list = db.query('orders', { filter: { qty: { gt: 1 } }, sort: 'qty' });
        return { total: list.total, more: list.more, orders: list.items.map((o) => [o.item, o.qty, o._version]), stock: sql('SELECT name, n FROM stock ORDER BY id'), rows: sql.one('SELECT count(*) AS n FROM stock').n };
    };";
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/order.js", "content": order, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/boom.js", "content": "export default () => { sql.run(\"INSERT INTO stock(name, n) VALUES ('坏', 0)\"); throw new Error('坏了'); }", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/stock.js", "content": "export default (req) => ({ name: req.params.name, path: req.path, stock: sql('SELECT name, n FROM stock WHERE name = ? ORDER BY id', [req.params.name]), orders: db.query('orders', { total: false, limit: 1 }) .items.map((o) => o.qty) })", "note": "t" }));
    let routes = r#"[{"method":"POST","path":"/api/order","fn":"order"},{"method":"POST","path":"/api/boom","fn":"boom"},{"method":"GET","path":"/api/stock/:name","fn":"stock"}]"#;
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": routes, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/interface.md", "content": "# 接口\n- POST /api/order\n- POST /api/boom\n- GET /api/stock/:name\n", "note": "t" }));
    publish_all(&app);
    let (status, first) = post_json(&app, "/api/order", None, json!({ "qty": 2 })).await;
    let why: Vec<String> = app.site().conn().prepare("SELECT coalesce(error, '') FROM fn_log").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(status.as_u16(), 200, "{first} {why:?}");
    let dir = out("standalone");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();

    // What happens next, asked of the harness and then of the standalone server that starts from the take-out.
    let asks = [("POST", "/api/order", r#"{"qty":3}"#), ("POST", "/api/order", r#"{"qty":0}"#), ("POST", "/api/boom", ""), ("GET", "/api/stock/%E9%BC%93", "")];
    let mut harness = vec![];
    for (method, path, body) in asks {
        let (status, answer) = match method {
            "GET" => {
                let (status, _, answer) = get(&app, path, None).await;
                (status, answer)
            }
            _ => post_raw(&app, path, None, body).await,
        };
        harness.push((status.as_u16(), answer));
    }
    let server = Standalone::start(&dir);
    for ((method, path, body), (status, answer)) in asks.iter().zip(&harness) {
        let (s, text) = exchange(server.port, method, path, body);
        let got: Value = serde_json::from_str(&text).unwrap_or_else(|_| panic!("{method} {path}: {s} {text}"));
        assert_eq!((s, &got), (*status, answer), "{method} {path}");
    }
    assert_eq!(harness[0].1["orders"], json!([["鼓", 2, 0], ["鼓", 3, 0]]), "{:?}", harness[0]);
    assert_eq!(harness[3].1["stock"].as_array().unwrap().len(), 2, "what failed was undone in both: {:?}", harness[3]);
    assert_eq!(harness[3].1["path"], "/_server/_fn/stock", "called through a route, req.path is the function's address");
    let (s, page) = exchange(server.port, "GET", "/", "");
    assert!(s == 200 && page.contains("店") && page.contains("/api/order"), "the page that calls it is served: {s} {page}");
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// An environment on disk as a server opens it (system `site` in `systems/site/data.db`), so a system's content can
/// move into its own database (`owncoll::moved`).
fn on_disk() -> (std::path::PathBuf, cms_harness::Shared) {
    let dir = out("env");
    std::fs::create_dir_all(&dir).unwrap();
    let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
    let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
    cms_harness::systems::open_all(&app).unwrap();
    (dir, app)
}

/// System `site` with its content in its own database: there from its first moment, as a new data folder makes it
/// (`on_disk`); or made as an older version made it (`as_before`, `by_command`) and moved by the command.
fn site_in_its_own_database(app: &cms_harness::Shared, by_command: bool) -> std::sync::Arc<cms_harness::System> {
    let sys = app.system("site").unwrap();
    if by_command {
        cms_harness::owncoll::moved::move_in(&sys).unwrap();
    }
    assert!(cms_harness::owncoll::moved::is_moved(&sys.read()).unwrap());
    sys
}

/// A system whose content is in its own database goes out whole: that database, its collections plain tables in it
/// as every take-out has them, with what another program wrote there a moment before, and nothing of the harness;
/// no second copy of the content beside it. The back end that goes with it answers its routes as the harness did,
/// a function's `sql` on a collection's table and `db.*` on the rows it wrote included.
#[tokio::test]
async fn a_system_whose_content_is_in_its_own_database_goes_out_whole_and_runs_on_its_own() {
    for by_command in [false, true] {
        a_system_whose_content_is_in_its_own_database_goes_out_whole_and_runs_on_its_own_made(by_command).await;
    }
}

async fn a_system_whose_content_is_in_its_own_database_goes_out_whole_and_runs_on_its_own_made(by_command: bool) {
    let (env, app) = on_disk();
    if by_command {
        as_before(&app, "site");
    }
    let b = builder();
    let fields = json!([
        { "name": "item", "title": "货", "type": "text", "required": true },
        { "name": "qty", "title": "数量", "type": "number", "index": true },
        { "name": "body", "title": "说明", "type": "richtext" },
    ]);
    ok(&app, &b, "create_collection", json!({ "name": "orders", "title": "订单", "public_read": true, "fields": fields, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "orders/_item.html", "content": "<h1>{{ record.item }}</h1>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<h1>店</h1><script>fetch('/api/order', { method: 'POST', body: JSON.stringify({ qty: 2 }) });</script>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-stock.sql", "content": "CREATE TABLE stock(id INTEGER PRIMARY KEY, name TEXT NOT NULL, n INTEGER NOT NULL);", "note": "t" }));
    let order = "export default (req) => {
        const qty = Number(req.body?.qty);
        sql.run('INSERT INTO stock(name, n) VALUES (?, ?)', ['鼓', qty]);
        db.create('orders', { item: '鼓', qty });
        if (!(qty > 0)) return reply(400, { error: '数量不对' });
        const list = db.query('orders', { filter: { qty: { gt: 1 } }, sort: 'qty' });
        return { total: list.total, orders: list.items.map((o) => [o.item, o.qty, o._version]), stock: sql('SELECT name, n FROM stock ORDER BY id') };
    };";
    let files = [
        ("_server/_fn/order.js", order),
        ("_server/_fn/boom.js", "export default () => { sql.run(\"INSERT INTO stock(name, n) VALUES ('坏', 0)\"); db.create('orders', { item: '坏' }); throw new Error('坏了'); }"),
        // A collection's table written and read with `sql`; `db.*` sees the row in the runs after (`all`, `order`).
        // In the harness one run uses one of them on a collection's rows: a `db` call after `sql` added a row in the
        // same run neither sees it nor numbers past it there.
        ("_server/_fn/raw.js", "export default () => { sql.run(\"INSERT INTO orders(item, qty) VALUES ('直接', 9)\"); return sql('SELECT id, item, qty FROM orders ORDER BY id'); }"),
        ("_server/_fn/all.js", "export default () => db.query('orders', { sort: 'id', limit: 100 }).items.map((o) => [o.id, o.item, o.qty, o._version])"),
        ("_server/routes.json", r#"[{"method":"POST","path":"/api/order","fn":"order"},{"method":"POST","path":"/api/boom","fn":"boom"},{"method":"POST","path":"/api/raw","fn":"raw"},{"method":"GET","path":"/api/all","fn":"all"}]"#),
        ("_server/interface.md", "# 接口\n- POST /api/order\n- POST /api/boom\n- POST /api/raw\n- GET /api/all\n"),
    ];
    for (path, content) in files {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    let first = ok(&app, &b, "create_record", json!({ "collection": "orders", "data": { "item": "军鼓", "qty": 1 }, "note": "t" }));
    publish_all(&app);
    let link = format!("<p>配 <a href=\"/_r/{}\">军鼓</a></p>", first["id"]);
    ok(&app, &b, "create_record", json!({ "collection": "orders", "data": { "item": "底鼓", "qty": 5, "body": link }, "note": "t" }));
    publish_all(&app);
    let sys = site_in_its_own_database(&app, by_command);
    // What the system puts on its tables itself once its content is there: kept as it is.
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/002-own.sql", "content": "CREATE INDEX own_by_qty ON orders(qty);\nCREATE TABLE tally(n INTEGER NOT NULL);\nINSERT INTO tally(n) VALUES (0);\nCREATE TRIGGER own_tally AFTER INSERT ON orders BEGIN UPDATE tally SET n = n + 1; END;", "note": "t" }));
    publish_all(&app);
    let (status, said) = post_json(&app, "/api/order", None, json!({ "qty": 2 })).await;
    assert_eq!(status.as_u16(), 200, "{said}");
    // Another program writes the system's database a moment before the take-out.
    let other = cms_harness::db::Connection::open(env.join("systems/site/app.db")).unwrap();
    other.execute("INSERT INTO orders(item, qty) VALUES ('别的程序', 7)", []).unwrap();
    drop(other);

    let dir = out("moved");
    let t = cms_harness::export::take_out(&app, &sys, &dir).await.unwrap();
    assert_eq!((t.tables, t.collections), (2, 1), "its own tables (stock, tally) apart from the collection's");
    assert!(!dir.join("data/collections.db").exists(), "the content goes out once, in the system's own database");
    let db = cms_harness::db::Connection::open(dir.join("data/app.db")).unwrap();
    let ours: Vec<String> = db.prepare("SELECT type || ' ' || name FROM sqlite_master WHERE name LIKE '%\\_hc\\_%' ESCAPE '\\'").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert!(ours.is_empty(), "nothing of the harness: {ours:?}");
    assert_eq!(db.tables().unwrap(), ["_collections", "_ids", "_old_slugs", "orders", "stock", "tally"]);
    let kept: Vec<String> = db.prepare("SELECT name FROM sqlite_master WHERE type IN ('index', 'trigger') AND tbl_name = 'orders' ORDER BY name").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(kept, ["hc:orders:qty", "own_by_qty", "own_tally"], "the collection's own index, and what the system put on the table");
    // The rows read directly, as any program reads them: each record once, the other program's with them.
    type Row = (i64, String, Option<i64>, Option<String>, i64, String);
    let rows: Vec<Row> = db
        .prepare("SELECT id, item, qty, body, _version, _updated_at FROM orders ORDER BY id").unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).unwrap()
        .collect::<Result<_, _>>().unwrap();
    let items: Vec<&str> = rows.iter().map(|r| r.1.as_str()).collect();
    assert_eq!(items, ["军鼓", "底鼓", "鼓", "别的程序"], "{rows:?}");
    assert_eq!(rows[0].0, first["id"].as_i64().unwrap());
    assert!(rows.iter().all(|r| r.5.ends_with('Z') && r.5.contains('T')), "times as every take-out writes them: {rows:?}");
    let body = rows[1].3.clone().unwrap();
    assert!(!body.contains("/_r/") && body.contains("href=\"/orders/"), "a link this program alone understood is the record's page: {body}");
    let json: Value = serde_json::from_str(&read(&dir, "data/collections/orders.json")).unwrap();
    let listed: Vec<(i64, &str)> = json["records"].as_array().unwrap().iter().map(|r| (r["id"].as_i64().unwrap(), r["item"].as_str().unwrap())).collect();
    assert_eq!(listed, rows.iter().map(|r| (r.0, r.1.as_str())).collect::<Vec<_>>(), "the JSON lists the same rows");
    // Writable now as any table: no trigger of the harness's refuses it.
    db.execute("UPDATE _collections SET definition = definition WHERE name = 'orders'", []).unwrap();
    let readme = read(&dir, "README.md");
    assert!(readme.contains("`data/app.db` 里的集合") && !readme.contains("data/collections.db"), "{readme}");
    // The system itself as it was: content still in its own database, the harness's log there.
    assert!(cms_harness::owncoll::moved::is_moved(&sys.read()).unwrap());
    let live = cms_harness::db::Connection::open(env.join("systems/site/app.db")).unwrap();
    assert_eq!(live.query_row("SELECT count(*) FROM sqlite_master WHERE name = '_hc_changes'", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    drop(live);

    if has_node("a_system_whose_content_is_in_its_own_database_goes_out_whole_and_runs_on_its_own") {
        let asks = [("POST", "/api/order", r#"{"qty":3}"#), ("POST", "/api/order", r#"{"qty":0}"#), ("POST", "/api/boom", ""), ("POST", "/api/raw", ""), ("POST", "/api/order", r#"{"qty":4}"#), ("GET", "/api/all", "")];
        let mut harness = vec![];
        for (method, path, body) in asks {
            let (status, answer) = match method {
                "GET" => {
                    let (status, _, answer) = get(&app, path, None).await;
                    (status, answer)
                }
                _ => post_raw(&app, path, None, body).await,
            };
            harness.push((status.as_u16(), answer));
            // What `sql` wrote to a collection's table the harness reads, and numbers past, once it has caught up
            // with it (in the background, or at the next write after refusing it once): caught up here at once.
            if path == "/api/raw" {
                cms_harness::owncoll::moved::catch_up(&sys).unwrap();
            }
        }
        let server = Standalone::start(&dir);
        for ((method, path, body), (status, answer)) in asks.iter().zip(&harness) {
            let (s, text) = exchange(server.port, method, path, body);
            let got: Value = serde_json::from_str(&text).unwrap_or_else(|_| panic!("{method} {path}: {s} {text}"));
            assert_eq!((s, &got), (*status, answer), "{method} {path}");
        }
        assert_eq!(harness[0].1["stock"].as_array().unwrap().len(), 2, "what failed was undone in both: {:?}", harness[0]);
        assert_eq!(harness[3].1.as_array().unwrap().last().unwrap()["item"], "直接", "{:?}", harness[3]);
        // The numbers: the other program's row past the 1,000 the move set aside (`owncoll::moved::RESERVE`), the one
        // `sql` added and `db`'s each past the one before.
        let all: Vec<(i64, &str)> = harness[5].1.as_array().unwrap().iter().map(|o| (o[0].as_i64().unwrap(), o[1].as_str().unwrap())).collect();
        assert_eq!(all, [(1, "军鼓"), (2, "底鼓"), (3, "鼓"), (1004, "别的程序"), (1005, "鼓"), (1006, "直接"), (1007, "鼓")], "{:?}", harness[5]);
        drop(server);
        // The table's own numbering, as SQLite keeps it, where the standalone left it.
        let seq: (String, i64) = db.query_row("SELECT typeof(seq), seq FROM sqlite_sequence WHERE name = 'orders'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(seq, ("integer".to_string(), 1007));
    }
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(env);
}

/// A collection deleted in a system whose content is in its own database keeps its table and its line in
/// `_collections` there (docs/own-content.md): it does not go out, as a deleted collection of data.db's does not.
#[tokio::test]
async fn a_deleted_collection_does_not_go_out_of_a_system_whose_content_is_in_its_own_database() {
    let mut all = vec![];
    for by_command in [false, true] {
        let (env, app) = on_disk();
        if by_command {
            as_before(&app, "site");
        }
        let b = builder();
        for name in ["tasks", "zzgone"] {
            ok(&app, &b, "create_collection", json!({ "name": name, "title": name, "public_read": true, "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "t" }));
            ok(&app, &b, "create_record", json!({ "collection": name, "data": { "title": "一" }, "note": "t" }));
        }
        publish_all(&app);
        let sys = site_in_its_own_database(&app, by_command);
        ok(&app, &b, "delete_collection", json!({ "name": "zzgone", "confirm": 1, "note": "t" }));
        publish_all(&app);
        let own = cms_harness::db::Connection::open(env.join("systems/site/app.db")).unwrap();
        let line: i64 = own.query_row("SELECT count(*) FROM _collections WHERE name = 'zzgone'", [], |r| r.get(0)).unwrap();
        assert_eq!(line, 1, "its line stays there");
        drop(own);

        let dir = out("deleted");
        let t = cms_harness::export::take_out(&app, &sys, &dir).await.unwrap();
        let db = cms_harness::db::Connection::open(dir.join("data/app.db")).unwrap();
        let defined: Vec<String> = db.prepare("SELECT name FROM _collections ORDER BY name").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        let wrong = [
            (t.collections != 1).then(|| format!("{} collections", t.collections)),
            dir.join("data/collections/zzgone.json").exists().then(|| "its records' file".to_string()),
            (defined != ["tasks"]).then(|| format!("_collections: {defined:?}")),
            db.tables().unwrap().contains(&"zzgone".to_string()).then(|| "its table".to_string()),
            read(&dir, "README.md").contains("zzgone").then(|| "the README names it".to_string()),
        ];
        all.extend(wrong.into_iter().flatten().map(|w| format!("by_command {by_command}: {w}")));
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(env);
    }
    assert!(all.is_empty(), "the deleted collection went out: {all:?}");
}

/// Another program writing the system's database all through a take-out: what goes out is that database at one
/// moment, each of its commits whole or not at all, and the JSON lists what the tables have.
#[tokio::test]
async fn a_moved_system_taken_out_while_another_program_writes_goes_out_as_one_moment_of_its_database() {
    for by_command in [false, true] {
        a_moved_system_taken_out_while_another_program_writes_goes_out_as_one_moment_of_its_database_made(by_command).await;
    }
}

async fn a_moved_system_taken_out_while_another_program_writes_goes_out_as_one_moment_of_its_database_made(by_command: bool) {
    let (env, app) = on_disk();
    if by_command {
        as_before(&app, "site");
    }
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "tasks", "title": "任务", "public_read": true, "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "t" }));
    ok(&app, &b, "create_record", json!({ "collection": "tasks", "data": { "title": "一" }, "note": "t" }));
    publish_all(&app);
    let sys = site_in_its_own_database(&app, by_command);
    // Two rows a commit, every few milliseconds as long as the take-outs last. A commit that waited past its busy
    // timeout (while a take-out held the lock) is let go, as the other program would.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let (stop, at) = (stop.clone(), env.join("systems/site/app.db"));
        std::thread::spawn(move || {
            let other = cms_harness::db::Connection::open(at).unwrap();
            other.execute_batch("PRAGMA busy_timeout = 5000").unwrap();
            let mut commits = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                match other.execute_batch("BEGIN IMMEDIATE; INSERT INTO tasks(title) VALUES ('对'); INSERT INTO tasks(title) VALUES ('对'); COMMIT;") {
                    Ok(()) => commits += 1,
                    Err(_) => drop(other.execute_batch("ROLLBACK")),
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            commits
        })
    };
    let mut seen = vec![];
    for n in 0..3 {
        let dir = out(&format!("busy-{n}"));
        cms_harness::export::take_out(&app, &sys, &dir).await.unwrap();
        let db = cms_harness::db::Connection::open(dir.join("data/app.db")).unwrap();
        let pairs: i64 = db.query_row("SELECT count(*) FROM tasks WHERE title = '对'", [], |r| r.get(0)).unwrap();
        assert_eq!(pairs % 2, 0, "a commit of the other program's is in whole or not at all: {pairs} rows");
        let json: Value = serde_json::from_str(&read(&dir, "data/collections/tasks.json")).unwrap();
        assert_eq!(json["records"].as_array().unwrap().len() as i64, pairs + 1, "the JSON lists the table's rows");
        let ours: i64 = db.query_row("SELECT count(*) FROM sqlite_master WHERE name LIKE '%\\_hc\\_%' ESCAPE '\\'", [], |r| r.get(0)).unwrap();
        assert_eq!(ours, 0);
        seen.push(pairs);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let commits = writer.join().unwrap();
    assert!(commits > 0 && seen.iter().any(|n| *n > 0), "the other program wrote meanwhile: {commits} commits, {seen:?}");
    let _ = std::fs::remove_dir_all(env);
}

/// A row of the system's database the harness holds back (here: an id past what it takes) was never live: the
/// take-out is refused, saying which, and goes once the row is put right there.
#[tokio::test]
async fn a_moved_system_is_not_taken_out_while_the_harness_holds_back_a_row_of_its_database() {
    for by_command in [false, true] {
        a_moved_system_is_not_taken_out_while_the_harness_holds_back_a_row_of_its_database_made(by_command).await;
    }
}

async fn a_moved_system_is_not_taken_out_while_the_harness_holds_back_a_row_of_its_database_made(by_command: bool) {
    let (env, app) = on_disk();
    if by_command {
        as_before(&app, "site");
    }
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "tasks", "title": "任务", "public_read": true, "fields": [{ "name": "title", "title": "标题", "type": "text" }], "note": "t" }));
    let first = ok(&app, &b, "create_record", json!({ "collection": "tasks", "data": { "title": "一" }, "note": "t" }));
    publish_all(&app);
    let sys = site_in_its_own_database(&app, by_command);
    let other = cms_harness::db::Connection::open(env.join("systems/site/app.db")).unwrap();
    let past = cms_harness::owncoll::moved::TOP_ID + 1;
    other.execute("INSERT INTO tasks(id, title) VALUES (?1, '太大')", [past]).unwrap();
    let dir = out("held");
    let e = cms_harness::export::take_out(&app, &sys, &dir).await.err().unwrap();
    assert!(e.contains("没有放到网站上") && e.contains(&past.to_string()), "{e}");
    assert!(!dir.exists());
    other.execute("DELETE FROM tasks WHERE id = ?1", [past]).unwrap();
    drop(other);
    cms_harness::export::take_out(&app, &sys, &dir).await.unwrap();
    let db = cms_harness::db::Connection::open(dir.join("data/app.db")).unwrap();
    let ids: Vec<i64> = db.prepare("SELECT id FROM tasks ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(ids, [first["id"].as_i64().unwrap()]);
    // The numbering goes on from the records, not from the row that was there.
    let (next, seq): (i64, i64) = db.query_row("SELECT (SELECT next FROM _ids), (SELECT seq FROM sqlite_sequence WHERE name = 'tasks')", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(next < 1000 && seq == next - 1, "{next} {seq}");
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(env);
}

/// What `src/<file>` says, read from the source so a call or function added there and not to the documents fails here.
fn source(file: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file)).unwrap()
}

/// Every call a function's script can make: `db.query`, `signal`, … as the prelude in `src/func.rs` defines them.
fn host_calls() -> Vec<String> {
    let func = source("func.rs");
    let start = func.find("const PRELUDE: &str = r#\"").unwrap();
    let prelude = &func[start..start + func[start..].find("\"#;").unwrap()];
    let mut calls = vec![];
    for chunk in prelude.split("globalThis.").skip(1) {
        let name = chunk.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap();
        if name.starts_with("__") {
            continue;
        }
        let keys: Vec<String> = chunk
            .match_indices(": (")
            .filter_map(|(at, _)| {
                let key = chunk[..at].rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap();
                (!key.is_empty()).then(|| format!("{name}.{key}"))
            })
            .collect();
        if keys.is_empty() {
            calls.push(name.to_string());
        }
        calls.extend(keys);
    }
    calls
}

#[tokio::test]
async fn the_take_out_s_documents_say_every_call_every_template_function_and_every_limit() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1>", "note": "t" }));
    publish_all(&app);
    let dir = out("documents");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();

    let host = read(&dir, "HOST-API.md");
    let calls = host_calls();
    assert!(calls.len() > 40 && calls.contains(&"db.query".to_string()) && calls.contains(&"sql.many".to_string()), "{calls:?}");
    for call in &calls {
        assert!(host.contains(&format!("`{call}")), "HOST-API.md does not say what `{call}` does");
    }

    let templates = read(&dir, "TEMPLATES.md");
    let site = source("site.rs");
    let mut named = 0;
    for marker in ["env.add_function(\"", "env.add_filter(\""] {
        for (at, _) in site.match_indices(marker) {
            let name = &site[at + marker.len()..][..site[at + marker.len()..].find('"').unwrap()];
            named += 1;
            assert!(
                [format!("`{name}`"), format!("`{name}("), format!("| {name}")].iter().any(|said| templates.contains(said.as_str())),
                "TEMPLATES.md does not say what `{name}` does"
            );
        }
    }
    assert!(named >= 10);

    let interface = read(&dir, "INTERFACE.md");
    assert!(interface.contains("转成小写") && interface.contains("CSRF") && interface.contains("hc_member"), "how members sign in is said");
    assert!(interface.contains("## Webhook"), "what the webhooks sent is said");
    for doc in ["HOST-API.md", "TEMPLATES.md", "RULES.md", "CONTENT-API.md", "INTERFACE.md", "README.md"] {
        let text = read(&dir, doc);
        let unfilled = text.match_indices("{{").find(|(at, _)| {
            let inner = &text[at + 2..][..text[at + 2..].find("}}").unwrap_or(0)];
            inner.contains("::")
        });
        assert!(unfilled.is_none(), "{doc} names a limit it does not give: {}", &text[unfilled.unwrap().0..][..60]);
    }
    assert!(host.contains(&format!("{} 字节", 32 * 1024 * 1024)), "a limit is the number this program has");
    let _ = std::fs::remove_dir_all(dir);
}

fn out(what: &str) -> std::path::PathBuf {
    common::scratch::root().join(format!("hc-take-out-{what}-{:016x}", rand::random::<u64>()))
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

/// The review's scenarios, asked of the harness and then of `standalone/server.mjs` on the same take-out: an address
/// the harness refuses is refused by Node, and what both answer has the same status, type and body.
#[tokio::test]
async fn the_standalone_back_end_answers_only_what_the_harness_answered_and_in_the_same_shape() {
    if !has_node("the_standalone_back_end_answers_only_what_the_harness_answered_and_in_the_same_shape") {
        return;
    }
    let app = app();
    let b = builder();
    let fields = json!([{ "name": "item", "title": "货", "type": "text", "required": true, "index": true }, { "name": "note", "title": "备注", "type": "text" }, { "name": "qty", "title": "数量", "type": "number" }]);
    ok(&app, &b, "create_collection", json!({ "name": "orders", "title": "订单", "public_read": true, "fields": fields, "note": "t" }));
    ok(&app, &b, "create_collection", json!({ "name": "shop", "title": "店", "single": true, "public_read": true, "fields": [{ "name": "name", "title": "名字", "type": "text" }], "note": "t" }));
    let files = [
        ("index.html", "<h1>店</h1>"),
        // The last route as a hand may write it: the harness reads past the spaces and the `.js`.
        ("_server/routes.json", r#"[{"method":"POST","path":"/api/pay","fn":"pay"},{"method":"GET","path":"/api/a","fn":"a"},{"method":"GET","path":"/api/echo/:id","fn":"echo"},{"method":" get ","path":" /api/trim ","fn":" echo.js "}]"#),
        ("_server/_fn/echo.js", "export default (req) => ({ id: req.params.id })"),
        ("_server/_fn/pay.js", "export default () => { db.create('orders', { item: 'pay' }); return { paid: true }; }"),
        ("_server/interface.md", "- POST /api/pay：付款\n- GET /api/a：二\n- GET /api/echo/:id：回声\n- GET /api/trim：回声\n"),
        ("_server/_fn/_shared.js", "export const three = () => 3;"),
        ("_fn/_lib.js", "export const two = () => 2;"),
        ("_server/_fn/a.js", "import { two } from '../../_fn/_lib.js';\nexport default () => ({ two: two() });"),
        ("office/_fn/b.js", "import { three } from '../../_server/_fn/_shared.js';\nexport default () => ({ three: three() });"),
        ("_fn/_jobs/tick.js", "export default () => { db.create('orders', { item: 'tick' }); return 'ticked'; }"),
        ("_fn/str.js", "export default () => 'pong'"),
        ("_fn/hello.js", "export default () => reply(200, 'hello')"),
        ("_fn/gone.js", "export default () => reply(404)"),
        ("_fn/odd.js", "export default () => reply(99, { a: 1 })"),
        ("_fn/csv.js", "export default () => { db.create('orders', { item: 'csv' }); return reply(200, 'a,b\\n', { headers: { 'Content-Type': 'text/csv; charset=utf-8', 'Content-Disposition': 'attachment; filename=\"订单.csv\"' } }); }"),
        ("_fn/bad.js", "export default () => { db.create('orders', { item: 'bad' }); return reply(200, 'x', { headers: { 'X-Note': 'a\\nb' } }); }"),
        ("_fn/one.js", "export default () => db.get('orders', db.query('orders', { filter: { item: '空' } }).items[0].id)"),
        ("_fn/all.js", "export default () => db.query('orders', { sort: 'id', limit: 100 }).items.map((o) => [o.id, o.item, o.note, o.qty])"),
        ("_fn/cycle.js", "export default () => { const a = db.create('orders', { item: 'x' }); db.delete('orders', a); return [a, db.create('orders', { item: 'y' })]; }"),
        ("_fn/make.js", "export default (req) => db.create(req.body.c, req.body.data)"),
        // A module's own state: the harness makes the file afresh for every run.
        ("_fn/counter.js", "let n = 0;\nexport default () => ++n;"),
        // An imported name follows the binding of the file it comes from (a module's live binding), where it is not
        // a name of the function's own.
        ("_fn/_live.js", "export let n = 0;\nexport const up = () => { n += 1; };\nexport class Thing { constructor(v) { this.v = v ?? 1; } }\nexport const lib = { Thing };\nexport const tag = (parts, ...values) => parts.join('|') + ':' + values.join(',');\nexport default n;"),
        ("_fn/shadow.js", "import { n, up, Thing, lib, tag } from './_live.js';\nfunction f() { var n = 3; return n; }\nconst g = function n() { return typeof n; };\nclass C { m() { return n; } static s = () => n; }\nconst h = ({ n = 4 } = {}) => n;\nlet caught;\ntry { throw 8; } catch (n) { caught = n; }\nlet looped;\nfor (const n of [9]) looped = n;\nconst label = () => { n: for (;;) { break n; } return n; };\nexport default () => {\n  up();\n  const made = [new Thing(3).v, new lib.Thing().v, new (Thing)(5).v, (new Thing).v, new lib['Thing'](6).v, new (lib.Thing)(7).v]\n  const called = [tag`a${n}b${2}`, lib?.Thing?.name, tag?.(['p', 'q'], 1), lib.none?.() ?? 'none']\n  const before = n\n  up()\n  let wrote;\n  try { n = 5; } catch (e) { wrote = e.constructor.name; }\n  return { made, called, before, f: f(), g: g(), m: new C().m(), s: C.s(), h: h(), caught, looped, label: label(), wrote, obj: { n }, tpl: `${n}` };\n};"),
        ("_fn/live.js", "import first, { n, up } from './_live.js';\nimport * as all from './_live.js';\nexport default () => {\n  up();\n  const own = ((n) => n)(5);\n  { const n = 7; if (n !== 7) throw new Error('n'); }\n  return { n, kind: typeof n, own, first, all: all.n, later: (() => { up(); return n; })() };\n};"),
        // A file as a module may be written: a `#!` line, a `var` of a class's static block, two `export *` giving one
        // name, `import.meta`, a default export without a name.
        ("_fn/hashbang.js", "#!/usr/bin/env node\nexport default () => 'hb'"),
        ("_fn/staticvar.js", "import { n } from './_live.js';\nclass S { static { var n = 'static-var'; S.v = n; } }\nexport default () => [S.v, n];"),
        ("_fn/_a.js", "export const same = 1;\nexport const onlyA = 1;"),
        ("_fn/_b.js", "export const same = 2;\nexport const onlyB = 2;"),
        ("_fn/_ab.js", "export * from './_a.js';\nexport * from './_b.js';"),
        ("_fn/stars.js", "import * as ab from './_ab.js';\nexport default () => Object.keys(ab).sort();"),
        ("_fn/meta.js", "export default () => [typeof import.meta, import.meta.url ?? null]"),
        ("_fn/_anon.js", "export default function () { return 1; }"),
        ("_fn/_anonc.js", "export default class {}"),
        ("_fn/paren.js", "const n = 2;\nexport default ((req) => n + 1)\n"),
        ("_fn/anon.js", "import f from './_anon.js';\nimport C from './_anonc.js';\nexport default () => [f.name, C.name, f()];"),
        // TypeScript: a type imported as a type; a parameter property (more than types: written out, where this Node
        // can).
        ("_fn/_shape.ts", "export type Shape = { n: number };\nexport const real: number = 2;"),
        ("_fn/typed.ts", "import type { Shape } from './_shape.ts';\nimport { real, type Shape as Same } from './_shape.ts';\nexport default (): number => { const s: Shape = { n: 3 }; const t: Same = s; return t.n + real; };"),
        ("_fn/params.ts", "class P { constructor(public x: number) {} }\nexport default (): number => new P(3).x;"),
        ("_fn/undef.js", "export default () => reply(200, 'x', { headers: { 'Content-Type': 'text/plain', 'X-A': undefined } })"),
        ("_fn/size.js", "export default (req) => [req.raw.length, req.body.length]"),
        ("_fn/raw.js", "export default (req) => ({ body: req.body, raw: req.raw, bytes: [...req.bytes()] })"),
    ];
    for (path, content) in files {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    ok(&app, &b, "create_record", json!({ "collection": "orders", "data": { "item": "大", "qty": 9007199254740993u64 }, "note": "t" }));
    ok(&app, &b, "create_record", json!({ "collection": "orders", "data": { "item": "空" }, "note": "t" }));
    ok(&app, &b, "create_record", json!({ "collection": "shop", "data": { "name": "店" }, "note": "t" }));
    publish_all(&app);
    // A visitor's SVG, kept by a function: the harness only ever sends it as a download.
    let svg = cms_harness::media::store_file(&app.site(), "a.svg", b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>").unwrap();
    let dir = out("same-shape");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();

    // As text and parsed, the run holds it twice: past 32 MB, within the room the harness adds for a body.
    let big = format!("\"{}\"", "x".repeat(19 << 20));
    let past = "x".repeat((1 << 20) + 1);
    // (method, address, body, whether the whole answer is compared: else only its status, as for a refusal)
    let asks: Vec<(&str, String, &str, bool)> = vec![
        ("GET", "/_fn/pay".into(), "", false),
        ("POST", "/_fn/pay".into(), "{}", false),
        ("GET", "/_fn/_jobs/tick".into(), "", false),
        ("GET", "/_fn/_lib".into(), "", false),
        ("GET", "/_server/_fn/pay".into(), "", false),
        ("GET", "/_server/routes.json".into(), "", false),
        // Encoded slashes and another case of `_server`: never a way round the rules above, on any disk.
        ("GET", "/%2F_server/_fn/pay".into(), "", false),
        ("GET", "/_fn/%2F_jobs%2Ftick".into(), "", false),
        ("GET", "/_SERVER/_fn/pay".into(), "", false),
        ("POST", "/_SERVER/_fn/pay".into(), "{}", false),
        ("GET", "/a%zz".into(), "", false),
        ("GET", "/_fn/str%zz".into(), "", false),
        ("GET", "/api/a".into(), "", true),
        // A route takes its parts as data, decoded, a slash in them included.
        ("GET", "/api/echo/a%2Fb".into(), "", true),
        ("GET", "/api/trim".into(), "", true),
        ("GET", "/office/_fn/b".into(), "", true),
        ("GET", "/_fn/str".into(), "", true),
        ("GET", "/_fn/hello".into(), "", true),
        ("GET", "/_fn/gone".into(), "", true),
        ("GET", "/_fn/odd".into(), "", true),
        ("GET", "/_fn/csv".into(), "", true),
        ("GET", "/_fn/bad".into(), "", true),
        ("GET", "/_fn/one".into(), "", true),
        ("GET", "/_fn/cycle".into(), "", true),
        ("POST", "/_fn/make".into(), r#"{"c":"shop","data":{"name":"二"}}"#, true),
        ("POST", "/api/pay".into(), "{}", true),
        ("GET", "/_fn/counter".into(), "", true),
        ("GET", "/_fn/counter".into(), "", true),
        ("GET", "/_fn/live".into(), "", true),
        ("GET", "/_fn/shadow".into(), "", true),
        ("GET", "/_fn/hashbang".into(), "", true),
        ("GET", "/_fn/staticvar".into(), "", true),
        ("GET", "/_fn/stars".into(), "", true),
        ("GET", "/_fn/meta".into(), "", true),
        ("GET", "/_fn/anon".into(), "", true),
        ("GET", "/_fn/typed".into(), "", true),
        ("GET", "/_fn/paren".into(), "", true),
        ("GET", "/_fn/params".into(), "", true),
        ("GET", "/_fn/undef".into(), "", true),
        // A function takes a body of up to 20 MB, and has room for it; any other address answers as it would without
        // one.
        ("POST", "/_fn/size".into(), &big, true),
        ("POST", "/nothing".into(), &past, false),
        ("POST", "/".into(), &past, false),
        ("GET", svg.clone(), "", true),
        // The same file reached another way never comes as a page of the site.
        ("GET", svg.replacen("/uploads/", "/uploads%2F", 1), "", false),
        ("GET", svg.replacen("/uploads/", "/UPLOADS/", 1), "", false),
        // `ſ` is `s` to a Mac's disk.
        ("GET", svg.replacen("/uploads/", "/upload%C5%BF/", 1), "", false),
        ("GET", "/_fn/all".into(), "", true),
        // Last, as the harness's shield stops answering a client after a few of these: out of the folder, encoded
        // once or twice, refused before anything looks at the address.
        ("GET", "/_fn/..%2F..%2Fheld-back%2Fshop%2Fserver/x".into(), "", false),
        ("GET", "/_fn/%2e%2e%2F%2e%2e%2Fheld-back/x".into(), "", false),
        ("GET", "/_fn/%252e%252e%252f_server/x".into(), "", false),
        ("GET", "/api/echo/..%2Fx".into(), "", false),
        ("GET", svg.replacen("/uploads/", "/x/..%2Fuploads/", 1), "", false),
    ];
    // A body that is not UTF-8 is no text: `req.body` is null and `req.raw` empty, its bytes as they came. Asked
    // before the asks above, which end with what the shield stops answering after.
    let (odd, bom) = (&[0xff, 0xfe, b'a'][..], "\u{feff}{}".as_bytes());
    let raw = [in_harness(&app, "POST", "/_fn/raw", odd).await, in_harness(&app, "POST", "/_fn/raw", bom).await];
    let mut harness = vec![];
    for (method, path, body, _) in &asks {
        harness.push(in_harness(&app, method, path, body.as_bytes()).await);
    }
    let said = |a: &Answer| format!("{} {:?} {}", a.0, a.1.iter().map(|(k, v)| format!("{k}: {}", String::from_utf8_lossy(v))).collect::<Vec<_>>(), String::from_utf8_lossy(&a.2));
    let at = |path: &str| harness[asks.iter().position(|a| a.1 == path).unwrap()].clone();
    // What the harness did, so the comparison is of these scenarios.
    for refused in ["/_fn/pay", "/_fn/_jobs/tick", "/_fn/_lib", "/_server/_fn/pay", "/%2F_server/_fn/pay", "/_fn/%2F_jobs%2Ftick", "/_SERVER/_fn/pay"] {
        assert_eq!(at(refused).0, 404, "{refused}: {}", said(&at(refused)));
    }
    for refused in ["/_fn/..%2F..%2Fheld-back%2Fshop%2Fserver/x", "/_fn/%2e%2e%2F%2e%2e%2Fheld-back/x", "/_fn/%252e%252e%252f_server/x", "/api/echo/..%2Fx"] {
        assert_eq!(at(refused).0, 403, "{refused}: {}", said(&at(refused)));
    }
    let counted: Vec<_> = asks.iter().zip(&harness).filter(|(a, _)| a.1 == "/_fn/counter").map(|(_, h)| h.2.clone()).collect();
    assert_eq!(counted, [b"1".to_vec(), b"1".to_vec()], "a module is made afresh for every run");
    assert_eq!(serde_json::from_slice::<Value>(&at("/api/a").2).unwrap(), json!({ "two": 2 }));
    let shadow: Value = serde_json::from_slice(&at("/_fn/shadow").2).unwrap();
    assert_eq!((&shadow["made"], &shadow["called"]), (&json!([3, 1, 5, 1, 6, 7]), &json!(["a|b|:1,2", "Thing", "p|q:1", "none"])), "imported names after new, in a tagged template, before ?.: {shadow}");
    let edges: Vec<Value> = ["/_fn/hashbang", "/_fn/staticvar", "/_fn/stars", "/_fn/meta", "/_fn/anon", "/_fn/typed", "/_fn/paren", "/_fn/params"].iter().map(|p| serde_json::from_slice(&at(p).2).unwrap_or(Value::Null)).collect();
    assert_eq!(edges, [json!("hb"), json!(["static-var", 0]), json!(["onlyA", "onlyB"]), json!(["object", null]), json!(["default", "default", 1]), json!(5), json!(3), json!(3)], "the harness's answers");
    assert_eq!(serde_json::from_slice::<Value>(&at("/office/_fn/b").2).unwrap(), json!({ "three": 3 }));
    assert_eq!(header(&at("/_fn/csv"), "content-disposition"), Some("attachment; filename=\"订单.csv\"".as_bytes()));
    assert_eq!(at("/_fn/bad").0, 500, "{}", said(&at("/_fn/bad")));
    assert_eq!(header(&at(&svg), "content-disposition"), Some(&b"attachment"[..]), "{}", said(&at(&svg)));
    let items: Value = serde_json::from_slice(&at("/_fn/all").2).unwrap();
    let names: Vec<&str> = items.as_array().unwrap().iter().filter_map(|i| i[1].as_str()).collect();
    assert_eq!(names, ["大", "空", "csv", "y", "pay"], "nothing refused ran, what failed was undone: {items}");

    // What a disk that ignores case does with `/UPLOADS/`, made so on one that keeps it.
    let upper = dir.join("site/UPLOADS");
    if !upper.exists() {
        std::fs::create_dir_all(&upper).unwrap();
        let name = svg.rsplit('/').next().unwrap();
        std::fs::copy(dir.join("site/uploads").join(name), upper.join(name)).unwrap();
    }
    // Node 26 no longer writes out what is more than types (README.md says so): there the file fails.
    let writes_out = std::process::Command::new("node").args(["-e", "require('node:module').stripTypeScriptTypes('', { mode: 'transform' })"]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success());
    let server = Standalone::start(&dir);
    for ((method, path, body, whole), h) in asks.iter().zip(&harness) {
        let n = exchange_raw(server.port, method, path, body.as_bytes());
        let both = format!("{method} {path}\n  harness: {}\n  node:    {}", said(h), said(&n));
        if path == "/_fn/params" && !writes_out {
            assert_eq!(n.0, 500, "{both}");
            continue;
        }
        assert!(!header(&n, "content-type").is_some_and(|t| t.starts_with(b"image/svg")), "{both}");
        assert_eq!(n.0, h.0, "{both}");
        if !whole {
            continue;
        }
        for name in ["content-type", "content-disposition", "x-content-type-options"] {
            assert_eq!(header(&n, name), header(h, name), "{name} of {both}");
        }
        match header(h, "content-type").is_some_and(|t| t.windows(4).any(|w| w == b"json")) {
            true => assert_eq!(serde_json::from_slice::<Value>(&n.2).ok(), serde_json::from_slice::<Value>(&h.2).ok(), "{both}"),
            false => assert_eq!(n.2, h.2, "{both}"),
        }
    }
    for (body, h) in [odd, bom].into_iter().zip(&raw) {
        let n = exchange_raw(server.port, "POST", "/_fn/raw", body);
        assert_eq!((n.0, serde_json::from_slice::<Value>(&n.2).ok()), (h.0, serde_json::from_slice::<Value>(&h.2).ok()), "harness: {}\nnode: {}", said(h), said(&n));
    }
    assert_eq!(serde_json::from_slice::<Value>(&raw[0].2).unwrap()["body"], Value::Null, "{}", said(&raw[0]));
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_front_end_wrapped_into_an_end_loads_from_the_take_out_at_the_root_of_its_own_address() {
    if !has_node("a_front_end_wrapped_into_an_end_loads_from_the_take_out_at_the_root_of_its_own_address") {
        return;
    }
    let app = app();
    let page: &[u8] = b"<!doctype html><script type=\"module\" src=\"/assets/app.js\"></script><h1>shop</h1>";
    let script: &[u8] = b"document.title = 'shop';";
    ok(&app, &builder(), "wrap_project", json!({ "end": "shop", "title": "店", "zip_base64": zip_of(&[("index.html", page), ("assets/app.js", script)]), "note": "t" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<a href=\"/shop/\">店</a>", "note": "t" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/_fn/hi.js", "content": "export default () => ({ end: 'shop' })", "note": "t" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "office/_fn/b.js", "content": "export default () => ({ end: 'office' })", "note": "t" }));
    // What its script asks the back end for, and a picture a visitor sent: the harness left both at the root.
    for (path, content) in [
        ("_server/routes.json", r#"[{"method":"GET","path":"/api/stock","fn":"stock"}]"#),
        ("_server/_fn/stock.js", "export default () => ({ stock: 3 })"),
        ("_server/interface.md", "- GET /api/stock：库存\n"),
    ] {
        ok(&app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    let svg = cms_harness::media::store_file(&app.site(), "a.svg", b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>").unwrap();
    let dir = out("wrapped-end");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert_eq!(std::fs::read(dir.join("site/shop/index.html")).unwrap(), page, "its files go out byte for byte");
    let readme = read(&dir, "README.md");
    assert!(readme.contains("root /") && readme.contains("site/shop;"), "the README's lines for a static host put it at the root of its own address: {readme}");
    let block = &readme[readme.find("root /<拿出来的文件夹>/site/shop;").unwrap()..];
    assert!(block[..block.find("\n}").unwrap()].contains("location /uploads/ {"), "its own address answers the uploads too: {readme}");

    let server = Standalone::start(&dir);
    let shop = server.ends.iter().find(|(n, _)| n == "shop").unwrap_or_else(|| panic!("{:?}", server.ends)).1;
    let (s, text) = exchange(shop, "GET", "/", "");
    assert!(s == 200 && text.contains("src=\"/assets/app.js\""), "{s} {text}");
    let (s, js) = exchange(shop, "GET", "/assets/app.js", "");
    assert_eq!((s, js.as_bytes()), (200, script));
    assert_eq!(exchange(shop, "GET", "/_fn/hi", ""), (200, "{\"end\":\"shop\"}".into()), "on its own address, `/_fn/<name>` is its own function");
    assert_eq!(exchange(shop, "GET", "/api/stock", ""), (200, "{\"stock\":3}".into()), "and the routes answer as its script writes them");
    assert_eq!(exchange(shop, "GET", "/%2F..%2Foffice/_fn/b", "").0, 403, "another 端's function is not reached from here");
    let picture = exchange_raw(shop, "GET", &svg, b"");
    assert_eq!((picture.0, header(&picture, "content-disposition")), (200, Some(&b"attachment"[..])), "and the uploads, as the harness sent them");
    let moved = exchange_raw(server.port, "GET", "/shop/assets/app.js", b"");
    assert_eq!((moved.0, header(&moved, "location")), (302, Some(format!("http://localhost:{shop}/assets/app.js").as_bytes())), "on the site's own address, it says where it is");
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn one_request_cannot_stop_the_standalone_back_end() {
    if !has_node("one_request_cannot_stop_the_standalone_back_end") {
        return;
    }
    let app = app();
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "orders", "title": "订单", "public_read": true, "fields": [{ "name": "item", "title": "货", "type": "text" }], "note": "t" }));
    let files = [
        ("index.html", "<h1>店</h1>"),
        ("_server/server.json", r#"{"max_body_mb": 1, "run": {"time_ms": 1500}}"#),
        ("_server/routes.json", r#"[{"method":"GET","path":"/api/quick","fn":"quick","time_ms":300},{"method":"GET","path":"/api/spin","fn":"spin","time_ms":300},{"method":"GET","path":"/api/count-up","fn":"count_up","time_ms":300},{"method":"GET","path":"/api/hog","fn":"hog","time_ms":30000},{"method":"GET","path":"/api/long","fn":"long","time_ms":30000},{"method":"GET","path":"/api/huge","fn":"huge","time_ms":30000}]"#),
        ("_server/interface.md", "- GET /api/quick：快的\n- GET /api/spin：转圈\n- GET /api/count-up：数数\n- GET /api/hog：占内存\n- GET /api/long：占内存\n- GET /api/huge：占内存\n"),
        // One SQL statement that never ends: no script runs while it does.
        ("_server/_fn/count_up.js", "export default () => { db.create('orders', { item: 'count' }); return sql('WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) AS n FROM c'); }"),
        // A loop that never waits, as a visitor's input can make one: `?n=1` never reaches 0.
        ("_server/_fn/spin.js", "export default (req) => { db.create('orders', { item: 'spin' }); let n = Number(req.query.n); while (n !== 0) n -= 2; return 'spun'; }"),
        // Past their memory long before their time (the most a route may have, 30 s), however busy the machine is.
        ("_server/_fn/hog.js", "export default () => { db.create('orders', { item: 'hog' }); const a = []; while (true) a.push({ n: a.length, s: 'x'.repeat(64) + a.length }); }"),
        ("_server/_fn/long.js", "export default () => { db.create('orders', { item: 'long' }); const a = []; while (true) a.push(new Array(1 << 20).fill('x').join('')); }"),
        ("_server/_fn/huge.js", "export default () => { db.create('orders', { item: 'huge' }); return new Array(1e8).fill(0).length; }"),
        ("_server/_fn/quick.js", "export default async () => { db.create('orders', { item: 'quick' }); await new Promise((r) => setTimeout(r, 900)); return 'quick'; }"),
        ("_fn/slow.js", "export default async () => { await new Promise((r) => setTimeout(r, 900)); db.create('orders', { item: 'slow' }); return 'slow'; }"),
        ("_fn/hang.js", "export default () => { db.create('orders', { item: 'hang' }); return new Promise(() => {}); }"),
        ("_fn/late.js", "export default async () => { await new Promise((r) => setTimeout(r, 2500)); db.create('orders', { item: 'late' }); return 'late'; }"),
        ("_fn/loose.js", "export default () => { Promise.reject(new Error('没人等')); return 'ok'; }"),
        ("_fn/count.js", "export default () => db.query('orders', { limit: 100 }).items.map((o) => o.item)"),
    ];
    for (path, content) in files {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    let dir = out("guards");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let server = Standalone::start(&dir);
    if let Some(ip) = outward_ip() {
        assert!(std::net::TcpStream::connect_timeout(&(ip, server.port).into(), std::time::Duration::from_secs(1)).is_err(), "it answers this machine alone, not {ip}");
    }
    // Past the harness's 500 ms, within what server.json gives; past what the route gives.
    assert_eq!(exchange(server.port, "GET", "/_fn/slow", ""), (200, "\"slow\"".to_string()), "a run has the time server.json gives it");
    assert_eq!(exchange(server.port, "GET", "/api/quick", "").0, 500, "and a route's own time_ms is its limit");
    let started = std::time::Instant::now();
    assert_eq!(exchange(server.port, "GET", "/_fn/hang", "").0, 500, "a run that never ends is stopped at its time limit");
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(exchange(server.port, "GET", "/", "").0, 200, "and what comes after it is answered");
    assert_eq!(exchange(server.port, "GET", "/_fn/late", "").0, 500);
    assert_eq!(exchange(server.port, "GET", "/_fn/loose", ""), (200, "\"ok\"".to_string()), "a rejection nobody awaits does not end the process");
    let started = std::time::Instant::now();
    assert_eq!(exchange(server.port, "GET", "/api/spin?n=1", "").0, 500, "a run that never waits is stopped at its time too");
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(exchange(server.port, "GET", "/api/spin?n=4", ""), (200, "\"spun\"".to_string()), "and the next run has the database");
    assert_eq!(exchange(server.port, "GET", "/api/count-up", "").0, 500, "a run inside one SQL statement that never ends is stopped too");
    // The memory limit stopped them, not the time limit: the server says which.
    for f in ["/api/hog", "/api/long", "/api/huge"] {
        let before = server.said().len();
        assert_eq!(exchange(server.port, "GET", f, "").0, 500, "{f}: a run that fills its memory, or asks for it all at once, is stopped");
        let said = server.said()[before..].to_string();
        assert!(said.contains("：用掉的内存超过了上限（") && !said.contains("：运行超过了"), "{f}: by its memory, not its time: {said}");
    }
    assert_eq!(exchange(server.port, "GET", "/", "").0, 200, "and the server is still up");
    std::thread::sleep(std::time::Duration::from_millis(2000));
    let (s, items) = exchange(server.port, "GET", "/_fn/count", "");
    assert_eq!((s, serde_json::from_str::<Value>(&items).unwrap()), (200, json!(["spin", "slow"])), "what a stopped run wrote, before or after, is not kept");
    assert_eq!(exchange_raw(server.port, "POST", "/_fn/count", &vec![b'x'; 2 << 20]).0, 413, "a body over the limit is refused before it runs");
    assert_eq!(exchange(server.port, "GET", "/", "").0, 200, "still up");
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// A later Node may refuse an option a run process is started with ("bad option"). The server tries them at start:
/// a refused one is left out, functions are loaded the slower way without `--expose-internals`, and it says once
/// which way, and why.
#[tokio::test]
async fn a_node_that_refuses_an_option_still_runs_the_standalone_back_end() {
    if !has_node("a_node_that_refuses_an_option_still_runs_the_standalone_back_end") {
        return;
    }
    let app = app();
    let b = builder();
    for (path, content) in [("index.html", "<h1>店</h1>"), ("_fn/_two.js", "export const two = 2;"), ("_fn/three.js", "import { two } from './_two.js';\nexport default () => two + 1;")] {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    let dir = out("refused");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    // Its own options; then as a Node without `--expose-internals` and with one it does not know.
    let tries = [(None, "函数文件用 Node 自带的解析器载入"), (Some("--experimental-vm-modules --no-such-option --disable-warning=ExperimentalWarning"), "不接受 --no-such-option，函数文件改用 vm 的模块载入")];
    for (options, said) in tries {
        let server = Standalone::start_with(&dir, options);
        assert_eq!(exchange(server.port, "GET", "/_fn/three", ""), (200, "3".to_string()), "{options:?}");
        assert!(server.said().contains(said), "{options:?}: {}", server.said());
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A run past its memory ends the process it ran in, and that process is reused: the runs sent to it after that one
/// never began there, and go to the next process instead of failing with it.
#[tokio::test]
async fn a_run_past_its_memory_ends_no_other_run_in_the_standalone_back_end() {
    if !has_node("a_run_past_its_memory_ends_no_other_run_in_the_standalone_back_end") {
        return;
    }
    let app = app();
    let b = builder();
    let files = [
        ("index.html", "<h1>店</h1>"),
        // Past its memory long before its time, however busy the machine is.
        ("_server/server.json", r#"{"run": {"time_ms": 30000}}"#),
        ("_fn/hog.js", "export default () => { const a = []; while (true) a.push({ n: a.length, s: 'x'.repeat(64) + a.length }); }"),
        ("_fn/ok.js", "export default () => 'ok'"),
    ];
    for (path, content) in files {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    let dir = out("past-memory");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let server = Standalone::start(&dir);
    let port = server.port;
    let hog = std::thread::spawn(move || exchange(port, "GET", "/_fn/hog", "").0);
    std::thread::sleep(std::time::Duration::from_millis(20));
    let others: Vec<_> = (0..4).map(|_| std::thread::spawn(move || exchange(port, "GET", "/_fn/ok", ""))).collect();
    assert_eq!(hog.join().unwrap(), 500);
    for other in others {
        assert_eq!(other.join().unwrap(), (200, "\"ok\"".to_string()), "a run sent after it is not ended with it");
    }
    assert!(server.said().contains("hog.js：用掉的内存超过了上限（"), "{}", server.said());
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// A run pays only for what it did itself: one waiting on a process that another's run ended (stopped at its time,
/// holding too much after it) goes on to the next process, however many times that happens before its turn.
#[tokio::test]
async fn a_run_that_never_began_goes_on_whatever_ended_the_processes_before_it() {
    if !has_node("a_run_that_never_began_goes_on_whatever_ended_the_processes_before_it") {
        return;
    }
    let app = app();
    let b = builder();
    let files = [
        ("index.html", "<h1>店</h1>"),
        ("_server/server.json", r#"{"run": {"time_ms": 400}}"#),
        ("_fn/hang.js", "export default () => new Promise(() => {})"),
        ("_fn/mark.js", "export default () => 'ran'"),
    ];
    for (path, content) in files {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    let dir = out("never-began");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    // A function that imports 4 MB of code: its process holds more than it may keep after every run, and is replaced.
    std::fs::write(dir.join("back-end/_fn/_big.js"), format!("export const blob = '{}';", "x".repeat(4 << 20))).unwrap();
    std::fs::write(dir.join("back-end/_fn/big.js"), "import { blob } from './_big.js';\nexport default () => blob.length;").unwrap();
    let server = Standalone::start(&dir);
    let port = server.port;
    // Six runs stopped at their time, one after another, and three behind them.
    let ask = |path: &'static str, after: u64| {
        std::thread::sleep(std::time::Duration::from_millis(after));
        std::thread::spawn(move || exchange(port, "GET", path, ""))
    };
    let hangs: Vec<_> = (0..6).map(|_| ask("/_fn/hang", 15)).collect();
    let marks: Vec<_> = (0..3).map(|_| ask("/_fn/mark", 15)).collect();
    for hang in hangs {
        assert_eq!(hang.join().unwrap().0, 500);
    }
    for mark in marks {
        assert_eq!(mark.join().unwrap(), (200, "\"ran\"".to_string()), "a run behind six that were stopped:\n{}", server.said());
    }
    let bigs: Vec<_> = (0..9).map(|_| ask("/_fn/big", 5)).collect();
    for big in bigs {
        assert_eq!(big.join().unwrap(), (200, (4 << 20).to_string()), "a run behind others whose process was replaced after each:\n{}", server.said());
    }
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// A run process that cannot start (here a database that will not open) is tried a few times and then no more: the
/// functions answer 503, one line says why, and a request after the cause is gone runs.
#[tokio::test]
async fn a_run_process_that_cannot_start_is_tried_a_few_times_and_said_once() {
    if !has_node("a_run_process_that_cannot_start_is_tried_a_few_times_and_said_once") {
        return;
    }
    let app = app();
    let b = builder();
    for (path, content) in [("index.html", "<h1>店</h1>"), ("_fn/ok.js", "export default () => 'ok'")] {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    let dir = out("cannot-start");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let app_db = dir.join("data/app.db");
    let kept = std::fs::read(&app_db).ok();
    std::fs::write(&app_db, "这不是数据库").unwrap();
    let server = Standalone::start(&dir);
    let (status, body) = exchange(server.port, "GET", "/_fn/ok", "");
    assert_eq!((status, body.contains("现在跑不了")), (503, true), "{body}\n{}", server.said());
    assert_eq!(exchange(server.port, "GET", "/", "").0, 200, "the site is still there");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let said = server.said();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    assert_eq!(server.said(), said, "nothing more is started while no request comes");
    assert_eq!(said.matches("运行函数的进程起不来").count(), 1, "{said}");
    assert!(!said.contains("    at "), "no stack for each try: {said}");
    match kept {
        Some(bytes) => std::fs::write(&app_db, bytes).unwrap(),
        None => std::fs::remove_file(&app_db).unwrap(),
    }
    assert_eq!(exchange(server.port, "GET", "/_fn/ok", ""), (200, "\"ok\"".to_string()), "{}", server.said());
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// The ways a function in the Node back end could reach its run process (the review of round 5 found five), each
/// asked: none reaches it now. The context is not a wall against code written to get out (README.md says so), but
/// none of these needs a trick to be handed something of the process.
#[tokio::test]
async fn a_run_reaches_nothing_of_its_process_in_the_standalone_back_end() {
    if !has_node("a_run_reaches_nothing_of_its_process_in_the_standalone_back_end") {
        return;
    }
    let app = app();
    let b = builder();
    for (path, content) in [("index.html", "<h1>店</h1>"), ("_fn/_lib.js", "export const x = 1;"), ("_fn/ok.js", "export default () => 'ok'")] {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    let dir = out("reaches-nothing");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    // Written beside the take-out's own: the harness would refuse `import()` (and so would never have such a file).
    let reached = "const reached = (o) => { try { return typeof o.constructor.constructor('return process')() === 'object'; } catch { return false; } };\n";
    let probes = [
        ("esc_hc", "export default () => { try { return reached(__hc.ns('constructor')); } catch { return false; } };"),
        ("esc_get", "export default () => { try { return reached(__hc.done({}, ['constructor'])); } catch { return false; } };"),
        ("esc_bytes", "export default (req) => { let got = null; const set = Uint8Array.prototype.set; Uint8Array.prototype.set = function (from) { got = from; return set.apply(this, arguments); }; req.bytes(); return got !== null && reached(got); };"),
        ("esc_dyn", "export default async () => { try { await import('./_lib.js'); return 'imported'; } catch (e) { return reached(e); } };"),
        ("esc_stack", "export default () => { let leaked = false, tries = 0;\n  const dive = () => { try { dive(); } catch (e) { if (!leaked && tries < 2000) { tries++; try { crypto.randomUUID(); } catch (e2) { leaked = reached(e2); } } if (!leaked) throw e; } };\n  try { dive(); } catch {}\n  return leaked; };"),
        ("esc_inspect", "export default () => { Promise.reject({ [Symbol.for('nodejs.util.inspect.custom')](d, o, inspect) { if (reached(inspect)) inspect.constructor('return process')().stderr.write('REACHED THE PROCESS\\n'); return 'x'; } }); return false; };"),
    ];
    for (name, code) in probes {
        std::fs::write(dir.join(format!("back-end/_fn/{name}.js")), format!("{reached}{code}")).unwrap();
    }
    let server = Standalone::start(&dir);
    let mut open = vec![];
    for (name, _) in probes {
        let (status, body) = exchange(server.port, "POST", &format!("/_fn/{name}"), "{\"a\":1}");
        // `import()` is refused as the harness refuses it: before the run (500), or as it runs (an error of its own).
        if !(body == "false" || (name == "esc_dyn" && status == 500)) {
            open.push(format!("{name}: {status} {body}"));
        }
    }
    assert_eq!(exchange(server.port, "GET", "/_fn/ok", ""), (200, "\"ok\"".to_string()));
    if server.said().contains("REACHED THE PROCESS") {
        open.push("esc_inspect: its inspect function reached the process".into());
    }
    assert!(open.is_empty(), "reached the process:\n{}\n{}", open.join("\n"), server.said());
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// A run process that says what it should not (here code loaded ahead of it, `--require`, as a run that reached the
/// process could) is replaced: the server goes on, and so do the runs after it.
#[tokio::test]
async fn a_message_the_server_does_not_expect_from_a_run_process_ends_that_process_alone() {
    if !has_node("a_message_the_server_does_not_expect_from_a_run_process_ends_that_process_alone") {
        return;
    }
    let app = app();
    let b = builder();
    for (path, content) in [("index.html", "<h1>店</h1>"), ("_fn/ok.js", "export default () => 'ok'"), ("_fn/stray.js", "export default () => 'stray'")] {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    let dir = out("stray-message");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    // Once, by the first process sent `/_fn/stray`: four messages no run sends.
    let preload = dir.join("stray.cjs");
    std::fs::write(&preload, "process.on('message', (job) => {\n  if (!String(job?.file).endsWith('stray.js')) return;\n  try { require('node:fs').mkdirSync(__filename + '.once'); } catch { return; }\n  for (const m of [{ out: null }, 'start', { start: 'not this one' }, 42]) process.send(m);\n});\n").unwrap();
    let options = format!("--experimental-vm-modules --expose-internals --disable-warning=ExperimentalWarning --require={}", preload.display());
    let server = Standalone::start_with(&dir, Some(&options));
    let (status, _) = exchange(server.port, "GET", "/_fn/stray", "");
    assert!(status == 200 || status == 500, "{status}");
    for _ in 0..3 {
        assert_eq!(exchange(server.port, "GET", "/_fn/ok", ""), (200, "\"ok\"".to_string()), "{}", server.said());
    }
    assert_eq!(exchange(server.port, "GET", "/_fn/stray", ""), (200, "\"stray\"".to_string()), "{}", server.said());
    assert!(server.said().contains("不该有的消息"), "{}", server.said());
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// The harness runs every function in a context of its own: nothing a run leaves behind is there in the next. The
/// Node back end keeps its processes from one run to the next, and gives the same: each pair is a run that leaves
/// something and a run that looks for it, asked of both.
#[tokio::test]
async fn nothing_one_run_leaves_is_there_in_the_next_in_the_standalone_back_end() {
    if !has_node("nothing_one_run_leaves_is_there_in_the_next_in_the_standalone_back_end") {
        return;
    }
    let app = app();
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "orders", "title": "订单", "public_read": true, "fields": [{ "name": "item", "title": "货", "type": "text", "index": true }], "note": "t" }));
    // (what is left, the run that leaves it, the run that looks for it)
    let items = [
        ("a module's own state", "let n = 0;\nexport default () => ++n;", "let n = 0;\nexport default () => ++n;"),
        ("the state of a module it imports", "import { up } from './_state.js';\nexport default () => up();", "import { up } from './_state.js';\nexport default () => up();"),
        ("a global", "export default () => { globalThis.left = 1; return 'left'; }", "export default () => typeof left"),
        ("a built-in's prototype", "export default () => { Array.prototype.left = 1; return 'left'; }", "export default () => [].left ?? null"),
        ("the prototype of a value the host gave", "export default () => { Object.getPrototypeOf(sql('SELECT 1 AS one')).left = 1; return 'left'; }", "export default () => sql('SELECT 1 AS one').left ?? null"),
        // The harness has no timers: there the look waits for nothing, and the leaving starts nothing.
        (
            "a timer or a promise still waiting",
            "export default () => {\n  const late = () => db.create('orders', { item: 'late' });\n  if (typeof setTimeout === 'function') setTimeout(late, 20);\n  if (typeof Atomics === 'object' && typeof Atomics.waitAsync === 'function') Atomics.waitAsync(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20).value.then(late);\n  return 'left';\n}",
            "export default async () => {\n  if (typeof setTimeout === 'function') await new Promise((r) => setTimeout(r, 200));\n  return db.query('orders', { filter: { item: 'late' } }).total;\n}",
        ),
        ("a promise chain that never ends", "export default () => { (async () => { for (;;) await null; })(); return 'left'; }", "export default () => 'looked'"),
    ];
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<h1>店</h1>", "note": "t" }));
    // A long time limit: a run its process never began does not wait for it (the test's reads give up at 20 s).
    ok(&app, &b, "write_site_file", json!({ "path": "_server/server.json", "content": r#"{"run": {"time_ms": 30000}}"#, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/_state.js", "content": "let n = 0;\nexport const up = () => ++n;", "note": "t" }));
    for (i, (_, leave, look)) in items.iter().enumerate() {
        ok(&app, &b, "write_site_file", json!({ "path": format!("_fn/leave{i}.js"), "content": leave, "note": "t" }));
        ok(&app, &b, "write_site_file", json!({ "path": format!("_fn/look{i}.js"), "content": look, "note": "t" }));
    }
    publish_all(&app);
    let dir = out("afresh");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let server = Standalone::start(&dir);
    let mut differ = vec![];
    for (i, (what, _, _)) in items.iter().enumerate() {
        // A file left and looked at by the same code is one file, run twice.
        let leave = format!("/_fn/leave{i}");
        let look = if items[i].1 == items[i].2 { leave.clone() } else { format!("/_fn/look{i}") };
        let harness = [in_harness(&app, "GET", &leave, b"").await, in_harness(&app, "GET", &look, b"").await].map(|a| (a.0, String::from_utf8_lossy(&a.2).into_owned()));
        let node = [exchange(server.port, "GET", &leave, ""), exchange(server.port, "GET", &look, "")];
        assert_eq!(harness[0].0, 200, "{what}: {harness:?}");
        if node != harness {
            differ.push(format!("{what}:\n  harness: {harness:?}\n  node:    {node:?}"));
        }
    }
    assert!(differ.is_empty(), "left by one run, there in the next:\n{}", differ.join("\n"));
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// A run busy in a loop when its server alone is killed (`kill -9 <pid>`) does not go on holding the database.
#[tokio::test]
async fn a_run_ends_with_its_standalone_server_when_the_server_alone_is_killed() {
    if !has_node("a_run_ends_with_its_standalone_server_when_the_server_alone_is_killed") {
        return;
    }
    /// The processes of the runs, ended whatever the test found: none is left behind.
    struct Runs(Vec<String>);
    impl Drop for Runs {
        fn drop(&mut self) {
            for pid in &self.0 {
                let _ = std::process::Command::new("kill").args(["-9", pid]).status();
            }
        }
    }
    let app = app();
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "orders", "title": "订单", "public_read": true, "fields": [{ "name": "item", "title": "货", "type": "text" }], "note": "t" }));
    for (path, content) in [
        ("index.html", "<h1>店</h1>"),
        // Its own time limit is far off: only the server's end can end it.
        ("_server/server.json", r#"{"run": {"time_ms": 600000}}"#),
        ("_fn/spin.js", "export default () => { db.create('orders', { item: 'spin' }); for (;;); }"),
    ] {
        ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
    }
    publish_all(&app);
    let dir = out("orphan");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let mut server = Standalone::start(&dir);
    let port = server.port;
    std::thread::spawn(move || {
        use std::io::Write;
        let mut ask = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let _ = ask.write_all(b"GET /_fn/spin HTTP/1.1\r\nhost: localhost\r\n\r\n");
        let _ = std::io::Read::read(&mut ask, &mut [0; 64]);
    });
    let data = rusqlite::Connection::open(dir.join("data/collections.db")).unwrap();
    let held = |busy: u64| {
        data.busy_timeout(std::time::Duration::from_millis(busy)).unwrap();
        data.execute_batch("BEGIN IMMEDIATE; ROLLBACK").is_err()
    };
    let asked = std::time::Instant::now();
    while !held(0) {
        assert!(asked.elapsed() < std::time::Duration::from_secs(30), "the run never took the database");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let listed = std::process::Command::new("pgrep").args(["-P", &server.child.id().to_string()]).output().unwrap();
    let _runs = Runs(String::from_utf8_lossy(&listed.stdout).split_whitespace().map(String::from).collect());
    assert!(!_runs.0.is_empty(), "the runs' processes: {listed:?}");
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    assert!(!held(20_000), "the run went on holding the database after its server was killed");
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn nothing_of_a_held_back_file_is_printed_into_the_documents() {
    use std::os::unix::fs::PermissionsExt;
    let app = app();
    let page: &[u8] = b"<h1>shop</h1><script>fetch('/api/orders').then((r) => r.json());</script>";
    let server: &[u8] = b"const DB = 'postgres://shop:hunter2@db.internal/shop';\nfetch('/api/orders/sync', { method: 'POST', headers: { 'X-Key': 'sk_live_SECRETKEY' } });\n";
    ok(&app, &builder(), "wrap_project", json!({ "end": "shop", "title": "店", "zip_base64": zip_of(&[("index.html", page), ("server.js", server)]), "note": "t" }));
    publish_all(&app);
    let dir = out("held-back-docs");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert_eq!(std::fs::read(dir.join("held-back/shop/server.js")).unwrap(), server, "it goes out, held back");
    assert!(read(&dir, "INTERFACE.md").contains("/api/orders"), "what the page calls is still listed");
    for p in walk(&dir).iter().filter(|p| !p.contains("/held-back/")) {
        let text = String::from_utf8_lossy(&std::fs::read(p).unwrap()).into_owned();
        assert!(!text.contains("hunter2") && !text.contains("SECRETKEY") && !text.contains("/api/orders/sync"), "{p}");
    }
    for p in ["held-back", "held-back/shop/server.js"] {
        assert_eq!(std::fs::metadata(dir.join(p)).unwrap().permissions().mode() & 0o077, 0, "{p} is the owner's alone");
    }
    if has_node("nothing_of_a_held_back_file_is_printed_into_the_documents") {
        let server = Standalone::start(&dir);
        assert_eq!(exchange(server.port, "GET", "/_fn/..%2F..%2Fheld-back%2Fshop%2Fserver/x", "").0, 403, "nor run by the back end");
        drop(server);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_removed_field_s_old_values_stay_behind() {
    let app = app();
    let b = builder();
    let fields = json!([{ "name": "name", "title": "名字", "type": "text" }, { "name": "id_card", "title": "身份证", "type": "text" }]);
    ok(&app, &b, "create_collection", json!({ "name": "cards", "title": "卡", "public_read": true, "fields": fields, "note": "t" }));
    ok(&app, &b, "create_record", json!({ "collection": "cards", "data": { "name": "甲", "id_card": "110101199001011234" }, "note": "t" }));
    publish_all(&app);
    ok(&app, &b, "update_collection", json!({ "name": "cards", "note": "n", "remove_fields": ["id_card"], "confirm": 1 }));
    publish_all(&app);
    let dir = out("removed-field");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let cards = read(&dir, "data/collections/cards.json");
    assert!(cards.contains("甲") && !cards.contains("110101199001011234") && !cards.contains("id_card"), "{cards}");
    assert!(read(&dir, "README.md").contains("去掉的字段"), "the README says where those values are");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_collection_whose_definition_cannot_be_read_stops_the_take_out_with_its_name() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "笔记", "public_read": true, "fields": [{ "name": "text", "title": "内容", "type": "text" }], "note": "t" }));
    publish_all(&app);
    app.site().conn().execute_batch("UPDATE collections SET published = '{\"fields\": 5}' WHERE name = 'notes'").unwrap();
    let dir = out("unread-def");
    let e = cms_harness::export::take_out(&app, &app.site(), &dir).await.err().expect("refused");
    assert!(e.contains("notes"), "{e}");
    assert!(!dir.exists());
}

#[tokio::test]
async fn a_collection_named_sqlite_goes_out_beside_the_database_and_is_said() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({ "name": "sqlite_log", "title": "日志", "public_read": true, "fields": [{ "name": "msg", "title": "内容", "type": "text" }], "note": "t" }));
    ok(&app, &builder(), "create_record", json!({ "collection": "sqlite_log", "data": { "msg": "开了" }, "note": "t" }));
    publish_all(&app);
    let dir = out("sqlite-name");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert!(read(&dir, "data/collections/sqlite_log.json").contains("开了"));
    assert!(read(&dir, "README.md").contains("`sqlite_log`"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_stored_path_never_writes_outside_the_take_out() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1>", "note": "t" }));
    publish_all(&app);
    let outside = out("outside-target");
    for (i, path) in [format!("{}/_fn/x.js", outside.display()), format!("{}/page.html", outside.display())].iter().enumerate() {
        app.site().conn().execute_batch(&format!("INSERT INTO site_files(path, published) VALUES ('{path}', '\"export default () => 1\"')")).unwrap();
        let dir = out(&format!("absolute-{i}"));
        let e = cms_harness::export::take_out(&app, &app.site(), &dir).await.err().unwrap_or_else(|| panic!("{path} was taken out"));
        assert!(e.contains(path.as_str()), "{e}");
        assert!(!outside.exists() && !dir.exists());
        app.site().conn().execute_batch(&format!("DELETE FROM site_files WHERE path = '{path}'")).unwrap();
    }
}

#[tokio::test]
async fn two_files_whose_names_differ_only_in_case_stop_the_take_out_and_are_named() {
    let app = app();
    for path in ["notes/Plan.txt", "notes/plan.txt"] {
        ok(&app, &builder(), "write_site_file", json!({ "path": path, "content": path, "note": "t" }));
    }
    publish_all(&app);
    let dir = out("case");
    let e = cms_harness::export::take_out(&app, &app.site(), &dir).await.err().expect("refused: on a disk that ignores case one would overwrite the other");
    assert!(e.contains("notes/Plan.txt") && e.contains("notes/plan.txt"), "{e}");
}

#[tokio::test]
async fn what_a_stopped_take_out_left_is_swept_by_the_next() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1>", "note": "t" }));
    publish_all(&app);
    let dir = out("sweep");
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    let left = dir.with_file_name(format!(".{name}-0123456789abcdef.part"));
    let other = dir.with_file_name(format!(".{name}-notours.part"));
    let copy = app.data_dir.join(".take-out-0123456789abcdef.db");
    // Another take-out's, still going (from the command line, beside the server): touched a moment ago.
    let running = dir.with_file_name(format!(".{name}-fedcba9876543210.part"));
    let running_copy = app.data_dir.join(".take-out-fedcba9876543210.db");
    std::fs::create_dir_all(left.join("site")).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::create_dir_all(&running).unwrap();
    std::fs::write(&copy, "a whole copy of the database").unwrap();
    std::fs::write(&running_copy, "another take-out's copy").unwrap();
    let two_days_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 3600);
    for stale in [&left, &other, &copy] {
        std::fs::File::open(stale).unwrap().set_modified(two_days_ago).unwrap();
    }
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert!(!left.exists() && !copy.exists(), "swept, by their exact names");
    assert!(other.exists(), "what is not named so stays");
    assert!(running.exists() && running_copy.exists(), "what another take-out is still writing stays");
    let _ = std::fs::remove_dir_all(other);
    let _ = std::fs::remove_dir_all(running);
    let _ = std::fs::remove_file(running_copy);
    let _ = std::fs::remove_dir_all(dir);
}

/// Uploads go out typed as `media.rs` sends them: every extension it gives an address to, and only those.
#[test]
fn uploads_go_out_typed_as_the_harness_sends_them() {
    let media = source("media.rs");
    let arms = &media[media.find("fn content_type").unwrap()..];
    let arms = &arms[..arms.find("\n}\n").unwrap()];
    let mut said: Vec<(String, String)> = arms
        .lines()
        .filter_map(|l| {
            let (ext, kind) = l.trim().split_once(" => ")?;
            Some((ext.strip_prefix('"')?.strip_suffix('"')?.to_string(), kind.trim_end_matches(',').trim_matches('"').to_string()))
        })
        .collect();
    let downloads = &media[media.find("const DOWNLOADS").unwrap()..];
    let downloads = &downloads[downloads.find("= [").unwrap() + 3..downloads.find("];").unwrap()];
    said.extend(downloads.split(',').map(|e| (e.trim().trim_matches('"').to_string(), "application/octet-stream".to_string())));
    said.sort();
    let mut ours: Vec<(String, String)> = cms_harness::export::UPLOADS.iter().map(|(e, k)| (e.to_string(), k.to_string())).collect();
    ours.sort();
    assert_eq!(ours, said);
}

/// Uploads go out once, under `site/uploads/`: a language on a domain of its own does not get a copy a host would
/// serve as pages, and the README gives that domain's server the same lines as the site's.
#[tokio::test]
async fn uploads_stay_where_the_harness_sends_them_for_a_language_on_its_own_domain() {
    let app = app();
    ok(&app, &builder(), "set_site_settings", json!({ "note": "t", "languages": { "list": [{ "code": "zh", "name": "中文" }, { "code": "ja", "name": "日本語", "domain": "example.jp" }] } }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>店</h1>", "note": "t" }));
    publish_all(&app);
    let svg = cms_harness::media::store_file(&app.site(), "a.svg", b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>").unwrap();
    let dir = out("domain-uploads");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    assert!(dir.join("site/example.jp/index.html").is_file(), "the language is a site of its own");
    assert!(dir.join("site").join(svg.trim_start_matches('/')).is_file());
    assert!(!dir.join("site/example.jp").join(svg.trim_start_matches('/')).exists(), "no second copy under the domain");
    let readme = read(&dir, "README.md");
    assert!(readme.contains("`site/example.jp/`") && readme.contains("也要加上这一段"), "{readme}");
    if has_node("uploads_stay_where_the_harness_sends_them_for_a_language_on_its_own_domain") {
        let server = Standalone::start(&dir);
        let there = exchange_raw(server.port, "GET", &format!("/example.jp{svg}"), b"");
        assert!(!header(&there, "content-type").is_some_and(|t| t.starts_with(b"image/svg")), "{:?}", there.1);
        let here = exchange_raw(server.port, "GET", &svg, b"");
        assert_eq!((here.0, header(&here, "content-disposition")), (200, Some(&b"attachment"[..])));
        drop(server);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A page that came in as it was and was then changed by hand in the preview goes out with what the edits made of
/// it: its style sheet and marks, and the picture put in its place.
#[tokio::test]
async fn a_page_that_came_in_as_it_was_goes_out_with_its_hand_edits_and_their_picture() {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let app = app();
    let page = "<!doctype html><html><head><title>Old shop</title></head><body><h1>Hello</h1><img src=\"pic.png\" alt=\"old\"></body></html>";
    let png = {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(4, 3).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    ok(&app, &builder(), "wrap_project", json!({ "end": "", "zip_base64": zip_of(&[("index.html", page.as_bytes()), ("pic.png", png.as_slice())]), "note": "t" }));
    publish_all(&app);
    let s = admin_session(&app, "builder").await;
    // html head title body h1 img
    let (status, _, body) = post_form(&app, "/admin/canvas/style", Some(&s), &[("src", "index.html#5"), ("tag", "h1"), ("prop", "color"), ("value", "#123456")]).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    // A new picture in place of the old one, as the canvas's picture button sends it.
    let b = "XBOUNDARYX";
    let mut form = vec![];
    for (name, value) in [("src", "index.html#6"), ("mode", "replace"), ("csrf", s.1.as_str())] {
        form.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    form.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n").as_bytes());
    form.extend(&png);
    form.extend(format!("\r\n--{b}--\r\n").as_bytes());
    let req = axum::http::Request::post("/admin/canvas/image").header("content-type", format!("multipart/form-data; boundary={b}")).header("cookie", s.0.as_str());
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::from(form)).unwrap()).await.unwrap();
    let status = resp.status();
    let said = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned();
    assert_eq!(status, axum::http::StatusCode::OK, "{said}");
    publish_all(&app);
    let live = get_text(&app, "/").await;
    assert!(live.contains("data-hc-style=") && live.contains("color:#123456") && live.contains("/uploads/"), "{live}");
    let dir = out("hand-edited");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let out_page = read(&dir, "site/index.html");
    assert!(out_page.contains("<h1 data-hc-style=\"") && out_page.contains("color:#123456"), "the edits' sheet and marks go out: {out_page}");
    let picture = out_page.split("src=\"/uploads/").nth(1).and_then(|r| r.split('"').next()).unwrap_or_else(|| panic!("{out_page}"));
    assert!(dir.join("site/uploads").join(picture).is_file(), "and the picture it names: {picture}");
    let _ = std::fs::remove_dir_all(dir);
}

/// What a function writes is checked in Node as the harness checks it: a value the harness takes is kept the same
/// in both, one it refuses fails the run in both. Rich text with markup, which the harness cleans and Node has
/// nothing to clean with, is refused in Node: never kept as sent.
#[tokio::test]
async fn the_standalone_back_end_checks_what_a_function_writes_as_the_harness_does() {
    if !has_node("the_standalone_back_end_checks_what_a_function_writes_as_the_harness_does") {
        return;
    }
    let app = app();
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "tags", "title": "标签", "fields": [{ "name": "name", "title": "名", "type": "text" }], "note": "t" }));
    let fields = json!([
        { "name": "t", "title": "文", "type": "text" },
        { "name": "r", "title": "富", "type": "richtext" },
        { "name": "n", "title": "数", "type": "number" },
        { "name": "b", "title": "是", "type": "boolean" },
        { "name": "d", "title": "日", "type": "date" },
        { "name": "s", "title": "选", "type": "select", "options": ["a", "b"] },
        { "name": "ms", "title": "多选", "type": "select", "options": ["a", "b"], "multiple": true },
        { "name": "m", "title": "图", "type": "media" },
        { "name": "mm", "title": "多图", "type": "media", "multiple": true },
        { "name": "rel", "title": "标签", "type": "relation", "target": "tags" },
        { "name": "k", "title": "默认", "type": "text", "default": "本来" },
    ]);
    ok(&app, &b, "create_collection", json!({ "name": "things", "title": "东西", "fields": fields, "note": "t" }));
    let needs = json!([{ "name": "x", "title": "必", "type": "text", "required": true }, { "name": "y", "title": "必有默认", "type": "select", "options": ["a"], "required": true, "default": "a" }]);
    ok(&app, &b, "create_collection", json!({ "name": "needs", "title": "必填", "fields": needs, "note": "t" }));
    let put = "export default (req) => { const id = db.create(req.body.c, req.body.data); const o = db.get(req.body.c, id); for (const k of Object.keys(o)) if (k === 'id' || k.startsWith('_')) delete o[k]; return o; }";
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/put.js", "content": put, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/edit.js", "content": "export default (req) => { db.update('things', req.body.id, req.body.data); const o = db.get('things', req.body.id); return [o.t, o.r, o.s]; }", "note": "t" }));
    let tag = ok(&app, &b, "create_record", json!({ "collection": "tags", "data": { "name": "鼓" }, "note": "t" }))["id"].as_i64().unwrap();
    let old = ok(&app, &b, "create_record", json!({ "collection": "things", "data": { "t": "旧", "r": "<p>旧的</p>", "s": "a" }, "note": "t" }))["id"].as_i64().unwrap();
    publish_all(&app);
    let pic = cms_harness::media::store_file(&app.site(), "a.svg", b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>").unwrap();
    let dir = out("values");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();

    // (what is written, what the harness answers: 200 and the same in Node, 500 in both, or 0: rich text the harness
    // cleaned, refused in Node)
    let wide = "😀".repeat(100_000);
    let thing = |data: Value| json!({ "c": "things", "data": data });
    let rows: Vec<(&str, Value, u16)> = vec![
        ("put", thing(json!({ "t": "  前后有空格  ", "n": 3.5, "b": false, "d": "2024-02-29", "s": "a", "ms": ["a", "b"] })), 200),
        ("put", thing(json!({ "t": wide, "d": "2025-02-28T23:59:59Z" })), 200),
        ("put", thing(json!({ "r": "plain 中文" })), 200),
        ("put", thing(json!({ "r": "  lead and trail  " })), 200),
        ("put", thing(json!({ "r": "a\tb\nc\u{c}d\u{1}e" })), 200),
        ("put", thing(json!({ "r": "\"双\" '单' \u{feff}bom 行\u{2028}分" })), 200),
        ("put", thing(json!({ "r": "\u{feff}bom first" })), 0),
        ("put", thing(json!({ "r": "", "k": "给了" })), 200),
        ("put", thing(json!({ "r": null })), 200),
        ("put", thing(json!({ "m": pic, "mm": [pic, pic], "rel": tag })), 200),
        ("put", thing(json!({ "m": format!("{pic}?w=640") })), 200),
        ("put", thing(json!({ "m": "https://example.com/a.png" })), 200),
        ("put", thing(json!({ "t": 3 })), 500),
        ("put", thing(json!({ "t": "a\u{0}b" })), 500),
        ("put", thing(json!({ "t": format!("{wide}x") })), 500),
        ("put", thing(json!({ "r": 5 })), 500),
        ("put", thing(json!({ "n": "3" })), 500),
        ("put", thing(json!({ "b": 1 })), 500),
        ("put", thing(json!({ "d": "2025-02-30" })), 500),
        ("put", thing(json!({ "d": "2025-2-28" })), 500),
        ("put", thing(json!({ "d": "2025-02-28T24:00:00Z" })), 500),
        ("put", thing(json!({ "d": "2025-02-28 10:00:00Z" })), 500),
        ("put", thing(json!({ "s": "c" })), 500),
        ("put", thing(json!({ "ms": ["a", "a"] })), 500),
        ("put", thing(json!({ "ms": "a" })), 500),
        ("put", thing(json!({ "m": "/uploads/0123456789abcdef0123456789abcdef.svg" })), 500),
        ("put", thing(json!({ "m": "/uploads/../x.svg" })), 500),
        ("put", thing(json!({ "m": "/elsewhere/a.svg" })), 500),
        ("put", thing(json!({ "rel": 0 })), 500),
        ("put", thing(json!({ "rel": 999_999 })), 500),
        ("put", thing(json!({ "rel": tag.to_string() })), 500),
        ("put", thing(json!({ "nope": 1 })), 500),
        ("put", json!({ "c": "needs", "data": {} }), 500),
        ("put", json!({ "c": "needs", "data": { "x": "" } }), 500),
        ("put", json!({ "c": "needs", "data": { "x": "有" } }), 200),
        ("put", thing(json!({ "r": "<p>hi</p>" })), 0),
        ("put", thing(json!({ "r": "a & b" })), 0),
        ("put", thing(json!({ "r": "1 > 0" })), 0),
        ("put", thing(json!({ "r": "x<script>alert(1)</script>" })), 0),
        ("put", thing(json!({ "r": "a\r\nb" })), 0),
        ("put", thing(json!({ "r": "不\u{a0}断" })), 0),
        // What a record already holds is not refused when another field changes.
        ("edit", json!({ "id": old, "data": { "t": "新" } }), 200),
        ("edit", json!({ "id": old, "data": { "s": "z" } }), 500),
        ("edit", json!({ "id": old, "data": { "r": "<b>x</b>" } }), 0),
    ];
    let mut harness = vec![];
    for (f, body, _) in &rows {
        harness.push(in_harness(&app, "POST", &format!("/_fn/{f}"), body.to_string().as_bytes()).await);
    }
    let server = Standalone::start(&dir);
    for ((f, body, want), h) in rows.iter().zip(&harness) {
        let n = exchange_raw(server.port, "POST", &format!("/_fn/{f}"), body.to_string().as_bytes());
        let (hv, nv) = (serde_json::from_slice::<Value>(&h.2).ok(), serde_json::from_slice::<Value>(&n.2).ok());
        let both = format!("{f} {}\n  harness: {} {hv:?}\n  node:    {} {nv:?}", body.to_string().chars().take(200).collect::<String>(), h.0, n.0);
        match want {
            0 => {
                assert_eq!(h.0, 200, "{both}");
                assert_eq!(n.0, 500, "{both}");
            }
            _ => {
                assert_eq!((h.0, n.0), (*want, *want), "{both}");
                assert_eq!(nv, hv, "{both}");
            }
        }
    }
    // A collection changed while the server runs (an option added) is checked as it is now, in the processes already
    // started; and a function file edited to the same size, its time set back, is read again.
    let c = cms_harness::db::Connection::open(dir.join("data/collections.db")).unwrap();
    let def: String = c.query_row("SELECT definition FROM _collections WHERE name = 'things'", [], |r| r.get(0)).unwrap();
    let mut def: Value = serde_json::from_str(&def).unwrap();
    def["fields"].as_array_mut().unwrap().iter_mut().find(|f| f["name"] == "s").unwrap()["options"] = json!(["a", "b", "c"]);
    c.execute("UPDATE _collections SET definition = ?1 WHERE name = 'things'", [def.to_string()]).unwrap();
    drop(c);
    let added = exchange_raw(server.port, "POST", "/_fn/put", thing(json!({ "s": "c" })).to_string().as_bytes());
    assert_eq!(added.0, 200, "an option added while the server runs: {}", String::from_utf8_lossy(&added.2));
    let same = dir.join("back-end/_fn/same.js");
    std::fs::write(&same, "export default () => 'one'").unwrap();
    let at = std::fs::metadata(&same).unwrap().modified().unwrap();
    assert_eq!(exchange(server.port, "GET", "/_fn/same", ""), (200, "\"one\"".into()));
    // Past a tick of the clock a file's change time is kept in (a few milliseconds on Linux).
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::write(&same, "export default () => 'two'").unwrap();
    std::fs::File::options().write(true).open(&same).unwrap().set_modified(at).unwrap();
    assert_eq!(exchange(server.port, "GET", "/_fn/same", ""), (200, "\"two\"".into()), "a file edited to the same size and time");
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// A port it cannot listen on ends it, and it says which: never half up, with the site answering and an end not.
#[tokio::test]
async fn the_standalone_back_end_ends_when_it_cannot_listen_and_says_where() {
    use std::io::Read;
    if !has_node("the_standalone_back_end_ends_when_it_cannot_listen_and_says_where") {
        return;
    }
    let app = app();
    ok(&app, &builder(), "wrap_project", json!({ "end": "shop", "title": "店", "zip_base64": zip_of(&[("index.html", b"<h1>shop</h1>")]), "note": "t" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>店</h1>", "note": "t" }));
    publish_all(&app);
    let dir = out("taken-port");
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let mut child = std::process::Command::new("node")
        .arg(dir.join("standalone/server.mjs"))
        .arg(port.to_string())
        .current_dir(std::env::temp_dir())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let ended = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if std::time::Instant::now() > deadline {
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let _ = child.kill();
    let mut said = String::new();
    child.stderr.take().unwrap().read_to_string(&mut said).unwrap();
    let _ = child.wait();
    drop(taken);
    let _ = std::fs::remove_dir_all(dir);
    assert!(ended.is_some_and(|s| !s.success()), "it ends, as a failure: {ended:?} {said}");
    assert!(said.contains(&format!(":{port}")), "and says which address: {said}");
}

/// The command line's own target is a bare name in the folder it runs in: what a stopped take-out left beside it is
/// swept there too.
#[tokio::test]
async fn what_a_stopped_take_out_left_beside_a_relative_target_is_swept() {
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": "<h1>首页</h1>", "note": "t" }));
    publish_all(&app);
    // In the folder the tests run in (the package's): a name of its own, taken away below.
    let name = format!("hc-take-out-relative-{:016x}", rand::random::<u64>());
    let dir = std::path::PathBuf::from(&name);
    let left = std::path::PathBuf::from(format!(".{name}-0123456789abcdef.part"));
    std::fs::create_dir_all(left.join("site")).unwrap();
    std::fs::File::open(&left).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 3600)).unwrap();
    let done = cms_harness::export::take_out(&app, &app.site(), &dir).await;
    let swept = !left.exists();
    let _ = std::fs::remove_dir_all(&left);
    let _ = std::fs::remove_dir_all(&dir);
    done.unwrap();
    assert!(swept, "swept beside a relative target");
}

/// A sample site of `tests/fixtures/existing` as a person hands it over: a stored one as its folder holds it, less
/// what describes the fixture; the export as `generate.mjs` writes its `site/` (small preset).
fn sample_site(name: &str) -> Vec<(String, Vec<u8>)> {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/existing");
    let made = out("sample-export");
    let root = if name == "export" {
        let ran = std::process::Command::new("node").arg(fixtures.join("export/generate.mjs")).arg("--out").arg(&made).output().unwrap();
        assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
        made.join("site")
    } else {
        fixtures.join(name)
    };
    let about = ["README.md", "record.mjs", "journey.json", "browser.json", "EXPECTED-ADMIN.json", "front.sha256"];
    let mut files: Vec<(String, Vec<u8>)> = walk(&root)
        .into_iter()
        .map(|p| (std::path::Path::new(&p).strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read(&p).unwrap()))
        .filter(|(rel, _)| !about.contains(&rel.as_str()))
        .collect();
    files.sort();
    let _ = std::fs::remove_dir_all(made);
    files
}

/// What a function can do, put into each sample site as its builder would: the site's own SQLite table (`sql`), a
/// collection (`db.*`), `reply` with a status, headers, a cookie and a redirect, a thrown error, a job a timer runs,
/// a route with a part of its address as data, and the export's inquiry form answered at the address it posts to.
const KIT: &[(&str, &str)] = &[
    ("_server/server.json", r#"{"max_body_mb": 1, "run": {"time_ms": 30000}}"#),
    ("_server/migrations/001-kit.sql", "CREATE TABLE kit_log(id INTEGER PRIMARY KEY, what TEXT NOT NULL, n INTEGER NOT NULL);"),
    ("_fn/kit_sql.js", "export default (req) => {\n  if (req.method === 'POST') sql.run('INSERT INTO kit_log(what, n) VALUES (?, ?)', [String(req.body?.what ?? ''), Number(req.body?.n ?? 0)]);\n  return { rows: sql('SELECT what, n FROM kit_log ORDER BY id'), count: sql.one('SELECT count(*) AS n FROM kit_log').n };\n};"),
    ("_fn/kit_db.js", "export default (req) => {\n  if (req.method === 'POST') db.create('jots', req.body);\n  const list = db.query('jots', { filter: { n: { gte: 1 } }, sort: '-n', limit: 2, offset: Number(req.query.offset ?? 0) });\n  return { total: list.total, more: list.more, items: list.items.map((r) => [r.id, r.title, r.n, r._version]), first: list.items[0] ? db.get('jots', list.items[0].id).title : null };\n};"),
    ("_fn/kit_reply.js", "export default (req) => req.query.go\n  ? reply(303, null, { headers: { Location: '/?from=kit' } })\n  : reply(201, { made: true }, { headers: { 'Cache-Control': 'max-age=60', 'Set-Cookie': 'kit=1; Path=/; HttpOnly; SameSite=Lax', 'X-Kit': 'yes' } });"),
    ("_fn/kit_throw.js", "export default () => {\n  sql.run(\"INSERT INTO kit_log(what, n) VALUES ('thrown', 0)\");\n  db.create('jots', { title: 'thrown', n: 9 });\n  throw new Error('坏了');\n};"),
    ("_fn/_jobs/kit_tick.js", "export default (req) => { sql.run('INSERT INTO kit_log(what, n) VALUES (?, ?)', ['tick: ' + req.method, 1]); return 'ticked'; };"),
    // Numbers bound into SQL as the harness binds them; a statement that ends the run's transaction.
    ("_server/migrations/002-kit.sql", "CREATE TABLE kit_t(id INTEGER PRIMARY KEY, v TEXT);\nCREATE TABLE kit_u(id INTEGER PRIMARY KEY, v TEXT UNIQUE);"),
    ("_fn/kit_types.js", "export default () => {\n  sql.run('DELETE FROM kit_t');\n  for (const v of [5, -0, 2 ** 53, 2 ** 53 + 2, 1e21, 1e300, 0.5, NaN, Infinity, true]) sql.run('INSERT INTO kit_t(v) VALUES (?)', [v]);\n  return [sql('SELECT v, typeof(v) AS t FROM kit_t ORDER BY id'), sql.one(\"SELECT 'a' || ? AS c, json_object('n', ?) AS j, typeof(? + 0) AS p, ? / 2 AS h, typeof(?) AS big, typeof(?) AS low, typeof(?) AS top\", [5, 5, 7, 5, 2 ** 63, -(2 ** 63), 2 ** 63 - 1024])];\n};"),
    ("_fn/kit_rollback.js", "export default () => {\n  sql.run(\"INSERT OR IGNORE INTO kit_u(v) VALUES ('a')\");\n  const said = [];\n  try { sql.run(\"INSERT OR ROLLBACK INTO kit_u(v) VALUES ('a')\"); } catch { said.push('refused'); }\n  try { sql.run(\"INSERT INTO kit_u(v) VALUES ('after')\"); } catch { said.push('then refused'); }\n  return said;\n};"),
    // What `sql` refuses and says, a BLOB, and an answer's keys in the order the harness writes them (compared as bytes).
    ("_fn/kit_said.js", r#"export default () => {
  const said = (f) => { try { f(); return 'ran'; } catch (e) { return e.message; } };
  return {
    z: [
      said(() => sql('SELECT 1; SELECT 2')),
      said(() => sql("SELECT ';' AS s;;")),
      said(() => sql('PRAGMA user_version')),
      said(() => sql('select * from _HC_migrations')),
      said(() => sql('CREATE TABLE x(a)')),
      said(() => sql('SELECT ?', 5)),
      said(() => sql('SELECT * FROM nowhere')),
      said(() => sql('WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 1001) SELECT n FROM c')),
      said(() => sql.many('INSERT INTO kit_t(v) VALUES (?)', [[1], 2])),
      said(() => sql.many('INSERT INTO kit_t(v) VALUES (?)', 3)),
      said(() => sql.many('INSERT INTO nowhere(v) VALUES (?)', [[1]])),
      said(() => sql.many('INSERT INTO nowhere(v) VALUES (?)', [])),
      said(() => sql('SELECT ? AS a, ? AS b', [1])),
      said(() => sql('SELECT 1 AS a', [1])),
      said(() => sql('SELECT 1 AS a$b, ? AS "?", :x AS x', [1, 2])),
      said(() => sql('SELECT ?2 AS a, ? AS b, :x AS c, ?2 AS d, @y AS e, :x AS f', [1, 2, 3, 4, 5])),
    ],
    blob: sql.one("SELECT x'0102' AS b, 1 AS a"),
    nums: [1e21, 1e20, 2 ** 64, 2 ** 64 - 2048, 2 ** 63, -(2 ** 63), -(2 ** 63) - 2048, -(2 ** 64), 1e300, 0.1, -0, 2 ** 60, 1e-7, 5e-324, -1.5e-10, 123456.789, 1e-6, 2.5e-6, 9.9e-6, 1e-5, 1e-4, 2 ** 52 + 0.5, 1e15, 1e16, 1e17, -2.5e-6],
    'é': 2, B: 3, '😀': 4, 'ｱ': 5, a: { y: 1, x: [{ d: 1, c: 2 }] },
  };
};"#),
    // The order of keys a function is given: a row, the body, the query, a record.
    ("_fn/kit_keys.js", "export default (req) => [Object.keys(sql.one('SELECT 2 AS b, 1 AS a, 3 AS \"é\", 4 AS B')), Object.keys(req.body), Object.keys(req.query), Object.keys(db.query('jots', { limit: 1 }).items[0] ?? {}), Object.keys(db.get('jots', db.query('jots', { limit: 1 }).items[0].id))]"),
    // JSON as deep as the harness reads it, in a body and in an answer.
    ("_fn/kit_deep.js", "export default (req) => {\n  const n = Number(req.query.n ?? 0);\n  let v = 0;\n  for (let i = 0; i < n; i++) v = [v];\n  return n ? v : [req.body === null, Array.isArray(req.body)];\n};"),
    ("_fn/kit_rows.js", "export default () => sql('SELECT v FROM kit_u ORDER BY id').map((r) => r.v)"),
    // What a run's context holds: the harness's globals, name for name, and the four of them JavaScript has not.
    ("_fn/kit_globals.js", "export default async () => {\n  const ticked = await new Promise((r) => queueMicrotask(() => r('micro')));\n  const failed = (f) => { try { f(); return false; } catch { return true; } };\n  return {\n    names: Object.getOwnPropertyNames(globalThis).sort(),\n    atomics: Object.getOwnPropertyNames(Atomics).sort(),\n    ticked,\n    performance: [Object.getOwnPropertyNames(performance).sort(), typeof performance.now(), typeof performance.timeOrigin],\n    b64: [atob('aGk='), atob('aGk'), atob(' aG k= '), btoa('hi'), btoa(1), atob(null).length, atob('AAEC/w==').split('').map((c) => c.charCodeAt(0))],\n    refused: [failed(() => atob('a b=')), failed(() => atob('*')), failed(() => btoa('中')), failed(() => atob()), failed(() => queueMicrotask(1))],\n    hidden: ['atob', 'btoa', 'performance', 'queueMicrotask'].map((k) => Object.getOwnPropertyDescriptor(globalThis, k).enumerable),\n  };\n};"),
    ("_server/_fn/kit_route.js", "export default (req) => ({ what: req.params.what, path: req.path })"),
    ("_server/_fn/inquiry.js", "export default (req) => {\n  const b = req.body ?? {};\n  const missing = ['name', 'email', 'message'].filter((k) => !String(b[k] ?? '').trim());\n  if (missing.length) return reply(400, { error: '请填好：' + missing.join('、') });\n  sql.run('INSERT INTO kit_log(what, n) VALUES (?, ?)', ['inquiry: ' + b.name, String(b.message).length]);\n  return reply(303, null, { headers: { Location: '/contact.html?sent=1' } });\n};"),
];
const KIT_ROUTES: &str = r#"[{"method":"POST","path":"/inquiry.php","fn":"inquiry"},{"method":"GET","path":"/api/kit/:what","fn":"kit_route"}]"#;

/// An address as a client sends it: a site file's path with what is not plain in a URL escaped.
fn url_of(path: &str) -> String {
    let mut out = String::from("/");
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// What of two answers to one request differs, in the parts a client acts on: the status, the type, how it may be
/// kept, where it sends the client, the cookies it sets (names and flags) and the body. Nothing when they agree.
fn differs(method: &str, h: &Answer, n: &Answer) -> Option<String> {
    let text = |v: Option<&[u8]>| v.map(|v| String::from_utf8_lossy(v).into_owned());
    let cookies = |a: &Answer| -> Vec<String> {
        let mut all: Vec<String> = a
            .1
            .iter()
            .filter(|(k, _)| k == "set-cookie")
            .map(|(_, v)| {
                let v = String::from_utf8_lossy(v);
                let mut parts = v.split(';').map(str::trim);
                let name = parts.next().unwrap_or("").split('=').next().unwrap_or("").to_string();
                let mut flags: Vec<String> = parts.map(|f| f.to_ascii_lowercase()).map(|f| if f.starts_with("expires=") || f.starts_with("max-age=") { f.split('=').next().unwrap().to_string() } else { f }).collect();
                flags.sort();
                format!("{name}; {}", flags.join("; "))
            })
            .collect();
        all.sort();
        all
    };
    if h.0 != n.0 {
        return Some(format!("status {} / {}", h.0, n.0));
    }
    for name in ["content-type", "cache-control", "location"] {
        if text(header(h, name)) != text(header(n, name)) {
            return Some(format!("{name} {:?} / {:?}", text(header(h, name)), text(header(n, name))));
        }
    }
    if cookies(h) != cookies(n) {
        return Some(format!("cookies {:?} / {:?}", cookies(h), cookies(n)));
    }
    // A HEAD's answer has no body on the wire: the harness asked in its own process may still hold one.
    if method == "HEAD" {
        return None;
    }
    let json = |a: &Answer| header(a, "content-type").is_some_and(|t| t.windows(4).any(|w| w == b"json")).then(|| serde_json::from_slice::<Value>(&a.2).ok()).flatten();
    // The one part of a page left out on purpose: the link only the harness's shield answers, which stayed with it
    // (the take-out takes it out of the pages it draws).
    let untrapped = |b: &[u8]| -> Vec<u8> {
        let page = String::from_utf8_lossy(b);
        match page.find("<a href=\"/_hc/t/").and_then(|i| page[i..].find("</a>").map(|j| (i, i + j + 4))) {
            Some((from, to)) => format!("{}{}", &page[..from], &page[to..]).into_bytes(),
            None => b.to_vec(),
        }
    };
    let same = match (json(h), json(n)) {
        (Some(a), Some(b)) => a == b,
        _ if header(h, "content-type").is_some_and(|t| t.starts_with(b"text/html")) => untrapped(&h.2) == n.2,
        _ => h.2 == n.2,
    };
    let cut = |b: &[u8]| String::from_utf8_lossy(&b[..b.len().min(160)]).into_owned();
    (!same).then(|| format!("body {:?} / {:?}", cut(&h.2), cut(&n.2)))
}

/// Leaving loses nothing: each sample site of `tests/fixtures/existing` wrapped into a harness as it came, given what
/// a function can do, published and taken out; then the same requests, in the same order, to the harness and to
/// `standalone/server.mjs` on the take-out: every page and file the site has (published or held back), with and
/// without a trailing slash, with a query, as a HEAD, a range of its largest file, addresses that are not there or
/// that step round the rules; the content API for each list recognized; each form (a good post, a bad one, a too
/// large one); the functions. Each answer is compared in what a client acts on (`differs`).
#[tokio::test]
async fn leaving_loses_nothing_on_the_sample_sites() {
    const TEST: &str = "leaving_loses_nothing_on_the_sample_sites";
    if !has_node(TEST) {
        return;
    }
    let (mut found, mut seen_said) = (vec![], vec![false; SAID_DIFFERENT.len()]);
    for site in ["shop", "clinic", "notes", "export"] {
        let app = app();
        // One client asking for every file of a site is a crawler to the shield, which stayed with the harness.
        app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
        let b = builder();
        let wrapped = recognized(&app, "", ok(&app, &b, "wrap_project", json!({ "end": "", "zip_base64": zip_of(&sample_site(site).iter().map(|(p, d)| (p.as_str(), d.as_slice())).collect::<Vec<_>>()), "note": "原样包进来" })));
        assert!(wrapped["written"].as_u64().unwrap() > 0, "{site}: {wrapped}");
        for (path, content) in KIT {
            ok(&app, &b, "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
        }
        write_routes(&app, "", KIT_ROUTES);
        let fields = json!([{ "name": "title", "title": "标题", "type": "text", "required": true, "index": true }, { "name": "n", "title": "数", "type": "number", "index": true }]);
        ok(&app, &b, "create_collection", json!({ "name": "jots", "title": "随记", "read": "public", "create": "public", "fields": fields, "note": "t" }));
        for (title, n) in [("一", 1), ("二", 2), ("零", 0)] {
            ok(&app, &b, "create_record", json!({ "collection": "jots", "data": { "title": title, "n": n }, "note": "t" }));
        }
        ok(&app, &b, "set_timer", json!({ "name": "kit", "path": "/_fn/_jobs/kit_tick", "every_minutes": 1, "note": "t" }));
        publish_all(&app);
        // The timer's job, run once by the harness before the site leaves: its first look marks when it is due.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let a = app.clone();
        let ran = tokio::task::spawn_blocking(move || [cms_harness::timers::run_due(&a, now), cms_harness::timers::run_due(&a, now + 600)]).await.unwrap();
        assert_eq!(ran, [0, 1], "{site}: the job ran once");
        let dir = out(&format!("sample-{site}"));
        cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();

        // Every file the harness holds for the site, and every file the take-out serves.
        let mut paths: Vec<String> = {
            let conn = app.conn();
            let mut s = conn.prepare("SELECT path FROM site_files WHERE published IS NOT NULL ORDER BY path").unwrap();
            s.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
        };
        let served = dir.join("site");
        paths.extend(walk(&served).into_iter().map(|p| std::path::Path::new(&p).strip_prefix(&served).unwrap().to_string_lossy().replace('\\', "/")));
        paths.sort();
        paths.dedup();
        type Ask = (&'static str, String, Vec<(&'static str, String)>, Vec<u8>);
        let get = |path: String| -> Ask { ("GET", path, vec![], vec![]) };
        let mut asks: Vec<Ask> = vec![];
        for p in &paths {
            let url = url_of(p);
            asks.extend([get(url.clone()), ("HEAD", url.clone(), vec![], vec![]), get(format!("{url}?kit=1")), get(format!("{url}/"))]);
            if let Some(dir) = url.strip_suffix("index.html") {
                asks.push(get(dir.to_string()));
                if dir.len() > 1 {
                    asks.push(get(dir.trim_end_matches('/').to_string()));
                }
            } else if let Some(bare) = url.strip_suffix(".html") {
                asks.push(get(bare.to_string()));
            }
        }
        let largest = walk(&served).into_iter().max_by_key(|p| std::fs::metadata(p).unwrap().len()).unwrap();
        let largest = url_of(&std::path::Path::new(&largest).strip_prefix(&served).unwrap().to_string_lossy());
        for range in ["bytes=0-99", "bytes=-10"] {
            asks.push(("GET", largest.clone(), vec![("range", range.into())], vec![]));
        }
        for missing in ["/kit-no-such-page", "/kit-no-such-page.html", "/kit/no/such/", "/kit-none.png", "/assets/kit-none.js", "/_server/lens.json", "/_server/", "/%2F_server/lens.json", "/_server%2Flens.json", "/_SERVER/lens.json", "/a%zz", "/index%2Ehtml", "/held-back/", "/back-end/_server/routes.json", "/data/app.db", "/standalone/server.mjs"] {
            asks.push(get(missing.into()));
        }

        let seen = ok(&app, &reader(), "read_recognized", json!({ "rows": 1 }));
        // Each form the site has: filled in, left empty, and too large.
        let form_type = ("content-type", "application/x-www-form-urlencoded".to_string());
        for form in seen["forms"].as_array().unwrap() {
            let to = form["to"].as_str().unwrap().to_string();
            let filled: Vec<String> = form["fields"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| {
                    let value = match f["type"].as_str().unwrap_or("") {
                        "email" => "kit%40example.com",
                        "date" => "2026-12-07",
                        "number" => "3",
                        _ => "kit",
                    };
                    format!("{}={value}", f["name"].as_str().unwrap())
                })
                .collect();
            let filled = filled.join("&");
            if form["method"] == "GET" {
                asks.extend([get(format!("{to}?{filled}")), get(to.clone())]);
            } else {
                asks.push(("POST", to.clone(), vec![form_type.clone()], filled.into_bytes()));
                asks.push(("POST", to.clone(), vec![form_type.clone()], vec![]));
            }
            asks.push(("POST", to, vec![form_type.clone()], vec![b'x'; (1 << 20) + 1]));
        }

        // The functions, in an order that reads back what each wrote or undid.
        let post = |path: &str, body: &str| -> Ask { ("POST", path.into(), vec![("content-type", "application/json".into())], body.as_bytes().to_vec()) };
        asks.extend([
            get("/_fn/kit_sql".into()),
            post("/_fn/kit_sql", r#"{"what":"a","n":2}"#),
            get("/_fn/kit_db".into()),
            post("/_fn/kit_db", r#"{"title":"三","n":3}"#),
            get("/_fn/kit_db?offset=1".into()),
            post("/_fn/kit_db", r#"{"n":"x"}"#),
            get("/_fn/kit_reply".into()),
            get("/_fn/kit_reply?go=1".into()),
            get("/_fn/kit_throw".into()),
            get("/_fn/kit_sql".into()),
            get("/_fn/kit_db".into()),
            get("/_fn/_jobs/kit_tick".into()),
            get("/api/kit/a%2Fb".into()),
            ("POST", "/inquiry.php".into(), vec![form_type.clone()], b"name=kit&email=kit%40example.com&message=hello".to_vec()),
            ("POST", "/inquiry.php".into(), vec![form_type.clone()], b"name=kit".to_vec()),
            get("/_fn/kit_sql".into()),
            get("/_fn/kit_types".into()),
            // Twice: the second finds its process free at once, and nothing of the first kept.
            get("/_fn/kit_rollback".into()),
            get("/_fn/kit_rollback".into()),
            get("/_fn/kit_rows".into()),
            get("/_fn/kit_globals".into()),
            get("/_fn/kit_said".into()),
            ("POST", "/_fn/kit_deep".into(), vec![("content-type", "application/json".to_string())], format!("{}{}", "[".repeat(127), "]".repeat(127)).into_bytes()),
            ("POST", "/_fn/kit_deep".into(), vec![("content-type", "application/json".to_string())], format!("{}{}", "[".repeat(128), "]".repeat(128)).into_bytes()),
            ("POST", "/_fn/kit_deep".into(), vec![("content-type", "application/json".to_string())], format!("{}{}", "[".repeat(20_000), "]".repeat(20_000)).into_bytes()),
            get("/_fn/kit_deep?n=126".into()),
            get("/_fn/kit_deep?n=127".into()),
            ("POST", "/_fn/kit_keys?b=1&a=2&%C3%A9=3".into(), vec![("content-type", "application/json".to_string())], br#"{"b":1,"a":2,"\u00e9":3,"B":4}"#.to_vec()),
        ]);
        // The content API, for each list recognized and for the collection the kit made: after the functions, as
        // its writes go to the harness alone.
        let mut lists: Vec<String> = seen["lists"].as_array().unwrap().iter().map(|l| l["id"].as_str().unwrap().to_string()).collect();
        lists.push("jots".into());
        let key = key(&app, &[cms_harness::auth::Scope::Read, cms_harness::auth::Scope::Write]);
        let json_type = ("content-type", "application/json".to_string());
        for list in &lists {
            let at = format!("/api/v1/content/{}", url_of(list).trim_start_matches('/'));
            asks.extend([get(at.clone()), get(format!("{at}/1")), get(format!("{at}?title=%E4%B8%80")), get(format!("{at}?sort=-n")), get(format!("{at}?limit=1&offset=1"))]);
            asks.push(("GET", at.clone(), vec![("authorization", format!("Bearer {key}"))], vec![]));
            // A visitor's write (the content API takes no admin key: one sent changes nothing), and one that fails.
            asks.push(("POST", at.clone(), vec![json_type.clone()], r#"{"title":"新","n":4}"#.as_bytes().to_vec()));
            asks.push(("POST", at.clone(), vec![json_type.clone(), ("authorization", format!("Bearer {key}"))], r#"{"title":"钥","n":5}"#.as_bytes().to_vec()));
            asks.push(("POST", at.clone(), vec![json_type.clone()], br#"{"n":"x"}"#.to_vec()));
        }
        asks.push(get("/api/v1/search?q=%E4%B8%80".into()));

        // Last, with the shield as it stands on every server, as it stops answering a client after a few of these:
        // out of the folder.
        let shielded = asks.len();
        for out in ["/css/..%2Findex.html", "/_fn/..%2F_server/x", "/%2e%2e/index.html", "/x/../index.html"] {
            asks.push(get(out.into()));
        }

        let mut harness = vec![];
        for (i, (method, path, headers, body)) in asks.iter().enumerate() {
            if i == shielded {
                app.shield.set_config(cms_harness::shield::Config::default());
            }
            let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
            harness.push(in_harness_with(&app, method, path, &headers, body).await);
        }
        let readme = read(&dir, "README.md");
        let server = Standalone::start(&dir);
        let (mut said, mut unsaid) = (0, vec![]);
        for ((method, path, headers, body), h) in asks.iter().zip(&harness) {
            let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
            let n = exchange_with(server.port, method, path, &headers, body);
            if path == "/_fn/kit_globals" {
                unsaid.extend(globals_differ(h, &n, &readme));
                continue;
            }
            if path == "/_fn/kit_said" && h.2 != n.2 {
                unsaid.push(format!("GET /_fn/kit_said: {} / {}", String::from_utf8_lossy(&h.2), String::from_utf8_lossy(&n.2)));
                continue;
            }
            let Some(what) = differs(method, h, &n) else { continue };
            // What the take-out's README says is answered otherwise here, answered as it says: counted, not a
            // difference found.
            match SAID_DIFFERENT.iter().position(|(answers, _)| answers(method, path.split('?').next().unwrap_or_default(), h.0, n.0)) {
                Some(i) => {
                    assert!(readme.contains(SAID_DIFFERENT[i].1), "README.md does not say what {method} {path} differs by: {}", SAID_DIFFERENT[i].1);
                    seen_said[i] = true;
                    said += 1;
                }
                None => unsaid.push(format!("{method} {path}: {what}")),
            }
        }
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
        tell(&match unsaid.is_empty() {
            true => format!("SAME: {site}: {} requests ({said} of them answered as README.md says the two differ)", asks.len()),
            false => format!("DIFFERENT: {site}: {}", unsaid[..unsaid.len().min(3)].join(" | ")),
        });
        found.extend(unsaid.into_iter().map(|d| format!("{site}: {d}")));
        // What the harness answered, so that the comparison is of these scenarios.
        let at = |path: &str, method: &str| harness[asks.iter().position(|a| a.1 == path && a.0 == method).unwrap()].clone();
        let ticked = String::from_utf8_lossy(&at("/_fn/kit_sql", "GET").2).into_owned();
        assert!(ticked.contains("tick: TIMER"), "{site}: the job's run went out with the data: {ticked}");
        assert_eq!(at("/_fn/kit_throw", "GET").0, 500, "{site}");
        assert_eq!(at("/inquiry.php", "POST").0, 303, "{site}");
        assert_eq!(serde_json::from_slice::<Value>(&at("/api/kit/a%2Fb", "GET").2).ok(), Some(json!({ "path": "/_server/_fn/kit_route", "what": "a/b" })), "{site}");
        let types: Value = serde_json::from_slice(&at("/_fn/kit_types", "GET").2).unwrap();
        assert_eq!((&types[0][0], &types[1]["p"], &types[1]["big"]), (&json!({ "t": "text", "v": "5" }), &json!("integer"), &json!("real")), "{site}: a whole number is bound as an integer: {types}");
        let rolled: Vec<u16> = asks.iter().zip(&harness).filter(|(a, _)| a.1 == "/_fn/kit_rollback").map(|(_, h)| h.0).collect();
        assert_eq!((rolled, at("/_fn/kit_rows", "GET").2), (vec![500, 500], b"[]".to_vec()), "{site}: a statement that undid the run's writes ends it");
        let deep: Vec<(u16, String)> = asks.iter().zip(&harness).filter(|(a, _)| a.1 == "/_fn/kit_deep" || a.1.starts_with("/_fn/kit_deep?")).map(|(_, h)| (h.0, String::from_utf8_lossy(&h.2).into_owned())).collect();
        assert_eq!(deep.iter().map(|d| d.0).collect::<Vec<_>>(), [200, 200, 200, 200, 500], "{site}: JSON as deep as the harness reads it: {deep:?}");
        let refused = String::from_utf8_lossy(&at("/_fn/kit_said", "GET").2).into_owned();
        assert!(refused.contains("一次只能有一条语句") && refused.contains("<2 字节>") && refused.contains("没有运行成功"), "{site}: {refused}");
        assert_eq!(harness.last().unwrap().0, 403, "{site}: out of the folder");
        let jots: Vec<(&str, u16)> = asks.iter().zip(&harness).filter(|(a, _)| a.1 == "/api/v1/content/jots").map(|(a, h)| (a.0, h.0)).collect();
        assert_eq!(jots, [("GET", 200), ("GET", 200), ("POST", 201), ("POST", 201), ("POST", 400)], "{site}: the content API read, took and refused");
    }
    assert!(found.is_empty(), "{} answered differently:\n{}", found.len(), found.join("\n"));
    for ((_, words), seen) in SAID_DIFFERENT.iter().zip(seen_said) {
        assert!(seen, "no request answered differently as README.md says it is, any more: take out of the test and the README \"{words}\"");
    }
}

/// The globals of a run in the harness and in the Node back end (`/_fn/kit_globals`), name for name: only those the
/// README names may differ. The harness's own: its engine's `InternalError` and the `__` names it runs a function
/// with; newer JavaScript an older Node has not; Node's two timers.
const HARNESS_ONLY: &[&str] = &["InternalError", "__call", "__host", "__isReply", "__log", "__run", "Atomics.pause", "AsyncDisposableStack", "DisposableStack", "Float16Array", "SuppressedError"];
const NODE_ONLY: &[&str] = &["setTimeout", "clearTimeout"];
fn globals_differ(h: &Answer, n: &Answer, readme: &str) -> Vec<String> {
    let listed = |a: &Answer| serde_json::from_slice::<Value>(&a.2).ok().filter(|v| v["names"].is_array() && v["atomics"].is_array());
    let (Some(mut h), Some(mut n)) = (listed(h), listed(n)) else {
        return vec![format!("GET /_fn/kit_globals: {} {} / {} {}", h.0, String::from_utf8_lossy(&h.2), n.0, String::from_utf8_lossy(&n.2))];
    };
    let names = |v: &mut Value| -> Vec<String> {
        let mut all: Vec<String> = v["names"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
        all.extend(v["atomics"].as_array().unwrap().iter().map(|x| format!("Atomics.{}", x.as_str().unwrap())));
        v.as_object_mut().unwrap().retain(|k, _| k != "names" && k != "atomics");
        all
    };
    let (hn, nn) = (names(&mut h), names(&mut n));
    let mut out: Vec<String> = hn.iter().filter(|x| !nn.contains(x) && !HARNESS_ONLY.contains(&x.as_str())).map(|x| format!("GET /_fn/kit_globals: only the harness has {x}")).collect();
    out.extend(nn.iter().filter(|x| !hn.contains(x) && !NODE_ONLY.contains(&x.as_str())).map(|x| format!("GET /_fn/kit_globals: only Node has {x}")));
    for x in HARNESS_ONLY.iter().chain(NODE_ONLY) {
        let said = if x.starts_with("__") { "`__`".to_string() } else { format!("`{x}`") };
        assert!(readme.contains(&said), "README.md does not say that {x} differs: {said}");
    }
    if h != n {
        out.push(format!("GET /_fn/kit_globals: {h} / {n}"));
    }
    out
}

/// What `standalone/server.mjs` answers otherwise than the harness on purpose: the requests each covers (method,
/// address without its query, the harness's status, Node's), answered as the README says, and the README's words.
#[allow(clippy::type_complexity)]
const SAID_DIFFERENT: &[(fn(&str, &str, u16, u16) -> bool, &str)] = &[
    // The content API stayed with the harness (CONTENT-API.md says what to answer): here a page that is not there,
    // a write 405.
    (|method, path, _, node| path.starts_with("/api/v1/") && node == if method == "POST" { 405 } else { 404 }, "内容接口（`/api/v1/…`"),
    // A site without a 404.html of its own: the take-out's is the harness's not-found page.
    (|_, path, harness, node| ["/404.html", "/404"].contains(&path) && (harness, node) == (404, 200), "直接打开 `/404.html`"),
];

/// `standalone/server.mjs` types a site file as the harness does (`site::content_type`): every extension the
/// harness names, as it names it, and no other.
#[test]
fn the_standalone_back_end_types_a_file_as_the_harness_does() {
    let node = source("export/server.mjs");
    let table = &node[node.find("const TYPES = {").unwrap() + "const TYPES = {".len()..];
    let mut types: Vec<(String, String)> = table[..table.find("};").unwrap()]
        .split(',')
        .map(|pair| pair.trim().split_once(": ").unwrap_or_else(|| panic!("{pair}")))
        .map(|(ext, kind)| (ext.to_string(), kind.trim_matches('\'').to_string()))
        .collect();
    types.sort();
    let site = source("site.rs");
    let arms = &site[site.find("pub fn content_type").unwrap()..];
    let arms = &arms[..arms.find("_ =>").unwrap()];
    let mut harness: Vec<(String, String)> = arms
        .lines()
        .filter_map(|l| l.split_once("=>"))
        .flat_map(|(exts, _)| exts.split('|').map(|e| e.trim().trim_matches('"').to_string()))
        .map(|ext| (ext.clone(), cms_harness::site::content_type(&format!("a.{ext}")).to_string()))
        .collect();
    harness.sort();
    assert!(harness.len() > 30, "{harness:?}");
    assert_eq!(types, harness);
}
