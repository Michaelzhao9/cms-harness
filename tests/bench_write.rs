//! What writing records costs the storage alone: the Rust write paths a function's `db.create`, `db.update` and
//! `db.delete` end in, called directly (no script, no bridge), each run one transaction as a function's run is,
//! with a savepoint around each data call. Beside each, the floor: the same JSON written to a plain table with
//! one index, in the same database file, by one prepared statement. Not run with the other tests:
//!
//!   cargo test --release --test bench_write -- --ignored --nocapture
mod common;
use cms_harness::{access, changes, schema};
use common::*;
use serde_json::{json, Value};
use std::time::Instant;

const BODY: &str = "Lorem ipsum dolor sit amet, consectetur adipiscing elit. Lorem ipsum dolor sit amet, consectetur adipiscing elit. \
                    Lorem ipsum dolor sit amet, consectetur adipiscing elit. Lorem ipsum dolor sit amet, consectetur adipiscing elit. ";

/// One record of `collection`, number `n`.
fn doc(collection: &str, n: usize, cat: i64) -> Value {
    match collection {
        "rich" => json!({ "title": format!("Rich {n}"), "code": format!("C-{n}"), "cat": cat, "body": format!("<p>{BODY}</p><p><b>{n}</b> <a href=\"https://example.com\">link</a></p>") }),
        _ => json!({ "title": format!("Post {n}"), "body": BODY }),
    }
}

/// `f` run `times`, each in a run of its own as a function's is (the writer taken, a savepoint, the writer let go):
/// microseconds a run.
fn runs(app: &cms_harness::Shared, times: usize, mut f: impl FnMut(&cms_harness::db::Connection, usize)) -> f64 {
    let sys = app.site();
    // Each measurement starts from an empty log: folding in what the one before wrote is not this one's cost.
    sys.conn().checkpoint().unwrap();
    let start = Instant::now();
    for i in 0..times {
        let w = sys.conn();
        let run = w.savepoint("hc_fn").unwrap();
        f(&w, i);
        run.release().unwrap();
    }
    start.elapsed().as_secs_f64() * 1e6 / times as f64
}

/// One data call: inside a savepoint of its own, as the bridge at `fdaec04` makes one. With `HC_BENCH_CALLS=bare`,
/// without one, as a bridge that keeps no savepoint per call would.
fn call<T>(conn: &cms_harness::db::Connection, f: impl FnOnce() -> T) -> T {
    static BARE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("HC_BENCH_CALLS").is_ok_and(|v| v == "bare"));
    if *BARE {
        return f();
    }
    let one = conn.savepoint("hc_fn_call").unwrap();
    let out = f();
    one.release().unwrap();
    out
}

/// `db.create` of `docs`, as the bridge does it: normalized, filled, cleaned, checked, written.
fn create(conn: &cms_harness::db::Connection, sys: &cms_harness::System, def: &schema::CollectionDef, data: &[Value]) -> Vec<i64> {
    call(conn, || {
        let docs: Vec<Value> = data
            .iter()
            .map(|d| {
                let doc = access::clean(def, schema::fill_defaults(def, schema::normalize(def, &json!({}), d).unwrap()).unwrap());
                cms_harness::media::check_fields(sys, def, d).unwrap();
                doc
            })
            .collect();
        assert!(access::check_new(conn, def, &docs).unwrap().is_none());
        // A list gets a savepoint of its own; one record does not.
        let many = (data.len() > 1).then(|| conn.savepoint("hc_fn_many").unwrap());
        let ids = access::insert_live(conn, def, &docs, None, true, "bench", "函数写入").unwrap();
        if let Some(m) = many {
            m.release().unwrap();
        }
        ids
    })
}

