//! An environment from before systems (one database with everything) becomes the ledger and system `site` at its
//! first start of this version: a backup first, nothing lost, the ledger's tables gone from the system, people
//! still sign in, pages and functions answer the same; started again it stays as it is; and a conversion that
//! stops half-way leaves the old database as it was.
mod common;
use cms_harness::convert::{all_tables, ledger_only, LEDGER_TABLES, SYSTEM_TABLES};
use cms_harness::db::Connection;
use cms_harness::{store, App, Shared};
use common::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hc-systems-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An app over one database holding both the ledger's tables and the site's, as before systems.
fn old_app(target: &str, dir: &Path) -> Shared {
    let one = |setup: fn(Connection) -> anyhow::Result<Connection>| setup(store::connect(target).unwrap()).unwrap();
    App::new(one(store::setup_ledger), one(store::setup), dir.to_path_buf(), "http://127.0.0.1:4200".into(), "测试站".into())
}

/// What an environment holds: an admin with a browser it is known by, a key, the admin address, a member with a
/// browser of their own, a published page reading a collection, and a function.
async fn fill(app: &Shared) -> String {
    let (cookie, _) = admin_session(app, "builder").await;
    assert_eq!(get_with(app, "/admin", Some(&cookie)).await.0, 200);
    let ledger = app.ledger().conn();
    ledger.execute("INSERT INTO known_devices(token_hash, who) VALUES ('admin-device', 'admin:1'), ('member-device', 'member:1')", []).unwrap();
    ledger.execute("INSERT INTO site_settings(key, value) VALUES ('admin_origin', 'https://admin.example.com'), ('feed_pruned', '0')", []).unwrap();
    drop(ledger);
    let key = key(app, &[cms_harness::auth::Scope::Read]);
    news(app);
    ok(app, &builder(), "update_collection", json!({ "name": "news", "public_read": true, "note": "公开" }));
    ok(app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "开业", "slug": "open" } }));
    ok(app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "首页", "content": "{% for n in collection('news') %}[{{ n.title }}]{% endfor %}" }));
    ok(app, &builder(), "write_site_file", json!({ "path": "_fn/hello.js", "note": "函数", "content": "export default function () { return { hello: 'world' } }" }));
    ok(app, &builder(), "set_member_login", json!({ "enabled": true, "note": "会员登录" }));
    publish_all(app);
    let (status, _, page) = post_form(app, "/account/signup", None, &[("email", "m@example.com"), ("password", "member-pass-1")]).await;
    assert!(status.is_redirection(), "{status} {page}");
    key
}

/// Every row of every table there is in `conns`, each table's rows of all of them together, as text.
fn rows(conns: &[&Connection]) -> BTreeMap<String, Vec<String>> {
    let mut all: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for conn in conns {
        let there = conn.tables().unwrap();
        for table in all_tables().into_iter().filter(|t| there.iter().any(|x| x == t)) {
            let columns: Vec<String> = conn.columns(table).unwrap().into_iter().filter(|c| c != "rowid").collect();
            let select = columns.iter().map(|c| format!("coalesce(CAST(\"{c}\" AS TEXT), '∅')")).collect::<Vec<_>>().join(" || '|' || ");
            let mut found: Vec<String> = conn.prepare(&format!("SELECT {select} FROM {table}")).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            all.entry(table.to_string()).or_default().append(&mut found);
        }
    }
    all.values_mut().for_each(|v| v.sort());
    all
}

fn files(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(prefix)).collect()).unwrap_or_default()
}

/// The checks after a conversion, on an app over the converted environment.
async fn works(app: &Shared, key: &str) {
    assert!(get_text(app, "/").await.contains("[开业]"), "the page reads its record");
    let (_, _, said) = get(app, "/_fn/hello", None).await;
    assert_eq!(said["hello"], "world", "the function answers");
    let (_, _, listed) = get(app, "/api/v1/content/news", Some(key)).await;
    assert!(listed.to_string().contains("开业"), "the key still reads: {listed}");
    // The admin signs in (at the admin's own address, which is the ledger's).
    assert_eq!(app.admin_address().as_deref(), Some("https://admin.example.com"));
    assert_eq!(cms_harness::web::session::login(&app.ledger().conn(), "builder@test", "secret-pass", "1.2.3.4").map(|t| t.len()), Ok(64));
    // So does the member, at the site.
    let (status, _, page) = post_form(app, "/account/login", None, &[("email", "m@example.com"), ("password", "member-pass-1")]).await;
    assert!(status.is_redirection(), "{status} {page}");
}

