//! Runs on one thread share the engine they run in, kept between them, and nothing else: each run starts in a box
//! of its own, whatever the run before it changed, left waiting or ran out of. Every run here is on the test's own
//! thread (`run_function` runs where it is called), so each one after the first finds the engine the one before kept.

mod common;

use cms_harness::func::{engine_kept, engine_plain, engine_runs};
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写函数"}));
}

fn run(app: &Shared, path: &str) -> Value {
    ok(app, &reader(), "run_function", json!({"path": path}))
}

/// What a run finds of the box it starts in: the module state of an import, globals and the language as given.
const LOOK: &str = r#"import { next } from './_count.js';
export default async () => {
  for (let i = 0; i < 100; i++) await null;
  return { count: next(), leftover: typeof leftover, polluted: ({}).polluted ?? null, map: [1, 2].map((x) => x * 2),
    json: JSON.stringify({ a: 1 }), limit: Error.stackTraceLimit, string: 'ab'.toUpperCase() };
};"#;

fn fresh() -> Value {
    json!({ "count": 1, "leftover": "undefined", "polluted": null, "map": [2, 4], "json": "{\"a\":1}", "limit": 10, "string": "AB" })
}

/// `path` ran, and the run after it found the box as new.
fn then_fresh(app: &Shared, path: &str) -> Value {
    let before = run(app, path);
    let after = run(app, "/_fn/look");
    assert_eq!(after["status"], 200, "after {path}: {after}");
    assert_eq!(after["body"], fresh(), "after {path}");
    assert!(!after["logs"].to_string().contains("left behind"), "nothing of {path} ran in the next run: {after}");
    before
}

#[test]
fn a_run_leaves_nothing_for_the_next_one_on_its_thread() {
    leaves_nothing(false);
}

/// The same of an engine that gets a new context for every run: what a thread has when its engine's memory cannot
/// be kept.
#[test]
fn a_run_in_a_context_made_new_leaves_nothing_for_the_next_one_on_its_thread() {
    leaves_nothing(true);
}

fn leaves_nothing(plain: bool) {
    engine_plain(plain);
    let app = app();
    file(&app, "_fn/_count.js", "let n = 0; export const next = () => ++n;");
    file(&app, "_fn/look.js", LOOK);
    // Everything a script can change that a later script could see, changed; and it ends well.
    file(
        &app,
        "_fn/spoil.js",
        r#"import { next } from './_count.js';
export default () => {
  next(); next();
  globalThis.leftover = 'from the run before';
  Object.prototype.polluted = true;
  Array.prototype.map = () => 'hijacked';
  String.prototype.toUpperCase = () => 'hijacked';
  JSON.stringify = () => '"hijacked"';
  Error.stackTraceLimit = 0;
  return 'spoilt';
};"#,
    );
    // A promise nobody waits for, still going when the run has answered.
    file(&app, "_fn/behind.js", "export default () => { (async () => { for (let i = 0; i < 50; i++) await null; console.log('left behind'); })(); return 1; };");
    // A callback for when something of the run is let go: that is after the run, when its box is cleared.
    file(&app, "_fn/final.js", "export default () => { const r = new FinalizationRegistry(() => console.log('left behind')); r.register({}, 1); globalThis.r = r; return 1; };");
    file(&app, "_fn/spin.js", "export default () => { globalThis.leftover = 1; while (true) {} };");
    file(&app, "_fn/grow.js", "export default () => { globalThis.leftover = []; for (;;) leftover.push('x'.repeat(1 << 20)); };");
    file(&app, "_fn/throws.js", "export default () => { globalThis.leftover = 1; throw new Error('nope'); };");
    // Most of what a run may hold, and let go of when it ends.
    // (Buffers, not strings: filling 20 MB of text a character at a time passed the time limit on a busy machine.)
    file(&app, "_fn/big.js", "export default () => { const a = []; for (let i = 0; i < 20; i++) a.push(new Uint8Array(1 << 20).fill(i)); return a.length; };");

    // The first run makes the engine; every run after that ends well finds it again.
    assert_eq!(run(&app, "/_fn/look")["body"], fresh());
    let made = engine_runs();
    assert!(made >= 1, "this thread keeps the engine the run used");
    assert_eq!(engine_kept(), !plain, "the engine whose memory is put back, unless the test asked for the other");
    // It spoilt its own answer too (`JSON.stringify`), but it ended well.
    let r = then_fresh(&app, "/_fn/spoil");
    assert!(r["status"] == 200 && r["error"].is_null(), "{r}");
    assert_eq!(engine_runs(), made + 2, "the same engine ran both: what the first changed was there to be found");

    // Nothing of a callback for later reaches the run after.
    then_fresh(&app, "/_fn/final");
    // An engine with a context made new for each run is not kept once a job is left waiting in it, or a run it did
    // not finish. One whose memory is put back is kept: nothing of such a run is in what the next one finds.
    // (Which limit `grow` meets first, time or memory, is the machine's to say.)
    for (path, fails) in [("/_fn/behind", false), ("/_fn/spin", true), ("/_fn/grow", true), ("/_fn/throws", true)] {
        let before = engine_runs();
        let r = then_fresh(&app, path);
        assert_eq!(r["error"].is_string(), fails, "{path}: {r}");
        if plain {
            assert_eq!(engine_runs(), 1, "{path}: the engine it ran in was let go, and the next run made a new one");
        } else {
            assert_eq!(engine_runs(), before + 2, "{path}: the engine it ran in ran the next one too");
        }
    }

    // A run has all its room whatever the one before it held: the engine gives back what each run let go of.
    for _ in 0..3 {
        let r = run(&app, "/_fn/big");
        assert_eq!((&r["status"], &r["body"]), (&json!(200), &json!(20)), "{r}");
    }
    assert!(engine_runs() >= 3, "on one engine");
}

