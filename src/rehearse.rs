//! Trying another version before it runs, and switching to it.
//!
//! A rehearsal lets another version's program work on a copy of the data while this one goes on serving.
//! `cms-harness rehearse <copy>` (`on_copy`) is one version on the copy: it changes the copy's structure as it
//! would the database's, proves the change left the old data as it was, draws every page and compiles every
//! script, and prints what it found. `rehearse` is the whole of it, run by the serving version: the copy, this
//! version's own findings on it (the baseline), the other version's, this version's again on the changed copy
//! (which is what proves the way back), and the three compared into a report. `switch` is the real thing, after
//! a rehearsal that passed. Going back a version is the same road in the other direction.
//!
//! Nothing here puts a copy back, ever: the copy kept before a switch is insurance against the disk, and both
//! directions only change which program runs.

use crate::db::{Connection, OptionalExtension, Value as Sql};
use crate::site::{self, Mode};
use crate::{upgrade, App, Shared};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A rehearsal stops here, and says what it had and had not checked.
const LIMIT: Duration = Duration::from_secs(600);
/// How long a program is waited for past the limit it was given, before it is stopped.
const GRACE: Duration = Duration::from_secs(20);
/// The check of the live pages a version makes of itself before it takes over (`before_confirm`).
const QUICK: Duration = Duration::from_secs(30);
/// Postgres: the schema the copy is in, beside the data in the same database.
pub const SCHEMA: &str = "hc_rehearsal";
/// SQLite: the copy's folder in the data folder, and the file in it. The copy of the ledger is `ledger.db` in the
/// same folder, on either engine (`ledger_copy`): what every version from systems on looks for there.
const FOLDER: &str = ".rehearsal";
const COPY: &str = "harness.db";
const LEDGER_COPY: &str = "ledger.db";
/// Copies of the database kept from before a switch.
const SAVED: usize = 3;

/// One thing that does not work: a page that does not draw, a script that does not compile.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Failed {
    /// `page`, `function` (a script under `_fn`) or `script`.
    pub what: String,
    /// `live`, or `draft` for the site with every pending change laid over it.
    pub state: String,
    /// The site file.
    pub path: String,
    /// What failed and where, as the publish check would say it (a template's error names the file and line).
    pub error: String,
}

impl Failed {
    /// What it is told apart by, between one run and another.
    fn key(&self) -> String {
        format!("{}:{}", self.state, self.path)
    }
}

/// What one version found on a copy: what `cms-harness rehearse` prints. A field is only ever added: the
/// version that reads this is not the version that wrote it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Found {
    #[serde(default)]
    pub version: String,
    /// Why the change of structure did not go through.
    #[serde(default)]
    pub structure: Option<String>,
    /// What the change of structure did to data that was there before it.
    #[serde(default)]
    pub data: Vec<String>,
    /// Pages and scripts looked at, and those time ran out before.
    #[serde(default)]
    pub checked: usize,
    #[serde(default)]
    pub unchecked: usize,
    #[serde(default)]
    pub failed: Vec<Failed>,
}

/// One line of a report. `whose` says who can do something about it: `content` is the site's (a page, a
/// function, a setting that does not work under the other version: fixed here, by hand or by the assistant),
/// `program` the program's own (nobody here can fix it: the version is not switched to, and written down as
/// one that failed).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Problem {
    pub whose: String,
    /// `page`, `function`, `script`; or of the program's own: `structure` (the change of structure failed),
    /// `data` (it touched old data), `crash` (the other version stopped), `unreadable` (this version cannot
    /// work on the changed database).
    pub what: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub path: String,
    pub error: String,
    /// The version it failed under.
    pub under: String,
}

/// What a rehearsal came to. Kept as `versions/rehearsal.json`: the last one is what a switch goes by, and the
/// version switched to reads `known` from it. So here too a field is only ever added.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// The version rehearsed, and the one that was serving.
    pub version: String,
    #[serde(default)]
    pub from: String,
    /// `upgrade` or `back`.
    #[serde(default)]
    pub direction: String,
    /// When it ended, in seconds since 1970.
    #[serde(default)]
    pub at: u64,
    /// Upgrading: nothing that worked before fails. Going back: nothing of the program's own fails (the pages
    /// that will not show under the older version are listed as `content` problems, and the builder decides).
    #[serde(default)]
    pub passed: bool,
    /// Everything was looked at before time ran out.
    #[serde(default)]
    pub complete: bool,
    #[serde(default)]
    pub checked: usize,
    #[serde(default)]
    pub unchecked: usize,
    /// What was already failing before, under the serving version: not counted against the other one.
    #[serde(default)]
    pub already_broken: usize,
    #[serde(default)]
    pub problems: Vec<Problem>,
    /// What the version switched to need not stop for (`state:path`): what was already failing, and going
    /// back, the pages the builder was told will not show.
    #[serde(default)]
    pub known: Vec<String>,
    /// Why there was no rehearsal to speak of (no room for the copy, say).
    #[serde(default)]
    pub error: Option<String>,
}

/// Every table that holds what people made, as a change of structure must leave it: its columns, and each
/// of its rows as one number made of the values in them.
struct Table {
    name: String,
    columns: Vec<String>,
    /// Sorted.
    rows: Vec<u64>,
}

