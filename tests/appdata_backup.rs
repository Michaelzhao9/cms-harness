//! A system's own data (`app.db`) goes wherever the rest of the system goes: into a whole backup and a one-system
//! backup, back out of them on a restore (what it was set aside, never lost), into the backup a delete takes, and
//! with the only 端 of its system on a move; a move that would split it is refused.
mod common;
use cms_harness::{backup, store, App, Shared};
use common::*;
use serde_json::json;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

/// A server on files (a restore needs them), its top account made, with system `shop` beside `site`.
fn server() -> (Shared, PathBuf) {
    let dir = common::scratch::root().join(format!("hc-appbackup-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let app = App::new(file_ledger(&dir), store::open(dir.join("harness.db").to_str().unwrap()).unwrap(), dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "create_system", json!({ "name": "shop", "title": "店", "note": "x" }));
    // Each 端 its own people, as a system an 端 was moved into has them: one of them may move on.
    app.system("shop").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
    (app, dir)
}

/// Runs `sql` on system `name`'s own data, through the connection the system holds.
fn on_app(app: &Shared, name: &str, sql: &str) {
    let sys = app.system(name).unwrap();
    let conn = sys.conn();
    let held = sys.app(&conn).unwrap();
    held.as_ref().unwrap().execute_batch(sql).unwrap();
}

/// The names in system `name`'s table `p`, as the system reads them.
fn names(app: &Shared, name: &str) -> Vec<String> {
    let sys = app.system(name).unwrap();
    let conn = sys.conn();
    let held = sys.app(&conn).unwrap();
    let rows = held.as_ref().unwrap().prepare("SELECT name FROM p ORDER BY id").and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|r| r.flatten().collect()));
    rows.unwrap_or_default()
}

/// The files set aside beside system `name`'s own data.
fn aside(dir: &Path, name: &str) -> Vec<PathBuf> {
    let folder = dir.join("systems").join(name);
    std::fs::read_dir(folder).unwrap().flatten().map(|e| e.path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("app.db.before-restore-")).collect()
}

fn entries(bytes: &[u8]) -> Vec<String> {
    let zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    zip.file_names().map(|n| n.unwrap().to_string()).collect()
}

#[test]
fn a_whole_backup_brings_each_system_s_own_data_back_and_sets_aside_what_it_replaced() {
    let (app, dir) = server();
    on_app(&app, "shop", "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO p(name) VALUES ('鼓');");
    on_app(&app, "site", "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO p(name) VALUES ('站');");
    let mut out = Cursor::new(Vec::new());
    backup::export_live(&app, &mut out).unwrap();
    let bytes = out.into_inner();
    let listed = entries(&bytes);
    assert!(listed.contains(&"systems/shop/app.db".into()) && listed.contains(&"systems/site/app.db".into()), "{listed:?}");

    on_app(&app, "shop", "INSERT INTO p(name) VALUES ('备份之后');");
    on_app(&app, "site", "DELETE FROM p;");
    backup::restore_live(&app, std::io::Cursor::new(&bytes)).unwrap();
    assert_eq!((names(&app, "shop"), names(&app, "site")), (vec!["鼓".to_string()], vec!["站".to_string()]));
    // What it replaced is beside it, whole.
    let set = aside(&dir, "shop");
    assert_eq!(set.len(), 1, "{set:?}");
    let kept: i64 = cms_harness::db::Connection::open(&set[0]).unwrap().query_row("SELECT count(*) FROM p", [], |r| r.get(0)).unwrap();
    assert_eq!(kept, 2);
    // The system goes on writing its own data.
    on_app(&app, "shop", "INSERT INTO p(name) VALUES ('恢复之后');");
    assert_eq!(names(&app, "shop"), ["鼓", "恢复之后"]);
}

#[test]
fn one_system_s_backup_brings_its_own_data_back() {
    let (app, dir) = server();
    on_app(&app, "shop", "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO p(name) VALUES ('鼓');");
    let mut out = Cursor::new(Vec::new());
    backup::export_system(&app, &app.system("shop").unwrap(), &mut out).unwrap();
    let bytes = out.into_inner();
    on_app(&app, "shop", "UPDATE p SET name = '改了';");
    backup::restore_system_live(&app, "shop", std::io::Cursor::new(&bytes)).unwrap();
    assert_eq!(names(&app, "shop"), ["鼓"]);
    assert_eq!(aside(&dir, "shop").len(), 1);
}