#[test]
fn a_run_does_not_get_the_random_numbers_the_run_before_it_got() {
    // An engine's memory put back is the context's seed put back with it: every run would begin the same series.
    let app = app();
    file(&app, "_fn/dice.js", "export default () => [Math.random(), Math.random(), Math.random()];");
    let mut seen = std::collections::HashSet::new();
    for _ in 0..20 {
        let r = run(&app, "/_fn/dice");
        assert_eq!(r["status"], 200, "{r}");
        let three = r["body"].as_array().unwrap();
        assert!(three.iter().all(|x| (0.0..1.0).contains(&x.as_f64().unwrap())) && three[0] != three[1] && three[1] != three[2], "{r}");
        assert!(seen.insert(r["body"].to_string()), "a run got the numbers an earlier one got: {r}");
    }
    assert!(engine_kept() && engine_runs() == 20, "all on the one engine whose memory is put back");
}

#[test]
fn a_run_is_not_stopped_to_look_for_circles_until_half_its_room_is_in_use() {
    // An engine's memory put back is its threshold put back too, a little over what the engine itself holds: a run
    // that makes much was stopped again and again on its way up. A circle is freed only when circles are looked
    // for, so one still there after 4 MB were made says nobody looked.
    let app = app();
    file(
        &app,
        "_fn/circle.js",
        r#"export default () => {
  let a = { big: 'x'.repeat(1000) }; a.self = a;
  const seen = new WeakRef(a); a = null;
  const held = []; for (let i = 0; i < 40000; i++) held.push({ i, s: 'y'.repeat(60) + i });
  return { there: seen.deref() !== undefined, made: held.length };
};"#,
    );
    for _ in 0..3 {
        let r = run(&app, "/_fn/circle");
        assert_eq!(r["status"], 200, "{r}");
        assert_eq!(r["body"], json!({ "there": true, "made": 40000 }), "circles were looked for under half the room");
    }
    assert!(engine_kept());
}

#[test]
fn a_run_that_leaves_circles_behind_gets_their_room_back_before_its_own_runs_out() {
    // Three times the room in circles, each let go: found when half the room is in use, and never out of memory.
    let app = app();
    // What it is about is room, not time: 96 MB made takes more than a run's half second on a busy machine.
    file(&app, "_server/server.json", r#"{"run": {"time_ms": 20000}}"#);
    file(
        &app,
        "_fn/circles.js",
        r#"export default () => {
  let made = 0;
  for (let i = 0; i < 96; i++) { let a = { big: 'z'.repeat(1 << 20) + i }; a.self = a; a = null; made++; }
  return made;
};"#,
    );
    for plain in [false, true] {
        engine_plain(plain);
        let r = run(&app, "/_fn/circles");
        assert_eq!((r["status"].as_i64(), &r["body"]), (Some(200), &json!(96)), "plain {plain}: {r}");
    }
    engine_plain(false);
}