fn db(e: crate::db::Error) -> String {
    e.to_string()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The tables whose rows are people's: not the search index and the page cache's counters, which are made
/// again from them (`convert::TABLES` says the same of this version's; another version may have others).
fn tables(conn: &Connection) -> crate::db::Result<Vec<String>> {
    Ok(conn.tables()?.into_iter().filter(|t| !t.starts_with("search") && t != "epochs").collect())
}

fn row_number(row: &[Sql]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for value in row {
        match value {
            Sql::Null => 0u8.hash(&mut h),
            Sql::Integer(i) => (1u8, i).hash(&mut h),
            Sql::Real(f) => (2u8, f.to_bits()).hash(&mut h),
            Sql::Text(t) => (3u8, t).hash(&mut h),
            Sql::Blob(b) => (4u8, b).hash(&mut h),
        }
    }
    h.finish()
}

/// Every row of `table` in `columns`, each as a number, sorted. Read a page at a time, so a large table is
/// never in memory whole.
// ponytail: eight bytes a row are kept (80 MB for ten million rows), and two rows that come to the same
// number would hide a change of one into the other (64 bits: not in this lifetime). Compare in the database
// if a table ever outgrows the memory.
fn rows(conn: &Connection, table: &str, columns: &[String]) -> crate::db::Result<Vec<u64>> {
    const PAGE: usize = 2000;
    let names = columns.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    let n = columns.len();
    let mut out = vec![];
    match conn.engine() {
        crate::db::Engine::Sqlite => {
            let mut last = i64::MIN;
            loop {
                let page: Vec<(i64, u64)> = conn
                    .prepare(&format!("SELECT rowid, {names} FROM {table} WHERE rowid > ?1 ORDER BY rowid LIMIT {PAGE}"))?
                    .query_map([last], |r| Ok((r.get(0)?, row_number(&(1..=n).map(|i| r.get_ref(i).cloned()).collect::<crate::db::Result<Vec<_>>>()?))))?
                    .collect::<crate::db::Result<_>>()?;
                let Some((at, _)) = page.last() else { break };
                last = *at;
                out.extend(page.into_iter().map(|(_, number)| number));
            }
        }
        crate::db::Engine::Postgres => {
            // A cursor lives in a transaction; dropped, the transaction is undone and the cursor with it.
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(&format!("DECLARE hc_rows NO SCROLL CURSOR FOR SELECT {names} FROM {table}"))?;
            loop {
                let page: Vec<u64> = tx
                    .prepare(&format!("FETCH {PAGE} FROM hc_rows"))?
                    .query_map([], |r| Ok(row_number(&(0..n).map(|i| r.get_ref(i).cloned()).collect::<crate::db::Result<Vec<_>>>()?)))?
                    .collect::<crate::db::Result<_>>()?;
                if page.is_empty() {
                    break;
                }
                out.extend(page);
            }
        }
    }
    out.sort_unstable();
    Ok(out)
}

/// The data as it is before a change of structure, in the databases `conns` together: a table both have (the
/// ledger and a system share two) is one table of the rows of both.
fn before(conns: &[&Connection]) -> crate::db::Result<Vec<Table>> {
    let mut all: Vec<Table> = vec![];
    for conn in conns {
        for name in tables(conn)? {
            let columns = conn.columns(&name)?;
            let rows = rows(conn, &name, &columns)?;
            match all.iter_mut().find(|t| t.name == name) {
                Some(table) => table.rows.extend(rows),
                None => all.push(Table { name, columns, rows }),
            }
        }
    }
    for table in &mut all {
        table.rows.sort_unstable();
    }
    Ok(all)
}

/// How many of `before` are not among `now` (both sorted; a number that was there twice must be there twice).
fn gone(before: &[u64], now: &[u64]) -> usize {
    let (mut i, mut missing) = (0, 0);
    for number in before {
        while i < now.len() && now[i] < *number {
            i += 1;
        }
        match now.get(i) {
            Some(same) if same == number => i += 1,
            _ => missing += 1,
        }
    }
    missing
}

/// What a change of structure did that it may not do: every table that was there is still there with the
/// columns it had, and every row it held is still in it with the same values in those columns. Rows and
/// columns it added are its own business.
/// A table may have moved from one of `conns` to another (the ledger out of the one database of an environment
/// from before systems): it is looked for in all of them.
fn touched(conns: &[&Connection], before: &[Table]) -> crate::db::Result<Vec<String>> {
    let mut there = vec![];
    for conn in conns {
        there.push(conn.tables()?);
    }
    let mut out = vec![];
    'tables: for table in before {
        let holding: Vec<&Connection> = conns.iter().zip(&there).filter(|(_, t)| t.contains(&table.name)).map(|(c, _)| *c).collect();
        if holding.is_empty() {
            out.push(format!("表 {} 不见了。", table.name));
            continue;
        }
        let mut now = vec![];
        for conn in holding {
            let have = conn.columns(&table.name)?;
            if let Some(column) = table.columns.iter().find(|c| !have.contains(c)) {
                out.push(format!("表 {} 的列 {column} 不见了。", table.name));
                continue 'tables;
            }
            now.extend(rows(conn, &table.name, &table.columns)?);
        }
        now.sort_unstable();
        let missing = gone(&table.rows, &now);
        if missing > 0 {
            out.push(format!("表 {} 原有的 {} 行里，有 {missing} 行被改动或删掉了。", table.name, table.rows.len()));
        }
    }
    Ok(out)
}

