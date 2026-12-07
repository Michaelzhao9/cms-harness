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
use std::time::Duration;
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
/// Works for `ms` and answers, with no data call at all: only the script's clock can stop it.
const SPIN: &str = "export default function (req) { const until = Date.now() + Number(req.query.ms || 0); while (Date.now() < until) {} return 'done' }";
/// The steps of `SLOW` in a function each of the scripts below hands to the language, which turns whatever the
/// function throws into a rejection: the engine's stop as well. Each takes that rejection as a plain answer.
const STEPS: &str = "const steps = (req) => { db.create('posts', { title: 'a ' + req.query.n }); const until = Date.now() + Number(req.query.ms || 0); while (Date.now() < until) {} db.create('posts', { title: 'b ' + req.query.n }); return 'done'; };";
/// The reviewer's script: `new Promise(executor)`.
const SWALLOW: &str = "export default function (req) { return new Promise((resolve) => resolve(steps(req))).catch(() => 'swallowed'); }";
const TRY: &str = "export default function (req) { return Promise.try(() => steps(req)).catch(() => 'swallowed'); }";
const THENABLE: &str = "export default function (req) { return Promise.resolve({ then(resolve) { resolve(steps(req)); } }).catch(() => 'swallowed'); }";
/// As `SWALLOW`, answering 400 with the stop.
const REFUSE: &str = "export default function (req) { return new Promise((resolve) => resolve(steps(req))).catch(() => reply(400, 'swallowed')); }";
/// Writes, then signs in (what a batch may not do: `func::ALONE`); what stops it there is caught and answered.
const LOGIN: &str = "export default function (req) { db.create('posts', { title: 'a ' + req.query.n }); try { members.login('nobody-' + req.query.n, 'wrong password') } catch (e) { return reply(400, e.message) } return 'signed in' }";
/// Writes nothing: logs a line, which is all of it that goes to the writer.
const SEEN: &str = "export default function (req) { console.log('seen n' + req.query.n + '.'); return 'done' }";
/// Signals, then writes.
const SIG: &str = "export default function (req) { signal('ping', { n: req.query.n }); return db.create('posts', { title: req.query.n }) }";

