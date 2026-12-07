//! What one commit to disk costs a system's writer, and what sharing it would buy: for 1, 4, 16, 64 and 256 writers
//! at once, each running a function that creates one record (the real path: router, door, writer, run, commit),
//! the runs a second and how long a run takes; beside it, the floors a plain SQLite table sets with one row per
//! commit and with k rows per commit. The floors show what a perfect group commit could reach. Not run with the
//! other tests:
//!
//!   HC_BENCH_DIR=/a/folder/on/the/disk cargo test --release --test bench_commit -- --ignored --nocapture
//!
//! The databases are made in a new folder inside `HC_BENCH_DIR` (the system's temp folder when unset) and removed
//! after. `HC_BENCH_SECS`: how long each line runs (3 by default). `HC_BENCH_FULLFSYNC=1`: on macOS, every commit
//! is flushed to the medium (F_FULLFSYNC), which a plain fsync there is not; elsewhere it changes nothing.
//! Nothing here connects anywhere: the requests go through the router in this process.
mod common;
use axum::http::{header, Request, StatusCode};
use cms_harness::db::Connection;
use common::*;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tower::ServiceExt;

const WRITERS: [usize; 5] = [1, 4, 16, 64, 256];

fn secs() -> Duration {
    Duration::from_secs_f64(std::env::var("HC_BENCH_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(3.0))
}

fn full_fsync() -> bool {
    std::env::var("HC_BENCH_FULLFSYNC").is_ok_and(|v| v == "1")
}

/// A plain table on a file of its own in `dir`, as the systems' writer opens its file (WAL, `synchronous` left as
/// SQLite has it): rows written `k` to a commit for `secs`. Commits a second and microseconds a commit.
fn floor(dir: &Path, k: usize) -> (f64, f64) {
    let conn = Connection::open(dir.join(format!("floor-{k}.db"))).unwrap();
    conn.use_wal();
    if full_fsync() {
        conn.execute_batch("PRAGMA fullfsync = ON").unwrap();
    }
    conn.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY, title TEXT NOT NULL, body TEXT NOT NULL); CREATE INDEX t_title ON t(title);").unwrap();
    let insert = |n: u64| conn.prepare("INSERT INTO t(title, body) VALUES (?1, 'b')").unwrap().execute([format!("n {n}")]).unwrap();
    let (start, mut commits, mut n) = (Instant::now(), 0u64, 0u64);
    while start.elapsed() < secs() {
        if k == 1 {
            insert(n);
            n += 1;
        } else {
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            for _ in 0..k {
                insert(n);
                n += 1;
            }
            conn.execute_batch("COMMIT").unwrap();
        }
        commits += 1;
    }
    let per_sec = commits as f64 / start.elapsed().as_secs_f64();
    (per_sec, 1e6 / per_sec)
}

/// What `writers` saw: runs answered, in how many seconds, the median and 99th percentile time of a run in
/// microseconds, and how many were answered busy (503: more runs in flight than one system may hold, `calls::SHARE`).
struct Line {
    runs: u64,
    secs: f64,
    median: u64,
    p99: u64,
    busy: u64,
}

/// `w` writers at once, each from an address of its own (one run at the writer per address at a time), each asking
/// for a run as soon as its last one is answered, for `secs`.
async fn writers(app: &cms_harness::Shared, w: usize) -> Line {
    let router = cms_harness::api::router(app.clone());
    let end = Instant::now() + secs();
    let start = Instant::now();
    let tasks: Vec<_> = (0..w)
        .map(|i| {
            let router = router.clone();
            tokio::spawn(async move {
                let peer: std::net::SocketAddr = format!("10.{}.{}.{}:4000", 1 + i / 62500, (i / 250) % 250, 1 + i % 250).parse().unwrap();
                let (mut took, mut busy, mut n) = (vec![], 0u64, 0u64);
                while Instant::now() < end {
                    let req = Request::get(format!("/_fn/one?n={i}-{n}"))
                        .header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36")
                        .extension(axum::extract::ConnectInfo(peer))
                        .body(axum::body::Body::empty())
                        .unwrap();
                    n += 1;
                    let asked = Instant::now();
                    let resp = router.clone().oneshot(req).await.unwrap();
                    let status = resp.status();
                    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
                    match status {
                        StatusCode::OK => took.push(asked.elapsed().as_micros() as u64),
                        // A client told busy waits a little before it asks again, as a browser would: one that
                        // asked again at once would only burn the time the runs need.
                        StatusCode::SERVICE_UNAVAILABLE => {
                            busy += 1;
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        s => panic!("{s}: {}", String::from_utf8_lossy(&body)),
                    }
                }
                (took, busy)
            })
        })
        .collect();
    let (mut took, mut busy) = (vec![], 0);
    for t in tasks {
        let (mine, b) = t.await.unwrap();
        took.extend(mine);
        busy += b;
    }
    let secs = start.elapsed().as_secs_f64();
    took.sort_unstable();
    let at = |q: f64| took.get(((took.len() as f64 * q) as usize).min(took.len().saturating_sub(1))).copied().unwrap_or(0);
    Line { runs: took.len() as u64, secs, median: at(0.5), p99: at(0.99), busy }
}

fn records(app: &cms_harness::Shared) -> i64 {
    app.conn().query_row("SELECT count(*) FROM records WHERE collection = 'posts'", [], |r| r.get(0)).unwrap()
}

/// A new folder for this run's databases, inside `HC_BENCH_DIR` (or the temp folder); removed when dropped.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand in release mode"]
async fn what_a_commit_costs_and_what_sharing_it_would_buy() {
    let base = std::env::var("HC_BENCH_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let folder = Folder(base.join(format!("hc-bench-commit-{}-{nanos}", std::process::id())));
    let dir = &folder.0;
    std::fs::create_dir_all(dir.join("systems/site")).unwrap();

    let ledger = cms_harness::store::open_ledger(&cms_harness::store::ledger_file(dir).to_string_lossy()).unwrap();
    let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
    let app = cms_harness::App::new(ledger, site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    if full_fsync() {
        app.conn().execute_batch("PRAGMA fullfsync = ON").unwrap();
    }
    let pragma = |name: &str| app.conn().query_row(&format!("PRAGMA {name}"), [], |r| r.get_ref(0).map(|v| format!("{v:?}"))).unwrap();
    println!();
    println!("{} {}, folder {}", std::env::consts::OS, std::env::consts::ARCH, dir.display());
    println!("writer: journal_mode {}, synchronous {}, fullfsync {}; {:.1} s a line", pragma("journal_mode"), pragma("synchronous"), pragma("fullfsync"), secs().as_secs_f64());

    println!();
    println!("floor: a plain table, k rows a commit      commits/s    rows/s   µs a commit   µs a row");
    let mut floors = vec![];
    for k in WRITERS {
        let (per_sec, us) = floor(dir, k);
        println!("  k = {k:<4} {:>39.0} {:>9.0} {:>13.1} {:>10.2}", per_sec, per_sec * k as f64, us, us / k as f64);
        floors.push(us);
    }

    let who = builder();
    ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "public_read": true, "fields": [{ "name": "title", "title": "Title", "type": "text" }, { "name": "body", "title": "Body", "type": "text" }], "note": "bench" }));
    ok(&app, &who, "write_site_file", json!({ "path": "_fn/one.js", "content": "export default function (req) { return db.create('posts', { title: 'n ' + req.query.n, body: 'b' }) }", "note": "bench" }));
    ok(&app, &who, "publish", json!({ "note": "bench" }));
    // Learnt as a function that writes, so every run after goes straight to the writer; and the engines warm.
    let before = records(&app);
    let warm = writers(&app, 4).await;
    assert_eq!((warm.busy, records(&app) - before), (0, warm.runs as i64));

    let mut lines = vec![];
    for w in WRITERS {
        let before = records(&app);
        let line = writers(&app, w).await;
        // Every run answered kept its record, and none more: what the line counted is what was written.
        assert_eq!(records(&app) - before, line.runs as i64, "{w} writers");
        lines.push(line);
    }
    // The work a shared commit cannot take away: the same runs with no flush at all (here only, on this bench's
    // own file, never what the server runs), sixteen at once, where the one writer is what limits. A perfect group
    // commit then gives w runs that work each and one commit of w rows (the k = w floor). A run writes more pages
    // than a floor's row, so its commits cost more: the estimate is on the high side.
    let synchronous = pragma("synchronous");
    app.conn().execute_batch("PRAGMA synchronous = OFF").unwrap();
    let before = records(&app);
    let calibration = writers(&app, 16).await;
    assert_eq!(records(&app) - before, calibration.runs as i64);
    app.conn().execute_batch("PRAGMA synchronous = FULL").unwrap();
    assert_eq!(pragma("synchronous"), synchronous);
    let work = calibration.secs * 1e6 / calibration.runs as f64;
    println!();
    println!("function runs that create one record      runs/s   median µs   p99 µs   busy/s   perfect group commit runs/s");
    for ((w, l), floor) in WRITERS.into_iter().zip(&lines).zip(&floors) {
        let perfect = w as f64 * 1e6 / (w as f64 * work + floor);
        println!("  {w:>3} writers at once {:>25.0} {:>11} {:>8} {:>8.0} {:>27.0}", l.runs as f64 / l.secs, l.median, l.p99, l.busy as f64 / l.secs, perfect);
    }
    println!("  calibration, 16 at once with no flush    {:>8.0} {:>11} {:>8}   (bench only: synchronous = OFF)", 1e6 / work, calibration.median, calibration.p99);
    println!("  (a run's work at the writer besides its commit: {work:.0} µs; a 1-row commit alone: {:.0} µs)", floors[0]);
    // What a count of the flushes (`strace -f -e trace=fdatasync,fsync`) is to be held against.
    println!("  (runs answered: {} warming up, {} in the lines, {} in the calibration)", warm.runs, lines.iter().map(|l| l.runs).sum::<u64>(), calibration.runs);
    drop(app);
}

/// A system whose content lives in its own database (`owncoll::moved`, `cms-harness move-content`) against the same
/// system not moved, on the path above (each run creates one record), at 1, 4 and 16 writers, `HC_BENCH_ROUNDS`
/// rounds (3 by default), each on new files. On a moved system runs share batches as on one not moved, and a batch
/// commits on both sides, at once once the system's database has record numbers set aside, else there first. `HC_BENCH_FULLFSYNC=1` flushes data.db's commits to the medium; the
/// system's database's commits are a plain fsync.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand in release mode"]
async fn a_moved_system_against_one_not_moved() {
    let base = std::env::var("HC_BENCH_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let rounds: usize = std::env::var("HC_BENCH_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(3);
    println!();
    println!("{} {}, {:.1} s a line, fullfsync on data.db {}", std::env::consts::OS, std::env::consts::ARCH, secs().as_secs_f64(), full_fsync());
    println!("round  content      writers   runs/s   median µs   p99 µs   busy/s");
    for round in 1..=rounds {
        for moved in [false, true] {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let folder = Folder(base.join(format!("hc-bench-moved-{}-{nanos}", std::process::id())));
            let dir = &folder.0;
            std::fs::create_dir_all(dir.join("systems/site")).unwrap();
            let ledger = cms_harness::store::open_ledger(&cms_harness::store::ledger_file(dir).to_string_lossy()).unwrap();
            let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
            let app = cms_harness::App::new(ledger, site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
            app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
            if full_fsync() {
                app.conn().execute_batch("PRAGMA fullfsync = ON").unwrap();
            }
            let who = builder();
            ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "public_read": true, "fields": [{ "name": "title", "title": "Title", "type": "text" }, { "name": "body", "title": "Body", "type": "text" }], "note": "bench" }));
            ok(&app, &who, "write_site_file", json!({ "path": "_fn/one.js", "content": "export default function (req) { return db.create('posts', { title: 'n ' + req.query.n, body: 'b' }) }", "note": "bench" }));
            ok(&app, &who, "create_record", json!({ "collection": "posts", "data": { "title": "first", "body": "b" }, "note": "bench" }));
            ok(&app, &who, "publish", json!({ "note": "bench" }));
            if moved {
                cms_harness::owncoll::moved::move_in(&app.system("site").unwrap()).unwrap();
            }
            let before = records(&app);
            let warm = writers(&app, 4).await;
            assert_eq!(records(&app) - before, warm.runs as i64);
            for w in [1, 4, 16] {
                let before = records(&app);
                let l = writers(&app, w).await;
                assert_eq!(records(&app) - before, l.runs as i64, "{w} writers");
                let content = if moved { "moved" } else { "not moved" };
                println!("  {round}    {content:<10} {w:>9} {:>8.0} {:>11} {:>8} {:>8.0}", l.runs as f64 / l.secs, l.median, l.p99, l.busy as f64 / l.secs);
            }
            if moved {
                let there: i64 = Connection::open(dir.join("systems/site/app.db")).unwrap().query_row("SELECT count(*) FROM posts", [], |r| r.get(0)).unwrap();
                assert_eq!(there, records(&app), "every record there too");
            }
            // A new draft: on a moved system its id is kept there too, under the system's write lock (`moved::new_id`).
            let mut took: Vec<u128> = (0..200)
                .map(|i| {
                    let t = Instant::now();
                    ok(&app, &who, "create_record", json!({ "collection": "posts", "data": { "title": format!("draft {i}"), "body": "b" }, "note": "bench" }));
                    t.elapsed().as_micros()
                })
                .collect();
            took.sort_unstable();
            let content = if moved { "moved" } else { "not moved" };
            println!("  {round}    {content:<10} new draft  median µs {:>8}   p99 µs {:>8}", took[took.len() / 2], took[took.len() * 99 / 100]);
            drop(app);
        }
    }
}

