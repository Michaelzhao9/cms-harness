//! Moving an 端 (`move_end`) when a system's content is in its own database (`owncoll::moved`), on either side or
//! both: the collections that go arrive as tables of the other system's database, with their rows (the rows the
//! harness holds back too), and leave the first one's; the collections that stay are not made again and keep what
//! the system's own back end put on their tables. Afterwards both sides take writes, the harness's and another
//! program's, and a move back reads every live row equal on both sides.
mod common;

use cms_harness::db::Connection;
use cms_harness::owncoll::moved;
use cms_harness::{store, systems, App, Shared};
use common::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

/// What a system's own back end puts on a collection's table that stays: an index, a trigger and a view.
fn own_on(table: &str) -> String {
    format!("CREATE INDEX own_by_{table} ON {table}(title);\nCREATE TRIGGER own_touch_{table} AFTER UPDATE ON {table} BEGIN SELECT 1; END;\nCREATE VIEW own_{table} AS SELECT id, title FROM {table};")
}

fn dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("move-own-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The environment in `dir` as a server opens it.
fn open(dir: &Path) -> Shared {
    let env = store::open_environment(dir, &dir.join("harness.db")).unwrap();
    let app = App::new(env.ledger, env.site, dir.to_path_buf(), "http://127.0.0.1:4200".into(), "测试站".into());
    systems::open_all(&app).unwrap();
    app
}

/// System `site` with 端 `a` (collection `posts`) and 端 `b` (collection `tasks`, a record with a picture). The
/// picture's address.
fn two_ends(app: &Shared) -> String {
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    for end in ["a", "b"] {
        ok(app, &builder(), "set_end", json!({"name": end, "title": format!("{end} 端"), "note": "x"}));
    }
    collection(app, "site", "posts");
    collection(app, "site", "tasks");
    let up = ok(app, &builder(), "upload_media", json!({"filename": "a.png", "data_base64": PNG}))["path"].as_str().unwrap().to_string();
    ok(app, &builder(), "create_record", json!({"collection": "posts", "data": {"title": "甲的文章"}, "note": "x"}));
    ok(app, &builder(), "create_record", json!({"collection": "tasks", "data": {"title": "乙的任务", "cover": up}, "note": "x"}));
    for (path, content) in [
        ("a/index.html", "<h1>甲</h1>{% for p in collection('posts') %}<p>{{ p.title }}</p>{% endfor %}"),
        ("b/index.html", "<h1>乙</h1>{% for t in collection('tasks') %}<p>{{ t.title }}</p>{% endfor %}"),
    ] {
        ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "x"}));
    }
    publish_all(app);
    up
}

fn collection(app: &Shared, system: &str, name: &str) {
    ok(app, &builder(), "create_collection", json!({"system": system, "name": name, "title": name, "read": "public", "note": "x",
        "fields": [{"name": "title", "title": "标题", "type": "text", "required": true}, {"name": "cover", "title": "图", "type": "media"}]}));
}

/// System `staff` with a collection `docs` of its own and a record, its content moved into its own database, and
/// its back end's index, trigger and view on `docs`.
fn staff_moved(app: &Shared) -> std::sync::Arc<cms_harness::System> {
    ok(app, &builder(), "create_system", json!({"name": "staff", "title": "员工", "note": "x"}));
    collection(app, "staff", "docs");
    ok(app, &builder(), "create_record", json!({"system": "staff", "collection": "docs", "data": {"title": "规章"}, "note": "x"}));
    ok(app, &builder(), "publish", json!({"system": "staff", "note": "x"}));
    let staff = app.system("staff").unwrap();
    moved::move_in(&staff).unwrap();
    migrate(app, "staff", &own_on("docs"));
    staff
}

/// A migration of `system`'s, published.
fn migrate(app: &Shared, system: &str, sql: &str) {
    ok(app, &builder(), "write_site_file", json!({"system": system, "path": "_server/migrations/001-own.sql", "content": sql, "note": "x"}));
    ok(app, &builder(), "publish", json!({"system": system, "note": "x"}));
}

