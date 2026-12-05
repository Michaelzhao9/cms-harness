//! What the stress and capability tests found: writes and lists that slowed as a collection grew, the database
//! under a second writer, who can read the data directory, login lockouts, the page cache's size, the protection
//! layer's edges, and the publish check's false alarms.

mod common;

use axum::http::{header, HeaderMap, Request, StatusCode};
use cms_harness::auth::Scope;
use cms_harness::db::{params, params_from_iter, Connection, Params};
use cms_harness::{routes, Shared};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// The query plan of `sql`, one step a line, as SQLite tells it: what each step looks up by.
fn plan(conn: &Connection, sql: &str, params: impl Params) -> String {
    let mut st = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let steps: Vec<String> = st.query_map(params, |r| r.get::<_, String>(3)).unwrap().map(Result::unwrap).collect();
    steps.join("\n")
}

// ---- writes do not slow down as a collection grows ----

#[test]
fn whether_a_slug_is_taken_is_an_index_lookup() {
    let app = app();
    let conn = app.conn();
    let plan = plan(&conn, routes::TAKEN_SQL, params!["news", 1, "x"]);
    for step in plan.lines().filter(|l| l.contains("records") || l.contains("url_history")) {
        assert!(step.starts_with("SEARCH") && (step.contains("(collection=? AND slug=?)") || step.contains("(collection=? AND draft_slug=?)")), "not a lookup by slug: {step}\n{plan}");
    }
    assert!(plan.contains("draft_slug=?"), "{plan}");
}

#[test]
fn a_database_from_before_gets_the_new_indexes_when_it_is_opened() {
    let path = common::scratch::root().join(format!("cms-harness-old-indexes-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    drop(cms_harness::store::open(path.to_str().unwrap()).unwrap());
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("DROP INDEX records_draft_slug; DROP INDEX records_live;").unwrap();
    }
    let conn = cms_harness::store::open(path.to_str().unwrap()).unwrap();
    assert!(conn.has_index("records_draft_slug") && conn.has_index("records_live"));
    drop(conn);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
    // And on the engine the other tests run on, where a database is not a file: setting it up again is what
    // opening it does.
    let conn = store();
    conn.execute_batch("DROP INDEX records_draft_slug; DROP INDEX records_live;").unwrap();
    let conn = cms_harness::store::setup(conn).unwrap();
    assert!(conn.has_index("records_draft_slug") && conn.has_index("records_live"));
}

#[test]
fn the_next_free_slug_is_found_in_a_few_probes_however_many_share_the_name() {
    let taken: std::collections::HashSet<String> = std::iter::once("订单".to_string()).chain((2..=100_000).map(|n| format!("订单-{n}"))).collect();
    let mut probes = 0;
    let slug = routes::free("订单", |s| {
        probes += 1;
        Ok(taken.contains(s))
    })
    .unwrap();
    assert_eq!(slug, "订单-100001");
    assert!(probes <= 40, "{probes} probes for one name");
    // Names freed in the middle do not confuse it: what it gives is free.
    let holes: std::collections::HashSet<String> = taken.iter().filter(|s| !s.ends_with('7')).cloned().collect();
    let slug = routes::free("订单", |s| Ok(holes.contains(s))).unwrap();
    assert!(!holes.contains(&slug), "{slug}");
    assert_eq!(routes::free("新的", |_| Ok(false)).unwrap(), "新的");
}

#[test]
fn records_with_the_same_title_are_still_numbered_in_order() {
    let app = app();
    news(&app);
    let slugs: Vec<Value> = (0..6).map(|_| ok(&app, &builder(), "create_record", json!({ "collection": "news", "data": { "title": "同一个标题" }, "note": "x" }))["slug"].clone()).collect();
    assert_eq!(slugs, ["同一个标题", "同一个标题-2", "同一个标题-3", "同一个标题-4", "同一个标题-5", "同一个标题-6"]);
}

#[test]
fn a_unique_value_is_looked_up_by_index_in_live_records_and_in_drafts() {
    let app = app();
    news(&app);
    publish_all(&app);
    let conn = app.conn();
    let def = cms_harness::changes::live_def(&conn, "news").unwrap();
    for live_only in [true, false] {
        // The live values first, then the drafts: each in the index made for it.
        for (sql, index) in cms_harness::changes::unique_sql("news", def.field("slug").unwrap(), live_only).iter().zip(["hc:news:slug", "hc:news:slug:draft"]) {
            let plan = plan(&conn, sql, params!["x", 1]);
            assert!(plan.lines().all(|step| step.starts_with(&format!("SEARCH records USING INDEX {index} "))), "{sql}\n{plan}");
        }
    }
    drop(conn);
    // And it still finds a clash in either place.
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "data": { "title": "一", "slug": "one" }, "note": "x" }));
    assert!(err(&app, &builder(), "create_record", json!({ "collection": "news", "data": { "title": "二", "slug": "one" }, "note": "x" })).contains("必须唯一"));
    publish_all(&app);
    assert!(err(&app, &builder(), "create_record", json!({ "collection": "news", "data": { "title": "三", "slug": "one" }, "note": "x" })).contains("必须唯一"));
}

// ---- lists do not count by reading every record ----

/// The live view's count and page statements for `params`.
fn list_sql(conn: &Connection, params: &[(&str, &str)]) -> [(String, Vec<cms_harness::db::Value>); 2] {
    let def = cms_harness::changes::live_def(conn, "news").unwrap();
    let params: Vec<(String, String)> = params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let (q, _) = cms_harness::query::parse_params(&def, &params).unwrap();
    [cms_harness::query::live_count_sql(&def, &q), cms_harness::query::live_sql(&def, &q)]
}

/// SQLite's account of them: the count's plan, whether the count reads anything out of a record (a `Column` step
/// in its program), and the page's plan.
fn list_plans(app: &Shared, params: &[(&str, &str)]) -> (String, bool, String) {
    let conn = app.conn();
    let [count, page] = list_sql(&conn, params);
    let program: Vec<String> = conn.prepare(&format!("EXPLAIN {}", count.0)).unwrap().query_map(params_from_iter(&count.1), |r| r.get(1)).unwrap().map(Result::unwrap).collect();
    (plan(&conn, &count.0, params_from_iter(&count.1)), program.iter().any(|op| op == "Column"), plan(&conn, &page.0, params_from_iter(&page.1)))
}