/// A system with the functions above; a record titled `boom` that its commit refuses (a deferred foreign key it
/// breaks, which SQLite checks only when the transaction commits); and one titled `kill` whose statement ends the
/// whole transaction (`RAISE(ROLLBACK)`, standing for a write stopped part-way or a full disk).
fn system(app: Shared) -> Shared {
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    let b = builder();
    ok(&app, &b, "create_collection", json!({ "name": "posts", "title": "Posts", "fields": [{ "name": "title", "title": "Title", "type": "text" }], "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/one.js", "content": ONE, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/slow.js", "content": SLOW, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/spin.js", "content": SPIN, "note": "t" }));
    for (name, script) in [("swallow", SWALLOW), ("try", TRY), ("thenable", THENABLE), ("refuse", REFUSE)] {
        ok(&app, &b, "write_site_file", json!({ "path": format!("_fn/{name}.js"), "content": format!("{STEPS}\n{script}"), "note": "t" }));
    }
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/login.js", "content": LOGIN, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/sig.js", "content": SIG, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_fn/seen.js", "content": SEEN, "note": "t" }));
    publish_all(&app);
    app.conn()
        .execute_batch(
            "CREATE TABLE boom_parent(id INTEGER PRIMARY KEY);
             CREATE TABLE boom_child(p INTEGER REFERENCES boom_parent(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER boom AFTER INSERT ON records WHEN json_extract(new.published, '$.title') = 'boom' BEGIN INSERT INTO boom_child(p) VALUES (42); END;
             CREATE TRIGGER killer AFTER INSERT ON records WHEN json_extract(new.published, '$.title') = 'kill' BEGIN SELECT RAISE(ROLLBACK, 'killed on purpose'); END;",
        )
        .unwrap();
    app
}

static PEER: AtomicU32 = AtomicU32::new(1);

/// A call to a function from an address of its own (one run at the writer per address at a time): its status and
/// its body.
async fn ask(app: &Shared, path: &str) -> (StatusCode, Value) {
    let n = PEER.fetch_add(1, Ordering::Relaxed);
    let peer: std::net::SocketAddr = format!("10.9.{}.{}:4000", n / 250 % 250, 1 + n % 250).parse().unwrap();
    let req = Request::get(path).header(header::USER_AGENT, "Mozilla/5.0 Chrome/130.0 Safari/537.36").extension(ConnectInfo(peer)).body(axum::body::Body::empty()).unwrap();
    let resp = cms_harness::api::router(app.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn rows(app: &Shared, title: &str) -> i64 {
    app.conn().query_row("SELECT count(*) FROM records WHERE collection = 'posts' AND json_extract(published, '$.title') = ?1", [title], |r| r.get(0)).unwrap()
}

/// `path` as its runs would have taught the server: a function that writes and is quick, so its runs go to the
/// writer and may join a batch (`App::fn_writes`, `App::fn_quick`). Put there, not taught: on a machine busy enough
/// that a run holds the writer past `calls::QUICK`, runs would not teach it.
fn learnt(app: &Shared, path: &str) {
    let site = app.site();
    site.fn_writes.lock().unwrap().insert(path.to_string());
    site.fn_quick.lock().unwrap().insert(path.to_string());
}

/// `paths` called at once while the writer is held, so that they wait for it together; then let go.
async fn at_once(app: &Shared, paths: Vec<String>) -> Vec<(String, StatusCode, Value)> {
    let held = app.conn();
    let tasks: Vec<_> = paths
        .into_iter()
        .map(|p| {
            let app = app.clone();
            tokio::spawn(async move {
                let (s, b) = ask(&app, &p).await;
                (p, s, b)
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
    learnt(&app, "/_fn/one");
    let db = app.conn().path().unwrap().to_string();
    // The log emptied and kept from restarting on its own (on this test's writer only), so it holds every commit.
    app.conn().execute_batch("PRAGMA wal_autocheckpoint = 0; PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    assert_eq!(logged(&db), (0, 0));
    let paths = (0..64).map(|i| format!("/_fn/one?n=b{i}{}", if i == 17 { "&fail=1" } else { "" })).collect();
    let answers = at_once(&app, paths).await;
    for (p, status, body) in &answers {
        let title = p.split("n=").nth(1).unwrap().split('&').next().unwrap();
        match p.contains("fail") {
            true => assert_eq!((status.as_u16(), rows(&app, title)), (500, 0), "the run that failed is undone: {body}"),
            false => assert_eq!((status.as_u16(), rows(&app, title)), (200, 1), "{p}: {body}"),
        }
    }
    // Each of the 63 kept runs is in a commit, with the failed one's log line: fewer commits than that, and runs
    // shared one. How many is the machine's (17 for the reviewer at a load average of 20, 5 to 10 here).
    let commits = logged(&db).1;
    println!("64 runs at once, one of them failing: {commits} commits");
    assert!(commits < 63, "64 runs, {commits} commits: none shared one");
}

/// A run that only reads runs on a reader, and what it logged is written at the writer after: the lines of runs that
/// come there together go in one batch, as the writes of runs at the writer do, and each run's answer still waits for
/// the commit its line is in.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn the_log_lines_of_runs_that_only_read_share_a_commit_and_each_is_there_when_its_run_is_answered() {
    let app = system(pooled_app());
    let db = app.conn().path().unwrap().to_string();
    app.conn().execute_batch("PRAGMA wal_autocheckpoint = 0; PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    assert_eq!(logged(&db), (0, 0));
    // The writer held while the 64 run on readers, so that they come to it with their lines together.
    let held = app.conn();
    let tasks: Vec<_> = (0..64)
        .map(|n| {
            let app = app.clone();
            tokio::spawn(async move {
                let (status, body) = ask(&app, &format!("/_fn/seen?n={n}")).await;
                // On a reader, which sees what is committed and nothing else: asked of the writer, the line of an
                // open batch would be committed by the asking.
                let there: i64 = app.site().read().query_row("SELECT count(*) FROM fn_log WHERE path = '/_fn/seen' AND instr(logs, ?1) > 0", [format!("seen n{n}.")], |r| r.get(0)).unwrap();
                (n, status, body, there)
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(held);
    for t in tasks {
        let (n, status, body, there) = t.await.unwrap();
        assert_eq!((status.as_u16(), &body, there), (200, &json!("done"), 1), "run {n}: answered, with its line in the log");
    }
    assert_eq!(log_of(&app, "/_fn/seen").len(), 64);
    let commits = logged(&db).1;
    println!("64 runs on readers at once, each logging a line: {commits} commits");
    assert!(commits < 64, "64 lines, {commits} commits: none shared one");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_commit_that_fails_fails_every_run_in_it_and_each_is_told() {
    // Whether the run that breaks its commit shares it is the machine's: a run that holds the writer past
    // `calls::QUICK` (a debug build, beside the other tests) makes the next one commit alone, and that one may be
    // it. So a round in which it was alone is made again, on a system of its own; every round is checked.
    let mut alone = 0;
    for _ in 0..5 {
        let app = system(pooled_app());
        learnt(&app, "/_fn/one");
        // Beside the one that breaks the commit, two that fail by themselves: their answer stands, and so must their
        // line in the function log, though the batch it was written in is not kept.
        let paths = (0..32)
            .map(|i| match i {
                9 => "/_fn/one?n=boom".to_string(),
                8 | 10 => format!("/_fn/one?n=c{i}&fail=1"),
                _ => format!("/_fn/one?n=c{i}"),
            })
            .collect();
        let answers = at_once(&app, paths).await;
        let mut failed = 0;
        for (p, status, body) in answers.iter().filter(|a| !a.0.contains("fail=1")) {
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
        assert!(failed >= 1, "the run that breaks its commit failed");
        // Each one that failed has its line in the function log.
        let log = log_of(&app, "/_fn/one");
        let lines = log.iter().filter(|l| l["error"].as_str().is_some_and(|e| e.contains("没有存下"))).count();
        assert_eq!(lines, failed, "a line for each run the failed commit took with it");
        let own = log.iter().filter(|l| l["error"].as_str().is_some_and(|e| e.contains("on purpose"))).count();
        assert_eq!(own, 2, "the runs that failed by themselves keep their lines");
        if failed >= 2 {
            return;
        }
        alone += 1;
    }
    panic!("the run that breaks its commit shared it with no other in {alone} rounds: the runs that share a failed commit fail with it");
}

/// Lines of the function log for `path` that say a run was run again alone.
fn run_again(app: &Shared, path: &str) -> usize {
    log_of(app, path).iter().filter(|l| l["logs"].to_string().contains("单独重跑")).count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_run_that_takes_longer_than_its_batch_may_wait_is_undone_and_run_again_alone() {
    let app = system(pooled_app());
    let mut again = 0;
    for round in 0..10 {
        // A run that was stopped is not let into a batch again until it is quick again.
        learnt(&app, "/_fn/one");
        learnt(&app, "/_fn/slow");
        let seen = run_again(&app, "/_fn/slow");
        let mut paths: Vec<String> = (0..4).map(|i| format!("/_fn/one?n=r{round}-{i}")).collect();
        paths.push(format!("/_fn/slow?n=s{round}&ms=60"));
        let answers = at_once(&app, paths).await;
        for (p, status, body) in &answers {
            assert_eq!(*status, StatusCode::OK, "{p}: {body}");
        }
        for i in 0..4 {
            assert_eq!(rows(&app, &format!("r{round}-{i}")), 1);
        }
        assert_eq!((rows(&app, &format!("a s{round}")), rows(&app, &format!("b s{round}"))), (1, 1), "run again, it is kept once");
        again += usize::from(run_again(&app, "/_fn/slow") > seen);
    }
    println!("the slow run was stopped in its batch and run again alone in {again} rounds of 10");
    assert!(again >= 1, "in 10 rounds the slow run never joined a batch, or was never stopped in one");
}

/// The script's own clock stops a run that joined a batch and has no data call left to be stopped at: it is
/// undone and run again alone. Were the clock not asked of the batch's time, nothing would stop it: it would end
/// in its batch, and no line would say it was run again.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn the_script_s_clock_stops_a_joined_run_with_no_data_call_left() {
    let app = system(pooled_app());
    let mut again = 0;
    for round in 0..10 {
        learnt(&app, "/_fn/one");
        learnt(&app, "/_fn/spin");
        let seen = run_again(&app, "/_fn/spin");
        let mut paths: Vec<String> = (0..4).map(|i| format!("/_fn/one?n=p{round}-{i}")).collect();
        paths.push("/_fn/spin?ms=200".to_string());
        for (p, status, body) in at_once(&app, paths).await {
            assert_eq!(status, StatusCode::OK, "{p}: {body}");
        }
        again += usize::from(run_again(&app, "/_fn/spin") > seen);
    }
    println!("the run with no data call was stopped by its clock in its batch in {again} rounds of 10");
    assert!(again >= 1, "in 10 rounds the run never joined a batch, or its clock never stopped it there");
}

/// A run that joined a batch and is stopped by the script's clock between two steps, in a script that takes the
/// stop as a value (`new Promise(executor)`, `Promise.try` and a thenable's `then` each turn what was thrown into a
/// rejection, the engine's stop included): undone and run again alone all the same, whatever the script answered.
/// The visitor gets what the run that ran whole answered, and its writes are kept whole, never half.
async fn a_stop_the_script_swallows(path: &str) {
    let app = system(pooled_app());
    let mut again = 0;
    for round in 0..10 {
        learnt(&app, "/_fn/one");
        learnt(&app, path);
        let seen = run_again(&app, path);
        let mut paths: Vec<String> = (0..4).map(|i| format!("/_fn/one?n=w{round}-{i}")).collect();
        paths.push(format!("{path}?n=s{round}&ms=60"));
        let answers = at_once(&app, paths).await;
        for (p, status, body) in &answers {
            match p.starts_with(path) {
                true => assert_eq!((status.as_u16(), body), (200, &json!("done")), "round {round}, {p}: the answer of the run that ran whole"),
                false => assert_eq!((status.as_u16(), rows(&app, p.split("n=").nth(1).unwrap())), (200, 1), "{p}: {body}"),
            }
        }
        assert_eq!((rows(&app, &format!("a s{round}")), rows(&app, &format!("b s{round}"))), (1, 1), "round {round}: kept whole");
        again += usize::from(run_again(&app, path) > seen);
    }
    println!("{path}: stopped in its batch and run again alone in {again} rounds of 10");
    assert!(again >= 1, "in 10 rounds {path} never joined a batch, or was never stopped in one");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_stop_taken_as_a_value_by_new_promise_is_still_undone_and_run_again() {
    a_stop_the_script_swallows("/_fn/swallow").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_stop_taken_as_a_value_by_promise_try_is_still_undone_and_run_again() {
    a_stop_the_script_swallows("/_fn/try").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_stop_taken_as_a_value_by_a_thenable_is_still_undone_and_run_again() {
    a_stop_the_script_swallows("/_fn/thenable").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_stop_answered_400_by_the_script_still_gives_the_visitor_the_answer_of_the_run_again() {
    a_stop_the_script_swallows("/_fn/refuse").await;
}

/// A run that joined a batch and asks for what a batch may not do (here a sign-in; its own database, a service and
/// a new password go the same way, `func::ALONE`) is stopped at that call. The script is told by a thrown error it
/// may catch and answer: whatever it answers, the run is undone and run again alone, and the visitor gets what that
/// run answered (here the sign-in's own refusal, never the words of the stop).
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_stop_at_a_sign_in_that_the_script_catches_is_still_undone_and_run_again() {
    let app = system(pooled_app());
    let mut again = 0;
    for round in 0..10 {
        learnt(&app, "/_fn/one");
        learnt(&app, "/_fn/login");
        let seen = run_again(&app, "/_fn/login");
        let mut paths: Vec<String> = (0..4).map(|i| format!("/_fn/one?n=l{round}-{i}")).collect();
        paths.push(format!("/_fn/login?n=s{round}"));
        let answers = at_once(&app, paths).await;
        let (_, status, body) = answers.iter().find(|a| a.0.contains("login")).unwrap();
        assert_eq!(status.as_u16(), 400, "round {round}: {body}");
        assert!(body.as_str().is_some_and(|said| !said.is_empty() && !said.contains("已经结束")), "round {round}: the sign-in's own refusal, not the stop: {body}");
        assert_eq!(rows(&app, &format!("a s{round}")), 0, "answered 400, nothing of it is kept");
        again += usize::from(run_again(&app, "/_fn/login") > seen);
    }
    println!("the sign-in was stopped in its batch and run again alone in {again} rounds of 10");
    assert!(again >= 1, "in 10 rounds the run never joined a batch");
}

/// A statement of a later run that ends the whole transaction, through the door: the runs before it in its batch
/// are run again alone, each kept once and answered 200; the run whose statement it was fails, and nothing of it is
/// kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn runs_whose_batch_a_later_run_undid_are_run_again_and_kept_once() {
    let app = system(pooled_app());
    let mut reran = 0;
    for round in 0..3 {
        learnt(&app, "/_fn/one");
        let before = log_of(&app, "/_fn/one").iter().filter(|l| l["logs"].to_string().contains("整个撤回")).count();
        let paths = (0..32).map(|i| if i == 9 { "/_fn/one?n=kill".to_string() } else { format!("/_fn/one?n=u{round}-{i}") }).collect();
        for (p, status, body) in at_once(&app, paths).await {
            let title = p.split("n=").nth(1).unwrap();
            let want = if title == "kill" { (500, 0) } else { (200, 1) };
            assert_eq!((status.as_u16(), rows(&app, title)), want, "{p}: {body}");
        }
        let now = log_of(&app, "/_fn/one").iter().filter(|l| l["logs"].to_string().contains("整个撤回")).count();
        reran += now.saturating_sub(before);
    }
    println!("runs run again after a later run undid their batch: {reran}");
    assert!(reran >= 1, "in 3 rounds no run came before the one that undid its batch");
}

/// What runs in a batch signal is heard once its commit is kept, in the order the runs ended there, which is the
/// order of their records; nothing of a run that was not kept, and each kept run once.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn the_signals_of_a_batch_are_heard_after_its_commit_in_the_order_its_runs_ended() {
    let app = system(pooled_app());
    let db = app.conn().path().unwrap().to_string();
    let mut heard = cms_harness::func::listen(&app.site());
    let id_of = |title: &str| -> i64 { app.conn().query_row("SELECT coalesce(min(id), 0) FROM records WHERE collection = 'posts' AND json_extract(published, '$.title') = ?1", [title], |r| r.get(0)).unwrap() };
    for round in 0..4 {
        learnt(&app, "/_fn/sig");
        // Two rounds with a run whose commit fails: what the runs that shared it signalled is not heard.
        let boom = round < 2;
        app.conn().execute_batch("PRAGMA wal_autocheckpoint = 0; PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        let paths: Vec<String> = (0..48).map(|i| if boom && i == 9 { "/_fn/sig?n=boom".to_string() } else { format!("/_fn/sig?n=g{round}-{i}") }).collect();
        let answers = at_once(&app, paths).await;
        let commits = logged(&db).1;
        // Sent before the answers that wait for the same commit: all here once every answer is.
        let mut names = vec![];
        while let Ok(s) = heard.try_recv() {
            names.push(s.data["n"].as_str().unwrap_or_default().to_string());
        }
        let kept: Vec<&str> = answers.iter().filter(|a| a.1 == StatusCode::OK).map(|a| a.0.split("n=").nth(1).unwrap()).collect();
        for n in &names {
            assert_eq!(rows(&app, n), 1, "round {round}: {n} was heard, and is kept");
        }
        for k in &kept {
            assert_eq!(names.iter().filter(|n| n == k).count(), 1, "round {round}: {k} was kept, and heard once");
        }
        let ids: Vec<i64> = names.iter().map(|n| id_of(n)).collect();
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "round {round}: heard in the order of their records: {names:?} {ids:?}");
        println!("round {round} (a commit that fails: {boom}): {} kept, {} heard, in {commits} commits", kept.len(), names.len());
        if !boom {
            assert!(commits < 48, "round {round}: 48 runs in {commits} commits: none shared one, so the order says nothing of a batch");
        }
    }
}

/// While a batch is open, what its runs wrote is seen by the runs in it and by nothing else: a reader sees it once
/// it is committed.
#[test]
fn what_an_open_batch_wrote_is_seen_by_its_runs_and_by_a_reader_only_after_its_commit() {
    use cms_harness::systems::End;
    let app = system(pooled_app());
    let site = app.site();
    // The first run must still be in its batch when the second comes to join it: tried until it is.
    for attempt in 0.. {
        assert!(attempt < 50, "the second run never joined the first one's batch");
        let id = 1000 + attempt;
        let first = site.join(true);
        first.execute("INSERT INTO boom_parent(id) VALUES (?1)", [id]).unwrap();
        let (joined_tx, joined_rx) = std::sync::mpsc::channel::<bool>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let second = {
            let site = site.clone();
            std::thread::spawn(move || {
                let second = site.join(true);
                let joined = second.batch().is_some_and(|b| b.joined);
                let inside: i64 = second.query_row("SELECT count(*) FROM boom_parent WHERE id = ?1", [id], |r| r.get(0)).unwrap();
                joined_tx.send(joined).unwrap();
                // Holds the writer, with the batch open, until the reader has looked.
                let _ = go_rx.recv_timeout(Duration::from_secs(5));
                (inside, second.finish(false, vec![]))
            })
        };
        let reader = {
            let site = site.clone();
            std::thread::spawn(move || {
                let joined = joined_rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false);
                let seen: i64 = site.read().query_row("SELECT count(*) FROM boom_parent WHERE id = ?1", [id], |r| r.get(0)).unwrap();
                let _ = go_tx.send(());
                (joined, seen)
            })
        };
        std::thread::sleep(Duration::from_millis(1));
        let ended = first.finish(true, vec![]);
        let (inside, theirs) = second.join().unwrap();
        let (joined, seen) = reader.join().unwrap();
        let after: i64 = app.conn().query_row("SELECT count(*) FROM boom_parent WHERE id = ?1", [id], |r| r.get(0)).unwrap();
        if joined {
            assert_eq!((inside, seen, ended, theirs, after), (1, 0, End::Kept, End::Kept, 1), "in the batch 1, a reader meanwhile 0, after the commit 1");
            return;
        }
    }
}

/// What is learnt of a function is learnt of the address it was called at, and a function file answers every
/// address under it: a caller who makes up addresses makes the server learn each, as far as a bound and no
/// further.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn made_up_addresses_under_a_function_do_not_grow_what_is_learnt_without_end() {
    let app = system(pooled_app());
    let next = std::sync::Arc::new(AtomicU32::new(0));
    let tasks: Vec<_> = (0..32)
        .map(|_| {
            let (app, next) = (app.clone(), next.clone());
            tokio::spawn(async move {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= 10_050 {
                        break;
                    }
                    let (status, body) = ask(&app, &format!("/_fn/one/x{i}?n=m{i}")).await;
                    assert_eq!(status, StatusCode::OK, "{body}");
                }
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    let site = app.site();
    let (quick, writes) = (site.fn_quick.lock().unwrap().len(), site.fn_writes.lock().unwrap().len());
    println!("after 10,050 made-up addresses: {quick} learnt quick, {writes} learnt to write");
    assert!(quick <= 10_000 && writes <= 10_000, "{quick} quick, {writes} that write");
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
                (joined, second.finish(true, vec![]))
            })
        };
        std::thread::sleep(Duration::from_millis(1));
        let ended = first.finish(true, vec![]);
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

/// With no batch open, a transaction left open on the writer is nobody's (no path is known to leave one): the run
/// that begins the next batch undoes it first, so that what that run writes is committed, and seen by a reader.
#[test]
fn a_transaction_nobody_owns_is_undone_before_a_batch_begins() {
    use cms_harness::systems::End;
    let app = system(pooled_app());
    let site = app.site();
    site.conn().execute_batch("BEGIN; INSERT INTO boom_parent(id) VALUES (1)").unwrap();
    let run = site.join(false);
    run.execute("INSERT INTO boom_parent(id) VALUES (2)", []).unwrap();
    assert_eq!(run.finish(false, vec![]), End::Kept);
    let seen: Vec<i64> = site.read().prepare("SELECT id FROM boom_parent ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(seen, [2], "the stray transaction undone, the run's write committed");
}

/// The server's binary on `dir`, once it says it has started; with its port.
fn serve(dir: &std::path::Path) -> (common::scratch::Running, u16) {
    use std::io::BufRead;
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_cms-harness"));
    c.env("HC_DATA", dir).env("HC_PORT", port.to_string()).env("HC_HOST", "127.0.0.1").stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    for unset in ["HC_DB", "HC_ORIGIN", "HC_DATABASE_URL", "HC_ADMIN_PASSWORD", "HC_TLS", "HC_READERS"] {
        c.env_remove(unset);
    }
    let mut child = common::scratch::Running(c.spawn().unwrap());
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
    let dir = common::scratch::root().join(format!("hc-batch-kill-{:016x}", rand::random::<u64>()));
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
