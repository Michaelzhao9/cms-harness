//! Findings of the review of a system's own database (rounds 3b to 3d) that need a server: each kind the
//! environment names a test database for (`HC_TEST_PG_URL`, `HC_TEST_MYSQL_URL`; nothing is run without one).
//! Every test empties that database first, so name one nobody else uses. The tests take turns: the system's address
//! is the process's environment.
mod common;
use cms_harness::owndb::{self, Begin, Driver, Want};
use common::*;
use serde_json::json;
use std::time::{Duration, Instant};

static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// `appdata::MIGRATING`, written here so that the tests build on the code from before it too.
const MIGRATING: Duration = Duration::from_secs(60);

struct Kind {
    name: &'static str,
    url: String,
    /// Empties the database.
    reset: &'static str,
}

fn kinds() -> Vec<Kind> {
    let mut out = vec![];
    if let Ok(url) = std::env::var("HC_TEST_PG_URL") {
        out.push(Kind { name: "Postgres", url, reset: "DROP SCHEMA public CASCADE; CREATE SCHEMA public;" });
    }
    if let Ok(url) = std::env::var("HC_TEST_MYSQL_URL") {
        out.push(Kind { name: "MySQL", url, reset: "DROP TABLE IF EXISTS t, c, _hc_migrations, _hc_history, _hc_commits" });
    }
    if out.is_empty() {
        eprintln!("no server database named (HC_TEST_PG_URL, HC_TEST_MYSQL_URL): nothing run");
    }
    out
}

/// A fresh app whose system's own database is `kind`'s, emptied, with table `t` and a function that reads it
/// (`GET /api/n`, half a second) published.
fn on(kind: &Kind) -> cms_harness::Shared {
    std::env::set_var("HC_SYSTEM_DB_SITE", &kind.url);
    owndb::connect(&kind.url, "site").unwrap().batch(kind.reset).unwrap();
    let app = pooled_app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-t.sql", "content": "CREATE TABLE t(id INTEGER PRIMARY KEY)", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/n.js", "content": "export default function () { return sql.one('SELECT count(*) AS n FROM t') }", "note": "t" }));
    write_routes(&app, "site", r#"[{"method": "GET", "path": "/api/n", "fn": "n", "time_ms": 500}]"#);
    publish_all(&app);
    app
}

/// Drafts a migration that changes `t`.
fn draft_change(app: &cms_harness::Shared) {
    ok(app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-c.sql", "content": "ALTER TABLE t ADD COLUMN c INTEGER", "note": "t" }));
}

/// Another session on the server that has read `t` in a transaction it keeps open (a long report, a dump, a
/// `BEGIN` left in a console): a change to the table waits for it, on the server, with no end of its own.
fn hold(kind: &Kind) -> Box<dyn Driver> {
    let mut db = owndb::connect(&kind.url, "site").unwrap();
    db.begin(Begin::Write).unwrap();
    db.run("SELECT count(*) AS n FROM t", &[], Want::All).unwrap();
    db
}

/// Whether `t` has column `c`.
fn changed(kind: &Kind) -> bool {
    owndb::connect(&kind.url, "site").unwrap().run("SELECT c FROM t", &[], Want::All).is_ok()
}

/// E1. The publish review page tries the drafted migrations on the live database (twice: what each would do, and
/// the dry run of the release). Another session holding the table: the page waits for it no longer than the try's
/// limit, says the migration was not tried in that time, and changes nothing. On MySQL nothing is tried.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_review_page_tries_a_migration_on_a_held_table_no_longer_than_its_limit() {
    for kind in kinds().into_iter().filter(|k| k.name == "Postgres") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        draft_change(&app);
        let mut holder = hold(&kind);
        let s = admin_session(&app, "builder").await;
        let started = Instant::now();
        let page = tokio::time::timeout(Duration::from_secs(60), get_with(&app, "/admin/publish", Some(&s.0))).await;
        let took = started.elapsed();
        holder.rollback();
        let (status, _, page) = page.unwrap_or_else(|_| panic!("{}: the review page still waited after {took:?}", kind.name));
        println!("{}: review page with the table held: {took:?}", kind.name);
        assert_eq!(status.as_u16(), 200, "{}: {page}", kind.name);
        // Two tries, each within ten seconds and a cancel's two.
        assert!(took < Duration::from_secs(30), "{}: {took:?}", kind.name);
        assert!(page.contains("秒里没有试完"), "{}: the reviewer is told it was not tried: {page}", kind.name);
        // Not a problem: the release may still be published (the publish does the migration, or says it could not).
        assert!(!page.contains("class=\"problem\""), "{}: {page}", kind.name);
        assert!(!changed(&kind), "{}: nothing was changed by a try", kind.name);
    }
}

/// F9. While the review page's try waits on the server (another session holds the table), no reader of the
/// system is out: where there is one reader, every page and read of the system would wait behind it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_review_page_s_try_holds_no_reader_while_it_waits_on_the_server() {
    for kind in kinds().into_iter().filter(|k| k.name == "Postgres") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        draft_change(&app);
        let mut holder = hold(&kind);
        let s = admin_session(&app, "builder").await;
        let page = {
            let app = app.clone();
            tokio::spawn(async move { get_with(&app, "/admin/publish", Some(&s.0)).await })
        };
        // Well inside the first try's ten seconds.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let (made, idle, _) = app.site().readers();
        holder.rollback();
        let (status, _, _) = page.await.unwrap();
        assert_eq!(status.as_u16(), 200, "{}", kind.name);
        assert_eq!(made - idle, 0, "{}: a reader was held by the try ({made} made, {idle} idle)", kind.name);
    }
}

