//! Runs on one thread share the engine they run in, kept between them, and nothing else: each run starts in a box
//! of its own, whatever the run before it changed, left waiting or ran out of. Every run here is on the test's own
//! thread (`run_function` runs where it is called), so each one after the first finds the engine the one before kept.

mod common;

use cms_harness::func::engine_runs;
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
    file(&app, "_fn/big.js", "export default () => { const a = []; for (let i = 0; i < 20; i++) a.push('x'.repeat(1 << 20) + i); return a.length; };");

    // The first run makes the engine; every run after that ends well finds it again.
    assert_eq!(run(&app, "/_fn/look")["body"], fresh());
    let made = engine_runs();
    assert!(made >= 1, "this thread keeps the engine the run used");
    // It spoilt its own answer too (`JSON.stringify`), but it ended well.
    let r = then_fresh(&app, "/_fn/spoil");
    assert!(r["status"] == 200 && r["error"].is_null(), "{r}");
    assert_eq!(engine_runs(), made + 2, "the same engine ran both: what the first changed was there to be found");

    // Nothing of a callback for later reaches the run after.
    then_fresh(&app, "/_fn/final");
    // An engine left with a job waiting, or with a run it did not finish, is not kept.
    for (path, why) in [("/_fn/behind", ""), ("/_fn/spin", "时间"), ("/_fn/grow", "内存"), ("/_fn/throws", "nope")] {
        let r = then_fresh(&app, path);
        assert!(r["error"].as_str().unwrap_or_default().contains(why), "{path}: {r}");
        assert_eq!(engine_runs(), 1, "{path}: the engine it ran in was let go, and the next run made a new one");
    }

    // A run has all its room whatever the one before it held: the engine gives back what each run let go of.
    for _ in 0..3 {
        let r = run(&app, "/_fn/big");
        assert_eq!((&r["status"], &r["body"]), (&json!(200), &json!(20)), "{r}");
    }
    assert!(engine_runs() >= 3, "on one engine");
}