#[test]
fn a_run_that_throws_away_what_its_box_gives_takes_it_from_no_other() {
    // `__host` and `__log` are closures of the program's: the engine drops one when the script holds it no more.
    let app = app();
    file(
        &app,
        "_fn/strip.js",
        r#"export default () => {
  delete globalThis.__host; delete globalThis.__log;
  globalThis.__call = null; globalThis.__run = null; globalThis.db = null; globalThis.console = null; globalThis.crypto = null; globalThis.reply = null;
  // Enough made and let go for the engine to collect what nothing holds.
  for (let i = 0; i < 20000; i++) ({ a: [i, {}], b: 'x'.repeat(100) });
  return typeof __host;
};"#,
    );
    file(&app, "_fn/asks.js", "export default () => { console.log('still here'); return reply(201, { id: crypto.randomUUID().length, call: typeof __call }); };");
    for round in 0..5 {
        let r = run(&app, "/_fn/strip");
        assert_eq!((&r["status"], &r["body"]), (&json!(200), &json!("undefined")), "{r}");
        let r = run(&app, "/_fn/asks");
        assert_eq!((&r["status"], &r["body"]), (&json!(201), &json!({ "id": 36, "call": "function" })), "round {round}: {r}");
        assert!(r["logs"].to_string().contains("still here"), "round {round}: {r}");
    }
    assert!(engine_kept() && engine_runs() == 10, "all on the one engine whose memory is put back");
}

#[tokio::test]
async fn after_a_restore_a_function_is_the_one_the_restored_database_has() {
    // A restore needs the database in a file, with readers beside the writer.
    let app = pooled_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "owner@test", "builder", Some("secret-pass")).unwrap();
    file(&app, "_fn/v.js", "export default () => 1");
    publish_all(&app);
    let mut backup = std::io::Cursor::new(Vec::new());
    cms_harness::backup::export(&app.ledger().conn(), &app.conn(), &app.data_dir, &mut backup).unwrap();
    file(&app, "_fn/v.js", "export default () => 2");
    publish_all(&app);
    assert_eq!(get(&app, "/_fn/v", None).await.2, json!(2));
    cms_harness::backup::restore_live(&app, std::io::Cursor::new(&backup.into_inner())).unwrap();
    // Published once more since the backup, as the 2 was: the counters stand where they stood for the 2, but what
    // they count now is another file.
    file(&app, "_fn/v.js", "export default () => 3");
    publish_all(&app);
    assert_eq!(get(&app, "/_fn/v", None).await.2, json!(3));
}

#[test]
fn a_run_whose_last_step_ends_past_its_time_ran_out_of_time() {
    let app = app();
    file(&app, "_server/server.json", r#"{"run": {"time_ms": 50}}"#);
    // One step of the engine, longer than the run may take: nothing looks at the clock until it is done.
    file(&app, "_fn/slow.js", "export default () => ((1n << 300000n) - 1n).toString().length;");
    let r = run(&app, "/_fn/slow");
    assert!(r["status"] == 500 && r["error"].as_str().unwrap_or_default().contains("时间"), "{r}");
}

/// The script and what it asks of the server share the run's thread now: a script as deep as its stack goes still
/// finds room for the server to answer it, on a request's thread as on a tool's.
#[tokio::test]
async fn a_script_at_the_bottom_of_its_stack_is_still_answered() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "notes", "title": "留言", "read": "public", "note": "x",
        "fields": [{"name": "text", "title": "内容", "type": "text", "required": true, "index": true}]}));
    // Down until the stack runs out, then on the way back up the first frame with room enough asks to write and to
    // read: as near the end of the stack as a script can ask anything.
    file(&app, "_fn/deep.js", r#"export default () => {
  let made = null, found = null, depth = 0, deepest = 0;
  const f = (n) => {
    deepest = Math.max(deepest, n);
    try { return f(n + 1); } catch (e) {
      if (made === null) { try { const m = db.create('notes', { text: 'deep' }); found = db.query('notes', { filter: { text: 'deep' } }).total; made = m; depth = n; } catch (e2) {} }
      throw e;
    }
  };
  try { f(0); } catch (e) {}
  return { made: made !== null, found: found > 0, near: deepest - depth < 10 };
};"#);
    publish_all(&app);
    let want = json!({ "made": true, "found": true, "near": true });
    assert_eq!(run(&app, "/_fn/deep")["body"], want, "on the test's own thread");
    assert_eq!(get(&app, "/_fn/deep", None).await.2, want, "a request's");
}

