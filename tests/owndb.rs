//! A system's own database as runs share it: each run has a connection and a transaction of its own there, needs
//! no turn at the writer of the harness's database, loses nobody's update, and is stopped at its time limit even
//! while it waits for another run's lock. The same tests run against a database on a server when one is named:
//! `HC_TEST_PG_URL`, `HC_TEST_MYSQL_URL` (`tests/owndb_servers.rs`).
mod common;
use common::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// A back end over table `stock`: one item to count, notes, and the functions the tests call.
fn back_end(app: &cms_harness::Shared) {
    back_end_and(app, &[]);
}

/// `back_end`, with `more` functions besides.
fn back_end_and(app: &cms_harness::Shared, more: &[(&str, &str)]) {
    let b = builder();
    ok(app, &b, "write_site_file", json!({ "path": "_server/migrations/001-stock.sql", "content": "CREATE TABLE stock(id INTEGER PRIMARY KEY, qty INTEGER NOT NULL); INSERT INTO stock VALUES (1, 0); CREATE TABLE notes(id INTEGER PRIMARY KEY, text TEXT NOT NULL UNIQUE);", "note": "t" }));
    let fns = [
        // Read, then write what was read plus one: a lost update shows as a count short.
        ("count", "export default function (req) { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); if (req.query.w) sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); return { qty: r.qty } }"),
        ("note", "export default function (req) { sql.run('INSERT INTO notes(text) VALUES (?)', [req.query.t]); const seen = sql.one('SELECT count(*) AS n FROM notes WHERE text = ?', [req.query.t]).n; return { seen } }"),
        ("bulk", "export default function (req) { return sql.many('INSERT INTO notes(text) VALUES (?)', JSON.parse(req.query.rows)) }"),
        ("both", "export default function () { sql.run(\"INSERT INTO notes(text) VALUES ('kept')\"); db.create('posts', { title: 'not kept' }); return { ok: true } }"),
    ];
    let fns: Vec<(&str, &str)> = fns.iter().chain(more).copied().collect();
    for &(name, content) in &fns {
        ok(app, &b, "write_site_file", json!({ "path": format!("_server/_fn/{name}.js"), "content": content, "note": "t" }));
    }
    ok(app, &b, "create_collection", json!({ "name": "posts", "title": "Posts", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "t" }));
    // `sell`, `fill` and `pair` are given time to spare: a busy machine is not to stop them at the usual half second
    // before they come to what their tests watch.
    let time = |name: &str| if matches!(name, "sell" | "fill" | "pair") { 5000 } else { 500 };
    let routes: Vec<Value> = fns.iter().map(|(name, _)| json!({ "method": "GET", "path": format!("/api/{name}"), "fn": name, "time_ms": time(name) })).collect();
    write_routes(app, "site", &serde_json::to_string(&routes).unwrap());
    publish_all(app);
}