/// The command moving a system of many live rows (`HC_BENCH_ROWS`, 100,000 by default) into its own database, run
/// beside the server as another process: how long the move takes, and what a visitor's write sent every 200 ms
/// meanwhile gets (each write's wait; kept, or refused and in which words); then the move back (`--back`), the same.
/// `HC_BENCH_RSS=1` (macOS) runs each command under `/usr/bin/time -l`, which says its peak memory. Run alone:
/// `cargo test --release --test bench_commit a_move_of_many_rows -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn a_move_of_many_rows_and_the_writes_meanwhile() {
    let rows: usize = std::env::var("HC_BENCH_ROWS").ok().and_then(|s| s.parse().ok()).unwrap_or(100_000);
    let base = std::env::var("HC_BENCH_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let folder = Folder(base.join(format!("hc-bench-move-{}-{nanos}", std::process::id())));
    let dir = folder.0.clone();
    std::fs::create_dir_all(&dir).unwrap();
    let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
    let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
    cms_harness::systems::open_all(&app).unwrap();
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    // As an older version made it: its content in data.db, for the command to move.
    as_before(&app, "site");
    let who = builder();
    ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "read": "public", "create": "public",
        "fields": [{ "name": "title", "title": "Title", "type": "text" }, { "name": "body", "title": "Body", "type": "text" }], "note": "bench" }));
    ok(&app, &who, "publish", json!({ "note": "bench" }));
    app.conn()
        .execute_batch(&format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {rows}) \
             INSERT INTO records(collection, published, slug) SELECT 'posts', json_object('title', 'post ' || i, 'body', 'a body of a few words, ' || i), 'post-' || i FROM n"
        ))
        .unwrap();
    println!();
    println!("{} {}: {rows} live rows", std::env::consts::OS, std::env::consts::ARCH);
    let command = |args: &[&str]| {
        let bin = env!("CARGO_BIN_EXE_cms-harness");
        let mut c = match std::env::var("HC_BENCH_RSS").is_ok_and(|v| v == "1") {
            true => {
                let mut c = std::process::Command::new("/usr/bin/time");
                c.args(["-l", bin]);
                c
            }
            false => std::process::Command::new(bin),
        };
        c.args(args).env("HC_DATA", &dir);
        for unset in ["HC_DB", "HC_ORIGIN", "HC_DATABASE_URL", "HC_ADMIN_PASSWORD", "HC_TLS", "HC_READERS", "HC_TEST_OWNCOLL_HOLD"] {
            c.env_remove(unset);
        }
        c
    };
    for args in [&["move-content", "site"][..], &["move-content", "site", "--back"]] {
        let started = Instant::now();
        let mut child = command(args).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let (mut n, mut longest) = (0, Duration::ZERO);
        while child.try_wait().unwrap().is_none() {
            n += 1;
            let at = started.elapsed();
            let t = Instant::now();
            let app = app.clone();
            let got = tokio::task::spawn_blocking(move || cms_harness::access::submit(&app.conn(), "posts", &json!({ "title": format!("meanwhile {n}") }), &cms_harness::access::Submitter::Public(format!("bench {n}"))))
                .await
                .unwrap();
            let waited = t.elapsed();
            longest = longest.max(waited);
            match got {
                Ok(_) if waited > Duration::from_millis(50) => println!("  write at {:>6.2} s: kept after {:>6.2} s", at.as_secs_f64(), waited.as_secs_f64()),
                Ok(_) => {}
                Err(e) => println!("  write at {:>6.2} s: refused after {:>6.2} s: {e}", at.as_secs_f64(), waited.as_secs_f64()),
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let out = child.wait_with_output().unwrap();
        println!(
            "  {}: {:.2} s, {n} writes sent meanwhile, the longest wait {:.2} s; {}{}",
            args.join(" "),
            started.elapsed().as_secs_f64(),
            longest.as_secs_f64(),
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
        assert!(out.status.success());
    }
}

/// `HC_BENCH_CHANGES`, 10,000 by default.
fn changes() -> usize {
    std::env::var("HC_BENCH_CHANGES").ok().and_then(|s| s.parse().ok()).unwrap_or(10_000)
}

/// A site in a folder of its own whose collection `posts` holds `rows` live records and a function `/_fn/one` that
/// creates one, moved into its own database (`move-content`), prepared by this process.
fn moved_site(rows: usize, what: &str) -> (Folder, cms_harness::Shared) {
    let (folder, app) = site_of(rows, what);
    cms_harness::owncoll::moved::move_in(&app.system("site").unwrap()).unwrap();
    (folder, app)
}

/// `moved_site`, not moved.
fn site_of(rows: usize, what: &str) -> (Folder, cms_harness::Shared) {
    let base = std::env::var("HC_BENCH_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let folder = Folder(base.join(format!("hc-bench-{what}-{}-{nanos}", std::process::id())));
    let dir = &folder.0;
    std::fs::create_dir_all(dir.join("systems/site")).unwrap();
    let ledger = cms_harness::store::open_ledger(&cms_harness::store::ledger_file(dir).to_string_lossy()).unwrap();
    let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
    let app = cms_harness::App::new(ledger, site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let who = builder();
    ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "public_read": true, "fields": [{ "name": "title", "title": "Title", "type": "text" }, { "name": "body", "title": "Body", "type": "text" }], "note": "bench" }));
    ok(&app, &who, "write_site_file", json!({ "path": "_fn/one.js", "content": "export default function (req) { return db.create('posts', { title: 'n ' + req.query.n, body: 'b' }) }", "note": "bench" }));
    ok(&app, &who, "publish", json!({ "note": "bench" }));
    app.conn()
        .execute_batch(&format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {rows}) \
             INSERT INTO records(collection, published, slug) SELECT 'posts', json_object('title', 'post ' || i, 'body', 'a body of a few words, ' || i), 'post-' || i FROM n"
        ))
        .unwrap();
    (folder, app)
}