#[test]
fn an_older_archive_without_own_data_restores_and_sets_the_current_one_aside() {
    let (app, dir) = server();
    let mut out = Cursor::new(Vec::new());
    backup::export_system(&app, &app.system("shop").unwrap(), &mut out).unwrap();
    // As an older version wrote it: no `app.db` in it.
    let mut zip = zip::ZipArchive::new(Cursor::new(out.into_inner())).unwrap();
    let mut older = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        if name.ends_with("app.db") {
            continue;
        }
        let mut body = vec![];
        f.read_to_end(&mut body).unwrap();
        older.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        older.write_all(&body).unwrap();
    }
    let older = older.finish().unwrap().into_inner();
    assert!(!entries(&older).iter().any(|n| n.ends_with("app.db")));
    on_app(&app, "shop", "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO p(name) VALUES ('之后');");
    backup::restore_system_live(&app, "shop", std::io::Cursor::new(&older)).unwrap();
    assert!(names(&app, "shop").is_empty(), "the data is of the archive's moment: it had none");
    assert_eq!(aside(&dir, "shop").len(), 1, "what was there is kept");
}

#[test]
fn a_deleted_system_comes_back_with_its_own_data() {
    let (app, dir) = server();
    on_app(&app, "shop", "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO p(name) VALUES ('鼓');");
    let out = ok(&app, &builder(), "delete_system", json!({ "name": "shop", "confirm": "shop", "note": "x" }));
    assert!(!dir.join("systems/shop").exists(), "its folder, its own data with it, is gone");
    let saved = dir.join("backups").join(out["backup"].as_str().unwrap());
    let bytes = std::fs::read(&saved).unwrap();
    assert!(entries(&bytes).contains(&"systems/shop/app.db".into()));
    backup::restore_system_live(&app, "shop", std::io::Cursor::new(&bytes)).unwrap();
    assert_eq!(names(&app, "shop"), ["鼓"]);
}