/// Draws every page and compiles every script of the site as `mode` sees it, into `found`: the pages and
/// scripts a publish checks (`site::check_live`), for the drafts as well, each failure kept apart, and
/// stopping at `deadline` with the rest counted as not looked at. Nothing is run and nothing outside the
/// database is asked: a page's render only reads, and a function is linked, not called.
fn check(conn: &Connection, mode: Mode, deadline: Option<Instant>, found: &mut Found) -> Result<(), String> {
    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
    let preview = mode == Mode::Preview;
    let state = if preview { "draft" } else { "live" };
    let there = if preview { "draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL" } else { "published IS NOT NULL" };
    let doc = if preview { "CASE WHEN draft_deleted <> 0 THEN NULL ELSE coalesce(draft, published) END" } else { "published" };
    let paths: Vec<String> = conn.prepare(&format!("SELECT path FROM site_files WHERE {there} ORDER BY path")).and_then(|mut s| s.query_map([], |r| r.get(0))?.collect()).map_err(fail)?;
    let pulled_in = site::pulled_in(conn, mode)?;
    let ends = crate::ends::load(conn, preview);
    let record_pages = crate::routes::routable(conn, mode);
    let counted = |path: &String| path.ends_with(".html") || site::source_type(path).is_some();
    // A test build can be told that this version draws no page: what a version that reads templates another
    // way would look like here.
    let draws_nothing = cfg!(debug_assertions) && std::env::var("HC_TEST_REHEARSE_PAGES").is_ok_and(|v| v == found.version);
    for (i, path) in paths.iter().enumerate() {
        if deadline.is_some_and(|at| Instant::now() > at) {
            found.unchecked += paths[i..].iter().filter(|p| counted(p)).count();
            break;
        }
        let ctx = json!({ "request": { "path": format!("/{path}"), "query": {} }, "member": null });
        // Whether it draws, not what it looks like: a picture's size is not looked up.
        let draws = |ctx: Value| site::render(conn, Path::new(""), mode, path, ctx).map(drop);
        let (what, result) = if path == "_item.html" || path.ends_with("/_item.html") {
            // A detail template is drawn as the page of a record a visitor may open, of each collection it
            // serves; not at all while there is none.
            // ponytail: the first record of each collection, as a publish checks it; every record if a
            // version ever fails on some records' pages and not on others'.
            let mut result = Ok(());
            for (def, _) in record_pages.iter().filter(|(def, template)| template == path && def.access.is_public()) {
                let first: Option<(i64, String)> = conn
                    .query_row(&format!("SELECT id, {doc} FROM records WHERE collection = ?1 AND {doc} IS NOT NULL ORDER BY id LIMIT 1"), [&def.name], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()
                    .map_err(fail)?;
                let open = |(id, doc): &(i64, String)| {
                    let url = crate::routes::url_for(conn, mode, def, *id, &serde_json::from_str(doc).unwrap_or(Value::Null));
                    !url.is_some_and(|u| crate::ends::closed(&ends, u.trim_start_matches('/')))
                };
                if let Some((id, _)) = first.filter(open) {
                    let mut ctx = ctx.clone();
                    ctx["route"] = json!({ "collection": def.name, "id": id });
                    result = result.and(draws(ctx));
                }
            }
            ("page", result)
        } else if path.ends_with(".html") {
            // A layout or a fragment is drawn as part of the pages that pull it in; a page inside a surface
            // only members enter fails on the very member it is for.
            if pulled_in.contains(path) || crate::ends::closed(&ends, path) {
                continue;
            }
            ("page", draws(ctx))
        } else if site::source_type(path).is_some() {
            let source = site::file(conn, mode, path)?.unwrap_or_default();
            let function = crate::func::is_fn_path(path);
            let fits = |js: String| match function {
                true => crate::func::modules(conn, mode, path, &js).and_then(|all| crate::func::link(path, &js, &all)),
                false => Ok(()),
            };
            (if function { "function" } else { "script" }, site::transpile(path, &source).and_then(fits))
        } else {
            continue;
        };
        found.checked += 1;
        let result = if draws_nothing && what == "page" { Err("测试：这个版本故意画不出页面。".to_string()) } else { result };
        if let Err(error) = result {
            found.failed.push(Failed { what: what.into(), state: state.into(), path: path.clone(), error });
        }
    }
    Ok(())
}

/// One version's whole look at a copy: the change of structure, what it did to the data, then the site,
/// live and (when anything waits to be published) with the drafts laid over it. `ledger` is where the copy of
/// the ledger is: a copy from before systems has its ledger inside it, and it is taken out to there, as the
/// first start of this version does with the database itself (`store::convert_old`).
fn found_on(conn: Connection, ledger: &Path, me: &str, deadline: Option<Instant>) -> Found {
    let mut found = Found { version: me.to_string(), ..Default::default() };
    let old = match conn.tables() {
        Ok(tables) => tables.iter().any(|t| t == "admins"),
        Err(e) => {
            found.structure = Some(format!("副本读不出来：{e}"));
            return found;
        }
    };
    let opened = match old {
        true => Ok(None),
        false => crate::store::connect(&ledger.to_string_lossy()).map(Some),
    };
    let ledger_conn = match opened {
        Ok(l) => l,
        Err(e) => {
            found.structure = Some(format!("账本的副本打不开：{e}"));
            return found;
        }
    };
    let was = match before(&[Some(&conn), ledger_conn.as_ref()].into_iter().flatten().collect::<Vec<_>>()) {
        Ok(was) => was,
        Err(e) => {
            found.structure = Some(format!("副本读不出来：{e}"));
            return found;
        }
    };
    // The same calls that change the real databases: each one transaction, kept or undone whole.
    let changed = (|| -> Result<(Connection, Connection), String> {
        let setup = |e: anyhow::Error| e.to_string();
        if old {
            let conn = crate::store::setup(crate::store::setup_ledger(conn).map_err(setup)?).map_err(setup)?;
            crate::store::write_ledger(&conn, ledger)?;
            crate::store::take_ledger_out(&conn)?;
            return Ok((crate::store::open_ledger(&ledger.to_string_lossy()).map_err(setup)?, conn));
        }
        let ledger = crate::store::setup_ledger(ledger_conn.expect("opened when not old")).map_err(setup)?;
        Ok((ledger, crate::store::setup(conn).map_err(setup)?))
    })();
    let (ledger, conn) = match changed {
        Ok(both) => both,
        Err(e) => {
            found.structure = Some(e);
            return found;
        }
    };
    found.data = touched(&[&conn, &ledger], &was).unwrap_or_else(|e| vec![format!("改完结构以后副本读不出来：{e}")]);
    // With nothing pending the drafts are the live site: drawn once.
    let pending = crate::changes::pending_order(&conn).map_or(true, |p| !p.is_empty());
    for mode in [Mode::Live, Mode::Preview] {
        if mode == Mode::Live || pending {
            if let Err(error) = check(&conn, mode, deadline, &mut found) {
                found.failed.push(Failed { what: "site".into(), state: if mode == Mode::Live { "live" } else { "draft" }.into(), path: String::new(), error });
            }
        }
    }
    found
}

/// Where the SQLite copy of a rehearsal is.
fn copy_file(data: &Path) -> PathBuf {
    data.join(FOLDER).join(COPY)
}

/// `cms-harness rehearse <copy>`: this version on the copy a rehearsal made (the file in the data folder's
/// rehearsal folder, or on Postgres the rehearsal's schema, and nothing else: it changes the structure of
/// what it is pointed at). It listens nowhere, sends nothing and reaches no outside service. An error is this
/// version unable to do it at all.
pub fn on_copy(data: &Path, copy: &str) -> Result<Found, String> {
    let me = upgrade::me();
    if cfg!(debug_assertions) && std::env::var("HC_TEST_REHEARSE_FAIL").is_ok_and(|v| v == me) {
        return Err("测试：这个版本故意在演练时停下。".into());
    }
    let deadline = std::env::var("HC_REHEARSE_SECONDS").ok().and_then(|s| s.parse().ok()).map(|s| Instant::now() + Duration::from_secs(s));
    let ledger = data.join(FOLDER).join(LEDGER_COPY);
    crate::store::private_dir(&data.join(FOLDER)).map_err(|e| format!("建不了演练用的目录：{e}"))?;
    let conn = match std::env::var("HC_DATABASE_URL").ok().filter(|v| !v.trim().is_empty()) {
        Some(url) if copy == SCHEMA => Connection::open_schema(&url, copy).map_err(|e| format!("打不开演练用的副本：{e}"))?,
        Some(_) => return Err(format!("演练只在这个数据库里名叫 {SCHEMA} 的副本上做，不在“{copy}”上。")),
        None if Path::new(copy) == copy_file(data) && Path::new(copy).is_file() => crate::store::connect(copy).map_err(|e| format!("打不开演练用的副本：{e}"))?,
        None => return Err(format!("演练只在 {} 这份副本上做，不在“{copy}”上：它会改掉所给数据库的结构。", copy_file(data).display())),
    };
    Ok(found_on(conn, &ledger, &me, deadline))
}

/// Why a program run on the copy has nothing to show.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    /// It was still at it when time ran out.
    Late,
    /// It stopped, or could not be run; with what it said.
    Died(String),
}

/// The three runs on the copy, made into a report: only what worked under the serving version (`baseline`) and
/// fails under the other counts. `target` is the other version's run; `again` this version's on the copy the
/// other one changed (none when going back: an older version changes nothing).
pub fn compare(version: &str, me: &str, back: bool, baseline: &Found, target: &Result<Found, Stop>, again: Option<&Result<Found, Stop>>) -> Report {
    let was_broken: Vec<String> = baseline.failed.iter().map(Failed::key).collect();
    let mut report = Report { version: version.into(), from: me.into(), direction: if back { "back" } else { "upgrade" }.into(), at: now(), already_broken: was_broken.len(), known: was_broken.clone(), ..Default::default() };
    let own = |what: &str, error: &str, under: &str| Problem { whose: "program".into(), what: what.into(), state: String::new(), path: String::new(), error: error.into(), under: under.into() };
    let late = "到 10 分钟还没有做完，已经停下。";
    let mut all = true;
    match target {
        Err(Stop::Late) => (all, report.error) = (false, Some(late.into())),
        Err(Stop::Died(why)) => report.problems.push(own("crash", why, version)),
        Ok(found) => {
            report.problems.extend(found.structure.iter().map(|e| own("structure", e, version)));
            report.problems.extend(found.data.iter().map(|e| own("data", e, version)));
            for f in found.failed.iter().filter(|f| !was_broken.contains(&f.key())) {
                report.problems.push(Problem { whose: "content".into(), what: f.what.clone(), state: f.state.clone(), path: f.path.clone(), error: f.error.clone(), under: version.into() });
                // Going back, these are the pages the builder is told will not show.
                if back {
                    report.known.push(f.key());
                }
            }
            (report.checked, report.unchecked) = (found.checked, found.unchecked);
        }
    }
    match again {
        None => all &= back || report.problems.iter().any(|p| p.whose == "program"),
        Some(Err(Stop::Late)) => (all, report.error) = (false, Some(late.into())),
        Some(Err(Stop::Died(why))) => report.problems.push(own("unreadable", why, me)),
        Some(Ok(found)) => {
            report.problems.extend(found.structure.iter().map(|e| own("unreadable", e, me)));
            report.problems.extend(found.data.iter().map(|e| own("data", e, me)));
            // What this version drew before the other one changed the database, and cannot draw now.
            for f in found.failed.iter().filter(|f| !was_broken.contains(&f.key())) {
                report.problems.push(Problem { whose: "program".into(), what: f.what.clone(), state: f.state.clone(), path: f.path.clone(), error: f.error.clone(), under: me.into() });
            }
            report.unchecked += found.unchecked;
        }
    }
    report.complete = all && report.unchecked == 0;
    report.passed = all && !report.problems.iter().any(|p| p.whose == "program" || !back);
    report
}