/// A start of the server (`cms-harness`, a process of its own) that copies in `HC_BENCH_CHANGES` changes another
/// program made in the system's database before it serves (`systems::starting`), under `/usr/bin/time -l` (macOS):
/// how long until it serves, and its peak memory, the server's alone (this process prepared the data before). Then
/// a start with nothing to catch up, for what the server holds without it. Run alone:
/// `cargo test --release --test bench_commit a_start_that_catches_up -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run by hand in release mode"]
async fn a_start_that_catches_up_many_changes() {
    let changes = changes();
    let (folder, app) = moved_site(changes, "start");
    drop(app);
    let dir = folder.0.clone();
    let there = Connection::open(dir.join("systems/site/app.db")).unwrap();
    there.execute(&format!("UPDATE posts SET title = title || '!' WHERE id IN (SELECT id FROM posts ORDER BY id LIMIT {changes})"), []).unwrap();
    drop(there);
    println!();
    println!("{} {}: {changes} rows changed there", std::env::consts::OS, std::env::consts::ARCH);
    for what in ["a start that catches up", "a start with nothing to catch up"] {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let mut c = std::process::Command::new("/usr/bin/time");
        c.args(["-l", env!("CARGO_BIN_EXE_cms-harness")]).env("HC_DATA", &dir).env("HC_PORT", port.to_string());
        for unset in ["HC_DB", "HC_HOST", "HC_ORIGIN", "HC_DATABASE_URL", "HC_ADMIN_PASSWORD", "HC_TLS", "HC_READERS", "HC_TEST_OWNCOLL_HOLD"] {
            c.env_remove(unset);
        }
        let started = Instant::now();
        let child = c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(started.elapsed() < Duration::from_secs(900), "not serving after 900 s");
            std::thread::sleep(Duration::from_millis(20));
        }
        let serving = started.elapsed();
        std::process::Command::new("pkill").args(["-TERM", "-P", &child.id().to_string()]).status().unwrap();
        let out = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        let peak: Vec<&str> = said.lines().map(str::trim).filter(|l| l.ends_with("maximum resident set size") || l.ends_with("peak memory footprint")).collect();
        let data = Connection::open(dir.join("systems/site/data.db")).unwrap();
        let copied: i64 = data.query_row("SELECT count(*) FROM records WHERE collection = 'posts' AND json_extract(published, '$.title') LIKE '%!'", [], |r| r.get(0)).unwrap();
        println!("  {what}: serving after {:.2} s; {}; {copied} of {changes} copied", serving.as_secs_f64(), peak.join("; "));
    }
}