/// F6. A migration that could not be tried is not one that takes nothing. MySQL tries none; on Postgres one whose
/// table another session holds is not tried in the try's time. What a publish agreed to beforehand asks after
/// (`changes::would_lose`) says so, and that a server's data is not copied aside: a person is asked each time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_that_could_not_be_tried_is_a_persons_to_agree_to() {
    let would_lose = |app: &cms_harness::Shared| {
        let a = app.clone();
        tokio::task::spawn_blocking(move || {
            let sys = a.site();
            let conn = sys.conn();
            cms_harness::changes::would_lose(&conn, &["file:_server/migrations/002-c.sql".to_string()])
        })
    };
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        draft_change(&app);
        let mut holder = (kind.name == "Postgres").then(|| hold(&kind));
        let lost = would_lose(&app).await.unwrap();
        if let Some(h) = holder.as_mut() {
            h.rollback();
        }
        assert_eq!(lost.len(), 2, "{}: {lost:?}", kind.name);
        assert!(lost[0].contains("做之前看不出它会改掉什么"), "{}: {lost:?}", kind.name);
        assert!(lost[1].contains("harness 不备份它"), "{}: {lost:?}", kind.name);
        assert!(!changed(&kind), "{}: nothing was changed by the look", kind.name);
        // Tried, and it only adds a column: nothing to ask a person about.
        if kind.name == "Postgres" {
            assert_eq!(would_lose(&app).await.unwrap(), Vec::<String>::new(), "{}", kind.name);
        }
    }
}

/// E8. A publish waits for its migrations, and the counts and the record around them, `MIGRATING` at most: with
/// another session holding the table, it is stopped then, said so, and nothing goes live. Once the other session
/// lets go, the same publish keeps it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_publish_waits_for_a_migration_on_a_held_table_a_minute_at_most_and_keeps_nothing() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        draft_change(&app);
        let mut holder = hold(&kind);
        let started = Instant::now();
        let a = app.clone();
        let publish = tokio::task::spawn_blocking(move || err(&a, &builder(), "publish", json!({ "note": "c" })));
        let refused = tokio::time::timeout(MIGRATING + Duration::from_secs(30), publish).await;
        let took = started.elapsed();
        holder.rollback();
        let refused = refused.unwrap_or_else(|_| panic!("{}: the publish still waited after {took:?}", kind.name)).unwrap();
        println!("{}: publish with the table held: {took:?}: {refused}", kind.name);
        assert!(took >= MIGRATING - Duration::from_secs(1), "{}: {took:?}", kind.name);
        assert!(took < MIGRATING + Duration::from_secs(15), "{}: {took:?}", kind.name);
        assert!(refused.contains("002-c.sql") && refused.contains("没有在时限里做完"), "{}: {refused}", kind.name);
        assert!(!changed(&kind), "{}", kind.name);
        publish_all(&app);
        assert!(changed(&kind), "{}", kind.name);
    }
}

/// E8. Migrations found undone at a system's first use (a backup put back, a version switched) are done within
/// `MIGRATING` too: a run that finds one waiting for another session's table fails then, instead of holding every
/// run of the system for as long as the other session lasts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrations_found_undone_at_first_use_wait_for_a_held_table_a_minute_at_most() {
    for kind in kinds().into_iter().filter(|k| k.name == "Postgres") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        draft_change(&app);
        publish_all(&app);
        // The data as it was before 002, as a backup put back would leave it.
        owndb::connect(&kind.url, "site").unwrap().batch("ALTER TABLE t DROP COLUMN c; DELETE FROM _hc_migrations WHERE name = '002-c.sql'").unwrap();
        let mut holder = hold(&kind);
        let started = Instant::now();
        // Three runs at once (F7): the two that wait behind the first are past their own limit when it ends, and do
        // not each try the migration for a minute of their own, one after another.
        let runs: Vec<_> = (0..3).map(|_| tokio::spawn({
            let app = app.clone();
            async move { get(&app, "/api/n", None).await }
        })).collect();
        let all = tokio::time::timeout(MIGRATING + Duration::from_secs(30), async {
            let mut out = vec![];
            for run in runs {
                out.push(run.await.unwrap());
            }
            out
        })
        .await;
        let took = started.elapsed();
        holder.rollback();
        let all = all.unwrap_or_else(|_| panic!("{}: the runs still waited after {took:?}", kind.name));
        for (status, _, body) in all {
            println!("{}: run with an undone migration on a held table: {took:?}: {status} {body}", kind.name);
            assert_ne!(status.as_u16(), 200, "{}: {body}", kind.name);
        }
        assert!(took < MIGRATING + Duration::from_secs(15), "{}: {took:?}", kind.name);
        assert!(!changed(&kind), "{}", kind.name);
        // Asked again with nothing in the way, it is done.
        let (status, _, body) = get(&app, "/api/n", None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
        assert!(changed(&kind), "{}", kind.name);
    }
}

/// E6. MySQL: the row a lost commit is asked after by (a run without the harness's data has one there, and
/// nothing else) stays while the run may still be asked after. A look that comes before the run is written down
/// (its record waits for the system's writer, held by a publish) leaves it; written down then, the run is found
/// kept, not said undone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_commit_s_row_outlives_a_look_that_comes_before_its_run_is_written_down() {
    for kind in kinds().into_iter().filter(|k| k.name == "MySQL") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let id = format!("{}.e6", app.harness_id);
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        // The run's commit was kept and its answer lost; two minutes on, its row to check is not written yet.
        db.batch(&format!("INSERT INTO _hc_commits(id, run) VALUES ('{id}', NULL)")).unwrap();
        db.batch("UPDATE _hc_commits SET at = at - INTERVAL 2 MINUTE").unwrap();
        cms_harness::appdata::settle(&app.site()).unwrap();
        // Written down now, and asked after by its ticket (the connection's number, then the row's id).
        let site = app.site();
        site.conn()
            .execute("INSERT INTO runs_to_check(id, method, path, ticket, state) VALUES (?1, 'POST', '/api/e6', ?2, 'asking')", [&id, &format!("0:{id}")])
            .unwrap();
        cms_harness::appdata::settle(&site).unwrap();
        let state: String = site.read().query_row("SELECT state FROM runs_to_check WHERE id = ?1", [&id], |r| r.get(0)).unwrap();
        assert_eq!(state, "kept", "{}", kind.name);
    }
}