/// A live record's copy and draft, as `db.update` and `db.delete` read it first.
fn stored(conn: &cms_harness::db::Connection, def: &schema::CollectionDef, id: i64) -> (String, Option<String>) {
    conn.query_row("SELECT published, draft, version, updated_at FROM records WHERE id = ?1 AND collection = ?2 AND published IS NOT NULL", cms_harness::db::params![id, def.name], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .unwrap()
}

fn update(conn: &cms_harness::db::Connection, sys: &cms_harness::System, def: &schema::CollectionDef, id: i64, sent: &Value) {
    call(conn, || {
        let (text, draft) = stored(conn, def, id);
        let old: Value = serde_json::from_str(&text).unwrap();
        let doc = access::clean(def, schema::normalize(def, &old, sent).unwrap());
        cms_harness::media::check_fields(sys, def, sent).unwrap();
        access::write_live(conn, def, id, &text, draft.as_deref(), sent, &doc, None, "bench", "函数修改").unwrap();
    })
}

fn delete(conn: &cms_harness::db::Connection, def: &schema::CollectionDef, id: i64) {
    call(conn, || {
        let (text, _) = stored(conn, def, id);
        access::remove_live(conn, def, id, &text, "bench", "函数删除").unwrap();
    })
}

fn line(label: &str, per_run: impl FnOnce() -> f64, rows: usize, floor: Option<f64>) {
    let Ok(per_run) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(per_run)) else {
        return println!("{label:<58} failed");
    };
    let per_row = per_run / rows as f64;
    let ratio = floor.map_or(String::new(), |f| format!("  {:>6.1}x floor", per_row / f));
    println!("{label:<58} {per_run:>10.1} µs/run  {per_row:>8.2} µs/row  {:>9.0} rows/s{ratio}", 1e6 / per_row);
}

/// The floor: the same JSON into a plain table with an index on its collection, by one prepared statement a row.
fn floors(app: &cms_harness::Shared) -> (f64, f64, f64, f64, f64) {
    let sys = app.site();
    sys.conn().execute_batch("CREATE TABLE IF NOT EXISTS floor(id INTEGER PRIMARY KEY, collection TEXT NOT NULL, doc TEXT); CREATE INDEX IF NOT EXISTS floor_c ON floor(collection);").unwrap();
    let text = doc("posts", 1, 0).to_string();
    let insert = |c: &cms_harness::db::Connection, n: usize| {
        let mut s = c.prepare("INSERT INTO floor(collection, doc) VALUES ('posts', ?1)").unwrap();
        for _ in 0..n {
            s.execute([&text]).unwrap();
        }
    };
    let one = runs(app, 2000, |c, _| insert(c, 1));
    let five = runs(app, 10, |c, _| insert(c, 500)) / 500.0;
    let ten = runs(app, 2, |c, _| insert(c, 10_000)) / 10_000.0;
    let ids: Vec<i64> = sys.conn().prepare("SELECT id FROM floor ORDER BY id DESC LIMIT 2000").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    let changed = doc("posts", 2, 0).to_string();
    let upd = runs(app, 10, |c, i| {
        let mut s = c.prepare("UPDATE floor SET doc = ?2 WHERE id = ?1").unwrap();
        for id in &ids[i * 200..(i + 1) * 200] {
            s.execute(cms_harness::db::params![id, changed]).unwrap();
        }
    }) / 200.0;
    let del = runs(app, 5, |c, i| {
        let mut s = c.prepare("DELETE FROM floor WHERE id = ?1").unwrap();
        for id in &ids[i * 200..(i + 1) * 200] {
            s.execute([id]).unwrap();
        }
    }) / 200.0;
    (one, five, ten, upd, del)
}