/// A catch-up of many changes another program made in a moved system's database (`HC_BENCH_CHANGES`, 10,000 by
/// default: that many rows changed there, one line of the log each). First a visitor's write that comes before any
/// catch-up: it carries the copy in its own push up to `moved::CARRY` changes, and is refused at once past that; then
/// the catch-up on the writer, with no time limit as the server's background one (`catch_up_soon`), with a visitor's
/// write sent every 100 ms meanwhile: how long each took, what each write got. Run alone: `cargo test --release --test bench_commit a_catch_up_of_many -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run by hand in release mode"]
async fn a_catch_up_of_many_changes_and_the_writes_meanwhile() {
    let changes = changes();
    let (folder, app) = moved_site(changes, "catch-up");
    let dir = &folder.0;
    let sys = app.system("site").unwrap();
    let there = Connection::open(dir.join("systems/site/app.db")).unwrap();
    let outside = |mark: &str| there.execute(&format!("UPDATE posts SET title = title || '{mark}' WHERE id IN (SELECT id FROM posts ORDER BY id LIMIT {changes})"), []).unwrap();
    let router = cms_harness::api::router(app.clone());
    let write = |n: usize| {
        let router = router.clone();
        async move {
            let peer: std::net::SocketAddr = format!("10.9.{}.{}:4000", 1 + n / 250, 1 + n % 250).parse().unwrap();
            let req = Request::get(format!("/_fn/one?n=w{n}"))
                .header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36")
                .extension(axum::extract::ConnectInfo(peer))
                .body(axum::body::Body::empty())
                .unwrap();
            let t = Instant::now();
            let resp = router.oneshot(req).await.unwrap();
            let status = resp.status();
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let said = if status == StatusCode::OK { String::new() } else { format!(": {}", String::from_utf8_lossy(&body)) };
            (format!("{status} after {:.2} s{said}", t.elapsed().as_secs_f64()), status)
        }
    };
    let copied = |mark: &str| app.conn().query_row(&format!("SELECT count(*) FROM records WHERE collection = 'posts' AND json_extract(published, '$.title') LIKE '%{mark}'"), [], |r| r.get::<_, i64>(0)).unwrap();
    println!();
    println!("{} {}: {changes} rows changed there", std::env::consts::OS, std::env::consts::ARCH);
    outside("!");
    let (first, _) = write(0).await;
    println!("  a write before any catch-up: {first}; {} of {changes} copied", copied("!"));
    outside("?");
    let started = Instant::now();
    let job = tokio::task::spawn_blocking(move || {
        let t = Instant::now();
        let done = cms_harness::owncoll::moved::catch_up(&sys);
        (done, t.elapsed())
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let mut n = 0;
    while !job.is_finished() {
        n += 1;
        let at = started.elapsed();
        let (got, _) = write(n).await;
        println!("  write at {:>5.2} s: {got}", at.as_secs_f64());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (done, took) = job.await.unwrap();
    println!("  the catch-up: {:.2} s, {done:?}; {} of {changes} copied", took.as_secs_f64(), copied("?"));
    let (after, status) = write(n + 1).await;
    println!("  a write after: {after}");
    assert_eq!(status, StatusCode::OK);
}

/// A definition published on a collection of `HC_BENCH_ROWS` live records (100,000 by default), not moved and moved
/// (`move-content`), each change on a fresh site: a field added, one added with a default (every record converted),
/// and a text field made rich text (every value converted). How long each publish takes. Run alone:
/// `cargo test --release --test bench_commit a_definition_published -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn a_definition_published_on_many_rows_moved_and_not() {
    let rows: usize = std::env::var("HC_BENCH_ROWS").ok().and_then(|s| s.parse().ok()).unwrap_or(100_000);
    println!();
    println!("{} {}: {rows} live rows", std::env::consts::OS, std::env::consts::ARCH);
    let changes = [
        ("a field added", json!({ "add_fields": [{ "name": "note", "title": "Note", "type": "text" }] })),
        ("a field added with a default", json!({ "add_fields": [{ "name": "mood", "title": "Mood", "type": "text", "default": "good" }] })),
        ("text made rich text", json!({ "change_fields": [{ "name": "body", "type": "richtext" }] })),
    ];
    for (what, change) in changes {
        for moved in [false, true] {
            let (_folder, app) = site_of(rows, "defs");
            if moved {
                cms_harness::owncoll::moved::move_in(&app.system("site").unwrap()).unwrap();
            }
            let mut args = change.clone();
            args["name"] = json!("posts");
            args["note"] = json!("bench");
            ok(&app, &builder(), "update_collection", args);
            let started = Instant::now();
            ok(&app, &builder(), "publish", json!({ "note": "bench" }));
            println!("  {what}, {}: {:.2} s", if moved { "moved" } else { "not moved" }, started.elapsed().as_secs_f64());
        }
    }
}

/// An 端 (`b`) whose collection holds `HC_BENCH_ROWS` live records (100,000 by default) moved into another system
/// (`move_end`), each way on a fresh environment: neither system keeping its content in its own database, the one
/// it leaves, the one it goes to, both. How long the move takes (the backups of both systems before it included).
/// Run alone: `cargo test --release --test bench_commit an_end_moved -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn an_end_moved_with_many_rows_moved_and_not() {
    let rows: usize = std::env::var("HC_BENCH_ROWS").ok().and_then(|s| s.parse().ok()).unwrap_or(100_000);
    println!();
    println!("{} {}: {rows} live rows", std::env::consts::OS, std::env::consts::ARCH);
    for (from, to) in [(false, false), (true, false), (false, true), (true, true)] {
        let base = std::env::var("HC_BENCH_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let folder = Folder(base.join(format!("hc-bench-end-{}-{nanos}", std::process::id())));
        let dir = &folder.0;
        std::fs::create_dir_all(dir.join("systems/site")).unwrap();
        let ledger = cms_harness::store::open_ledger(&cms_harness::store::ledger_file(dir).to_string_lossy()).unwrap();
        let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
        let app = cms_harness::App::new(ledger, site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        let who = builder();
        ok(&app, &who, "set_end", json!({ "name": "b", "title": "b", "note": "bench" }));
        ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "public_read": true, "fields": [{ "name": "title", "title": "Title", "type": "text" }, { "name": "body", "title": "Body", "type": "text" }], "note": "bench" }));
        ok(&app, &who, "write_site_file", json!({ "path": "b/index.html", "content": "{% for p in collection('posts') %}{{ p.title }}{% endfor %}", "note": "bench" }));
        ok(&app, &who, "publish", json!({ "note": "bench" }));
        app.conn()
            .execute_batch(&format!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {rows}) \
                 INSERT INTO records(collection, published, slug) SELECT 'posts', json_object('title', 'post ' || i, 'body', 'a body of a few words, ' || i), 'post-' || i FROM n"
            ))
            .unwrap();
        ok(&app, &who, "create_system", json!({ "name": "staff", "title": "Staff", "note": "bench" }));
        as_before(&app, "staff");
        ok(&app, &who, "create_collection", json!({ "system": "staff", "name": "docs", "title": "Docs", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "bench" }));
        ok(&app, &who, "publish", json!({ "system": "staff", "note": "bench" }));
        for (moved, name) in [(from, "site"), (to, "staff")] {
            if moved {
                cms_harness::owncoll::moved::move_in(&app.system(name).unwrap()).unwrap();
            }
        }
        let started = Instant::now();
        ok(&app, &who, "move_end", json!({ "name": "b", "to": "staff", "confirm": "b", "note": "bench" }));
        let took = started.elapsed().as_secs_f64();
        let said = |m: bool| if m { "in its own database" } else { "in data.db" };
        println!("  from {} to {}: {took:.2} s", said(from), said(to));
    }
}