#[test]
fn a_list_is_counted_inside_an_index_and_read_in_order() {
    let app = app();
    news(&app);
    publish_all(&app);
    // What follows reads SQLite's plans and the steps of its programs, and holds SQLite to the index this project
    // pins a list to.
    // The default list: the live records of the collection, newest first.
    let (count, opens, page) = list_plans(&app, &[]);
    assert!(count.contains("INDEX records_live") && !opens, "{count}");
    assert!(!page.contains("TEMP B-TREE"), "{page}");
    // A filter on an indexed field: counted in that field's index.
    let (count, opens, page) = list_plans(&app, &[("tag", "公司")]);
    assert!(count.starts_with("SEARCH records USING INDEX hc:news:tag") && !opens, "{count}");
    assert!(page.starts_with("SEARCH records USING INDEX hc:news:tag") && !page.contains("TEMP B-TREE"), "{page}");
    // A sort on an indexed field: read in the index's order, and counted like the default list.
    for sort in ["date", "-date"] {
        let (count, opens, page) = list_plans(&app, &[("sort", sort)]);
        assert!(count.contains("INDEX records_live") && !opens, "{sort}: {count}");
        assert_eq!(page, "SCAN records USING INDEX hc:news:date", "{sort}");
    }
}

#[tokio::test]
async fn a_list_still_gives_the_right_total_with_filters_sorts_and_pages() {
    let app = app();
    news(&app);
    for i in 0..7 {
        ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "x", "data": { "title": format!("第 {i} 条"), "date": format!("2026-01-0{}", i + 1), "tag": if i % 2 == 0 { "公司" } else { "行业" } } }));
    }
    publish_all(&app);
    // A draft that is not live is in no list and no total.
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "x", "data": { "title": "草稿", "tag": "公司" } }));
    let key = key(&app, &[Scope::Read]);
    let total = |v: &Value| (v["total"].as_i64().unwrap(), v["items"].as_array().unwrap().len());
    let list = |query: &'static str| {
        let (app, key) = (app.clone(), key.clone());
        async move { get(&app, &format!("/api/v1/content/news{query}"), Some(&key)).await.2 }
    };
    assert_eq!(total(&list("").await), (7, 7));
    assert_eq!(total(&list("?limit=3").await), (7, 3));
    assert_eq!(total(&list("?limit=3&offset=6").await), (7, 1));
    assert_eq!(total(&list("?limit=7").await), (7, 7));
    assert_eq!(total(&list("?limit=3&offset=30").await), (7, 0));
    assert_eq!(total(&list("?tag=%E5%85%AC%E5%8F%B8").await), (4, 4));
    assert_eq!(total(&list("?tag=%E5%85%AC%E5%8F%B8&limit=2").await), (4, 2));
    assert_eq!(total(&list("?tag__ne=%E5%85%AC%E5%8F%B8&sort=-date&limit=2").await), (3, 2));
    assert_eq!(total(&list("?id__gt=0&limit=2").await), (7, 2));
    let sorted = list("?sort=-date&limit=2").await;
    assert_eq!((total(&sorted), sorted["items"][0]["date"].as_str()), ((7, 2), Some("2026-01-07")));
}

// ---- the database under a second writer, and who may read it ----

/// A data directory of its own, as a server has it.
fn data_dir() -> std::path::PathBuf {
    let dir = common::scratch::root().join(format!("cms-harness-stress-{:016x}", rand::random::<u64>()));
    cms_harness::store::private_dir(&dir).unwrap();
    dir
}

fn app_on(conn: Connection, dir: &std::path::Path) -> Shared {
    cms_harness::App::new(common::file_ledger(dir), conn, dir.to_path_buf(), "http://127.0.0.1:4200".into(), "测试站".into())
}

/// An app on a SQLite file in its data directory.
fn file_app() -> (Shared, std::path::PathBuf) {
    let dir = data_dir();
    (app_on(cms_harness::store::open(dir.join("harness.db").to_str().unwrap()).unwrap(), &dir), dir)
}

/// Another connection to the same database begins a transaction with `sql` and ends it a moment later; the thread
/// to join once it has.
fn another_writer(database: &str, sql: &str) -> std::thread::JoinHandle<()> {
    let other = Connection::open(database).unwrap();
    other.execute_batch(sql).unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        other.execute_batch("COMMIT").unwrap();
    })
}

/// A write from the admin, from a visitor, from a function and a publish, each begun while `another_writer` is at
/// work: every one of them is done, none refused.
async fn writes_wait(app: &Shared, another_writer: impl Fn() -> std::thread::JoinHandle<()>) {
    ok(app, &builder(), "create_collection", json!({ "name": "notes", "title": "留言", "read": "public", "create": "public", "note": "x",
        "fields": [{ "name": "text", "title": "内容", "type": "text", "required": true }] }));
    // A function that reads before it writes, as most do.
    ok(app, &builder(), "write_site_file", json!({ "path": "_fn/add.js", "note": "x",
        "content": "export default function (req) { const before = db.query('notes', { limit: 1 }).total; return { id: db.create('notes', { text: 'n' + before }) } }" }));
    publish_all(app);

    let held = another_writer();
    ok(app, &builder(), "create_record", json!({ "collection": "notes", "data": { "text": "后台写的" }, "note": "x" }));
    held.join().unwrap();

    let held = another_writer();
    let (status, body) = post_json(app, "/api/v1/content/notes", None, json!({ "text": "访客写的" })).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    held.join().unwrap();

    let held = another_writer();
    let (status, body) = post_json(app, "/_fn/add", None, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}: {}", ok(app, &builder(), "function_log", json!({})));
    held.join().unwrap();

    let held = another_writer();
    publish_all(app);
    held.join().unwrap();
}