/// The tables and rows a converted environment's two databases hold, against what the one database held.
fn split_whole(before: &BTreeMap<String, Vec<String>>, ledger: &Connection, site: &Connection) {
    let there = site.tables().unwrap();
    assert!(!ledger_only().any(|t| there.iter().any(|x| x == t)), "no ledger table is left in the system: {there:?}");
    assert_eq!(&rows(&[ledger, site]), before, "every row is in one of the two");
    let shared = |conn: &Connection, sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(shared(ledger, "SELECT count(*) FROM known_devices WHERE who LIKE 'member:%'"), 0);
    assert_eq!(shared(site, "SELECT count(*) FROM known_devices WHERE who LIKE 'admin:%'"), 0);
    assert_eq!(shared(site, "SELECT count(*) FROM site_settings WHERE key = 'admin_origin'"), 0);
    assert_eq!(shared(ledger, "SELECT count(*) FROM site_settings WHERE key = 'feed_pruned'"), 0);
    assert!(LEDGER_TABLES.iter().all(|t| ledger.tables().unwrap().iter().any(|x| x == t)));
    assert!(SYSTEM_TABLES.iter().all(|t| there.iter().any(|x| x == t)));
}

#[tokio::test]
async fn an_environment_on_sqlite_from_before_systems_converts_and_stays_converted() {
    let dir = dir();
    let old = dir.join("harness.db");
    let (key, before) = {
        let app = old_app(&old.to_string_lossy(), &dir);
        let key = fill(&app).await;
        let before = rows(&[&app.conn()]);
        app.conn().checkpoint().unwrap();
        (key, before)
    };
    let env = store::open_environment(&dir, &old, None, true).unwrap();
    assert!(!old.exists() && store::ledger_file(&dir).is_file() && store::system_file(&dir, "site").is_file());
    assert_eq!(files(&dir, "harness.before-systems-").len(), 1, "the old file is kept under a name nothing opens");
    let backups = files(&dir.join("backups"), "before-systems-");
    assert_eq!(backups.len(), 1, "a backup first");
    split_whole(&before, &env.ledger, &env.site);
    // The backup is the old database whole, as the older version restores one.
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&backups[0]).unwrap()).unwrap();
    assert!(zip.by_name("harness.db").is_ok());
    let app = App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
    works(&app, &key).await;
    let after = rows(&[&app.ledger().conn()]).into_iter().chain(rows(&[&app.conn()])).collect::<Vec<_>>();
    drop(app);
    // Started again: nothing more happens to it.
    let again = store::open_environment(&dir, &old, None, true).unwrap();
    assert_eq!(rows(&[&again.ledger]).into_iter().chain(rows(&[&again.site])).collect::<Vec<_>>(), after);
    assert_eq!((files(&dir.join("backups"), "before-systems-").len(), files(&dir, "harness.before-systems-").len()), (1, 1));
}