/// The rehearsal or switch under way, by the version it is of: one at a time.
static BUSY: Mutex<Option<String>> = Mutex::new(None);

/// Held while a rehearsal or a switch is under way.
struct Busy;

impl Busy {
    fn take(version: &str) -> Result<Busy, String> {
        let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(other) = busy.as_ref() {
            return Err(format!("{other} 的演练或切换正在进行，等它结束再试。"));
        }
        *busy = Some(version.to_string());
        Ok(Busy)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        *BUSY.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// The version a rehearsal or a switch is under way of, if one is.
pub fn busy() -> Option<String> {
    BUSY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The copy a rehearsal works on. Gone when this is dropped, however the rehearsal ended.
struct Copy {
    /// What `cms-harness rehearse` is given.
    name: String,
    folder: Option<PathBuf>,
    /// Postgres: a connection to drop the schema with.
    schema: Option<Connection>,
}

impl Copy {
    /// Copies system `site`'s database: SQLite to a file in a folder of the data folder, Postgres to a schema
    /// beside the data in the same database, so that what only Postgres would trip over shows in the rehearsal;
    /// and the ledger into the same folder (`LEDGER_COPY`). What a run that never finished left behind goes
    /// first. Uploaded files are not copied: the copy's pages name them and the rehearsal reads none. Nor is a
    /// system's own data (`app.db`): a rehearsal links scripts and runs none, and no version changes its tables.
    // ponytail: system `site` only: the pages a version is checked by are its pages. Copy every system if another
    // system's pages must pass the rehearsal too.
    fn make(app: &App) -> Result<Copy, String> {
        let (path, more) = {
            let site = app.site();
            let conn = site.read();
            (conn.path().map(String::from), conn.readers())
        };
        let folder = app.data_dir.join(FOLDER);
        let ledger = || crate::backup::save_db(&app.ledger().conn(), &folder.join(LEDGER_COPY));
        match path.as_deref() {
            Some("") => Err("这个数据库在内存里，没有可以演练的副本。".into()),
            Some(path) => {
                let _ = std::fs::remove_dir_all(&folder);
                // The copy is no larger than the file and its log; a tenth over, and room to go on working.
                let size: u64 = ["", "-wal"].iter().filter_map(|s| std::fs::metadata(format!("{path}{s}")).ok()).map(|m| m.len()).sum();
                let needed = size + size / 10 + (16 << 20);
                if let Some(free) = free_bytes(&app.data_dir).filter(|free| *free < needed) {
                    return Err(format!("磁盘不够放一份数据库副本：要 {} MB，只剩 {} MB。腾出空间再演练。", needed >> 20, free >> 20));
                }
                crate::store::private_dir(&folder).map_err(|e| format!("建不了演练用的目录 {}：{e}", folder.display()))?;
                let copy = Copy { name: copy_file(&app.data_dir).to_string_lossy().into_owned(), folder: Some(folder.clone()), schema: None };
                // A connection of its own, as a backup has: the writer goes on writing meanwhile.
                let own = Connection::open(path).map_err(|e| format!("复制数据库失败：{e}"))?;
                crate::backup::save_db(&own, Path::new(&copy.name))?;
                ledger()?;
                Ok(copy)
            }
            None => {
                // ponytail: the room on the Postgres server's disk is not looked at (this program cannot see
                // it); a copy that does not fit fails as it is made, and is dropped. And the copy holds the
                // tables and columns this version knows: what only a newer version added (after going back)
                // is made again there by that version's rehearsal, empty.
                let url = std::env::var("HC_DATABASE_URL").ok().filter(|v| crate::db::is_postgres(v)).ok_or("演练要用 HC_DATABASE_URL 再连一次这个 Postgres，而它没有设。")?;
                let from = more.ok_or("这个数据库没有读连接，不能复制。")?().map_err(db)?;
                Connection::open_schema(&url, SCHEMA).and_then(|left| left.execute_batch(&format!("DROP SCHEMA {SCHEMA} CASCADE"))).map_err(|e| format!("复制数据库失败：{e}"))?;
                let to = Connection::open_schema(&url, SCHEMA).map_err(|e| format!("复制数据库失败：{e}"))?;
                let to = crate::store::setup(to).map_err(|e| format!("复制数据库失败：{e}"));
                // From here the schema is there: whatever happens next, it is dropped with this.
                let drop_with = Connection::open_schema(&url, SCHEMA).map_err(|e| format!("复制数据库失败：{e}"))?;
                let _ = std::fs::remove_dir_all(&folder);
                crate::store::private_dir(&folder).map_err(|e| format!("建不了演练用的目录 {}：{e}", folder.display()))?;
                let copy = Copy { name: SCHEMA.into(), folder: Some(folder.clone()), schema: Some(drop_with) };
                crate::convert::copy_all(&from, &to?, false).map_err(|e| format!("复制数据库失败：{e}"))?;
                ledger()?;
                Ok(copy)
            }
        }
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        if let Some(folder) = &self.folder {
            let _ = std::fs::remove_dir_all(folder);
        }
        if let Some(conn) = &self.schema {
            let _ = conn.execute_batch(&format!("DROP SCHEMA IF EXISTS {SCHEMA} CASCADE"));
        }
    }
}

/// The room left on the disk `dir` is on, where `df` says.
fn free_bytes(dir: &Path) -> Option<u64> {
    let out = std::process::Command::new("df").arg("-Pk").arg(dir).output().ok().filter(|o| o.status.success())?;
    // "Filesystem 1024-blocks Used Available Capacity Mounted on", then the one line asked for.
    String::from_utf8_lossy(&out.stdout).lines().nth(1)?.split_whitespace().filter_map(|x| x.parse::<u64>().ok()).nth(2).map(|k| k * 1024)
}

/// Runs `program rehearse <copy>` and reads what it prints. It is given what is left of the time, and
/// stopped when it is still running a while after that.
fn one_run(program: &Path, data: &Path, copy: &str, deadline: Instant) -> Result<Found, Stop> {
    use std::io::Read;
    use std::process::Stdio;
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Stop::Late);
    }
    let mut command = upgrade::command(program, &upgrade::installed());
    command.arg("rehearse").arg(copy).env("HC_DATA", data).env("HC_REHEARSE_SECONDS", left.as_secs().max(1).to_string());
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| Stop::Died(format!("没能运行 {}：{e}", program.display())))?;
    // Read as it writes: a pipe nobody reads fills, and the program would wait on it for ever.
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        })
    };
    let out = read(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = read(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() > deadline + GRACE => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(Stop::Died(e.to_string())),
        }
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    let Some(status) = status else { return Err(Stop::Late) };
    let said = || err.trim().chars().take(2000).collect::<String>();
    if !status.success() {
        return Err(Stop::Died(format!("{status}：{}", said())));
    }
    // The report is the last line it printed.
    serde_json::from_str(out.trim().lines().last().unwrap_or_default()).map_err(|e| Stop::Died(format!("它的报告读不懂（{e}）：{}", said())))
}

