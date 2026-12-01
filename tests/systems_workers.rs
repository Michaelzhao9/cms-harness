//! What runs by itself, and what is saved and moved, for every system: timers, routines' and hooks' rounds run in
//! each; a backup holds the ledger and every system and restores the whole; one system is backed up and restored
//! alone; one system is converted between SQLite and Postgres while the others stay; an export is one system's.
mod common;

use cms_harness::{backup, store, App, Shared};
use common::*;
use serde_json::json;
use std::io::Cursor;

/// 2027-01-15 08:00:00 UTC, on the hour.
const T0: i64 = 1_800_000_000;
const MIN: i64 = 60;

/// An environment with a data folder, as a real server has (a database in memory cannot be restored into), its
/// top account `builder@test`, and system `b` beside `site`, each with a live `notes` collection holding one note.
fn two() -> (Shared, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("hc-systems-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("uploads")).unwrap();
    let postgres = std::env::var("HC_TEST_DATABASE_URL").ok();
    let conn = if postgres.is_some() { common::store() } else { store::open(dir.join("site.db").to_str().unwrap()).unwrap() };
    let app = App::new(common::file_ledger(&dir), conn, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
    if let Some(url) = postgres {
        let _ = app.postgres.set(url);
    }
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "create_system", json!({"name": "b", "title": "乙", "note": "x"}));
    for sys in ["site", "b"] {
        ok(&app, &builder(), "create_collection", json!({"system": sys, "name": "notes", "title": "笔记", "read": "public", "note": "x",
            "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
        ok(&app, &builder(), "create_record", json!({"system": sys, "collection": "notes", "data": {"title": format!("{sys} 原来的")}, "note": "x"}));
        ok(&app, &builder(), "publish", json!({"system": sys, "note": "x"}));
    }
    std::fs::write(dir.join("uploads").join("aa11.png"), b"site png").unwrap();
    std::fs::create_dir_all(dir.join("systems/b/uploads")).unwrap();
    std::fs::write(dir.join("systems/b/uploads").join("bb22.png"), b"b png").unwrap();
    (app, dir)
}

fn notes(app: &Shared, sys: &str) -> Vec<String> {
    let v = ok(app, &reader(), "query_records", json!({"system": sys, "collection": "notes", "sort": "id", "limit": 100}));
    v["items"].as_array().unwrap().iter().map(|r| r["data"]["title"].as_str().unwrap_or_default().to_string()).collect()
}

fn write(app: &Shared, sys: &str, title: &str) {
    ok(app, &builder(), "create_record", json!({"system": sys, "collection": "notes", "data": {"title": title}, "note": "x"}));
}

fn whole(app: &Shared) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    backup::export_live(app, &mut out).unwrap();
    out.into_inner()
}

#[test]
fn a_timer_of_b_runs_on_b() {
    let (app, _) = two();
    let job = "export default function (req) { db.create('notes', { title: '定时写的' }); }";
    ok(&app, &builder(), "set_end", json!({"system": "b", "name": "bend", "title": "乙端", "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"system": "b", "path": "bend/_fn/_jobs/tick.js", "content": job, "note": "x"}));
    ok(&app, &builder(), "set_timer", json!({"system": "b", "name": "tick", "path": "/bend/_fn/_jobs/tick", "every_minutes": 10, "note": "x"}));
    ok(&app, &builder(), "publish", json!({"system": "b", "note": "x"}));
    assert_eq!(cms_harness::timers::run_due(&app, T0), 0, "a new timer counts from now");
    assert_eq!(cms_harness::timers::run_due(&app, T0 + 10 * MIN + 1), 1);
    assert!(notes(&app, "b").contains(&"定时写的".to_string()), "{:?}", notes(&app, "b"));
    assert!(!notes(&app, "site").contains(&"定时写的".to_string()));
    assert_eq!(ok(&app, &reader(), "list_timers", json!({"system": "b"}))[0]["name"], "tick");
}

#[test]
fn a_whole_backup_holds_every_system_and_restores_them_all() {
    let (app, dir) = two();
    let bytes = whole(&app);
    let zip = zip::ZipArchive::new(Cursor::new(bytes.clone())).unwrap();
    let mut names: Vec<String> = zip.file_names().map(|n| n.unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, ["backup.json", "ledger.db", "systems/b/data.db", "systems/b/uploads/bb22.png", "systems/site/data.db", "uploads/aa11.png"]);
    write(&app, "site", "site 后来的");
    write(&app, "b", "b 后来的");
    std::fs::remove_file(dir.join("systems/b/uploads/bb22.png")).unwrap();
    let saved = backup::restore_live(&app, &bytes).unwrap();
    assert_eq!(notes(&app, "site"), ["site 原来的"]);
    assert_eq!(notes(&app, "b"), ["b 原来的"]);
    assert!(dir.join("systems/b/uploads/bb22.png").exists(), "B's uploads come back to B");
    // Both go on working, and the copy kept before is itself a whole backup.
    write(&app, "b", "b 恢复以后");
    assert_eq!(notes(&app, "b").len(), 2);
    backup::restore_live(&app, &std::fs::read(saved).unwrap()).unwrap();
    assert_eq!((notes(&app, "site").len(), notes(&app, "b").len()), (2, 2));
}

#[test]
fn one_system_restored_alone_leaves_the_other_as_it_was() {
    let (app, dir) = two();
    let mut out = Cursor::new(Vec::new());
    backup::export_system(&app, &app.system("b").unwrap(), &mut out).unwrap();
    let alone = out.into_inner();
    let mut names: Vec<String> = zip::ZipArchive::new(Cursor::new(alone.clone())).unwrap().file_names().map(|n| n.unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, ["backup.json", "systems/b/data.db", "systems/b/uploads/bb22.png"]);
    write(&app, "site", "site 后来的");
    write(&app, "b", "b 后来的");
    // A backup of one system is not the whole environment.
    assert!(backup::restore_live(&app, &alone).unwrap_err().contains("一个系统"));
    let saved = backup::restore_system_live(&app, "b", &alone).unwrap();
    assert_eq!(notes(&app, "b"), ["b 原来的"]);
    assert_eq!(notes(&app, "site"), ["site 原来的", "site 后来的"], "the other system is as it was");
    assert!(saved.starts_with(dir.join("backups")));
    // B out of a whole backup, alone too; and a system deleted comes back from the backup taken before.
    let all = whole(&app);
    write(&app, "b", "b 又写的");
    backup::restore_system_live(&app, "b", &all).unwrap();
    assert_eq!(notes(&app, "b"), ["b 原来的"]);
    let gone = ok(&app, &builder(), "delete_system", json!({"name": "b", "confirm": "b", "note": "x"}));
    let kept = std::fs::read(dir.join("backups").join(gone["backup"].as_str().unwrap())).unwrap();
    backup::restore_system_live(&app, "b", &kept).unwrap();
    assert_eq!(notes(&app, "b"), ["b 原来的"]);
    assert!(ok(&app, &builder(), "list_systems", json!({})).as_array().unwrap().iter().any(|s| s["name"] == "b"));
}

/// Needs Postgres: runs when `HC_TEST_DATABASE_URL` is set.
#[test]
fn converting_b_to_postgres_leaves_a_on_sqlite() {
    let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") else { return };
    let (app, dir) = two();
    // Names of their own: tests share the server.
    let (a, b) = (format!("a-{:08x}", rand::random::<u32>()), format!("b-{:08x}", rand::random::<u32>()));
    for name in [&a, &b] {
        ok(&app, &builder(), "create_system", json!({"name": name, "title": name, "note": "x"}));
        ok(&app, &builder(), "create_collection", json!({"system": name, "name": "notes", "title": "笔记", "note": "x", "fields": [{"name": "title", "title": "标题", "type": "text"}]}));
        write(&app, name, &format!("{name} 原来的"));
    }
    let engine = |name: &str| ok(&app, &builder(), "list_systems", json!({})).as_array().unwrap().iter().find(|s| s["name"] == name).unwrap()["engine"].as_str().unwrap().to_string();
    assert_eq!((engine(&a), engine(&b)), ("sqlite".to_string(), "sqlite".to_string()));
    ok(&app, &builder(), "convert_system", json!({"name": b, "engine": "postgres", "note": "x"}));
    assert_eq!((engine(&a), engine(&b)), ("sqlite".to_string(), "postgres".to_string()));
    assert_eq!(notes(&app, &b), [format!("{b} 原来的")]);
    write(&app, &b, "在 Postgres 上写的");
    assert!(app.system(&b).unwrap().read().server().is_some(), "B is on Postgres now");
    assert!(app.system(&a).unwrap().read().server().is_none(), "A stays on SQLite");
    assert_eq!(notes(&app, &a), [format!("{a} 原来的")]);
    assert!(!dir.join("systems").join(&b).join("data.db").exists(), "its SQLite file went, after a backup of it");
    // And back.
    ok(&app, &builder(), "convert_system", json!({"name": b, "engine": "sqlite", "note": "x"}));
    assert_eq!(engine(&b), "sqlite");
    assert_eq!(notes(&app, &b), [format!("{b} 原来的"), "在 Postgres 上写的".to_string()]);
    let pg = cms_harness::db::Connection::open(&url).unwrap();
    let there: i64 = pg.query_row("SELECT count(*) FROM information_schema.schemata WHERE schema_name = ?1", [cms_harness::systems::schema_of(&b)], |r| r.get(0)).unwrap();
    assert_eq!(there, 0, "its schema went, after a backup of it");
    // Opened again at start as the ledger says.
    let again = App::new(store::open_ledger(dir.join("ledger.db").to_str().unwrap()).unwrap(), common::store(), dir.clone(), "http://127.0.0.1:4200".into(), "x".into());
    let _ = again.postgres.set(url);
    cms_harness::systems::open_all(&again).unwrap();
    assert_eq!(notes(&again, &b).len(), 2);
}

#[test]
fn only_the_top_account_converts_a_system_and_never_site() {
    let (app, _) = two();
    assert!(err(&app, &editor(), "convert_system", json!({"name": "b", "engine": "sqlite", "note": "x"})).contains("structure"));
    assert!(err(&app, &builder(), "convert_system", json!({"name": "b", "engine": "sqlite", "note": "x"})).contains("已经"));
    assert!(err(&app, &builder(), "convert_system", json!({"name": "site", "engine": "postgres", "note": "x"})).contains("site"));
}

#[tokio::test]
async fn an_export_is_one_systems_static_site() {
    let (app, dir) = two();
    ok(&app, &builder(), "set_end", json!({"system": "b", "name": "bend", "title": "乙端", "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"system": "b", "path": "bend/index.html", "content": "<h1>乙的页面</h1>", "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": "<h1>网站首页</h1>", "note": "x"}));
    for sys in ["site", "b"] {
        ok(&app, &builder(), "publish", json!({"system": sys, "note": "x"}));
    }
    let out = dir.join("export-b");
    let s = cms_harness::export::export(&app, &app.system("b").unwrap(), &out).await.unwrap();
    assert_eq!(s.pages, 1);
    assert!(std::fs::read_to_string(out.join("bend/index.html")).unwrap().contains("乙的页面"));
    assert!(!out.join("index.html").exists(), "the site's own page is not B's");
    assert!(out.join("uploads/~b/bb22.png").exists(), "B's uploads at the address its pages name");
}

#[tokio::test]
async fn the_upgrade_event_goes_into_every_systems_hooks() {
    let (app, _) = two();
    for sys in ["site", "b"] {
        let conn = app.system(sys).unwrap();
        cms_harness::hooks::add(&conn.conn(), "https://hooks.example.com/x", "", &["upgrade".to_string()]).unwrap();
    }
    cms_harness::hooks::fire_everywhere(&app, "upgrade", "有新版本", json!({}));
    for sys in ["site", "b"] {
        let n: i64 = app.system(sys).unwrap().read().query_row("SELECT count(*) FROM hook_outbox WHERE event = 'upgrade'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "{sys}");
    }
}
