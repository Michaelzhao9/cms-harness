//! Many systems: each one a body of data of its own (its database, its uploads, its 端 and accounts), made and
//! deleted by the account that made the environment. What is in one is never seen from another.
mod common;

use cms_harness::auth::Scope;
use common::*;
use serde_json::{json, Value};

/// The environment's first account, the top one, as `builder()` names it.
fn top(app: &cms_harness::Shared) {
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
}

fn make(app: &cms_harness::Shared, name: &str) -> Value {
    ok(app, &builder(), "create_system", json!({"name": name, "title": format!("系统 {name}"), "note": "建系统"}))
}

/// In system `sys`: a live `news` collection with one record titled `title`.
fn news_in(app: &cms_harness::Shared, sys: &str, title: &str) -> i64 {
    ok(app, &builder(), "create_collection", json!({"system": sys, "name": "news", "title": "新闻", "read": "public", "note": "x",
        "fields": [{"name": "title", "title": "标题", "type": "text", "required": true}, {"name": "cover", "title": "封面", "type": "media"}]}));
    let id = ok(app, &builder(), "create_record", json!({"system": sys, "collection": "news", "data": {"title": title}, "note": "x"}))["id"].as_i64().unwrap();
    ok(app, &builder(), "publish", json!({"system": sys, "note": "发布"}));
    id
}

fn titles(app: &cms_harness::Shared, sys: &str) -> Vec<String> {
    let found = ok(app, &reader(), "query_records", json!({"system": sys, "collection": "news", "sort": "id"}));
    found["items"].as_array().unwrap().iter().map(|i| i["data"]["title"].as_str().unwrap().to_string()).collect()
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

#[test]
fn only_the_top_account_makes_and_deletes_systems() {
    let app = app();
    let e = err(&app, &builder(), "create_system", json!({"name": "b", "title": "B", "note": "x"}));
    assert!(e.contains("只有最初建这个环境的管理员"), "{e}");
    top(&app);
    cms_harness::auth::create_admin(&app.ledger().conn(), "other@test", "builder", Some("secret-pass")).unwrap();
    let other = cms_harness::auth::admin_actor("other@test", "builder", None);
    assert!(err(&app, &other, "create_system", json!({"name": "b", "title": "B", "note": "x"})).contains("只有最初"));
    let key = cms_harness::auth::Actor { name: "key:k".into(), scopes: vec![Scope::Read, Scope::Write, Scope::Structure, Scope::Publish], admin: false, ends: None };
    assert!(err(&app, &key, "create_system", json!({"name": "b", "title": "B", "note": "x"})).contains("只有最初"));
    for bad in ["B", "a_b", "-a", "a-", "1a", "site", "ledger", &"a".repeat(33)] {
        let e = err(&app, &builder(), "create_system", json!({"name": bad, "title": "B", "note": "x"}));
        assert!(e.contains("不能用") || e.contains("另有用处"), "{bad}: {e}");
    }
    assert_eq!(make(&app, "staff-2")["name"], "staff-2");
    assert!(err(&app, &builder(), "create_system", json!({"name": "staff-2", "title": "B", "note": "x"})).contains("已经有"));
    let listed = ok(&app, &reader(), "list_systems", json!({}));
    let names: Vec<&str> = listed.as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["site", "staff-2"]);
    assert_eq!(listed[1]["engine"], "sqlite");
    let e = err(&app, &reader(), "list_collections", json!({"system": "nobody"}));
    assert!(e.contains("没有叫“nobody”的系统"), "{e}");
}

#[test]
fn two_systems_never_meet() {
    let app = app();
    top(&app);
    make(&app, "b");
    let b = app.system("b").unwrap();
    assert_eq!(b.dir, app.data_dir.join("systems").join("b"));
    // The same collection in both, each with what is its own.
    news_in(&app, "site", "网站的新闻");
    news_in(&app, "b", "长城脚下的新闻");
    assert_eq!(titles(&app, "site"), ["网站的新闻"]);
    assert_eq!(titles(&app, "b"), ["长城脚下的新闻"]);
    // A search hit.
    let hits = |sys: &str| ok(&app, &reader(), "search", json!({"system": sys, "q": "长城"})).as_array().unwrap().len();
    assert_eq!((hits("b"), hits("site")), (1, 0));
    // A member.
    ok(&app, &builder(), "set_member_login", json!({"system": "b", "enabled": true, "note": "x"}));
    // (B has no site of its own: what it holds is in its 端.)
    ok(&app, &builder(), "set_end", json!({"system": "b", "name": "bend", "title": "乙端", "note": "x"}));
    ok(&app, &builder(), "create_member", json!({"system": "b", "end": "bend", "email": "worker@b.test", "password": "long-enough-1", "note": "x"}));
    let members = |sys: &str| ok(&app, &builder(), "list_members", json!({"system": sys}))["total"].as_i64().unwrap();
    assert_eq!((members("b"), members("site")), (1, 0));
    // A site file.
    ok(&app, &builder(), "write_site_file", json!({"system": "b", "path": "bend/about.html", "content": "<h1>B</h1>", "note": "x"}));
    assert!(ok(&app, &reader(), "get_site_file", json!({"system": "b", "path": "bend/about.html"}))["content"].as_str().unwrap().contains("B"));
    assert!(err(&app, &reader(), "get_site_file", json!({"path": "bend/about.html"})).contains("about.html"));
    // A function's `db` call: the same function in both, each reading and writing its own.
    let folder = |sys: &str| if sys == "b" { "bend/" } else { "" };
    for sys in ["site", "b"] {
        ok(&app, &builder(), "write_site_file", json!({"system": sys, "path": format!("{}_fn/titles.js", folder(sys)), "note": "x",
            "content": "export default function () { db.create('news', { title: '函数写的' }); return db.query('news', { sort: 'id' }).items.map(n => n.title) }"}));
    }
    let ran = |sys: &str| ok(&app, &reader(), "run_function", json!({"system": sys, "path": format!("/{}_fn/titles", folder(sys))}))["body"].clone();
    assert_eq!(ran("b"), json!(["长城脚下的新闻", "函数写的"]));
    assert_eq!(ran("site"), json!(["网站的新闻", "函数写的"]));
    // An upload: in the system's own folder, at its own address.
    let up = ok(&app, &builder(), "upload_media", json!({"system": "b", "filename": "a.png", "data_base64": PNG}));
    let path = up["path"].as_str().unwrap();
    let name = path.strip_prefix("/uploads/~b/").unwrap_or_else(|| panic!("{up}"));
    assert!(b.uploads().join(name).is_file());
    assert!(!app.data_dir.join("uploads").join(name).exists());
    // It goes into one of B's records; the site's own upload address is not B's.
    ok(&app, &builder(), "create_record", json!({"system": "b", "collection": "news", "data": {"title": "有图", "cover": path}, "note": "x"}));
    let e = err(&app, &builder(), "create_record", json!({"collection": "news", "data": {"title": "有图", "cover": format!("/uploads/{name}")}, "note": "x"}));
    assert!(e.contains("不存在"), "{e}");
}

