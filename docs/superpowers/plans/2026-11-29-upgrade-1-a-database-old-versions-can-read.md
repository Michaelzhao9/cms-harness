# Upgrade, part 1: a database old versions can always read — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make "going back to an older version never needs the database put back" true and machine-checked: a change of structure only adds, runs in one transaction that is undone if it took anything away, an older program starts on a database a newer one has written, and CI proves the last release still reads a database this version set up.

**Architecture:** `store::setup` runs its whole change of structure inside `store::guarded`, one transaction that counts the rows and lists the columns of every data table before and after and refuses to commit when any shrank. `changes::live_defs` and `check_views` skip a stored definition this version cannot read instead of failing the whole environment, and `changes::unread_defs` names what was skipped. A new integration test starts a previous release's program on a data folder this version made, and CI runs it against the latest GitHub release.

**Tech Stack:** Rust 2021, the crate's own `db` layer (SQLite and Postgres), tokio, reqwest (already a dependency), GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-11-29-upgrade-design.md` (the section “保证是怎么来的”, rules 1 to 4). This is part 1 of 4. Parts 2 to 4 (the versions folder, rehearsal and switching; the admin page, the daily check, the notice and the assistant's tool; signing, upgrade packages and the Gitee mirror in the release workflow) each get their own plan once this one has landed, because they build on the names this one makes.

## Global Constraints

- Work in a git worktree on a branch of its own (`upgrade-base`, cut from `main`). Another session has uncommitted work in the main checkout at `/Users/hongjiazhao/Desktop/code/cms-harness`: never commit, stash, reset or switch branches there.
- Toolchain: `cargo +1.98.0 … --locked`, with `CARGO_BUILD_JOBS=6` and `-- --test-threads=4`. Never change `Cargo.lock`, never add a dependency, leave `.cargo/config.toml` as it is.
- Every task's checks pass three ways before it is done: SQLite (`CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --no-fail-fast -- --test-threads=4`), SQLite on a file (`HC_TEST_FILE=1` and the same command), Postgres (`HC_TEST_DATABASE_URL="postgres://postgres:$(cat /private/tmp/claude-501/-Users-hongjiazhao--claude-spares-spare-qS47QF/f2b75737-1a7b-4f9d-b333-5d36a83e0562/scratchpad/pg/password.txt)@127.0.0.1:5433/postgres"` and the same command; the server is the Docker container `hc-pg`; never print the password). Then `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --all-targets --locked -- -D warnings` is clean, and `grep -rn rusqlite src | grep -v '^src/db'` prints nothing.
- Test first: write the test, run it, see it fail for the stated reason, then implement.
- No `unsafe`. Nothing outside `src/db.rs`, `src/db/` names `rusqlite` or `postgres` types.
- A change of structure only adds: tables, columns, indexes. It never drops, renames or retypes a column, and never changes what the values in an existing column mean.
- Comments and doc comments are plain English describing what is, in the existing voice. User-facing messages are Chinese; one the admin UI shows also gets a line in `src/i18n/en.tsv` (`中文<TAB>English`).
- Ponytail: the shortest correct change; a deliberate simplification carries `// ponytail:` naming its ceiling.
- The kernel carries no business concepts.
- Commit messages end with `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`. Commit on the working branch only; never push.

---

## File Structure

- Modify `src/store.rs` — `guarded` (the transaction and its before/after check), `setup` split into the pragmas that cannot run in a transaction and `structure` (everything else), and the rule as `setup`'s doc comment.
- Modify `src/changes.rs` — `parse_def`'s message, `live_defs` skips what it cannot read, new `unread_defs`, `check_views` skips an unreadable view.
- Create `tests/unread.rs` — an environment holding a definition from a newer version still starts, serves, publishes, and leaves that definition as it was.
- Create `tests/previous_release.rs` — a previous release's program serves a data folder this version made. Skipped unless `HC_PREVIOUS_BINARY` names a program.
- Modify `.github/workflows/ci.yml` — download the latest release and run `tests/previous_release.rs` against it.
- Modify `CONTRIBUTING.md` — the rule for anyone who changes the database's structure.