/// SQLite's: a file has one writer, and another process on it (the command line, a backup) holds the write lock
/// for a moment. Always on a SQLite file, whatever engine the other tests run on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_waits_for_another_writer_instead_of_failing() {
    let (app, dir) = file_app();
    let file = dir.join("harness.db");
    writes_wait(&app, || another_writer(file.to_str().unwrap(), "BEGIN IMMEDIATE; INSERT INTO site_settings(key, value) VALUES ('other-' || hex(randomblob(4)), '1');")).await;
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn only_the_owner_can_read_the_database_the_uploads_and_a_backup() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())).permissions().mode() & 0o777;
    let (app, dir) = file_app();
    assert_eq!(mode(&dir), 0o700, "the data directory");
    news(&app);
    for name in ["harness.db", "harness.db-wal", "harness.db-shm"] {
        assert_eq!(mode(&dir.join(name)), 0o600, "{name}");
    }
    // A 1x1 PNG.
    let png = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==").unwrap();
    cms_harness::media::store_upload(&app, "dot.png", &png).unwrap();
    assert_eq!(mode(&dir.join("uploads")), 0o700, "the uploads folder");
    let zip = cms_harness::backup::safety_copy(&app.ledger().conn(), &app.conn(), &dir).unwrap();
    assert_eq!((mode(&zip), mode(zip.parent().unwrap())), (0o600, 0o700), "a backup and its folder");
    // A database an older version made readable by everyone is tightened when it is opened.
    let old = dir.join("old.db");
    drop(Connection::open(&old).unwrap().execute_batch("CREATE TABLE t(x)"));
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o644)).unwrap();
    drop(cms_harness::store::open(old.to_str().unwrap()).unwrap());
    assert_eq!(mode(&old), 0o600, "an existing database");
    let _ = std::fs::remove_dir_all(dir);
}

// ---- knowing an email is not enough to keep its owner out ----

/// One wrong password for `email` from `client`, without the slow hashing: Ok when it was looked at and refused.
fn wrong_admin_password(conn: &Connection, email: &str, client: &str) -> Result<(), String> {
    use cms_harness::web::session;
    let attempt = session::login_begin(conn, email, client)?;
    assert_eq!(session::login_finish(conn, email, attempt, false, "zh").unwrap_err(), session::BAD_LOGIN);
    Ok(())
}

#[test]
fn a_stranger_at_another_address_cannot_lock_an_administrator_out() {
    use cms_harness::web::session;
    let conn = ledger();
    cms_harness::auth::create_admin(&conn, "a@test", "builder", Some("secret-pass")).unwrap();
    for stranger in ["6.6.6.1", "6.6.6.2", "6.6.6.3"] {
        for _ in 0..5 {
            wrong_admin_password(&conn, "a@test", stranger).unwrap();
        }
        // Guessing stays limited: that address has had its five tries at this account (and thirty over all of them,
        // `auth::ADDRESS_FAILURES`); another account is not locked by them, as an office shares one address.
        assert_eq!(wrong_admin_password(&conn, "a@test", stranger).unwrap_err(), session::LOCKED);
        wrong_admin_password(&conn, "other@test", stranger).expect("another account at the same address is still asked");
    }
    session::login(&conn, "a@test", "secret-pass", "9.9.9.9").expect("the administrator, from their own address");
}