/// E6. More runs waiting to be asked after than a look asks (a thousand): the rows of the ones not asked yet are
/// not swept by that look, however old, and the next look finds them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_look_that_asks_a_thousand_leaves_the_rows_of_the_rest() {
    for kind in kinds().into_iter().filter(|k| k.name == "MySQL") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let me = app.harness_id.clone();
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        let ids: Vec<String> = (0..1001).map(|i| format!("{me}.k{i:04}")).collect();
        let rows: Vec<String> = ids.iter().map(|id| format!("('{id}', NULL)")).collect();
        db.batch(&format!("INSERT INTO _hc_commits(id, run) VALUES {}", rows.join(", "))).unwrap();
        db.batch("UPDATE _hc_commits SET at = at - INTERVAL 2 HOUR").unwrap();
        let site = app.site();
        {
            let conn = site.conn();
            for (i, id) in ids.iter().enumerate() {
                // The last asked last: it is written down last.
                conn.execute(
                    "INSERT INTO runs_to_check(id, at, method, path, ticket, state) VALUES (?1, datetime('now', ?2), 'POST', '/api/k', ?3, 'asking')",
                    [id, &format!("-{} seconds", 2000 - i), &format!("0:{id}")],
                )
                .unwrap();
            }
        }
        let looks = Instant::now();
        while site.read().query_row("SELECT count(*) FROM runs_to_check WHERE state = 'asking'", [], |r| r.get::<_, i64>(0)).unwrap() > 0 {
            assert!(looks.elapsed() < Duration::from_secs(120), "{}: still asking", kind.name);
            cms_harness::appdata::settle(&site).unwrap();
        }
        let undone: i64 = site.read().query_row("SELECT count(*) FROM runs_to_check WHERE state <> 'kept'", [], |r| r.get(0)).unwrap();
        assert_eq!(undone, 0, "{}: every run's row was there when it was asked after", kind.name);
    }
}

/// E7. Postgres: a lost commit's ticket names the server's timeline, and is answered by transaction id on that
/// timeline only. A standby made primary starts a new one, and may since have given the same id to another
/// transaction: asked there, the run is not known (and after the hour said so), not taken as kept.
#[test]
fn a_ticket_is_answered_on_its_own_timeline_only() {
    // Through ODBC a ticket names a row of its own in `_hc_commits`, written with the run, not a transaction's id: a
    // standby made primary that never got the commit has no such row, and gives no other run the same one.
    let Some(kind) = kinds().into_iter().find(|k| k.name == "Postgres" && !k.url.starts_with("odbc:")) else { return };
    let _one = ONE.blocking_lock();
    let mut db = owndb::connect(&kind.url, "site").unwrap();
    db.batch(kind.reset).unwrap();
    db.batch("CREATE TABLE t(id INTEGER PRIMARY KEY)").unwrap();
    db.begin(Begin::Write).unwrap();
    db.run("INSERT INTO t VALUES (1)", &[], Want::Run).unwrap();
    let ticket = db.ticket("t1", None).unwrap();
    db.commit().unwrap();
    let (line, _) = db.run("SELECT substr(pg_walfile_name(pg_current_wal_lsn()), 1, 8) AS line", &[], Want::One).unwrap();
    let line = line[0]["line"].as_str().unwrap().to_string();
    let parts: Vec<&str> = ticket.split(':').collect();
    assert_eq!(parts.len(), 3, "the ticket names the timeline: {ticket}");
    assert_eq!(parts[2], line, "{ticket}");
    let mut asker = owndb::connect(&kind.url, "site").unwrap();
    assert_eq!(asker.committed(&ticket), Some(true));
    let other = format!("{}:{}:{:08X}", parts[0], parts[1], u32::from_str_radix(&line, 16).unwrap() + 1);
    assert_eq!(asker.committed(&other), None, "asked on another timeline");
    // A ticket from before tickets named their timeline is answered as it was.
    assert_eq!(asker.committed(&format!("{}:{}", parts[0], parts[1])), Some(true));
}

/// E10. A run still being asked after has no "seen" on the operations page, and one sent anyway leaves it: taken off
/// then, nothing would ask after it again, and nothing would ever be said of it.
#[tokio::test]
async fn a_run_still_being_asked_after_is_not_taken_off_by_seen() {
    let app = app();
    let builder = admin_session(&app, "builder").await;
    app.site()
        .conn()
        .execute("INSERT INTO runs_to_check(id, at, method, path, ticket, state) VALUES ('c1', '2026-12-04 10:00:00', 'POST', '/api/order', '1:x', 'asking')", [])
        .unwrap();
    let (_, _, page) = get_with(&app, "/admin/ops", Some(&builder.0)).await;
    assert!(page.contains("正在问它的数据库") && !page.contains("/admin/ops/checked"), "{page}");
    let (status, _, _) = post_form(&app, "/admin/ops/checked", Some(&builder), &[("system", "site"), ("id", "c1")]).await;
    assert_eq!(status.as_u16(), 303);
    let state: String = app.site().read().query_row("SELECT state FROM runs_to_check WHERE id = 'c1'", [], |r| r.get(0)).unwrap();
    assert_eq!(state, "asking");
}

/// E12. Postgres: a run's row in `_hc_commits` is stamped as it is written, just before the commit, not when the
/// run's transaction began: a run that waited before its commit (for the system's writer) is not "over a minute old"
/// the moment it is kept, for the look of another server on the folder to take while its harness half is on its way.
#[test]
fn a_run_s_row_of_commit_is_stamped_as_it_is_written() {
    let Some(kind) = kinds().into_iter().find(|k| k.name == "Postgres") else { return };
    let _one = ONE.blocking_lock();
    let _app = on(&kind);
    let mut db = owndb::connect(&kind.url, "site").unwrap();
    db.begin(Begin::Write).unwrap();
    db.run("INSERT INTO t VALUES (1)", &[], Want::Run).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    assert!(db.ticket("e12", Some("POST /api/e12")).is_some());
    db.commit().unwrap();
    let (age, _) = db.run("SELECT extract(epoch FROM clock_timestamp() - at)::float8 AS age FROM _hc_commits WHERE id = 'e12'", &[], Want::One).unwrap();
    let age = age[0]["age"].as_f64().unwrap();
    assert!(age < 1.0, "stamped {age} s before now");
}

