//! A system's migrations go live in the publish that brings them, or not at all: they are applied to the system's
//! own data as it is, inside the release. One the data cannot take stops the release with nothing changed; one
//! already applied is not changed afterwards; a review says in words what each would do, and what it would lose.
mod common;
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "t" }));
}

/// The routes file, and the description a release that adds addresses must bring.
fn routes(app: &Shared, content: &str) {
    write_routes(app, "site", content);
}

fn migration(app: &Shared, name: &str, sql: &str) {
    file(app, &format!("_server/migrations/{name}"), sql);
}

/// System `site`'s own data as it is on disk, read by a connection of the test's own: what is there whether or not
/// anything has asked the system for it since.
fn raw(app: &Shared) -> Option<cms_harness::db::Connection> {
    let at = app.data_dir.join("systems/site/app.db");
    at.exists().then(|| cms_harness::db::Connection::open(at).unwrap())
}

fn columns(app: &Shared, table: &str) -> Vec<String> {
    raw(app).map(|c| c.columns(table).unwrap()).unwrap_or_default()
}

fn count(app: &Shared, sql: &str) -> i64 {
    raw(app).unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
}

fn applied(app: &Shared) -> Vec<String> {
    let Some(c) = raw(app) else { return vec![] };
    let mut q = c.prepare("SELECT name FROM _hc_migrations ORDER BY name").unwrap();
    q.query_map([], |r| r.get::<_, String>(0)).unwrap().flatten().collect()
}

/// Rows written the way the site writes them: through the connection the system holds.
fn on_app(app: &Shared, sql: &str) {
    let sys = app.site();
    let conn = sys.conn();
    let held = sys.app(&conn).unwrap();
    held.as_ref().unwrap().execute_batch(sql).unwrap();
}

/// Copies made before migrations, once those being written (just after a publish goes live) are done.
fn copies(app: &Shared) -> usize {
    let names = || -> Vec<String> {
        let all: Vec<String> = std::fs::read_dir(app.data_dir.join("backups")).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        all.into_iter().filter(|n| n.starts_with("before-migration-site-app-")).collect()
    };
    let started = std::time::Instant::now();
    while names().iter().any(|n| !n.ends_with(".db")) && started.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    names().len()
}

/// What a publish of everything waiting would do, with nothing kept.
fn dry_run(app: &Shared) -> Result<cms_harness::changes::Release, String> {
    cms_harness::changes::dry_run_publish(&app.conn(), &app.ledger().read(), &builder(), None)
}

const PRODUCTS: &str = "CREATE TABLE products(id INTEGER PRIMARY KEY, name TEXT NOT NULL, price REAL);";

#[test]
fn a_migration_is_applied_by_the_publish_that_brings_it() {
    let app = app();
    migration(&app, "001-products.sql", PRODUCTS);
    assert!(raw(&app).is_none(), "a draft makes no data");
    let done = publish_all(&app);
    assert_eq!(done["migrations"][0]["name"], "001-products.sql", "{done}");
    assert_eq!(done["migrations"][0]["did"], json!(["新建表 products（id、name、price）"]), "{done}");
    // There before anything asks the system for its data.
    assert_eq!(columns(&app, "products"), ["id", "name", "price"]);
    assert_eq!(applied(&app), ["001-products.sql"]);
    assert_eq!(copies(&app), 0, "there was no data to copy aside yet");
    // A release with no migration in it says nothing of them, and applies nothing twice.
    file(&app, "index.html", "<h1>店</h1>");
    let done = publish_all(&app);
    assert_eq!(done.get("migrations"), None, "{done}");
    assert_eq!(applied(&app), ["001-products.sql"]);
}