---

### Task 1: A change of structure is one transaction that cannot take anything away

**Files:**
- Modify: `src/store.rs` (`setup`, around lines 85-164 at `main`; new `guarded`, `structure`, `kept_rows`; tests at the end of the file)

**Interfaces:**
- Consumes: `crate::convert::TABLES: [&str; 36]` (every table that holds what people made); `Connection::{unchecked_transaction, tables, columns, has_column, execute_batch, query_row}`.
- Produces: `pub(crate) fn guarded(conn: &Connection, change: impl FnOnce(&Connection) -> anyhow::Result<()>) -> anyhow::Result<()>`. Part 2's rehearsal relies on `store::setup` failing, with the database as it was, when a change of structure took rows or columns away.

- [ ] **Step 1: Write the failing tests**

Add at the end of `src/store.rs` (if the file already has a `#[cfg(test)] mod tests`, put the functions inside it instead of adding a second module):

```rust
#[cfg(test)]
mod guarded_tests {
    use super::*;

    /// On SQLite, and on Postgres when `HC_TEST_DATABASE_URL` names a server.
    fn databases() -> Vec<Connection> {
        let mut all = vec![setup(Connection::open_in_memory().unwrap()).unwrap()];
        if let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") {
            all.push(setup(Connection::open_scratch(&url).unwrap()).unwrap());
        }
        all
    }

    fn settings(conn: &Connection) -> i64 {
        conn.query_row("SELECT count(*) FROM site_settings", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn a_change_that_only_adds_is_kept() {
        for conn in databases() {
            guarded(&conn, |c| Ok(c.execute_batch("ALTER TABLE site_settings ADD COLUMN extra TEXT")?)).unwrap();
            assert!(conn.has_column("site_settings", "extra").unwrap());
        }
    }

    #[test]
    fn a_change_that_takes_rows_away_is_undone() {
        for conn in databases() {
            conn.execute_batch("INSERT INTO site_settings(key, value) VALUES ('k', 'v')").unwrap();
            let e = guarded(&conn, |c| Ok(c.execute_batch("ALTER TABLE site_settings ADD COLUMN extra TEXT; DELETE FROM site_settings")?)).unwrap_err().to_string();
            assert!(e.contains("site_settings"), "{e}");
            assert_eq!(settings(&conn), 1, "the row is back");
            assert!(!conn.has_column("site_settings", "extra").unwrap(), "and what the change added is gone with it");
        }
    }

    #[test]
    fn a_change_that_drops_a_column_is_undone() {
        for conn in databases() {
            let e = guarded(&conn, |c| Ok(c.execute_batch("ALTER TABLE site_settings DROP COLUMN value")?)).unwrap_err().to_string();
            assert!(e.contains("site_settings") && e.contains("value"), "{e}");
            assert!(conn.has_column("site_settings", "value").unwrap());
        }
    }

    #[test]
    fn a_change_that_fails_halfway_leaves_nothing() {
        for conn in databases() {
            let failed = guarded(&conn, |c| {
                c.execute_batch("ALTER TABLE site_settings ADD COLUMN extra TEXT")?;
                anyhow::bail!("stopped halfway")
            });
            assert!(failed.is_err());
            assert!(!conn.has_column("site_settings", "extra").unwrap());
        }
    }

    #[test]
    fn setting_up_twice_changes_nothing() {
        for conn in databases() {
            conn.execute_batch("INSERT INTO site_settings(key, value) VALUES ('k', 'v')").unwrap();
            let conn = setup(conn).unwrap();
            assert_eq!(settings(&conn), 1);
        }
    }
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --lib guarded_tests -- --test-threads=4`
Expected: does not compile, `cannot find function 'guarded' in this scope`.

- [ ] **Step 3: Write `guarded` and move the change of structure into it**

In `src/store.rs`, replace `pub fn setup` with the three functions below. `structure` holds, unchanged and in the same order, every line `setup` had from `conn.execute_batch(SCHEMA)?;` down to and including `crate::routes::backfill(&conn).map_err(|e| anyhow::anyhow!(e))?;`. Its parameter is `conn: &Connection`, so inside it every `&conn` becomes `conn`.