/// E16. Postgres reads `U&"\005Fhc_x"` as `_hc_x`: a migration may not name the harness's tables in escapes either,
/// as a script's sql may not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_may_not_name_the_harness_s_tables_in_escapes() {
    for kind in kinds().into_iter().filter(|k| k.name == "Postgres") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-x.sql", "content": "CREATE TABLE U&\"\\005Fhc_x\"(id INTEGER)", "note": "x" }));
        let refused = err(&app, &builder(), "publish", json!({ "note": "x" }));
        assert!(refused.contains("不能碰 harness 自己的表"), "{}: {refused}", kind.name);
        let (made, _) = owndb::connect(&kind.url, "site").unwrap().run("SELECT to_regclass('_hc_x')::text AS t", &[], Want::One).unwrap();
        assert!(made[0]["t"].is_null(), "{}: {made}", kind.name);
    }
}

/// E17. Nothing of a system's address is said back: not the value of `sslmode` it could not read, not the path of
/// the certificate `sslrootcert` names.
#[test]
fn what_cannot_be_read_of_an_address_is_said_without_it() {
    let said = |url: &str| owndb::connect(url, "site").err().unwrap();
    let e = said("postgres://u:pw@127.0.0.1:1/db?sslmode=zzmode");
    assert!(e.contains("sslmode") && !e.contains("zzmode"), "{e}");
    let e = said("postgres://u:pw@127.0.0.1:1/db?sslmode=verify-full&sslrootcert=/nowhere/zzroot.pem");
    assert!(e.contains("sslrootcert") && !e.contains("zzroot") && !e.contains("nowhere"), "{e}");
}

/// F13. A run found by its row there (its own database kept it, the harness's half was lost) that cannot be written
/// down here keeps that row: it is all there is of the run, and the next look finds it and says it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_found_by_its_row_that_cannot_be_written_down_keeps_its_row() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let id = format!("{}.f13", app.harness_id);
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        let ago = if kind.name == "MySQL" { "CURRENT_TIMESTAMP - INTERVAL 2 MINUTE" } else { "now() - interval '2 minutes'" };
        db.batch(&format!("INSERT INTO _hc_commits(id, run, at) VALUES ('{id}', 'POST /api/n', {ago})")).unwrap();
        let there = |db: &mut Box<dyn Driver>| db.run("SELECT count(*) AS n FROM _hc_commits", &[], Want::One).unwrap().0[0]["n"].as_i64();
        let look = |app: &cms_harness::Shared| {
            let a = app.clone();
            tokio::task::spawn_blocking(move || cms_harness::appdata::settle(&a.site()))
        };
        // The function log cannot be written to.
        app.site().conn().execute_batch("ALTER TABLE fn_log RENAME TO fn_log_away").unwrap();
        assert_eq!(look(&app).await.unwrap(), Ok((0, true)), "{}: not said, and looked for again", kind.name);
        assert_eq!(there(&mut db), Some(1), "{}: the row is all there is of the run", kind.name);
        app.site().conn().execute_batch("ALTER TABLE fn_log_away RENAME TO fn_log").unwrap();
        assert_eq!(look(&app).await.unwrap(), Ok((1, false)), "{}", kind.name);
        assert_eq!(there(&mut db), Some(0), "{}", kind.name);
        let kept: i64 = app.site().conn().query_row("SELECT count(*) FROM runs_to_check WHERE id = ?1 AND state = 'kept'", [id.as_str()], |r| r.get(0)).unwrap();
        assert_eq!(kept, 1, "{}", kind.name);
    }
}

/// F8. MySQL: the rows that are tickets alone are taken away once an hour old, however many an hour there were:
/// more than one statement takes at a time are not left to pile up until the look an hour later.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tickets_older_than_an_hour_are_all_taken_away_by_one_look_on_mysql() {
    for kind in kinds().into_iter().filter(|k| k.name == "MySQL") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        let ten = "(SELECT 0 AS n UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9)";
        db.batch(&format!(
            "INSERT INTO _hc_commits(id, run, at) SELECT CONCAT('{}.z', a.n + b.n * 10 + c.n * 100 + d.n * 1000 + e.n * 10000 + f.n * 100000), NULL, CURRENT_TIMESTAMP - INTERVAL 2 HOUR \
             FROM {ten} a, {ten} b, {ten} c, {ten} d, {ten} e, {ten} f WHERE a.n + b.n * 10 + c.n * 100 + d.n * 1000 + e.n * 10000 + f.n * 100000 < 100500",
            app.harness_id
        ))
        .unwrap();
        let left = |db: &mut Box<dyn Driver>| db.run("SELECT count(*) AS n FROM _hc_commits", &[], Want::One).unwrap().0[0]["n"].as_i64();
        assert_eq!(left(&mut db), Some(100_500));
        let a = app.clone();
        tokio::task::spawn_blocking(move || cms_harness::appdata::settle(&a.site())).await.unwrap().unwrap();
        assert_eq!(left(&mut db), Some(0), "{}", kind.name);
    }
}

/// E14. MySQL: a lost commit asked after with its row held ends the connection its ticket names only on the server
/// run the ticket was given in. After a restart that number is another session's (and nothing of the transaction
/// is open): it is left alone, and the answer is "not known" until the row is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn asking_after_a_lost_commit_on_mysql_ends_no_session_of_another_server_run() {
    for kind in kinds().into_iter().filter(|k| k.name == "MySQL") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let mut held = owndb::connect(&kind.url, "site").unwrap();
        held.begin(Begin::Write).unwrap();
        held.run("INSERT INTO t VALUES (14)", &[], Want::Run).unwrap();
        let ticket = held.ticket(&format!("{}.e14", app.harness_id), None).unwrap();
        let (who, id) = ticket.split_once(':').unwrap();
        let (conn, since) = who.split_once('@').expect("a ticket says which run of the server gave it");
        let mut asker = owndb::connect(&kind.url, "site").unwrap();
        // The ticket as a run of the server an hour older would have given it.
        let older = format!("{conn}@{}:{id}", since.parse::<i64>().unwrap() - 3600);
        assert_eq!(asker.committed(&older), None, "held: not known");
        assert!(held.run("SELECT 1 AS one", &[], Want::One).is_ok(), "the session that has the number now was ended");
        // As it was given: that session is ended, its transaction with it.
        let started = Instant::now();
        while asker.committed(&ticket) != Some(false) {
            assert!(started.elapsed() < Duration::from_secs(60), "never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(held.commit().is_err());
    }
}

