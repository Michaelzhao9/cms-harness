//! A system made new keeps its content in its own database from its first moment (`owncoll::moved::start`), when that
//! database is SQLite: a new data folder's `site`, a system made in the back office or by a tool, one an 端 is moved
//! into. A system whose own database is a server's keeps it in data.db, as every system an older version made does.
mod common;

use cms_harness::db::Connection;
use cms_harness::owncoll::moved;
use cms_harness::{store, systems, App, Shared};
use common::*;
use serde_json::json;
use std::path::{Path, PathBuf};

fn dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("owncoll-new-{:016x}", rand::random::<u64>()));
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

/// System `name`'s own database, opened as another program would.
fn app_db(dir: &Path, name: &str) -> Connection {
    Connection::open(dir.join("systems").join(name).join("app.db")).unwrap()
}

fn strings(c: &Connection, sql: &str) -> Vec<String> {
    c.prepare(sql).unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

fn tables(c: &Connection) -> Vec<String> {
    strings(c, "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
}

/// The live titles of `collection` in system `sys`'s data.db, by id.
fn live(app: &Shared, sys: &str, collection: &str) -> Vec<String> {
    strings(&app.system(sys).unwrap().read(), &format!("SELECT json_extract(published, '$.title') FROM records WHERE collection = '{collection}' AND published IS NOT NULL ORDER BY id"))
}

/// The environment's first admin, who alone makes systems: `builder()`.
fn first_admin(app: &Shared) {
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
}

fn is_moved(app: &Shared, sys: &str) -> bool {
    moved::is_moved(&app.system(sys).unwrap().read()).unwrap()
}

/// Collection `notes` of `system`, a draft: no table there for it yet.
fn notes(app: &Shared, system: &str) {
    ok(app, &builder(), "create_collection", json!({"system": system, "name": "notes", "title": "留言", "read": "public", "note": "x",
        "fields": [{"name": "title", "title": "标题", "type": "text", "required": true}]}));
}

fn note(app: &Shared, system: &str, title: &str) {
    ok(app, &builder(), "create_record", json!({"system": system, "collection": "notes", "data": {"title": title}, "note": "x"}));
    ok(app, &builder(), "publish", json!({"system": system, "note": "x"}));
}

#[test]
fn a_new_data_folder_starts_its_site_with_its_content_in_its_own_database() {
    let dir = dir();
    let app = open(&dir);
    assert!(is_moved(&app, "site"), "a new data folder's site keeps its content in its own database");
    let there = tables(&app_db(&dir, "site"));
    for t in ["_collections", "_hc_changes", "_hc_batch"] {
        assert!(there.contains(&t.to_string()), "{t} is there from the start: {there:?}");
    }
    notes(&app, "site");
    assert!(!tables(&app_db(&dir, "site")).contains(&"notes".to_string()), "a collection not published has no table there");
    note(&app, "site", "第一条");
    assert_eq!(strings(&app_db(&dir, "site"), "SELECT title FROM notes"), ["第一条"], "the first collection published makes its table there");
    assert_eq!(live(&app, "site", "notes"), ["第一条"]);
    // Opened again, as at the next start: the same, nothing made twice.
    drop(app);
    let app = open(&dir);
    systems::starting(&app);
    assert!(is_moved(&app, "site"));
    note(&app, "site", "第二条");
    assert_eq!(strings(&app_db(&dir, "site"), "SELECT title FROM notes ORDER BY id"), ["第一条", "第二条"]);
    let _ = std::fs::remove_dir_all(dir);
}

/// A stop after the site's content went into its own database and before the ledger was written leaves a folder that
/// is new again: the next start finds the site moved and goes on.
#[test]
fn a_new_data_folder_stopped_before_its_ledger_is_started_again_and_its_site_moved_once() {
    let dir = dir();
    drop(open(&dir));
    for f in ["ledger.db", "ledger.db-wal", "ledger.db-shm"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let app = open(&dir);
    assert!(is_moved(&app, "site"));
    notes(&app, "site");
    note(&app, "site", "一");
    assert_eq!(strings(&app_db(&dir, "site"), "SELECT title FROM notes"), ["一"]);
    let _ = std::fs::remove_dir_all(dir);
}

/// A folder without its ledger whose site holds a collection already (its ledger lost, or only `systems/` copied
/// over) is not a new site: it is not converted, its content stays in data.db as it was. One whose site holds nothing
/// yet (a stop inside the site's move, before it committed) is started as a new folder's.
#[test]
fn a_folder_without_its_ledger_converts_only_a_site_that_holds_nothing_yet() {
    let dir = dir();
    let app = open(&dir);
    as_before(&app, "site");
    notes(&app, "site");
    note(&app, "site", "旧的");
    drop(app);
    for f in ["ledger.db", "ledger.db-wal", "ledger.db-shm"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let app = open(&dir);
    assert!(!is_moved(&app, "site"), "a site that holds content already is not converted");
    assert_eq!(live(&app, "site", "notes"), ["旧的"]);
    note(&app, "site", "又一条");
    assert_eq!(live(&app, "site", "notes"), ["旧的", "又一条"]);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);

    let dir = self::dir();
    std::fs::create_dir_all(dir.join("systems/site")).unwrap();
    drop(store::open(store::system_file(&dir, "site").to_str().unwrap()).unwrap());
    let app = open(&dir);
    assert!(is_moved(&app, "site"), "a site that holds nothing yet is started");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_system_made_in_the_back_office_starts_with_its_content_in_its_own_database() {
    let dir = dir();
    let app = open(&dir);
    first_admin(&app);
    ok(&app, &builder(), "create_system", json!({"name": "shop", "title": "店", "note": "x"}));
    assert!(is_moved(&app, "shop"), "a system made new keeps its content in its own database");
    notes(&app, "shop");
    assert!(!tables(&app_db(&dir, "shop")).contains(&"notes".to_string()));
    note(&app, "shop", "货");
    assert_eq!(strings(&app_db(&dir, "shop"), "SELECT title FROM notes"), ["货"]);
    assert_eq!(live(&app, "shop", "notes"), ["货"]);
    // A record another program writes there goes live here, as on any moved system.
    app_db(&dir, "shop").execute("INSERT INTO notes(title) VALUES ('别的程序的')", []).unwrap();
    systems::starting(&app);
    assert_eq!(live(&app, "shop", "notes"), ["货", "别的程序的"]);
    let _ = std::fs::remove_dir_all(dir);
}

/// An 端 moved out of a system whose content is in data.db (one an older version made, here made new and moved back)
/// into a system made for it: that system keeps its content in its own database, the 端's collection a table there.
#[tokio::test]
async fn an_end_moved_into_a_new_system_starts_it_with_its_content_in_its_own_database() {
    let dir = dir();
    let app = open(&dir);
    as_before(&app, "site");
    assert!(!is_moved(&app, "site"));
    first_admin(&app);
    ok(&app, &builder(), "set_end", json!({"name": "b", "title": "b 端", "note": "x"}));
    notes(&app, "site");
    ok(&app, &builder(), "write_site_file", json!({"path": "b/index.html", "content": "<h1>乙</h1>{% for n in collection('notes') %}<p>{{ n.title }}</p>{% endfor %}", "note": "x"}));
    note(&app, "site", "乙的");
    ok(&app, &builder(), "move_end", json!({"name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x"}));
    assert!(is_moved(&app, "staff"), "the system made for the 端 keeps its content in its own database");
    assert!(!is_moved(&app, "site"));
    assert_eq!(strings(&app_db(&dir, "staff"), "SELECT title FROM notes"), ["乙的"]);
    assert_eq!(live(&app, "staff", "notes"), ["乙的"]);
    assert!(live(&app, "site", "notes").is_empty());
    assert!(get_text(&app, "/b/").await.contains("乙的"));
    note(&app, "staff", "后来的");
    assert_eq!(strings(&app_db(&dir, "staff"), "SELECT title FROM notes ORDER BY id"), ["乙的", "后来的"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_system_made_new_moves_back_and_in_again_by_the_command() {
    let dir = dir();
    let app = open(&dir);
    notes(&app, "site");
    note(&app, "site", "一");
    let site = app.site();
    moved::move_out(&site).unwrap();
    assert!(!is_moved(&app, "site"));
    assert!(!tables(&app_db(&dir, "site")).contains(&"notes".to_string()));
    note(&app, "site", "二");
    moved::move_in(&site).unwrap();
    assert!(is_moved(&app, "site"));
    assert_eq!(strings(&app_db(&dir, "site"), "SELECT title FROM notes ORDER BY id"), ["一", "二"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore]
fn child_on_a_server_database() {
    let Ok(dir) = std::env::var("HC_TEST_OWNCOLL_DIR") else { return };
    let dir = PathBuf::from(dir);
    let app = open(&dir);
    assert!(!is_moved(&app, "site"), "a site whose own database is a server's that does not answer keeps its content in data.db");
    first_admin(&app);
    ok(&app, &builder(), "create_system", json!({"name": "shop", "title": "店", "note": "x"}));
    assert!(!is_moved(&app, "shop"), "so does a system made new whose own database is a server's that does not answer");
    for sys in ["site", "shop"] {
        notes(&app, sys);
        note(&app, sys, "一");
        assert_eq!(live(&app, sys, "notes"), ["一"]);
        assert!(!dir.join("systems").join(sys).join("app.db").exists(), "nothing of {sys}'s is made in an app.db");
    }
    println!("checked on a server database");
}

/// A system whose own database is on a server (its address in the environment) that does not answer at its making
/// keeps its content in data.db, made new or not (`moved::start`; one that answers has it moved there,
/// tests/owncoll_servers.rs): in a process of its own, the address set for it alone.
#[test]
fn a_system_whose_own_database_is_on_a_server_starts_with_its_content_in_data_db() {
    let dir = dir();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_on_a_server_database", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_OWNCOLL_DIR", &dir)
        .env("HC_SYSTEM_DB_SITE", "postgres://nobody@127.0.0.1:1/none")
        .env("HC_SYSTEM_DB_SHOP", "mysql://nobody@127.0.0.1:1/none")
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && said.contains("checked on a server database"), "{said}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Every file under `from` to the same place under `to`; none may be a write-ahead log, which a copy would not keep
/// with its database.
fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().to_string();
        assert!(!name.ends_with("-wal") && !name.ends_with("-shm"), "{} has a write-ahead log left", from.display());
        match e.file_type().unwrap().is_dir() {
            true => copy_folder(&e.path(), &to.join(&name)),
            false => drop(std::fs::copy(e.path(), to.join(&name)).unwrap()),
        }
    }
}

/// A data folder a released 0.6.2 made and nothing else touched (`cms-harness admin owner@test builder` on an empty
/// folder): its `site` keeps its content in data.db.
fn made_by_0_6_2() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/made-0.6.2")
}

/// A folder an older version made is not converted: its site keeps its content in data.db, as before; a system made in
/// it now starts in its own database.
#[test]
fn a_data_folder_the_released_0_6_2_made_keeps_its_sites_content_in_data_db_and_a_system_made_now_does_not() {
    let dir = dir();
    copy_folder(&made_by_0_6_2(), &dir);
    let app = open(&dir);
    systems::starting(&app);
    assert!(!is_moved(&app, "site"), "the site of a folder 0.6.2 made is not converted");
    notes(&app, "site");
    note(&app, "site", "旧的");
    assert_eq!(live(&app, "site", "notes"), ["旧的"]);
    assert!(!dir.join("systems/site/app.db").exists() || !tables(&app_db(&dir, "site")).contains(&"notes".to_string()), "nothing of it is in a table there");
    // The folder's first admin, as 0.6.2 made it.
    let owner = cms_harness::auth::Actor { name: "owner@test".into(), ..builder() };
    ok(&app, &owner, "create_system", json!({"name": "shop", "title": "店", "note": "x"}));
    assert!(is_moved(&app, "shop"), "a system made now starts with its content in its own database");
    notes(&app, "shop");
    note(&app, "shop", "新的");
    assert_eq!(strings(&app_db(&dir, "shop"), "SELECT title FROM notes"), ["新的"]);
    let _ = std::fs::remove_dir_all(dir);
}

/// A whole backup of an environment whose site keeps its content in data.db, restored into a data folder made new:
/// what the archive has is what is there, the site's content in data.db as the archive keeps it, and `move-content`
/// then moves it in.
#[test]
fn a_backup_whose_site_keeps_its_content_in_data_db_restored_into_a_new_folder_is_kept_as_it_is() {
    let from = dir();
    let app = open(&from);
    first_admin(&app);
    as_before(&app, "site");
    notes(&app, "site");
    note(&app, "site", "旧的");
    let mut out = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export_live(&app, &mut out).unwrap();
    drop(app);
    let to = dir();
    let app = open(&to);
    assert!(is_moved(&app, "site"));
    cms_harness::backup::restore_live(&app, std::io::Cursor::new(out.into_inner())).unwrap();
    assert!(!is_moved(&app, "site"), "the archive's site keeps its content in data.db");
    assert_eq!(live(&app, "site", "notes"), ["旧的"]);
    note(&app, "site", "恢复后");
    assert_eq!(live(&app, "site", "notes"), ["旧的", "恢复后"]);
    moved::move_in(&app.site()).unwrap();
    assert_eq!(strings(&app_db(&to, "site"), "SELECT title FROM notes ORDER BY id"), ["旧的", "恢复后"]);
    let _ = std::fs::remove_dir_all(from);
    let _ = std::fs::remove_dir_all(to);
}

#[test]
#[ignore]
fn child_on_sqlite_addresses() {
    let Ok(dir) = std::env::var("HC_TEST_OWNCOLL_DIR") else { return };
    let dir = PathBuf::from(dir);
    let app = open(&dir);
    first_admin(&app);
    // A file of the owner's with a table of its own: the system's content goes there beside it.
    ok(&app, &builder(), "create_system", json!({"name": "shop", "title": "店", "note": "x"}));
    assert!(is_moved(&app, "shop"));
    notes(&app, "shop");
    note(&app, "shop", "货");
    let file = Connection::open(dir.join("shop-own.db")).unwrap();
    assert_eq!(strings(&file, "SELECT title FROM notes"), ["货"]);
    assert_eq!(strings(&file, "SELECT name FROM stock"), ["鼓"], "the owner's table as it was");
    // A file holding what another harness's content left (its log written to): the system is not made, in words.
    let e = err(&app, &builder(), "create_system", json!({"name": "lab", "title": "实验", "note": "x"}));
    assert!(e.contains("没有建成系统“lab”") && e.contains("上一次搬内容留下的集合表"), "{e}");
    assert!(app.system("lab").is_none() && !dir.join("systems/lab").exists(), "nothing of it is left");
    assert!(!systems::list(&app).unwrap().to_string().contains("\"lab\""));
    println!("checked on sqlite addresses");
}

/// A system whose own database is a SQLite file its address names (`sqlite:` in the environment) starts with its
/// content there; a file that holds another harness's content, changed since, is not taken, and the system is not
/// made.
#[test]
fn a_system_whose_own_database_is_a_file_its_address_names_starts_with_its_content_there_or_is_not_made() {
    let dir = dir();
    let (shop, lab) = (dir.join("shop-own.db"), dir.join("lab-own.db"));
    Connection::open(&shop).unwrap().execute_batch("CREATE TABLE stock(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO stock(name) VALUES ('鼓');").unwrap();
    Connection::open(&lab)
        .unwrap()
        .execute_batch("CREATE TABLE _collections(name TEXT PRIMARY KEY, definition TEXT); CREATE TABLE _hc_changes(n INTEGER PRIMARY KEY AUTOINCREMENT, tbl TEXT, id INTEGER); INSERT INTO _hc_changes(tbl, id) VALUES ('notes', 1);")
        .unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_on_sqlite_addresses", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HC_TEST_OWNCOLL_DIR", &dir)
        .env("HC_SYSTEM_DB_SHOP", format!("sqlite:{}", shop.display()))
        .env("HC_SYSTEM_DB_LAB", format!("sqlite:{}", lab.display()))
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && said.contains("checked on sqlite addresses"), "{said}");
    let _ = std::fs::remove_dir_all(dir);
}