```rust
/// Creates what is missing in an open database: the tables, and what older versions lacked.
///
/// The rule for everything in here: a change of structure only adds. A table, a column or an index may be new;
/// no column is dropped, renamed or retyped, and no value in an existing column changes its meaning. That is
/// what lets an older program go on working on this database, so going back a version never means putting an
/// older database back. `guarded` holds every change to it, and `tests/previous_release.rs` runs the last
/// release on what this makes.
pub fn setup(conn: Connection) -> anyhow::Result<Connection> {
    // Two servers opening one empty Postgres database at once would both make the same tables: one at a time.
    // (When something here fails the connection is dropped, and the lock goes with it.)
    conn.lock()?;
    // A second process on the same SQLite file (the command line, a backup) makes a write here wait, not fail:
    // for a few seconds, and with the write lock taken as a transaction begins. (Postgres: see `wait_for_writers`.)
    conn.wait_for_writers(std::time::Duration::from_secs(5))?;
    // Neither of these can be asked for inside a transaction.
    conn.enforce_foreign_keys()?;
    conn.use_wal();
    guarded(&conn, structure)?;
    conn.unlock()?;
    Ok(conn)
}

/// How many rows of `table` a change of structure must leave. The two site settings that became drafted options
/// (`structure` moves them) are the one thing a setup was ever allowed to take out.
fn kept_rows(conn: &Connection, table: &str) -> crate::db::Result<i64> {
    let moved = if table == "site_settings" { " WHERE key NOT IN ('import_map', 'script_origins')" } else { "" };
    conn.query_row(&format!("SELECT count(*) FROM {table}{moved}"), [], |r| r.get(0))
}

/// Runs `change` in one transaction and keeps it only if nothing people made is gone afterwards: every table
/// of `convert::TABLES` that was there before still has at least its rows and all of its columns. Otherwise,
/// and when `change` fails, the database is as it was.
// ponytail: counts every data table twice on each open, and counts rows rather than comparing them (a change
// that deleted one row and added another passes; the rehearsal before an upgrade compares the values). If
// opening a very large Postgres database gets slow, count only when `change` altered a table.
pub(crate) fn guarded(conn: &Connection, change: impl FnOnce(&Connection) -> anyhow::Result<()>) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    let there = conn.tables()?;
    let mut before = Vec::new();
    for table in crate::convert::TABLES.into_iter().filter(|t| there.iter().any(|x| x == t)) {
        before.push((table, kept_rows(conn, table)?, conn.columns(table)?));
    }
    change(conn)?;
    for (table, rows, columns) in before {
        let now = kept_rows(conn, table)?;
        anyhow::ensure!(now >= rows, "改数据库结构时表 {table} 少了 {} 行：已撤销，数据库和之前一样。", rows - now);
        let have = conn.columns(table)?;
        if let Some(gone) = columns.iter().find(|c| !have.contains(c)) {
            anyhow::bail!("改数据库结构时表 {table} 的列 {gone} 不见了：已撤销，数据库和之前一样。");
        }
    }
    tx.commit()?;
    Ok(())
}

/// Everything `setup` creates or adds. Runs inside `guarded`.
fn structure(conn: &Connection) -> anyhow::Result<()> {
    // Triggers are written once for each engine: SQLite's and Postgres's trigger syntax share nothing.
    let sqlite = conn.engine() == Engine::Sqlite;
    conn.execute_batch(SCHEMA)?;
    // … every line the old `setup` had after this one, in order, with `&conn` written `conn` …
    crate::routes::backfill(conn).map_err(|e| anyhow::anyhow!(e))?;
    Ok(())
}
```

The `// …` line above stands for lines you move, not lines you write: cut them from the old `setup` and paste them here. Do not retype or reorder them.