/// System `name`'s own database, opened as another program would.
fn app_db(dir: &Path, name: &str) -> Connection {
    Connection::open(dir.join("systems").join(name).join("app.db")).unwrap()
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn strings(c: &Connection, sql: &str) -> Vec<String> {
    c.prepare(sql).unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Everything there is of `table` in a database: the table, its indexes and triggers, and the views named after it,
/// as SQLite keeps them (where each lives in the file, and its text).
fn objects(c: &Connection, table: &str) -> Vec<String> {
    strings(c, &format!("SELECT type || ' ' || name || ' ' || rootpage || ' ' || coalesce(sql, '') FROM sqlite_master WHERE tbl_name = '{table}' OR name = 'own_{table}' ORDER BY type, name"))
}

/// The live titles of `collection` in system `sys`'s data.db, by id.
fn titles(app: &Shared, sys: &str, collection: &str) -> Vec<String> {
    strings(&app.system(sys).unwrap().read(), &format!("SELECT json_extract(published, '$.title') FROM records WHERE collection = '{collection}' AND published IS NOT NULL ORDER BY id"))
}

/// The rows of `table` in system `sys`'s own database: id, title and picture, by id.
fn rows(dir: &Path, sys: &str, table: &str) -> Vec<String> {
    strings(&app_db(dir, sys), &format!("SELECT concat_ws('|', id, title, cover) FROM {table} ORDER BY id"))
}

/// The same of data.db's live records.
fn live(app: &Shared, sys: &str, collection: &str) -> Vec<String> {
    strings(&app.system(sys).unwrap().read(), &format!("SELECT concat_ws('|', id, json_extract(published, '$.title'), json_extract(published, '$.cover')) FROM records WHERE collection = '{collection}' AND published IS NOT NULL ORDER BY id"))
}

/// A moved system takes writes after the move: the harness's (a record published in `collection`), which reaches its
/// table, and another program's there, which the harness takes in.
fn both_write(app: &Shared, dir: &Path, sys: &str, collection: &str) {
    ok(app, &builder(), "create_record", json!({"system": sys, "collection": collection, "data": {"title": "之后写的"}, "note": "x"}));
    ok(app, &builder(), "publish", json!({"system": sys, "note": "x"}));
    let db = app_db(dir, sys);
    assert_eq!(count(&db, &format!("SELECT count(*) FROM {collection} WHERE title = '之后写的'")), 1, "the harness's write reached {sys}'s table");
    db.execute(&format!("INSERT INTO {collection}(title) VALUES ('别的程序之后写的')"), []).unwrap();
    drop(db);
    let s = app.system(sys).unwrap();
    moved::catch_up(&s).unwrap();
    assert!(titles(app, sys, collection).contains(&"别的程序之后写的".to_string()), "another program's write is live on {sys}");
}

/// Nothing waits in the outbox of a moved system.
fn outbox(app: &Shared, sys: &str) -> i64 {
    count(&app.system(sys).unwrap().read(), "SELECT count(*) FROM own_out")
}

fn ends_of(app: &Shared, sys: &str) -> Vec<String> {
    ok(app, &reader(), "list_ends", json!({"system": sys})).as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn an_end_whose_collection_is_in_its_own_database_moves_to_a_system_that_is_not_moved() {
    let dir = dir();
    let app = open(&dir);
    two_ends(&app);
    let site = app.system("site").unwrap();
    moved::move_in(&site).unwrap();
    migrate(&app, "site", &own_on("posts"));
    let staying = objects(&app_db(&dir, "site"), "posts");
    assert_eq!(staying.iter().filter(|o| o.contains(" own_")).count(), 3, "{staying:?}");
    // Another program's row in the collection that goes, not taken in yet.
    app_db(&dir, "site").execute("INSERT INTO tasks(title) VALUES ('别的程序的')", []).unwrap();

    let out = ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x"}));
    assert_eq!(out["collections"], json!(["tasks"]), "{out}");
    assert_eq!(ends_of(&app, "staff"), ["b"]);
    // The records went, the other program's with them; `staff` keeps them as any system does.
    assert!(!moved::is_moved(&app.system("staff").unwrap().read()).unwrap());
    assert_eq!(titles(&app, "staff", "tasks"), ["乙的任务", "别的程序的"]);
    assert!(get_text(&app, "/b/").await.contains("别的程序的"));
    // `site`'s database: `tasks` gone whole (its table, its line, its log), `posts` as it was, to the byte.
    let s = app_db(&dir, "site");
    assert_eq!(count(&s, "SELECT count(*) FROM sqlite_master WHERE tbl_name = 'tasks'"), 0);
    assert_eq!(count(&s, "SELECT count(*) FROM _collections WHERE name = 'tasks'"), 0);
    assert_eq!(count(&s, "SELECT count(*) FROM _hc_changes WHERE tbl = 'tasks'"), 0);
    assert_eq!(objects(&s, "posts"), staying);
    drop(s);
    assert!(moved::is_moved(&site.read()).unwrap());
    assert_eq!(outbox(&app, "site"), 0);
    assert_eq!(count(&site.read(), "SELECT count(*) FROM own_held"), 0);
    both_write(&app, &dir, "site", "posts");
    // The move back reads every live row equal on both sides.
    moved::move_out(&site).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_end_moves_into_a_system_whose_content_is_in_its_own_database() {
    let dir = dir();
    let app = open(&dir);
    let up = two_ends(&app);
    let staff = staff_moved(&app);
    let staying = objects(&app_db(&dir, "staff"), "docs");
    assert_eq!(staying.iter().filter(|o| o.contains(" own_")).count(), 3, "{staying:?}");

    let out = ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    assert_eq!(out["collections"], json!(["tasks"]), "{out}");
    assert!(app.system("site").unwrap().read().query_row("SELECT count(*) FROM collections WHERE name = 'tasks'", [], |r| r.get::<_, i64>(0)).unwrap() == 0);
    // `tasks` is a table of `staff`'s database now: every live row as data.db has it (the picture at `staff`'s
    // address), its line, the harness's triggers on it.
    let rows_there = rows(&dir, "staff", "tasks");
    assert_eq!(rows_there, live(&app, "staff", "tasks"));
    assert!(rows_there[0].contains("乙的任务") && rows_there[0].contains(&up.replace("/uploads/", "/uploads/~staff/")), "{rows_there:?}");
    let t = app_db(&dir, "staff");
    assert_eq!(count(&t, "SELECT count(*) FROM _collections WHERE name = 'tasks'"), 1);
    assert!(count(&t, "SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'tasks' AND name LIKE '\\_hc\\_%' ESCAPE '\\'") >= 4);
    assert_eq!(objects(&t, "docs"), staying, "the collection that was there is not made again");
    drop(t);
    assert_eq!(outbox(&app, "staff"), 0);
    assert!(get_text(&app, "/b/").await.contains("乙的任务"));
    both_write(&app, &dir, "staff", "tasks");
    both_write(&app, &dir, "staff", "docs");
    moved::move_out(&staff).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_end_moves_between_two_systems_whose_content_is_in_their_own_databases_with_a_row_held_back() {
    let dir = dir();
    let app = open(&dir);
    two_ends(&app);
    let site = app.system("site").unwrap();
    moved::move_in(&site).unwrap();
    migrate(&app, "site", &own_on("posts"));
    let staff = staff_moved(&app);
    let (on_posts, on_docs) = (objects(&app_db(&dir, "site"), "posts"), objects(&app_db(&dir, "staff"), "docs"));
    // A row of `tasks` the harness holds back: its id is past what it takes.
    let past = moved::TOP_ID + 1;
    app_db(&dir, "site").execute("INSERT INTO tasks(id, title) VALUES (?1, '太大')", [past]).unwrap();
    moved::catch_up(&site).unwrap();
    assert_eq!(count(&site.read(), "SELECT count(*) FROM own_held WHERE tbl = 'tasks'"), 1);

    ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    // The held row went with its collection, held there as it was here.
    let there = rows(&dir, "staff", "tasks");
    assert_eq!(there.len(), 2, "{there:?}");
    assert!(there[1].starts_with(&format!("{past}|太大")), "{there:?}");
    assert_eq!(strings(&staff.read(), "SELECT tbl || ' ' || id FROM own_held"), [format!("tasks {past}")]);
    assert_eq!(count(&site.read(), "SELECT count(*) FROM own_held"), 0);
    assert_eq!(count(&app_db(&dir, "site"), "SELECT count(*) FROM sqlite_master WHERE tbl_name = 'tasks'"), 0);
    assert_eq!(objects(&app_db(&dir, "site"), "posts"), on_posts);
    assert_eq!(objects(&app_db(&dir, "staff"), "docs"), on_docs);
    assert_eq!((outbox(&app, "site"), outbox(&app, "staff")), (0, 0));
    both_write(&app, &dir, "site", "posts");
    both_write(&app, &dir, "staff", "docs");
    // The move back refuses a held row, as anywhere; put right there, it reads every row equal.
    assert!(moved::move_out(&staff).unwrap_err().contains("没有放到网站上"));
    let t = app_db(&dir, "staff");
    t.execute("DELETE FROM tasks WHERE id = ?1", [past]).unwrap();
    // SQLite numbers the table on from that row, gone or not: put back as the harness tells (`fit`), level with the
    // other collections' tables, it gives ids the harness takes again.
    t.execute("UPDATE sqlite_sequence SET seq = (SELECT max(seq) FROM sqlite_sequence WHERE name <> 'tasks' AND name IN (SELECT name FROM _collections)) WHERE name = 'tasks'", []).unwrap();
    drop(t);
    moved::catch_up(&staff).unwrap();
    both_write(&app, &dir, "staff", "tasks");
    moved::move_out(&staff).unwrap();
    moved::move_out(&site).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// Both systems as they are: the 端 of each, each one's collections, and everything in each one's own database.
fn state(app: &Shared, dir: &Path) -> Value {
    let mut out = json!({});
    for sys in app.systems() {
        let own = dir.join("systems").join(&sys.name).join("app.db");
        let db = own.exists().then(|| Connection::open(&own).unwrap());
        let tables = db.as_ref().map(|c| strings(c, "SELECT type || ' ' || name || ' ' || coalesce(sql, '') FROM sqlite_master ORDER BY name")).unwrap_or_default();
        let rows: Vec<String> = db.as_ref().map(|c| strings(c, "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name").into_iter().map(|t| format!("{t} {}", count(c, &format!("SELECT count(*) FROM \"{t}\"")))).collect()).unwrap_or_default();
        out[&sys.name] = json!({
            "ends": ends_of(app, &sys.name),
            "collections": strings(&sys.read(), "SELECT name FROM collections ORDER BY name"),
            "records": count(&sys.read(), "SELECT count(*) FROM records"),
            "moved": moved::is_moved(&sys.read()).unwrap(),
            "tables": tables,
            "rows": rows,
        });
    }
    out
}

#[tokio::test]
async fn a_move_that_cannot_be_made_with_content_in_its_own_database_is_refused_whole_in_its_own_words() {
    let dir = dir();
    let app = open(&dir);
    two_ends(&app);
    let site = app.system("site").unwrap();
    moved::move_in(&site).unwrap();

    // A row the harness holds back cannot go into a system that keeps its content itself: it was never live.
    let past = moved::TOP_ID + 1;
    app_db(&dir, "site").execute("INSERT INTO tasks(id, title) VALUES (?1, '太大')", [past]).unwrap();
    moved::catch_up(&site).unwrap();
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x"}));
    assert!(e.contains("没有挪") && e.contains("没有放到网站上") && e.contains(&past.to_string()), "{e}");
    assert!(app.system("staff").is_none());
    assert_eq!(state(&app, &dir), before);
    app_db(&dir, "site").execute("DELETE FROM tasks WHERE id = ?1", [past]).unwrap();
    moved::catch_up(&site).unwrap();

    // What the system's own back end put on the table of a collection that goes stays its own: named, not dropped.
    migrate(&app, "site", "CREATE INDEX own_task_titles ON tasks(title);");
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x"}));
    assert!(e.contains("没有挪") && e.contains("own_task_titles"), "{e}");
    assert!(app.system("staff").is_none());
    assert_eq!(state(&app, &dir), before);

    // A system's whole back end (its only 端, with tables of its own) cannot go into a system whose own database
    // holds its content: the one file would take the place of the other.
    ok(&app, &builder(), "create_system", json!({"name": "shop", "title": "店", "note": "x"}));
    // Each 端 its own people, as a system an 端 was moved into has them: one of them may move on.
    app.system("shop").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
    ok(&app, &builder(), "set_end", json!({"system": "shop", "name": "x", "title": "x 端", "note": "x"}));
    migrate(&app, "shop", "CREATE TABLE stock(id INTEGER PRIMARY KEY, n INTEGER NOT NULL);");
    staff_moved(&app);
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "x", "to": "staff", "confirm": "x", "note": "x"}));
    assert!(e.contains("staff") && e.contains("app.db") && e.contains("新系统"), "{e}");
    assert_eq!(state(&app, &dir), before);

    // Nor, yet, the whole back end of a system whose content is in its own database (not built: refused in words).
    let shop = app.system("shop").unwrap();
    collection(&app, "shop", "items");
    ok(&app, &builder(), "create_record", json!({"system": "shop", "collection": "items", "data": {"title": "鼓"}, "note": "x"}));
    ok(&app, &builder(), "publish", json!({"system": "shop", "note": "x"}));
    moved::move_in(&shop).unwrap();
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}));
    assert!(e.contains("唯一的端") && e.contains("还没有做"), "{e}");
    assert!(app.system("lab").is_none());
    assert_eq!(state(&app, &dir), before);
    let _ = std::fs::remove_dir_all(dir);
}