/// A restore while another program holds a system's own data open, idle: refused before anything changes, in so many
/// words, whole or of the one system: that program would go on with the file set aside and its own index of the
/// file's log, beside the one the harness makes for the file put in its place.
#[test]
fn a_restore_while_another_program_holds_a_system_s_own_data_open_changes_nothing() {
    let (app, dir) = server();
    on_app(&app, "shop", "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO p(name) VALUES ('鼓');");
    let mut whole = Cursor::new(Vec::new());
    backup::export_live(&app, &mut whole).unwrap();
    let mut one = Cursor::new(Vec::new());
    backup::export_system(&app, &app.system("shop").unwrap(), &mut one).unwrap();
    on_app(&app, "shop", "INSERT INTO p(name) VALUES ('备份之后');");
    let other = cms_harness::db::Connection::open(dir.join("systems/shop/app.db")).unwrap();
    let seen = |c: &cms_harness::db::Connection| c.query_row("SELECT count(*) FROM p", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(seen(&other), 2);
    let mut wrong = vec![];
    for what in ["whole", "one"] {
        let done = match what {
            "whole" => backup::restore_live(&app, Cursor::new(whole.get_ref())),
            _ => backup::restore_system_live(&app, "shop", Cursor::new(one.get_ref())),
        };
        if !done.as_ref().err().is_some_and(|e| e.contains("另一个程序还开着")) {
            wrong.push(format!("{what}: {done:?}"));
        }
        if names(&app, "shop") != ["鼓", "备份之后"] || !aside(&dir, "shop").is_empty() || seen(&other) != 2 {
            wrong.push(format!("{what}: {:?}, set aside {:?}, the other program sees {}", names(&app, "shop"), aside(&dir, "shop"), seen(&other)));
        }
    }
    let ok: String = other.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
    assert_eq!(ok, "ok");
    drop(other);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // Once it lets go, the restore goes through.
    backup::restore_system_live(&app, "shop", Cursor::new(one.get_ref())).unwrap();
    assert_eq!(names(&app, "shop"), ["鼓"]);
}

/// A whole restore that makes a system the harness does not hold now (deleted since), whose folder has its own data
/// left at its place that another program holds open: refused before anything changes, as for a system held.
#[test]
fn a_whole_restore_is_refused_before_anything_changes_when_another_program_holds_what_is_left_of_a_system_it_makes() {
    let (app, dir) = server();
    ok(&app, &builder(), "create_system", json!({ "name": "lab", "title": "实验", "note": "x" }));
    on_app(&app, "lab", "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO p(name) VALUES ('实验');");
    on_app(&app, "shop", "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO p(name) VALUES ('鼓');");
    let mut whole = Cursor::new(Vec::new());
    backup::export_live(&app, &mut whole).unwrap();
    ok(&app, &builder(), "delete_system", json!({ "name": "lab", "confirm": "lab", "note": "x" }));
    std::fs::create_dir_all(dir.join("systems/lab")).unwrap();
    let other = cms_harness::db::Connection::open(dir.join("systems/lab/app.db")).unwrap();
    other.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE left_here(x); INSERT INTO left_here VALUES (1);").unwrap();
    let done = backup::restore_live(&app, Cursor::new(whole.get_ref()));
    assert!(done.as_ref().err().is_some_and(|e| e.contains("什么都没有改")), "{done:?}");
    assert!(app.system("lab").is_none());
    assert!(!dir.join("systems/lab/data.db").exists());
    assert_eq!(names(&app, "shop"), ["鼓"]);
    drop(other);
}

#[test]
fn the_only_end_of_a_system_takes_its_own_data_and_back_end_along() {
    let (app, dir) = server();
    ok(&app, &builder(), "set_end", json!({ "system": "shop", "name": "b", "title": "乙", "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "system": "shop", "path": "b/index.html", "content": "<h1>乙</h1>", "note": "x" }));
    ok(&app, &builder(), "write_site_file", json!({ "system": "shop", "path": "_server/migrations/001-p.sql", "content": "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT);", "note": "x" }));
    ok(&app, &builder(), "publish", json!({ "system": "shop", "note": "x" }));
    on_app(&app, "shop", "INSERT INTO p(name) VALUES ('鼓');");
    let out = ok(&app, &builder(), "move_end", json!({ "name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x" }));
    assert_eq!(out["app_data"], true, "{out}");
    // A system made new keeps its content in its own database (`owncoll::moved::start`): the back end's tables are
    // copied into the new system's and leave `shop`'s, which stays as a system's own database with no data.
    let left = cms_harness::db::Connection::open(dir.join("systems/shop/app.db")).unwrap().tables().unwrap();
    assert!(!left.contains(&"p".to_string()), "{left:?}");
    assert_eq!(names(&app, "staff"), ["鼓"]);
    let files = ok(&app, &reader(), "list_site_files", json!({ "system": "staff" }))["items"].to_string();
    assert!(files.contains("_server/migrations/001-p.sql") && files.contains("b/index.html"), "{files}");
}

#[test]
fn a_move_that_would_split_a_system_s_own_data_is_refused() {
    let (app, _) = server();
    for end in ["a", "b"] {
        ok(&app, &builder(), "set_end", json!({ "system": "shop", "name": end, "title": end, "note": "x" }));
    }
    on_app(&app, "shop", "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO p(name) VALUES ('鼓');");
    let e = err(&app, &builder(), "move_end", json!({ "name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x" }));
    assert!(e.contains("app.db") && e.contains("唯一"), "{e}");
    assert!(app.system("staff").is_none());
    assert_eq!(names(&app, "shop"), ["鼓"], "nothing moved");
    // `site`'s site at `/` is a front end too: its one 端 does not take the data either.
    ok(&app, &builder(), "set_end", json!({ "name": "c", "title": "丙", "note": "x" }));
    on_app(&app, "site", "CREATE TABLE q(id INTEGER PRIMARY KEY);");
    let e = err(&app, &builder(), "move_end", json!({ "name": "c", "to": "other", "new_title": "别的", "confirm": "c", "note": "x" }));
    assert!(e.contains("app.db"), "{e}");
}

#[test]
fn migrations_are_applied_all_or_none_after_the_data_is_copied_aside() {
    let (app, dir) = server();
    let b = builder();
    let migration = |name: &str, sql: &str| {
        ok(&app, &b, "write_site_file", json!({ "system": "shop", "path": format!("_server/migrations/{name}"), "content": sql, "note": "x" }));
    };
    let raw = || cms_harness::db::Connection::open(dir.join("systems/shop/app.db")).unwrap();
    let kept = || -> Vec<String> { raw().prepare("SELECT name FROM p").unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().flatten().collect() };
    let saved = || -> Vec<PathBuf> {
        let all = std::fs::read_dir(dir.join("backups")).map(|d| d.flatten().map(|e| e.path()).collect::<Vec<_>>()).unwrap_or_default();
        all.into_iter().filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("before-migration-shop-app-")).collect()
    };
    // The copy is written just after the release goes live.
    let made = || {
        let started = std::time::Instant::now();
        while saved().iter().any(|p| !p.to_string_lossy().ends_with(".db")) || saved().is_empty() {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "no copy: {:?}", saved());
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        saved()
    };
    migration("001-p.sql", "CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT);");
    ok(&app, &b, "publish", json!({ "system": "shop", "note": "x" }));
    on_app(&app, "shop", "INSERT INTO p(name) VALUES ('鼓');");
    // 002 would empty the table; 003 fails: the release is stopped, and neither is kept.
    migration("002-drop.sql", "DROP TABLE p; CREATE TABLE p(id INTEGER PRIMARY KEY, name TEXT, price REAL);");
    migration("003-bad.sql", "ALTER TABLE nothing ADD COLUMN x;");
    let e = err(&app, &b, "publish", json!({ "system": "shop", "note": "x" }));
    assert!(e.contains("003-bad.sql") && e.contains("什么都没有上线"), "{e}");
    assert_eq!(kept(), vec!["鼓".to_string()], "002 was undone with 003");
    assert_eq!(saved().len(), 0, "nothing changed, nothing copied aside");
    // Without the one that fails, the other goes live: the data as it was is copied aside first.
    ok(&app, &b, "discard_draft", json!({ "system": "shop", "target": "file:_server/migrations/003-bad.sql" }));
    let done = ok(&app, &b, "publish", json!({ "system": "shop", "note": "x" }));
    assert_eq!(done["migrations"][0]["lost"], json!(["表 p 少了 1 行"]), "{done}");
    assert_eq!(kept(), Vec::<String>::new());
    let copies = made();
    assert_eq!(copies.len(), 1, "copied aside before its tables changed: {copies:?}");
    let before: String = cms_harness::db::Connection::open(&copies[0]).unwrap().query_row("SELECT name FROM p", [], |r| r.get(0)).unwrap();
    assert_eq!(before, "鼓", "the copy is of the data before the migration");
    // A migration may not end the transaction it runs in.
    migration("003-half.sql", "ALTER TABLE p ADD COLUMN half TEXT; COMMIT;");
    assert!(err(&app, &b, "publish", json!({ "system": "shop", "note": "x" })).contains("COMMIT"));
    assert!(!raw().has_column("p", "half").unwrap());
}

/// A system whose content is in data.db, as an older version made it, whose back end's only table is named
/// `_collections`: that table is its own data, copied aside before its next migration as any other. (In a system whose
/// content is in its own database, `_collections` is the harness's.)
#[test]
fn a_back_end_table_named_collections_on_a_system_not_moved_is_copied_aside_before_a_migration() {
    let (app, dir) = server();
    as_before(&app, "shop");
    let b = builder();
    let migration = |name: &str, sql: &str| {
        ok(&app, &b, "write_site_file", json!({ "system": "shop", "path": format!("_server/migrations/{name}"), "content": sql, "note": "x" }));
        ok(&app, &b, "publish", json!({ "system": "shop", "note": "x" }));
    };
    let saved = || -> Vec<PathBuf> {
        let all = std::fs::read_dir(dir.join("backups")).map(|d| d.flatten().map(|e| e.path()).collect::<Vec<_>>()).unwrap_or_default();
        all.into_iter().filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("before-migration-shop-app-") && p.to_string_lossy().ends_with(".db")).collect()
    };
    migration("001-own.sql", "CREATE TABLE _collections(name TEXT PRIMARY KEY, n INTEGER); INSERT INTO _collections VALUES ('鼓', 1);");
    assert!(saved().is_empty(), "nothing to copy before the first");
    migration("002-more.sql", "ALTER TABLE _collections ADD COLUMN m INTEGER;");
    let started = std::time::Instant::now();
    while saved().is_empty() {
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "its own table `_collections` was not copied aside before 002");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let kept: String = cms_harness::db::Connection::open(&saved()[0]).unwrap().query_row("SELECT name FROM _collections", [], |r| r.get(0)).unwrap();
    assert_eq!(kept, "鼓");
}

#[test]
fn delete_and_move_refuse_in_words_when_their_backup_cannot_be_taken() {
    let (app, dir) = server();
    ok(&app, &builder(), "set_end", json!({ "name": "b", "title": "乙", "note": "x" }));
    // Where backups go is taken by a file: none can be written there.
    std::fs::write(dir.join("backups"), b"not a folder").unwrap();
    let e = err(&app, &builder(), "delete_system", json!({ "name": "shop", "confirm": "shop", "note": "x" }));
    assert!(e.contains("没有删") && e.contains("备份"), "{e}");
    assert!(app.system("shop").is_some() && dir.join("systems/shop").exists(), "nothing of it went");
    let e = err(&app, &builder(), "move_end", json!({ "name": "b", "to": "staff", "new_title": "员工", "confirm": "b", "note": "x" }));
    assert!(e.contains("没有挪") && e.contains("备份"), "{e}");
    assert!(app.system("staff").is_none() && !dir.join("systems/staff").exists(), "nothing was made for it");
    let ends: Vec<String> = ok(&app, &reader(), "list_ends", json!({})).as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
    assert!(ends.contains(&"b".to_string()), "{ends:?}");
}
