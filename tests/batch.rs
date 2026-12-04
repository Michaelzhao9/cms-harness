//! Function runs at the writer that share one commit (`System::join`): runs that come while the writer is busy
//! (another run, or a flush) go in one transaction, and its one commit is the flush for all of them. Each run's
//! answer waits for that commit. A run that fails undoes only itself; a commit that fails fails every run in it,
//! each told so; a run that joined a batch and takes longer than the batch may wait is stopped, undone, and run
//! again alone, which the function log says.
//!
//! A batch forms here because the test holds the writer while the runs come, then lets go: a Mac's flush is too
//! quick for one to form by itself.
mod common;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tower::ServiceExt;

/// The commits the SQLite file `db` has had since its write-ahead log last began, with the log's salt (as in
/// `tests/commits.rs`).
fn logged(db: &str) -> (u32, u64) {
    let Ok(log) = std::fs::read(format!("{db}-wal")) else { return (0, 0) };
    if log.len() < 32 {
        return (0, 0);
    }
    let at = |b: &[u8], i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
    let (page, salt) = (at(&log, 8) as usize, (at(&log, 16), at(&log, 20)));
    let mut commits = 0;
    for frame in log[32..].chunks_exact(24 + page) {
        if (at(frame, 8), at(frame, 12)) != salt {
            break;
        }
        commits += u64::from(at(frame, 4) != 0);
    }
    (salt.0, commits)
}

const ONE: &str = "export default function (req) { if (req.query.fail) throw new Error('on purpose'); return db.create('posts', { title: req.query.n }) }";
/// Writes, then works for `ms` with no data call, then writes again.
const SLOW: &str = "export default function (req) { db.create('posts', { title: 'a ' + req.query.n }); const until = Date.now() + Number(req.query.ms || 0); while (Date.now() < until) {} return db.create('posts', { title: 'b ' + req.query.n }) }";