/// The only 端 (`x`) of a system (`shop`) moved with its whole back end: its collection `items` holding
/// `HC_BENCH_ROWS` live records (100,000 by default), and a table of its back end's own (`stock`) holding as many
/// rows. Each way on a fresh environment: `shop` not keeping its content in its own database, into a new system
/// (which does, since systems are made so: the file moved, then the content moved in); `shop` keeping it there, into a new system and into one that keeps it there too (the back end's
/// tables copied); `shop` not, into such a one. How long the move takes (the backups of both systems before it
/// included). Run alone: `cargo test --release --test bench_commit a_whole_back_end -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn a_whole_back_end_moved_with_many_rows() {
    let rows: usize = std::env::var("HC_BENCH_ROWS").ok().and_then(|s| s.parse().ok()).unwrap_or(100_000);
    println!();
    println!("{} {}: {rows} live rows, {rows} rows of the back end's own", std::env::consts::OS, std::env::consts::ARCH);
    for (from, to) in [(false, None), (true, None), (true, Some(true)), (false, Some(true))] {
        let base = std::env::var("HC_BENCH_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let folder = Folder(base.join(format!("hc-bench-whole-{}-{nanos}", std::process::id())));
        let dir = &folder.0;
        std::fs::create_dir_all(dir.join("systems/site")).unwrap();
        let ledger = cms_harness::store::open_ledger(&cms_harness::store::ledger_file(dir).to_string_lossy()).unwrap();
        let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
        let app = cms_harness::App::new(ledger, site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        let who = builder();
        ok(&app, &who, "create_system", json!({ "name": "shop", "title": "Shop", "note": "bench" }));
        as_before(&app, "shop");
        // Each 端 its own people, as a move asks.
        app.system("shop").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
        ok(&app, &who, "set_end", json!({ "system": "shop", "name": "x", "title": "x", "note": "bench" }));
        ok(&app, &who, "create_collection", json!({ "system": "shop", "name": "items", "title": "Items", "public_read": true, "fields": [{ "name": "title", "title": "Title", "type": "text" }, { "name": "body", "title": "Body", "type": "text" }], "note": "bench" }));
        ok(&app, &who, "write_site_file", json!({ "system": "shop", "path": "x/index.html", "content": "{% for p in collection('items') %}{{ p.title }}{% endfor %}", "note": "bench" }));
        let stock = format!("CREATE TABLE stock(id INTEGER PRIMARY KEY, item INTEGER, n INTEGER NOT NULL); WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {rows}) INSERT INTO stock(item, n) SELECT i, i % 7 FROM n; CREATE INDEX stock_by_item ON stock(item);");
        ok(&app, &who, "write_site_file", json!({ "system": "shop", "path": "_server/migrations/001-stock.sql", "content": stock, "note": "bench" }));
        ok(&app, &who, "publish", json!({ "system": "shop", "note": "bench" }));
        app.system("shop")
            .unwrap()
            .conn()
            .execute_batch(&format!(
                "DELETE FROM sqlite_sequence WHERE name = 'records'; INSERT INTO sqlite_sequence(name, seq) VALUES ('records', 1000); WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {rows}) \
                 INSERT INTO records(collection, published, slug) SELECT 'items', json_object('title', 'item ' || i, 'body', 'a body of a few words, ' || i), 'item-' || i FROM n"
            ))
            .unwrap();
        if from {
            cms_harness::owncoll::moved::move_in(&app.system("shop").unwrap()).unwrap();
        }
        let mut args = json!({ "name": "x", "to": "staff", "confirm": "x", "note": "bench" });
        match to {
            None => args["new_title"] = json!("Staff"),
            Some(moved) => {
                ok(&app, &who, "create_system", json!({ "name": "staff", "title": "Staff", "note": "bench" }));
                as_before(&app, "staff");
                ok(&app, &who, "create_collection", json!({ "system": "staff", "name": "docs", "title": "Docs", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "bench" }));
                ok(&app, &who, "publish", json!({ "system": "staff", "note": "bench" }));
                if moved {
                    cms_harness::owncoll::moved::move_in(&app.system("staff").unwrap()).unwrap();
                }
            }
        }
        let started = Instant::now();
        let out = ok(&app, &who, "move_end", args);
        let took = started.elapsed().as_secs_f64();
        assert_eq!(out["app_data"], true, "{out}");
        let own = Connection::open(dir.join("systems/staff/app.db")).unwrap();
        let n: i64 = own.query_row("SELECT count(*) FROM stock", [], |r| r.get(0)).unwrap();
        assert_eq!(n as usize, rows);
        let said = |m: bool| if m { "in its own database" } else { "in data.db" };
        let into = match to {
            None => "a new system".to_string(),
            Some(m) => format!("a system whose content is {}", said(m)),
        };
        println!("  content {}, into {into}: {took:.2} s", said(from));
    }
}

/// What making a system costs with its content in its own database from its first moment (`owncoll::moved::start`),
/// against one whose own database is on a server, which keeps its content in data.db (its address set for it alone;
/// nothing connects to it): a new data folder's first open, and `create_system`. Milliseconds, the median and the
/// slowest of `HC_BENCH_ROUNDS` (20) of each, the two taken in turn; the files opened as the program opens them. Run
/// alone: `cargo test --release --test bench_commit a_system_made_new -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn a_system_made_new_in_its_own_database_and_in_data_db() {
    let rounds: usize = std::env::var("HC_BENCH_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
    let base = std::env::var("HC_BENCH_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let folder = Folder(base.join(format!("hc-bench-made-{}", std::process::id())));
    let server = "postgres://nobody@127.0.0.1:1/none";
    let said = |what: &str, ms: &mut [Vec<f64>; 2]| {
        for (k, kind) in ["in its own database", "in data.db"].iter().enumerate() {
            ms[k].sort_by(f64::total_cmp);
            println!("  {what}, content {kind}: median {:.1} ms, slowest {:.1} ms", ms[k][ms[k].len() / 2], ms[k][ms[k].len() - 1]);
        }
    };
    let mut ms = [vec![], vec![]];
    for i in 0..rounds {
        for (k, times) in ms.iter_mut().enumerate() {
            let dir = folder.0.join(format!("new-{i}-{k}"));
            std::fs::create_dir_all(&dir).unwrap();
            match k {
                0 => std::env::remove_var("HC_SYSTEM_DB_SITE"),
                _ => std::env::set_var("HC_SYSTEM_DB_SITE", server),
            }
            let started = Instant::now();
            let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
            times.push(started.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(cms_harness::owncoll::moved::is_moved(&env.site).unwrap(), k == 0);
        }
    }
    std::env::remove_var("HC_SYSTEM_DB_SITE");
    said("a new data folder's first open", &mut ms);
    let dir = folder.0.join("systems-made");
    std::fs::create_dir_all(&dir).unwrap();
    let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
    let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let mut ms = [vec![], vec![]];
    for i in 0..rounds {
        for (k, times) in ms.iter_mut().enumerate() {
            let name = format!("s{k}-{i}");
            if k == 1 {
                std::env::set_var(cms_harness::appdata::env_key(&name), server);
            }
            let started = Instant::now();
            ok(&app, &builder(), "create_system", json!({ "name": name, "title": "bench", "note": "bench" }));
            times.push(started.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(cms_harness::owncoll::moved::is_moved(&app.system(&name).unwrap().read()).unwrap(), k == 0);
        }
    }
    said("create_system", &mut ms);
}

/// The only 端 (`x`) of a system whose content is in its own database (`shop`) moved into a new system with its whole
/// back end, whose table `stock` holds `HC_BENCH_BACK_END_ROWS` rows of about 1 KB each (100,000 and 1,000,000 by
/// default, comma-separated), the move in a process of its own (`child_moves_x`) under `/usr/bin/time -l` (macOS):
/// its peak memory against the table's size, and how long the move takes (the backup before it included). Beside it,
/// the same back end of a system whose content is in `data.db`, whose file moves whole. Run alone:
/// `cargo test --release --test bench_commit a_whole_back_end_moved_peak -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn a_whole_back_end_moved_peak_memory() {
    let sizes: Vec<usize> = std::env::var("HC_BENCH_BACK_END_ROWS").ok().map_or_else(|| vec![100_000, 1_000_000], |s| s.split(',').filter_map(|n| n.trim().parse().ok()).collect());
    println!();
    println!("{} {}: a back end's table of about 1 KB a row", std::env::consts::OS, std::env::consts::ARCH);
    for (rows, moved) in sizes.into_iter().flat_map(|n| [(n, true), (n, false)]) {
        let base = std::env::var("HC_BENCH_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let folder = Folder(base.join(format!("hc-bench-peak-{}-{nanos}", std::process::id())));
        let dir = &folder.0;
        std::fs::create_dir_all(dir.join("systems/site")).unwrap();
        {
            let ledger = cms_harness::store::open_ledger(&cms_harness::store::ledger_file(dir).to_string_lossy()).unwrap();
            let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
            let app = cms_harness::App::new(ledger, site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
            cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
            let who = builder();
            ok(&app, &who, "create_system", json!({ "name": "shop", "title": "Shop", "note": "bench" }));
            // Made new, its content is in its own database, which changes places with the one the new system was made
            // with; the other as an older version made it (`as_before`: its content in data.db), its back end's
            // tables copied into the new system's own database.
            if !moved {
                as_before(&app, "shop");
            }
            app.system("shop").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
            ok(&app, &who, "set_end", json!({ "system": "shop", "name": "x", "title": "x", "note": "bench" }));
            ok(&app, &who, "create_collection", json!({ "system": "shop", "name": "items", "title": "Items", "public_read": true, "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "bench" }));
            ok(&app, &who, "create_record", json!({ "system": "shop", "collection": "items", "data": { "title": "one" }, "note": "bench" }));
            ok(&app, &who, "write_site_file", json!({ "system": "shop", "path": "x/index.html", "content": "{% for p in collection('items') %}{{ p.title }}{% endfor %}", "note": "bench" }));
            let stock = format!("CREATE TABLE stock(id INTEGER PRIMARY KEY, item INTEGER, note TEXT); WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {rows}) INSERT INTO stock(item, note) SELECT i, printf('%.1000c', 'x') || i FROM n;");
            ok(&app, &who, "write_site_file", json!({ "system": "shop", "path": "_server/migrations/001-stock.sql", "content": stock, "note": "bench" }));
            ok(&app, &who, "publish", json!({ "system": "shop", "note": "bench" }));
            assert_eq!(cms_harness::owncoll::moved::is_moved(&app.system("shop").unwrap().read()).unwrap(), moved);
        }
        let size = std::fs::metadata(dir.join("systems/shop/app.db")).unwrap().len();
        let out = std::process::Command::new("/usr/bin/time")
            .arg("-l")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "child_moves_x", "--ignored", "--nocapture", "--test-threads=1"])
            .env("HC_BENCH_MOVE_DIR", dir)
            .output()
            .unwrap();
        let (said, err) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && said.contains("app_data true"), "{said}{err}");
        let took = said.lines().find_map(|l| l.split("moved in ").nth(1)).unwrap_or("?").to_string();
        let peak: Vec<&str> = err.lines().map(str::trim).filter(|l| l.ends_with("maximum resident set size") || l.ends_with("peak memory footprint")).collect();
        let how = if moved { "its own database changing places" } else { "its tables copied" };
        println!("  {rows} rows, app.db {} MB, {how}: moved in {took}; {}", size / 1_000_000, peak.join("; "));
    }
}

/// The peak memory of a 端 moved with a collection of `HC_BENCH_RECORDS` live records of about 1 KB each (100,000 and
/// 1,000,000 by default) into a new system, which keeps its content in its own database: the records are written
/// into its table there, each with a version of its own in the last release (its text) and a file it uses. The source
/// as an older version made it (`as_before`), its records in data.db.
#[test]
#[ignore]
fn an_end_moved_with_many_records_peak_memory() {
    let sizes: Vec<usize> = std::env::var("HC_BENCH_RECORDS").ok().map_or_else(|| vec![100_000, 1_000_000], |s| s.split(',').filter_map(|n| n.trim().parse().ok()).collect());
    println!();
    println!("{} {}: a collection of records of about 1 KB each", std::env::consts::OS, std::env::consts::ARCH);
    for records in sizes {
        let base = std::env::var("HC_BENCH_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let folder = Folder(base.join(format!("hc-bench-records-{}-{nanos}", std::process::id())));
        let dir = &folder.0;
        std::fs::create_dir_all(dir.join("systems/site")).unwrap();
        {
            let ledger = cms_harness::store::open_ledger(&cms_harness::store::ledger_file(dir).to_string_lossy()).unwrap();
            let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
            let app = cms_harness::App::new(ledger, site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
            cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
            let who = builder();
            ok(&app, &who, "create_system", json!({ "name": "shop", "title": "Shop", "note": "bench" }));
            as_before(&app, "shop");
            app.system("shop").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
            ok(&app, &who, "set_end", json!({ "system": "shop", "name": "x", "title": "x", "note": "bench" }));
            ok(&app, &who, "create_collection", json!({ "system": "shop", "name": "items", "title": "Items", "public_read": true, "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "bench" }));
            ok(&app, &who, "write_site_file", json!({ "system": "shop", "path": "x/index.html", "content": "{% for p in collection('items') %}{{ p.title }}{% endfor %}", "note": "bench" }));
            ok(&app, &who, "publish", json!({ "system": "shop", "note": "bench" }));
            // With their slugs, as the harness writes them: without, the first start reads them all to give them one
            // (`routes::backfill`), before the move.
            let fill = format!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {records}) INSERT INTO records(collection, published, slug) SELECT 'items', json_object('title', printf('%.1000c', 'x') || i), 'r' || i FROM n;
                 INSERT INTO versions(release_id, target, doc, actor, note) SELECT (SELECT max(id) FROM releases), 'record:' || id, published, 'bench', 'bench' FROM records WHERE collection = 'items';
                 INSERT INTO file_uses(name, record) SELECT printf('%032x.png', id), id FROM records WHERE collection = 'items';"
            );
            app.system("shop").unwrap().conn().execute_batch(&fill).unwrap();
        }
        let size = std::fs::metadata(dir.join("systems/shop/data.db")).unwrap().len();
        let out = std::process::Command::new("/usr/bin/time")
            .arg("-l")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "child_moves_x", "--ignored", "--nocapture", "--test-threads=1"])
            .env("HC_BENCH_MOVE_DIR", dir)
            .output()
            .unwrap();
        let (said, err) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && said.contains("moved in"), "{said}{err}");
        let lab = cms_harness::db::Connection::open(dir.join("systems/lab/app.db")).unwrap();
        let there: i64 = lab.query_row("SELECT count(*) FROM items", [], |r| r.get(0)).unwrap();
        assert_eq!(there, records as i64);
        let data = cms_harness::db::Connection::open(dir.join("systems/lab/data.db")).unwrap();
        let (versions, uses): (i64, i64) = data.query_row("SELECT (SELECT count(*) FROM versions WHERE target LIKE 'record:%'), (SELECT count(*) FROM file_uses)", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((versions, uses), (records as i64, records as i64));
        let took = said.lines().find_map(|l| l.split("moved in ").nth(1)).unwrap_or("?").to_string();
        let peak: Vec<&str> = err.lines().map(str::trim).filter(|l| l.ends_with("maximum resident set size") || l.ends_with("peak memory footprint")).collect();
        println!("  {records} records, each with a version and a file it uses, data.db {} MB: moved in {took}; {}", size / 1_000_000, peak.join("; "));
    }
}

/// The child of `a_whole_back_end_moved_peak_memory` and `an_end_moved_with_many_records_peak_memory`: 端 `x` moved
/// into a new system, how long it takes and whether the back end went said.
#[test]
#[ignore]
fn child_moves_x() {
    let Ok(dir) = std::env::var("HC_BENCH_MOVE_DIR") else { return };
    let dir = PathBuf::from(dir);
    let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
    let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
    cms_harness::systems::open_all(&app).unwrap();
    let started = Instant::now();
    let out = ok(&app, &builder(), "move_end", json!({ "name": "x", "to": "lab", "new_title": "Lab", "confirm": "x", "note": "bench" }));
    println!("moved in {:.2} s; app_data {}", started.elapsed().as_secs_f64(), out["app_data"]);
}

/// A take-out of a system whose collection holds `HC_BENCH_TAKE_OUT_RECORDS` live records of about 1 KB each
/// (1,000,000 by default, comma-separated), its content in data.db as an older version made it (`as_before`), in a
/// process of its own (`child_takes_out`) under `/usr/bin/time -l` (macOS): how long it takes and its peak memory
/// against the records' size, each with an old address. No page lists them, and the collection has no record pages;
/// with `HC_BENCH_TAKE_OUT_PAGES` set it is a public collection of system `site` with a page for each record, and the
/// take-out writes every record's page and the sitemap too (`HC_BENCH_TAKE_OUT_CAUGHT_UP`: the records pushed into
/// the system's own database before, not by the take-out). Run alone:
/// `cargo test --release --test bench_commit a_take_out_of_many_records_peak -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn a_take_out_of_many_records_peak_memory() {
    let sizes: Vec<usize> = std::env::var("HC_BENCH_TAKE_OUT_RECORDS").ok().map_or_else(|| vec![1_000_000], |s| s.split(',').filter_map(|n| n.trim().parse().ok()).collect());
    println!();
    let pages = std::env::var_os("HC_BENCH_TAKE_OUT_PAGES").is_some();
    let system = if pages { "site" } else { "shop" };
    println!("{} {}: a take-out of a collection of records of about 1 KB each{}", std::env::consts::OS, std::env::consts::ARCH, if pages { ", each with its page" } else { "" });
    for records in sizes {
        let base = std::env::var("HC_BENCH_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let folder = Folder(base.join(format!("hc-bench-take-out-{}-{nanos}", std::process::id())));
        let dir = &folder.0;
        std::fs::create_dir_all(dir.join("systems/site")).unwrap();
        {
            let ledger = cms_harness::store::open_ledger(&cms_harness::store::ledger_file(dir).to_string_lossy()).unwrap();
            let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
            let app = cms_harness::App::new(ledger, site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
            cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
            let who = builder();
            if pages {
                app.system("site").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
                ok(&app, &who, "create_collection", json!({ "name": "items", "title": "Items", "read": "public", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "bench" }));
                ok(&app, &who, "write_site_file", json!({ "path": "items/_item.html", "content": "<h1>{{ item.title }}</h1>", "note": "bench" }));
                ok(&app, &who, "publish", json!({ "note": "bench" }));
            } else {
                ok(&app, &who, "create_system", json!({ "name": "shop", "title": "Shop", "note": "bench" }));
                as_before(&app, "shop");
                app.system("shop").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
                ok(&app, &who, "set_end", json!({ "system": "shop", "name": "x", "title": "x", "note": "bench" }));
                ok(&app, &who, "create_collection", json!({ "system": "shop", "name": "items", "title": "Items", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "bench" }));
                ok(&app, &who, "write_site_file", json!({ "system": "shop", "path": "x/index.html", "content": "<h1>Shop</h1>", "note": "bench" }));
                ok(&app, &who, "publish", json!({ "system": "shop", "note": "bench" }));
            }
            let fill = format!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {records}) INSERT INTO records(collection, published, slug) SELECT 'items', json_object('title', printf('%.1000c', 'x') || i), 'r' || i FROM n;
                 INSERT INTO url_history(collection, slug, record_id) SELECT collection, 'old-' || slug, id FROM records WHERE collection = 'items';"
            );
            app.system(system).unwrap().conn().execute_batch(&fill).unwrap();
            // Records written into data.db of a system whose content is in its own database wait there to be
            // pushed (`own_out`), which a take-out does first (`owncoll::moved::catch_up_on`): with
            // `HC_BENCH_TAKE_OUT_CAUGHT_UP` set they are pushed here, so the take-out alone is measured.
            if std::env::var_os("HC_BENCH_TAKE_OUT_CAUGHT_UP").is_some() {
                cms_harness::owncoll::moved::catch_up(&app.system(system).unwrap()).unwrap();
            }
        }
        let size = std::fs::metadata(dir.join(format!("systems/{system}/data.db"))).unwrap().len();
        let out = std::process::Command::new("/usr/bin/time")
            .arg("-l")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "child_takes_out", "--ignored", "--nocapture", "--test-threads=1"])
            .env("HC_BENCH_TAKE_OUT_DIR", dir)
            .env("HC_BENCH_TAKE_OUT_SYSTEM", system)
            .output()
            .unwrap();
        let (said, err) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && said.contains("taken out in"), "{said}{err}");
        let taken = dir.join("taken");
        let db = Connection::open(taken.join("data/collections.db")).unwrap();
        let there: i64 = db.query_row("SELECT count(*) FROM items", [], |r| r.get(0)).unwrap();
        let old: i64 = db.query_row("SELECT count(*) FROM _old_slugs o JOIN items t ON t.id = o.id WHERE o.slug = 'old-' || t._slug", [], |r| r.get(0)).unwrap();
        assert_eq!((there, old), (records as i64, records as i64));
        let listed = std::fs::metadata(taken.join("data/collections/items.json")).unwrap().len();
        let took = said.lines().find_map(|l| l.split("taken out in ").nth(1)).unwrap_or("?").to_string();
        let peak: Vec<&str> = err.lines().map(str::trim).filter(|l| l.ends_with("maximum resident set size") || l.ends_with("peak memory footprint")).collect();
        let written = said.lines().find_map(|l| l.strip_prefix("pages ")).unwrap_or("?").to_string();
        for phase in ["opened: ", "taken out: "] {
            if let Some(l) = said.lines().find_map(|l| l.split_once(phase).map(|(_, l)| l)) {
                println!("    {phase}{l}");
            }
        }
        // The sitemap the take-out wrote: its files, and the addresses they list together.
        let sitemap = std::fs::read_to_string(taken.join("site/sitemap.xml")).unwrap_or_default();
        let parts = sitemap.matches("<sitemap>").count();
        let addresses: usize = match parts {
            0 => sitemap.matches("<url>").count(),
            _ => (1..=parts).map(|k| std::fs::read_to_string(taken.join(format!("site/sitemap-{k}.xml"))).unwrap().matches("<url>").count()).sum(),
        };
        println!("  {records} records, data.db {} MB, items.json {} MB, pages {written}, sitemap {parts} files of {addresses} addresses: taken out in {took}; {}", size / 1_000_000, listed / 1_000_000, peak.join("; "));
    }
}

/// The child of `a_take_out_of_many_records_peak_memory`: system `shop` (or `HC_BENCH_TAKE_OUT_SYSTEM`) taken out into
/// `taken`, how long it took and how many pages it wrote.
#[tokio::test]
#[ignore]
async fn child_takes_out() {
    let Ok(dir) = std::env::var("HC_BENCH_TAKE_OUT_DIR") else { return };
    let dir = PathBuf::from(dir);
    let env = cms_harness::store::open_environment(&dir, &dir.join("harness.db")).unwrap();
    let app = cms_harness::App::new(env.ledger, env.site, dir.clone(), "http://127.0.0.1:4200".into(), "bench".into());
    cms_harness::systems::open_all(&app).unwrap();
    let system = std::env::var("HC_BENCH_TAKE_OUT_SYSTEM").unwrap_or_else(|_| "shop".into());
    println!("opened: {}", malloc_said());
    // The most the allocator had in use at once, looked at every 50 ms while the take-out runs.
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let most = std::thread::spawn({
        let done = done.clone();
        move || {
            let mut most = (0, 0.0);
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let now = malloc_in_use();
                if now > most.0 {
                    most = (now, started_at().elapsed().as_secs_f64());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            most
        }
    });
    let started = Instant::now();
    let taken = cms_harness::export::take_out(&app, &app.system(&system).unwrap(), &dir.join("taken")).await.unwrap();
    println!("taken out in {:.2} s", started.elapsed().as_secs_f64());
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let (most, at) = most.join().unwrap();
    println!("taken out: {}; at most {} MB in use, {at:.0} s after it was opened", malloc_said(), most / 1_000_000);
    println!("pages {}", taken.site.pages);
}

/// When the child's first look at its memory was.
fn started_at() -> Instant {
    static AT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *AT.get_or_init(Instant::now)
}

#[cfg(target_os = "macos")]
fn malloc_in_use() -> usize {
    malloc_stats().size_in_use
}

#[cfg(not(target_os = "macos"))]
fn malloc_in_use() -> usize {
    0
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Default)]
struct Stats {
    _blocks_in_use: u32,
    size_in_use: usize,
    _max_size_in_use: usize,
    size_allocated: usize,
}

#[cfg(target_os = "macos")]
fn malloc_stats() -> Stats {
    unsafe extern "C" {
        fn malloc_zone_statistics(zone: *mut std::ffi::c_void, stats: *mut Stats);
    }
    let mut m = Stats::default();
    unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut m) };
    m
}

/// What the process's allocator holds (macOS, every zone: Rust's and SQLite's alike): in use, and taken from the
/// system (what is freed stays taken, and resident); and the process's resident size.
#[cfg(target_os = "macos")]
fn malloc_said() -> String {
    started_at();
    let m = malloc_stats();
    let rss = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    format!("malloc in use {} MB, taken {} MB; resident {} MB", m.size_in_use / 1_000_000, m.size_allocated / 1_000_000, rss.parse::<usize>().unwrap_or(0) * 1024 / 1_000_000)
}

#[cfg(not(target_os = "macos"))]
fn malloc_said() -> String {
    String::new()
}