fn rows(app: &cms_harness::Shared, sql: &str) -> Value {
    ok(app, &builder(), "app_data", json!({ "sql": sql }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn runs_that_read_then_write_lose_no_update() {
    let app = pooled_app();
    back_end(&app);
    // Learnt as a function that only reads: its next runs begin without the write lock, side by side.
    let (status, _, body) = get(&app, "/api/count", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    // Now each of them writes what it read plus one, all at once: one that finds what it read changed by another
    // is run again from the start, with the lock taken first.
    let asks = (0..32).map(|_| get(&app, "/api/count?w=1", None));
    for (status, _, body) in futures_util::future::join_all(asks).await {
        assert_eq!(status.as_u16(), 200, "{body}");
    }
    assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 32, "no run's update is lost");
    let asks = (0..32).map(|_| get(&app, "/api/count?w=1", None));
    for (status, _, body) in futures_util::future::join_all(asks).await {
        assert_eq!(status.as_u16(), 200, "{body}");
    }
    assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 64);
    // Runs that were done again at the writer have not tied the function to it: with the writer held elsewhere it
    // still answers at once.
    let site = app.site();
    let held = tokio::task::spawn_blocking(move || {
        let w = site.conn();
        std::thread::sleep(Duration::from_millis(1500));
        drop(w);
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    let (status, _, body) = get(&app, "/api/count?w=1", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert!(started.elapsed() < Duration::from_millis(1000), "it did not wait for the writer: {:?}", started.elapsed());
    held.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_on_its_own_tables_needs_no_turn_at_the_harness_s_writer_and_reads_what_it_wrote() {
    let app = pooled_app();
    back_end(&app);
    let site = app.site();
    // The harness's writer is held elsewhere the whole time: a run that writes only its own tables goes on.
    let held = tokio::task::spawn_blocking({
        let site = site.clone();
        move || {
            let w = site.conn();
            std::thread::sleep(Duration::from_millis(1500));
            drop(w);
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    let (status, _, body) = get(&app, "/api/note?t=a", None).await;
    assert_eq!((status.as_u16(), body["seen"].as_i64()), (200, Some(1)), "{body}");
    assert!(started.elapsed() < Duration::from_millis(1000), "it did not wait for the writer: {:?}", started.elapsed());
    held.await.unwrap();
    assert_eq!(rows(&app, "SELECT text FROM notes"), json!([{ "text": "a" }]));
}

#[tokio::test]
async fn many_rows_go_in_one_call_all_or_none() {
    let app = pooled_app();
    back_end(&app);
    let (status, _, body) = get(&app, "/api/bulk?rows=%5B%5B%22a%22%5D%2C%5B%22b%22%5D%5D", None).await;
    assert_eq!((status.as_u16(), body["changes"].as_i64()), (200, Some(2)), "{body}");
    // The second row is refused (the text is taken): the first is undone with it, and the run fails.
    let (status, _, _) = get(&app, "/api/bulk?rows=%5B%5B%22c%22%5D%2C%5B%22a%22%5D%5D", None).await;
    assert_eq!(status.as_u16(), 500);
    assert_eq!(rows(&app, "SELECT text FROM notes ORDER BY text"), json!([{ "text": "a" }, { "text": "b" }]));
}

#[tokio::test]
async fn a_run_waiting_for_another_s_write_lock_stops_at_its_time_limit() {
    let app = pooled_app();
    back_end(&app);
    // Someone else holds the own database's write lock, and keeps it.
    let other = cms_harness::db::Connection::open(cms_harness::appdata::path(&app.data_dir, "site")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE; UPDATE stock SET qty = 7").unwrap();
    let started = Instant::now();
    let (status, _, _) = get(&app, "/api/note?t=waits", None).await;
    let took = started.elapsed();
    assert_eq!(status.as_u16(), 500);
    assert!(took < Duration::from_millis(1500), "stopped at the run's half second, not SQLite's five: {took:?}");
    let log = ok(&app, &builder(), "function_log", json!({}));
    assert!(log.to_string().contains("占着写"), "{log}");
    other.execute_batch("ROLLBACK").unwrap();
    let (status, _, _) = get(&app, "/api/note?t=then", None).await;
    assert_eq!(status.as_u16(), 200);
}

#[tokio::test]
async fn when_the_harness_s_commit_fails_after_the_own_database_s_what_was_kept_is_said() {
    let app = pooled_app();
    back_end(&app);
    // A seam: the harness's database refuses to commit any new record (a deferred rule checked at the end).
    let other = another_server(&app).expect("a file");
    other
        .execute_batch(
            "CREATE TABLE t_parent(id INTEGER PRIMARY KEY);
             CREATE TABLE t_fail(x INTEGER REFERENCES t_parent(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER t_fail AFTER INSERT ON records BEGIN INSERT INTO t_fail VALUES (1); END;",
        )
        .unwrap();
    let (status, _, _) = get(&app, "/api/both", None).await;
    assert_eq!(status.as_u16(), 500);
    // The own database committed first and keeps its row; the record did not go in; the log says both.
    assert_eq!(rows(&app, "SELECT text FROM notes"), json!([{ "text": "kept" }]));
    let posts = ok(&app, &builder(), "query_records", json!({ "collection": "posts" }));
    assert!(!posts.to_string().contains("not kept"), "{posts}");
    let log = ok(&app, &builder(), "function_log", json!({}));
    assert!(log.to_string().contains("已经存下了"), "{log}");
}

/// Addresses with a password (`marker-secret`) and a user name in them, on every kind: well written, with a
/// parameter the driver does not take or a value it cannot read, with an `@`, `/`, `?` or `#` left unescaped in the
/// password, with no scheme, and with a scheme mistyped.
fn leaky_addresses() -> Vec<String> {
    let mut urls: Vec<String> = ["", "?sslmode=bogus&x=marker-secret", "?bogus=marker-secret", "?tcp_keepalive_time_ms=marker-secret"]
        .iter()
        .flat_map(|q| ["postgres", "mysql"].map(|kind| format!("{kind}://leaky-user:marker-secret@127.0.0.1:1/leaky-db{q}")))
        .collect();
    for kind in ["postgres", "mysql"] {
        urls.extend(['@', '/', '?', '#'].map(|c| format!("{kind}://leaky-user:marker{c}secret@127.0.0.1:1/leaky-db")));
    }
    urls.extend(["leaky-user:marker-secret@127.0.0.1:1/leaky-db".into(), "postgress://leaky-user:marker-secret@127.0.0.1:1/leaky-db".into()]);
    urls
}

/// No part of the address in what the admin, a page or the model is told, and no part of the password in the
/// server's log (stderr), which may name the host, the database and the user. The log is read from a run of this
/// same test in a process of its own: in this one the test harness keeps it.
#[test]
fn a_database_that_cannot_be_reached_is_said_without_its_address_and_the_log_holds_no_part_of_its_password() {
    if std::env::var_os("HC_TEST_ONLY_CONNECT").is_some() {
        for url in leaky_addresses() {
            let _ = cms_harness::owndb::connect(&url, "site");
        }
        return;
    }
    for url in leaky_addresses() {
        let said = cms_harness::owndb::connect(&url, "site").err().expect("nothing listens there");
        assert!(said.contains("HC_SYSTEM_DB_SITE"), "{said}");
        for secret in ["marker", "secret", "leaky-user", "leaky-db", "127.0.0.1"] {
            assert!(!said.contains(secret), "{url}: {said}");
        }
    }
    let me = "a_database_that_cannot_be_reached_is_said_without_its_address_and_the_log_holds_no_part_of_its_password";
    let out = std::process::Command::new(std::env::current_exe().unwrap()).args([me, "--exact", "--nocapture"]).env("HC_TEST_ONLY_CONNECT", "1").output().unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    assert!(log.contains("connecting to its Postgres database") && log.contains("connecting to its MySQL database"), "{log}");
    assert!(!log.contains("marker") && !log.contains("secret"), "{log}");
}

/// A service on this machine, registered as `out`: `/v1/slow` answers after 1.5 s, anything else at once.
async fn service(app: &cms_harness::Shared) {
    std::env::set_var("HC_FETCH_ALLOW_PRIVATE", "1");
    let answer = |req: axum::extract::Request| async move {
        if req.uri().path() == "/v1/slow" {
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from("{}")).unwrap()
    };
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", tcp.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(tcp, axum::Router::new().fallback(answer)).await.unwrap() });
    let form = cms_harness::services::Form { name: "out".into(), base, auth: "none".into(), ..Default::default() };
    cms_harness::services::save(&app.conn(), &app.data_dir, &form).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_waiting_for_a_service_holds_no_lock_on_its_own_tables() {
    let app = pooled_app();
    service(&app).await;
    back_end_and(&app, &[("svc", "export default function () { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); services.call('out', '/slow'); sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 1]); return { qty: r.qty } }")]);
    let a = app.clone();
    let waiting = tokio::spawn(async move { get(&a, "/api/svc", None).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    // While it waits for the service, a run that writes the same tables goes on.
    let started = Instant::now();
    let (status, _, body) = get(&app, "/api/note?t=a", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert!(started.elapsed() < Duration::from_millis(400), "it waited: {:?}", started.elapsed());
    let (status, _, body) = waiting.await.unwrap();
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_holding_a_write_on_its_own_tables_waits_for_the_writer_no_longer_than_its_time() {
    let app = pooled_app();
    service(&app).await;
    back_end_and(&app, &[("svcw", "export default function () { services.call('out', '/fast'); sql.run(\"INSERT INTO notes(text) VALUES ('w')\"); db.create('posts', { title: 'p' }); return { ok: true } }")]);
    // The harness's writer is held for two seconds; a run holding a write on its own tables comes to wait for it.
    let site = app.site();
    let (held, hold) = std::sync::mpsc::channel::<()>();
    let holder = tokio::task::spawn_blocking(move || {
        let _w = site.conn();
        held.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(2000));
    });
    hold.recv().unwrap();
    let a = app.clone();
    let waiting = tokio::spawn(async move { get(&a, "/api/svcw", None).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    // It gave up at its time, letting its own tables go: another run writes them.
    let (status, _, body) = get(&app, "/api/note?t=b", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    let (status, _, _) = waiting.await.unwrap();
    assert_eq!(status.as_u16(), 500);
    holder.await.unwrap();
    assert_eq!(rows(&app, "SELECT text FROM notes"), json!([{ "text": "b" }]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn what_a_run_read_before_a_wait_may_change_meanwhile_and_a_conditional_write_sees_it() {
    let app = pooled_app();
    service(&app).await;
    back_end_and(
        &app,
        &[
            ("buy", "export default function () { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); services.call('out', '/slow'); const again = sql.one('SELECT qty FROM stock WHERE id = 1'); const sold = sql.run('UPDATE stock SET qty = qty - 1 WHERE id = 1 AND qty >= 1'); return { read: r.qty, again: again.qty, changes: sold.changes } }"),
            ("set", "export default function (req) { sql.run('UPDATE stock SET qty = ? WHERE id = 1', [Number(req.query.q)]); return { ok: true } }"),
        ],
    );
    assert_eq!(get(&app, "/api/set?q=1", None).await.0.as_u16(), 200);
    let a = app.clone();
    let buying = tokio::spawn(async move { get(&a, "/api/buy", None).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    // While it waits for the service, another run sells the last one.
    let (status, _, body) = get(&app, "/api/set?q=0", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    // After the wait it reads what is there now, and the write that checks finds nothing left to sell: as the
    // rules for functions say.
    let (status, _, body) = buying.await.unwrap();
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(body, json!({ "read": 1, "again": 0, "changes": 0 }));
    assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 0);
    // The rule, as whoever writes functions is told it.
    let guide = cms_harness::chat::guide();
    assert!(guide.contains("之前用 sql 读到的东西不再替你守着") && guide.contains("AND qty >= 1"), "{guide}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_at_the_writer_that_only_reads_its_own_tables_takes_no_write_lock_there() {
    let app = pooled_app();
    back_end_and(&app, &[("look", "export default function () { const r = sql.one('SELECT qty FROM stock WHERE id = 1'); const t = Date.now(); while (Date.now() - t < 450) {} db.create('posts', { title: 'seen' }); return r }")]);
    // Learnt as one that writes the harness's data (it runs at the writer) and only reads its own tables.
    assert_eq!(get(&app, "/api/look", None).await.0.as_u16(), 200);
    let a = app.clone();
    let looking = tokio::spawn(async move { get(&a, "/api/look", None).await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    // Meanwhile a run writes those tables without waiting for it.
    let started = Instant::now();
    let (status, _, body) = get(&app, "/api/note?t=a", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert!(started.elapsed() < Duration::from_millis(200), "it waited: {:?}", started.elapsed());
    assert_eq!(looking.await.unwrap().0.as_u16(), 200);
}

/// Files named as the harness names its copies, and others beside them that are not its own.
fn names_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).map(|d| d.flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    names.sort();
    names
}

#[tokio::test]
async fn copies_made_before_migrations_keep_to_the_newest_and_leave_everything_else() {
    let app = pooled_app();
    back_end(&app);
    let dir = app.data_dir.join("backups");
    std::fs::create_dir_all(&dir).unwrap();
    let older = ["before-migration-site-app-20200101-000001.db", "before-migration-site-app-20200101-000002.db", "before-migration-site-app-20200101-000003.db", "before-migration-site-app-20200101-000004.db"];
    // An operator's own, beside them: never touched.
    let theirs = ["my-snapshot.db", "before-migration-site-app-mine.db", "before-migration-site-app-20200101-000001.db.bak", "before-migration-other-app-20200101-000001.db"];
    for f in older.iter().chain(&theirs) {
        std::fs::write(dir.join(f), b"x").unwrap();
    }
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-extra.sql", "content": "ALTER TABLE notes ADD COLUMN extra TEXT;", "note": "t" }));
    publish_all(&app);
    // The copy is made just after the publish: the newest three are kept.
    let ours = |names: &[String]| names.iter().filter(|n| n.starts_with("before-migration-site-app-20") && n.ends_with(".db")).cloned().collect::<Vec<_>>();
    let started = Instant::now();
    while !ours(&names_in(&dir)).iter().any(|n| !n.starts_with("before-migration-site-app-2020")) || ours(&names_in(&dir)).len() > 3 {
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", names_in(&dir));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let names = names_in(&dir);
    let kept = ours(&names);
    assert_eq!(kept.len(), 3, "{names:?}");
    assert_eq!(&kept[..2], &older[2..], "{names:?}");
    for f in theirs {
        assert!(names.contains(&f.to_string()), "{f} is the operator's: {names:?}");
    }
    // The copy is the data as it was before the migration.
    let copy = cms_harness::db::Connection::open(dir.join(&kept[2])).unwrap();
    assert_eq!(copy.columns("notes").unwrap(), vec!["id", "text"]);
}

#[tokio::test]
async fn what_a_stop_left_of_a_system_s_copies_is_removed_by_the_server_as_it_starts_and_by_nothing_else() {
    let app = pooled_app();
    back_end(&app);
    let home = app.data_dir.clone();
    let folder = cms_harness::appdata::path(&home, "site").parent().unwrap().to_path_buf();
    let left = ["app.preview-0123456789abcdef.db", "app.preview-0123456789abcdef.db-wal", "app.preview-0123456789abcdef.db-shm"];
    let theirs = ["app.preview-mine.db", "app.preview-0123456789abcdeg.db", "app.db.bak"];
    for f in left.iter().chain(&theirs) {
        std::fs::write(folder.join(f), b"x").unwrap();
    }
    let backups = home.join("backups");
    std::fs::create_dir_all(&backups).unwrap();
    std::fs::write(backups.join("before-migration-site-app-20200101-000001.db.part"), b"x").unwrap();
    std::fs::write(backups.join("before-migration-site-app-20200101-000001.db.part-journal"), b"x").unwrap();
    std::fs::write(backups.join("notes.part"), b"x").unwrap();
    // A second harness on the same folder (a command beside the server) removes nothing: what it would remove may
    // be in use there.
    let again = cms_harness::App::new(another_ledger(&app).unwrap(), cms_harness::store::setup(another_server(&app).unwrap()).unwrap(), home.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
    let names = names_in(&folder);
    for f in left {
        assert!(names.contains(&f.to_string()), "{f}: {names:?}");
    }
    assert_eq!(names_in(&backups).len(), 3);
    // The server that holds the folder, as it starts, does.
    cms_harness::systems::starting(&again);
    drop(again);
    let names = names_in(&folder);
    for f in left {
        assert!(!names.contains(&f.to_string()), "{f}: {names:?}");
    }
    for f in theirs {
        assert!(names.contains(&f.to_string()), "{f}: {names:?}");
    }
    assert_eq!(names_in(&backups), vec!["notes.part"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_publish_s_copy_of_the_data_holds_up_no_write() {
    let app = pooled_app();
    back_end(&app);
    // Data enough that copying it takes a while.
    let file = cms_harness::appdata::path(&app.data_dir, "site");
    let own = cms_harness::db::Connection::open(&file).unwrap();
    own.execute_batch("CREATE TABLE big(b BLOB); INSERT INTO big SELECT randomblob(10000) FROM (WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000) SELECT i FROM n);").unwrap();
    drop(own);
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-extra.sql", "content": "ALTER TABLE notes ADD COLUMN extra TEXT;", "note": "t" }));
    let a = app.clone();
    let publishing = tokio::task::spawn_blocking(move || publish_all(&a));
    // Runs that write the system's own tables meanwhile each go through in their time, none held up by the copy.
    let mut slowest = Duration::ZERO;
    for i in 0..30 {
        let started = Instant::now();
        let (status, _, body) = get(&app, &format!("/api/note?t=n{i}"), None).await;
        assert_eq!(status.as_u16(), 200, "{i}: {body}");
        slowest = slowest.max(started.elapsed());
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    publishing.await.unwrap();
    // A write takes a few milliseconds here; one that waited for the copy took some hundreds when this was measured.
    assert!(slowest < Duration::from_millis(150), "{slowest:?}");
    // Kept after the publish, while the copy may still be made: it is not in the copy.
    let (status, _, body) = get(&app, "/api/note?t=after", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    let backups = app.data_dir.join("backups");
    let started = Instant::now();
    let copy = loop {
        if let Some(f) = names_in(&backups).into_iter().find(|n| n.ends_with(".db")) {
            break backups.join(f);
        }
        assert!(started.elapsed() < Duration::from_secs(30), "no copy");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let copy = cms_harness::db::Connection::open(&copy).unwrap();
    assert_eq!(copy.columns("notes").unwrap(), vec!["id", "text"], "the data as the migration found it");
    assert_eq!(copy.query_row("SELECT count(*) FROM big", [], |r| r.get::<_, i64>(0)).unwrap(), 20000);
    assert_eq!(copy.query_row("SELECT count(*) FROM notes WHERE text = 'after'", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    let _ = std::fs::remove_dir_all(&app.data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn the_log_of_a_system_s_own_data_stays_short_under_readers_that_never_all_stop() {
    let app = pooled_app();
    back_end_and(&app, &[("fill", "export default function () { sql.run('DELETE FROM blobs'); sql.run('INSERT INTO blobs SELECT randomblob(100000) FROM (WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20) SELECT i FROM n)'); return {} }")]);
    let file = cms_harness::appdata::path(&app.data_dir, "site");
    cms_harness::db::Connection::open(&file).unwrap().execute_batch("CREATE TABLE blobs(b BLOB)").unwrap();
    // Two readers, each in a read for a moment and out for less, taking turns: never both out at once.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let readers: Vec<_> = [0u64, 12]
        .into_iter()
        .map(|offset| {
            let (file, stop) = (file.clone(), stop.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(offset));
                let c = cms_harness::db::Connection::open(&file).unwrap();
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    c.execute_batch("BEGIN").unwrap();
                    let _: i64 = c.query_row("SELECT count(*) FROM blobs", [], |r| r.get(0)).unwrap();
                    std::thread::sleep(Duration::from_millis(20));
                    c.execute_batch("COMMIT").unwrap();
                    std::thread::sleep(Duration::from_millis(4));
                }
            })
        })
        .collect();
    // Two megabytes written each time, sixty times. The log is held under its limit (16 MB) and a quarter of it
    // with a fill's writes for each wait that finds the readers still in it (`Connection::trim_log`): at no time
    // near forty, unless five waits running find them so.
    let log = || std::fs::metadata(format!("{}-wal", file.display())).map_or(0, |m| m.len());
    let mut most = 0;
    for _ in 0..60 {
        let (status, _, body) = get(&app, "/api/fill", None).await;
        assert_eq!(status.as_u16(), 200, "{body}");
        most = most.max(log());
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    readers.into_iter().for_each(|r| r.join().unwrap());
    assert!(most < 40 << 20, "the log reached {} MB", most >> 20);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_that_called_a_service_reads_with_the_write_lock_so_no_other_write_fails_it() {
    let app = pooled_app();
    service(&app).await;
    let sell = "export default function (req) { if (req.query.w) services.call('out', '/fast'); const r = sql.one('SELECT qty FROM stock WHERE id = 1'); if (req.query.w) sql.run('UPDATE stock SET qty = ? WHERE id = 1', [r.qty + 10]); return { qty: r.qty } }";
    back_end_and(&app, &[("sell", sell)]);
    // Learnt as a function that only reads: its runs begin without the write lock.
    assert_eq!(get(&app, "/api/sell", None).await.0.as_u16(), 200);
    // Another writer is at work on the same table, and stays until the test says: a run that has read and written
    // nothing cannot be held between the two (any wait lets its lock go, `Own::pause`), so the other writer is held.
    let file = cms_harness::appdata::path(&app.data_dir, "site");
    let other = cms_harness::db::Connection::open(&file).unwrap();
    other.execute_batch("BEGIN IMMEDIATE; UPDATE stock SET qty = 1 WHERE id = 1").unwrap();
    // This run calls a service, then reads and writes: it cannot be run again, the service would be asked twice.
    // So it reads with the write lock taken first, and waits for the other writer, here until its time (5 s) is up.
    // Without the lock it would read at once, and its write would then find the table changed under it.
    let (status, _, body) = get(&app, "/api/sell?w=1", None).await;
    assert_eq!(status.as_u16(), 500, "{body}");
    let log = ok(&app, &builder(), "function_log", json!({})).to_string();
    assert!(log.contains("一直被别的运行占着写"), "{log}");
    // The other writer done, the run reads what it wrote, and both writes are kept.
    other.execute_batch("COMMIT").unwrap();
    let (status, _, body) = get(&app, "/api/sell?w=1", None).await;
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(rows(&app, "SELECT qty FROM stock")[0]["qty"], 11, "neither write is lost");
}

/// On SQLite nothing asks after a commit later (`appdata::settle`): a run that writes the harness's data and its
/// own leaves no row behind to say which, and the rows a server of 0.6 in development left are taken away.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn runs_that_write_both_halves_on_sqlite_leave_no_row_of_their_commits() {
    let app = pooled_app();
    back_end_and(&app, &[("pair", "export default function (req) { sql.run('INSERT INTO notes(text) VALUES (?)', [req.query.t]); db.create('posts', { title: req.query.t }); return {} }")]);
    // A thousand calls in a moment from one address, which the shield would slow.
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    for batch in 0..100 {
        let urls: Vec<String> = (0..10).map(|i| format!("/api/pair?t=n{batch}-{i}")).collect();
        for (status, _, body) in futures_util::future::join_all(urls.iter().map(|u| get(&app, u, None))).await {
            assert_eq!(status.as_u16(), 200, "{body}");
        }
    }
    assert_eq!(rows(&app, "SELECT count(*) AS n FROM notes")[0]["n"], 1000);
    let site = app.site();
    let count = || site.conn().query_row("SELECT count(*) FROM own_commits", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count(), 0);
    site.conn().execute_batch("INSERT INTO own_commits(id) VALUES ('a'), ('b'), ('c')").unwrap();
    assert_eq!(cms_harness::appdata::settle(&site), Ok((0, false)));
    assert_eq!(count(), 0);
}

/// A server that takes connections and never answers: each connection's thread is left waiting on it, and a run
/// that comes once there are too many is told so instead of leaving one more.
#[test]
fn threads_toward_a_server_that_never_answers_stop_at_a_bound() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("postgres://u:p@{}/d", listener.local_addr().unwrap());
    let held = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let keep = held.clone();
    std::thread::spawn(move || listener.incoming().flatten().for_each(|s| keep.lock().unwrap().push(s)));
    let mut said = String::new();
    for _ in 0..300 {
        match cms_harness::owndb::connect_until(&url, "silent-many", Some(Instant::now() + Duration::from_millis(5))) {
            Err(e) if e.contains("先不开了") => {
                said = e;
                break;
            }
            Err(_) => {}
            Ok(_) => panic!("a server that says nothing was taken as connected"),
        }
    }
    assert!(said.contains("256 个"), "{said}");
    // Their sockets closed, the threads end.
    held.lock().unwrap().clear();
}
