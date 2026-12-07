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

/// The most bytes `f` held at once on this thread, past what it held when it began.
fn counting<T>(f: impl FnOnce() -> T) -> (T, isize) {
    NOW.with(|n| n.set(0));
    TOP.with(|t| t.set(0));
    ON.with(|o| o.set(true));
    let out = f();
    ON.with(|o| o.set(false));
    (out, TOP.with(std::cell::Cell::get))
}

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

/// How a test's system came to keep its content in its own database: made new, there from its first moment; or made
/// as an older version made it (`as_before`: its content in data.db) and moved by the command. The tests of a
/// system that keeps its content there run both ways.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Made {
    New,
    Command,
}

const BOTH: [Made; 2] = [Made::New, Made::Command];

/// Right after system `name` is made: as an older version made it, when the command is to move its content.
fn made_as(app: &Shared, name: &str, made: Made) {
    if made == Made::Command {
        as_before(app, name);
    }
}

/// Where system `name`'s content goes into its own database: by the command, for one made as before; one made new
/// has it there already.
fn moved_in(app: &Shared, name: &str, made: Made) -> std::sync::Arc<cms_harness::System> {
    let sys = app.system(name).unwrap();
    match made {
        Made::Command => drop(moved::move_in(&sys).unwrap()),
        Made::New => assert!(moved::is_moved(&sys.read()).unwrap(), "{name} made new keeps its content in its own database"),
    }
    sys
}

/// The environment in `dir` made new, its site's content in data.db as an older version made it (`as_before`).
fn older(dir: &Path) -> Shared {
    let app = open(dir);
    as_before(&app, "site");
    app
}

/// System `staff` with a collection `docs` of its own and a record, its content in its own database, and its back
/// end's index, trigger and view on `docs`.
fn staff_moved(app: &Shared, made: Made) -> std::sync::Arc<cms_harness::System> {
    let staff = staff_content(app, made);
    migrate(app, "staff", &own_on("docs"));
    staff
}

/// `staff_moved` without a back end.
fn staff_content(app: &Shared, made: Made) -> std::sync::Arc<cms_harness::System> {
    ok(app, &builder(), "create_system", json!({"name": "staff", "title": "员工", "note": "x"}));
    made_as(app, "staff", made);
    collection(app, "staff", "docs");
    ok(app, &builder(), "create_record", json!({"system": "staff", "collection": "docs", "data": {"title": "规章"}, "note": "x"}));
    ok(app, &builder(), "publish", json!({"system": "staff", "note": "x"}));
    moved_in(app, "staff", made)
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
    for made in BOTH {
        an_end_whose_collection_is_in_its_own_database_moves_to_a_system_that_is_not_moved_made(made).await;
    }
}

async fn an_end_whose_collection_is_in_its_own_database_moves_to_a_system_that_is_not_moved_made(made: Made) {
    let dir = dir();
    let app = open(&dir);
    made_as(&app, "site", made);
    two_ends(&app);
    let site = moved_in(&app, "site", made);
    migrate(&app, "site", &own_on("posts"));
    let staying = objects(&app_db(&dir, "site"), "posts");
    assert_eq!(staying.iter().filter(|o| o.contains(" own_")).count(), 3, "{staying:?}");
    // Another program's row in the collection that goes, not taken in yet.
    app_db(&dir, "site").execute("INSERT INTO tasks(title) VALUES ('别的程序的')", []).unwrap();

    // A system made new keeps its content in its own database: one that does not is one an older version made.
    ok(&app, &builder(), "create_system", json!({"name": "staff", "title": "员工", "note": "x"}));
    as_before(&app, "staff");
    let out = ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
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
    for made in BOTH {
        an_end_moves_into_a_system_whose_content_is_in_its_own_database_made(made).await;
    }
}

async fn an_end_moves_into_a_system_whose_content_is_in_its_own_database_made(made: Made) {
    let dir = dir();
    let app = older(&dir);
    let up = two_ends(&app);
    let staff = staff_moved(&app, made);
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
    // The new table's next number is past those set aside too: another program's next row there takes none that
    // data.db gives without asking there.
    let reserved = staff.read().query_row("SELECT value FROM site_settings WHERE key = 'own_reserved'", [], |r| r.get::<_, String>(0)).ok().and_then(|v| v.parse::<i64>().ok());
    let seq = count(&t, "SELECT seq FROM sqlite_sequence WHERE name = 'tasks'");
    assert!(reserved.is_some_and(|r| seq >= r), "tasks' next number there {seq}, set aside up to {reserved:?}");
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
    for made in BOTH {
        an_end_moves_between_two_systems_whose_content_is_in_their_own_databases_with_a_row_held_back_made(made).await;
    }
}

async fn an_end_moves_between_two_systems_whose_content_is_in_their_own_databases_with_a_row_held_back_made(made: Made) {
    let dir = dir();
    let app = open(&dir);
    made_as(&app, "site", made);
    two_ends(&app);
    let site = moved_in(&app, "site", made);
    migrate(&app, "site", &own_on("posts"));
    let staff = staff_moved(&app, made);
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
            "uploads": files_under(&sys.uploads()),
        });
    }
    out
}

/// The files under `dir`, by their paths there.
fn files_under(dir: &Path) -> Vec<String> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        match e.path().is_dir() {
            true => out.extend(files_under(&e.path()).into_iter().map(|f| format!("{name}/{f}"))),
            false => out.push(name),
        }
    }
    out.sort();
    out
}

#[tokio::test]
async fn a_move_that_cannot_be_made_with_content_in_its_own_database_is_refused_whole_in_its_own_words() {
    for made in BOTH {
        a_move_that_cannot_be_made_with_content_in_its_own_database_is_refused_whole_in_its_own_words_made(made).await;
    }
}

async fn a_move_that_cannot_be_made_with_content_in_its_own_database_is_refused_whole_in_its_own_words_made(made: Made) {
    let dir = dir();
    let app = open(&dir);
    made_as(&app, "site", made);
    two_ends(&app);
    let site = moved_in(&app, "site", made);
    // Where 端 `b` is to go: a system whose content is in the harness's database, as an older version made it (a
    // system made new keeps its content in its own database).
    ok(&app, &builder(), "create_system", json!({"name": "old", "title": "旧", "note": "x"}));
    as_before(&app, "old");

    // A row the harness holds back cannot go into a system that keeps its content in the harness's: it was never
    // live.
    let past = moved::TOP_ID + 1;
    app_db(&dir, "site").execute("INSERT INTO tasks(id, title) VALUES (?1, '太大')", [past]).unwrap();
    moved::catch_up(&site).unwrap();
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "old", "confirm": "b", "note": "x"}));
    assert!(e.contains("没有挪") && e.contains("没有放到网站上") && e.contains(&past.to_string()), "{e}");
    assert!(ends_of(&app, "old").is_empty());
    assert_eq!(state(&app, &dir), before);
    app_db(&dir, "site").execute("DELETE FROM tasks WHERE id = ?1", [past]).unwrap();
    moved::catch_up(&site).unwrap();

    // What the system's own back end put on the table of a collection that goes stays its own: named, not dropped.
    migrate(&app, "site", "CREATE INDEX own_task_titles ON tasks(title);");
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "old", "confirm": "b", "note": "x"}));
    assert!(e.contains("没有挪") && e.contains("own_task_titles"), "{e}");
    assert!(ends_of(&app, "old").is_empty());
    assert_eq!(state(&app, &dir), before);

    // Two back ends do not become one: a system's whole back end (its only 端, with tables of its own) cannot go into
    // a system that has tables of its own too, its content in its own database or not.
    shop(&app, Some(made));
    staff_moved(&app, made);
    ok(&app, &builder(), "write_site_file", json!({"system": "staff", "path": "_server/migrations/002-mine.sql", "content": "CREATE TABLE mine(id INTEGER PRIMARY KEY);", "note": "x"}));
    ok(&app, &builder(), "publish", json!({"system": "staff", "note": "x"}));
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "x", "to": "staff", "confirm": "x", "note": "x"}));
    assert!(e.contains("staff") && e.contains("也有自己的数据") && e.contains("新系统"), "{e}");
    assert_eq!(state(&app, &dir), before);

    // The whole back end of a system whose content is in its own database looks for that content in its own database
    // still: an existing system whose content is in the harness's is not where it can go. The way out is named.
    ok(&app, &builder(), "create_system", json!({"name": "lab", "title": "实验", "note": "x"}));
    as_before(&app, "lab");
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "x", "to": "lab", "confirm": "x", "note": "x"}));
    assert!(e.contains("move-content lab") && e.contains("new_title"), "{e}");
    assert_eq!(state(&app, &dir), before);
    assert!(marks(&app).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// What system `shop`'s back end makes (`_server/migrations/001-own.sql`): a table of its own with a row and a
/// generated column, a trigger on it, a view over it, and a table without an `INTEGER PRIMARY KEY` whose rows are
/// numbered 1 and 3.
const STOCK: &str = "CREATE TABLE stock(id INTEGER PRIMARY KEY AUTOINCREMENT, item INTEGER, n INTEGER NOT NULL, twice INTEGER GENERATED ALWAYS AS (n * 2) VIRTUAL);
INSERT INTO stock(item, n) VALUES (101, 5);
CREATE TRIGGER stock_seen AFTER UPDATE ON stock BEGIN SELECT 1; END;
CREATE VIEW stock_left AS SELECT item, n FROM stock WHERE n > 0;
CREATE TABLE stock_tags(tag TEXT, n INTEGER);
INSERT INTO stock_tags VALUES ('a', 1), ('b', 2), ('c', 3);
DELETE FROM stock_tags WHERE tag = 'b';";

/// System `shop` (each 端 its own people), whose only 端 `x` shows collection `items` (a record, number 101), with its
/// back end (`STOCK`): its content in its own database, made either way (`made`), or in data.db as an older version
/// made it (`None`).
fn shop(app: &Shared, made: Option<Made>) {
    ok(app, &builder(), "create_system", json!({"name": "shop", "title": "店", "note": "x"}));
    made_as(app, "shop", made.unwrap_or(Made::Command));
    app.system("shop").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
    ok(app, &builder(), "set_end", json!({"system": "shop", "name": "x", "title": "x 端", "note": "x"}));
    collection(app, "shop", "items");
    // Its records numbered past another system's (`staff_content`'s first), as a move refuses a number taken there.
    app.system("shop").unwrap().conn().execute_batch("DELETE FROM sqlite_sequence WHERE name = 'records'; INSERT INTO sqlite_sequence(name, seq) VALUES ('records', 100);").unwrap();
    ok(app, &builder(), "create_record", json!({"system": "shop", "collection": "items", "data": {"title": "鼓"}, "note": "x"}));
    ok(app, &builder(), "write_site_file", json!({"system": "shop", "path": "x/index.html", "content": "<h1>店</h1>{% for i in collection('items') %}<p>{{ i.title }}</p>{% endfor %}", "note": "x"}));
    migrate(app, "shop", STOCK);
    if let Some(made) = made {
        moved_in(app, "shop", made);
    }
}

/// Everything of `shop`'s back end in a system's own database: its objects as SQLite keeps their text, its rows, and
/// the migration's line.
fn back_end(dir: &Path, sys: &str) -> Vec<String> {
    let c = app_db(dir, sys);
    let mut out = strings(&c, "SELECT type || ' ' || name || ' ' || coalesce(sql, '') FROM sqlite_master WHERE name LIKE 'stock%' OR name LIKE 'own\\_%' ESCAPE '\\' ORDER BY name");
    if count(&c, "SELECT count(*) FROM sqlite_master WHERE name = 'stock'") == 1 {
        out.extend(strings(&c, "SELECT concat_ws('|', id, item, n, twice) FROM stock ORDER BY id"));
        out.extend(strings(&c, "SELECT concat_ws('|', tag, n) FROM stock_tags ORDER BY rowid"));
        out.extend(strings(&c, "SELECT 'seq ' || seq FROM sqlite_sequence WHERE name = 'stock'"));
    }
    out.extend(strings(&c, "SELECT 'migration ' || name FROM _hc_migrations ORDER BY name"));
    out
}

#[tokio::test]
async fn the_only_end_of_a_system_whose_content_is_in_its_own_database_takes_the_whole_back_end_into_a_new_system() {
    for made in BOTH {
        the_only_end_of_a_system_whose_content_is_in_its_own_database_takes_the_whole_back_end_into_a_new_system_made(made).await;
    }
}

async fn the_only_end_of_a_system_whose_content_is_in_its_own_database_takes_the_whole_back_end_into_a_new_system_made(made: Made) {
    let dir = dir();
    let app = open(&dir);
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    shop(&app, Some(made));
    // The back end's own index on the collection's table, made after the content moved in.
    ok(&app, &builder(), "write_site_file", json!({"system": "shop", "path": "_server/migrations/002-by-title.sql", "content": "CREATE INDEX own_by_title ON items(title);", "note": "x"}));
    ok(&app, &builder(), "publish", json!({"system": "shop", "note": "x"}));
    app_db(&dir, "shop").execute("UPDATE stock SET n = 4", []).unwrap();
    let theirs = back_end(&dir, "shop");
    assert!(theirs.iter().any(|o| o.starts_with("index own_by_title")) && theirs.contains(&"1|101|4|8".to_string()), "{theirs:?}");
    assert_eq!(strings(&app_db(&dir, "shop"), "SELECT rowid || ' ' || tag FROM stock_tags ORDER BY rowid"), ["1 a", "3 c"]);

    let out = ok(&app, &builder(), "move_end", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}));
    assert_eq!((out["app_data"].clone(), out["collections"].clone()), (json!(true), json!(["items"])), "{out}");
    assert_eq!(ends_of(&app, "lab"), ["x"]);
    // `lab` keeps its content in its own database, as `shop` did: the back end finds its tables there.
    let lab = app.system("lab").unwrap();
    assert!(moved::is_moved(&lab.read()).unwrap());
    assert_eq!(back_end(&dir, "lab"), theirs);
    // Rows copied by their columns, a generated column made again; the rowids of a table without an `INTEGER PRIMARY
    // KEY` kept.
    assert_eq!(strings(&app_db(&dir, "lab"), "SELECT rowid || ' ' || tag FROM stock_tags ORDER BY rowid"), ["1 a", "3 c"]);
    assert_eq!(strings(&app_db(&dir, "lab"), "SELECT twice || '' FROM stock"), ["8"]);
    assert_eq!(rows(&dir, "lab", "items"), live(&app, "lab", "items"));
    assert!(get_text(&app, "/x/").await.contains("鼓"));
    let files = ok(&app, &reader(), "list_site_files", json!({"system": "lab"}))["items"].to_string();
    assert!(files.contains("_server/migrations/001-own.sql") && files.contains("x/index.html"), "{files}");
    // Nothing of it is left in `shop`'s.
    assert_eq!(back_end(&dir, "shop"), Vec::<String>::new());
    assert_eq!(count(&app_db(&dir, "shop"), "SELECT count(*) FROM sqlite_master WHERE tbl_name = 'items'"), 0);
    assert!(marks(&app).is_empty());
    both_write(&app, &dir, "lab", "items");
    app_db(&dir, "lab").execute("INSERT INTO stock(item, n) VALUES (2, 1)", []).unwrap();
    moved::move_out(&lab).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_whole_back_end_moves_into_a_system_whose_content_is_in_its_own_database() {
    for made in BOTH {
        a_whole_back_end_moves_into_a_system_whose_content_is_in_its_own_database_made(made).await;
    }
}