#[test]
fn an_email_many_addresses_guess_at_is_slowed_not_locked() {
    use cms_harness::web::session;
    let conn = ledger();
    cms_harness::auth::create_admin(&conn, "a@test", "builder", Some("secret-pass")).unwrap();
    for address in 0..10 {
        for _ in 0..5 {
            let attempt = session::login_begin(&conn, "a@test", &format!("7.7.7.{address}")).unwrap();
            assert!(attempt.wait.is_zero(), "below the ceiling nobody waits");
            session::login_finish(&conn, "a@test", attempt, false, "zh").unwrap_err();
        }
    }
    // Fifty failures from ten addresses: from here one attempt every two seconds, each waiting its turn. The
    // waits are counted in whole seconds by the database's clock, so what follows starts as a second begins there
    // and is over long before the next.
    let second_now = || conn.query_row("SELECT unixepoch('now')", [], |r| r.get::<_, i64>(0)).unwrap();
    let began = second_now();
    while second_now() == began {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let first = session::login_begin(&conn, "a@test", "8.8.8.1").unwrap();
    let second = session::login_begin(&conn, "a@test", "8.8.8.2").unwrap();
    assert_eq!((first.wait.as_secs(), second.wait.as_secs()), (2, 4));
    // The line is not endless: past half a minute an attempt is told to come back, and is not counted.
    let mut waits = vec![];
    for i in 3..30 {
        match session::login_begin(&conn, "a@test", &format!("8.8.8.{i}")) {
            Ok(attempt) => waits.push(attempt.wait.as_secs()),
            Err(e) => {
                assert_eq!(e, cms_harness::auth::BUSY);
                break;
            }
        }
    }
    assert_eq!(waits.last(), Some(&30), "{waits:?}");
    // Whoever has the password still gets in when their turn comes. That does not end the slow going for the
    // others: the guessers would get a fresh run of fast tries each time the owner logs in.
    let token = session::login_finish(&conn, "a@test", second, true, "zh").unwrap();
    assert_eq!(token.len(), 64);
    assert!(session::login_begin(&conn, "a@test", "8.8.8.99").map_or(true, |a| !a.wait.is_zero()), "a stranger still waits");
}

#[test]
fn setting_a_password_from_the_command_line_clears_the_attempts() {
    use cms_harness::web::session;
    let conn = ledger();
    cms_harness::auth::create_admin(&conn, "a@test", "builder", Some("secret-pass")).unwrap();
    for _ in 0..5 {
        wrong_admin_password(&conn, "a@test", "1.2.3.4").unwrap();
    }
    assert_eq!(session::login(&conn, "a@test", "secret-pass", "1.2.3.4").unwrap_err(), session::LOCKED);
    // What `cms-harness admin <email>` does.
    cms_harness::auth::create_admin(&conn, "a@test", "builder", Some("new-secret-pass")).unwrap();
    session::login(&conn, "a@test", "new-secret-pass", "1.2.3.4").expect("in at once with the new password");
}

#[test]
fn a_stranger_cannot_lock_a_member_out_either() {
    use cms_harness::members;
    let conn = store();
    members::signup(&conn, "m@example.com", "long-enough-1", "小王", "9.9.9.9").unwrap();
    for stranger in ["6.6.6.1", "6.6.6.2"] {
        for _ in 0..5 {
            let attempt = members::login_begin(&conn, "m@example.com", stranger).unwrap();
            assert_eq!(members::login_finish(&conn, "m@example.com", attempt, false).unwrap_err(), members::BAD_LOGIN);
        }
        assert_eq!(members::login_begin(&conn, "m@example.com", stranger).err(), Some(members::LOCKED.to_string()));
    }
    members::login(&conn, "m@example.com", "long-enough-1", "9.9.9.9").expect("the member, from their own address");
}

// ---- the page cache has a size ----

#[test]
fn the_page_cache_is_capped_in_bytes_and_lets_the_oldest_go() {
    use cms_harness::cache::{Cache, MAX_BYTES, MAX_ENTRY};
    let conn = store();
    let cache = Cache::default();
    let put = |key: String, size: usize| cache.put(&conn, key, Default::default(), 200, vec![("content-type".into(), "text/html".into())], vec![b'x'; size]);
    // One large page asked for under ever-changing query strings: twice the cap's worth of copies.
    let page = 254 * 1024;
    let copies = 2 * MAX_BYTES / page;
    for i in 0..copies {
        put(format!("zh||host|/big?n={i}"), page);
        assert!(cache.bytes() <= MAX_BYTES, "{} bytes held after {i} pages", cache.bytes());
    }
    assert!(cache.bytes() > MAX_BYTES / 2, "it still holds what fits: {}", cache.bytes());
    assert!(cache.get(&conn, cache.writes(), "zh||host|/big?n=0").is_none(), "the oldest went");
    assert!(cache.get(&conn, cache.writes(), &format!("zh||host|/big?n={}", copies - 1)).is_some(), "the newest stayed");
    // A page that would take too large a share is not kept at all, and pushes nothing out.
    let before = cache.bytes();
    put("zh||host|/huge".into(), MAX_ENTRY + 1);
    assert!(cache.get(&conn, cache.writes(), "zh||host|/huge").is_none());
    assert_eq!(cache.bytes(), before);
    // A page rendered again takes the place of its old copy: counted once.
    put("zh||host|/again".into(), 1000);
    let once = cache.bytes();
    put("zh||host|/again".into(), 1000);
    assert_eq!(cache.bytes(), once);
    cache.clear();
    assert_eq!(cache.bytes(), 0);
}

// ---- the protection layer's edges ----

const CHROME: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36";

/// A visitor's request as the protection layer sees it; `cross_site`: their browser makes it for another site's page.
fn visit(s: &cms_harness::shield::Shield, client: &str, path: &str, cross_site: bool) -> cms_harness::shield::Verdict {
    s.check(client, None, "GET", path, CHROME, Some(cms_harness::shield::BITS), cross_site, std::time::Instant::now())
}

#[test]
fn a_pages_static_files_do_not_use_up_the_visitors_requests() {
    use cms_harness::shield::{Config, Shield, Verdict};
    let s = Shield::default();
    let limit = Config::default().per_minute;
    // A few views of a page with a hundred stylesheets, scripts, images and fonts.
    for i in 0..3 * limit {
        let file = ["/assets/app.css", "/assets/app.js", "/img/logo.svg", "/img/hero.webp", "/fonts/body.woff2", "/shop/assets/index-4f2a.js"][i as usize % 6];
        assert_eq!(visit(&s, "1.1.1.1", file, false), Verdict::Pass, "static file {i}");
    }
    // Pages, API calls and functions still have the allowance, whole.
    for i in 0..limit {
        let path = ["/about", "/api/v1/content/news", "/shop/_fn/order"][i as usize % 3];
        assert_eq!(visit(&s, "1.1.1.1", path, false), Verdict::Pass, "request {i}");
    }
    assert_eq!(visit(&s, "1.1.1.1", "/api/v1/content/news", false), Verdict::Limited);
    assert_eq!(visit(&s, "1.1.1.1", "/shop/_fn/order", false), Verdict::Limited);
    // Static files are counted too, far more generously: ten times as many.
    let s = Shield::default();
    for _ in 0..10 * limit {
        assert_eq!(visit(&s, "2.2.2.2", "/assets/app.css", false), Verdict::Pass);
    }
    assert_eq!(visit(&s, "2.2.2.2", "/assets/app.css", false), Verdict::Limited);
    assert_eq!(visit(&s, "2.2.2.2", "/about", false), Verdict::Pass, "and going over there leaves pages alone");
    // What is data rather than a page's furniture stays in the ordinary count.
    let s = Shield::default();
    for _ in 0..limit {
        visit(&s, "3.3.3.3", "/sitemap.xml", false);
    }
    assert_eq!(visit(&s, "3.3.3.3", "/data.json", false), Verdict::Limited);
}

#[test]
fn a_probe_a_browser_makes_for_another_site_is_refused_without_shutting_the_visitor_out() {
    use cms_harness::shield::{Config, Shield, Verdict};
    let s = Shield::default();
    // <img src="https://this-site/.env"> on someone else's page.
    assert!(matches!(visit(&s, "1.1.1.1", "/.env", true), Verdict::Blocked(_)), "still refused");
    assert_eq!(visit(&s, "1.1.1.1", "/", false), Verdict::Pass, "the visitor is not shut out for it");
    // Asked for directly, or with nothing to say where from, it is a scanner's request as before.
    assert!(matches!(visit(&s, "2.2.2.2", "/.env", false), Verdict::Blocked(_)));
    assert!(matches!(visit(&s, "2.2.2.2", "/", false), Verdict::Blocked(_)));
    // Claiming to be cross-site buys a scanner nothing but the ordinary limit: every probe is refused and counted.
    let limit = Config::default().per_minute;
    for i in 2..limit {
        assert!(matches!(visit(&s, "1.1.1.1", "/wp-login.php", true), Verdict::Blocked(_)), "request {i}");
    }
    assert_eq!(visit(&s, "1.1.1.1", "/wp-login.php", true), Verdict::Limited);
    assert_eq!(visit(&s, "1.1.1.1", "/api/v1/content/news", false), Verdict::Limited);
}

#[test]
fn a_full_table_of_addresses_still_limits_a_new_one() {
    use cms_harness::shield::{Config, Shield, Verdict, MAX_CLIENTS};
    let s = Shield::default();
    for i in 0..MAX_CLIENTS {
        visit(&s, &format!("c{i}"), "/api/v1/content/news", false);
    }
    // A scanner among them was shut out: making room does not let it back in.
    assert!(matches!(visit(&s, "c7", "/.env", false), Verdict::Blocked(_)));
    let limit = Config::default().per_minute;
    for i in 0..limit {
        assert_eq!(visit(&s, "newcomer", "/api/v1/content/news", false), Verdict::Pass, "request {i}");
    }
    assert_eq!(visit(&s, "newcomer", "/api/v1/content/news", false), Verdict::Limited, "counted like anyone else");
    assert!(matches!(visit(&s, "c7", "/", false), Verdict::Blocked(_)));
}

/// A GET through the whole router: (status, headers, body as text).
async fn fetch(app: &Shared, path: &str, extra: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
    let mut req = Request::get(path).header(header::USER_AGENT, CHROME);
    for (k, v) in extra {
        req = req.header(*k, *v);
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

#[tokio::test]
async fn a_program_is_refused_in_json_and_a_browser_in_words() {
    let app = app();
    let limit = cms_harness::shield::Config::default().per_minute;
    for _ in 0..limit {
        fetch(&app, "/api/v1/content/news", &[]).await;
    }
    for path in ["/api/v1/content/news", "/shop/_fn/order"] {
        let (status, headers, body) = fetch(&app, path, &[]).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{path}");
        assert_eq!(headers[header::RETRY_AFTER], "60", "{path}");
        assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("application/json"), "{path}: {headers:?}");
        let said: Value = serde_json::from_str(&body).unwrap_or_else(|e| panic!("{path}: {e}: {body}"));
        assert!(said["error"].as_str().is_some_and(|e| e.contains("请求太频繁")), "{path}: {body}");
    }
    let (status, headers, body) = fetch(&app, "/about", &[]).await;
    assert_eq!((status, &headers[header::RETRY_AFTER]), (StatusCode::TOO_MANY_REQUESTS, &"60".parse().unwrap()));
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/plain") && body.contains("请求太频繁"), "a page's visitor reads words: {body}");

    // A client that was shut out: 403, in JSON on the API too.
    let app = common::app();
    assert_eq!(fetch(&app, "/.env", &[]).await.0, StatusCode::FORBIDDEN);
    let (status, headers, body) = fetch(&app, "/api/v1/content/news", &[]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("application/json") && serde_json::from_str::<Value>(&body).unwrap()["error"].is_string(), "{body}");
    // The bearer-key API stays open to a shut-out address with a valid key (its owner may be publishing from
    // there), slowed but not refused. Without one it is refused like the rest.
    assert_eq!(fetch(&app, "/mcp", &[]).await.0, StatusCode::FORBIDDEN);
    let k = format!("Bearer {}", key(&app, &[]));
    assert_ne!(fetch(&app, "/api/v1/tools", &[("authorization", &k)]).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_cross_site_probe_through_the_router_does_not_shut_the_visitor_out() {
    let app = app();
    assert_eq!(fetch(&app, "/.env", &[("sec-fetch-site", "cross-site"), ("sec-fetch-dest", "image")]).await.0, StatusCode::FORBIDDEN);
    assert_eq!(fetch(&app, "/", &[]).await.0, StatusCode::OK);
}

// ---- the builder's tools ----

#[tokio::test]
async fn a_member_who_may_not_read_a_collection_is_told_so_and_a_visitor_is_told_to_log_in() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "登录" }));
    ok(&app, &builder(), "create_collection", json!({ "name": "ledger", "title": "账本", "read": "private", "note": "x",
        "fields": [{ "name": "text", "title": "内容", "type": "text" }] }));
    ok(&app, &builder(), "create_record", json!({ "collection": "ledger", "data": { "text": "一笔" }, "note": "x" }));
    publish_all(&app);
    let (status, signed_up) = post_json(&app, "/api/v1/members/signup", None, json!({ "email": "m@example.com", "password": "long-enough-1", "session": "token" })).await;
    assert_eq!(status, StatusCode::OK, "{signed_up}");
    let member = signed_up["token"].as_str().unwrap();
    for path in ["/api/v1/content/ledger", "/api/v1/content/ledger/1"] {
        let (status, _, said) = get(&app, path, Some(member)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {said}");
        let said = said["error"].as_str().unwrap();
        assert!(said.contains("没有权限") && !said.contains("请登录"), "{said}");
        let (status, _, said) = get(&app, path, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {said}");
        assert!(said["error"].as_str().unwrap().contains("请登录"), "{said}");
    }
}

/// A live page's body, from a test that is not async.
fn live_page(app: &Shared, path: &str) -> String {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(fetch(app, path, &[])).2
}

fn site_file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "页面" }));
}