/// `site` and `staff` keeping their content in their own databases, each with its back end's index, trigger and
/// view on a collection that stays (`posts`, `docs`); 端 `b` with `tasks` still in `site`.
fn both_moved(dir: &Path) {
    let app = open(dir);
    two_ends(&app);
    let site = app.system("site").unwrap();
    moved::move_in(&site).unwrap();
    migrate(&app, "site", &own_on("posts"));
    staff_moved(&app);
}

/// The child of the tests of a stop: 端 `b` moved from `site` to `staff`, stopped (`HC_TEST_OWNCOLL_CRASH`, a debug
/// build) between two of the move's commits.
#[test]
#[ignore]
fn child_moves_b_and_stops() {
    let Ok(dir) = std::env::var("HC_TEST_MOVE_DIR") else { return };
    let app = open(Path::new(&dir));
    let _ = cms_harness::tools::call(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    unreachable!("stopped between two commits");
}

/// The child of `a_move_whose_last_commit_fails_has_moved_and_says_so`: 端 `b` moved from `site` to `staff`, the
/// last commit (`site`'s own database) made to fail (`HC_TEST_OWNCOLL_CRASH`, a debug build).
#[test]
#[ignore]
fn child_moves_b() {
    let Ok(dir) = std::env::var("HC_TEST_MOVE_DIR") else { return };
    let app = open(Path::new(&dir));
    let out = ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    assert_eq!(out["collections"], json!(["tasks"]), "{out}");
}

/// The move of `both_moved`'s 端 `b`, in a process of its own stopped at `at`.
fn stopped_at(dir: &Path, at: &str) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_moves_b_and_stops", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_MOVE_DIR", dir)
        .env("HC_TEST_OWNCOLL_CRASH", at)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), None, "the child was to be stopped: {}", String::from_utf8_lossy(&out.stderr));
}