/// One request of `app`, from `client` (an address of its own): its status and how long it took.
async fn timed_get(app: &Shared, path: &str, client: u32) -> (u16, std::time::Duration) {
    use tower::ServiceExt;
    let peer = std::net::SocketAddr::from(([10, (client >> 16) as u8, (client >> 8) as u8, client as u8], 4000));
    let req = axum::http::Request::get(path).header(axum::http::header::HOST, "example.com").extension(axum::extract::ConnectInfo(peer));
    let started = std::time::Instant::now();
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let status = resp.status().as_u16();
    let _ = axum::body::to_bytes(resp.into_body(), usize::MAX).await;
    (status, started.elapsed())
}

/// What a system's own code does to it is its own affair, but no other system waits for it. System `b` runs
/// `stuck_callers` calls of a function that keeps its connection for seconds in steps the engine cannot cut short,
/// while more calls of `waiting` (one of b's) than the server has threads to wait with come in; the site's page and
/// function answer as quickly as before. Answers how b's waiting callers were answered, by status.
async fn stuck_system(stuck: &str, stuck_callers: u32, waiting: &str) -> std::collections::BTreeMap<u16, u32> {
    let app = app_at("https://example.com");
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "create_system", json!({"name": "b", "title": "B", "note": "x"}));
    ok(&app, &builder(), "create_collection", json!({"system": "b", "name": "notes", "title": "留言", "read": "public", "note": "x",
        "fields": [{"name": "text", "title": "内容", "type": "text"}]}));
    ok(&app, &builder(), "set_end", json!({"system": "b", "name": "bend", "title": "B 端", "note": "x"}));
    let held = "const a = (1n << 60000n) - 1n; const t = Date.now(); while (Date.now() - t < 5000) a.toString(); return 1;";
    for (path, content) in [
        // Its own time is the system's to give: here a minute, so nothing but the loop's own end stops it.
        ("_server/server.json", r#"{"run": {"time_ms": 60000}}"#.to_string()),
        // Keeps the writer: it wrote first.
        ("bend/_fn/stuck.js", format!("export default () => {{ db.create('notes', {{ text: 'x' }}); {held} }}")),
        // Keeps a reader: it only reads.
        ("bend/_fn/look.js", format!("export default () => {{ db.query('notes', {{}}); {held} }}")),
        ("bend/_fn/add.js", "export default () => db.create('notes', { text: 'y' })".to_string()),
        ("bend/_fn/list.js", "export default () => db.query('notes', {}).total".to_string()),
    ] {
        ok(&app, &builder(), "write_site_file", json!({"system": "b", "path": path, "content": content, "note": "x"}));
    }
    ok(&app, &builder(), "write_site_file", json!({"path": "index.html", "content": "<h1>网站首页</h1>", "note": "x"}));
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/hello.js", "content": "export default () => 'hi'", "note": "x"}));
    for sys in ["site", "b"] {
        ok(&app, &builder(), "publish", json!({"system": sys, "note": "发布"}));
    }
    // Each known for what it does: `add` writes, so its calls wait for b's writer.
    assert_eq!(timed_get(&app, "/bend/_fn/add", 1).await.0, 200);
    let mut before = std::time::Duration::ZERO;
    for (client, path) in [(2, "/"), (3, "/_fn/hello"), (4, "/"), (5, "/_fn/hello")] {
        let (status, took) = timed_get(&app, path, client).await;
        assert_eq!(status, 200, "{path}");
        before = before.max(took);
    }

    let runs: Vec<_> = (0..stuck_callers)
        .map(|i| {
            let (app, path) = (app.clone(), format!("/bend/_fn/{stuck}"));
            tokio::spawn(async move { timed_get(&app, &path, 10 + i).await })
        })
        .collect();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    // More callers of b, each from an address of its own, than the server has threads to wait with (512).
    let waiters: Vec<_> = (0..600)
        .map(|i| {
            let (app, path) = (app.clone(), format!("/bend/_fn/{waiting}"));
            tokio::spawn(async move { timed_get(&app, &path, 1000 + i).await })
        })
        .collect();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    // Each look from an address of its own, as the site's visitors come: one address asking this often is refused
    // by the shield, which is not what this measures.
    let (mut page, mut func, mut client, started) = (std::time::Duration::ZERO, std::time::Duration::ZERO, 100_000, std::time::Instant::now());
    while started.elapsed() < std::time::Duration::from_secs(3) {
        client += 2;
        let (s1, p) = timed_get(&app, "/", client).await;
        let (s2, f) = timed_get(&app, "/_fn/hello", client + 1).await;
        assert_eq!((s1, s2), (200, 200));
        (page, func) = (page.max(p), func.max(f));
    }
    let mut held = std::time::Duration::MAX;
    for s in runs {
        let (status, took) = s.await.unwrap();
        assert_eq!(status, 200);
        held = held.min(took);
    }
    let mut answered = std::collections::BTreeMap::new();
    for w in waiters {
        *answered.entry(w.await.unwrap().0).or_insert(0) += 1;
    }
    println!("{stuck} x {stuck_callers}: site before {before:?}; while b was stuck ({held:?}): page {page:?}, function {func:?}; b's callers of {waiting}: {answered:?}");
    assert!(held > std::time::Duration::from_secs(4), "b was stuck for the whole time: {held:?}");
    assert!(page < std::time::Duration::from_secs(1) && func < std::time::Duration::from_secs(1), "the site answered at once: page {page:?}, function {func:?}");
    answered
}