/// E17. MySQL names the database user and the harness's host in a refusal for want of rights (`'user'@'host'`),
/// which goes to the function log: said without them.
#[test]
fn a_refusal_for_want_of_rights_names_no_user() {
    let Some(kind) = kinds().into_iter().find(|k| k.name == "MySQL") else { return };
    let _one = ONE.blocking_lock();
    let mut root = owndb::connect(&kind.url, "site").unwrap();
    root.batch(kind.reset).unwrap();
    root.batch("CREATE TABLE t(id INTEGER PRIMARY KEY)").unwrap();
    root.batch("DROP USER IF EXISTS 'hczzuser'@'%'").unwrap();
    // With the password the address has for root: the limited user connects, and it is its statement that is refused
    // (a refused connection would be said without the user too, and nothing of a statement tested).
    let pw = kind.url.split_once("root:").and_then(|(_, rest)| rest.split_once('@')).map(|(pw, _)| pw.replace('\'', "''")).expect("an address of the form mysql://root:password@host");
    root.batch(&format!("CREATE USER 'hczzuser'@'%' IDENTIFIED BY '{pw}'")).unwrap();
    root.batch("GRANT SELECT ON t TO 'hczzuser'@'%'").unwrap();
    let limited = owndb::connect(&kind.url.replacen("root:", "hczzuser:", 1), "site");
    let said = limited.map(|mut db| db.run("INSERT INTO t VALUES (1)", &[], Want::Run).err().map(|e| e.said).unwrap_or_default());
    root.batch("DROP USER 'hczzuser'@'%'").unwrap();
    let said = said.unwrap_or_else(|e| panic!("the limited user did not connect: {e}"));
    assert!(said.contains("没有权限") || said.contains("denied") || said.contains("权限"), "a refusal for want of rights: {said}");
    assert!(!said.contains("hczzuser"), "{said}");
}

/// E17. SQLite's words for a file it cannot open name the file, which a `sqlite:` address names: said without it.
#[test]
fn a_sqlite_file_that_cannot_be_opened_is_said_without_its_path() {
    let at = std::env::temp_dir().join(format!("hc-review-{}", std::process::id())).join("zzfile.db");
    // A folder where the file would be: SQLite cannot open it.
    std::fs::create_dir_all(&at).unwrap();
    let e = cms_harness::appdata::open_file(&at, "site").err().unwrap();
    std::fs::remove_dir_all(at.parent().unwrap()).unwrap();
    assert!(!e.contains("zzfile") && !e.contains("hc-review"), "{e}");
}

/// E20. `app_data` only reads: it runs on a reader, and whatever holds the system's writer meanwhile (a publish, a
/// back-office save) does not hold it up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn app_data_does_not_wait_for_the_system_s_writer() {
    let _one = ONE.lock().await;
    std::env::remove_var("HC_SYSTEM_DB_SITE");
    let app = pooled_app();
    let site = app.site();
    let held = site.conn();
    let a = app.clone();
    let looked = tokio::time::timeout(Duration::from_secs(10), tokio::task::spawn_blocking(move || ok(&a, &builder(), "app_data", json!({})))).await;
    drop(held);
    assert!(looked.is_ok(), "app_data waited for the writer");
}

/// E9. A look whose five seconds run out part-way (its asks held up by rows another session holds) does not give up
/// on the runs it had no time left to ask after: past its time every ask answers nothing at once. The next look
/// finds them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_look_out_of_time_does_not_give_up_on_the_runs_it_did_not_ask() {
    for kind in kinds().into_iter().filter(|k| k.name == "MySQL") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let ids: Vec<String> = (0..7).map(|i| format!("{}.e9-{i}", app.harness_id)).collect();
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        let rows: Vec<String> = ids.iter().map(|id| format!("('{id}', NULL)")).collect();
        db.batch(&format!("INSERT INTO _hc_commits(id, run) VALUES {}", rows.join(", "))).unwrap();
        let site = app.site();
        for (i, id) in ids.iter().enumerate() {
            // Asked after for two hours, the last one last.
            site.conn()
                .execute(
                    "INSERT INTO runs_to_check(id, at, method, path, ticket, state) VALUES (?1, datetime('now', ?2), 'POST', '/api/e9', ?3, 'asking')",
                    [id, &format!("-{} minutes", 120 - i), &format!("0:{id}")],
                )
                .unwrap();
        }
        // Another session holds the first six rows: each ask waits a second for them, six in all, past the look's
        // five.
        let mut holder = owndb::connect(&kind.url, "site").unwrap();
        holder.begin(Begin::Write).unwrap();
        let held: Vec<String> = ids[..6].iter().map(|id| format!("'{id}'")).collect();
        holder.run(&format!("SELECT id FROM _hc_commits WHERE id IN ({}) FOR UPDATE", held.join(", ")), &[], Want::All).unwrap();
        // Its connection given up once its time is past, the look itself may fail: what it said stands.
        let _ = cms_harness::appdata::settle(&site);
        holder.rollback();
        let state = |id: &str| site.read().query_row("SELECT state FROM runs_to_check WHERE id = ?1", [id], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!(state(&ids[6]), "asking", "{}: not asked, and not given up on", kind.name);
        // F12. Nor on the ones it asked and got no answer for: one look without an answer is not an hour of them.
        for id in &ids[..6] {
            assert_eq!(state(id), "asking", "{}: asked once without an answer, {id}", kind.name);
        }
        cms_harness::appdata::settle(&site).unwrap();
        for id in &ids {
            assert_eq!(state(id), "kept", "{}: {id}", kind.name);
        }
    }
}