#[test]
#[ignore = "a measurement, run by hand in release mode"]
fn what_writing_records_costs() {
    let app = pooled_app();
    let who = builder();
    let text = |name: &str| json!({ "name": name, "title": name, "type": "text" });
    ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "public_read": true, "fields": [text("title"), text("body")], "note": "bench" }));
    ok(&app, &who, "create_collection", json!({ "name": "lean", "title": "Lean", "history": false, "search": false, "fields": [text("title"), text("body")], "note": "bench" }));
    ok(&app, &who, "create_collection", json!({ "name": "cats", "title": "Cats", "fields": [text("title")], "note": "bench" }));
    ok(&app, &who, "create_collection", json!({ "name": "rich", "title": "Rich", "fields": [
        text("title"), { "name": "code", "title": "code", "type": "text", "unique": true },
        { "name": "cat", "title": "cat", "type": "relation", "target": "cats" }, { "name": "body", "title": "body", "type": "richtext" }
    ], "note": "bench" }));
    ok(&app, &who, "create_record", json!({ "collection": "cats", "data": { "title": "Cat" }, "note": "bench" }));
    ok(&app, &who, "write_site_file", json!({ "path": "page.html", "content": "<p>see <a href=\"/_r/1\">one</a></p>", "note": "bench" }));
    ok(&app, &who, "publish", json!({ "note": "bench" }));
    let sys = app.site();
    let cat: i64 = sys.conn().query_row("SELECT id FROM records WHERE collection = 'cats'", [], |r| r.get(0)).unwrap();
    let def = |name: &str| changes::live_def(&sys.conn(), name).unwrap();

    let (f1, f500, f10k, fupd, fdel) = floors(&app);
    println!();
    line("floor: plain indexed insert, 1 a run", || f1, 1, None);
    line("floor: plain indexed insert, 500 a run", || f500 * 500.0, 500, None);
    line("floor: plain indexed insert, 10,000 a run", || f10k * 10_000.0, 10_000, None);
    line("floor: plain update by id, 200 a run", || fupd * 200.0, 200, None);
    line("floor: plain delete by id, 200 a run", || fdel * 200.0, 200, None);

    let mut n = 0;
    for name in ["posts", "lean", "rich"] {
        let d = def(name);
        let mut next = |k: usize| -> Vec<Value> { (0..k).map(|_| { n += 1; doc(name, n, cat) }).collect() };
        let one: Vec<Vec<Value>> = (0..2000).map(|_| next(1)).collect();
        let five: Vec<Vec<Value>> = (0..10).map(|_| next(500)).collect();
        let ten: Vec<Vec<Value>> = (0..2).map(|_| next(10_000)).collect();
        println!();
        line(&format!("{name}: db.create of 1, a run each"), || runs(&app, one.len(), |c, i| drop(create(c, &sys, &d, &one[i]))), 1, Some(f1));
        line(&format!("{name}: db.create of 500 at once"), || runs(&app, five.len(), |c, i| drop(create(c, &sys, &d, &five[i]))), 500, Some(f500));
        line(&format!("{name}: db.create of 10,000 at once"), || runs(&app, ten.len(), |c, i| drop(create(c, &sys, &d, &ten[i]))), 10_000, Some(f10k));
        let ids: Vec<i64> = sys.conn().prepare("SELECT id FROM records WHERE collection = ?1 AND published IS NOT NULL ORDER BY id DESC LIMIT 3000").unwrap().query_map([name], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        let sent = |i: usize| if name == "rich" { json!({ "body": format!("<p>changed {i}</p>") }) } else { json!({ "body": format!("changed {i}") }) };
        line(&format!("{name}: db.update of 200, one by one"), || runs(&app, 10, |c, r| for (k, id) in ids[r * 200..(r + 1) * 200].iter().enumerate() { update(c, &sys, &d, *id, &sent(k)) }), 200, Some(fupd));
        let total: i64 = sys.conn().query_row("SELECT count(*) FROM records", [], |r| r.get(0)).unwrap();
        line(&format!("{name}: db.delete of 200, one by one (of {total})"), || runs(&app, 5, |c, r| for id in &ids[2000 + r * 200..2000 + (r + 1) * 200] { delete(c, &d, *id) }), 200, Some(fdel));
    }
    // The second floor: the records table itself, its indexes but none of its triggers, by one kept statement a row.
    let triggers: Vec<String> = sys.conn().prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'records'").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    for t in &triggers {
        sys.conn().execute_batch(&format!("DROP TRIGGER {t}")).unwrap();
    }
    let text = doc("posts", 1, 0).to_string();
    let bare = |c: &cms_harness::db::Connection, n: usize| {
        let mut s = c.prepare("INSERT INTO records(published, slug, collection, submitted_at) VALUES (?1, 'b' || last_insert_rowid(), 'bare', datetime('now'))").unwrap();
        for _ in 0..n {
            s.execute([&text]).unwrap();
        }
    };
    println!();
    line("records table alone (no triggers), 1 a run", || runs(&app, 2000, |c, _| bare(c, 1)), 1, Some(f1));
    line("records table alone (no triggers), 500 a run", || runs(&app, 10, |c, _| bare(c, 500)), 500, Some(f500));
    line("records table alone (no triggers), 10,000 a run", || runs(&app, 2, |c, _| bare(c, 10_000)), 10_000, Some(f10k));
    let total: i64 = sys.conn().query_row("SELECT count(*) FROM records", [], |r| r.get(0)).unwrap();
    println!("\n(records in the database at the end: {total}; triggers on records dropped for the last lines: {})", triggers.join(", "));
}