/// A rehearsal of `version`, when there can be one, and which way it goes.
struct Plan {
    version: String,
    me: String,
    back: bool,
}

fn plan(data: &Path, version: &str) -> Result<Plan, String> {
    let me = upgrade::me();
    if version == me {
        return Err(format!("现在运行的就是 {me}。"));
    }
    upgrade::runnable(data, version)?;
    Ok(Plan { version: version.into(), back: upgrade::older(version, &me), me })
}

/// The rehearsal itself. An error is one that never got as far as the other version.
fn rehearsed(app: &App, plan: &Plan) -> Result<Report, String> {
    let deadline = Instant::now() + LIMIT;
    let copy = Copy::make(app)?;
    let me = std::env::current_exe().map_err(|e| format!("找不到正在运行的程序文件：{e}"))?;
    let data = &app.data_dir;
    // What this version makes of the data as it is: taken on the copy, so that all the runs look at the same
    // data whatever is written meanwhile.
    let baseline = match one_run(&me, data, &copy.name, deadline) {
        Ok(found) if found.structure.is_none() => found,
        Ok(found) => return Err(format!("现在这个版本自己在副本上就没查成：{}", found.structure.unwrap_or_default())),
        Err(Stop::Late) => return Err("到 10 分钟，现在这个版本自己还没把副本查完，所以没有演练。".into()),
        Err(Stop::Died(why)) => return Err(format!("现在这个版本自己在副本上就没查成：{why}")),
    };
    // Checked again before it runs, as before every run of a kept program.
    let program = upgrade::runnable(data, &plan.version)?;
    let target = one_run(&program, data, &copy.name, deadline);
    // Then this version on what the other one made of the copy: the proof that going back works. Not after
    // the other one failed at the structure (there is nothing changed to read), nor going back.
    let changed = matches!(&target, Ok(found) if found.structure.is_none());
    let again = (changed && !plan.back).then(|| one_run(&me, data, &copy.name, deadline));
    Ok(compare(&plan.version, &plan.me, plan.back, &baseline, &target, again.as_ref()))
}

/// Rehearses, writes the report down as the last one, and writes the version down as one that failed when
/// the failure is the program's own.
fn carry_out(app: &App, plan: &Plan) -> Report {
    let report = rehearsed(app, plan).unwrap_or_else(|error| Report { version: plan.version.clone(), from: plan.me.clone(), direction: if plan.back { "back" } else { "upgrade" }.into(), at: now(), error: Some(error), ..Default::default() });
    let own: Vec<&str> = report.problems.iter().filter(|p| p.whose == "program").map(|p| p.error.as_str()).collect();
    if let Some(first) = own.first() {
        if let Err(e) = upgrade::mark_bad(&app.data_dir, &plan.version, &format!("演练没有通过：{first}")) {
            eprintln!("{e}");
        }
    }
    if let Err(e) = save(&app.data_dir, &report) {
        eprintln!("{e}");
    }
    report
}

/// Rehearses `version` (kept here, newer or older than the one running) and returns the report, which is also
/// kept as the last one. Up to ten minutes. Switches nothing.
pub fn rehearse(app: &App, version: &str) -> Result<Report, String> {
    let _busy = Busy::take(version)?;
    Ok(carry_out(app, &plan(&app.data_dir, version)?))
}

/// `rehearse` begun and left to run: the report is read with `last` once `busy` says it is over.
pub fn start(app: Shared, version: &str) -> Result<(), String> {
    let busy = Busy::take(version)?;
    let plan = plan(&app.data_dir, version)?;
    std::thread::Builder::new()
        .name("rehearsal".into())
        .spawn(move || {
            let _busy = busy;
            carry_out(&app, &plan);
        })
        .map(drop)
        .map_err(|e| format!("演练没能开始：{e}"))
}

fn report_file(data: &Path) -> PathBuf {
    upgrade::versions(data).join("rehearsal.json")
}

/// The last rehearsal's report, if there was one.
pub fn last(data: &Path) -> Option<Report> {
    serde_json::from_slice(&std::fs::read(report_file(data)).ok()?).ok()
}

fn save(data: &Path, report: &Report) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("演练的报告没能存下来：{e}");
    crate::store::private_dir(&upgrade::versions(data)).map_err(failed)?;
    let tmp = report_file(data).with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(report).map_err(|e| e.to_string())?).map_err(failed)?;
    std::fs::rename(&tmp, report_file(data)).map_err(failed)
}

/// The versions this environment can go back to from the one running: confirmed here before (or the
/// installed program), older than this one, not below the floor of the database, not older than the installed
/// program, and still on disk. A list to choose from: a kept program is checked in full (`upgrade::runnable`)
/// when it is rehearsed and again when it is switched to.
pub fn back_to(data: &Path) -> Vec<String> {
    let (me, installed) = (upgrade::me(), upgrade::installed());
    let state = upgrade::State::load(data).ok().flatten().unwrap_or_default();
    let mut all = state.confirmed.clone();
    all.push(installed.version.clone());
    all.sort_by_key(|v| upgrade::parse(v));
    all.dedup();
    let on_disk = |v: &String| *v == installed.version || upgrade::versions(data).join(v).join(upgrade::PROGRAM).is_file();
    let allowed = |v: &String| upgrade::older(v, &me) && !upgrade::older(v, &installed.version) && !state.floor.as_deref().is_some_and(|floor| upgrade::older(v, floor));
    all.into_iter().filter(|v| allowed(v) && on_disk(v)).collect()
}

/// The check a version being switched to makes of the live site before it takes over: the same pages and
/// scripts as a rehearsal, with a short time to do it in (the rehearsal looked at everything; this is for
/// what changed since). What the last rehearsal of this version knew to fail does not stop it.
pub fn before_confirm(conn: &Connection, data: &Path) -> Result<(), String> {
    let me = upgrade::me();
    let known = last(data).filter(|r| r.version == me).map(|r| r.known).unwrap_or_default();
    let mut found = Found { version: me, ..Default::default() };
    check(conn, Mode::Live, Some(Instant::now() + QUICK), &mut found)?;
    let new: Vec<&Failed> = found.failed.iter().filter(|f| !known.contains(&f.key())).collect();
    match new.first() {
        None => Ok(()),
        Some(first) => Err(format!("{} 个页面或脚本在这个版本下出错，第一个是 {}：{}", new.len(), first.path, first.error)),
    }
}