/// F11. A run that can no longer be asked after does not stay "asking" for good: its database never comes back, or
/// the system's database is a SQLite file now. Asked after for over an hour, with an hour of looks that got no
/// answer, it is said not to be known, and a person can take it off the list. One look that could not connect ends
/// nothing (F12): the run may have aged while the harness was stopped. No server is needed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_that_can_never_be_asked_after_is_said_unknown_after_an_hour_of_looks() {
    let _one = ONE.lock().await;
    std::env::remove_var("HC_SYSTEM_DB_SITE");
    let app = app();
    let builder = admin_session(&app, "builder").await;
    let site = app.site();
    let state = |id: &str| site.read().query_row("SELECT state FROM runs_to_check WHERE id = ?1", [id], |r| r.get::<_, String>(0)).unwrap();
    let an_hour_of_looks = || *site.unanswered.lock().unwrap() = Some(std::time::SystemTime::now() - Duration::from_secs(2 * 3600));
    for (id, address) in [("gone", Some("postgres://u:p@127.0.0.1:1/x")), ("file", None)] {
        site.conn()
            .execute("INSERT INTO runs_to_check(id, at, method, path, ticket, state) VALUES (?1, datetime('now', '-2 hours'), 'POST', '/api/order', '1:1', 'asking')", [id])
            .unwrap();
        // A fresh one beside it: not an hour old, it is asked after still.
        let fresh = format!("{id}-fresh");
        site.conn().execute("INSERT INTO runs_to_check(id, method, path, ticket, state) VALUES (?1, 'POST', '/api/order', '1:2', 'asking')", [&fresh]).unwrap();
        *site.unanswered.lock().unwrap() = None;
        match address {
            // Nothing listens there: refused at once.
            Some(url) => std::env::set_var("HC_SYSTEM_DB_SITE", url),
            None => std::env::remove_var("HC_SYSTEM_DB_SITE"),
        }
        let looked = cms_harness::appdata::settle(&site);
        assert_eq!(looked.is_err(), address.is_some(), "{id}: {looked:?}");
        assert_eq!(state(id), "asking", "{id}: one look without an answer");
        assert!(site.unanswered.lock().unwrap().is_some(), "{id}: the look is noted as one without an answer");
        an_hour_of_looks();
        let looked = cms_harness::appdata::settle(&site);
        match address {
            Some(_) => assert!(looked.is_err(), "{id}: the look still says it did not get through: {looked:?}"),
            None => assert_eq!(looked, Ok((0, true)), "{id}: the fresh one is asked after still"),
        }
        assert_eq!(state(id), "unknown", "{id}");
        assert_eq!(state(&fresh), "asking", "{id}");
        std::env::remove_var("HC_SYSTEM_DB_SITE");
        let (_, _, page) = get_with(&app, "/admin/ops", Some(&builder.0)).await;
        assert!(page.contains("/admin/ops/checked"), "{id}: a person can say it is seen: {page}");
        site.conn().execute("DELETE FROM runs_to_check", []).unwrap();
    }
}

/// F10. Postgres: `setval` is not undone with the transaction it is in. A drafted migration that calls it is not
/// tried on the live database: a try would move the live sequence at every look at the review page. It is done when
/// the release is kept, and asks a person like every migration that was not tried.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_that_sets_a_sequence_is_not_tried_on_the_live_database() {
    for kind in kinds().into_iter().filter(|k| k.name == "Postgres") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        db.batch("CREATE SEQUENCE orders_id_seq START 100").unwrap();
        db.run("SELECT nextval('orders_id_seq') AS n", &[], Want::One).unwrap();
        let mut at = || db.run("SELECT last_value AS n FROM orders_id_seq", &[], Want::One).unwrap().0[0]["n"].as_i64();
        assert_eq!(at(), Some(100));
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-s.sql", "content": "SELECT SetVal ('orders_id_seq', 1)", "note": "t" }));
        let s = admin_session(&app, "builder").await;
        let (_, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
        assert_eq!(at(), Some(100), "{}: a look at the review page moved the live sequence", kind.name);
        assert!(page.contains("setval") && page.contains("没有先试"), "{}: {page}", kind.name);
        let site = app.site();
        let seen = cms_harness::appdata::foreseen(&site.read(), &site.home, "site").unwrap();
        assert!(seen.len() == 1 && seen[0].untried, "{}: not tried, so a person agrees to it: {seen:?}", kind.name);
        publish_all(&app);
        assert_eq!(at(), Some(1), "{}: the release does it", kind.name);
    }
}

/// F4 (after E16). The functions a script's sql may not call are refused as calls, not as letters inside a name: a
/// table `asset_config` or `tickets_status`, a column `data_to_xml_done`, are read on every kind of database.
#[test]
fn names_that_hold_a_refused_function_s_letters_are_read() {
    let _one = ONE.blocking_lock();
    std::env::remove_var("HC_SYSTEM_DB_SITE");
    let app = pooled_app();
    let b = builder();
    let tables = "CREATE TABLE asset_config(id INTEGER PRIMARY KEY, data_to_xml_done INTEGER); CREATE TABLE tickets_status(id INTEGER PRIMARY KEY)";
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-t.sql", "content": tables, "note": "t" }));
    publish_all(&app);
    let read = ok(&app, &b, "app_data", json!({ "sql": "SELECT a.data_to_xml_done FROM asset_config a JOIN tickets_status t ON t.id = a.id" }));
    assert!(read.is_object() || read.is_array(), "{read}");
}

/// F2 (after E8). MySQL keeps a migration as it is made: one done and recorded is said so when what follows it (the
/// count of what it changed) runs past the minute, not "not done, stopped"; the next publish goes on after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_done_and_recorded_is_said_done_when_its_count_runs_out_of_time() {
    for kind in kinds().into_iter().filter(|k| k.name == "MySQL") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        // Five seconds after it is made, for the other session to take the new table.
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-c.sql", "content": "CREATE TABLE c(id INTEGER); DO SLEEP(5)", "note": "c" }));
        let a = app.clone();
        let publish = tokio::task::spawn_blocking(move || err(&a, &builder(), "publish", json!({ "note": "c" })));
        // The other session holds `c` once it is there: the count after the migration waits for it. Without a time
        // limit of its own (through ODBC the one it was opened with holds until another is set).
        let mut holder = owndb::connect(&kind.url, "site").unwrap();
        holder.stop_at(None);
        let looking = Instant::now();
        while holder.run("SELECT 1 AS one FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name = 'c'", &[], Want::All).unwrap().0.as_array().is_none_or(|r| r.is_empty()) {
            assert!(looking.elapsed() < Duration::from_secs(60), "{}: c never made", kind.name);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        holder.batch("LOCK TABLES c WRITE").unwrap();
        let refused = tokio::time::timeout(MIGRATING + Duration::from_secs(30), publish).await;
        holder.batch("UNLOCK TABLES").unwrap();
        let refused = refused.unwrap_or_else(|_| panic!("{}: the publish still waited", kind.name)).unwrap();
        println!("{}: {refused}", kind.name);
        let (recorded, _) = owndb::connect(&kind.url, "site").unwrap().run("SELECT name FROM _hc_migrations WHERE name = '002-c.sql'", &[], Want::All).unwrap();
        assert_eq!(recorded.as_array().map(Vec::len), Some(1), "{}: done and recorded", kind.name);
        assert!(refused.contains("002-c.sql") && refused.contains("做完了，也记下了"), "{}: said as it is: {refused}", kind.name);
        // Not made again: the next publish goes on after it.
        publish_all(&app);
    }
}