/// One of the writes above over and over for `HC_PROFILE_SECS` seconds, for a profiler to watch:
/// `HC_PROFILE=one|five|update|delete`, `HC_PROFILE_COLL=posts|lean|rich`.
#[test]
#[ignore = "for a profiler, run by hand in release mode"]
fn one_write_over_and_over() {
    let (Ok(what), Ok(name)) = (std::env::var("HC_PROFILE"), std::env::var("HC_PROFILE_COLL")) else { return };
    let secs: u64 = std::env::var("HC_PROFILE_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(6);
    let app = pooled_app();
    let who = builder();
    let text = |name: &str| json!({ "name": name, "title": name, "type": "text" });
    ok(&app, &who, "create_collection", json!({ "name": "posts", "title": "Posts", "public_read": true, "fields": [text("title"), text("body")], "note": "bench" }));
    ok(&app, &who, "create_collection", json!({ "name": "lean", "title": "Lean", "history": false, "search": false, "fields": [text("title"), text("body")], "note": "bench" }));
    ok(&app, &who, "create_collection", json!({ "name": "cats", "title": "Cats", "fields": [text("title")], "note": "bench" }));
    ok(&app, &who, "create_collection", json!({ "name": "rich", "title": "Rich", "fields": [
        text("title"), { "name": "code", "title": "code", "type": "text", "unique": true },
        { "name": "cat", "title": "cat", "type": "relation", "target": "cats" }, { "name": "body", "title": "body", "type": "richtext" }
    ], "note": "bench" }));
    ok(&app, &who, "create_record", json!({ "collection": "cats", "data": { "title": "Cat" }, "note": "bench" }));
    ok(&app, &who, "publish", json!({ "note": "bench" }));
    let sys = app.site();
    let cat: i64 = sys.conn().query_row("SELECT id FROM records WHERE collection = 'cats'", [], |r| r.get(0)).unwrap();
    let d = changes::live_def(&sys.conn(), &name).unwrap();
    let mut n = 0;
    let mut next = |k: usize| -> Vec<Value> { (0..k).map(|_| { n += 1; doc(&name, n, cat) }).collect() };
    // Enough records to change and remove.
    let mut ids = vec![];
    for _ in 0..40 {
        runs(&app, 1, |c, _| ids.extend(create(c, &sys, &d, &next(500))));
    }
    if let Ok(p) = std::env::var("HC_PRAGMA") {
        sys.conn().execute_batch(&p).unwrap();
    }
    for t in std::env::var("HC_DROP").unwrap_or_default().split(',').filter(|t| !t.is_empty()) {
        sys.conn().execute_batch(&format!("DROP TRIGGER {t}")).unwrap();
    }
    eprintln!("ready: {} records", ids.len());
    let start = Instant::now();
    let (mut done, mut k) = (0, 0);
    while start.elapsed().as_secs() < secs && (what != "delete" || k + 20 <= ids.len()) {
        let w = sys.conn();
        let run = w.savepoint("hc_fn").unwrap();
        match what.as_str() {
            "one" => drop(create(&w, &sys, &d, &next(1))),
            "five" => drop(create(&w, &sys, &d, &next(500))),
            "update" => (0..200).for_each(|i| update(&w, &sys, &d, ids[(k + i) % ids.len()], &json!({ "body": format!("<p>c {k} {i}</p>") }))),
            _ => (0..20).for_each(|i| delete(&w, &d, ids[k + i])),
        }
        run.release().unwrap();
        k += if what == "delete" { 20 } else { 200 };
        done += 1;
    }
    eprintln!("{done} runs, {:.2} µs a row", start.elapsed().as_secs_f64() * 1e6 / (done * if what == "one" { 1 } else if what == "delete" { 20 } else { 200 }) as f64 * if what == "five" { 200.0 / 500.0 } else { 1.0 });
}