/// What a publish would be stopped for, or nothing.
fn publish_problems(app: &Shared) -> String {
    cms_harness::tools::call(app, &builder(), "publish", json!({ "note": "发布" })).err().unwrap_or_default()
}

#[test]
fn publishing_is_not_stopped_by_a_fragment_only_other_files_include() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({ "name": "products", "title": "产品", "read": "public", "note": "x",
        "fields": [{ "name": "title", "title": "名称", "type": "text" }, { "name": "price", "title": "价格", "type": "number" }] }));
    ok(&app, &builder(), "create_record", json!({ "collection": "products", "data": { "title": "鼓", "price": 1200 }, "note": "x" }));
    // On its own the card has no `p`: only the list that includes it gives it one.
    site_file(&app, "_card.html", "<li>{{ p.title }} {{ (p.price * 1)|money }}</li>");
    site_file(&app, "parts/row.html", "<tr><td>{{ (p.price * 1)|money }}</td></tr>");
    site_file(&app, "index.html", "<ul>{% for p in collection('products') %}{% include '_card.html' %}{% endfor %}</ul><table>{% for p in collection('products') %}{% include \"parts/row.html\" %}{% endfor %}</table>");
    assert_eq!(publish_problems(&app), "");
    assert!(live_page(&app, "/").contains("<li>鼓 ¥1,200"), "and the page that includes them works");
}

#[test]
fn publishing_is_not_stopped_by_a_members_page_drawn_without_a_member() {
    let app = app();
    ok(&app, &builder(), "set_member_login", json!({ "enabled": true, "note": "登录" }));
    ok(&app, &builder(), "set_end", json!({ "name": "club", "title": "会员中心", "enter": "members", "note": "只给会员" }));
    site_file(&app, "club/index.html", "<p>积分 {{ (member.points + 0)|number }}</p>");
    site_file(&app, "index.html", "<a href=\"/club/\">会员中心</a>");
    assert_eq!(publish_problems(&app), "");
}

#[test]
fn publishing_still_checks_every_page_a_visitor_can_reach() {
    let app = app();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "公开的端" }));
    site_file(&app, "index.html", "<p>首页</p>");
    site_file(&app, "shop/index.html", "<p>{{ (member.points + 0)|number }}</p>");
    let stopped = publish_problems(&app);
    assert!(stopped.contains("file:shop/index.html 上线后会出错"), "a page in an open surface is a visitor's page: {stopped}");
    site_file(&app, "shop/index.html", "<p>商店</p>");
    site_file(&app, "404.html", "<p>{{ (nothing + 1)|money }}</p>");
    let stopped = publish_problems(&app);
    assert!(stopped.contains("file:404.html 上线后会出错"), "{stopped}");
}