/// b's writer held: its callers that write wait for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_system_stuck_at_its_writer_holds_up_no_other_system() {
    let answered = stuck_system("stuck", 1, "add").await;
    // b's callers past its share of the threads were told at once that it is busy; the others waited their turn.
    assert!(answered.keys().all(|s| [200, 503].contains(s)) && answered.get(&503) > Some(&0), "{answered:?}");
}

/// Every one of b's readers held, and its writer too (a reader asked for when none is free is the writer): its
/// callers that only read wait for one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_system_stuck_on_its_readers_holds_up_no_other_system() {
    let answered = stuck_system("look", 12, "list").await;
    assert!(answered.keys().all(|s| [200, 503].contains(s)) && answered.get(&503) > Some(&0), "{answered:?}");
}

/// A run that has been answered has given back its place among its system's runs (`calls::SHARE`), though its
/// thread is still making its engine ready for the next one: a client that asks again at once is not counted
/// twice, and a run sent on from a reader to the writer holds one place, not two.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answered_run_holds_none_of_its_system_s_places() {
    let app = app_at("https://example.com");
    ok(&app, &builder(), "create_collection", json!({"name": "notes", "title": "留言", "read": "public", "note": "x",
        "fields": [{"name": "text", "title": "内容", "type": "text"}]}));
    file(&app, "_fn/add.js", "export default () => db.create('notes', { text: 'y' })");
    file(&app, "_fn/list.js", "export default () => db.query('notes', {}).total");
    ok(&app, &builder(), "publish", json!({"note": "发布"}));
    let held = || app.site().fns.running.load(std::sync::atomic::Ordering::SeqCst);
    for i in 0..30 {
        // The first `add` is run on a reader, stopped there and sent on to the writer.
        for path in ["/_fn/add", "/_fn/list"] {
            assert_eq!(timed_get(&app, path, i).await.0, 200);
            assert_eq!(held(), 0, "after {path}, time {i}");
        }
    }
}