- [ ] **Step 4: Run the new tests**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --lib guarded_tests -- --test-threads=4`
Expected: 5 passed.

If a test fails with `cannot start a transaction within a transaction` (Postgres) or `cannot start a transaction within a transaction` from SQLite: something `structure` calls begins a transaction of its own. Find it with `grep -n 'unchecked_transaction' src/search.rs src/routes.rs src/timers.rs src/llm.rs src/skills.rs src/feed.rs src/cache.rs`, and in the function `structure` reaches, replace `let tx = conn.unchecked_transaction()…;` … `tx.commit()` with `let work = conn.savepoint("hc_setup")…;` … `work.release()`. A savepoint nests inside a transaction and is one of its own when there is none (`src/db.rs`, `savepoint`), so that function's other callers are unaffected. Change nothing else in it.

If SQLite refuses `ALTER TABLE site_settings DROP COLUMN value` in the test itself (not in `guarded`), the test is still valid as long as the returned error names the table and column; if it names neither, change that test to drop `draft_note` from `notes` and assert on `notes` and `draft_note`.

- [ ] **Step 5: Run everything, three ways, and clippy**

Run the three test commands and the clippy command from Global Constraints.
Expected: all pass, as before this task. Every test opens a database through `setup`, so this is the check that the transaction suits every engine and every table.

- [ ] **Step 6: Commit**

```bash
git add src/store.rs
git commit -m "feat: a change of structure is one transaction that cannot take rows or columns away

Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>"
```

(Add any file Step 4 made you touch to the same commit.)

---

### Task 2: A definition this version cannot read is left alone, and nothing else stops for it

**Files:**
- Modify: `src/changes.rs` (`parse_def` near line 232, `live_defs` near line 976, `check_views` near line 1040)
- Test: `tests/unread.rs` (new)

**Interfaces:**
- Consumes: `tests/common/mod.rs`: `app()`, `builder()`, `ok`, `err`, `news`, `publish_all`, `get_text`.
- Produces: `pub fn unread_defs(conn: &Connection) -> Result<Vec<(String, String)>, String>` in `changes`: the name of every live collection whose stored definition this version cannot read, with the reason. Part 2's rehearsal report and part 3's admin page list them. `live_defs` keeps its signature and now returns only the definitions it could read.

Why: `src/schema.rs` refuses unknown fields and unknown field types (`deny_unknown_fields`), which is right for what a person or the assistant hands in. But `live_defs` reads every stored definition at once, and `main.rs` stops the server when `sync_all_indexes` (which calls it) fails. So one collection saved by a newer version would keep an older program from starting at all. Options (`ends`, `timers`, `routines`, languages) already read as empty when they do not parse (`ends::load`, `timers::load`, `routines::load`, `langs::load`), so they stop nothing.

Not in this part: an option that reads as empty is replaced whole when someone saves it in the older version, which would drop what the newer version stored. Part 2 closes this where it matters: the rehearsal before going back names every option the older version cannot read, and saving such an option there is refused.

- [ ] **Step 1: Write the failing test**

Create `tests/unread.rs`:

```rust
//! A database a newer version has written to: what this version cannot read is left exactly as it is, and
//! everything else goes on working.
mod common;
use cms_harness::changes;
use common::*;
use serde_json::json;

/// A definition as a later version might store it: a field type and a key this version does not know.
const FUTURE: &str = r#"{"name":"future","title":"未来","layout":"grid","fields":[{"name":"m","title":"矩阵","type":"matrix"}]}"#;