#[tokio::test]
async fn a_migration_the_data_cannot_take_stops_the_release_and_changes_nothing() {
    let app = app();
    migration(&app, "001-products.sql", PRODUCTS);
    file(&app, "_server/_fn/products.js", r#"export default () => ({ items: sql("SELECT name FROM products ORDER BY id") })"#);
    routes(&app, r#"[{"method": "GET", "path": "/api/products", "fn": "products"}]"#);
    publish_all(&app);
    on_app(&app, "INSERT INTO products(name) VALUES ('鼓'), ('鼓');");

    // The new code reads a column the migration adds; the migration also asks for something two rows break.
    migration(&app, "002-sku.sql", "ALTER TABLE products ADD COLUMN sku TEXT; CREATE UNIQUE INDEX products_name ON products(name);");
    file(&app, "_server/_fn/products.js", r#"export default () => ({ items: sql("SELECT name, sku FROM products ORDER BY id") })"#);
    let e = err(&app, &builder(), "publish", json!({ "note": "发布" }));
    assert!(e.contains("什么都没有上线") && e.contains("002-sku.sql") && e.contains("现在的数据上做不成"), "{e}");
    assert_eq!(columns(&app, "products"), ["id", "name", "price"], "the half that would have worked is undone too");
    assert_eq!(applied(&app), ["001-products.sql"]);
    assert_eq!(copies(&app), 0, "a release that is stopped copies nothing aside");
    let (status, _, body) = get(&app, "/api/products", None).await;
    assert_eq!((status.as_u16(), &body["items"][0]["name"]), (200, &json!("鼓")), "the live site still runs the code it had: {body}");
    let waiting = ok(&app, &builder(), "list_pending", json!({}))["items"].to_string();
    assert!(waiting.contains("002-sku.sql") && waiting.contains("products.js"), "the drafts wait as they were: {waiting}");

    // Mended, the same release goes live whole: the data copied aside first, the tables changed, the new code live.
    migration(&app, "002-sku.sql", "ALTER TABLE products ADD COLUMN sku TEXT;");
    let done = publish_all(&app);
    assert_eq!(done["migrations"][0]["did"], json!(["表 products 加了列 sku"]), "{done}");
    assert_eq!(done["migrations"][0]["lost"], json!([]));
    assert_eq!(columns(&app, "products"), ["id", "name", "price", "sku"]);
    assert_eq!(copies(&app), 1, "the data as it was, copied aside before its tables changed");
    let (status, _, body) = get(&app, "/api/products", None).await;
    assert_eq!((status.as_u16(), &body["items"][1]), (200, &json!({ "name": "鼓", "sku": null })), "{body}");
}

#[test]
fn a_dry_run_says_what_the_migrations_would_do_and_does_none_of_it() {
    let app = app();
    migration(&app, "001-products.sql", PRODUCTS);
    let would = dry_run(&app).unwrap();
    assert_eq!(would.migrations[0].did, ["新建表 products（id、name、price）"]);
    assert!(raw(&app).is_none(), "a system with no data of its own yet gets none from a dry run");
    publish_all(&app);
    on_app(&app, "INSERT INTO products(name, price) VALUES ('鼓', 680), ('镲', 320);");

    migration(&app, "002-orders.sql", "CREATE TABLE orders(id INTEGER PRIMARY KEY, product INTEGER, n INTEGER); ALTER TABLE products ADD COLUMN stock INTEGER NOT NULL DEFAULT 0;");
    let would = dry_run(&app).unwrap();
    assert_eq!(would.migrations.len(), 1);
    assert_eq!(would.migrations[0].did, ["表 products 加了列 stock", "新建表 orders（id、product、n）"]);
    assert_eq!(columns(&app, "products"), ["id", "name", "price"], "nothing of it is kept");
    assert_eq!((applied(&app), copies(&app)), (vec!["001-products.sql".to_string()], 0));
    // A dry run a migration fails in says so the way the publish would.
    migration(&app, "003-bad.sql", "ALTER TABLE nothing ADD COLUMN x;");
    let e = dry_run(&app).unwrap_err();
    assert!(e.contains("003-bad.sql") && !e.contains("002-orders.sql"), "{e}");
    assert_eq!(count(&app, "SELECT count(*) FROM products"), 2);
}

#[test]
fn a_migration_already_applied_is_not_changed_afterwards() {
    let app = app();
    migration(&app, "001-products.sql", PRODUCTS);
    publish_all(&app);
    // The same statements with another line ending or a blank line at the end are the same migration.
    migration(&app, "001-products.sql", &format!("{PRODUCTS}\r\n\r\n"));
    publish_all(&app);
    // Other statements under the old name would never be run: the publish says so instead of going quiet.
    migration(&app, "001-products.sql", "CREATE TABLE products(id INTEGER PRIMARY KEY, name TEXT NOT NULL, price REAL, sku TEXT);");
    let e = err(&app, &builder(), "publish", json!({ "note": "发布" }));
    assert!(e.contains("001-products.sql") && e.contains("已经在这个系统的数据上做过了") && e.contains("discard_draft"), "{e}");
    assert_eq!(columns(&app, "products"), ["id", "name", "price"]);
    ok(&app, &builder(), "discard_draft", json!({ "target": "file:_server/migrations/001-products.sql" }));
    migration(&app, "002-sku.sql", "ALTER TABLE products ADD COLUMN sku TEXT;");
    publish_all(&app);
    assert_eq!(columns(&app, "products"), ["id", "name", "price", "sku"]);
}

#[test]
fn a_migration_cannot_keep_half_of_itself() {
    let app = app();
    migration(&app, "001-products.sql", PRODUCTS);
    publish_all(&app);
    on_app(&app, "INSERT INTO products(name) VALUES ('鼓');");
    for ending in ["COMMIT;", "END;", "ROLLBACK;", "SAVEPOINT s;", "COMMIT; BEGIN;"] {
        migration(&app, "002-half.sql", &format!("ALTER TABLE products ADD COLUMN half TEXT; {ending} ALTER TABLE nothing ADD COLUMN x;"));
        // The dry run a review page makes is on the live data too: it keeps nothing either.
        for e in [dry_run(&app).unwrap_err(), err(&app, &builder(), "publish", json!({ "note": "发布" }))] {
            assert!(e.contains("002-half.sql") && e.contains("COMMIT"), "{ending}: {e}");
        }
        assert_eq!(columns(&app, "products"), ["id", "name", "price"], "{ending}");
    }
    // Neither does it reach another file, nor the record of what was applied.
    migration(&app, "002-half.sql", "ATTACH 'other.db' AS o;");
    assert!(err(&app, &builder(), "publish", json!({ "note": "发布" })).contains("不许写的语句"));
    migration(&app, "002-half.sql", "DELETE FROM _hc_migrations;");
    assert!(err(&app, &builder(), "publish", json!({ "note": "发布" })).contains("_hc_migrations"));
    assert_eq!(applied(&app), ["001-products.sql"]);
    // A trigger's own BEGIN … END is no transaction.
    migration(&app, "002-half.sql", "CREATE TABLE log(what TEXT); CREATE TRIGGER products_made AFTER INSERT ON products BEGIN INSERT INTO log VALUES (new.name); END;");
    publish_all(&app);
    on_app(&app, "INSERT INTO products(name) VALUES ('镲');");
    assert_eq!(count(&app, "SELECT count(*) FROM log"), 1);
}

/// An applied migration whose text was edited is a problem of its own. The migrations that still wait are tried and
/// said on the page all the same, the one that deletes with its warning.
#[tokio::test]
async fn a_review_still_says_what_waits_when_an_applied_migration_was_edited() {
    let app = app();
    migration(&app, "001-products.sql", &format!("{PRODUCTS} CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT);"));
    publish_all(&app);
    on_app(&app, "INSERT INTO notes(body) VALUES ('一');");
    migration(&app, "001-products.sql", &format!("{PRODUCTS} CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT, more TEXT);"));
    migration(&app, "002-drop.sql", "DROP TABLE notes;");
    let s = admin_session(&app, "builder").await;
    let (status, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    assert_eq!(status.as_u16(), 200);
    assert!(page.contains("已经在这个系统的数据上做过了"), "the edited one is said: {page}");
    assert!(page.contains("删掉表 notes，里面的 1 行数据一起没了") && page.contains("这一步会删掉数据"), "and what the waiting one takes: {page}");
}

#[tokio::test]
async fn a_review_says_in_words_what_a_migration_does_and_what_it_loses() {
    let app = app();
    migration(&app, "001-products.sql", &format!("{PRODUCTS} CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT); CREATE TABLE old(id INTEGER PRIMARY KEY);"));
    publish_all(&app);
    on_app(&app, "INSERT INTO products(name, price) VALUES ('鼓', 680), ('镲', 320), ('槌', 40); INSERT INTO notes(body) VALUES ('一'), ('二');");

    migration(&app, "002-tidy.sql", "ALTER TABLE products RENAME COLUMN name TO title; ALTER TABLE products DROP COLUMN price; DROP TABLE notes; DROP TABLE old; DELETE FROM products WHERE title = '槌';");
    migration(&app, "003-more.sql", "ALTER TABLE products RENAME TO goods; CREATE INDEX goods_title ON goods(title);");
    migration(&app, "004-index.sql", "CREATE INDEX goods_id ON goods(id);");
    let would = dry_run(&app).unwrap();
    let said: Vec<(String, bool)> = would.migrations.iter().map(|c| (c.did.join("；"), !c.lost.is_empty())).collect();
    assert_eq!(
        said,
        [
            ("删掉表 notes，里面的 2 行数据一起没了；删掉空表 old；表 products 的列 name 改名叫 title；表 products 去掉了列 price，3 行里这些列的值没了；表 products 少了 1 行".to_string(), true),
            ("表 products 改名叫 goods".to_string(), false),
            ("表和行数都没变（比如加了索引，或者改了一些值）".to_string(), false),
        ]
    );

    // The review page says the same, with a warning on the one that deletes.
    let s = admin_session(&app, "builder").await;
    let (status, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    assert_eq!(status.as_u16(), 200);
    assert!(page.contains("删掉表 notes，里面的 2 行数据一起没了") && page.contains("表 products 改名叫 goods"), "the words are on the page");
    assert_eq!(page.matches("这一步会删掉数据").count(), 1, "one of the three deletes");
    assert!(page.contains("检查通过"), "what loses data is the reviewer's to decide, not a refusal");
    assert_eq!(count(&app, "SELECT count(*) FROM notes"), 2, "looking at the review changes nothing");
    // In English too.
    post_form(&app, "/admin/settings/appearance", Some(&s), &[("lang", "en")]).await;
    let (_, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    assert!(page.contains("Drops table notes: its 2 rows of data go with it") && page.contains("Table products is renamed goods") && page.contains("This step deletes data."), "the same in English");

    // Said yes to, it is done, with the data as it was copied aside.
    let done = publish_all(&app);
    assert_eq!(done["migrations"].as_array().map(Vec::len), Some(3), "{done}");
    assert_eq!(done["migrations"][0]["lost"].as_array().map(Vec::len), Some(3), "{done}");
    assert_eq!((columns(&app, "goods"), count(&app, "SELECT count(*) FROM goods"), copies(&app)), (vec!["id".to_string(), "title".to_string()], 2, 1));
}

#[tokio::test]
async fn a_route_goes_live_with_the_function_it_runs() {
    let app = app();
    routes(&app, r#"[{"method": "GET", "path": "/api/hello", "fn": "hello"}]"#);
    let e = err(&app, &builder(), "publish", json!({ "note": "发布" }));
    assert!(e.contains("GET /api/hello") && e.contains("_server/_fn/hello.js") && e.contains("不在线上"), "{e}");
    file(&app, "_server/_fn/hello.js", "export default () => ({ hello: 1 })");
    // The route alone is still half a back end.
    let e = err(&app, &builder(), "publish", json!({ "targets": ["file:_server/routes.json"], "note": "发布" }));
    assert!(e.contains("不在线上"), "{e}");
    publish_all(&app);
    let (status, _, body) = get(&app, "/api/hello", None).await;
    assert_eq!((status.as_u16(), body), (200, json!({ "hello": 1 })));
    // Nor is a function taken away from under a route that stays.
    ok(&app, &builder(), "delete_site_file", json!({ "path": "_server/_fn/hello.js", "note": "t" }));
    assert!(err(&app, &builder(), "publish", json!({ "note": "发布" })).contains("不在线上"));
    // What has nothing to do with the back end is not held up by it, and a stream needs no function.
    ok(&app, &builder(), "discard_draft", json!({ "target": "file:_server/_fn/hello.js" }));
    routes(&app, r#"[{"method": "GET", "path": "/api/hello", "fn": "hello"}, {"path": "/api/live", "stream": "orders"}]"#);
    publish_all(&app);
}

#[test]
fn taking_a_release_back_takes_its_files_back_and_leaves_the_tables() {
    let app = app();
    migration(&app, "001-products.sql", PRODUCTS);
    let first = publish_all(&app)["release_id"].as_i64().unwrap();
    on_app(&app, "INSERT INTO products(name) VALUES ('鼓');");
    let undone = ok(&app, &builder(), "undo_release", json!({ "release_id": first, "note": "撤回" }));
    assert!(undone["tables"].as_str().is_some_and(|t| t.contains("不会倒回去")), "{undone}");
    publish_all(&app);
    assert_eq!(count(&app, "SELECT count(*) FROM products"), 1, "the table and its row stay");
    // The same migration brought back is the one the data has had: nothing is done twice.
    migration(&app, "001-products.sql", PRODUCTS);
    let done = publish_all(&app);
    assert_eq!(done.get("migrations"), None, "{done}");
    // Another under its name would never run: said, not passed over.
    ok(&app, &builder(), "delete_site_file", json!({ "path": "_server/migrations/001-products.sql", "note": "t" }));
    publish_all(&app);
    migration(&app, "001-products.sql", "CREATE TABLE products(id INTEGER PRIMARY KEY, title TEXT);");
    assert!(err(&app, &builder(), "publish", json!({ "note": "发布" })).contains("已经在这个系统的数据上做过了"));
    // A release without migrations is taken back without a word about tables.
    ok(&app, &builder(), "discard_draft", json!({ "target": "file:_server/migrations/001-products.sql" }));
    file(&app, "index.html", "<h1>店</h1>");
    let page = publish_all(&app)["release_id"].as_i64().unwrap();
    assert_eq!(ok(&app, &builder(), "undo_release", json!({ "release_id": page, "note": "撤回" })).get("tables"), None::<&Value>);
}

#[test]
fn migrations_found_unapplied_behind_the_files_are_applied_when_the_data_is_next_used() {
    let app = app();
    migration(&app, "001-products.sql", PRODUCTS);
    publish_all(&app);
    on_app(&app, "INSERT INTO products(name) VALUES ('鼓');");
    // Files that went live another way than a publish: a backup put back, a version switched.
    let behind = |name: &str, sql: &str| {
        migration(&app, name, sql);
        app.conn().execute("UPDATE site_files SET published = draft, draft = NULL, draft_actor = NULL, draft_note = NULL WHERE path = ?1", [format!("_server/migrations/{name}")]).unwrap();
    };
    behind("002-drop.sql", "DROP TABLE products; CREATE TABLE products(id INTEGER PRIMARY KEY, name TEXT, price REAL);");
    behind("003-bad.sql", "ALTER TABLE nothing ADD COLUMN x;");
    let e = err(&app, &builder(), "app_data", json!({}));
    assert!(e.contains("003-bad.sql") && e.contains("全部撤回"), "{e}");
    assert_eq!(count(&app, "SELECT count(*) FROM products"), 1, "002 was undone with 003");
    assert_eq!(copies(&app), 1, "copied aside before its tables changed");
    app.conn().execute("DELETE FROM site_files WHERE path = '_server/migrations/003-bad.sql'", []).unwrap();
    let seen = ok(&app, &builder(), "app_data", json!({}));
    assert_eq!(seen["migrations"], json!(["001-products.sql", "002-drop.sql"]), "{seen}");
    assert_eq!(count(&app, "SELECT count(*) FROM products"), 0);
}

#[test]
fn data_from_before_marks_were_kept_is_marked_as_its_files_are() {
    let app = app();
    migration(&app, "001-products.sql", PRODUCTS);
    publish_all(&app);
    // As an older version left it: applied, with no mark of what was applied.
    raw(&app).unwrap().execute("UPDATE _hc_migrations SET sha = NULL", []).unwrap();
    // A release before the data is next used cannot tell, and lets the file through.
    file(&app, "index.html", "<h1>店</h1>");
    publish_all(&app);
    // Used once, it is marked by the file as published; a change after that is caught.
    ok(&app, &builder(), "app_data", json!({}));
    assert_eq!(count(&app, "SELECT count(*) FROM _hc_migrations WHERE sha IS NOT NULL"), 1);
    migration(&app, "001-products.sql", "CREATE TABLE products(id INTEGER PRIMARY KEY);");
    assert!(err(&app, &builder(), "publish", json!({ "note": "发布" })).contains("已经在这个系统的数据上做过了"));
}

#[tokio::test]
async fn an_address_a_release_adds_goes_live_with_its_description() {
    let app = app();
    file(&app, "_server/_fn/hello.js", "export default () => ({ hello: 1 })");
    file(&app, "_server/routes.json", r#"[{"method": "GET", "path": "/api/hello", "fn": "hello"}, {"method": "POST", "path": "/api/hello/:id", "fn": "hello"}]"#);
    // Not described at all, then only in part: said with the addresses that are missing.
    let e = err(&app, &builder(), "publish", json!({ "note": "发布" }));
    assert!(e.contains("_server/interface.md") && e.contains("GET /api/hello") && e.contains("POST /api/hello/:id"), "{e}");
    file(&app, "_server/interface.md", "- POST /api/hello/:id：带 name，回答 {hello}\n");
    let e = err(&app, &builder(), "publish", json!({ "note": "发布" }));
    assert!(e.contains("GET /api/hello") && !e.contains("POST /api/hello/:id"), "the one that is described is not asked for again: {e}");
    // The description must go live with the addresses, not wait in the drafts.
    file(&app, "_server/interface.md", "- GET /api/hello：回答 {hello}\n- POST /api/hello/:id：带 name，回答 {hello}\n");
    let e = err(&app, &builder(), "publish", json!({ "targets": ["file:_server/routes.json", "file:_server/_fn/hello.js"], "note": "发布" }));
    assert!(e.contains("接口说明"), "{e}");
    publish_all(&app);
    assert_eq!(get(&app, "/api/hello", None).await.2, json!({ "hello": 1 }));
    // What was live before the rule is not held up by it: only what a release adds is asked about.
    app.conn().execute("UPDATE site_files SET published = ?1 WHERE path = '_server/interface.md'", [serde_json::to_string("").unwrap()]).unwrap();
    file(&app, "_server/_fn/hello.js", "export default () => ({ hello: 2 })");
    publish_all(&app);
    file(&app, "_server/routes.json", r#"[{"method": "GET", "path": "/api/hello", "fn": "hello"}]"#);
    publish_all(&app);
    assert_eq!(get(&app, "/api/hello", None).await.2, json!({ "hello": 2 }));
}