/// Whether the copy saved at `saved` is one: it opens as a database, and every table this version copies (of a
/// system or of the ledger) holds as many rows there as in `live`.
pub fn check_saved(live: &Connection, saved: &Path) -> Result<(), String> {
    let unread = |e: crate::db::Error| format!("另存的数据库 {} 读不出来：{e}", saved.display());
    if !saved.is_file() {
        return Err(format!("另存的数据库 {} 没有写出来", saved.display()));
    }
    let copy = Connection::open(saved).map_err(unread)?;
    let (there, theirs) = (live.tables().map_err(db)?, copy.tables().map_err(unread)?);
    let count = |conn: &Connection, table: &str| conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get::<_, i64>(0));
    // A copy of SQLite is the whole file; one of Postgres holds a system's tables (the ledger is never there).
    let copied = match live.engine() {
        crate::db::Engine::Sqlite => crate::convert::all_tables(),
        crate::db::Engine::Postgres => crate::convert::SYSTEM_TABLES.to_vec(),
    };
    for table in copied.into_iter().filter(|t| there.iter().any(|x| x == t)) {
        if !theirs.iter().any(|x| x == table) {
            return Err(format!("另存的数据库 {} 里没有表 {table}", saved.display()));
        }
        let (ours, kept) = (count(live, table).map_err(db)?, count(&copy, table).map_err(unread)?);
        if ours != kept {
            return Err(format!("另存的数据库 {} 里表 {table} 是 {kept} 行，原库是 {ours} 行", saved.display()));
        }
    }
    Ok(())
}

/// Leaves the copies of the `keep` newest switches in `dir` (a switch saves the ledger and each system, each a
/// file of its own); older ones go. Told apart by the time their names end in.
fn keep_newest(dir: &Path, keep: usize) {
    let stamp = |name: &str| name.strip_suffix(".db").and_then(|n| n.get(n.len().checked_sub(15)?..)).map(String::from);
    let mut saved: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            Some((stamp(&name).filter(|_| name.starts_with("before-upgrade-"))?, e.path()))
        })
        .collect();
    saved.sort();
    let mut times: Vec<&String> = saved.iter().map(|(t, _)| t).collect();
    times.dedup();
    let kept: Vec<String> = times.iter().rev().take(keep).map(|t| t.to_string()).collect();
    for (_, path) in saved.iter().filter(|(t, _)| !kept.contains(t)) {
        crate::backup::remove_db(path);
    }
}