fn stored(app: &cms_harness::Shared) -> String {
    app.conn().query_row("SELECT published FROM collections WHERE name = 'future'", [], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn an_unread_definition_stops_nothing_and_is_not_touched() {
    let app = app();
    news(&app);
    ok(&app, &builder(), "update_collection", json!({ "name": "news", "public_read": true, "note": "公开" }));
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "开业", "slug": "open" } }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "首页",
        "content": "{% for n in collection('news') %}[{{ n.title }}]{% endfor %}" }));
    publish_all(&app);
    app.conn().execute("INSERT INTO collections(name, published) VALUES ('future', ?1)", [FUTURE]).unwrap();

    // What the server does as it starts.
    changes::sync_all_indexes(&app.conn()).unwrap();
    let names: Vec<String> = changes::live_defs(&app.conn()).unwrap().into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["news"]);
    let unread = changes::unread_defs(&app.conn()).unwrap();
    assert_eq!(unread.len(), 1);
    assert_eq!(unread[0].0, "future");

    // The site still answers, and other work still publishes.
    assert!(get_text(&app, "/").await.contains("[开业]"));
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "便签", "note": "建便签",
        "fields": [{ "name": "text", "title": "内容", "type": "text" }] }));
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "二", "slug": "two" } }));
    publish_all(&app);
    assert!(get_text(&app, "/").await.contains("[二]"));

    // Asking for it by name says why, in words a person can act on.
    let e = err(&app, &builder(), "query_records", json!({ "collection": "future" }));
    assert!(e.contains("读不懂"), "{e}");

    // And it is byte for byte what the newer version stored.
    assert_eq!(stored(&app), FUTURE);
}
```

- [ ] **Step 2: Run it to see it fail**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --test unread -- --test-threads=4`
Expected: does not compile, `cannot find function 'unread_defs' in module 'changes'`.

If instead the `INSERT` is refused for a column without a default, give that column the value `create_collection` gives it (read `fn create_collection` in `src/tools.rs`) and keep the rest of the test.

- [ ] **Step 3: Implement**

In `src/changes.rs`, replace `parse_def`:

```rust
fn parse_def(name: &str, json: &str) -> Result<CollectionDef, String> {
    serde_json::from_str(json).map_err(|e| format!("集合“{name}”的定义这个版本读不懂（可能是更新的版本存下的，或者已损坏）；它没有被改动：{e}"))
}
```

Replace `live_defs` and add `unread_defs` right after it:

```rust
/// Every live collection's stored definition, read or not: (name, what `parse_def` made of it).
fn stored_defs(conn: &Connection) -> Result<Vec<(String, Result<CollectionDef, String>)>, String> {
    let fail = |e: crate::db::Error| format!("读取线上的集合失败：{e}");
    let mut stmt = conn.prepare("SELECT name, published FROM collections WHERE deleted = 0 AND published IS NOT NULL ORDER BY name").map_err(fail)?;
    let rows: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    Ok(rows.into_iter().map(|(name, json)| { let def = parse_def(&name, &json); (name, def) }).collect())
}

/// (name, definition) of every collection that is live (published and not deleted) and that this version can
/// read. One it cannot read (a later version stored it, and this program came back) is left out, not an error:
/// whatever looks at every collection at once goes on with the rest, and `unread_defs` names what was left out.
pub fn live_defs(conn: &Connection) -> Result<Vec<(String, CollectionDef)>, String> {
    Ok(stored_defs(conn)?.into_iter().filter_map(|(name, def)| Some((name, def.ok()?))).collect())
}

/// The live collections `live_defs` leaves out, each with the reason. Their rows are never rewritten.
pub fn unread_defs(conn: &Connection) -> Result<Vec<(String, String)>, String> {
    Ok(stored_defs(conn)?.into_iter().filter_map(|(name, def)| Some((name, def.err()?))).collect())
}
```

In `check_views`, replace the line that parses a view and fails the whole check:

```rust
        let view: crate::schema::ViewDef = serde_json::from_str(&json).map_err(|e| format!("界面“{name}”的定义已损坏：{e}"))?;
```

with:

```rust
        // A view this version cannot read (a later version stored it) is no reason to refuse a release that
        // does not name it; one that does name it is told why.
        let view: crate::schema::ViewDef = match serde_json::from_str(&json) {
            Ok(v) => v,
            Err(e) if released.contains(&name) => return Err(format!("界面“{name}”的定义这个版本读不懂；它没有被改动：{e}")),
            Err(_) => continue,
        };
```