#[test]
fn deleting_one_leaves_the_others_as_they_were() {
    let app = app();
    top(&app);
    make(&app, "b");
    make(&app, "c");
    news_in(&app, "site", "网站");
    news_in(&app, "b", "B");
    news_in(&app, "c", "C");
    let dir = app.system("c").unwrap().dir.clone();
    assert!(dir.join("data.db").is_file());
    let e = err(&app, &builder(), "delete_system", json!({"name": "c", "confirm": "b", "note": "x"}));
    assert!(e.contains("confirm"), "{e}");
    assert!(err(&app, &builder(), "delete_system", json!({"name": "site", "confirm": "site", "note": "x"})).contains("不能删"));
    let done = ok(&app, &builder(), "delete_system", json!({"name": "c", "confirm": "c", "note": "不用了"}));
    let backup = app.data_dir.join("backups").join(done["backup"].as_str().unwrap());
    assert!(backup.is_file(), "a backup first: {done}");
    let zip = zip::ZipArchive::new(std::fs::File::open(&backup).unwrap()).unwrap();
    assert!(zip.file_names().any(|n| n.is_ok_and(|n| n == "systems/c/data.db")));
    assert!(!dir.exists(), "its folder is gone");
    assert!(app.system("c").is_none());
    assert!(err(&app, &reader(), "list_collections", json!({"system": "c"})).contains("没有叫“c”的系统"));
    let names: Vec<String> = ok(&app, &reader(), "list_systems", json!({})).as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().into()).collect();
    assert_eq!(names, ["site", "b"]);
    assert_eq!((titles(&app, "site"), titles(&app, "b")), (vec!["网站".to_string()], vec!["B".to_string()]));
    // The name is free again, for an empty system.
    make(&app, "c");
    assert!(ok(&app, &reader(), "list_collections", json!({"system": "c"})).as_array().unwrap().is_empty());
}

#[test]
fn systems_are_opened_again_at_start() {
    let app = pooled_app();
    top(&app);
    make(&app, "b");
    news_in(&app, "b", "还在");
    let ledger = app.ledger().conn().path().unwrap().to_string();
    let dir = app.data_dir.clone();
    drop(app);
    let again = cms_harness::App::new(cms_harness::store::open_ledger(&ledger).unwrap(), store(), dir, "http://127.0.0.1:4200".into(), "测试站".into());
    assert!(again.system("b").is_none(), "opened at start, by the server");
    cms_harness::systems::open_all(&again).unwrap();
    assert_eq!(titles(&again, "b"), ["还在"]);
}

#[test]
fn a_system_on_postgres_is_a_schema_of_its_own() {
    let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") else { return };
    let app = app();
    top(&app);
    // A name of its own: tests share the server.
    let name = format!("pg-{:08x}", rand::random::<u32>());
    let made = ok(&app, &builder(), "create_system", json!({"name": name, "title": "放在 Postgres 里", "engine": "postgres", "note": "x"}));
    assert_eq!(made["engine"], "postgres");
    news_in(&app, &name, "在 Postgres 里");
    assert_eq!(titles(&app, &name), ["在 Postgres 里"]);
    let schema = cms_harness::systems::schema_of(&name);
    let there = |schema: &str| {
        let pg = cms_harness::db::Connection::open(&url).unwrap();
        pg.query_row("SELECT count(*) FROM information_schema.schemata WHERE schema_name = ?1", [schema], |r| r.get::<_, i64>(0)).unwrap()
    };
    assert_eq!(there(&schema), 1);
    ok(&app, &builder(), "delete_system", json!({"name": name, "confirm": name, "note": "x"}));
    assert_eq!(there(&schema), 0, "its schema went with it");
}