#[test]
fn a_detail_template_is_checked_as_a_records_page_or_not_at_all() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({ "name": "products", "title": "产品", "read": "public", "note": "x",
        "fields": [{ "name": "title", "title": "名称", "type": "text" }] }));
    ok(&app, &builder(), "create_collection", json!({ "name": "variants", "title": "规格", "read": "public", "note": "x",
        "fields": [{ "name": "name", "title": "名称", "type": "text" }, { "name": "product", "title": "产品", "type": "relation", "target": "products", "index": true }] }));
    site_file(&app, "index.html", "<p>首页</p>");
    site_file(&app, "products/_item.html", "<h1>{{ item.title }}</h1>{% for v in collection(\"variants\", filter={\"product\": item.id}) %}<i>{{ v.name }}</i>{% endfor %}");
    // No product yet: the template has no record to be the page of, and both checks say so the same way.
    let check = ok(&app, &builder(), "check_end", json!({ "end": "" }));
    assert_eq!(check["ok"], true, "{check}");
    assert_eq!(publish_problems(&app), "");
    // With a product it is drawn for that product.
    let id = ok(&app, &builder(), "create_record", json!({ "collection": "products", "data": { "title": "鼓" }, "note": "x" }))["id"].as_i64().unwrap();
    ok(&app, &builder(), "create_record", json!({ "collection": "variants", "data": { "name": "红色", "product": id }, "note": "x" }));
    assert_eq!(publish_problems(&app), "");
    assert!(live_page(&app, "/products/鼓").contains("<i>红色</i>"));
    // And a mistake in it is caught once there is a record to show.
    site_file(&app, "products/_item.html", "<h1>{{ item.title|money }}</h1>");
    assert!(publish_problems(&app).contains("file:products/_item.html 上线后会出错"));
}

/// A publish's check costs what a release moved, not the size of the site. The work is counted (the files it draws,
/// `site::Checked::drew`); the time is printed, never asserted.
#[test]
fn a_publish_check_draws_only_the_files_a_release_moved() {
    let app = pooled_app();
    site_file(&app, "layout.html", "<main>{% block main %}{% endblock %}</main>");
    // A fragment three of the pages include: pulled in, so not a page of its own.
    let fragment = "<i>f</i>";
    site_file(&app, "frag.html", fragment);
    for i in 0..40 {
        let include = if i < 3 { "{% include 'frag.html' %}" } else { "" };
        site_file(&app, &format!("p{i}.html"), &format!("{{% extends 'layout.html' %}}{{% block main %}}{i}{include}{{% endblock %}}"));
    }
    publish_all(&app);
    let sys = app.site();
    let conn = sys.conn();
    let check = |what: &str| {
        let mut problems = vec![];
        let t = std::time::Instant::now();
        let checked = cms_harness::site::check_live(&conn, &mut problems).unwrap();
        let drew = checked.drew();
        println!("{what}: drew {drew} files in {:?}", t.elapsed());
        assert!(problems.is_empty(), "{what}: {problems:?}");
        checked.keep();
        drew
    };
    assert_eq!(check("nothing moved since the publish"), 0);
    let page = "{% extends 'layout.html' %}{% block main %}<b>three</b>{% endblock %}";
    // A row holds a text file as a JSON string.
    conn.execute("UPDATE site_files SET published = ?1 WHERE path = 'p3.html'", [json!(page).to_string()]).unwrap();
    assert_eq!(check("one page changed"), 1);
    let layout = "<main>{% block main %}{% endblock %}</main><hr>";
    conn.execute("UPDATE site_files SET published = ?1 WHERE path = 'layout.html'", [json!(layout).to_string()]).unwrap();
    assert_eq!(check("the layout every page extends"), 40);
    assert_eq!(check("nothing moved since"), 0);
    // A setting goes live with every page drawn again, but for the three no page's drawing reads whole: a timer, a
    // routine, and the hand edits, of which a page reads only which elements of the files it draws are marked.
    let setting = |key: &str, doc: Value| {
        conn.execute("INSERT INTO options(key, published) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET published = excluded.published", [key.to_string(), doc.to_string()]).unwrap();
    };
    let edit = |doc: &Value, file: &str, src: &str, colour: &str| {
        let fp = cms_harness::canvas::fingerprint(src, &cms_harness::canvas::tags(src)[0]);
        cms_harness::canvas::set_style(doc, &format!("{file}#1"), &fp, None, "all", "color", Some(colour)).unwrap()
    };
    let drawn = |path: &str| {
        let ctx = json!({ "request": { "path": format!("/{path}"), "query": {} }, "member": null });
        cms_harness::site::render(&conn, std::path::Path::new(""), cms_harness::site::Mode::Live, path, ctx).unwrap().html
    };
    assert!(!drawn("p3.html").contains("data-hc="));
    let one = edit(&json!({}), "p3.html", page, "#ff0000");
    setting("canvas", one.clone());
    assert_eq!(check("a hand edit on one page"), 1);
    assert!(drawn("p3.html").contains("<b data-hc=\""), "{}", drawn("p3.html"));
    setting("canvas", edit(&one, "p3.html", page, "#00ff00"));
    assert_eq!(check("another look for the element already marked"), 0);
    // The fingerprint an edit follows decides which element is marked: another one is another drawing.
    let mut follows = one.clone();
    follows["els"]["p3.html#1"]["fp"] = json!("b||elsewhere");
    setting("canvas", follows);
    assert_eq!(check("the same element's edit following another fingerprint"), 1);
    assert!(!drawn("p3.html").contains("data-hc="), "no element has that fingerprint");
    setting("canvas", one.clone());
    assert_eq!(check("and back"), 1);
    setting("canvas", edit(&one, "frag.html", fragment, "#ff00ff"));
    assert_eq!(check("a hand edit on a fragment three pages include"), 3);
    let two = edit(&one, "layout.html", layout, "#0000ff");
    setting("canvas", two.clone());
    assert_eq!(check("a hand edit on the layout, the fragment's gone"), 40);
    setting("timers", json!([]));
    setting("routines", json!([]));
    assert_eq!(check("a timer and a routine"), 0);
    // A dry run keeps what it found of every file that read nothing it changed, by the same numbers.
    conn.execute("UPDATE site_files SET draft = ?1, draft_actor = 'builder', draft_note = 'x' WHERE path = 'p5.html'", [json!(page).to_string()]).unwrap();
    cms_harness::changes::dry_run_publish(&conn, &app.ledger().conn(), &builder(), None).unwrap();
    assert_eq!(check("a dry run of one page, rolled back"), 1);
    setting("canvas", cms_harness::canvas::without_file(&two, "p3.html"));
    assert_eq!(check("the hand edit of one page gone"), 1);
    setting("site_name", json!("另一个名字"));
    assert_eq!(check("any other setting"), 40);
    // One that leaves, taken off or its row gone, is a setting changed too.
    conn.execute("UPDATE options SET published = NULL WHERE key = 'site_name'", []).unwrap();
    assert_eq!(check("a setting taken off"), 40);
    setting("site_name", json!("又一个名字"));
    assert_eq!(check("and set again"), 40);
    conn.execute("DELETE FROM options WHERE key = 'site_name'", []).unwrap();
    assert_eq!(check("a setting's row gone"), 40);
    // Pages sent as they came (here: the whole site said to be) are marked the same way, each by its own file.
    setting("as_is", json!({ "": { "routes_itself": false } }));
    assert_eq!(check("the site said to have come as it is"), 40);
    assert!(drawn("p3.html").starts_with("{% extends"), "sent as it came: {}", drawn("p3.html"));
    setting("canvas", edit(&cms_harness::canvas::without_file(&two, "p3.html"), "p3.html", page, "#ff0000"));
    assert_eq!(check("a hand edit on one page that came as it is"), 1);
    assert!(drawn("p3.html").contains("<b data-hc=\""), "{}", drawn("p3.html"));
    assert_eq!(check("nothing moved since"), 0);
}