- [ ] **Step 4: Run the test**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --test unread -- --test-threads=4`
Expected: 1 passed.

If the second `publish_all` fails because a check walks every collection and trips on `future`, the error names the function. Make that function skip what `live_defs` no longer returns (it should already), and do not add a special case for the name `future`. If an existing test elsewhere asserted the old words “定义已损坏”, update that assertion to the new message.

- [ ] **Step 5: Run everything, three ways, and clippy**

Run the three test commands and the clippy command from Global Constraints.
Expected: all pass.

- [ ] **Step 6: Commit**

```bash
git add src/changes.rs tests/unread.rs
git commit -m "feat: a definition this version cannot read is left alone and stops nothing else

Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>"
```

---

### Task 3: The last release reads a database this version set up

**Files:**
- Test: `tests/previous_release.rs` (new)
- Modify: `.github/workflows/ci.yml`
- Modify: `CONTRIBUTING.md`

**Interfaces:**
- Consumes: `cms_harness::{store, App}`, `tests/common/mod.rs`: `builder()`, `ok`, `news`, `publish_all`. The environment variable `HC_PREVIOUS_BINARY`: the path of a released `cms-harness` program.
- Produces: nothing other code uses. Part 4's release workflow runs this same test before it signs anything.

- [ ] **Step 1: Write the test**

Create `tests/previous_release.rs`:

```rust
//! The rule that lets an environment go back a version without putting an older database back: the last
//! release still works on a database this version has set up and written to. Runs only when
//! `HC_PREVIOUS_BINARY` names that release's program (CI downloads it); otherwise it passes without checking.
// ponytail: SQLite only. The same check on Postgres needs the old program pointed at this test's schema; add
// it when a change of structure ever differs between the two engines.
mod common;
use common::*;
use serde_json::json;
use std::time::{Duration, Instant};

/// Stops the old program when the test ends, however it ends.
struct Running(std::process::Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn the_previous_release_serves_a_database_this_version_made() {
    let Ok(previous) = std::env::var("HC_PREVIOUS_BINARY") else {
        eprintln!("HC_PREVIOUS_BINARY is not set: not checked.");
        return;
    };
    // A data folder made and written by this version, then closed.
    let dir = std::env::temp_dir().join(format!("cms-harness-previous-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    {
        let conn = cms_harness::store::open(&dir.join("harness.db").to_string_lossy()).unwrap();
        let app = cms_harness::App::new(conn, dir.clone(), "http://127.0.0.1:4200".into(), "测试站".into());
        news(&app);
        ok(&app, &builder(), "update_collection", json!({ "name": "news", "public_read": true, "note": "公开" }));
        ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "开业", "slug": "open" } }));
        ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "首页",
            "content": "{% for n in collection('news') %}[{{ n.title }}]{% endfor %}" }));
        publish_all(&app);
        app.conn().checkpoint().unwrap();
    }

    // The previous release on that folder, on a port nothing else has.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let origin = format!("http://127.0.0.1:{port}");
    let child = std::process::Command::new(&previous)
        .env("HC_DATA", &dir)
        .env("HC_HOST", "127.0.0.1")
        .env("HC_PORT", port.to_string())
        .env("HC_ORIGIN", &origin)
        .env_remove("HC_DB")
        .env_remove("HC_DATABASE_URL")
        .env_remove("HC_TLS")
        .spawn()
        .unwrap_or_else(|e| panic!("could not start {previous}: {e}"));
    let mut running = Running(child);

    // Asked as a browser would: the entry protection turns script tools away.
    let client = reqwest::Client::builder().user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36").build().unwrap();
    let started = Instant::now();
    let home = loop {
        if let Ok(Some(status)) = running.0.try_wait() {
            panic!("the previous release stopped as it started ({status}): it cannot read this version's database");
        }
        match client.get(&origin).send().await {
            Ok(r) => break r,
            Err(_) if started.elapsed() < Duration::from_secs(30) => tokio::time::sleep(Duration::from_millis(200)).await,
            Err(e) => panic!("the previous release never answered: {e}"),
        }
    };
    assert_eq!(home.status(), 200);
    assert!(home.text().await.unwrap().contains("[开业]"), "the page reads the record this version wrote");
    let login = client.get(format!("{origin}/admin/login")).send().await.unwrap();
    assert_eq!(login.status(), 200);
    let api = client.get(format!("{origin}/api/v1/content/news")).send().await.unwrap();
    assert_eq!(api.status(), 200);
    assert!(api.text().await.unwrap().contains("开业"));

    drop(running);
    let _ = std::fs::remove_dir_all(&dir);
}
```

- [ ] **Step 2: Run it without a previous program**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --test previous_release -- --nocapture`
Expected: 1 passed, and the line `HC_PREVIOUS_BINARY is not set: not checked.` If it does not compile because `App::new`'s arguments differ, match them to `pub fn new` in `src/lib.rs`.

