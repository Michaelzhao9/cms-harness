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
        out.push(Kind { name: "MySQL", url, reset: "DROP TABLE IF EXISTS t, _hc_migrations, _hc_history, _hc_commits" });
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
        let run = tokio::time::timeout(MIGRATING + Duration::from_secs(30), get(&app, "/api/n", None)).await;
        let took = started.elapsed();
        holder.rollback();
        let (status, _, body) = run.unwrap_or_else(|_| panic!("{}: the run still waited after {took:?}", kind.name));
        println!("{}: run with an undone migration on a held table: {took:?}: {status} {body}", kind.name);
        assert_ne!(status.as_u16(), 200, "{}: {body}", kind.name);
        assert!(took < MIGRATING + Duration::from_secs(15), "{}: {took:?}", kind.name);
        assert!(!changed(&kind), "{}", kind.name);
        // Asked again with nothing in the way, it is done.
        let (status, _, body) = get(&app, "/api/n", None).await;
        assert_eq!(status.as_u16(), 200, "{}: {body}", kind.name);
        assert!(changed(&kind), "{}", kind.name);
    }
}