async fn a_whole_back_end_moves_into_a_system_whose_content_is_in_its_own_database_made(made: Made) {
    let dir = dir();
    let app = open(&dir);
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    shop(&app, None);
    let staff = staff_content(&app, made);
    let on_docs = objects(&app_db(&dir, "staff"), "docs");
    let theirs = back_end(&dir, "shop");
    assert_eq!(back_end(&dir, "staff"), Vec::<String>::new());

    let out = ok(&app, &builder(), "move_end", json!({"name": "x", "to": "staff", "confirm": "x", "note": "x"}));
    assert_eq!(out["app_data"], true, "{out}");
    assert_eq!(ends_of(&app, "staff"), ["x"]);
    // The back end's table, trigger, view, rows and migration line, beside `staff`'s content; `items` a table there
    // too.
    assert_eq!(back_end(&dir, "staff"), theirs);
    assert_eq!(objects(&app_db(&dir, "staff"), "docs"), on_docs);
    assert_eq!(rows(&dir, "staff", "items"), live(&app, "staff", "items"));
    assert!(get_text(&app, "/x/").await.contains("鼓"));
    assert_eq!(back_end(&dir, "shop"), Vec::<String>::new());
    assert!(marks(&app).is_empty());
    both_write(&app, &dir, "staff", "items");
    both_write(&app, &dir, "staff", "docs");
    moved::move_out(&staff).unwrap();
    assert_eq!(count(&app_db(&dir, "staff"), "SELECT count(*) FROM stock"), 1, "the back end's table stays the system's own at the move back");
    let _ = std::fs::remove_dir_all(dir);
}

/// `site` and `staff` keeping their content in their own databases (`made` either way), each with its back end's
/// index, trigger and view on a collection that stays (`posts`, `docs`); 端 `b` with `tasks` still in `site`.
fn both_moved(dir: &Path, made: Made) {
    let app = open(dir);
    made_as(&app, "site", made);
    two_ends(&app);
    moved_in(&app, "site", made);
    migrate(&app, "site", &own_on("posts"));
    staff_moved(&app, made);
}

/// The child of the tests of a stop: 端 `b` moved from `site` to `staff` (or the move `HC_TEST_MOVE_ARGS` says),
/// stopped (`HC_TEST_OWNCOLL_CRASH`, a debug build) between two of the move's commits.
#[test]
#[ignore]
fn child_moves_b_and_stops() {
    let Ok(dir) = std::env::var("HC_TEST_MOVE_DIR") else { return };
    let app = open(Path::new(&dir));
    let args = std::env::var("HC_TEST_MOVE_ARGS").map_or_else(|_| json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}), |a| serde_json::from_str(&a).unwrap());
    let said = cms_harness::tools::call(&app, &builder(), "move_end", args);
    unreachable!("stopped between two commits: {said:?}");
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
    stopped_moving(dir, at, json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
}

/// The move `args`, in a process of its own stopped at `at`.
fn stopped_moving(dir: &Path, at: &str, args: Value) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_moves_b_and_stops", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_MOVE_DIR", dir)
        .env("HC_TEST_OWNCOLL_CRASH", at)
        .env("HC_TEST_MOVE_ARGS", args.to_string())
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
    for made in BOTH {
        a_move_stopped_after_the_target_database_committed_is_undone_at_start_made(made).await;
    }
}

async fn a_move_stopped_after_the_target_database_committed_is_undone_at_start_made(made: Made) {
    let dir = dir();
    both_moved(&dir, made);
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
    for made in BOTH {
        a_move_stopped_before_the_source_database_committed_is_finished_at_start_made(made).await;
    }
}

async fn a_move_stopped_before_the_source_database_committed_is_finished_at_start_made(made: Made) {
    let dir = dir();
    both_moved(&dir, made);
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
    for made in BOTH {
        a_table_another_program_wrote_to_after_a_stop_stays_as_the_systems_own_made(made).await;
    }
}

async fn a_table_another_program_wrote_to_after_a_stop_stays_as_the_systems_own_made(made: Made) {
    let dir = dir();
    both_moved(&dir, made);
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
    for made in BOTH {
        a_write_waiting_in_the_outbox_is_not_lost_by_a_move_stopped_before_its_last_commit_made(made).await;
    }
}

async fn a_write_waiting_in_the_outbox_is_not_lost_by_a_move_stopped_before_its_last_commit_made(made: Made) {
    let dir = dir();
    both_moved(&dir, made);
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
    for made in BOTH {
        a_move_refused_at_its_last_step_changes_nothing_made(made).await;
    }
}

async fn a_move_refused_at_its_last_step_changes_nothing_made(made: Made) {
    let dir = dir();
    both_moved(&dir, made);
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
    for made in BOTH {
        a_move_whose_last_commit_fails_has_moved_and_says_so_made(made).await;
    }
}

async fn a_move_whose_last_commit_fails_has_moved_and_says_so_made(made: Made) {
    let dir = dir();
    both_moved(&dir, made);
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
    for made in BOTH {
        what_the_back_end_put_on_a_table_that_goes_is_taken_away_by_a_migration_and_the_end_moves_there_and_back_made(made).await;
    }
}