/// F1. MySQL runs a migration's statements one by one and keeps each. One that fails part way is said with how many
/// of its statements were done, stays marked begun, and is not done again by the next publish, which says what to
/// do by hand; recorded as done by hand, the publish goes on after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_that_fails_part_way_on_mysql_is_not_done_again() {
    for kind in kinds().into_iter().filter(|k| k.name == "MySQL") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-c.sql", "content": "CREATE TABLE c(id INTEGER); INSERT INTO c VALUES (1); INSERT INTO nope VALUES (1)", "note": "c" }));
        let refused = err(&app, &builder(), "publish", json!({ "note": "c" }));
        assert!(refused.contains("002-c.sql") && refused.contains("前面的 2 句做了"), "{}: {refused}", kind.name);
        let again = err(&app, &builder(), "publish", json!({ "note": "c" }));
        assert!(again.contains("上次开始做了") && again.contains("UPDATE _hc_migrations SET sha = NULL WHERE name = '002-c.sql'"), "{}: {again}", kind.name);
        let s = admin_session(&app, "builder").await;
        let (_, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
        assert!(page.contains("上次开始做了"), "{}: the review page says it: {page}", kind.name);
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        let rows = |db: &mut Box<dyn Driver>| db.run("SELECT id FROM c", &[], Want::All).unwrap().0.as_array().map(Vec::len);
        assert_eq!(rows(&mut db), Some(1), "{}: not done again", kind.name);
        // Finished by hand, and recorded so.
        db.batch("UPDATE _hc_migrations SET sha = NULL WHERE name = '002-c.sql'").unwrap();
        publish_all(&app);
        assert_eq!(rows(&mut db), Some(1), "{}", kind.name);
    }
}

/// F1, as far as it goes. A MySQL migration stopped at the minute on a statement after its first: the stop reaches
/// only the first statement of a text (the mark is on it alone), so the connection is given up with the statement
/// still waiting on the server. Said maybe part done, marked begun, and not done again by the next publish; whether
/// the statement lands later is the server's (printed, not asserted).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_stopped_after_its_first_statement_on_mysql_stays_marked_begun() {
    for kind in kinds().into_iter().filter(|k| k.name == "MySQL") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-c.sql", "content": "CREATE TABLE c(id INTEGER); ALTER TABLE t ADD COLUMN c INTEGER", "note": "c" }));
        let mut holder = hold(&kind);
        let a = app.clone();
        let publish = tokio::task::spawn_blocking(move || err(&a, &builder(), "publish", json!({ "note": "c" })));
        let refused = tokio::time::timeout(MIGRATING + Duration::from_secs(30), publish).await;
        holder.rollback();
        let refused = refused.unwrap_or_else(|_| panic!("{}: the publish still waited", kind.name)).unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
        println!("{}: {refused}\n{}: the ALTER landed after the publish was refused: {}", kind.name, kind.name, changed(&kind));
        assert!(refused.contains("可能只做了一部分") || refused.contains("前面的 1 句做了"), "{}: {refused}", kind.name);
        let again = err(&app, &builder(), "publish", json!({ "note": "c" }));
        assert!(again.contains("上次开始做了"), "{}: {again}", kind.name);
    }
}

/// F1. A MySQL migration whose first statement fails did nothing: it is not marked begun, and the next publish
/// does it (here, put right).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_whose_first_statement_fails_on_mysql_is_done_again() {
    for kind in kinds().into_iter().filter(|k| k.name == "MySQL") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-c.sql", "content": "INSERT INTO nope VALUES (1); CREATE TABLE c(id INTEGER)", "note": "c" }));
        let refused = err(&app, &builder(), "publish", json!({ "note": "c" }));
        assert!(refused.contains("002-c.sql") && !refused.contains("UPDATE _hc_migrations"), "{}: {refused}", kind.name);
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        let (marked, _) = db.run("SELECT name FROM _hc_migrations WHERE name = '002-c.sql'", &[], Want::All).unwrap();
        assert_eq!(marked.as_array().map(Vec::len), Some(0), "{}", kind.name);
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-c.sql", "content": "CREATE TABLE c(id INTEGER)", "note": "c" }));
        publish_all(&app);
        assert!(db.run("SELECT id FROM c", &[], Want::All).is_ok(), "{}", kind.name);
    }
}

/// F2, at first use. Migrations found undone when a system is first used (a backup put back) are kept on MySQL as
/// they are made, as at a publish, and said so: one done before another fails stays done and recorded, not undone
/// with a transaction around them all (nor the one said "done and recorded" when the count after it runs out).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrations_found_undone_at_first_use_on_mysql_are_kept_as_made() {
    for kind in kinds().into_iter().filter(|k| k.name == "MySQL") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-a.sql", "content": "INSERT INTO t VALUES (7)", "note": "a" }));
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/003-b.sql", "content": "INSERT INTO t VALUES (8)", "note": "b" }));
        publish_all(&app);
        // The data as it was before 002, as a backup put back would leave it; and a row that 003 cannot add again.
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        db.batch("DELETE FROM t WHERE id = 7; DELETE FROM _hc_migrations WHERE name IN ('002-a.sql', '003-b.sql')").unwrap();
        // What a system's first use does (`Systems::own_pool`).
        let said = cms_harness::appdata::migrate(&app.site().conn(), &app.system("site").unwrap().home, "site", &mut *owndb::connect(&kind.url, "site").unwrap(), || Ok(())).unwrap_err();
        let (recorded, _) = db.run("SELECT name FROM _hc_migrations WHERE name = '002-a.sql'", &[], Want::All).unwrap();
        let (made, _) = db.run("SELECT id FROM t WHERE id = 7", &[], Want::All).unwrap();
        assert!(said.contains("003-b.sql") && said.contains("这之前做成的迁移留着"), "{}: {said}", kind.name);
        assert_eq!((recorded.as_array().map(Vec::len), made.as_array().map(Vec::len)), (Some(1), Some(1)), "{}: 002 kept, as said: {said}", kind.name);
    }
}