/// Needs Postgres: runs when `HC_TEST_DATABASE_URL` is set. The old database stays where it is as system `site`.
#[tokio::test]
async fn an_environment_on_postgres_from_before_systems_converts_in_place() {
    let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") else { return };
    let scratch = Connection::open_scratch(&url).unwrap();
    let schema: String = scratch.query_row("SELECT current_schema()", [], |r| r.get(0)).unwrap();
    let target = format!("{url}{}options=-c%20search_path%3D{schema}", if url.contains('?') { '&' } else { '?' });
    let dir = dir();
    let old = dir.join("harness.db");
    let (key, before) = {
        let app = old_app(&target, &dir);
        let key = fill(&app).await;
        let before = rows(&[&app.conn()]);
        (key, before)
    };
    let env = store::open_environment(&dir, &old, Some(&target), true).unwrap();
    assert!(store::ledger_file(&dir).is_file() && !store::system_file(&dir, "site").exists());
    assert_eq!(files(&dir.join("backups"), "before-systems-").len(), 1);
    split_whole(&before, &env.ledger, &env.site);
    let app = App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
    works(&app, &key).await;
    drop(app);
    let again = store::open_environment(&dir, &old, Some(&target), true).unwrap();
    assert!(!again.site.tables().unwrap().iter().any(|t| t == "admins"));
    drop(scratch);
}

/// A conversion that stops before the ledger is put in place (as a crash would) leaves the old database as it
/// was, for the older version to go on with; the next start converts it.
#[tokio::test]
async fn a_conversion_stopped_half_way_leaves_the_old_database_usable() {
    let dir = dir();
    let old = dir.join("harness.db");
    let before = {
        let app = old_app(&old.to_string_lossy(), &dir);
        fill(&app).await;
        let before = rows(&[&app.conn()]);
        app.conn().checkpoint().unwrap();
        before
    };
    let run = |crash: bool| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_cms-harness"));
        command.args(["key", "probe"]).env("HC_DATA", &dir).env_remove("HC_DB").env_remove("HC_DATABASE_URL");
        if crash {
            command.env("HC_TEST_CONVERT_CRASH", "before");
        }
        command.output().unwrap()
    };
    let stopped = run(true);
    assert!(!stopped.status.success());
    assert!(String::from_utf8_lossy(&stopped.stderr).contains("旧数据库原样没动"), "{}", String::from_utf8_lossy(&stopped.stderr));
    assert!(old.is_file() && !store::ledger_file(&dir).exists(), "the old database is where it was, and there is no ledger");
    // The older version would open it as it always did: everything is in it, its ledger's tables too.
    let conn = store::connect(&old.to_string_lossy()).unwrap();
    assert_eq!(rows(&[&conn]), before);
    drop(conn);
    // The next start does it all.
    let done = run(false);
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    let env = store::open_environment(&dir, &old, None, true).unwrap();
    let mut probe = before.clone();
    // The command that converted it made a key.
    probe.get_mut("api_keys").unwrap().clear();
    let mut now = rows(&[&env.ledger, &env.site]);
    now.get_mut("api_keys").unwrap().clear();
    assert_eq!(now, probe);
    assert!(!old.exists());
}

/// A rehearsal of this version from an older one: the older version copies its one database to
/// `.rehearsal/harness.db`, and this version, run on the copy, converts it (the ledger to `.rehearsal/ledger.db`)
/// and finds every row it held in one of the two, and the pages drawing.
#[tokio::test]
async fn a_rehearsal_on_a_copy_from_before_systems_converts_the_copy() {
    let dir = dir();
    std::fs::create_dir_all(dir.join(".rehearsal")).unwrap();
    let copy = dir.join(".rehearsal/harness.db");
    let before = {
        let app = old_app(&copy.to_string_lossy(), &dir);
        fill(&app).await;
        let before = rows(&[&app.conn()]);
        app.conn().checkpoint().unwrap();
        before
    };
    let found = cms_harness::rehearse::on_copy(&dir, &copy.to_string_lossy()).unwrap();
    assert_eq!((found.structure.clone(), found.data.clone(), found.failed.clone()), (None, vec![], vec![]), "{found:?}");
    assert!(found.checked >= 2, "{found:?}");
    let (ledger, site) = (store::connect(&dir.join(".rehearsal/ledger.db").to_string_lossy()).unwrap(), store::connect(&copy.to_string_lossy()).unwrap());
    split_whole(&before, &ledger, &site);
    // Run again on the converted copy (as the rehearsal's last run is), it finds nothing changed either.
    let again = cms_harness::rehearse::on_copy(&dir, &copy.to_string_lossy()).unwrap();
    assert_eq!((again.structure, again.data), (None, vec![]));
}