/// A publish draws again only the files whose reads a release moved (`site::Checked`), and stops for exactly what
/// drawing every file stops for. Two sites go through the same releases: one keeps what each check found, the other
/// forgets it before each. Their databases are files: a database in memory keeps nothing.
#[test]
fn a_publish_that_draws_only_what_changed_stops_for_what_drawing_everything_does() {
    let (warm, cold) = (pooled_app(), pooled_app());
    let both = |step: &dyn Fn(&Shared) -> Value| {
        let (w, c) = (step(&warm), step(&cold));
        assert_eq!(w, c);
        w
    };
    let publish = |want: &str| {
        let w = publish_problems(&warm);
        cms_harness::site::forget_checks(&cold.site().conn());
        assert_eq!(w, publish_problems(&cold), "{want}");
        assert!(if want.is_empty() { w.is_empty() } else { w.contains(want) }, "{want}: {w}");
    };
    let file = |path: &'static str, content: &'static str| move |app: &Shared| {
        site_file(app, path, content);
        Value::Null
    };
    both(&|app| {
        ok(app, &builder(), "set_member_login", json!({ "enabled": true, "note": "登录" }));
        ok(app, &builder(), "create_collection", json!({ "name": "news", "title": "新闻", "read": "public", "note": "x",
            "fields": [{ "name": "title", "title": "标题", "type": "text" }, { "name": "price", "title": "价格", "type": "number" }] }));
        ok(app, &builder(), "create_record", json!({ "collection": "news", "data": { "title": "一", "price": 1 }, "note": "x" }));
        site_file(app, "layout.html", "<main>{% block main %}{% endblock %}</main>");
        site_file(app, "a.html", "{% extends 'layout.html' %}{% block main %}A{% endblock %}");
        site_file(app, "frag.html", "<i>{{ (x + 1)|number }}</i>");
        site_file(app, "b.html", "{% set x = 1 %}{% include 'frag.html' %}");
        site_file(app, "dyn.html", "<b>dyn</b>");
        site_file(app, "c.html", "{% set n = 'dyn' ~ '.html' %}{% include n %}");
        site_file(app, "list.html", "{% for r in collection('news') %}{{ (r.price + 0)|money }}{% endfor %}");
        site_file(app, "news/_item.html", "<h1>{{ item.title }}</h1>");
        site_file(app, "_server/_fn/_lib.js", "export function two() { return 2; }");
        site_file(app, "_server/_fn/hello.js", "import { two } from \"./_lib.js\";\nexport default () => ({ n: two() });");
        Value::Null
    });
    publish("");
    // A layout, as each page that extends it draws it.
    both(&file("layout.html", "<main>{{ (nothing + 1)|money }}{% block main %}{% endblock %}</main>"));
    publish("file:a.html 上线后会出错");
    both(&file("layout.html", "<main class=\"m\">{% block main %}{% endblock %}</main>"));
    publish("");
    // A fragment deleted from under the page that includes it.
    both(&|app| ok(app, &builder(), "delete_site_file", json!({ "path": "frag.html", "note": "x" })));
    publish("file:b.html 上线后会出错");
    both(&file("frag.html", "<i class=\"f\">{{ (x + 1)|number }}</i>"));
    publish("");
    // One included by a name the page makes: drawing it is how the page is found to read it.
    both(&file("dyn.html", "<b>{{ (nothing + 1)|money }}</b>"));
    publish("file:c.html 上线后会出错");
    both(&file("dyn.html", "<b class=\"d\">dyn</b>"));
    publish("");
    // A record a page lists.
    let id = both(&|app| ok(app, &builder(), "create_record", json!({ "collection": "news", "data": { "title": "二" }, "note": "x" }))["id"].clone());
    publish("file:list.html 上线后会出错");
    both(&|app| ok(app, &builder(), "update_record", json!({ "id": id, "data": { "price": 2 }, "note": "x" })));
    publish("");
    // What a function imports, going live without the function that moved on from it.
    both(&file("_server/_fn/_lib.js", "export function two() { return 2; }\nexport function three() { return 3; }"));
    both(&file("_server/_fn/hello.js", "import { three } from \"./_lib.js\";\nexport default () => ({ n: three() });"));
    both(&file("_server/_fn/_lib.js", "export function three() { return 3; }"));
    let only = |app: &Shared| cms_harness::tools::call(app, &builder(), "publish", json!({ "note": "x", "targets": ["file:_server/_fn/_lib.js"] })).err().unwrap_or_default();
    let w = only(&warm);
    cms_harness::site::forget_checks(&cold.site().conn());
    assert_eq!(w, only(&cold));
    assert!(w.contains("file:_server/_fn/hello.js 上线后会出错"), "{w}");
    publish("");
    // A fragment whose only includer lets it go is a page of its own again.
    both(&file("b.html", "<p>b</p>"));
    publish("file:frag.html 上线后会出错");
    both(&file("b.html", "{% set x = 2 %}{% include 'frag.html' %}"));
    publish("");
    // A surface that opens: its pages become a visitor's.
    both(&|app| {
        ok(app, &builder(), "set_end", json!({ "name": "club", "title": "会员中心", "enter": "members", "note": "只给会员" }));
        site_file(app, "club/index.html", "<p>{{ (member.points + 0)|number }}</p>");
        Value::Null
    });
    publish("");
    both(&|app| ok(app, &builder(), "set_end", json!({ "name": "club", "title": "会员中心", "enter": "public", "note": "公开" })));
    publish("file:club/index.html 上线后会出错");
    both(&|app| ok(app, &builder(), "set_end", json!({ "name": "club", "title": "会员中心", "enter": "members", "note": "只给会员" })));
    publish("");
    // A record's address, which its collection's detail template gives it.
    both(&file("links.html", "{% for r in collection('news') %}{{ r.url|length }}{% endfor %}"));
    publish("");
    both(&|app| ok(app, &builder(), "delete_site_file", json!({ "path": "news/_item.html", "note": "x" })));
    publish("file:links.html 上线后会出错");
    both(&file("news/_item.html", "<h1 class=\"t\">{{ item.title }}</h1>"));
    publish("");
    // A detail template with no record to show, and then its first record.
    both(&|app| {
        ok(app, &builder(), "create_collection", json!({ "name": "items", "title": "物品", "read": "public", "note": "x", "fields": [{ "name": "title", "title": "名称", "type": "text" }] }));
        site_file(app, "items/_item.html", "<h1>{{ item.title|money }}</h1>");
        Value::Null
    });
    publish("");
    both(&|app| ok(app, &builder(), "create_record", json!({ "collection": "items", "data": { "title": "鼓" }, "note": "x" })));
    publish("file:items/_item.html 上线后会出错");
    both(&file("items/_item.html", "<h1>{{ item.title }}</h1>"));
    publish("");
    // Hand edits and a timer: settings that draw only the pages they touch. What is kept through them still stops
    // what drawing everything stops (the releases after these).
    both(&|app| {
        let sys = app.site();
        let conn = sys.conn();
        let src = cms_harness::site::file(&conn, cms_harness::site::Mode::Preview, "layout.html").unwrap().unwrap();
        let fp = cms_harness::canvas::fingerprint(&src, &cms_harness::canvas::tags(&src)[0]);
        let doc = cms_harness::canvas::set_style(&json!({}), "layout.html#1", &fp, None, "all", "color", Some("#ff0000")).unwrap();
        cms_harness::changes::save_draft(&conn, &builder(), &cms_harness::changes::Target::Setting(cms_harness::canvas::KEY.into()), &doc, "x").unwrap();
        Value::Null
    });
    publish("");
    // A dry run of hand edits (written into the file and taken out of the setting, all rolled back), then another
    // edit published: what the dry run kept is not taken for what the real release draws.
    let by_hand = |colour: &'static str, dry: bool| move |app: &Shared| {
        let sys = app.site();
        let conn = sys.conn();
        let src = cms_harness::site::file(&conn, cms_harness::site::Mode::Preview, "frag.html").unwrap().unwrap();
        let fp = cms_harness::canvas::fingerprint(&src, &cms_harness::canvas::tags(&src)[0]);
        let doc = cms_harness::canvas::set_style(&json!({}), "frag.html#1", &fp, None, "all", "color", Some(colour)).unwrap();
        cms_harness::changes::save_draft(&conn, &builder(), &cms_harness::changes::Target::Setting(cms_harness::canvas::KEY.into()), &doc, "x").unwrap();
        if dry {
            cms_harness::changes::dry_run_publish(&conn, &app.ledger().conn(), &builder(), None).unwrap();
        }
        Value::Null
    };
    both(&by_hand("#00ff00", true));
    both(&by_hand("#0000ff", false));
    publish("");
    both(&file("_fn/_jobs/tick.js", "export default () => ({});"));
    publish("");
    both(&|app| ok(app, &builder(), "set_timer", json!({ "name": "tick", "path": "/_fn/_jobs/tick", "every_minutes": 10, "note": "x" })));
    publish("");
    both(&file("frag.html", "<i class=\"f\">{{ (nothing + 1)|money }}</i>"));
    publish("file:b.html 上线后会出错");
    both(&file("frag.html", "<i class=\"g\">{{ (x + 1)|number }}</i>"));
    publish("");
    // A dry run is rolled back: what it drew under a draft is not taken for what a later, different draft draws.
    both(&|app| {
        site_file(app, "a.html", "{% extends 'layout.html' %}{% block main %}B{% endblock %}");
        cms_harness::changes::dry_run_publish(&app.site().conn(), &app.ledger().conn(), &builder(), None).unwrap();
        site_file(app, "a.html", "{% extends 'layout.html' %}{% block main %}{{ (nothing + 1)|money }}{% endblock %}");
        Value::Null
    });
    publish("file:a.html 上线后会出错");
    // A restore puts back a database whose counters count again from where they were.
    both(&file("a.html", "{% extends 'layout.html' %}{% block main %}C{% endblock %}"));
    publish("");
    let saved: Vec<Vec<u8>> = [&warm, &cold].iter().map(|app| {
        cms_harness::auth::create_admin(&app.ledger().conn(), "owner@test", "builder", Some("secret-pass")).unwrap();
        let mut out = std::io::Cursor::new(Vec::new());
        cms_harness::backup::export(&app.ledger().conn(), &app.conn(), &app.data_dir, &mut out).unwrap();
        out.into_inner()
    }).collect();
    both(&file("a.html", "{% extends 'layout.html' %}{% block main %}D{% endblock %}"));
    publish("");
    for (app, bytes) in [&warm, &cold].iter().zip(&saved) {
        cms_harness::backup::restore_live(app, std::io::Cursor::new(bytes)).unwrap();
    }
    both(&file("a.html", "{% extends 'layout.html' %}{% block main %}{{ (nothing + 2)|money }}{% endblock %}"));
    publish("file:a.html 上线后会出错");
    for app in [warm, cold] {
        let db: String = app.site().conn().query_row("SELECT file FROM pragma_database_list WHERE name = 'main'", [], |r| r.get(0)).unwrap();
        let _ = std::fs::remove_dir_all(&app.data_dir);
        let _ = std::path::Path::new(&db).parent().map(std::fs::remove_dir_all);
    }
}