/// A system with the two functions, and a record titled `boom` that its commit refuses: a deferred foreign key it
/// breaks, which SQLite checks only when the transaction commits.
fn system(app: Shared) -> Shared {
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "Posts", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/one.js", "content": ONE, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/slow.js", "content": SLOW, "note": "t" }));
    publish_all(&app);
    app.conn()
        .execute_batch(
            "CREATE TABLE boom_parent(id INTEGER PRIMARY KEY);
             CREATE TABLE boom_child(p INTEGER REFERENCES boom_parent(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER boom AFTER INSERT ON records WHEN json_extract(new.published, '$.title') = 'boom' BEGIN INSERT INTO boom_child(p) VALUES (42); END;",
        )
        .unwrap();
    app
}

static PEER: AtomicU32 = AtomicU32::new(1);

/// A call to a function from an address of its own (one run at the writer per address at a time): its status,
/// its body, and when it was answered.
async fn ask(app: &Shared, path: &str) -> (StatusCode, Value, Instant) {
    let n = PEER.fetch_add(1, Ordering::Relaxed);
    let peer: std::net::SocketAddr = format!("10.9.{}.{}:4000", n / 250 % 250, 1 + n % 250).parse().unwrap();
    let req = Request::get(path).header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36").extension(ConnectInfo(peer)).body(axum::body::Body::empty()).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), Instant::now())
}

fn rows(app: &Shared, title: &str) -> i64 {
    app.conn().query_row("SELECT count(*) FROM records WHERE collection = 'posts' AND json_extract(published, '$.title') = ?1", [title], |r| r.get(0)).unwrap()
}

/// Runs `path` alone a few times: learnt as a function that writes and is quick, so its runs go to the writer and
/// may join a batch.
async fn warm(app: &Shared, path: &str) {
    for i in 0..3 {
        let (status, body, _) = ask(app, &format!("{path}{}n=warm-{}-{i}", if path.contains('?') { "&" } else { "?" }, rand::random::<u32>())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

/// `paths` called at once while the writer is held, so that they wait for it together; then let go.
async fn at_once(app: &Shared, paths: Vec<String>) -> Vec<(String, StatusCode, Value, Instant)> {
    let held = app.conn();
    let tasks: Vec<_> = paths
        .into_iter()
        .map(|p| {
            let app = app.clone();
            tokio::spawn(async move {
                let (s, b, at) = ask(&app, &p).await;
                (p, s, b, at)
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(held);
    let mut out = vec![];
    for t in tasks {
        out.push(t.await.unwrap());
    }
    out
}

/// The lines of the function log for `path`, newest first.
fn log_of(app: &Shared, path: &str) -> Vec<Value> {
    let v = cms_harness::func::log(&app.conn(), Some(path), 100).unwrap();
    v.as_array().cloned().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_batch_of_64_with_one_failing_run_keeps_the_others_and_undoes_the_one() {
    let app = system(pooled_app());
    warm(&app, "/_fn/one").await;
    let db = app.conn().path().unwrap().to_string();
    // The log emptied and kept from restarting on its own (on this test's writer only), so it holds every commit.
    app.conn().execute_batch("PRAGMA wal_autocheckpoint = 0; PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    assert_eq!(logged(&db), (0, 0));
    let paths = (0..64).map(|i| format!("/_fn/one?n=b{i}{}", if i == 17 { "&fail=1" } else { "" })).collect();
    let answers = at_once(&app, paths).await;
    for (p, status, body, _) in &answers {
        let title = p.split("n=").nth(1).unwrap().split('&').next().unwrap();
        match p.contains("fail") {
            true => assert_eq!((status.as_u16(), rows(&app, title)), (500, 0), "the run that failed is undone: {body}"),
            false => assert_eq!((status.as_u16(), rows(&app, title)), (200, 1), "{p}: {body}"),
        }
    }
    let commits = logged(&db).1;
    println!("64 runs at once, one of them failing: {commits} commits");
    assert!(commits < 32, "64 runs, {commits} commits: they shared them");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_commit_that_fails_fails_every_run_in_it_and_each_is_told() {
    let app = system(pooled_app());
    warm(&app, "/_fn/one").await;
    // Beside the one that breaks the commit, two that fail by themselves: their answer stands, and so must their line
    // in the function log, though the batch it was written in is not kept.
    let paths = (0..32)
        .map(|i| match i {
            9 => "/_fn/one?n=boom".to_string(),
            8 | 10 => format!("/_fn/one?n=c{i}&fail=1"),
            _ => format!("/_fn/one?n=c{i}"),
        })
        .collect();
    let answers = at_once(&app, paths).await;
    let mut failed = 0;
    for (p, status, body, _) in answers.iter().filter(|a| !a.0.contains("fail=1")) {
        let title = p.split("n=").nth(1).unwrap();
        if status.is_success() {
            assert_eq!(rows(&app, title), 1, "{p}: answered kept, so it is there");
        } else {
            failed += 1;
            assert_eq!((status.as_u16(), rows(&app, title)), (500, 0), "{p}: {body}");
            let said = body["error"].as_str().unwrap_or_default();
            assert!(said.contains("没有存下"), "{p} ({status}) is told plainly that nothing of it was kept: {said}");
        }
    }
    assert!(failed >= 2, "the runs that shared the failed commit failed with it, not only the one that broke it: {failed}");
    // Each one that failed has its line in the function log.
    let log = log_of(&app, "/_fn/one");
    let lines = log.iter().filter(|l| l["error"].as_str().is_some_and(|e| e.contains("没有存下"))).count();
    assert_eq!(lines, failed, "a line for each run the failed commit took with it");
    let own = log.iter().filter(|l| l["error"].as_str().is_some_and(|e| e.contains("on purpose"))).count();
    assert_eq!(own, 2, "the runs that failed by themselves keep their lines");
}

/// Lines of the function log for `path` that say a run was run again alone.
fn run_again(app: &Shared, path: &str) -> usize {
    log_of(app, path).iter().filter(|l| l["logs"].to_string().contains("单独重跑")).count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_that_takes_longer_than_its_batch_may_wait_is_undone_and_run_again_alone() {
    let app = system(pooled_app());
    warm(&app, "/_fn/one").await;
    let mut again = 0;
    for round in 0..10 {
        // Quick once more: a run that was stopped is not let into a batch again until it is quick again.
        warm(&app, "/_fn/slow?ms=0").await;
        let seen = run_again(&app, "/_fn/slow");
        let mut paths: Vec<String> = (0..4).map(|i| format!("/_fn/one?n=r{round}-{i}")).collect();
        paths.push(format!("/_fn/slow?n=s{round}&ms=60"));
        let answers = at_once(&app, paths).await;
        for (p, status, body, _) in &answers {
            assert_eq!(*status, StatusCode::OK, "{p}: {body}");
        }
        for i in 0..4 {
            assert_eq!(rows(&app, &format!("r{round}-{i}")), 1);
        }
        assert_eq!((rows(&app, &format!("a s{round}")), rows(&app, &format!("b s{round}"))), (1, 1), "run again, it is kept once");
        if run_again(&app, "/_fn/slow") > seen {
            again += 1;
            // It joined a batch, so a run came before it there: that run did not wait for it to be run again.
            let slow_at = answers.iter().find(|a| a.0.contains("slow")).unwrap().3;
            assert!(answers.iter().any(|a| !a.0.contains("slow") && a.3 + Duration::from_millis(40) < slow_at), "the runs before it in its batch were answered first");
        }
    }
    println!("the slow run was stopped in its batch and run again alone in {again} rounds of 10");
    assert!(again >= 1, "in 10 rounds the slow run never joined a batch, or was never stopped in one");
}

/// A statement that ends the whole transaction (SQLite does this for a write stopped part-way, or a full disk; here
/// a plain `ROLLBACK` stands for it) in a run that joined a batch: the runs before it in the batch are told theirs
/// was undone (`End::Undone`, and `calls::run_live` runs each again alone); the run itself, that its own statement
/// did it (`End::Undid`).
#[test]
fn a_batch_undone_by_a_later_run_s_statement_tells_the_runs_before_it() {
    use cms_harness::systems::End;
    let app = system(pooled_app());
    let site = app.site();
    // The first run must still be in its batch when the second comes to join it: tried until it is.
    for attempt in 0.. {
        assert!(attempt < 50, "the second run never joined the first one's batch");
        let first = site.join(true);
        first.execute("INSERT INTO boom_parent(id) VALUES (?1)", [attempt]).unwrap();
        let second = {
            let site = site.clone();
            std::thread::spawn(move || {
                let second = site.join(true);
                let joined = second.batch().is_some_and(|b| b.joined);
                second.execute_batch("ROLLBACK").unwrap();
                (joined, second.finish(true))
            })
        };
        std::thread::sleep(Duration::from_millis(1));
        let ended = first.finish(true);
        let (joined, theirs) = second.join().unwrap();
        assert_eq!(theirs, End::Undid);
        let kept: i64 = app.conn().query_row("SELECT count(*) FROM boom_parent WHERE id = ?1", [attempt], |r| r.get(0)).unwrap();
        if joined {
            assert_eq!((ended, kept), (End::Undone, 0), "the first run's batch was undone, and it is told so");
            return;
        }
        assert_eq!((ended, kept), (End::Kept, 1), "alone in its batch, it was kept");
    }
}

/// The server's binary on `dir`, once it says it has started; with its port.
fn serve(dir: &std::path::Path) -> (std::process::Child, u16) {
    use std::io::BufRead;
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_cms-harness"));
    c.env("HC_DATA", dir).env("HC_PORT", port.to_string()).env("HC_HOST", "127.0.0.1").stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    for unset in ["HC_DB", "HC_ORIGIN", "HC_DATABASE_URL", "HC_ADMIN_PASSWORD", "HC_TLS", "HC_READERS"] {
        c.env_remove(unset);
    }
    let mut child = c.spawn().unwrap();
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    assert!(line.contains("已启动"), "the server did not start: {line}");
    // What it writes later goes nowhere, and does not stop it.
    std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
    (child, port)
}

/// A GET over a connection of its own, from `ip` (the server believes the address a proxy on this machine writes):
/// the status, once the answer's first line has come.
fn get_from(port: u16, path: &str, ip: &str) -> Option<u16> {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nUser-Agent: Mozilla/5.0 Chrome/130.0 Safari/537.36\r\nX-Forwarded-For: {ip}\r\nConnection: close\r\n\r\n").ok()?;
    let mut first = [0u8; 12];
    s.read_exact(&mut first).ok()?;
    std::str::from_utf8(&first[9..12]).ok()?.parse().ok()
}

/// The power cut between an answer and its flush, as near as a test comes to it: the server is killed as soon as
/// the first of many runs at once is answered, and every run that was answered kept is found in the file opened
/// again. It shows the answer comes after the commit; that the commit is on the disk when it returns is SQLite's
/// (`synchronous = FULL`), which a killed process cannot show.
#[test]
fn every_run_answered_kept_is_there_after_the_server_is_killed_right_after_the_answer() {
    let dir = std::env::temp_dir().join(format!("hc-batch-kill-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("systems/site")).unwrap();
    {
        let ledger = cms_harness::store::open_ledger(&cms_harness::store::ledger_file(&dir).to_string_lossy()).unwrap();
        let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
        system(cms_harness::App::new(ledger, site, dir.clone(), "http://127.0.0.1:4200".into(), "kill".into()));
    }
    let mut answered = vec![];
    for round in 0..3 {
        let (child, port) = serve(&dir);
        for i in 0..3 {
            assert_eq!(get_from(port, &format!("/_fn/one?n=warm{round}-{i}"), &format!("10.8.{round}.{}", i + 1)), Some(200));
        }
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        let threads: Vec<_> = (0..64)
            .map(|i| {
                let child = child.clone();
                std::thread::spawn(move || {
                    let n = format!("k{round}-{i}");
                    let status = get_from(port, &format!("/_fn/one?n={n}"), &format!("10.7.{round}.{}", i + 1));
                    if status == Some(200) {
                        // The first answer kills it; those already on their way are answers too.
                        let _ = child.lock().unwrap().kill();
                    }
                    (n, status)
                })
            })
            .collect();
        for t in threads {
            if let (n, Some(200)) = t.join().unwrap() {
                answered.push(n);
            }
        }
        let _ = child.lock().unwrap().wait();
    }
    let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
    assert!(!answered.is_empty());
    for n in &answered {
        let found: i64 = site.query_row("SELECT count(*) FROM records WHERE collection = 'posts' AND json_extract(published, '$.title') = ?1", [n], |r| r.get(0)).unwrap();
        assert_eq!(found, 1, "{n} was answered kept, and is not in the file after the kill ({} answered)", answered.len());
    }
    drop(site);
    let _ = std::fs::remove_dir_all(&dir);
}