/// After review: migrations found undone at a system's first use, whose commit there got no answer, are asked after as
/// a publish's are (`owncoll::moved::commit_asked`): found kept, they are done; not found out, the one who asked is
/// told it is not known, and the next look finds them kept and does not do them again. Before, such a commit was not
/// asked after. Postgres only: MySQL keeps each migration as it is made, with no commit of them to lose.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migrations_found_undone_whose_commit_got_no_answer_are_asked_after() {
    use cms_harness::owncoll::moved;
    for kind in kinds().into_iter().filter(|k| k.name == "Postgres") {
        let _one = ONE.lock().await;
        let app = on(&kind);
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/002-a.sql", "content": "INSERT INTO t VALUES (7)", "note": "a" }));
        ok(&app, &builder(), "write_site_file", json!({ "path": "_server/migrations/003-b.sql", "content": "INSERT INTO t VALUES (8)", "note": "b" }));
        publish_all(&app);
        let home = app.system("site").unwrap().home.clone();
        let mut db = owndb::connect(&kind.url, "site").unwrap();
        let count = |db: &mut Box<dyn Driver>, sql: &str| db.run(sql, &[], Want::All).unwrap().0.as_array().map_or(0, Vec::len);
        let migrate = || cms_harness::appdata::migrate(&app.site().conn(), &home, "site", &mut *owndb::connect(&kind.url, "site").unwrap(), || Ok(()));

        // Not found out: said not known, and kept there all the same; the next look does nothing again.
        db.batch("DELETE FROM t WHERE id = 7; DELETE FROM _hc_migrations WHERE name = '002-a.sql'").unwrap();
        moved::lose_next_answer_for_test(false);
        let said = migrate().unwrap_err();
        assert!(said.contains("问不出") && said.contains("不知道"), "{}: {said}", kind.name);
        assert_eq!(migrate(), Ok(vec![]), "{}", kind.name);
        assert_eq!(count(&mut db, "SELECT id FROM t WHERE id = 7"), 1, "{}", kind.name);

        // Found kept: done, as if answered.
        db.batch("DELETE FROM t WHERE id = 8; DELETE FROM _hc_migrations WHERE name = '003-b.sql'").unwrap();
        moved::lose_next_answer_for_test(true);
        assert_eq!(migrate(), Ok(vec!["003-b.sql".to_string()]), "{}", kind.name);
        assert_eq!(count(&mut db, "SELECT id FROM t WHERE id = 8"), 1, "{}", kind.name);
    }
}

/// Passes a connection's bytes both ways until `mute`: from then on, the connections made before it get nothing
/// back from the server (both their sockets kept open), as behind a proxy that hangs; those made after pass.
struct Mute {
    port: u16,
    made: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    upto: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Mute {
    fn to(target: String) -> Mute {
        use std::io::{Read, Write};
        use std::sync::atomic::Ordering::SeqCst;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (made, upto) = (std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)), std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)));
        let (m, u) = (made.clone(), upto.clone());
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let n = m.fetch_add(1, SeqCst) + 1;
                let Ok(server) = std::net::TcpStream::connect(&target) else { continue };
                let (mut c_in, mut s_out) = (client.try_clone().unwrap(), server.try_clone().unwrap());
                std::thread::spawn(move || drop(std::io::copy(&mut c_in, &mut s_out)));
                let (mut s_in, mut c_out, u) = (server, client, u.clone());
                std::thread::spawn(move || {
                    let mut buf = [0u8; 16384];
                    while let Ok(got @ 1..) = s_in.read(&mut buf) {
                        if n > u.load(SeqCst) && c_out.write_all(&buf[..got]).is_err() {
                            break;
                        }
                    }
                });
            }
        });
        Mute { port, made, upto }
    }

    fn mute(&self) {
        use std::sync::atomic::Ordering::SeqCst;
        self.upto.store(self.made.load(SeqCst), SeqCst);
    }
}

/// After review: a connection given up for its silence is ended on the server even when its statement there ended
/// and only the answer was lost (a proxy that hangs, the connection up): its transaction, open still, let go of
/// what it held. Before, MySQL ended it only while its statement showed running, and Postgres only cancelled the
/// statement: the row it wrote stayed locked until the server's own timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_connection_given_up_for_its_silence_is_ended_there_when_its_statement_is_over() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let mut other = owndb::connect(&kind.url, "site").unwrap();
        other.batch(kind.reset).unwrap();
        other.batch("CREATE TABLE t(id INTEGER PRIMARY KEY)").unwrap();
        let (at, rest) = kind.url.split_once('@').unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let proxy = Mute::to(host.to_string());
        let mut db = owndb::connect(&format!("{at}@127.0.0.1:{}/{path}", proxy.port), "site").unwrap();
        db.begin(Begin::Write).unwrap();
        db.run("INSERT INTO t VALUES (1)", &[], Want::All).unwrap();
        cms_harness::owndb::silent_for_test(Duration::from_secs(1));
        proxy.mute();
        let said = db.run("SELECT 1 AS one", &[], Want::All);
        cms_harness::owndb::silent_for_test(Duration::from_secs(300));
        assert!(said.is_err(), "{}: {said:?}", kind.name);
        // Its row is let go of: another session writes it within a few seconds.
        let wait = if kind.name == "MySQL" { "SET SESSION innodb_lock_wait_timeout = 1" } else { "SET lock_timeout = '1s'" };
        other.batch(wait).unwrap();
        let began = Instant::now();
        let mut done = other.run("INSERT INTO t VALUES (1)", &[], Want::All);
        while done.is_err() && began.elapsed() < Duration::from_secs(10) {
            done = other.run("INSERT INTO t VALUES (1)", &[], Want::All);
        }
        assert!(done.is_ok(), "{}: the row is held still: {done:?}", kind.name);
        drop(db);
    }
}