/// Saves one database as one SQLite file under `backups/` before the switch to `version` at `stamp`, and checks
/// what was saved: `what` is empty for system `site` (`before-upgrade-<version>-<stamp>.db`), else `ledger` or
/// `system-<name>` in the name.
fn save_before(conn: &Connection, data: &Path, version: &str, what: &str, stamp: &str) -> Result<PathBuf, String> {
    let dir = data.join("backups");
    crate::store::private_dir(&dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
    let path = match what {
        "" => dir.join(format!("before-upgrade-{version}-{stamp}.db")),
        what => dir.join(format!("before-upgrade-{version}-{what}-{stamp}.db")),
    };
    crate::backup::save_db(conn, &path)?;
    if let Err(e) = check_saved(conn, &path) {
        crate::backup::remove_db(&path);
        return Err(format!("{e}，所以没有切换。"));
    }
    Ok(path)
}

/// Saves the ledger and every system before the switch to `version` (decision 11 of the systems plan), each
/// checked, and each system's own data (`app.db`) when it has some; uploaded files are not saved: a switch does not
/// touch them. Returns where system `site`'s went.
// ponytail: the own data is copied through a connection of its own (one state of the file), without taking it from
// the runs that may still write it on a reader while the writers are held; hold `System::close_app` here too if a
// switch must see it frozen.
fn save_all_before(systems: &[(&str, &Connection)], ledger: &Connection, data: &Path, version: &str) -> Result<PathBuf, String> {
    let stamp: String = ledger.query_row("SELECT strftime('%Y%m%d-%H%M%S', 'now')", [], |r| r.get(0)).map_err(db)?;
    let mut site = None;
    let mut made = vec![];
    let saved = (|| {
        made.push(save_before(ledger, data, version, "ledger", &stamp)?);
        for (name, conn) in systems {
            let what = if *name == crate::systems::SITE { String::new() } else { format!("system-{name}") };
            let path = save_before(conn, data, version, &what, &stamp)?;
            if what.is_empty() {
                site = Some(path.clone());
            }
            made.push(path);
            // Its own data beside it, when it has some (`appdata`): `…-app-<stamp>.db`, kept and let go with the rest.
            let app = data.join("backups").join(format!("before-upgrade-{version}-{}app-{stamp}.db", if what.is_empty() { String::new() } else { format!("{what}-") }));
            if crate::appdata::copy(data, name, &app).inspect_err(|_| crate::backup::remove_db(&app))? {
                made.push(app);
            }
        }
        Ok::<_, String>(())
    })();
    if let Err(e) = saved {
        made.iter().for_each(|p| crate::backup::remove_db(p));
        return Err(e);
    }
    keep_newest(&data.join("backups"), SAVED);
    site.ok_or_else(|| "没有系统 site。".to_string())
}

/// Switches the running server to `version`, which the last rehearsal was of and passed: `back` says which
/// way the caller means (an upgrade is to a newer version, going back to an older one), `incomplete` that a
/// rehearsal time ran out on is enough. Writes stop, the database is saved as a file and the file checked,
/// and this process becomes the other version, which opens the doors once its own checks pass or hands back
/// to this one. Returns once the copy is saved: the switch itself follows half a second later, so that the
/// answer gets out first.
pub fn switch(app: Shared, version: &str, back: bool, incomplete: bool) -> Result<Value, String> {
    if cfg!(not(unix)) {
        return Err("这个系统上不能在后台切换版本，请手动替换程序。".into());
    }
    let me = upgrade::me();
    if version == me || upgrade::older(version, &me) != back {
        return Err(match back {
            true => format!("{version} 不比现在运行的 {me} 旧，不是退回。"),
            false => format!("{version} 不比现在运行的 {me} 新，不是升级。"),
        });
    }
    let asked = "先演练这个版本，演练通过了才能切换。";
    let report = last(&app.data_dir).filter(|r| r.version == version && r.from == me).ok_or(asked)?;
    if !report.passed {
        return Err(format!("最近一次演练没有通过，所以不切换。{}", report.error.unwrap_or_default()));
    }
    if !report.complete && !incomplete {
        return Err(format!("最近一次演练没有查完（查了 {} 项，还有 {} 项没查）：要照样切换，请明确确认。", report.checked, report.unchecked));
    }
    upgrade::runnable(&app.data_dir, version)?;
    let busy = Busy::take(version)?;
    let (tell, told) = std::sync::mpsc::channel();
    let to = version.to_string();
    std::thread::Builder::new()
        .name("switch".into())
        .spawn(move || {
            let _busy = busy;
            // The writers, every system's and then the ledger's, held from here to the end: nothing more is written
            // by this server.
            let systems = app.systems();
            let held: Vec<crate::Writer> = systems.iter().map(|s| s.conn()).collect();
            let ledger = app.ledger().conn();
            let named: Vec<(&str, &Connection)> = systems.iter().zip(&held).map(|(s, c)| (s.name.as_str(), &**c)).collect();
            let saved = save_all_before(&named, &ledger, &app.data_dir, &to);
            let go = saved.is_ok();
            let _ = tell.send(saved);
            if !go {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
            held.iter().for_each(|c| drop(c.checkpoint()));
            let _ = ledger.checkpoint();
            // Back here only when the other version could not be run at all: this one goes on.
            let why = upgrade::switch(&app.data_dir, &to);
            eprintln!("{why}，仍以 {} 运行。", upgrade::me());
        })
        .map_err(|e| format!("切换没能开始：{e}"))?;
    let saved = told.recv().map_err(|_| "切换没能开始。".to_string())??;
    Ok(json!({ "switching": version, "from": me, "saved": saved.display().to_string() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(state: &str, path: &str) -> Failed {
        Failed { what: "page".into(), state: state.into(), path: path.into(), error: format!("{path} 第 3 行，出错。") }
    }

    fn found(failed: Vec<Failed>) -> Found {
        Found { version: "x".into(), checked: 10, failed, ..Default::default() }
    }

    #[test]
    fn only_what_worked_before_and_fails_now_counts() {
        let baseline = found(vec![failed("live", "old.html")]);
        // The other version draws everything this one draws: passed, and the page that was already broken is
        // neither a problem nor something to stop for after the switch.
        let same = Ok(found(vec![failed("live", "old.html")]));
        let report = compare("0.6.0", "0.5.1", false, &baseline, &same, Some(&same));
        assert!(report.passed && report.complete && report.problems.is_empty(), "{report:?}");
        assert_eq!((report.already_broken, report.known.clone(), report.checked, report.direction.as_str()), (1, vec!["live:old.html".to_string()], 10, "upgrade"));
        // A page that drew before and does not under the other version is the content's.
        let worse = Ok(found(vec![failed("live", "old.html"), failed("draft", "new.html")]));
        let report = compare("0.6.0", "0.5.1", false, &baseline, &worse, Some(&same));
        assert!(!report.passed);
        let p = &report.problems[0];
        assert_eq!((report.problems.len(), p.whose.as_str(), p.what.as_str(), p.state.as_str(), p.path.as_str(), p.under.as_str()), (1, "content", "page", "draft", "new.html", "0.6.0"));
        assert!(p.error.contains("第 3 行"), "where it failed is said");
        // The same page failing under this version on the changed copy is the program's own: the other
        // version broke the way back.
        let report = compare("0.6.0", "0.5.1", false, &baseline, &same, Some(&worse));
        let p = &report.problems[0];
        assert_eq!((report.passed, p.whose.as_str(), p.path.as_str(), p.under.as_str()), (false, "program", "new.html", "0.5.1"));
    }

    #[test]
    fn what_the_program_did_wrong_is_the_programs_own() {
        let baseline = found(vec![]);
        let kinds = |report: &Report| report.problems.iter().map(|p| format!("{}:{}", p.whose, p.what)).collect::<Vec<_>>();
        let structure = Ok(Found { structure: Some("改数据库结构时出错".into()), ..found(vec![]) });
        let report = compare("0.6.0", "0.5.1", false, &baseline, &structure, None);
        assert_eq!((report.passed, kinds(&report)), (false, vec!["program:structure".to_string()]));
        let data = Ok(Found { data: vec!["表 records 原有的 3 行里，有 1 行被改动或删掉了。".into()], ..found(vec![]) });
        let report = compare("0.6.0", "0.5.1", false, &baseline, &data, Some(&Ok(found(vec![]))));
        assert_eq!((report.passed, kinds(&report)), (false, vec!["program:data".to_string()]));
        let report = compare("0.6.0", "0.5.1", false, &baseline, &Err(Stop::Died("exit 101".into())), None);
        assert_eq!((report.passed, kinds(&report)), (false, vec!["program:crash".to_string()]));
        let report = compare("0.6.0", "0.5.1", false, &baseline, &Ok(found(vec![])), Some(&Err(Stop::Died("no such column".into()))));
        assert_eq!((report.passed, kinds(&report), report.problems[0].under.as_str()), (false, vec!["program:unreadable".to_string()], "0.5.1"));
    }

    #[test]
    fn a_rehearsal_time_ran_out_on_says_what_it_did_not_look_at() {
        let baseline = found(vec![]);
        // The other version stopped itself in time and counted what it left: passed so far, not complete.
        let partly = Ok(Found { unchecked: 7, ..found(vec![]) });
        let report = compare("0.6.0", "0.5.1", false, &baseline, &partly, Some(&Ok(found(vec![]))));
        assert_eq!((report.passed, report.complete, report.checked, report.unchecked), (true, false, 10, 7));
        // It had to be stopped: nothing is known, so nothing passed.
        let report = compare("0.6.0", "0.5.1", false, &baseline, &Err(Stop::Late), None);
        assert!(!report.passed && !report.complete && report.error.is_some());
        let report = compare("0.6.0", "0.5.1", false, &baseline, &Ok(found(vec![])), Some(&Err(Stop::Late)));
        assert!(!report.passed && !report.complete && report.error.is_some());
        // And an upgrade whose way back was never tried has not passed.
        let report = compare("0.6.0", "0.5.1", false, &baseline, &Ok(found(vec![])), None);
        assert!(!report.passed);
    }

    #[test]
    fn going_back_lists_the_pages_that_will_not_show_and_still_passes() {
        let baseline = found(vec![failed("live", "old.html")]);
        let older = Ok(found(vec![failed("live", "old.html"), failed("live", "uses-new.html")]));
        let report = compare("0.5.1", "0.6.0", true, &baseline, &older, None);
        assert!(report.passed && report.complete, "{report:?}");
        assert_eq!((report.direction.as_str(), report.problems.len(), report.problems[0].whose.as_str(), report.problems[0].path.as_str()), ("back", 1, "content", "uses-new.html"));
        assert_eq!(report.known, vec!["live:old.html".to_string(), "live:uses-new.html".into()], "the older version does not stop for the pages the builder was told of");
        // An older version that cannot work on the database at all is not gone back to.
        let report = compare("0.5.1", "0.6.0", true, &baseline, &Err(Stop::Died("no such table".into())), None);
        assert!(!report.passed);
    }

    #[test]
    fn rows_that_were_there_are_found_again_or_counted_as_gone() {
        assert_eq!(gone(&[1, 2, 2, 5], &[0, 1, 2, 2, 3, 5, 9]), 0, "rows added are no business of this");
        assert_eq!(gone(&[1, 2, 2, 5], &[1, 2, 5]), 1, "one of two rows alike is gone");
        assert_eq!(gone(&[1, 2, 5], &[]), 3);
        assert_eq!(gone(&[], &[1]), 0);
    }

    /// A set-up database with some rows in it: on SQLite, and on Postgres when `HC_TEST_DATABASE_URL` names a server.
    fn databases() -> Vec<Connection> {
        let mut all = vec![Connection::open_in_memory().unwrap()];
        if let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") {
            all.push(Connection::open_scratch(&url).unwrap());
        }
        all.into_iter()
            .map(|conn| {
                // Both kinds of tables, as one database from before systems has them.
                let conn = crate::store::setup(crate::store::setup_ledger(conn).unwrap()).unwrap();
                conn.execute_batch("INSERT INTO site_settings(key, value) VALUES ('a', '1'), ('b', '2'), ('c', '2'); INSERT INTO login_attempts(key) VALUES ('x'), ('x');").unwrap();
                conn
            })
            .collect()
    }

    #[test]
    fn a_change_of_structure_that_only_adds_touches_nothing() {
        for conn in databases() {
            let was = before(&[&conn]).unwrap();
            conn.execute_batch("ALTER TABLE site_settings ADD COLUMN extra TEXT; UPDATE site_settings SET extra = 'new'; INSERT INTO site_settings(key, value) VALUES ('d', '4'); CREATE TABLE more(id INTEGER PRIMARY KEY)").unwrap();
            assert_eq!(touched(&[&conn], &was).unwrap(), Vec::<String>::new());
            // Setting up again, as a rehearsal of the same version does, is such a change.
            let conn = crate::store::setup_ledger(conn).unwrap();
            assert_eq!(touched(&[&conn], &was).unwrap(), Vec::<String>::new());
        }
    }

    #[test]
    fn a_change_of_structure_that_changes_old_data_is_caught() {
        for conn in databases() {
            let was = before(&[&conn]).unwrap();
            // The count stays the same: counting rows would not see it.
            conn.execute_batch("UPDATE site_settings SET value = '3' WHERE key = 'b'").unwrap();
            let said = touched(&[&conn], &was).unwrap();
            assert!(said.len() == 1 && said[0].contains("site_settings") && said[0].contains("3 行") && said[0].contains("1 行"), "{said:?}");
            conn.execute_batch("UPDATE site_settings SET value = '2' WHERE key = 'b'; DELETE FROM login_attempts WHERE rowid = (SELECT min(rowid) FROM login_attempts)").unwrap();
            let said = touched(&[&conn], &was).unwrap();
            assert!(said.len() == 1 && said[0].contains("login_attempts"), "one of two rows alike: {said:?}");
            conn.execute_batch("ALTER TABLE site_settings DROP COLUMN value").unwrap();
            assert!(touched(&[&conn], &was).unwrap().iter().any(|s| s.contains("site_settings") && s.contains("value")));
            conn.execute_batch("DROP TABLE login_attempts").unwrap();
            assert!(touched(&[&conn], &was).unwrap().iter().any(|s| s.contains("login_attempts") && s.contains("不见了")));
        }
    }

    /// An empty folder of this test's own.
    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cms-harness-rehearse-unit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_saved_copy_is_one_only_when_it_opens_and_holds_every_row() {
        for conn in databases() {
            let data = dir(&format!("saved-{:?}", conn.engine()));
            let path = save_before(&conn, &data, "0.6.0", "", "20261201-000000").unwrap();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(path.starts_with(data.join("backups")) && name.starts_with("before-upgrade-0.6.0-") && name.ends_with(".db"), "{name}");
            check_saved(&conn, &path).unwrap();
            // A copy that lost a row is not one.
            Connection::open(&path).unwrap().execute_batch("DELETE FROM site_settings WHERE key = 'a'").unwrap();
            let e = check_saved(&conn, &path).unwrap_err();
            assert!(e.contains("site_settings") && e.contains("2 行") && e.contains("3 行"), "{e}");
            // Nor is a file that is no database, or no file at all.
            std::fs::write(&path, b"not a database, whatever its name says").unwrap();
            assert!(check_saved(&conn, &path).unwrap_err().contains("读不出来"));
            assert!(check_saved(&conn, &data.join("backups/none.db")).is_err());
        }
    }

    #[test]
    fn a_switch_saves_each_system_s_own_data_too() {
        let data = dir("own-data");
        let all = databases();
        let conn = &all[0];
        crate::appdata::open(&data, "shop").unwrap().execute_batch("CREATE TABLE p(name TEXT); INSERT INTO p VALUES ('鼓');").unwrap();
        save_all_before(&[("site", conn), ("shop", conn)], conn, &data, "0.6.0").unwrap();
        let saved: Vec<String> = std::fs::read_dir(data.join("backups")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        let own: Vec<&String> = saved.iter().filter(|n| n.contains("app-")).collect();
        assert!(own.len() == 1 && own[0].starts_with("before-upgrade-0.6.0-system-shop-app-"), "site has none, shop's is saved: {saved:?}");
        let rows: i64 = Connection::open(data.join("backups").join(own[0])).unwrap().query_row("SELECT count(*) FROM p", [], |r| r.get(0)).unwrap();
        assert_eq!((rows, saved.len()), (1, 4), "{saved:?}");
    }

    #[test]
    fn the_three_newest_saved_copies_stay() {
        let data = dir("newest");
        let backups = data.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        // The time decides, not the version in the name.
        for name in ["before-upgrade-0.9.0-20261101-000000.db", "before-upgrade-0.6.0-20261102-000000.db", "before-upgrade-0.5.1-20261103-000000.db", "before-upgrade-0.7.0-20261104-000000.db", "before-restore-20260101.zip"] {
            std::fs::write(backups.join(name), b"x").unwrap();
        }
        keep_newest(&backups, 3);
        let mut left: Vec<String> = std::fs::read_dir(&backups).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["before-restore-20260101.zip", "before-upgrade-0.5.1-20261103-000000.db", "before-upgrade-0.6.0-20261102-000000.db", "before-upgrade-0.7.0-20261104-000000.db"]);
    }

    #[test]
    fn a_page_or_a_function_that_does_not_work_is_found_live_and_in_the_drafts() {
        let app = App::new(crate::store::setup_ledger(Connection::open_in_memory().unwrap()).unwrap(), crate::store::setup(Connection::open_in_memory().unwrap()).unwrap(), dir("check"), "http://127.0.0.1:4200".into(), "测试站".into());
        let builder = crate::auth::admin_actor("b@test", "builder", None);
        let write = |path: &str, content: &str| crate::tools::call(&app, &builder, "write_site_file", json!({ "path": path, "content": content, "note": "n" })).unwrap();
        write("index.html", "<h1>fine</h1>");
        write("_fn/hello.js", "export default () => reply.json({ ok: true })");
        crate::tools::call(&app, &builder, "publish", json!({ "note": "first" })).unwrap();
        // A draft that reads a collection that is not there, beside the live site that works.
        write("about.html", "{% for n in collection('nothing') %}{{ n.title }}{% endfor %}");
        let conn = app.conn();
        let mut found = Found::default();
        check(&conn, Mode::Live, None, &mut found).unwrap();
        assert_eq!((found.checked, found.unchecked, &found.failed), (2, 0, &vec![]), "the live site works");
        check(&conn, Mode::Preview, None, &mut found).unwrap();
        assert_eq!(found.checked, 5);
        let f = &found.failed[0];
        assert_eq!((found.failed.len(), f.what.as_str(), f.state.as_str(), f.path.as_str()), (1, "page", "draft", "about.html"));
        assert!(f.error.contains("nothing"), "{}", f.error);
        // Live content that stopped working (as under a version that reads it another way).
        conn.execute("UPDATE site_files SET published = ?1 WHERE path = '_fn/hello.js'", [serde_json::to_string("import { gone } from './_lib.js';\nexport default () => gone()").unwrap()]).unwrap();
        let mut found = Found::default();
        check(&conn, Mode::Live, None, &mut found).unwrap();
        let f = &found.failed[0];
        assert_eq!((found.failed.len(), f.what.as_str(), f.state.as_str(), f.path.as_str()), (1, "function", "live", "_fn/hello.js"));
        // Out of time: nothing is drawn, and everything is counted as not looked at.
        let mut found = Found::default();
        check(&conn, Mode::Live, Some(Instant::now() - Duration::from_secs(1)), &mut found).unwrap();
        assert_eq!((found.checked, found.unchecked), (0, 2));
    }
}
