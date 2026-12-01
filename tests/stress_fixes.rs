//! What the stress and capability tests found: writes and lists that slowed as a collection grew, the database
//! under a second writer, who can read the data directory, login lockouts, the page cache's size, the protection
//! layer's edges, and the publish check's false alarms.

mod common;

use axum::http::{header, HeaderMap, Request, StatusCode};
use cms_harness::auth::Scope;
use cms_harness::db::{params, params_from_iter, Connection, Engine, Params};
use cms_harness::{routes, Shared};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// The query plan of `sql`, one step a line, as the engine tells it. Each has its own words, so what is asked of
/// a plan is written once for each: SQLite says what a step looks up by, Postgres which index it reads.
fn plan(conn: &Connection, sql: &str, params: impl Params) -> String {
    let (explain, column) = match conn.engine() {
        Engine::Sqlite => ("EXPLAIN QUERY PLAN", 3),
        Engine::Postgres => {
            // A table this small is read whole unless Postgres is told not to: with that priced out, a
            // `Seq Scan` left in a plan is one no index could have taken the place of.
            conn.execute_batch("SET enable_seqscan = off").unwrap();
            ("EXPLAIN", 0)
        }
    };
    let mut st = conn.prepare(&format!("{explain} {sql}")).unwrap();
    let steps: Vec<String> = st.query_map(params, |r| r.get::<_, String>(column)).unwrap().map(Result::unwrap).collect();
    steps.join("\n")
}

// ---- writes do not slow down as a collection grows ----

#[test]
fn whether_a_slug_is_taken_is_an_index_lookup() {
    let app = app();
    let conn = app.conn();
    let plan = plan(&conn, routes::TAKEN_SQL, params!["news", 1, "x"]);
    if conn.engine() == Engine::Postgres {
        assert!(!plan.contains("Seq Scan"), "a table is read whole:\n{plan}");
        for index in ["records_slug", "records_draft_slug", "url_history_pkey"] {
            assert!(plan.contains(&format!(" {index} ")), "{index} is not read:\n{plan}");
        }
        return;
    }
    for step in plan.lines().filter(|l| l.contains("records") || l.contains("url_history")) {
        assert!(step.starts_with("SEARCH") && (step.contains("(collection=? AND slug=?)") || step.contains("(collection=? AND draft_slug=?)")), "not a lookup by slug: {step}\n{plan}");
    }
    assert!(plan.contains("draft_slug=?"), "{plan}");
}

#[test]
fn a_database_from_before_gets_the_new_indexes_when_it_is_opened() {
    let path = std::env::temp_dir().join(format!("cms-harness-old-indexes-{}.db", std::process::id()));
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
        for (sql, index) in cms_harness::changes::unique_sql(conn.engine(), "news", def.field("slug").unwrap(), live_only).iter().zip(["hc:news:slug", "hc:news:slug:draft"]) {
            let plan = plan(&conn, sql, params!["x", 1]);
            match conn.engine() {
                Engine::Sqlite => assert!(plan.lines().all(|step| step.starts_with(&format!("SEARCH records USING INDEX {index} "))), "{sql}\n{plan}"),
                Engine::Postgres => assert!(plan.contains(&format!(" \"{index}\" ")) && !plan.contains("Seq Scan"), "{sql}\n{plan}"),
            }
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
    [cms_harness::query::live_count_sql(conn.engine(), &def, &q), cms_harness::query::live_sql(conn.engine(), &def, &q)]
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
    // pins a list to. Postgres takes no such hint and picks by its own count of the rows (with a handful, any
    // index will do), so one thing is asked of it: a filtered list can be counted in the field's index.
    if app.conn().engine() == Engine::Postgres {
        let conn = app.conn();
        let [count, _] = list_sql(&conn, &[("tag", "公司")]);
        let plan = plan(&conn, &count.0, params_from_iter(&count.1));
        assert!(plan.contains(" \"hc:news:tag\" ") && !plan.contains("Seq Scan"), "{plan}");
        return;
    }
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
    let dir = std::env::temp_dir().join(format!("cms-harness-stress-{:016x}", rand::random::<u64>()));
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

/// Postgres's (runs when `HC_TEST_DATABASE_URL` is set): there is no one write lock, and what two writers can
/// both want is a row. Another server holds the counters every live write bumps: the write waits for them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_postgres_a_write_waits_for_the_rows_another_writer_holds() {
    let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") else { return };
    // One schema both open, as servers given one address open one database.
    let helper = Connection::open_scratch(&url).unwrap();
    let schema = format!("hc_shared_{:016x}", rand::random::<u64>());
    helper.execute_batch(&format!("CREATE SCHEMA {schema}")).unwrap();
    let shared = format!("{url}{}options=-c%20search_path%3D{schema}", if url.contains('?') { '&' } else { '?' });
    let dir = data_dir();
    let app = app_on(cms_harness::store::open(&shared).unwrap(), &dir);
    writes_wait(&app, || another_writer(&shared, "BEGIN; UPDATE epochs SET n = n + 1;")).await;
    drop(app);
    helper.execute_batch(&format!("DROP SCHEMA {schema} CASCADE")).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn only_the_owner_can_read_the_database_the_uploads_and_a_backup() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())).permissions().mode() & 0o777;
    // On the engine the other tests run on. Only SQLite's database is a file here; the uploads and the backups
    // are files on both.
    let (app, dir) = match std::env::var("HC_TEST_DATABASE_URL") {
        Ok(_) => {
            let dir = data_dir();
            (app_on(store(), &dir), dir)
        }
        Err(_) => file_app(),
    };
    assert_eq!(mode(&dir), 0o700, "the data directory");
    news(&app);
    if app.conn().engine() == Engine::Sqlite {
        for name in ["harness.db", "harness.db-wal", "harness.db-shm"] {
            assert_eq!(mode(&dir.join(name)), 0o600, "{name}");
        }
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
        // Guessing stays limited: that address has had its five tries, whatever email it turns to.
        assert_eq!(wrong_admin_password(&conn, "a@test", stranger).unwrap_err(), session::LOCKED);
        assert_eq!(wrong_admin_password(&conn, "other@test", stranger).unwrap_err(), session::LOCKED);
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
    assert!(cache.get(&conn, "zh||host|/big?n=0").is_none(), "the oldest went");
    assert!(cache.get(&conn, &format!("zh||host|/big?n={}", copies - 1)).is_some(), "the newest stayed");
    // A page that would take too large a share is not kept at all, and pushes nothing out.
    let before = cache.bytes();
    put("zh||host|/huge".into(), MAX_ENTRY + 1);
    assert!(cache.get(&conn, "zh||host|/huge").is_none());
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
    s.check(client, "GET", path, CHROME, Some(cms_harness::shield::BITS), cross_site, std::time::Instant::now())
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
    // The bearer-key API answers nothing without a valid key: a shut-out address keeps it (its owner may be
    // publishing from there), slowed but not refused.
    assert_ne!(fetch(&app, "/mcp", &[]).await.0, StatusCode::FORBIDDEN);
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