- [ ] **Step 3: Run it against the real v0.4.0**

Get the released program for this machine, into a folder outside the repository:

```bash
mkdir -p /tmp/hc-prev && gh release download v0.4.0 --repo Michaelzhao9/cms-harness --pattern '*macos-arm64.tar.gz' --dir /tmp/hc-prev --clobber && tar xzf /tmp/hc-prev/*.tar.gz -C /tmp/hc-prev
```

(If GitHub cannot be reached: `git worktree add /tmp/hc-prev-src v0.4.0 && (cd /tmp/hc-prev-src && CARGO_BUILD_JOBS=6 cargo +1.98.0 build --release --locked)`, and use `/tmp/hc-prev-src/target/release/cms-harness` below.)

Run: `HC_PREVIOUS_BINARY="$(ls /tmp/hc-prev/*/cms-harness)" CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --test previous_release -- --nocapture`
Expected: 1 passed. This is the first real proof of the rule: 0.4.0 serves a database that Task 1's `setup` made.

If it fails because 0.4.0 stopped as it started, read its message on stderr: it names what in the new database it could not read. That is a change of structure in this branch (or on `main` since 0.4.0) that broke the rule. Do not weaken the test. Report the message and stop; fixing it is a decision for the person, because it means something already merged since 0.4.0 must change.

- [ ] **Step 4: See the test fail when the rule is broken**

Temporarily add, as the last line of `structure` in `src/store.rs` before `Ok(())`:

```rust
    conn.execute_batch("ALTER TABLE collections RENAME COLUMN published TO live")?;
```

Run the command from Step 3 again.
Expected: FAIL. Either `guarded` refuses (`表 collections 的列 published 不见了`, when `store::open` panics in the test) or the previous release stops or answers without `[开业]`. Remove the line again and confirm `git diff src/store.rs` shows nothing from this step.

- [ ] **Step 5: Add it to CI**

In `.github/workflows/ci.yml`, after the line `      - run: cargo test --locked`, add:

```yaml
      # The rule behind going back a version: the last release still reads a database this version set up.
      - name: The last release reads this version's database
        env:
          GH_TOKEN: ${{ github.token }}
        run: |
          mkdir prev
          gh release download --repo "$GITHUB_REPOSITORY" --pattern '*linux-x86_64.tar.gz' --dir prev
          tar xzf prev/*.tar.gz -C prev
          HC_PREVIOUS_BINARY="$(ls "$PWD"/prev/*/cms-harness)" cargo test --locked --test previous_release -- --nocapture
```

`gh release download` without a tag takes the latest release. Check the file is still valid YAML: `python3 -c "import yaml,sys; yaml.safe_load(open('.github/workflows/ci.yml'))"` prints nothing.

- [ ] **Step 6: Write the rule down for contributors**

Append to `CONTRIBUTING.md`:

```markdown

## Changing the database's structure

A change of structure only adds. A new table, column or index is fine. Never drop, rename or retype a column, and never change what the values in an existing column mean: put the new shape in a new column and leave the old one.

This is what lets an environment go back to an older version without putting an older database back, so nothing written since the upgrade is lost. Two things hold every change to it: `store::guarded` undoes a change of structure that took rows or columns away, and CI starts the last release on a database the new code set up (`tests/previous_release.rs`).

Removing something for good takes two releases: one that stops using it, and a later one that removes it and says in its release manifest (`back_to`) which version is now the oldest an environment can go back to.
```

- [ ] **Step 7: Run everything, three ways, and clippy**

Run the three test commands and the clippy command from Global Constraints.
Expected: all pass.

- [ ] **Step 8: Commit**

```bash
git add tests/previous_release.rs .github/workflows/ci.yml CONTRIBUTING.md
git commit -m "test: the last release reads a database this version set up, in CI

Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>"
```