/// The ledger's marks of moves under way.
fn marks(app: &Shared) -> Vec<String> {
    strings(&app.ledger().read(), "SELECT key FROM site_settings WHERE key LIKE 'end\\_move:%' ESCAPE '\\'")
}

#[tokio::test]
async fn a_move_stopped_after_the_target_database_committed_is_undone_at_start() {
    let dir = dir();
    both_moved(&dir);
    let before = state(&open(&dir), &dir);
    stopped_at(&dir, "end_target");
    let app = open(&dir);
    // `staff`'s own database took `tasks`, its data.db did not.
    assert_eq!(count(&app_db(&dir, "staff"), "SELECT count(*) FROM _collections WHERE name = 'tasks'"), 1);
    assert_eq!(strings(&app.system("staff").unwrap().read(), "SELECT name FROM collections"), ["docs"]);
    assert_eq!(marks(&app), ["end_move:b"]);
    systems::starting(&app);
    assert_eq!(state(&app, &dir), before, "both as they were");
    assert!(marks(&app).is_empty());
    // And the move made again goes through.
    ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    assert_eq!(rows(&dir, "staff", "tasks"), live(&app, "staff", "tasks"));
    assert!(get_text(&app, "/b/").await.contains("乙的任务"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_move_stopped_before_the_source_database_committed_is_finished_at_start() {
    let dir = dir();
    both_moved(&dir);
    let on_posts = objects(&app_db(&dir, "site"), "posts");
    stopped_at(&dir, "end_source");
    let app = open(&dir);
    // Both data.db committed; `site`'s own database still has `tasks`.
    assert_eq!(ends_of(&app, "staff"), ["b"]);
    assert_eq!(strings(&app.system("site").unwrap().read(), "SELECT name FROM collections"), ["posts"]);
    assert_eq!(count(&app_db(&dir, "site"), "SELECT count(*) FROM _collections WHERE name = 'tasks'"), 1);
    systems::starting(&app);
    assert!(marks(&app).is_empty());
    let s = app_db(&dir, "site");
    assert_eq!(count(&s, "SELECT count(*) FROM sqlite_master WHERE tbl_name = 'tasks'"), 0);
    assert_eq!(count(&s, "SELECT count(*) FROM _hc_changes WHERE tbl = 'tasks'"), 0);
    assert_eq!(objects(&s, "posts"), on_posts);
    drop(s);
    assert_eq!(rows(&dir, "staff", "tasks"), live(&app, "staff", "tasks"));
    both_write(&app, &dir, "site", "posts");
    both_write(&app, &dir, "staff", "tasks");
    moved::move_out(&app.system("site").unwrap()).unwrap();
    moved::move_out(&app.system("staff").unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_table_another_program_wrote_to_after_a_stop_stays_as_the_systems_own() {
    let dir = dir();
    both_moved(&dir);
    stopped_at(&dir, "end_source");
    app_db(&dir, "site").execute("INSERT INTO tasks(title) VALUES ('停下以后写的')", []).unwrap();
    let app = open(&dir);
    systems::starting(&app);
    assert!(marks(&app).is_empty());
    // Its rows kept; no longer the harness's content: no line in `_collections`, no trigger of the harness's.
    let s = app_db(&dir, "site");
    assert_eq!(strings(&s, "SELECT title FROM tasks ORDER BY id"), ["乙的任务", "停下以后写的"]);
    assert_eq!(count(&s, "SELECT count(*) FROM _collections WHERE name = 'tasks'"), 0);
    assert_eq!(count(&s, "SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'tasks'"), 0);
    drop(s);
    assert_eq!(count(&app.system("site").unwrap().read(), "SELECT count(*) FROM records WHERE collection = 'tasks'"), 0);
    both_write(&app, &dir, "site", "posts");
    moved::move_out(&app.system("site").unwrap()).unwrap();
    assert_eq!(count(&app_db(&dir, "site"), "SELECT count(*) FROM tasks"), 2, "a table of the system's own stays at the move back");
    let _ = std::fs::remove_dir_all(dir);
}

/// What the harness had not written to a system's own database yet (its outbox: a write that did not push) goes
/// there before the move, in the order every write commits, not in the transaction the move commits last: a stop
/// before that commit loses none of it.
#[tokio::test]
async fn a_write_waiting_in_the_outbox_is_not_lost_by_a_move_stopped_before_its_last_commit() {
    let dir = dir();
    both_moved(&dir);
    {
        let app = open(&dir);
        let site = app.system("site").unwrap();
        site.conn().execute("UPDATE records SET published = json_set(published, '$.title', '等着写过去') WHERE collection = 'posts'", []).unwrap();
        assert_eq!(outbox(&app, "site"), 1);
    }
    stopped_at(&dir, "end_source");
    let app = open(&dir);
    systems::starting(&app);
    assert_eq!(rows(&dir, "site", "posts"), live(&app, "site", "posts"));
    assert!(rows(&dir, "site", "posts")[0].contains("等着写过去"));
    both_write(&app, &dir, "site", "posts");
    moved::move_out(&app.system("site").unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

/// The last refusal a move can meet, after every row is written on both sides: a table of the target's own named as
/// a collection that comes. Nothing changed on either side.
#[tokio::test]
async fn a_move_refused_at_its_last_step_changes_nothing() {
    let dir = dir();
    both_moved(&dir);
    let app = open(&dir);
    ok(&app, &builder(), "write_site_file", json!({"system": "staff", "path": "_server/migrations/002-tasks.sql", "content": "CREATE TABLE tasks(id INTEGER PRIMARY KEY, n INTEGER);", "note": "x"}));
    ok(&app, &builder(), "publish", json!({"system": "staff", "note": "x"}));
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    assert!(e.contains("没有挪") && e.contains("tasks") && e.contains("同名"), "{e}");
    assert_eq!(state(&app, &dir), before);
    assert!(marks(&app).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// The last commit failing (the source's own database) does not undo a move whose data.db both committed: it is
/// answered as made, and the tables it left there are taken away at once.
#[tokio::test]
async fn a_move_whose_last_commit_fails_has_moved_and_says_so() {
    let dir = dir();
    both_moved(&dir);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_moves_b", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_MOVE_DIR", &dir)
        .env("HC_TEST_OWNCOLL_CRASH", "end_source_fails")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("没能拿掉") && said.contains("已经拿掉"), "{said}");
    let app = open(&dir);
    assert!(marks(&app).is_empty());
    assert_eq!(ends_of(&app, "staff"), ["b"]);
    assert_eq!(count(&app_db(&dir, "site"), "SELECT count(*) FROM sqlite_master WHERE tbl_name = 'tasks'"), 0);
    assert_eq!(rows(&dir, "staff", "tasks"), live(&app, "staff", "tasks"));
    let _ = std::fs::remove_dir_all(dir);
}

/// The way out a refusal names: what the back end put on a table that goes, taken away by a migration of its own, and
/// the 端 moves. Then back again, from `staff` into `site` (the writers and the databases taken the other way round).
#[tokio::test]
async fn what_the_back_end_put_on_a_table_that_goes_is_taken_away_by_a_migration_and_the_end_moves_there_and_back() {
    let dir = dir();
    both_moved(&dir);
    let app = open(&dir);
    let migration = |file: &str, sql: &str| {
        ok(&app, &builder(), "write_site_file", json!({"path": format!("_server/migrations/{file}"), "content": sql, "note": "x"}));
        ok(&app, &builder(), "publish", json!({"note": "x"}));
    };
    migration("002-index.sql", "CREATE INDEX own_task_titles ON tasks(title);");
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    assert!(e.contains("own_task_titles") && e.contains("迁移"), "{e}");
    migration("003-drop.sql", "DROP INDEX own_task_titles;");
    ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    assert_eq!(rows(&dir, "staff", "tasks"), live(&app, "staff", "tasks"));
    // Each 端 of `staff` its own people, as a system an 端 was moved into has them: `b` may move on.
    app.system("staff").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
    let on_docs = objects(&app_db(&dir, "staff"), "docs");
    ok(&app, &builder(), "move_end", json!({"name": "b", "to": "site", "confirm": "b", "note": "x"}));
    assert_eq!(rows(&dir, "site", "tasks"), live(&app, "site", "tasks"));
    assert!(rows(&dir, "site", "tasks")[0].contains("乙的任务"));
    assert_eq!(count(&app_db(&dir, "staff"), "SELECT count(*) FROM sqlite_master WHERE tbl_name = 'tasks'"), 0);
    assert_eq!(objects(&app_db(&dir, "staff"), "docs"), on_docs);
    assert!(marks(&app).is_empty());
    assert!(get_text(&app, "/b/").await.contains("乙的任务"));
    both_write(&app, &dir, "site", "tasks");
    moved::move_out(&app.system("site").unwrap()).unwrap();
    moved::move_out(&app.system("staff").unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