async fn what_the_back_end_put_on_a_table_that_goes_is_taken_away_by_a_migration_and_the_end_moves_there_and_back_made(made: Made) {
    let dir = dir();
    both_moved(&dir, made);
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

/// Where 端 `b` of `two_ends` is in system `sys`: the 端, its accounts, its site files and their history, the records
/// of its collection `tasks` and their history, the collection, and what the drafted options say of it.
fn whose(app: &Shared, sys: &str) -> Value {
    let sys_ = app.system(sys).unwrap();
    let c = sys_.read();
    json!({
        "ends": ends_of(app, sys),
        "members": count(&c, "SELECT count(*) FROM members WHERE surface = 'b'"),
        "sessions": count(&c, "SELECT count(*) FROM member_sessions WHERE member_id IN (SELECT id FROM members WHERE surface = 'b')"),
        "files": count(&c, "SELECT count(*) FROM site_files WHERE path LIKE 'b/%'"),
        "file_versions": count(&c, "SELECT count(*) FROM versions WHERE target LIKE 'file:b/%'"),
        "collections": count(&c, "SELECT count(*) FROM collections WHERE name = 'tasks'"),
        "records": count(&c, "SELECT count(*) FROM records WHERE collection = 'tasks'"),
        "record_versions": count(&c, "SELECT count(*) FROM versions WHERE target IN (SELECT 'record:' || id FROM records WHERE collection = 'tasks') OR target = 'collection:tasks'"),
        "options": count(&c, "SELECT count(*) FROM options WHERE key = 'ends' AND coalesce(draft, published) LIKE '%\"name\":\"b\"%'"),
    })
}

/// 端 `b` of `two_ends` with accounts of its own: one of them, signed in.
fn b_with_people(app: &Shared) -> i64 {
    ok(app, &builder(), "set_end", json!({"name": "b", "title": "b 端", "accounts": "b", "note": "x"}));
    ok(app, &builder(), "publish", json!({"note": "x"}));
    let made = ok(app, &builder(), "create_member", json!({"email": "laowang", "password": "pass-123456", "name": "老王", "end": "b", "note": "x"}));
    let id = made["id"].as_i64().unwrap();
    app.system("site").unwrap().conn().execute("INSERT INTO member_sessions(token_hash, member_id, expires_at) VALUES ('t', ?1, datetime('now', '+1 day'))", [id]).unwrap();
    id
}

/// A stop between the two data.db commits (the target's done, the source's not) no longer leaves the 端 in both: the
/// next start finishes the move, and every part of it is in one system.
#[tokio::test]
async fn a_move_stopped_between_the_two_data_commits_is_finished_at_start() {
    let dir = dir();
    {
        let app = older(&dir);
        two_ends(&app);
        b_with_people(&app);
    }
    let before = whose(&open(&dir), "site");
    assert_eq!((before["members"].clone(), before["sessions"].clone(), before["records"].clone()), (json!(1), json!(1), json!(1)), "{before}");
    stopped_moving(&dir, "end_between", json!({"name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x"}));
    let app = open(&dir);
    assert_eq!(ends_of(&app, "staff"), ["b"]);
    assert_eq!(ends_of(&app, "site"), ["", "a", "b"], "the stop left it in both");
    systems::starting(&app);
    assert!(marks(&app).is_empty());
    let mut there = before.clone();
    there["ends"] = json!(["b"]);
    assert_eq!(whose(&app, "staff"), there, "all of it there");
    let none = json!({"ends": ["", "a"], "members": 0, "sessions": 0, "files": 0, "file_versions": 0, "collections": 0, "records": 0, "record_versions": 0, "options": 0});
    assert_eq!(whose(&app, "site"), none, "none of it here");
    assert!(get_text(&app, "/b/").await.contains("乙的任务"));
    let _ = std::fs::remove_dir_all(dir);
}

/// A stop before the target's data.db committed undoes the move at the next start, the system made for it too.
#[tokio::test]
async fn a_move_into_a_new_system_stopped_before_its_data_committed_is_undone_with_that_system() {
    let dir = dir();
    {
        let app = older(&dir);
        two_ends(&app);
    }
    let before = state(&open(&dir), &dir);
    stopped_moving(&dir, "end_target", json!({"name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x"}));
    let app = open(&dir);
    assert!(app.system("staff").is_some());
    systems::starting(&app);
    assert!(app.system("staff").is_none(), "the system made for the move is gone with it");
    assert!(!dir.join("systems/staff").exists());
    assert_eq!(state(&app, &dir), before);
    assert!(marks(&app).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// A system's whole back end, its own database moved as a file (neither system keeps its content there), stopped at
/// either side of the target's data.db commit: the next start puts the file back with the 端, or finishes the move.
#[tokio::test]
async fn a_whole_back_end_moved_as_a_file_and_stopped_is_whole_in_one_system_after_the_next_start() {
    for (at, done) in [("end_target", false), ("end_between", true), ("end_source", true)] {
        let dir = dir();
        {
            let app = open(&dir);
            cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
            shop(&app, None);
            // A system made new keeps its content in its own database: the file goes into one an older version made.
            ok(&app, &builder(), "create_system", json!({"name": "lab", "title": "实验", "note": "x"}));
            as_before(&app, "lab");
        }
        let theirs = back_end(&dir, "shop");
        stopped_moving(&dir, at, json!({"name": "x", "to": "lab", "confirm": "x", "note": "x"}));
        let app = open(&dir);
        systems::starting(&app);
        assert!(marks(&app).is_empty(), "{at}");
        let (with, without) = if done { ("lab", "shop") } else { ("shop", "lab") };
        assert_eq!(ends_of(&app, with), ["x"], "{at}");
        assert_eq!(back_end(&dir, with), theirs, "{at}");
        assert!(!dir.join("systems").join(without).join("app.db").exists(), "{at}");
        match done {
            true => assert!(ends_of(&app, "shop").is_empty(), "{at}"),
            false => assert!(ends_of(&app, "lab").is_empty(), "{at}"),
        }
        assert!(get_text(&app, "/x/").await.contains("鼓"), "{at}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The same for a back end copied into a system that keeps its content in its own database, from one that does too
/// and from one that does not: undone before the target's data.db committed, finished after; its full-text indexes
/// (fts5) with it, whole in one system.
#[tokio::test]
async fn a_whole_back_end_moved_between_systems_whose_content_is_in_their_own_databases_and_stopped_is_whole_in_one_system_after_the_next_start() {
    for made in BOTH {
        a_whole_back_end_moved_between_systems_whose_content_is_in_their_own_databases_and_stopped_is_whole_in_one_system_after_the_next_start_made(made).await;
    }
}

async fn a_whole_back_end_moved_between_systems_whose_content_is_in_their_own_databases_and_stopped_is_whole_in_one_system_after_the_next_start_made(made: Made) {
    let stops = [("end_target", false), ("end_between", true), ("end_source", true)];
    // `shop` keeping its content in its own database, and not (its back end's tables copied all the same).
    for (shop_moved, (at, done)) in [true, false].into_iter().flat_map(|m| stops.map(|s| (m, s))) {
        let dir = dir();
        {
            let app = open(&dir);
            cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
            shop(&app, shop_moved.then_some(made));
            staff_content(&app, made);
            ok(&app, &builder(), "write_site_file", json!({"system": "shop", "path": "_server/migrations/002-find.sql", "content": FTS, "note": "x"}));
            ok(&app, &builder(), "publish", json!({"system": "shop", "note": "x"}));
        }
        let before = state(&open(&dir), &dir);
        let theirs = back_end(&dir, "shop");
        let found_there = found(&dir, "shop");
        assert!(found_there.contains(&"words 101".to_string()), "{found_there:?}");
        stopped_moving(&dir, at, json!({"name": "x", "to": "staff", "confirm": "x", "note": "x"}));
        let app = open(&dir);
        systems::starting(&app);
        assert!(marks(&app).is_empty(), "{at} {shop_moved} {made:?}");
        if !done {
            assert_eq!(state(&app, &dir), before, "{at} {shop_moved} {made:?}");
            assert_eq!(found(&dir, "shop"), found_there, "{at} {shop_moved} {made:?}");
            assert_eq!(found(&dir, "staff"), Vec::<String>::new(), "{at} {shop_moved} {made:?}");
            let _ = std::fs::remove_dir_all(dir);
            continue;
        }
        assert_eq!(ends_of(&app, "staff"), ["x"], "{at} {shop_moved} {made:?}");
        assert!(ends_of(&app, "shop").is_empty(), "{at} {shop_moved} {made:?}");
        assert_eq!(back_end(&dir, "staff"), theirs, "{at} {shop_moved} {made:?}");
        assert_eq!(back_end(&dir, "shop"), Vec::<String>::new(), "{at} {shop_moved} {made:?}");
        assert_eq!(found(&dir, "staff"), found_there, "{at} {shop_moved} {made:?}");
        assert_eq!(found(&dir, "shop"), Vec::<String>::new(), "{at} {shop_moved} {made:?}");
        assert_eq!(count(&app_db(&dir, "shop"), "SELECT count(*) FROM sqlite_master WHERE tbl_name = 'items'"), 0, "{at} {shop_moved} {made:?}");
        assert_eq!(rows(&dir, "staff", "items"), live(&app, "staff", "items"), "{at} {shop_moved} {made:?}");
        both_write(&app, &dir, "staff", "items");
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A back end copied between two systems whose content is in their own databases, stopped after the target committed
/// and before the source's own database did, then written to there by another program: the next start finishes the
/// move but keeps the source's copy whole, as the rows are no longer the same on both sides.
#[tokio::test]
async fn a_back_end_another_program_wrote_to_after_a_stop_is_kept_where_it_was_written() {
    for made in BOTH {
        a_back_end_another_program_wrote_to_after_a_stop_is_kept_where_it_was_written_made(made).await;
    }
}

async fn a_back_end_another_program_wrote_to_after_a_stop_is_kept_where_it_was_written_made(made: Made) {
    let dir = dir();
    {
        let app = open(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        shop(&app, Some(made));
        staff_content(&app, made);
    }
    let theirs = back_end(&dir, "shop");
    stopped_moving(&dir, "end_source", json!({"name": "x", "to": "staff", "confirm": "x", "note": "x"}));
    app_db(&dir, "shop").execute("INSERT INTO stock(item, n) VALUES (102, 9)", []).unwrap();
    let app = open(&dir);
    systems::starting(&app);
    assert!(marks(&app).is_empty());
    assert_eq!(ends_of(&app, "staff"), ["x"]);
    assert!(ends_of(&app, "shop").is_empty());
    assert_eq!(back_end(&dir, "staff"), theirs);
    let kept = back_end(&dir, "shop");
    assert!(kept.contains(&"2|102|9|18".to_string()) && kept.iter().any(|o| o.starts_with("trigger stock_seen")) && kept.contains(&"migration 001-own.sql".to_string()), "{kept:?}");
    // The collection's table, which nobody wrote to, is gone from it as before.
    assert_eq!(count(&app_db(&dir, "shop"), "SELECT count(*) FROM sqlite_master WHERE tbl_name = 'items'"), 0);
    let _ = std::fs::remove_dir_all(dir);
}

/// The same stop before the target's data.db committed, another program writing to the source's back end meanwhile:
/// the move is undone, the target's copy (nobody wrote to it) taken out, the source's back end whole with that row.
#[tokio::test]
async fn a_back_end_written_to_after_a_stop_that_undoes_the_move_is_whole_where_it_was() {
    for made in BOTH {
        a_back_end_written_to_after_a_stop_that_undoes_the_move_is_whole_where_it_was_made(made).await;
    }
}

async fn a_back_end_written_to_after_a_stop_that_undoes_the_move_is_whole_where_it_was_made(made: Made) {
    let dir = dir();
    {
        let app = open(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        shop(&app, Some(made));
        staff_content(&app, made);
    }
    stopped_moving(&dir, "end_target", json!({"name": "x", "to": "staff", "confirm": "x", "note": "x"}));
    assert_eq!(count(&app_db(&dir, "staff"), "SELECT count(*) FROM stock"), 1, "the target's own database committed");
    app_db(&dir, "shop").execute("INSERT INTO stock(item, n) VALUES (102, 9)", []).unwrap();
    let theirs = back_end(&dir, "shop");
    let app = open(&dir);
    systems::starting(&app);
    assert!(marks(&app).is_empty());
    assert_eq!(ends_of(&app, "shop"), ["x"]);
    assert_eq!(back_end(&dir, "shop"), theirs);
    assert!(theirs.contains(&"2|102|9|18".to_string()), "{theirs:?}");
    assert_eq!(back_end(&dir, "staff"), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(dir);
}

/// A back end into a system made for it (made to keep its content in its own database), stopped at each point: right
/// after that system was made, and either side of its data.db's commit. The next start takes the made system out with
/// the move, or finishes the move. Its system keeps its content in its own database (made either way), or in data.db
/// as an older version made it (`None`): its tables are copied then, not its file, as the system made for it keeps
/// its content in its own database.
#[tokio::test]
async fn a_whole_back_end_moved_into_a_new_system_and_stopped_is_whole_in_one_system_after_the_next_start() {
    for made in [Some(Made::New), Some(Made::Command), None] {
        a_whole_back_end_moved_into_a_new_system_and_stopped_is_whole_in_one_system_after_the_next_start_made(made).await;
    }
}

async fn a_whole_back_end_moved_into_a_new_system_and_stopped_is_whole_in_one_system_after_the_next_start_made(made: Option<Made>) {
    for (at, done) in [("end_made", false), ("end_target", false), ("end_between", true), ("end_source", true)] {
        let dir = dir();
        {
            let app = open(&dir);
            cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
            shop(&app, made);
            // A collection never published, its name first: it goes, and has no table in either database.
            ok(&app, &builder(), "create_collection", json!({"system": "shop", "name": "aaa", "title": "aaa", "read": "public", "note": "x",
                "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
            ok(&app, &builder(), "write_site_file", json!({"system": "shop", "path": "x/aaa.html", "content": "{% for a in collection('aaa') %}{{ a.title }}{% endfor %}", "note": "x"}));
        }
        let before = state(&open(&dir), &dir);
        let (theirs, file) = (back_end(&dir, "shop"), inode(&dir, "shop"));
        stopped_moving(&dir, at, json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}));
        // Stopped with the files changed places: another program writes to the source's file where it is now, and
        // keeps its connection, the write in the file's log only.
        let other = (at == "end_target" && made.is_some()).then(|| {
            let c = app_db(&dir, "lab");
            c.execute_batch("PRAGMA wal_autocheckpoint = 0; INSERT INTO stock(item, n) VALUES (202, 7);").unwrap();
            c
        });
        let mut app = open(&dir);
        assert!(app.system("lab").is_some(), "{at} {made:?}");
        systems::starting(&app);
        if let Some(other) = other {
            // Not changed back while that program holds the file open: it would keep its own index of the file's log
            // beside the harness's. Both stay as they are, the mark too, until a start after it lets go.
            assert_eq!(marks(&app).len(), 1, "{at} {made:?}");
            assert_eq!(inode(&dir, "lab"), file, "{at} {made:?}");
            drop((other, app));
            app = open(&dir);
            systems::starting(&app);
            let shop = app_db(&dir, "shop");
            assert_eq!(count(&shop, "SELECT count(*) FROM stock WHERE item = 202"), 1, "{at} {made:?}: the other program's write is kept");
            shop.execute("DELETE FROM stock WHERE item = 202", []).unwrap();
            drop(shop);
        }
        assert!(marks(&app).is_empty(), "{at}");
        if !done {
            assert!(app.system("lab").is_none(), "{at}");
            assert!(!dir.join("systems/lab").exists(), "{at}");
            assert_eq!(state(&app, &dir), before, "{at}");
            assert_eq!(inode(&dir, "shop"), file, "{at} {made:?}: its own database back in its place");
            assert!(get_text(&app, "/x/").await.contains("鼓"), "{at}");
            let _ = std::fs::remove_dir_all(dir);
            continue;
        }
        assert_eq!(ends_of(&app, "lab"), ["x"], "{at}");
        assert!(ends_of(&app, "shop").is_empty(), "{at}");
        assert!(moved::is_moved(&app.system("lab").unwrap().read()).unwrap(), "{at}");
        assert_eq!(back_end(&dir, "lab"), theirs, "{at}");
        assert_eq!(back_end(&dir, "shop"), Vec::<String>::new(), "{at}");
        assert_eq!(rows(&dir, "lab", "items"), live(&app, "lab", "items"), "{at}");
        assert!(get_text(&app, "/x/").await.contains("鼓"), "{at}");
        // A source whose content is in its own database: that file went, changing places with the target's.
        if made.is_some() {
            assert_eq!(inode(&dir, "lab"), file, "{at} {made:?}");
            both_write(&app, &dir, "lab", "items");
            collection(&app, "shop", "notes");
            ok(&app, &builder(), "publish", json!({"system": "shop", "note": "x"}));
            both_write(&app, &dir, "shop", "notes");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A mismatch noted in `wrong`, for a test that goes through all its variants before it says what was wrong.
fn same<T: PartialEq + std::fmt::Debug>(wrong: &mut Vec<String>, got: T, want: T, what: &str) {
    if got != want {
        wrong.push(format!("{what}: {got:?}, not {want:?}"));
    }
}

/// A move into a system made for it, stopped with the two own databases changed places; then another program makes a
/// table at the source's path (the new system's file now), or puts a file of its own there. Whether the files changed
/// places is known from the move's mark, not guessed from what they hold: the source's database goes back whole to its
/// place and the new system is taken out; where the file at the source's path is neither of the two the move left,
/// both stay as they are, the mark too, nothing of the source's database is taken away, and neither system takes
/// anything from the database at its path.
#[tokio::test]
async fn a_swap_stopped_half_way_is_known_from_the_mark_whatever_another_program_puts_at_the_source_s_path() {
    let mut wrong = vec![];
    for made in BOTH {
        for replaced in [false, true] {
            let w = &mut wrong;
            let dir = dir();
            {
                let app = open(&dir);
                cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
                shop(&app, Some(made));
            }
            let before = state(&open(&dir), &dir);
            let (theirs, file) = (back_end(&dir, "shop"), inode(&dir, "shop"));
            stopped_moving(&dir, "end_target", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}));
            assert_eq!(inode(&dir, "lab"), file, "{made:?} {replaced}: stopped with the files changed places");
            let at = dir.join("systems/shop/app.db");
            if replaced {
                let new = dir.join("systems/shop/other.db");
                Connection::open(&new).unwrap().execute_batch("CREATE TABLE theirs(x)").unwrap();
                for side in ["-wal", "-shm"] {
                    let _ = std::fs::remove_file(format!("{}{side}", at.display()));
                }
                std::fs::rename(&new, &at).unwrap();
            } else {
                app_db(&dir, "shop").execute_batch("CREATE TABLE IF NOT EXISTS theirs(x)").unwrap();
            }
            let held = (data_of(&dir, "shop"), data_of(&dir, "lab"));
            let app = open(&dir);
            systems::starting(&app);
            let v = format!("{made:?} {}", if replaced { "a file put there" } else { "a table made there" });
            let lab = dir.join("systems/lab/app.db").exists();
            if replaced {
                same(w, marks(&app).len(), 1, &format!("{v}: marks"));
                // Which file is which not known: neither system takes anything from the one at its path.
                held_both(w, &app, &v);
                same(w, (data_of(&dir, "shop"), data_of(&dir, "lab")), held.clone(), &format!("{v}: both data.db as the move left them"));
                same(w, app.system("lab").is_some() && lab, true, &format!("{v}: the system made for it is there"));
                if lab {
                    same(w, inode(&dir, "lab"), file, &format!("{v}: the source's file where the move left it"));
                    same(w, back_end(&dir, "lab"), theirs.clone(), &format!("{v}: the source's back end whole"));
                    same(w, strings(&app_db(&dir, "lab"), "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'items'"), vec!["items".to_string()], &format!("{v}: the source's collection table"));
                }
            } else {
                same(w, marks(&app).len(), 0, &format!("{v}: marks"));
                same(w, app.system("lab").is_none() && !dir.join("systems/lab").exists(), true, &format!("{v}: the system made for it taken out"));
                same(w, inode(&dir, "shop"), file, &format!("{v}: its own database back in its place"));
                same(w, back_end(&dir, "shop"), theirs.clone(), &format!("{v}: its back end"));
                same(w, state(&app, &dir), before, &format!("{v}: everything as before"));
                same(w, get_text(&app, "/x/").await.contains("鼓"), true, &format!("{v}: its page"));
            }
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Systems `shop` and `lab` held by a stopped move (`appdata::hold`): each read (which looks at its own database,
/// and catches up in the background), then asked to catch up, which it refuses in so many words.
fn held_both(w: &mut Vec<String>, app: &Shared, v: &str) {
    for sys in ["shop", "lab"] {
        let Some(s) = app.system(sys) else {
            w.push(format!("{v}: {sys} is not there"));
            continue;
        };
        drop(s.read());
        for _ in 0..500 {
            if !s.catching_up() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let asked = moved::catch_up(&s);
        same(w, asked.as_ref().err().is_some_and(|e| e.contains("不在原位")), true, &format!("{v}: {sys} asked to catch up ({asked:?})"));
    }
}

/// What data.db of system `sys` holds of its content and its own database, read off its file: every record as it
/// is, what it keeps of its own database (its `own_` settings and `content_home`), and what waits to go there.
fn data_of(dir: &Path, sys: &str) -> Vec<String> {
    let c = Connection::open(dir.join(format!("systems/{sys}/data.db"))).unwrap();
    let mut out = strings(&c, "SELECT concat_ws('|', id, collection, coalesce(published, '-'), coalesce(draft, '-'), draft_deleted) FROM records ORDER BY id");
    out.extend(strings(&c, "SELECT key || '=' || value FROM site_settings WHERE key LIKE 'own\\_%' ESCAPE '\\' OR key = 'content_home' ORDER BY key"));
    for t in strings(&c, "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('own_out', 'own_held', 'own_sent') ORDER BY name") {
        out.push(format!("{t} {}", count(&c, &format!("SELECT count(*) FROM {t}"))));
    }
    out
}

/// A move into a system made for it, stopped with the two own databases changed places; then another program at
/// both files, holding them open, so the start cannot change them back: it writes a row into the source's collection
/// (in the source's file, now at the new system's path) and a table of its own into the file now at the source's
/// path. While the move's mark stands, neither system takes anything from the database at its path, which is not its
/// own: not at the start, not when a request reads, not when it is asked to catch up; both data.db stay as the move
/// left them. Once that program lets go, the next start puts the files back and takes the new system out, and the
/// source takes the row.
#[tokio::test]
async fn while_two_own_databases_a_stopped_move_left_changed_places_neither_system_takes_from_the_one_at_its_path() {
    let mut wrong = vec![];
    for made in BOTH {
        let w = &mut wrong;
        let v = format!("{made:?}");
        let dir = dir();
        {
            let app = open(&dir);
            cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
            shop(&app, Some(made));
        }
        let file = inode(&dir, "shop");
        stopped_moving(&dir, "end_target", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}));
        assert_eq!(inode(&dir, "lab"), file, "{v}: stopped with the files changed places");
        let theirs = app_db(&dir, "lab");
        theirs.execute_batch("INSERT INTO items(title) VALUES ('别的程序')").unwrap();
        let at_source = app_db(&dir, "shop");
        at_source.execute_batch("CREATE TABLE theirs(x); INSERT INTO theirs VALUES (1);").unwrap();
        let before = (data_of(&dir, "shop"), data_of(&dir, "lab"));
        {
            let app = open(&dir);
            systems::starting(&app);
            same(w, marks(&app).len(), 1, &format!("{v}: the mark stands"));
            same(w, get_text(&app, "/x/").await.contains("别的程序"), false, &format!("{v}: the source's page"));
            held_both(w, &app, &v);
            same(w, (data_of(&dir, "shop"), data_of(&dir, "lab")), before.clone(), &format!("{v}: both data.db as the move left them"));
        }
        drop((theirs, at_source));
        let app = open(&dir);
        systems::starting(&app);
        same(w, marks(&app).len(), 0, &format!("{v}: marks after it let go"));
        same(w, app.system("lab").is_none() && !dir.join("systems/lab").exists(), true, &format!("{v}: the system made for it taken out"));
        same(w, inode(&dir, "shop"), file, &format!("{v}: its own database back in its place"));
        same(w, titles(&app, "shop", "items"), vec!["鼓".to_string(), "别的程序".to_string()], &format!("{v}: the source took the row"));
        let _ = std::fs::remove_dir_all(dir);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A back end moved as a file (neither system's content in its own database), stopped after the file went, while
/// another program holds it at the target's path: the start cannot move it back, and the mark stays. Until it can,
/// neither system opens its own data: the source does not make a new, empty one at its own path (a run, a publish, a
/// take-out would), so the next start, once that program lets go, finds the way back clear and puts the file back
/// whole.
#[tokio::test]
async fn a_back_end_moved_as_a_file_that_cannot_go_back_at_a_start_is_not_replaced_by_an_empty_one() {
    let mut wrong = vec![];
    let w = &mut wrong;
    let dir = dir();
    {
        let app = open(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        shop(&app, None);
        ok(&app, &builder(), "create_system", json!({"name": "lab", "title": "实验", "note": "x"}));
        as_before(&app, "lab");
    }
    let (theirs, file) = (back_end(&dir, "shop"), inode(&dir, "shop"));
    stopped_moving(&dir, "end_target", json!({"name": "x", "to": "lab", "confirm": "x", "note": "x"}));
    assert_eq!(inode(&dir, "lab"), file, "stopped with the file at the target's path");
    let other = app_db(&dir, "lab");
    assert_eq!(count(&other, "SELECT count(*) FROM stock"), 1);
    {
        let app = open(&dir);
        systems::starting(&app);
        same(w, marks(&app).len(), 1, "the mark stands");
        let s = app.system("shop").unwrap();
        let conn = s.conn();
        let opened = s.app(&conn).map(drop);
        same(w, opened.as_ref().err().is_some_and(|e| e.contains("不在原位")), true, &format!("the source's own data opened ({opened:?})"));
    }
    drop(other);
    let app = open(&dir);
    systems::starting(&app);
    same(w, marks(&app).len(), 0, "marks after it let go");
    same(w, ends_of(&app, "lab").is_empty() && !dir.join("systems/lab/app.db").exists(), true, "nothing of it left in the target");
    same(w, dir.join("systems/shop/app.db").exists().then(|| inode(&dir, "shop")), Some(file), "the source's file back in its place");
    same(w, dir.join("systems/shop/app.db").exists().then(|| back_end(&dir, "shop")), Some(theirs), "its back end whole");
    same(w, get_text(&app, "/x/").await.contains("鼓"), true, "its page");
    let _ = std::fs::remove_dir_all(dir);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A backup while a stopped move holds two systems (`appdata::hold`): their own databases are not where they belong,
/// each at the other's path, and a copy by path would file each under the other system. Refused in so many words,
/// whole or of one system, nothing written; a restore too, as it backs up what it replaces first. Once the move is
/// put right, each goes through.
#[tokio::test]
async fn a_backup_while_a_stopped_move_holds_two_systems_is_refused() {
    let mut wrong = vec![];
    let w = &mut wrong;
    let dir = dir();
    let archive = {
        let app = open(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        shop(&app, Some(Made::New));
        let mut out = std::io::Cursor::new(Vec::new());
        cms_harness::backup::export_live(&app, &mut out).unwrap();
        out.into_inner()
    };
    stopped_moving(&dir, "end_target", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}));
    let other = app_db(&dir, "lab");
    assert!(count(&other, "SELECT count(*) FROM sqlite_master") > 0);
    {
        let app = open(&dir);
        systems::starting(&app);
        assert_eq!(marks(&app).len(), 1);
        let backups = files_under(&dir.join("backups"));
        let held = |what: &str, done: Result<(), String>, w: &mut Vec<String>| same(w, done.as_ref().err().is_some_and(|e| e.contains("不在原位")), true, &format!("{what} ({done:?})"));
        held("a whole backup", cms_harness::backup::export_live(&app, std::io::Cursor::new(Vec::new())), w);
        for sys in ["shop", "lab"] {
            held(&format!("a backup of {sys}"), cms_harness::backup::export_system(&app, &app.system(sys).unwrap(), std::io::Cursor::new(Vec::new())), w);
        }
        held("a whole restore", cms_harness::backup::restore_live(&app, std::io::Cursor::new(&archive)).map(drop), w);
        same(w, marks(&app).len(), 1, "the mark stands");
        same(w, files_under(&dir.join("backups")), backups, "nothing written in backups/");
    }
    drop(other);
    let app = open(&dir);
    systems::starting(&app);
    same(w, marks(&app).len(), 0, "put right once that program let go");
    same(w, cms_harness::backup::export_live(&app, std::io::Cursor::new(Vec::new())).is_ok(), true, "a whole backup then");
    same(w, cms_harness::backup::restore_live(&app, std::io::Cursor::new(&archive)).is_ok(), true, "a whole restore then");
    same(w, moved::catch_up(&app.system("shop").unwrap()).is_ok(), true, "the source catches up after it");
    same(w, get_text(&app, "/x/").await.contains("鼓"), true, "its page");
    let _ = std::fs::remove_dir_all(dir);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A system a move's mark names, the move not put right (here: the two own databases still changed places, as
/// another program held one at the start), is not deleted, either of the two: its folder holds the other system's own
/// database. Refused in its own words before its backup is taken, and both stay as they are.
#[tokio::test]
async fn a_system_a_stopped_move_names_is_not_deleted() {
    let mut wrong = vec![];
    let w = &mut wrong;
    let dir = dir();
    {
        let app = open(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        shop(&app, Some(Made::New));
    }
    let file = inode(&dir, "shop");
    stopped_moving(&dir, "end_target", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}));
    let other = app_db(&dir, "lab");
    assert!(count(&other, "SELECT count(*) FROM sqlite_master") > 0);
    let app = open(&dir);
    systems::starting(&app);
    assert_eq!(marks(&app).len(), 1);
    for name in ["lab", "shop"] {
        let said = match cms_harness::tools::call(&app, &builder(), "delete_system", json!({"name": name, "confirm": name, "note": "x"})) {
            Ok(v) => format!("deleted: {v}"),
            Err(e) => e,
        };
        same(w, said.contains("挪端") && said.contains("再删"), true, &format!("{name}: {said}"));
    }
    same(w, app.system("lab").is_some() && app.system("shop").is_some(), true, "both systems there");
    same(w, dir.join("systems/lab/app.db").exists() && inode(&dir, "lab") == file, true, "the source's own database where the move left it");
    drop(other);
    let _ = std::fs::remove_dir_all(dir);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Another program holds the source's own database open (idle, having read it): the two files do not change places,
/// as that program would keep its own index of the file's log beside the harness's; the back end's tables are copied
/// into the system made for it instead, and that program's connection reads a whole file after.
#[tokio::test]
async fn a_back_end_another_program_holds_open_is_copied_into_a_system_made_for_it() {
    let mut wrong = vec![];
    for made in BOTH {
        let w = &mut wrong;
        let was = w.len();
        let dir = dir();
        let app = open(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        shop(&app, Some(made));
        let other = app_db(&dir, "shop");
        assert!(count(&other, "SELECT count(*) FROM sqlite_master") > 0);
        let (theirs, file) = (back_end(&dir, "shop"), inode(&dir, "shop"));
        let out = ok(&app, &builder(), "move_end", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}));
        let v = format!("{made:?}");
        same(w, out["app_data"].clone(), json!(true), &format!("{v}: app_data"));
        same(w, inode(&dir, "shop"), file, &format!("{v}: copied, the file where it was"));
        same(w, back_end(&dir, "lab"), theirs, &format!("{v}: the back end in the system made for it"));
        same(w, back_end(&dir, "shop"), vec![], &format!("{v}: none left in the source's"));
        same(w, rows(&dir, "lab", "items"), live(&app, "lab", "items"), &format!("{v}: the rows"));
        same(w, marks(&app).len(), 0, &format!("{v}: marks"));
        same(w, get_text(&app, "/x/").await.contains("鼓"), true, &format!("{v}: its page"));
        same(w, count(&other, "SELECT count(*) FROM sqlite_master WHERE name IN ('items', 'stock')"), 0, &format!("{v}: what the other program reads"));
        same(w, strings(&other, "PRAGMA integrity_check"), vec!["ok".to_string()], &format!("{v}: the other program's file"));
        drop(other);
        if w.len() == was {
            both_write(&app, &dir, "lab", "items");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The child of a test whose move runs in a process of its own, with what the test set: the move `HC_TEST_MOVE_ARGS`.
#[test]
#[ignore]
fn child_moves() {
    let Ok(dir) = std::env::var("HC_TEST_MOVE_DIR") else { return };
    let app = open(Path::new(&dir));
    let args: Value = serde_json::from_str(&std::env::var("HC_TEST_MOVE_ARGS").unwrap()).unwrap();
    println!("moved: {}", ok(&app, &builder(), "move_end", args));
}

/// Where the two files cannot change places in one step of the file system (it answers EINVAL, as NFS and older ZFS
/// do: `HC_TEST_SWAP`, a debug build), the back end's tables are copied into the system made for it, as the documents
/// say, not refused.
#[tokio::test]
async fn a_back_end_goes_into_a_system_made_for_it_where_files_cannot_change_places() {
    let mut wrong = vec![];
    for made in BOTH {
        let w = &mut wrong;
        let dir = dir();
        {
            let app = open(&dir);
            cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
            shop(&app, Some(made));
        }
        let (theirs, file) = (back_end(&dir, "shop"), inode(&dir, "shop"));
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child_moves", "--ignored", "--nocapture", "--test-threads=1"])
            .env("HC_TEST_MOVE_DIR", &dir)
            .env("HC_TEST_SWAP", "einval")
            .env("HC_TEST_MOVE_ARGS", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}).to_string())
            .output()
            .unwrap();
        let v = format!("{made:?}");
        if !out.status.success() {
            w.push(format!("{v}: the move failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)));
            let _ = std::fs::remove_dir_all(dir);
            continue;
        }
        let app = open(&dir);
        same(w, inode(&dir, "shop"), file, &format!("{v}: copied, the file where it was"));
        same(w, back_end(&dir, "lab"), theirs, &format!("{v}: the back end in the system made for it"));
        same(w, back_end(&dir, "shop"), vec![], &format!("{v}: none left in the source's"));
        same(w, rows(&dir, "lab", "items"), live(&app, "lab", "items"), &format!("{v}: the rows"));
        same(w, marks(&app).len(), 0, &format!("{v}: marks"));
        same(w, get_text(&app, "/x/").await.contains("鼓"), true, &format!("{v}: its page"));
        let _ = std::fs::remove_dir_all(dir);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A back end that goes as a file, while another program reads an older state of it and a write since is still in
/// its log only: refused, as the log cannot be written into the file, and nothing of the move made.
#[tokio::test]
async fn a_back_end_whose_log_another_program_holds_is_not_moved_as_a_file() {
    let dir = dir();
    let app = open(&dir);
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    shop(&app, None);
    // A system made new keeps its content in its own database: the file would go into one an older version made.
    ok(&app, &builder(), "create_system", json!({"name": "lab", "title": "实验", "note": "x"}));
    as_before(&app, "lab");
    let reader = app_db(&dir, "shop");
    reader.execute_batch("BEGIN; SELECT count(*) FROM stock;").unwrap();
    let writer = app_db(&dir, "shop");
    writer.execute("INSERT INTO stock(item, n) VALUES (102, 9)", []).unwrap();
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "x", "to": "lab", "confirm": "x", "note": "x"}));
    assert!(e.contains("还有连接开着它"), "{e}");
    reader.execute_batch("COMMIT").unwrap();
    drop((reader, writer));
    assert!(ends_of(&app, "lab").is_empty());
    assert_eq!(state(&app, &dir), before);
    assert!(marks(&app).is_empty());
    assert!(get_text(&app, "/x/").await.contains("鼓"));
    let _ = std::fs::remove_dir_all(dir);
}

/// A back end that goes as a file while another program holds it open, idle: refused in so many words (that program
/// would go on with its own index of the file's log, beside the one the harness makes at the new path: two of one
/// database, which corrupt it once both write), nothing of the move made, and that program's file whole.
#[tokio::test]
async fn a_back_end_another_program_holds_open_is_not_moved_as_a_file() {
    let dir = dir();
    let app = open(&dir);
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    shop(&app, None);
    ok(&app, &builder(), "create_system", json!({"name": "lab", "title": "实验", "note": "x"}));
    as_before(&app, "lab");
    let other = app_db(&dir, "shop");
    assert_eq!(count(&other, "SELECT count(*) FROM stock"), 1);
    let (before, file) = (state(&app, &dir), inode(&dir, "shop"));
    let said = match cms_harness::tools::call(&app, &builder(), "move_end", json!({"name": "x", "to": "lab", "confirm": "x", "note": "x"})) {
        Ok(v) => format!("moved: {v}"),
        Err(e) => e,
    };
    assert!(said.contains("另一个程序还开着"), "{said}");
    assert_eq!(inode(&dir, "shop"), file);
    assert_eq!(state(&app, &dir), before);
    assert!(marks(&app).is_empty());
    assert!(ends_of(&app, "lab").is_empty());
    assert_eq!(strings(&other, "PRAGMA integrity_check"), ["ok"]);
    assert_eq!(count(&other, "SELECT count(*) FROM stock"), 1);
    drop(other);
    assert!(get_text(&app, "/x/").await.contains("鼓"));
    let _ = std::fs::remove_dir_all(dir);
}

/// A back end whose tables are copied, refused whole in its own words: a virtual table of another module than fts5, a
/// full-text index that keeps no text, a table of its own under a name the target's database has, a view of its own
/// over a collection that stays.
#[tokio::test]
async fn a_back_end_that_cannot_be_copied_is_refused_whole_in_its_own_words() {
    for made in BOTH {
        a_back_end_that_cannot_be_copied(made);
    }
}

fn a_back_end_that_cannot_be_copied(made: Made) {
    let cases = [
        // Made by another program: a migration cannot make one (the module reads a setting `confine` refuses).
        ("", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}), "rtree 虚拟表 boxes"),
        ("CREATE VIRTUAL TABLE blind USING fts5(w, content=''); INSERT INTO blind(rowid, w) VALUES (1, 'drum');", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}), "全文索引 blind 不存原文"),
        ("CREATE TABLE docs(id INTEGER PRIMARY KEY);", json!({"name": "x", "to": "staff", "confirm": "x", "note": "x"}), "已经有叫 docs 的表或者索引"),
        ("CREATE VIEW notes_seen AS SELECT id FROM notes;", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}), "用到留下的集合：view notes_seen（notes）"),
    ];
    for (sql, args, said) in cases {
        let dir = dir();
        let app = open(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        shop(&app, Some(made));
        // A collection no 端 shows: it stays.
        collection(&app, "shop", "notes");
        ok(&app, &builder(), "publish", json!({"system": "shop", "note": "x"}));
        staff_content(&app, made);
        match sql {
            "" => app_db(&dir, "shop").execute_batch("CREATE VIRTUAL TABLE boxes USING rtree(id, x0, x1); INSERT INTO boxes VALUES (1, 0, 5);").unwrap(),
            _ => {
                ok(&app, &builder(), "write_site_file", json!({"system": "shop", "path": "_server/migrations/002-more.sql", "content": sql, "note": "x"}));
                ok(&app, &builder(), "publish", json!({"system": "shop", "note": "x"}));
            }
        }
        let before = state(&app, &dir);
        let e = err(&app, &builder(), "move_end", args);
        assert!(e.contains(said), "{said}: {e}");
        assert!(app.system("lab").is_none(), "{said}");
        assert_eq!(state(&app, &dir), before, "{said}");
        assert!(marks(&app).is_empty(), "{said}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A row held back of a collection that goes, the move stopped between the two data.db commits: the next start
/// finishes it, the row held back in the target and no line of it left in the source; the file of an account that
/// went is in the target alone, and the list of the files the move copied is gone.
#[tokio::test]
async fn a_held_row_of_a_move_stopped_between_the_two_data_commits_is_in_the_target_alone_after_start() {
    for made in BOTH {
        a_held_row_of_a_move_stopped_between_the_two_data_commits_is_in_the_target_alone_after_start_made(made).await;
    }
}

async fn a_held_row_of_a_move_stopped_between_the_two_data_commits_is_in_the_target_alone_after_start_made(made: Made) {
    let dir = dir();
    both_moved(&dir, made);
    let one = moved::TOP_ID + 1;
    let pic = format!("{:032x}.png", 7);
    {
        let app = open(&dir);
        app_db(&dir, "site").execute("INSERT INTO tasks(id, title) VALUES (?1, '太大')", [one]).unwrap();
        moved::catch_up(&app.system("site").unwrap()).unwrap();
        assert_eq!(count(&app.system("site").unwrap().read(), "SELECT count(*) FROM own_held WHERE tbl = 'tasks'"), 1);
        let member = b_with_people(&app);
        let site = app.system("site").unwrap();
        std::fs::create_dir_all(site.uploads().join("m")).unwrap();
        std::fs::write(site.uploads().join("m").join(&pic), b"png").unwrap();
        site.conn().execute("INSERT INTO member_files(name, member_id, bytes) VALUES (?1, ?2, 3)", cms_harness::db::params![pic, member]).unwrap();
    }
    stopped_at(&dir, "end_between");
    let app = open(&dir);
    systems::starting(&app);
    assert!(marks(&app).is_empty());
    let (site, staff) = (app.system("site").unwrap(), app.system("staff").unwrap());
    assert!(!site.uploads().join("m").join(&pic).exists() && staff.uploads().join("m").join(&pic).is_file(), "the account's file went");
    let lists: Vec<_> = std::fs::read_dir(&staff.dir).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().ends_with(".uploads")).collect();
    assert!(lists.is_empty(), "{lists:?}");
    assert_eq!(ends_of(&app, "staff"), ["b"]);
    assert_eq!(count(&app.system("site").unwrap().read(), "SELECT count(*) FROM own_held WHERE tbl = 'tasks'"), 0);
    assert_eq!(count(&app.system("site").unwrap().read(), "SELECT count(*) FROM own_out"), 0);
    assert_eq!(count(&app.system("staff").unwrap().read(), &format!("SELECT count(*) FROM own_held WHERE tbl = 'tasks' AND id = {one}")), 1);
    assert_eq!(count(&app_db(&dir, "staff"), &format!("SELECT count(*) FROM tasks WHERE id = {one}")), 1);
    assert_eq!(count(&app_db(&dir, "site"), "SELECT count(*) FROM sqlite_master WHERE name = 'tasks'"), 0);
    let _ = std::fs::remove_dir_all(dir);
}

/// A mark the last start could not put right is kept for the next one: a move of that 端 is refused meanwhile.
#[tokio::test]
async fn a_move_of_an_end_whose_last_move_is_not_put_right_is_refused() {
    let dir = dir();
    let app = open(&dir);
    two_ends(&app);
    let mark = r#"{"token":"0123456789abcdef","from":"site","to":"gone","collections":[],"views":[],"app":false}"#;
    app.ledger().conn().execute("INSERT INTO site_settings(key, value) VALUES ('end_move:b', ?1)", [mark]).unwrap();
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x"}));
    assert!(e.contains("上一次挪停在了一半"), "{e}");
    assert_eq!(state(&app, &dir), before);
    assert!(app.system("staff").is_none());
    assert_eq!(strings(&app.ledger().read(), "SELECT value FROM site_settings WHERE key = 'end_move:b'"), [mark]);
    let _ = std::fs::remove_dir_all(dir);
}

/// `shop`'s back end with two full-text indexes (fts5): one keeping its own text, one indexing `stock_tags`
/// (external content, `rowid`s 1 and 3), each with what finds in it. What finds where.
const FTS: &str = "CREATE VIRTUAL TABLE stock_words USING fts5(word, tokenize = 'unicode61');
INSERT INTO stock_words(rowid, word) VALUES (101, 'snare drum'), (7, 'cymbal');
CREATE VIRTUAL TABLE tags_find USING fts5(tag, content = 'stock_tags');
INSERT INTO tags_find(tags_find) VALUES ('rebuild');";

/// What the full-text indexes of `FTS` find in system `sys`'s own database, and the tables there whose names begin
/// with theirs.
fn found(dir: &Path, sys: &str) -> Vec<String> {
    let c = app_db(dir, sys);
    let mut out = vec![];
    if count(&c, "SELECT count(*) FROM sqlite_master WHERE name IN ('stock_words', 'tags_find')") == 2 {
        out = strings(&c, "SELECT 'words ' || rowid FROM stock_words WHERE stock_words MATCH 'drum' UNION ALL SELECT 'tags ' || rowid || ' ' || tag FROM tags_find WHERE tags_find MATCH 'c'");
    }
    out.extend(strings(&c, "SELECT type || ' ' || name FROM sqlite_master WHERE name LIKE 'stock\\_words%' ESCAPE '\\' OR name LIKE 'tags\\_find%' ESCAPE '\\' ORDER BY name"));
    out
}

/// A back end's full-text indexes (fts5) go with it when its tables are copied: made again there from their own SQL,
/// one with its rows (their `rowid`s), one made again from the table it indexes; the tables each keeps for itself made
/// with it, not copied as tables of their own. Into a new system and into one that keeps its content in its own
/// database, the content there from the first or moved by the command.
#[tokio::test]
async fn a_back_ends_full_text_indexes_go_with_it_when_its_tables_are_copied() {
    let ways = [("lab", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"})), ("staff", json!({"name": "x", "to": "staff", "confirm": "x", "note": "x"}))];
    for ((to, args), made) in ways.into_iter().flat_map(|w| BOTH.map(|made| (w.clone(), made))) {
        let dir = dir();
        let app = open(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        shop(&app, Some(made));
        staff_content(&app, made);
        ok(&app, &builder(), "write_site_file", json!({"system": "shop", "path": "_server/migrations/002-find.sql", "content": FTS, "note": "x"}));
        ok(&app, &builder(), "publish", json!({"system": "shop", "note": "x"}));
        let there = found(&dir, "shop");
        assert!(there.contains(&"words 101".to_string()) && there.contains(&"tags 3 c".to_string()) && there.contains(&"table stock_words_data".to_string()), "{made:?} {there:?}");
        let out = ok(&app, &builder(), "move_end", args);
        assert_eq!(out["app_data"], true, "{to} {made:?}: {out}");
        assert_eq!(found(&dir, to), there, "{to} {made:?}");
        assert_eq!(found(&dir, "shop"), Vec::<String>::new(), "{to} {made:?}");
        assert!(marks(&app).is_empty(), "{to} {made:?}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The child of `the_files_a_move_copied_go_at_once_when_its_mark_cannot_list_them`: the move `HC_TEST_MOVE_ARGS`,
/// what it answered printed (`HC_TEST_OWNCOLL_CRASH` makes a step fail, a debug build).
#[test]
#[ignore]
fn child_moves_and_says() {
    let Ok(dir) = std::env::var("HC_TEST_MOVE_DIR") else { return };
    let app = open(Path::new(&dir));
    let args: Value = serde_json::from_str(&std::env::var("HC_TEST_MOVE_ARGS").unwrap()).unwrap();
    match cms_harness::tools::call(&app, &builder(), "move_end", args) {
        Ok(v) => println!("answered: {v}"),
        Err(e) => println!("refused: {e}"),
    }
}

/// A move whose mark cannot be given the place of the list of files it copies (the ledger's write made to fail in a
/// process of its own) copies none: refused, nothing of it on either side.
#[tokio::test]
async fn the_files_a_move_copied_go_at_once_when_its_mark_cannot_list_them() {
    let dir = dir();
    {
        let app = open(&dir);
        two_ends(&app);
        ok(&app, &builder(), "create_system", json!({"name": "staff", "title": "员工", "note": "x"}));
    }
    let before = state(&open(&dir), &dir);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_moves_and_says", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_MOVE_DIR", &dir)
        .env("HC_TEST_OWNCOLL_CRASH", "remark_uploads")
        .env("HC_TEST_MOVE_ARGS", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}).to_string())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("refused: 没有挪") && said.contains("测试里让它没有写成"), "{said}{}", String::from_utf8_lossy(&out.stderr));
    let app = open(&dir);
    assert_eq!(state(&app, &dir), before);
    assert!(marks(&app).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// A row the harness holds back keeps its owner when the owner's account goes with it; one whose owner stays behind
/// is nobody's there, as a record's is (the number would be somebody else's in the other system), and is counted
/// among the owners cleared. The account's own file goes with it, out of the system it leaves.
#[tokio::test]
async fn a_held_row_keeps_an_owner_who_moves_and_loses_one_who_stays_and_says_so() {
    for made in BOTH {
        a_held_row_keeps_an_owner_who_moves_and_loses_one_who_stays_and_says_so_made(made).await;
    }
}

async fn a_held_row_keeps_an_owner_who_moves_and_loses_one_who_stays_and_says_so_made(made: Made) {
    let dir = dir();
    let app = open(&dir);
    made_as(&app, "site", made);
    two_ends(&app);
    let mover = b_with_people(&app);
    let stayer = ok(&app, &builder(), "create_member", json!({"email": "xiaoli", "password": "pass-123456", "name": "小李", "note": "x"}))["id"].as_i64().unwrap();
    let pic = format!("{:032x}.png", 9);
    let mine = app.system("site").unwrap().uploads().join("m");
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join(&pic), b"png").unwrap();
    app.system("site").unwrap().conn().execute("INSERT INTO member_files(name, member_id, bytes) VALUES (?1, ?2, 3)", cms_harness::db::params![pic, mover]).unwrap();
    let site = moved_in(&app, "site", made);
    staff_content(&app, made);
    let (one, two) = (moved::TOP_ID + 1, moved::TOP_ID + 2);
    let db = app_db(&dir, "site");
    db.execute("INSERT INTO tasks(id, title, _owner) VALUES (?1, '乙的', ?2)", [one, mover]).unwrap();
    db.execute("INSERT INTO tasks(id, title, _owner) VALUES (?1, '别人的', ?2)", [two, stayer]).unwrap();
    drop(db);
    moved::catch_up(&site).unwrap();
    assert_eq!(count(&site.read(), "SELECT count(*) FROM own_held"), 2);

    let out = ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    assert_eq!(out["owners_cleared"], 1, "{out}");
    assert!(!mine.join(&pic).exists() && app.system("staff").unwrap().uploads().join("m").join(&pic).is_file(), "the account's file went");
    let owners = strings(&app_db(&dir, "staff"), "SELECT concat_ws('|', id, coalesce(_owner, '-')) FROM tasks WHERE id > 4503599627370496 ORDER BY id");
    assert_eq!(owners, [format!("{one}|{mover}"), format!("{two}|-")]);
    // A member keeps their number in the system they go to (a number taken there refuses the move): the owner kept
    // is the same account there.
    let staff = app.system("staff").unwrap();
    assert_eq!(strings(&staff.read(), &format!("SELECT email FROM members WHERE id = {mover}")), ["laowang"]);
    assert_eq!(count(&staff.read(), &format!("SELECT count(*) FROM members WHERE id = {stayer}")), 0);
    let _ = std::fs::remove_dir_all(dir);
}

/// A collection that was deleted, with its definition put back as a draft and a record's draft waiting, goes with the
/// 端 that shows it out of a system whose content is in its own database: its table, which that database keeps after
/// the delete as data.db keeps its records, goes with it as it is, and published there it has the drafts. A table of
/// the target's own under its name refuses the move.
#[tokio::test]
async fn a_deleted_collection_with_drafts_goes_out_of_a_system_whose_content_is_in_its_own_database() {
    for made in BOTH {
        a_deleted_collection_with_drafts_goes_out_of_a_system_whose_content_is_in_its_own_database_made(made).await;
    }
}

async fn a_deleted_collection_with_drafts_goes_out_of_a_system_whose_content_is_in_its_own_database_made(made: Made) {
    let dir = dir();
    let app = open(&dir);
    made_as(&app, "site", made);
    two_ends(&app);
    let site = moved_in(&app, "site", made);
    staff_content(&app, made);
    collection(&app, "site", "ideas");
    let id = ok(&app, &builder(), "create_record", json!({"collection": "ideas", "data": {"title": "想法"}, "note": "x"}))["id"].as_i64().unwrap();
    publish_all(&app);
    assert_eq!(count(&app_db(&dir, "site"), "SELECT count(*) FROM ideas"), 1);
    ok(&app, &builder(), "update_record", json!({"id": id, "data": {"title": "想法二"}, "note": "x"}));
    ok(&app, &builder(), "delete_collection", json!({"name": "ideas", "confirm": 1, "note": "x"}));
    ok(&app, &builder(), "publish", json!({"targets": ["collection:ideas"], "note": "x"}));
    let v = ok(&app, &reader(), "list_versions", json!({"target": "collection:ideas"}));
    ok(&app, &builder(), "restore_version", json!({"target": "collection:ideas", "version_id": v[1]["id"], "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "b/index.html", "content": "{% for t in collection('tasks') %}<p>{{ t.title }}</p>{% endfor %}{% for i in collection('ideas') %}<p>{{ i.title }}</p>{% endfor %}", "note": "x"}));
    assert_eq!(strings(&site.read(), "SELECT deleted || ' ' || (draft IS NOT NULL) FROM collections WHERE name = 'ideas'"), ["1 1"]);
    let had = rows(&dir, "site", "ideas");
    assert_eq!(had.len(), 1, "the table stays after the delete");

    ok(&app, &builder(), "write_site_file", json!({"system": "staff", "path": "_server/migrations/001-ideas.sql", "content": "CREATE TABLE ideas(id INTEGER PRIMARY KEY);", "note": "x"}));
    ok(&app, &builder(), "publish", json!({"system": "staff", "note": "x"}));
    let before = state(&app, &dir);
    let e = err(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    assert!(e.contains("ideas") && e.contains("同名"), "{e}");
    assert_eq!(state(&app, &dir), before);
    ok(&app, &builder(), "write_site_file", json!({"system": "staff", "path": "_server/migrations/002-no-ideas.sql", "content": "DROP TABLE ideas;", "note": "x"}));
    ok(&app, &builder(), "publish", json!({"system": "staff", "note": "x"}));

    let out = ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "confirm": "b", "note": "x"}));
    assert_eq!(out["collections"], json!(["ideas", "tasks"]), "{out}");
    let staff = app.system("staff").unwrap();
    assert_eq!(strings(&staff.read(), "SELECT deleted || ' ' || (draft IS NOT NULL) FROM collections WHERE name = 'ideas'"), ["1 1"]);
    assert_eq!(count(&staff.read(), "SELECT count(*) FROM records WHERE collection = 'ideas' AND draft IS NOT NULL"), 1);
    assert_eq!(rows(&dir, "staff", "ideas"), had);
    assert_eq!(count(&app_db(&dir, "site"), "SELECT count(*) FROM sqlite_master WHERE tbl_name = 'ideas'"), 0);
    assert_eq!(count(&site.read(), "SELECT count(*) FROM records WHERE collection = 'ideas'"), 0);
    assert_eq!(outbox(&app, "staff"), 0);
    ok(&app, &builder(), "publish", json!({"system": "staff", "note": "x"}));
    assert_eq!(rows(&dir, "staff", "ideas"), live(&app, "staff", "ideas"));
    assert!(rows(&dir, "staff", "ideas")[0].contains("想法二"), "{:?}", rows(&dir, "staff", "ideas"));
    let _ = std::fs::remove_dir_all(dir);
}

/// The inode of system `sys`'s own database: the same file wherever it is.
fn inode(dir: &Path, sys: &str) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(dir.join(format!("systems/{sys}/app.db"))).unwrap().ino()
}

/// The only 端 of a system whose content is in its own database, taking the whole back end and every collection into
/// a system made for it: the source's own database becomes the target's as it is (the same file), and the source
/// keeps the empty one the target was made with; both take writes after, the harness's and another program's. A
/// record showing a picture of the source's (its address is written anew) has the rows copied as before.
/// Sixteen runs of `x/_fn/add` in system `sys`, one after another (nothing held, nothing timed): each a batch of its
/// own, which commits there and here at once on record numbers set aside in its own database (`own_reserved`), all
/// but one that sets them aside first.
async fn runs_in_batches(app: &Shared, sys: &str, tag: &str) {
    let s = app.system(sys).unwrap();
    s.fn_writes.lock().unwrap().insert("/x/_fn/add".to_string());
    s.fn_quick.lock().unwrap().insert("/x/_fn/add".to_string());
    let (at_once, in_turn) = s.moved_commits();
    for i in 0..16 {
        let (status, _, body) = get(app, &format!("/x/_fn/add?t={tag}{i}"), None).await;
        assert_eq!(status, 200, "{body}");
    }
    let (now_at_once, now_in_turn) = s.moved_commits();
    assert_eq!(now_at_once + now_in_turn, at_once + in_turn + 16, "{sys}");
    assert!(now_at_once >= at_once + 15, "{sys}: {:?}", s.moved_commits());
}

#[tokio::test]
async fn everything_of_a_systems_own_database_goes_as_its_file_into_a_system_made_for_it() {
    for (made, picture) in [(Made::New, false), (Made::Command, false), (Made::New, true)] {
        let dir = dir();
        let app = open(&dir);
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        shop(&app, Some(made));
        if picture {
            let up = ok(&app, &builder(), "upload_media", json!({"system": "shop", "filename": "a.png", "data_base64": PNG}))["path"].as_str().unwrap().to_string();
            assert!(up.contains("~shop"), "{up}");
            ok(&app, &builder(), "create_record", json!({"system": "shop", "collection": "items", "data": {"title": "钹", "cover": up}, "note": "x"}));
            ok(&app, &builder(), "publish", json!({"system": "shop", "note": "x"}));
        }
        // Function runs in batches first: data.db keeps the numbers they set aside there, and that account goes with
        // the file; runs after, in the system it went to, take numbers past it.
        app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
        ok(&app, &builder(), "write_site_file", json!({"system": "shop", "path": "x/_fn/add.js", "content": "export default function (req) { return db.create('items', { title: req.query.t }) }", "note": "x"}));
        ok(&app, &builder(), "publish", json!({"system": "shop", "note": "x"}));
        runs_in_batches(&app, "shop", "前").await;
        let reserved = |sys: &str| count(&app.system(sys).unwrap().read(), "SELECT count(*) FROM site_settings WHERE key = 'own_reserved'");
        assert_eq!(reserved("shop"), 1, "{made:?} {picture}");
        let (theirs, file) = (back_end(&dir, "shop"), inode(&dir, "shop"));
        let out = ok(&app, &builder(), "move_end", json!({"name": "x", "to": "lab", "new_title": "实验", "confirm": "x", "note": "x"}));
        assert_eq!(out["app_data"], true, "{out}");
        assert_eq!(inode(&dir, "lab") == file, !picture, "{made:?} {picture}");
        assert_eq!(back_end(&dir, "lab"), theirs);
        assert_eq!(rows(&dir, "lab", "items"), live(&app, "lab", "items"));
        assert!(rows(&dir, "lab", "items").iter().all(|r| !r.contains("~shop")), "{:?}", rows(&dir, "lab", "items"));
        assert!(marks(&app).is_empty());
        runs_in_batches(&app, "lab", "后").await;
        both_write(&app, &dir, "lab", "items");
        assert_eq!(rows(&dir, "lab", "items"), live(&app, "lab", "items"), "{made:?} {picture}");
        assert_eq!(titles(&app, "lab", "items").iter().filter(|t| t.starts_with('前') || t.starts_with('后')).count(), 32);
        // The source keeps its content in its own database, now empty: a collection made there goes into it.
        let shop = app.system("shop").unwrap();
        assert!(moved::is_moved(&shop.read()).unwrap());
        assert_eq!(count(&app_db(&dir, "shop"), "SELECT count(*) FROM sqlite_master WHERE name IN ('items', 'stock')"), 0);
        collection(&app, "shop", "notes");
        ok(&app, &builder(), "publish", json!({"system": "shop", "note": "x"}));
        both_write(&app, &dir, "shop", "notes");
        assert_eq!(rows(&dir, "shop", "notes"), live(&app, "shop", "notes"));
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// An 端 of a system whose own database is on a server does not move out of it this round, nor into it with a back
/// end of its own: refused, naming the variable that holds the address and not the address, nothing of it on either
/// side. One without a back end of its own goes in, its content in that system's `data.db`.
#[tokio::test]
async fn a_system_whose_database_is_on_a_server_lets_no_end_out_and_no_back_end_in() {
    // Nothing listens there: the refusal must not need it.
    std::env::set_var("HC_SYSTEM_DB_REMOTE", "postgres://far-user:far-secret@127.0.0.1:1/far-db");
    let dir = dir();
    let app = open(&dir);
    two_ends(&app);
    shop(&app, None);
    ok(&app, &builder(), "create_system", json!({"name": "remote", "title": "远处", "note": "x"}));
    app.system("remote").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
    ok(&app, &builder(), "set_end", json!({"system": "remote", "name": "far", "title": "远处", "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"system": "remote", "path": "far/index.html", "content": "<h1>远处</h1>", "note": "x"}));
    ok(&app, &builder(), "publish", json!({"system": "remote", "note": "x"}));
    let before = state(&app, &dir);
    for args in [
        json!({"name": "far", "to": "site", "confirm": "far", "note": "x"}),
        json!({"name": "far", "to": "lab", "new_title": "实验", "confirm": "far", "note": "x"}),
        json!({"name": "x", "to": "remote", "confirm": "x", "note": "x"}),
    ] {
        let said = err(&app, &builder(), "move_end", args.clone());
        assert!(said.contains("HC_SYSTEM_DB_REMOTE") && said.contains("不能跟着搬到别的系统") && !said.contains("far-secret"), "{args}: {said}");
        assert_eq!(state(&app, &dir), before, "{args}");
    }
    assert!(marks(&app).is_empty());
    ok(&app, &builder(), "move_end", json!({"name": "b", "to": "remote", "confirm": "b", "note": "x"}));
    assert_eq!(titles(&app, "remote", "tasks"), ["乙的任务"]);
    assert!(!moved::is_moved(&app.system("remote").unwrap().read()).unwrap());
    let _ = std::fs::remove_dir_all(dir);
}

/// An 端 with a back end of its own, its system's content in its own database, does not go into a system made for it
/// whose own database is on a server: refused before anything there is asked, naming the variable that holds the
/// address and not the address; the system made for it is gone, nothing changed.
#[tokio::test]
async fn a_back_end_is_refused_a_system_made_for_it_whose_database_is_on_a_server() {
    // Nothing listens there: the refusal must not need it.
    std::env::set_var("HC_SYSTEM_DB_YONDER", "postgres://yonder-user:yonder-secret@127.0.0.1:1/yonder-db");
    let dir = dir();
    let app = open(&dir);
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    shop(&app, Some(Made::New));
    let before = state(&app, &dir);
    let said = err(&app, &builder(), "move_end", json!({"name": "x", "to": "yonder", "new_title": "远处", "confirm": "x", "note": "x"}));
    assert!(said.contains("HC_SYSTEM_DB_YONDER") && said.contains("不能跟着搬到别的系统") && !said.contains("yonder-secret"), "{said}");
    assert!(app.system("yonder").is_none());
    assert_eq!(state(&app, &dir), before);
    assert!(marks(&app).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// What a move holds at once does not grow with what it moves: its site files' history (40 versions of 2 MB), the
/// rows held back (40 of 1 MB, and one over a live record's) and an upload of 64 MB are never all in memory, the
/// moving thread at most `MOST` bytes past what it held before.
#[tokio::test]
async fn a_move_holds_a_piece_of_what_it_moves_at_once_never_all_of_it() {
    const MOST: isize = 32 << 20;
    let dir = dir();
    let app = open(&dir);
    let up = two_ends(&app);
    let site = moved_in(&app, "site", Made::New);
    {
        let c = site.conn();
        let release: i64 = c.query_row("INSERT INTO releases(actor, note) VALUES ('x', 'x') RETURNING id", [], |r| r.get(0)).unwrap();
        c.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 40) \
             INSERT INTO versions(release_id, target, doc, prev, actor, note) SELECT ?1, 'file:b/index.html', printf('%.1000000c', 'd'), printf('%.1000000c', 'p'), 'x', 'x' FROM n",
            [release],
        )
        .unwrap();
    }
    let task = count(&site.read(), "SELECT id FROM records WHERE collection = 'tasks'");
    app_db(&dir, "site")
        .execute_batch(&format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 40) INSERT INTO tasks(id, title) SELECT {} + i, printf('%.1000000c', 'h') FROM n; \
             UPDATE tasks SET title = NULL WHERE id = {task};",
            moved::TOP_ID
        ))
        .unwrap();
    moved::catch_up(&site).unwrap();
    assert_eq!(count(&site.read(), "SELECT count(*) FROM own_held WHERE tbl = 'tasks'"), 41);
    let name = up.strip_prefix(site.upload_url().as_str()).unwrap().to_string();
    std::fs::File::create(site.uploads().join(&name)).unwrap().set_len(64 << 20).unwrap();

    let (out, most) = counting(|| ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x"})));
    assert_eq!(out["records"], 1, "{out}");
    let staff = app.system("staff").unwrap();
    // Everything went: the history, the rows held back (the one over the record's in its place), the picture.
    assert_eq!(count(&staff.read(), "SELECT count(*) FROM versions WHERE target = 'file:b/index.html' AND length(doc) = 1000000"), 40);
    assert_eq!(count(&staff.read(), "SELECT count(*) FROM own_held WHERE tbl = 'tasks'"), 41);
    assert_eq!(count(&app_db(&dir, "staff"), "SELECT count(*) FROM tasks WHERE length(title) = 1000000"), 40);
    assert_eq!(count(&app_db(&dir, "staff"), &format!("SELECT count(*) FROM tasks WHERE id = {task} AND title IS NULL")), 1);
    assert_eq!(titles(&app, "staff", "tasks"), ["乙的任务"]);
    let there = std::fs::metadata(staff.uploads().join(&name)).unwrap();
    assert_eq!(there.len(), 64 << 20);
    eprintln!("the move held {} KB at once", most >> 10);
    assert!(most < MOST, "the move held {} MB at once", most >> 20);
    let _ = std::fs::remove_dir_all(dir);
}

/// What a move looks through does not grow what it holds either: its many site files (each looked at for the
/// collections it uses and for the bytes it is stored by), the releases of their history (each version in one of
/// its own) and the bytes its binary files and a hand edit of one are stored by are read and put a piece at a time,
/// the moving thread at most `MOST` bytes past what it held before.
#[tokio::test]
async fn a_move_of_many_files_in_many_releases_holds_a_piece_of_them_at_once() {
    const N: i64 = 100_000;
    const MOST: isize = 4 << 20;
    let dir = dir();
    let app = open(&dir);
    two_ends(&app);
    let site = moved_in(&app, "site", Made::New);
    // A long name each, a short text each, and a version of each in a release of its own.
    let path = "printf('b/%0100d.txt', i)";
    site.conn()
        .execute_batch(&format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {N}) \
             INSERT INTO site_files(path, published) SELECT {path}, '\"x\"' FROM n; \
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {N}) \
             INSERT INTO releases(id, actor, note) SELECT 1000000 + i, 'x', 'r' || i FROM n; \
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {N}) \
             INSERT INTO versions(release_id, target, doc, actor, note) SELECT 1000000 + i, 'file:' || {path}, '\"x\"', 'x', 'x' FROM n;"
        ))
        .unwrap();
    // Binary files stored by bytes beside the database, with their history: those go too.
    let mut some = vec![];
    for i in 1..=3 {
        let bytes = format!("f{i}");
        let h = cms_harness::site::BlobHash::of(bytes.as_bytes());
        let at = cms_harness::site::blob_path(&site.site_files(), &h);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, &bytes).unwrap();
        let named = json!({"blob": h.as_str(), "size": 2}).to_string();
        let path = format!("b/f{i}.png");
        site.conn().execute("INSERT INTO site_files(path, published) VALUES (?1, ?2)", [&path, &named]).unwrap();
        site.conn().execute("INSERT INTO versions(release_id, target, doc, actor, note) VALUES (1000001, ?1, ?2, 'x', 'x')", [format!("file:{path}"), named]).unwrap();
        some.push(h);
    }
    // And bytes only a hand edit's draft of a file names (its live copy a binary's base64).
    let h = cms_harness::site::BlobHash::of(b"f4");
    let at = cms_harness::site::blob_path(&site.site_files(), &h);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, b"f4").unwrap();
    site.conn().execute("INSERT INTO site_files(path, published) VALUES ('b/f4.png', '\"ZjQ=\"')", []).unwrap();
    let states = json!([{"target": "file:b/f4.png", "draft": json!({"blob": h.as_str(), "size": 2}).to_string()}]).to_string();
    site.conn().execute("INSERT INTO hand_edits(actor, what, states) VALUES ('x', 'x', ?1)", [states]).unwrap();
    some.push(h);

    let (_, most) = counting(|| ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x"})));
    let staff = app.system("staff").unwrap();
    assert_eq!(count(&staff.read(), "SELECT count(*) FROM site_files WHERE path LIKE 'b/0%'"), N);
    // Each version in a release of its own there, made as it was.
    assert_eq!(
        count(&staff.read(), "SELECT count(DISTINCT v.release_id) FROM versions v JOIN releases r ON r.id = v.release_id WHERE v.target LIKE 'file:b/0%' AND r.note = 'r' || CAST(substr(v.target, 8, 100) AS INTEGER)"),
        N
    );
    for h in &some {
        assert_eq!(std::fs::metadata(cms_harness::site::blob_path(&staff.site_files(), h)).unwrap().len(), 2);
    }
    eprintln!("the move held {} KB at once", most >> 10);
    assert!(most < MOST, "the move held {} MB at once", most >> 20);
    let _ = std::fs::remove_dir_all(dir);
}

/// The uploads a move copies are listed one by one in a file beside the target's own, each before it is copied: the
/// move's mark in the ledger names that file, and stays small whatever the number of uploads. A move stopped after
/// the target's commit is undone at the next start, every copy taken out again, and the list.
#[tokio::test]
async fn a_moves_mark_stays_small_whatever_it_copies_and_a_stop_takes_every_copy_out() {
    let dir = dir();
    both_moved(&dir, Made::New);
    {
        let app = open(&dir);
        let site = app.system("site").unwrap();
        let names: Vec<String> = (0..300).map(|i| format!("many{i:03}.png")).collect();
        for n in &names {
            std::fs::write(site.uploads().join(n), b"x").unwrap();
        }
        let title = names.iter().map(|n| format!("{}{n}", site.upload_url())).collect::<Vec<_>>().join(" ");
        ok(&app, &builder(), "create_record", json!({"collection": "tasks", "data": {"title": title}, "note": "x"}));
        publish_all(&app);
    }
    let before = state(&open(&dir), &dir);
    stopped_at(&dir, "end_target");
    let app = open(&dir);
    let staff = app.system("staff").unwrap();
    assert!(files_under(&staff.uploads()).len() > 300, "the copies are there");
    let mark: String = app.ledger().read().query_row("SELECT value FROM site_settings WHERE key = 'end_move:b'", [], |r| r.get(0)).unwrap();
    assert!(mark.len() < 4096, "the mark has {} bytes", mark.len());
    eprintln!("the mark has {} bytes", mark.len());
    systems::starting(&app);
    assert_eq!(state(&app, &dir), before, "both as they were, no copy left");
    assert!(marks(&app).is_empty());
    let lists: Vec<_> = std::fs::read_dir(&staff.dir).unwrap().filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().ends_with(".uploads")).collect();
    assert!(lists.is_empty(), "{lists:?}");
    let _ = std::fs::remove_dir_all(dir);
}
