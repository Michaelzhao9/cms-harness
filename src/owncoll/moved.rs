//! A system whose collections live in its own database (D1 of the design in the notes): their tables there are what
//! is live, and data.db keeps a copy that every read goes on reading. SQLite only (stage S2); `move_in` refuses any
//! other kind, and so does every step after it, should the environment name another database later.
//!
//! One order for every write: the system's own database commits first, then data.db. data.db's triggers put every
//! live record a statement changed in its outbox (`own_out`); `push`, just before a writer's outermost commit, writes
//! them to the system's tables and commits there. A writer that does not call it leaves them in the outbox,
//! committed: the next `push`, or the next start, writes them late. Late, never lost.
//!
//! The system's tables log every change made to them, whoever made it (`_hc_changes`, one row a record, numbered in
//! the order the changes were committed: one writer at a time on SQLite). What data.db has not copied yet, past
//! `own_seen`, is copied by `exchange`: at start, at every push, and before a move back. A crash between the two
//! commits leaves the system's database ahead, and the next start copies what it has.
//!
//! Function runs at the writer share batches as on any system (`systems::batch`): a batch's records go there in one
//! transaction on a connection of the system's pool (`There`, `push_run`), committed when the batch is: one commit on
//! each side for the batch, both at once when every record number it gave was set aside there (`RESERVE`), else
//! there first. A crash between two commits at once may leave data.db ahead instead: it lists the batch's records
//! (`own_sent`), and the next look there writes them (`resolve`). A run's quick pass, which reads nothing there, is
//! written there once the run is kept, on the system's own thread (kept between its batches) while the runs after it
//! go on (`There::hand_on`); one that fails there has the batch undone and its runs run again alone.
//! ponytail: any other push (a release, the admin, a visitor's submit) opens a connection of its own there; one that
//! writes often would take one from `System::own_conns` too.

use super::{cells, columns, create, definitions_table, field_type, record, Kind};
use crate::db::{params, Connection, OptionalExtension};
use crate::owndb::{Begin, Driver, Want};
use crate::schema::CollectionDef;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub mod ends;
pub mod server;

/// data.db's `site_settings`: the system whose content lives in its own database, while it does.
const HOME: &str = "content_home";
/// The last change of the system's `_hc_changes` data.db has.
const SEEN: &str = "own_seen";
/// After a move back: the last change there was then. What a move back left in the system's database (it stopped
/// between its two commits) is taken away by the next move only when nothing changed there since.
const LEFT: &str = "own_left";
/// The last release data.db committed that wrote to the system's database (`_hc_releases`): its token.
const RELEASE: &str = "own_release";
/// The last batch of function runs data.db committed with its records listed in `own_sent`, not yet known to be in
/// the system's database (`There`): its token, as the batch wrote it there too (`_hc_batch`); and the log's last line
/// there when it began, the `own_seen` to go back to should that commit there turn out lost (`resolve`).
const BATCH: &str = "own_batch";
const BASE: &str = "own_base";
/// The record numbers set aside in the system's database past every one data.db has given (`exchange`), so that a
/// batch whose numbers all lie below that (`There::commit`) may commit here and there at once: should the commit
/// there be lost, another program's next rows there still take numbers past the batch's, which go there again.
pub const RESERVE: i64 = 1_000;
/// The system's next record number as the last pass there left it, `RESERVE` past data.db's (`exchange`): while it is
/// still that, no other program has taken a number there since, and a record made here (`new_id`) takes data.db's next.
const RESERVED: &str = "own_reserved";
/// Why the harness's last catch-up failed (not a wait for the lock), with when: shown on the publish page until a
/// pass copies again, so that the owner sees why writes are told to try again.
const FAILED: &str = "own_failed";

/// How long a catch-up that keeps failing goes unsaid between two sayings (`said_of`): a minute; a test may set it.
static SAY_EVERY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// For a test: `said_of`'s minute as `every`. Debug builds only.
#[doc(hidden)]
pub fn say_every_for_test(every: Duration) {
    if cfg!(debug_assertions) {
        SAY_EVERY_MS.store(u64::try_from(every.as_millis()).unwrap_or(u64::MAX).max(1), std::sync::atomic::Ordering::Relaxed);
    }
}

/// The highest id a row of the system's database is taken in with, and that levels the next ids: 2^52, half of what a
/// script (a function, a page) holds exactly (2^53 − 1). One row there at the top then leaves the other half for the
/// ids after it, which a script still holds; above the top a row is held, and the next ids go on from below it.
pub const TOP_ID: i64 = 1 << 52;

/// How long a write waits for the system's database (another program writing there) before it gives up: below
/// data.db's own wait for another process (5 s), so the writes queued behind this one do not time out because of it.
const WAIT: Duration = Duration::from_secs(2);
/// How long a move, a move back or a start waits for it (the write lock there). Once they hold it their work has no
/// time limit, as a migration of a SQLite file has none: another program's writes there wait for it, or end at their
/// own wait.
const LONG: Duration = Duration::from_secs(60);
/// `LONG`, or in a debug build what `HC_TEST_OWNCOLL_LONG_MS` says: the test of a move held past it.
fn long() -> Duration {
    std::env::var("HC_TEST_OWNCOLL_LONG_MS").ok().filter(|_| cfg!(debug_assertions)).and_then(|ms| ms.parse().ok()).map_or(LONG, Duration::from_millis)
}
/// The most changes another program made in the system's database (lines of its log past `own_seen`) that a write
/// here copies in itself (`exchange`): about 77 µs each, so under half a second. With more it is refused at once in
/// words of its own (`CATCHING_UP`), and the catch-up in the background (`System::catch_up_soon`, asked by the next
/// look: a read, or the server's tick) copies them all, with no time limit, holding the harness's writer meanwhile.
pub const CARRY: usize = 5_000;
/// What a write refused for that says (a visitor is answered 503).
pub const CATCHING_UP: &str = "网站正在追上别的程序在系统自己数据库里做的改动，这次没有写进去：请稍后再试";
/// What a release refused for that (in place of its words), or for a conflict (after them), says when its own
/// migrations changed rows of a collection's table (`push_into`): the way out, and nothing a schedule would take for
/// "later" (`CATCHING_UP`'s words).
pub const MIGRATED: &str = "这次发布的迁移改了集合的表里的行，同一次发布又有记录要发布：先单独发布迁移，网站追上那些行以后，再发布记录";
/// How long a catch-up in the background waits for it (`settle_soon`), holding the harness's writer meanwhile.
// ponytail: while another program holds that lock, a try every `FRESH` holds the writer up to this long; look
// whether the lock is free first (on the kept connection) if that shows in the writes.
const SHORT: Duration = Duration::from_millis(20);

/// data.db's half, made at the move and taken away at the move back: the outbox, and the records the system's
/// database has that data.db could not take (an id another collection's record has here). Plain SQL, so a previous
/// program that runs on data.db after a fallback fills the outbox too.
const OUTBOX: &str = "
CREATE TABLE IF NOT EXISTS own_out(id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS own_sent(id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS own_held(tbl TEXT NOT NULL, id INTEGER NOT NULL, why TEXT NOT NULL DEFAULT '', draft INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(tbl, id));
CREATE TRIGGER IF NOT EXISTS own_out_new AFTER INSERT ON records WHEN new.published IS NOT NULL BEGIN
  INSERT INTO own_out(id) SELECT new.id WHERE NOT EXISTS (SELECT 1 FROM own_out WHERE id = new.id);
END;
CREATE TRIGGER IF NOT EXISTS own_out_change AFTER UPDATE ON records
  WHEN (new.published IS NOT NULL OR old.published IS NOT NULL) AND (new.published IS NOT old.published OR new.slug IS NOT old.slug
    OR new.owner IS NOT old.owner OR new.submitted_at IS NOT old.submitted_at OR new.version IS NOT old.version
    OR new.updated_at IS NOT old.updated_at OR new.collection IS NOT old.collection OR new.id IS NOT old.id) BEGIN
  INSERT INTO own_out(id) SELECT new.id WHERE NOT EXISTS (SELECT 1 FROM own_out WHERE id = new.id);
  INSERT INTO own_out(id) SELECT old.id WHERE old.id <> new.id AND NOT EXISTS (SELECT 1 FROM own_out WHERE id = old.id);
END;
CREATE TRIGGER IF NOT EXISTS own_out_gone AFTER DELETE ON records WHEN old.published IS NOT NULL BEGIN
  INSERT INTO own_out(id) SELECT old.id WHERE NOT EXISTS (SELECT 1 FROM own_out WHERE id = old.id);
END;";

const OUTBOX_GONE: &str = "DROP TRIGGER IF EXISTS own_out_new; DROP TRIGGER IF EXISTS own_out_change; DROP TRIGGER IF EXISTS own_out_gone;
DROP TABLE IF EXISTS own_out; DROP TABLE IF EXISTS own_held; DROP TABLE IF EXISTS own_sent;";

/// The system's log of changes to its collection tables. No conflict clause in the triggers that write it: a
/// statement's own (`INSERT OR IGNORE`) would replace it, and the change would not be logged.
const CHANGES: &str = "CREATE TABLE _hc_changes( -- CMS Harness: which records of the collection tables changed. To stop the harness for good: \
DROP TABLE _hc_changes, _hc_releases, _hc_batch, and each trigger whose name begins _hc_ (DROP TRIGGER ...).
  n INTEGER PRIMARY KEY AUTOINCREMENT, tbl TEXT NOT NULL, id INTEGER NOT NULL);
CREATE UNIQUE INDEX _hc_changes_row ON _hc_changes(tbl, id);
CREATE INDEX _hc_changes_id ON _hc_changes(id);
CREATE TABLE _hc_releases( -- CMS Harness: each environment's last release that wrote here, published again at its start if it did not finish.
  harness TEXT PRIMARY KEY, token TEXT NOT NULL, actor TEXT NOT NULL, note TEXT NOT NULL, targets TEXT NOT NULL, fingerprint TEXT NOT NULL);";

/// The token of the last batch of runs the harness committed here (`There`), which data.db holds too: made by the
/// move, or by the first batch on a system moved before it was.
const BATCH_TABLE: &str = "CREATE TABLE IF NOT EXISTS _hc_batch( -- CMS Harness: the last batch of function runs written here, which the harness checks it has too.
  k INTEGER PRIMARY KEY CHECK (k = 1), token INTEGER NOT NULL);";

/// The collections' definitions in the system's database are the harness's, made by the move: no one writes them,
/// whatever program it is. Gone with the table at the move back.
const DEFS_FIXED: &str = "
CREATE TRIGGER _hc_collections_in BEFORE INSERT ON _collections BEGIN SELECT RAISE(ABORT, '_collections 是 harness 搬内容时记下的集合定义，不能改'); END;
CREATE TRIGGER _hc_collections_up BEFORE UPDATE ON _collections BEGIN SELECT RAISE(ABORT, '_collections 是 harness 搬内容时记下的集合定义，不能改'); END;
CREATE TRIGGER _hc_collections_out BEFORE DELETE ON _collections BEGIN SELECT RAISE(ABORT, '_collections 是 harness 搬内容时记下的集合定义，不能改'); END;";

/// The tables that hold a system's collections while its content lives in its database (`_collections` names them),
/// of the tables `tables` it has (`Driver::tables`). None when data.db says the content is not there (`moved`, from
/// `is_moved`), whatever the database has: a table of the system's own that happens to be called `_collections`, or
/// what a move that stopped half-way left behind, is the system's like any other.
pub fn collection_tables(app: &mut dyn Driver, tables: &[String], moved: bool) -> Result<Vec<String>, String> {
    if !moved || !tables.iter().any(|t| t == "_collections") {
        return Ok(vec![]);
    }
    names(app)
}

/// The collections `_collections` names, every one (`every`).
fn names(app: &mut dyn Driver) -> Result<Vec<String>, String> {
    if app.kind() != "SQLite" {
        return Ok(server::defs_there(app)?.into_keys().collect());
    }
    let rows = every(app, "SELECT rowid AS k, name FROM _collections WHERE rowid >= ? ORDER BY rowid", "k", i64::MIN)?;
    Ok(rows.iter().filter_map(|r| r["name"].as_str().map(String::from)).collect())
}

/// Why a write was not kept: a conflict with the system's database (`changed`), or it could not take it. `settle`:
/// what it changed meanwhile is to be copied in, so that a try again is not refused for the same change (not for a
/// record whose row there is held, which a try again finds held still). `unknown`: its commit there got no answer,
/// and asking after it found nothing out: it may be kept there, and is not to be done again (`ended`).
#[derive(Debug)]
pub struct NotPushed {
    pub changed: bool,
    pub settle: bool,
    pub unknown: bool,
    pub said: String,
}

impl From<String> for NotPushed {
    fn from(said: String) -> NotPushed {
        failed(said)
    }
}

impl From<NotPushed> for String {
    fn from(n: NotPushed) -> String {
        n.said
    }
}

fn failed(said: impl Into<String>) -> NotPushed {
    NotPushed { changed: false, settle: false, unknown: false, said: said.into() }
}

fn db(e: crate::db::Error) -> String {
    e.to_string()
}

fn said(e: crate::owndb::Fail) -> String {
    e.said
}

/// For a test: the next commit there (`push`, `There::commit` in turn) keeps what it commits and is said to have
/// got no answer; `ask`: whether asking after it then finds out. Debug builds only; once.
static LOSE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[doc(hidden)]
pub fn lose_next_answer_for_test(ask: bool) {
    if cfg!(debug_assertions) {
        LOSE.store(if ask { 1 } else { 2 }, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The ticket of the transaction of `app` there, which has written all it is to write (on Postgres the ticket names
/// it by the id its writes gave it): what its commit is asked after by should it get no answer (`ended`). Its name
/// is begun with the environment's, whose look sweeps it (`appdata::settle`). None on SQLite: its commit answers.
fn ticket(data: &Connection, home: &std::path::Path, app: &mut dyn Driver) -> Option<String> {
    if app.kind() == "SQLite" {
        return None;
    }
    let home = data.system().map_or_else(|| home.to_path_buf(), |(home, _)| home);
    app.ticket(&crate::appdata::commit_name(&crate::appdata::name_of(&home)), None)
}

/// How a commit there ended (`done`). One whose answer was lost (`Ends::Unknown`) is found out by its `ticket`,
/// asked after on a new connection (`ask`): kept, it is as if answered; undone, refused with why. Not found out, it
/// is refused in words that say it may be kept there and is not to be done again: what it kept there the catch-up
/// copies in (`settle`), as another program's.
fn ended(done: Result<(), crate::owndb::Fail>, ticket: Option<&str>, ask: impl FnOnce(&str) -> Option<bool>) -> Result<(), NotPushed> {
    let lose = match cfg!(debug_assertions) && done.is_ok() {
        true => LOSE.swap(0, std::sync::atomic::Ordering::Relaxed),
        false => 0,
    };
    let e = match done {
        Ok(()) if lose == 0 => return Ok(()),
        Ok(()) => crate::owndb::Fail { said: "（测试）提交发出去以后没有等到回答".into(), ends: crate::owndb::Ends::Unknown },
        Err(e) => e,
    };
    if e.ends != crate::owndb::Ends::Unknown {
        return Err(failed(e.said));
    }
    match ticket.filter(|_| lose != 2).and_then(ask) {
        Some(true) => Ok(()),
        Some(false) => Err(failed(e.said)),
        None => Err(NotPushed {
            changed: false,
            settle: true,
            unknown: true,
            said: format!("这次的改动提交给了系统自己的数据库，{}，也问不出那边存没存下：存下了的话，harness 跟上那边以后这里就有，不用再做一次。", e.said.trim_end_matches('。')),
        }),
    }
}

/// The commit of `app`'s transaction there, system `name`'s at `home`, which has written all it is to write: one
/// whose answer was lost is asked after by its ticket on a new connection (`ended`). A release's (`push`), and one
/// with migrations (`appdata::Staged::keep`).
pub fn commit_asked(data: &Connection, home: &std::path::Path, name: &str, app: &mut dyn Driver) -> Result<(), NotPushed> {
    let ticket = ticket(data, home, app);
    ended(app.commit(), ticket.as_deref(), |t| {
        let until = Instant::now() + crate::owndb::SETTLE;
        let mut c = crate::appdata::connect_until(home, name, Some(until)).ok()?;
        crate::appdata::asked_on(&mut *c, t, until)
    })
}

/// The log triggers of `def`'s table, and the one that raises `_version` when another program changes what the record
/// holds and leaves `_version` as it was (as data.db's version moves when the live copy does: not for a slug or an
/// owner alone). An insert levels every collection table's next id with the highest one there, so a row another
/// program adds takes an id no collection has. A row added without `_updated_at` gets the time it was added, as
/// data.db gives a record (and as it then has it: the two read back equal).
fn log_triggers(def: &CollectionDef) -> String {
    let q = |n: &str| Kind::Sqlite.quote(n);
    let t = q(&def.name);
    let lit = format!("'{}'", def.name.replace('\'', "''"));
    let named = |what: &str| q(&format!("_hc_{what}_{}", def.name));
    let content: Vec<String> = def.fields.iter().map(|f| f.name.as_str()).chain([crate::langs::KEY, crate::canvas::PAGE]).map(|c| format!("new.{c} IS NOT old.{c}", c = q(c))).collect();
    format!(
        "CREATE TRIGGER {ins} AFTER INSERT ON {t} BEGIN
  UPDATE {t} SET _updated_at = datetime('now') WHERE id = new.id AND new._updated_at IS NULL;
  DELETE FROM _hc_changes WHERE tbl = {lit} AND id = new.id;
  INSERT INTO _hc_changes(tbl, id) VALUES ({lit}, new.id);
  UPDATE sqlite_sequence SET seq = new.id WHERE seq < new.id AND new.id <= {TOP_ID} AND name IN (SELECT name FROM _collections);
END;
CREATE TRIGGER {upd} AFTER UPDATE ON {t} BEGIN
  DELETE FROM _hc_changes WHERE tbl = {lit} AND id IN (old.id, new.id);
  INSERT INTO _hc_changes(tbl, id) VALUES ({lit}, new.id);
  INSERT INTO _hc_changes(tbl, id) SELECT {lit}, old.id WHERE old.id <> new.id;
END;
CREATE TRIGGER {ver} AFTER UPDATE ON {t} WHEN new._version IS old._version AND ({content}) BEGIN
  UPDATE {t} SET _version = old._version + 1 WHERE id = new.id;
END;
CREATE TRIGGER {del} AFTER DELETE ON {t} BEGIN
  DELETE FROM _hc_changes WHERE tbl = {lit} AND id = old.id;
  INSERT INTO _hc_changes(tbl, id) VALUES ({lit}, old.id);
END;",
        ins = named("in"),
        upd = named("up"),
        ver = named("v"),
        del = named("out"),
        content = content.join(" OR "),
    ) + &displaced(def)
}

/// For a table with unique fields: a row that `REPLACE` takes away to make room for another's value (`INSERT OR
/// REPLACE`, `REPLACE INTO`, `UPDATE OR REPLACE`) is logged as changed, so the catch-up finds it gone. SQLite fires
/// no delete trigger for it (`recursive_triggers` is off). Logged before the write, which a conflict that is not
/// replaced undoes with the statement; one ignored (`OR IGNORE`) leaves a row logged that did not change, which the
/// catch-up finds as it was.
fn displaced(def: &CollectionDef) -> String {
    let q = |n: &str| Kind::Sqlite.quote(n);
    let unique: Vec<&str> = def.fields.iter().filter(|f| f.unique).map(|f| f.name.as_str()).collect();
    if unique.is_empty() {
        return String::new();
    }
    let (t, lit) = (q(&def.name), format!("'{}'", def.name.replace('\'', "''")));
    let matching = format!("SELECT id FROM {t} WHERE id IS NOT new.id AND ({})", unique.iter().map(|c| format!("{c} = new.{c}", c = q(c))).collect::<Vec<_>>().join(" OR "));
    let body = format!("BEGIN\n  DELETE FROM _hc_changes WHERE tbl = {lit} AND id IN ({matching});\n  INSERT INTO _hc_changes(tbl, id) SELECT {lit}, id FROM ({matching});\nEND;");
    format!(
        "\nCREATE TRIGGER {} BEFORE INSERT ON {t} {body}\nCREATE TRIGGER {} BEFORE UPDATE OF {} ON {t} {body}",
        q(&format!("_hc_roomin_{}", def.name)),
        q(&format!("_hc_roomup_{}", def.name)),
        unique.iter().map(|c| q(c)).collect::<Vec<_>>().join(", "),
    )
}

fn setting(data: &Connection, key: &str) -> Result<Option<String>, String> {
    data.query_row("SELECT value FROM site_settings WHERE key = ?1", [key], |r| r.get(0)).optional().map_err(db)
}

fn set(data: &Connection, key: &str, value: &str) -> Result<(), String> {
    exec(data, "INSERT INTO site_settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value]).map(drop).map_err(db)
}

fn unset(data: &Connection, key: &str) -> Result<(), String> {
    exec(data, "DELETE FROM site_settings WHERE key = ?1", [key]).map(drop).map_err(db)
}

/// A statement that writes data.db, prepared once a connection (`Connection::execute` prepares it every time): for
/// the ones every pass there runs.
fn exec<P: crate::db::Params>(data: &Connection, sql: &str, params: P) -> crate::db::Result<usize> {
    data.prepare(sql)?.execute(params)
}

/// Whether system `name`'s content lives in its own database, as its data.db says.
pub fn is_moved(data: &Connection) -> Result<bool, String> {
    Ok(setting(data, HOME)?.is_some())
}

/// Where the system data.db `data` belongs to keeps its content, when that is its own database: its data folder,
/// name and kind. A data.db that says so and is not where that system's data.db is (a copy elsewhere), or a system
/// whose own database is of a kind content does not move to, is an error: its writes would go to the wrong database.
fn place(data: &Connection) -> Result<Option<(PathBuf, String, Kind)>, String> {
    let Some(name) = setting(data, HOME)? else { return Ok(None) };
    let path = PathBuf::from(data.path().unwrap_or_default());
    let home = path.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).map(PathBuf::from).unwrap_or_default();
    if !path.ends_with(std::path::Path::new("systems").join(&name).join("data.db")) {
        return Err(format!("这份数据（{}）记着系统“{name}”的内容在它自己的数据库里，可它不在这个系统的位置上：没有写。", path.display()));
    }
    let kind = kind_named(&name)?;
    Ok(Some((home, name, kind)))
}

/// `place`, for what is done on a SQLite file alone (an end's move, `ends`): a system whose own database is on a
/// server is an error.
fn located(data: &Connection) -> Result<Option<(PathBuf, String)>, String> {
    match place(data)? {
        None => Ok(None),
        Some((home, name, Kind::Sqlite)) => Ok(Some((home, name))),
        Some((_, name, _)) => Err(back_first(&name)),
    }
}

/// The kind of system `name`'s own database, as its address says it, when content moves there.
fn kind_named(name: &str) -> Result<Kind, String> {
    match crate::appdata::kind(name) {
        "SQLite" => Ok(Kind::Sqlite),
        "Postgres" => Ok(Kind::Postgres),
        "MySQL" => Ok(Kind::Mysql),
        kind => Err(format!("系统“{name}”自己的数据库现在是 {kind}：内容搬进它自己的数据库，目前只做 SQLite、Postgres 和 MySQL。")),
    }
}

/// How a write's transaction begins in a system's own database of `kind`: SQLite's with its one write lock taken
/// now; a server's at REPEATABLE READ (`Begin::Write` is MySQL's SERIALIZABLE, whose reads would lock every line of
/// the log they read), each row it writes locked as it comes to it (`server::exchange`).
fn writes(kind: Kind) -> Begin {
    match kind {
        Kind::Sqlite => Begin::Write,
        _ => Begin::Trial,
    }
}

/// `words` for the driver's when the write lock there did not come in time (`e`).
fn busy(e: String, words: String) -> String {
    match e.contains("占着写") {
        true => words,
        false => e,
    }
}

/// An 端 moved into or out of the system of data.db `data` (`systems::moving`): refused while its content is in its
/// own database on a server, which a move of an 端 does not carry; it goes once the content is moved back.
pub fn ends_move(data: &Connection) -> Result<(), String> {
    match place(data)? {
        Some((_, name, kind)) if kind != Kind::Sqlite => Err(back_first(&name)),
        _ => Ok(()),
    }
}

fn back_first(name: &str) -> String {
    format!("系统“{name}”的内容在服务器上它自己的 {} 数据库里，挪端还带不了那里的内容，没有挪：先运行 cms-harness move-content {name} --back 把内容搬回 harness，再挪。", crate::appdata::kind(name))
}

fn open(home: &std::path::Path, name: &str, wait: Duration) -> Result<Box<dyn Driver>, String> {
    let mut app = crate::appdata::connect_until(home, name, Some(Instant::now() + wait))?;
    app.stop_at(Some(Instant::now() + wait));
    Ok(app)
}

/// Just before a writer's outermost commit to data.db `data`: the records its transaction changed, and any the
/// outbox held from before, are written to the system's own database, which commits first. Refused (nothing
/// written there, and data.db's transaction is to be undone) when the system's database changed one of the same
/// records since data.db last looked. Nothing for a system whose content is in data.db.
/// `release`: what a release that writes here needs to be published again (`replay`). `sql`: the write wrote there
/// itself before, committed apart (a function's run by `sql`), so its own lines in the log are not told from another
/// program's: it copies them in whatever their number (`CARRY` is not asked), until the run's own deadline given here
/// (`WAIT` at least).
pub fn push(data: &Connection, release: Option<&Release>, sql: Option<Instant>) -> Result<(), NotPushed> {
    let Some((home, name, kind)) = place(data).map_err(failed)? else { return Ok(()) };
    let defs = release.is_some_and(|r| !r.defs.is_empty());
    if !defs && !data.query_row("SELECT EXISTS (SELECT 1 FROM own_out)", [], |r| r.get::<_, bool>(0)).map_err(|e| failed(db(e)))? {
        return Ok(());
    }
    // The content API's words for a busy file (503, CONTENT-API.md section 9): the driver's speak of a function run.
    let busy = |e: String| failed(busy(e, format!("{}。", crate::db::BUSY)));
    let mut app = open(&home, &name, WAIT).map_err(busy)?;
    // The wait for the lock there has its limit (`WAIT`), the writes after it none: a big release takes what it
    // takes, the writer here held meanwhile. On SQLite the transaction's first statement takes the file's write lock;
    // on a server each wait for another's lock has `WAIT` (the server's own lock timeout), and the server's first
    // answers (the setting, the transaction's start) `WAIT` too: one that does not answer holds the writer no longer.
    if kind != Kind::Sqlite {
        server::lock_wait(&mut *app, kind, WAIT).map_err(busy)?;
    }
    // MySQL keeps each table change as it is made: a release's, before its transaction (`server::prepare`).
    if defs && kind == Kind::Mysql {
        app.stop_at(None);
        server::prepare(&mut *app, release)?;
        app.stop_at(Some(Instant::now() + WAIT));
    }
    app.begin(writes(kind)).map_err(|e| busy(said(e)))?;
    // A run that wrote there by `sql` keeps its own time.
    app.stop_at(sql.map(|until| until.max(Instant::now() + WAIT)));
    let done = follow(data, &mut *app, release).and_then(|()| exchange(data, &mut *app, Both::Refuse, sql.is_some(), None).map(drop)).and_then(|()| note_release(data, &mut *app, release));
    if let Err(e) = done {
        app.rollback();
        return Err(e);
    }
    commit_asked(data, &home, &name, &mut *app)?;
    // The test of a crash between the two commits: the system's database has it, data.db does not.
    if cfg!(debug_assertions) && std::env::var("HC_TEST_OWNCOLL_CRASH").is_ok_and(|v| v == "between") {
        std::process::abort();
    }
    Ok(())
}

/// In a function run, the rows its `sql` changed in a collection's table (`app`: the run's transaction in the
/// system's own database, with the write lock) taken into data.db's transaction `data`, with whatever else waits
/// there, until `until` (`WAIT` at least): before the run's next `db` call, which then reads those rows and numbers
/// new records past them, and before that transaction commits (`appdata::Own::finish`). Refused as `push` is: then
/// nothing of the run is to be kept. Nothing for a system whose content is in data.db.
pub fn take_in(data: &Connection, app: &mut dyn Driver, until: Instant) -> Result<(), NotPushed> {
    if place(data).map_err(failed)?.is_none() {
        return Ok(());
    }
    let until = until.max(Instant::now() + WAIT);
    app.stop_at(Some(until));
    let _ = data.stop_at(Some(until));
    let took = exchange(data, app, Both::Refuse, true, None).map(drop);
    app.stop_at(None);
    let _ = data.stop_at(None);
    took
}

/// Records data.db's transaction `data` changed that are still to go to the system's own database.
pub fn outbox(data: &Connection) -> Result<bool, String> {
    data.query_row("SELECT EXISTS (SELECT 1 FROM own_out)", [], |r| r.get(0)).map_err(db)
}

/// The transaction in the system's own database of a batch of function runs at the writer (`systems::batch`), on
/// a connection of the system's pool (`System::own_conns`): each run's records go in it in a savepoint of their own
/// (`push_run`), and the batch commits there and in data.db (`commit`): at once when every record number it used is
/// one the system's database had already set aside (`RESERVE`), else there first. One commit on each side for the
/// whole batch.
pub struct There {
    /// The connection there, on this thread; or lent to the system's thread that writes what the kept runs' quick
    /// passes handed on (`away`), and back with it there once a pass or the commit needs it (`join`).
    app: Option<Box<dyn Driver>>,
    away: Option<Away>,
    /// Where the system keeps that thread between its batches (`System::away_thread`).
    thread: std::sync::Arc<Threads>,
    /// The run under way's quick pass (`quick`): its records, handed on once the run is kept here (`Pushed::keep`),
    /// dropped if it is not; nothing of it is there before.
    pending: Option<Pass>,
    /// The run under way has a savepoint there (`push_run`'s whole look there): let go or undone with the run.
    savepoint: bool,
    /// Why the batch is to be run again, a run at a time (`Kept::Again`): a write there that a quick pass handed on
    /// failed, or found a line in the log there that the batch did not write; runs after it took no look there.
    again: Option<String>,
    /// The system's database has shown a log line one of its passes did not write (a trigger there that changes
    /// another row): its quick passes are written at once from then on, never handed on, so that the run after one
    /// knows (`System::foreign_lines`).
    // ponytail: set for the process's life; reset it when such a system's batches should overlap again.
    foreign: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pool: std::sync::Arc<crate::owndb::Pool>,
    /// Why the batch can keep nothing there any more: a run's savepoint there could not be undone, or the
    /// transaction there ended under it. Its commit is refused, and data.db's undone with it.
    broken: Option<String>,
    /// Its token, written on both sides (`resolve`); the log's last line there when it began; the lowest next record
    /// number the system's tables had then, committed.
    token: i64,
    base: i64,
    reserved: i64,
    /// What its passes there need not read there again.
    known: Known,
    /// The records its kept runs wrote there; the run under way's, until it is kept.
    sent: Vec<i64>,
    run: Vec<i64>,
}

/// What a batch's transaction there knows (`There`), so that its runs' passes (`exchange`) need not read it there:
/// under the batch's write lock there, nothing but its own passes writes there.
#[derive(Default)]
struct Known {
    /// The system's database's batch token (`_hc_batch`) when the batch began: no other writes it meanwhile.
    token: i64,
    /// The lowest next record number of the collection tables there, as the batch has left it so far; 0 when it is
    /// not known (a run undone there may have undone the batch's setting of it).
    next: i64,
    /// The log's last line there when the batch began (`There::base`).
    base: i64,
    /// The collections' definitions there, once a pass of the batch read them, and the statement that writes a
    /// record of each (`upsert`), once made.
    defs: Option<BTreeMap<String, CollectionDef>>,
    upserts: HashMap<String, String>,
    /// A pass of the batch has looked (`ready`).
    looked: bool,
    /// The log there has no line past `own_seen` (`last`) that the batch's passes have not accounted for, and data.db
    /// holds no row back (`own_held`): the next pass can be quick (`quick`). A run undone there ends it.
    clean: bool,
    last: i64,
    /// The log's last line the kept runs' quick passes made there (`There::join`): every line from `own_seen` to it
    /// is the batch's own. data.db's `own_seen` is set to it at the batch's commit, outside any run's savepoint, so
    /// that a run undone here cannot take it back while those lines stay there; a whole pass starts past it.
    floor: i64,
    /// data.db's highest record id when the batch looked: a record past it has no row there but what the batch wrote.
    fresh: i64,
    /// Quick passes, for whoever counts them (`System::quick_passes`).
    quick: usize,
}

impl Known {
    /// Whether the next pass can be quick (`clean`). The batch's first finds out from what the batch read at its
    /// start: `own_seen` at the log's last line then (`base`), after `resolve`, means nothing there to look at.
    fn ready(&mut self, data: &Connection, app: &mut dyn Driver) -> Result<bool, String> {
        if !self.looked {
            self.looked = true;
            resolve(data, app, Some(self.token))?;
            if seen(data)? == self.base && !holds(data)? {
                (self.defs, self.upserts) = (Some(moved_defs(app)?), HashMap::new());
                (self.clean, self.last, self.fresh) = (true, self.base, top(data)?);
                unset(data, FAILED)?;
            }
        }
        Ok(self.clean && self.defs.is_some())
    }
}

/// How a batch was kept (`There::commit`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kept {
    /// There, then here.
    InTurn,
    /// Both at once.
    AtOnce,
    /// Here, its commit there lost and not yet made good: the next look there does (`resolve`).
    Behind,
}

/// Why a batch was not kept (`There::commit`), nothing of it on either side.
#[derive(Debug)]
pub enum Unkept {
    /// It failed: its runs are told so.
    Lost(String),
    /// A write there that a quick pass handed on failed, or the log there had a line the batch did not write
    /// (`There::again`): its runs are run again, a run at a time, each with its own look there.
    Again(String),
    /// Kept there, or perhaps (its commit got no answer that asking after it found out), and not here: its runs whose
    /// records went there are told it is not known whether they were kept and not to do them again, the others that
    /// they were not kept (`calls`); what of it is there, the next catch-up copies in.
    Unknown(String),
}

impl There {
    /// Commits the batch there and in data.db (`data`, the writer, its transaction open), or undoes it on both
    /// sides, with why; how it was kept. `opened`: when the batch began (`timing`).
    ///
    /// The two commits go at once when every record number the batch gave was set aside there before it began
    /// (`reserved`), else in turn, there first. At once, data.db lists the batch's records (`own_sent`) and both
    /// sides take its token: a commit there that fails while data.db's holds is made good at once (`redo`) or, that
    /// failing, at the next look there (`resolve`), as one lost to a stop is. One that holds while data.db's fails,
    /// as in turn, is caught up (`settle`, the start).
    pub fn commit(mut self, data: &Connection, opened: Instant) -> Result<Kept, Unkept> {
        let joining = Instant::now();
        self.join();
        timing::spent(timing::WAITED, joining, Instant::now());
        // A run's deadline, or a pass's there, is not the commit's.
        if let Some(app) = self.app.as_mut() {
            app.stop_at(None);
        }
        if let Some(why) = self.again.take() {
            self.undo();
            undo_here(data);
            return Err(Unkept::Again(why));
        }
        if let Some(why) = self.broken.take() {
            self.undo();
            undo_here(data);
            return Err(Unkept::Lost(why));
        }
        if let Err(e) = seen(data).and_then(|seen| match self.known.floor > seen {
            true => set(data, SEEN, &self.known.floor.to_string()),
            false => Ok(()),
        }) {
            self.undo();
            undo_here(data);
            return Err(Unkept::Lost(e));
        }
        let marking = Instant::now();
        timing::spent(timing::OPEN, opened, marking);
        let together = !self.sent.is_empty() && top(data).is_ok_and(|t| t <= self.reserved);
        if together {
            if let Err(e) = self.mark(data) {
                self.undo();
                undo_here(data);
                return Err(Unkept::Lost(e));
            }
        }
        let committing = Instant::now();
        timing::spent(timing::MARK, marking, committing);
        let There { app, pool, reserved, .. } = self;
        // Back from its thread by now (`join`), or the batch is run again (`again`, above).
        let Some(mut app) = app else {
            undo_here(data);
            return Err(Unkept::Again("系统自己数据库的连接没有回来".into()));
        };
        // The tests of a stop between two commits (a debug build): there kept and data.db not ("between", in turn or
        // at once; "there-only", at once), or the other way ("here-only", at once); and of a commit there failing at
        // once ("there-fails"), its redo too ("redo-fails").
        let crash = std::env::var("HC_TEST_OWNCOLL_CRASH").ok().filter(|_| cfg!(debug_assertions)).unwrap_or_default();
        let done = match together {
            false => {
                let ticket = ticket(data, &PathBuf::new(), &mut *app);
                let there = ended(app.commit(), ticket.as_deref(), |t| crate::appdata::asked(&pool, t));
                server::lock_wait_out(&mut *app);
                pool.give(app);
                match there {
                    Err(e) => {
                        undo_here(data);
                        Err(match e.unknown {
                            true => Unkept::Unknown(e.said),
                            false => Unkept::Lost(e.said),
                        })
                    }
                    Ok(()) => {
                        if crash == "between" {
                            std::process::abort();
                        }
                        here(data).map(|()| Kept::InTurn).map_err(Unkept::Unknown)
                    }
                }
            }
            true => {
                // "between" at the first batch at once; the other two at the second, the first kept on both sides.
                static AT_ONCE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                let nth = match crash.is_empty() {
                    true => 0,
                    false => AT_ONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                };
                match (crash.as_str(), nth) {
                    ("between", _) | ("there-only", 1) => {
                        let _ = app.commit();
                        std::process::abort();
                    }
                    ("here-only", 1) => {
                        let _ = here(data);
                        std::process::abort();
                    }
                    _ => {}
                }
                let fails = crash == "there-fails" || crash == "redo-fails";
                let (there, here) = std::thread::scope(|s| {
                    let there = s.spawn(|| {
                        let at = Instant::now();
                        let done = match fails {
                            true => {
                                app.rollback();
                                Err("（测试）系统自己的数据库没有提交".to_string())
                            }
                            false => app.commit().map_err(said),
                        };
                        timing::spent(timing::THERE, at, Instant::now());
                        done
                    });
                    let at = Instant::now();
                    let done = here(data);
                    timing::spent(timing::HERE, at, Instant::now());
                    (there.join().unwrap_or_else(|_| Err("系统自己的数据库提交时出错了".into())), done)
                });
                server::lock_wait_out(&mut *app);
                pool.give(app);
                match (there, here) {
                    (Ok(()), here) => here.map(|()| Kept::AtOnce).map_err(Unkept::Unknown),
                    // Kept here, not there: written there again now, as a look there would; failing that, by the
                    // next look (the batch's records still listed), which is to come soon.
                    (Err(e), Ok(())) => {
                        let at = Instant::now();
                        let redone = match crash.as_str() {
                            "redo-fails" => Err("（测试）没有再写过去".to_string()),
                            _ => redo(data, &pool),
                        };
                        timing::spent(timing::REDO, at, Instant::now());
                        Ok(match redone {
                            Ok(()) => Kept::AtOnce,
                            Err(r) => {
                                eprintln!("{} 这一批运行的改动这里存下了，系统自己的数据库没有存下（{}），再写过去也没有成功（{r}）：下次看那边时再写过去。", crate::appdata::utc_now(), e.trim_end_matches('。'));
                                // What the batch set aside there was undone there: no more is set aside than the
                                // numbers committed there when it began, past which its records here all are. SQLite
                                // alone comes here: on a server `reserved` is 0, and data.db's top (which never goes
                                // down) is past 0 once any record was, so a batch there commits in turn.
                                if let Err(e) = set(data, RESERVED, &reserved.to_string()) {
                                    eprintln!("{} 这一批运行留下的编号记录没能改回（{e}）。", crate::appdata::utc_now());
                                }
                                Kept::Behind
                            }
                        })
                    }
                    (Err(e), Err(_)) => Err(Unkept::Lost(e)),
                }
            }
        };
        timing::spent(timing::COMMIT, committing, Instant::now());
        timing::batch(together);
        done
    }

    /// The batch's records listed here and its token on both sides (`resolve`), in their transactions.
    fn mark(&mut self, data: &Connection) -> Result<(), String> {
        data.execute_batch("CREATE TABLE IF NOT EXISTS own_sent(id INTEGER PRIMARY KEY);").map_err(db)?;
        for id in &self.sent {
            exec(data, "INSERT OR IGNORE INTO own_sent(id) VALUES (?1)", [id]).map_err(db)?;
        }
        set(data, BATCH, &self.token.to_string())?;
        set(data, BASE, &self.base.to_string())?;
        let app = self.app.as_mut().ok_or("系统自己数据库的连接没有回来")?;
        app.run("INSERT OR REPLACE INTO _hc_batch(k, token) VALUES (1, ?)", &[json!(self.token)], Want::Run).map(drop).map_err(said)
    }

    /// Undone there (the pool ends what a connection comes back with).
    pub fn undo(mut self) {
        self.take_back();
        if let Some(mut app) = self.app.take() {
            server::lock_wait_out(&mut *app);
            self.pool.give(app);
        }
    }

    /// The run's look there undone: a quick pass's records dropped, never handed on; else its savepoint there
    /// undone, and failing that, the batch can keep nothing there.
    fn undo_run(&mut self) {
        self.run.clear();
        self.known.next = 0;
        // Whatever the run did here is undone with it, the first look's `resolve` too (`Known::ready`): the next
        // run's pass is a whole one, which resolves again (`exchange`).
        self.known.clean = false;
        if self.pending.take().is_some() || !std::mem::take(&mut self.savepoint) {
            return;
        }
        let Some(app) = self.app.as_mut() else { return };
        let undone = app.batch("ROLLBACK TO SAVEPOINT hc_run; RELEASE SAVEPOINT hc_run").map_err(said);
        if self.broken.is_none() && (undone.is_err() || !app.in_transaction()) {
            let why = undone.err().unwrap_or_else(|| "那边的事务中途结束了".into());
            self.broken = Some(format!("系统自己的数据库里没能只撤回一次运行的改动（{}），这一批运行的改动都没有存下：请再试一次。", why.trim_end_matches('。')));
        }
    }

    /// The kept runs' quick passes handed on (`hand_on`) written, the connection back: what the thread found
    /// (`Away`) is what the batch knows, the log's last line they made its `floor`. Nothing when the connection is
    /// here.
    fn join(&mut self) {
        if let Some(away) = self.take_back() {
            self.found(away);
        }
    }

    /// What the kept runs' quick passes found as they were written there (`write_pass`) is what the batch knows.
    fn found(&mut self, away: Found) {
        timing::add(timing::AWAY, away.spent);
        if !away.clean {
            self.foreign.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(why) = away.failed {
            self.again.get_or_insert(why);
            self.known.clean = false;
            return;
        }
        (self.known.last, self.known.floor) = (away.last, away.last);
        self.known.clean &= away.clean;
    }

    /// The connection back from the thread, with what the thread found; `None` when it was not lent. A thread that
    /// gives it back is kept for the system's next batch; one that does not (it stopped) is not.
    fn take_back(&mut self) -> Option<Found> {
        let thread = self.away.take()?;
        let back = thread.jobs.send(Lent::Back).ok().and_then(|()| thread.back.recv().ok());
        let Some((app, away)) = back else { return Some(Found { failed: Some("写系统自己数据库的线程出错了".into()), ..Found::default() }) };
        *self.thread.kept.lock().unwrap_or_else(|e| e.into_inner()) = Some(thread);
        self.app = Some(app);
        Some(away)
    }

    /// A kept run's quick pass (`pending`) handed to the system's thread that writes there, lent the connection when
    /// it does not have it: the runs after it go on here meanwhile. With no run waiting to join the batch
    /// (`joining`), its commit is next, and on a system that has shown another row's line (`foreign`) the next run
    /// is to know of it: the pass is written here, now, as the thread would.
    fn hand_on(&mut self, pass: Pass, joining: bool) {
        if self.away.is_none() && (!joining || self.foreign.load(std::sync::atomic::Ordering::Relaxed)) {
            let There { app, known, .. } = &mut *self;
            let Some(app) = app.as_deref_mut() else { return };
            let defs = known.defs.as_ref();
            let mut found = Found { last: known.last, clean: true, ..Found::default() };
            write_pass(app, &|t| defs.is_some_and(|d| d.contains_key(t)), &mut found, pass);
            self.found(found);
            return;
        }
        if self.away.is_none() {
            let Some(app) = self.app.take() else { return };
            let names: HashSet<String> = self.known.defs.as_ref().map(|d| d.keys().cloned().collect()).unwrap_or_default();
            let mut lent = Some(Lent::Batch(app, names, self.known.last));
            // The system's thread, or a new one when it has none or the one it had has stopped.
            let kept = self.thread.kept.lock().unwrap_or_else(|e| e.into_inner()).take();
            for thread in [kept, None] {
                let Some(job) = lent.take() else { break };
                let thread = match thread.map_or_else(|| self.thread.start(), Ok) {
                    Ok(t) => t,
                    Err(e) => {
                        lent = Some(job);
                        self.again.get_or_insert(e);
                        break;
                    }
                };
                match thread.jobs.send(job) {
                    Ok(()) => {
                        self.thread.lent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        self.away = Some(thread);
                    }
                    Err(std::sync::mpsc::SendError(job)) => lent = Some(job),
                }
            }
            if let Some(Lent::Batch(app, ..)) = lent {
                self.app = Some(app);
                self.again.get_or_insert("写系统自己数据库的线程已经停了".into());
                return;
            }
        }
        if let Some(thread) = &self.away {
            if thread.jobs.send(Lent::Pass(pass)).is_err() {
                self.again.get_or_insert("写系统自己数据库的线程已经停了".into());
            }
        }
    }
}

/// What a quick pass hands on to be written there (`There::hand_on`): the records it wrote, and each one's write.
type Pass = (Vec<i64>, Job);

/// What the thread that writes there gives back (`lent`): the connection, and what it found.
type Back = (Box<dyn Driver>, Found);

/// What the batch sends the thread that writes there (`Away`): the connection, the collections' tables and the log's
/// last line; each kept run's quick pass; then a word to give the connection back.
enum Lent {
    Batch(Box<dyn Driver>, HashSet<String>, i64),
    Pass(Pass),
    Back,
}

/// A system's thread that writes its batches' quick passes there (`There::hand_on`), kept for the system's life
/// (`Threads`), so that a batch neither starts one nor waits for one to end: lent the batch's connection, and giving
/// it back when asked (`There::take_back`). It ends with the system (its `jobs` dropped).
struct Away {
    jobs: std::sync::mpsc::Sender<Lent>,
    back: std::sync::mpsc::Receiver<Back>,
}

/// Where a system keeps its thread that writes there (`Away`) between its batches (`System::away_thread`); and, for
/// whoever measures them, how many it started and how many times a batch lent one its connection (`System::away_threads`).
#[derive(Default)]
pub struct Threads {
    kept: std::sync::Mutex<Option<Away>>,
    pub started: std::sync::atomic::AtomicUsize,
    pub lent: std::sync::atomic::AtomicUsize,
}

impl Threads {
    fn start(&self) -> Result<Away, String> {
        let (jobs, lent) = std::sync::mpsc::channel();
        let (give, back) = std::sync::mpsc::channel();
        match std::thread::Builder::new().name("hc-own-away".into()).spawn(move || lent_to(&lent, &give)) {
            Ok(_) => {
                self.started.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(Away { jobs, back })
            }
            Err(e) => Err(format!("没能开一个线程去写系统自己的数据库（{e}）")),
        }
    }
}

/// The writes there of a quick pass: each record's (`out_of`), then the record numbers set aside (`reserve`).
struct Job {
    outs: Vec<Out>,
    level: Option<i64>,
}

/// What the thread that writes a batch's quick passes there found (`lent_to`): the log's last line they made, whether
/// that is the log's end (no line the batch did not write), why one failed, and the time it spent writing.
#[derive(Default)]
struct Found {
    last: i64,
    clean: bool,
    failed: Option<String>,
    spent: Duration,
}

/// The thread that writes a system's batches' quick passes there (`Away`): for each batch, in the order the runs
/// were kept, on the batch's connection, until the batch takes it back: each pass as a quick pass on this thread
/// would, `own_seen` moved on past its lines (`past_own`). After one that fails, or that found a line the batch did not
/// write (the runs after it took no look there), it writes nothing more, and the batch is run again (`There::again`).
/// A batch gone without taking its connection back ends it, the connection with it (the pool ends what one comes
/// back with; this one does not come back).
fn lent_to(lent: &std::sync::mpsc::Receiver<Lent>, give: &std::sync::mpsc::Sender<Back>) {
    while let Ok(Lent::Batch(mut app, names, last)) = lent.recv() {
        let mut found = Found { last, clean: true, ..Found::default() };
        loop {
            match lent.recv() {
                Ok(Lent::Pass(pass)) => write_pass(&mut *app, &|t| names.contains(t), &mut found, pass),
                Ok(Lent::Back) => break,
                _ => return,
            }
        }
        if give.send((app, found)).is_err() {
            return;
        }
    }
}

/// A kept run's quick pass written there (`lent_to`, or `There::hand_on` at once): its records (`write_away`; a quick
/// pass holds no row back), the numbers set aside, and the log's last line past its own (`past_own`). Nothing after
/// one that failed, or that found a line the batch did not write: the runs after it took no look there.
fn write_pass(app: &mut dyn Driver, names: &dyn Fn(&str) -> bool, found: &mut Found, (ids, job): Pass) {
    if found.failed.is_some() {
        return;
    }
    if !found.clean {
        found.failed = Some("系统自己数据库的日志里有一行不是这一批写的（那边的触发器改了别的行），这之后的运行没有先看过那边".into());
        return;
    }
    let at = Instant::now();
    // Under the batch's lock there: no limit (`push_run`).
    app.stop_at(None);
    let wrote = job
        .outs
        .iter()
        .try_for_each(|o| write_away(&mut *app, o, names, &mut |_, _| Ok(false)).map_err(String::from))
        .and_then(|()| job.level.map_or(Ok(()), |next| level(&mut *app, next)))
        .and_then(|()| past_own(&mut *app, found.last, &ids));
    match wrote {
        Ok((last, all)) => (found.last, found.clean) = (last, all),
        Err(e) => found.failed = Some(e),
    }
    found.spent += at.elapsed();
}

/// data.db's transaction committed; failing that, undone.
fn here(data: &Connection) -> Result<(), String> {
    data.execute_batch("COMMIT").map_err(|e| {
        undo_here(data);
        e.to_string()
    })
}

/// data.db's transaction undone, if one is open (a commit that failed may leave it open: a deferred constraint).
fn undo_here(data: &Connection) {
    if data.in_transaction() {
        let _ = data.execute_batch("ROLLBACK");
    }
}

/// A batch whose commit held here and not there (`There::commit`): its records written there again at once, in a
/// transaction of their own on both sides, there first (`resolve` finds the commit there lost). Failing, they stay
/// listed for the next look there (`Kept::Behind`).
fn redo(data: &Connection, pool: &crate::owndb::Pool) -> Result<(), String> {
    let mut app = pool.take(Some(Instant::now() + WAIT))?;
    app.stop_at(Some(Instant::now() + WAIT));
    let done = (|| {
        let tx = data.savepoint("hc_own_redo").map_err(db)?;
        app.begin(Begin::Write).map_err(said)?;
        if let Err(e) = exchange(data, &mut *app, Both::Refuse, false, None) {
            app.rollback();
            return Err(e.said);
        }
        app.commit().map_err(said)?;
        tx.release().map_err(db)
    })();
    pool.give(app);
    done
}

/// Where a moved system's batches spend their time, for whoever measures them (`HC_OWNCOLL_TIMING=1`, any build):
/// summed here and said in the server's log every 1,000 batches (`HC_OWNCOLL_TIMING=200`: every 200), as averages
/// a batch, in microseconds.
pub(crate) mod timing {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::OnceLock;
    use std::time::Instant;

    pub const OPEN: usize = 0;
    pub const BEGIN: usize = 1;
    pub const EXCHANGE: usize = 2;
    pub const MARK: usize = 3;
    pub const COMMIT: usize = 4;
    pub const THERE: usize = 5;
    pub const HERE: usize = 6;
    pub const REDO: usize = 7;
    pub const AWAY: usize = 8;
    pub const WAITED: usize = 9;
    const NAMES: [&str; 10] = ["open (its runs, from the batch's start)", "begin there", "exchange", "mark", "commit", "of which there", "of which here", "redo", "written there once kept", "waited for its thread"];
    static SUMS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
    /// Batches, of them committed at once, runs exchanged.
    static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

    /// Every how many batches it is said: `HC_OWNCOLL_TIMING`'s number from 2 on, else 1,000; 0 when unset.
    fn every() -> u64 {
        static EVERY: OnceLock<u64> = OnceLock::new();
        *EVERY.get_or_init(|| match std::env::var("HC_OWNCOLL_TIMING").map(|v| v.parse::<u64>()) {
            Err(_) => 0,
            Ok(Ok(n)) if n >= 2 => n,
            Ok(_) => 1_000,
        })
    }

    fn on() -> bool {
        every() > 0
    }

    pub fn spent(phase: usize, from: Instant, to: Instant) {
        if on() {
            SUMS[phase].fetch_add(to.saturating_duration_since(from).as_micros() as u64, Relaxed);
            if phase == EXCHANGE {
                COUNTS[2].fetch_add(1, Relaxed);
            }
        }
    }

    pub fn add(phase: usize, spent: std::time::Duration) {
        if on() {
            SUMS[phase].fetch_add(spent.as_micros() as u64, Relaxed);
        }
    }

    pub fn batch(together: bool) {
        if !on() {
            return;
        }
        COUNTS[1].fetch_add(u64::from(together), Relaxed);
        if COUNTS[0].fetch_add(1, Relaxed) + 1 < every() {
            return;
        }
        let n = COUNTS[0].swap(0, Relaxed).max(1);
        let (at_once, runs) = (COUNTS[1].swap(0, Relaxed), COUNTS[2].swap(0, Relaxed));
        let phases: Vec<String> = NAMES.iter().zip(&SUMS).map(|(name, sum)| format!("{name} {:.0}", sum.swap(0, Relaxed) as f64 / n as f64)).collect();
        eprintln!("{} moved batches: {n} ({at_once} committed at once, {runs} runs exchanged); µs a batch: {}", crate::appdata::utc_now(), phases.join(", "));
    }

    /// Open and commit, a commit only here: a batch of a system not moved, or of a moved one that sent nothing there.
    static HERE_ONLY: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    /// Of them: batches, runs.
    static HERE_ONLY_COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

    /// A batch committed only here (`systems::batch`), said in the moved batches' words beside them, every as many.
    pub fn here_only(opened: Instant, committing: Instant, runs: usize) {
        if !on() {
            return;
        }
        HERE_ONLY[0].fetch_add(committing.saturating_duration_since(opened).as_micros() as u64, Relaxed);
        HERE_ONLY[1].fetch_add(committing.elapsed().as_micros() as u64, Relaxed);
        HERE_ONLY_COUNTS[1].fetch_add(runs as u64, Relaxed);
        if HERE_ONLY_COUNTS[0].fetch_add(1, Relaxed) + 1 < every() {
            return;
        }
        let n = HERE_ONLY_COUNTS[0].swap(0, Relaxed).max(1);
        let runs = HERE_ONLY_COUNTS[1].swap(0, Relaxed);
        let [open, commit] = [&HERE_ONLY[0], &HERE_ONLY[1]].map(|sum| sum.swap(0, Relaxed) as f64 / n as f64);
        eprintln!("{} not moved batches: {n} ({runs} runs); µs a batch: {} {open:.0}, {} {commit:.0}", crate::appdata::utc_now(), NAMES[OPEN], NAMES[COMMIT]);
    }
}

/// `push` for a function run in a batch (`systems::batch`): the records data.db's transaction changed go to the
/// system's database in the batch's transaction there (`There`, begun by the first run of the batch that has any),
/// in a savepoint of the run's own, and are committed with the batch. Refused as `push` is, the savepoint undone.
/// Kept, the savepoint is let go once the run is kept here (`Pushed::keep`), and undone if it is not. `alone`: a run
/// again on its own after its batch was undone (`calls::run_live`), whose pass is a whole one made here, so that a
/// write there that fails refuses it, with why.
pub fn push_run<'a>(sys: &'a crate::System, data: &Connection, sql: Option<Instant>, alone: bool) -> Result<Option<Pushed<'a>>, NotPushed> {
    // data.db's transaction ended by a statement of the run: what it wrote is gone, and the batch with it.
    let kind = match place(data).map_err(failed)? {
        Some((.., kind)) if data.in_transaction() => kind,
        _ => return Ok(None),
    };
    if !data.query_row("SELECT EXISTS (SELECT 1 FROM own_out)", [], |r| r.get::<_, bool>(0)).map_err(|e| failed(db(e)))? {
        return Ok(None);
    }
    let busy = |e: String| failed(busy(e, format!("{}。", crate::db::BUSY)));
    let mut there = sys.there();
    if there.is_none() {
        let beginning = Instant::now();
        let pool = sys.own_conns().map_err(failed)?;
        let mut app = pool.take(Some(Instant::now() + WAIT)).map_err(busy)?;
        // As `push`: the wait for the lock there (SQLite's, at the start; a server's, at each row another holds) and
        // the server's first answers have `WAIT`, the batch's work after it none (`owndb::SILENT` on a server).
        app.stop_at(Some(Instant::now() + WAIT));
        if let Err(e) = app.begin(writes(kind)).and_then(|()| server::lock_wait_in(&mut *app, kind, WAIT).map_err(crate::owndb::Fail::run)) {
            server::lock_wait_out(&mut *app);
            pool.give(app);
            return Err(busy(said(e)));
        }
        app.stop_at(None);
        // Under the write lock there: the token past both sides' last, the log's last line, the numbers set aside.
        // None on a server, where a batch commits there first (`reserved` 0: `There::commit` in turn) and takes no
        // token, and its passes are whole ones (`server::exchange`).
        let began = (|| {
            if kind != Kind::Sqlite {
                return Ok((0, 0, 0, 0));
            }
            let theirs = match batch_token(&mut *app)? {
                0 => {
                    app.batch(BATCH_TABLE).map_err(said)?;
                    0
                }
                t => t,
            };
            let mine = setting(data, BATCH)?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
            let base = logged(&mut *app)?;
            let reserved = few(&mut *app, "SELECT coalesce(min(seq), 0) AS r FROM sqlite_sequence WHERE name IN (SELECT name FROM _collections)", &[])?.first().and_then(|r| r["r"].as_i64()).unwrap_or(0);
            Ok::<_, String>((mine.max(theirs) + 1, base, reserved, theirs))
        })();
        let (token, base, reserved, theirs) = match began {
            Ok(began) => began,
            Err(e) => {
                pool.give(app);
                return Err(failed(e));
            }
        };
        timing::spent(timing::BEGIN, beginning, Instant::now());
        let known = Known { token: theirs, next: reserved, base, ..Known::default() };
        *there = Some(There { app: Some(app), away: None, thread: sys.away_thread(), pending: None, savepoint: false, again: None, foreign: sys.foreign_lines(), pool, broken: None, token, base, reserved, known, sent: vec![], run: vec![] });
    }
    let t = there.as_mut().expect("begun above");
    if let Some(why) = &t.broken {
        return Err(failed(why.clone()));
    }
    // The batch is to be run again, a run at a time (`There::again`): nothing more there, and the run not refused.
    if t.again.is_some() {
        return Ok(Some(Pushed { sys, kept: false }));
    }
    let (exchanging, quicks) = (Instant::now(), t.known.quick);
    // A quick pass reads nothing there: its records go there once the run is kept here, on the system's own thread
    // (`There::hand_on`), while the runs after it go on here. Any other look there is made here, the connection
    // back first (`There::join`), in a savepoint of the run's own.
    let fast = sql.is_none()
        && !alone
        && kind == Kind::Sqlite
        && match t.known.looked {
            true => t.known.clean && t.known.defs.is_some(),
            false => {
                t.join();
                let There { app, known, .. } = &mut *t;
                match app.as_deref_mut() {
                    Some(app) => known.ready(data, app).map_err(failed)?,
                    None => false,
                }
            }
        };
    let done = match fast {
        true => quick(data, &mut t.known).map(|(wrote, pass)| {
            t.pending = Some(pass);
            wrote
        }),
        false => {
            t.join();
            let There { app, known, again, savepoint, .. } = &mut *t;
            let Some(app) = app.as_deref_mut().filter(|_| again.is_none()) else { return Ok(Some(Pushed { sys, kept: false })) };
            // A run that wrote there by `sql` keeps its own time, as in `push`.
            app.stop_at(sql.map(|until| until.max(Instant::now() + WAIT)));
            app.batch("SAVEPOINT hc_run").map_err(|e| failed(said(e)))?;
            *savepoint = true;
            exchange(data, app, Both::Refuse, sql.is_some(), Some(known))
        }
    };
    timing::spent(timing::EXCHANGE, exchanging, Instant::now());
    if t.known.quick > quicks {
        sys.passed_quick();
    }
    match done {
        Ok(wrote) => {
            t.run = wrote;
            Ok(Some(Pushed { sys, kept: false }))
        }
        Err(e) => {
            t.undo_run();
            Err(e)
        }
    }
}

/// A run's records in its batch's transaction in the system's database (`push_run`): undone there unless kept.
pub struct Pushed<'a> {
    sys: &'a crate::System,
    kept: bool,
}

impl Pushed<'_> {
    /// The run is kept here: its savepoint there is let go into the batch's transaction. Whether it wrote records
    /// there, now the batch's.
    pub fn keep(mut self) -> bool {
        self.kept = true;
        let mut there = self.sys.there();
        let Some(t) = there.as_mut() else { return false };
        let mut run = std::mem::take(&mut t.run);
        let wrote = !run.is_empty();
        if let Some(pass) = t.pending.take() {
            t.hand_on(pass, self.sys.joining());
            t.sent.append(&mut run);
            return wrote;
        }
        if !std::mem::take(&mut t.savepoint) {
            return wrote;
        }
        let Some(app) = t.app.as_mut() else { return wrote };
        match app.batch("RELEASE SAVEPOINT hc_run") {
            Ok(()) => t.sent.append(&mut run),
            Err(e) => drop(t.broken.get_or_insert(format!("系统自己的数据库里没能留下一次运行的改动（{}），这一批运行的改动都没有存下：请再试一次。", said(e).trim_end_matches('。')))),
        }
        wrote
    }
}

impl Drop for Pushed<'_> {
    fn drop(&mut self) {
        if !self.kept {
            if let Some(t) = self.sys.there().as_mut() {
                t.undo_run();
            }
        }
    }
}

/// `push`, into a transaction already open on the system's database `app` (a release's migrations, `appdata::Staged`):
/// the records go there and are committed with it. Refused, `app`'s transaction is to be undone with data.db's.
/// Every line past `own_seen` counts as at any write, the migrations' own included: a conflict, or past `CARRY`.
/// `mine_after`, the log's top when the migrations began (`logged`, under the write lock there since), only chooses
/// the words of a conflict or of the catching-up refusal: with lines after it, the migrations changed rows of a
/// collection's table, and the release is told to publish them alone first (`MIGRATED`, after a conflict's own
/// words; in place of the catching-up ones, never to try again later, which a schedule would do for ever).
pub fn push_into(data: &Connection, app: &mut dyn Driver, release: Option<&Release>, mine_after: Option<i64>) -> Result<(), NotPushed> {
    let defs = release.is_some_and(|r| !r.defs.is_empty());
    if place(data).map_err(failed)?.is_none() || !defs && !data.query_row("SELECT EXISTS (SELECT 1 FROM own_out)", [], |r| r.get::<_, bool>(0)).map_err(|e| failed(db(e)))? {
        return Ok(());
    }
    // MySQL changes a table outside any transaction, and would commit the migrations' with it (`server::prepare`).
    if app.kind() == "MySQL" && server::changes_defs(app, release).map_err(failed)? {
        return Err(failed("系统自己的数据库是 MySQL：带迁移的发布不能同时改集合的定义（MySQL 改表时会把迁移先提交掉）。先单独发布定义的改动，再发布迁移。".to_string()));
    }
    follow(data, app, release)?;
    if let Err(mut e) = exchange(data, app, Both::Refuse, false, None) {
        // Only a conflict (`settle`) or the catching-up refusal can be the migrations' doing; a held row's words
        // stand alone. A conflict keeps its words, naming the record, with the way out after them; the catching-up
        // words go, so that a schedule does not wait again and again for lines that are the release's own.
        let catching_up = e.said.starts_with(CATCHING_UP);
        if let Some(top) = mine_after.filter(|_| e.settle || catching_up) {
            if logged(app).is_ok_and(|n| n > top) {
                e.said = match catching_up {
                    true => format!("{MIGRATED}。"),
                    false => format!("{}{MIGRATED}。", e.said),
                };
            }
        }
        return Err(e);
    }
    note_release(data, app, release)
}

/// Before a release that puts a definition live on a moved system (`changes::run_publish`): data.db caught up with
/// the system's database, so that the records the release converts are what that database holds. A catch-up that
/// fails stops the release.
pub fn before_release(data: &Connection) -> Result<(), String> {
    caught_up(data, WAIT).map_err(|e| format!("发布被拦下，什么都没有上线：系统自己数据库里的改动没能先抄过来（{e}），稍后再发布。"))
}

/// The definitions the system's database's tables follow (`_collections`), which a moved system's release converts its
/// records from (`changes::run_publish`): data.db's live ones, but after a release that stopped between its two
/// commits (`replay`), whose are there already and whose converted rows the catch-up copied in. None for a system
/// whose content is in data.db.
pub fn followed(data: &Connection) -> Result<BTreeMap<String, CollectionDef>, String> {
    let Some((home, name, _)) = place(data)? else { return Ok(BTreeMap::new()) };
    moved_defs(&mut *open(&home, &name, WAIT)?)
}

/// The tables there made to follow the definitions a release puts live (`Release::defs`), in its transaction there,
/// before its records are written (`exchange`): a new collection's table made as a move makes it, a changed one's
/// changed in place (`change`), and `_collections` with them. Each row data.db has live is written as it has it now
/// (the release converted it, `changes::migrate_records`); a row held back, or one changed there since data.db last
/// looked, is left as it is for `exchange`, and one held back is looked at again under the new definition: still
/// held, the release does not write over it. Nothing goes in the log: a table's triggers are made after its rows, so
/// that `exchange` does not take the release's own rows for another program's.
fn follow(data: &Connection, app: &mut dyn Driver, release: Option<&Release>) -> Result<(), NotPushed> {
    if app.kind() != "SQLite" {
        return server::follow(data, app, release);
    }
    let Some(release) = release else { return Ok(()) };
    let fail = |e: String| failed(e);
    let wrote = |e: crate::owndb::Fail| failed(said(e));
    let there = moved_defs(app).map_err(fail)?;
    let changing: Vec<&CollectionDef> = release.defs.iter().filter(|d| there.get(&d.name) != Some(*d)).collect();
    if changing.is_empty() {
        return Ok(());
    }
    let seen: i64 = setting(data, SEEN).map_err(fail)?.and_then(|s| s.parse().ok()).unwrap_or(0);
    let top = top(data).map_err(fail)?;
    let mine: HashSet<i64> = release.targets.iter().filter_map(|t| t.strip_prefix("record:")?.parse().ok()).collect();
    app.batch("DROP TRIGGER IF EXISTS _hc_collections_in; DROP TRIGGER IF EXISTS _hc_collections_up; DROP TRIGGER IF EXISTS _hc_collections_out;").map_err(wrote)?;
    for def in changing {
        let name = &def.name;
        let made = create(Kind::Sqlite, def);
        match there.get(name) {
            Some(old) => change(app, old, def).map_err(fail)?,
            None => {
                if !few(app, "SELECT name FROM sqlite_master WHERE lower(name) = lower(?)", &[json!(name)]).map_err(fail)?.is_empty() {
                    return Err(failed(format!("系统自己的数据库里已经有一张叫 {name} 的表，和集合同名：这次发布没有做。先在那边给那张表换个名字，或者给集合换个名字。")));
                }
                app.batch(&made[0]).map_err(wrote)?;
            }
        }
        let held = |data: &Connection| -> Result<Vec<(i64, bool)>, NotPushed> {
            let mut st = data.prepare("SELECT id, draft FROM own_held WHERE tbl = ?1 ORDER BY id").map_err(|e| failed(db(e)))?;
            st.query_map([name], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| failed(db(e)))?.collect::<Result<_, _>>().map_err(|e| failed(db(e)))
        };
        let mut left: HashSet<i64> = held(data)?.into_iter().map(|(id, _)| id).collect();
        let lit = format!("'{}'", name.replace('\'', "''"));
        each(app, &format!("SELECT n, id FROM _hc_changes WHERE tbl = {lit} AND n >= ? ORDER BY n"), "n", seen.saturating_add(1), &mut |page| {
            left.extend(page.iter().filter_map(|r| r["id"].as_i64()));
        })
        .map_err(fail)?;
        let sql = upsert(def);
        for (_, rec) in live(data, "collection = ?1", crate::db::Value::Text(name.clone())).map_err(fail)? {
            if !rec["id"].as_i64().is_some_and(|id| left.contains(&id)) {
                app.run(&sql, &cells(def, &rec), Want::Run).map_err(|e| failed(format!("集合 {name} 的记录 {} 写不进系统自己的数据库：{}", rec["id"], e.said)))?;
            }
        }
        let repeats = repeats(app, def).map_err(fail)?;
        if !repeats.is_empty() {
            return Err(failed(format!("系统自己的数据库里，唯一的字段有重复的值（算上没放到网站上的行），建不了唯一的索引：{}。先在那边改掉重复的，再发布。", repeats.join("；"))));
        }
        app.batch(&made[1..].join(";\n")).map_err(wrote)?;
        app.batch(&log_triggers(def)).map_err(wrote)?;
        app.run("INSERT INTO sqlite_sequence(name, seq) SELECT ?1, ?2 WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = ?1)", &[json!(name), json!(top)], Want::Run).map_err(wrote)?;
        app.run("UPDATE sqlite_sequence SET seq = ?2 WHERE name = ?1 AND seq < ?2", &[json!(name), json!(top)], Want::Run).map_err(wrote)?;
        app.run("INSERT INTO _collections(name, definition) VALUES (?, ?) ON CONFLICT(name) DO UPDATE SET definition = excluded.definition", &[json!(name), json!(json!(def).to_string())], Want::Run)
            .map_err(wrote)?;
        for (id, _) in held(data)? {
            copy_in(data, def, id, row_of(app, def, id)?.as_deref()).map_err(fail)?;
        }
        for (id, _) in held(data)?.into_iter().filter(|(id, draft)| !draft && !mine.contains(id)) {
            data.execute("DELETE FROM own_out WHERE id = ?1", [id]).map_err(|e| failed(db(e)))?;
        }
    }
    app.batch(DEFS_FIXED).map_err(wrote)
}

/// Table `new.name` there changed in place from `old`'s definition to `new`'s, its rows kept: the log's triggers and
/// the `hc:` indexes taken away (they name its columns; `follow` makes them again after the rows), and each field's
/// column taken away, added, or, where its type there changes, made again with its values (SQLite changes no column's
/// type). What another program made on the table stays; one on a column that goes stops the release, in SQLite's words.
fn change(app: &mut dyn Driver, old: &CollectionDef, new: &CollectionDef) -> Result<(), String> {
    let q = |n: &str| Kind::Sqlite.quote(n);
    let t = q(&new.name);
    let ours = few(app, "SELECT type, name FROM sqlite_master WHERE tbl_name = ? AND type IN ('index', 'trigger') AND (substr(name, 1, 4) = '_hc_' OR substr(name, 1, 3) = 'hc:')", &[json!(new.name)])?;
    for o in &ours {
        app.batch(&format!("DROP {} {}", o["type"].as_str().unwrap_or_default().to_uppercase(), q(o["name"].as_str().unwrap_or_default()))).map_err(said)?;
    }
    let refused = |f: &str, e: crate::owndb::Fail| {
        format!("系统自己的数据库里，集合 {} 的字段 {f} 改不了（{}）：别的程序在这张表上建的索引、触发器或视图用到它时会这样，先在那边去掉它们，再发布。", new.name, e.said.trim_end_matches('。'))
    };
    for f in old.fields.iter().filter(|f| new.field(&f.name).is_none()) {
        app.batch(&format!("ALTER TABLE {t} DROP COLUMN {}", q(&f.name))).map_err(|e| refused(&f.name, e))?;
    }
    for f in &new.fields {
        let ty = field_type(Kind::Sqlite, f);
        let c = q(&f.name);
        match old.field(&f.name) {
            None => app.batch(&format!("ALTER TABLE {t} ADD COLUMN {c} {ty}")).map_err(said)?,
            Some(o) if field_type(Kind::Sqlite, o) != ty => {
                let kept = q("_hc_retyped");
                app.batch(&format!("ALTER TABLE {t} ADD COLUMN {kept} {ty}; UPDATE {t} SET {kept} = {c}; ALTER TABLE {t} DROP COLUMN {c}; ALTER TABLE {t} RENAME COLUMN {kept} TO {c};"))
                    .map_err(|e| refused(&f.name, e))?;
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// A row of `def`'s table there written as data.db has the record (`cells`): added, or over the one with its id.
fn upsert(def: &CollectionDef) -> String {
    let q = |n: &str| Kind::Sqlite.quote(n);
    let cols = columns(def);
    format!(
        "INSERT INTO {}({}) VALUES ({}) ON CONFLICT(id) DO UPDATE SET {}",
        q(&def.name),
        cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", "),
        vec!["?"; cols.len()].join(", "),
        cols[1..].iter().map(|c| format!("{c} = excluded.{c}", c = q(c))).collect::<Vec<_>>().join(", "),
    )
}

/// The values of `def`'s unique fields that more than one row of its table there holds, a few of each field, said.
fn repeats(app: &mut dyn Driver, def: &CollectionDef) -> Result<Vec<String>, String> {
    let q = |n: &str| Kind::Sqlite.quote(n);
    let mut out = vec![];
    for f in def.fields.iter().filter(|f| f.unique) {
        let twice = format!("SELECT {c} AS v FROM {} WHERE {c} IS NOT NULL GROUP BY {c} HAVING count(*) > 1 LIMIT 3", q(&def.name), c = q(&f.name));
        for r in few(app, &twice, &[])? {
            out.push(format!("集合 {} 的 {} 有两条以上是 {}", def.name, f.name, r["v"]));
        }
    }
    Ok(out)
}

/// The highest record id data.db has given, the deleted ones' too: where every collection table's next id starts.
fn top(data: &Connection) -> Result<i64, String> {
    data.query_row("SELECT max(coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'records'), 0), coalesce((SELECT max(id) FROM records), 0))", [], |r| r.get(0)).map_err(db)
}

/// A new record's id, given by `insert` (data.db's AUTOINCREMENT), kept from both sides on a moved system: a draft is
/// not pushed, so the id would otherwise be free in the system's database for another program's next row, and the two
/// would become one record. Under the system's write lock: data.db's next id is raised to the highest one there
/// (rows, and ids given out and deleted), the record is inserted, and the system's next ids are raised to it. A
/// rollback of data.db's transaction after that leaves a gap in the ids, nothing more. For a system not moved:
/// `insert` alone.
pub fn new_id(data: &Connection, insert: impl FnOnce() -> Result<i64, String>) -> Result<i64, String> {
    let Some((home, name, kind)) = place(data)? else { return insert() };
    // Words of its own: the driver's speak of a function run.
    let busy = |e: String| busy(e, format!("系统自己的数据库正被别的程序占着写，等了 {} 秒也没轮到，这条记录没有建：请稍后再试。", WAIT.as_secs()));
    let mut app = open(&home, &name, WAIT).map_err(busy)?;
    // A server: its counter's next number, asked under data.db's write lock (`WAIT` at most, then refused).
    if kind != Kind::Sqlite {
        return server::new_id(data, &mut *app, insert);
    }
    app.begin(Begin::Write).map_err(|e| busy(said(e)))?;
    let done = (|| {
        let q = |n: &str| Kind::Sqlite.quote(n);
        // A next id the last pass set aside (`RESERVED`) gives nothing out: data.db's next is free there.
        let reserved = setting(data, RESERVED)?.and_then(|s| s.parse::<i64>().ok());
        let mut tops = vec![format!("SELECT seq AS top FROM sqlite_sequence WHERE seq <= {TOP_ID} AND seq IS NOT ? AND name IN (SELECT name FROM _collections)")];
        tops.extend(moved_defs(&mut *app)?.keys().map(|t| format!("SELECT max(id) FROM {} WHERE id <= {TOP_ID}", q(t))));
        let rows = few(&mut *app, &format!("SELECT coalesce(max(top), 0) AS top FROM ({})", tops.join(" UNION ALL ")), &[json!(reserved)])?;
        keep_ids(data, rows.first().and_then(|r| r["top"].as_i64()).unwrap_or(0))?;
        let id = insert()?;
        app.run("UPDATE sqlite_sequence SET seq = ? WHERE seq < ? AND name IN (SELECT name FROM _collections)", &[json!(id), json!(id)], Want::Run).map_err(said)?;
        Ok(id)
    })();
    match done {
        Ok(id) => app.commit().map(|()| id).map_err(said),
        Err(e) => {
            app.rollback();
            Err(e)
        }
    }
}

/// The numbers of `n` records made here without the admin (`access::insert_live`: a function's `db.create`, a
/// visitor's submission) on a system whose content is on a server: taken from the counter there first, as `new_id`
/// takes one, so that no row another program adds there takes one of them before data.db has copied it. On a
/// connection kept for it, one a system (data.db's writer is held meanwhile: one at a time), opened again once when
/// the one kept fails. On SQLite, only past the numbers set aside (`past_set_aside`); none in data.db.
pub fn new_ids(data: &Connection, n: usize) -> Result<Option<Vec<i64>>, String> {
    static KEPT: std::sync::Mutex<BTreeMap<PathBuf, Box<dyn Driver>>> = std::sync::Mutex::new(BTreeMap::new());
    let Some((home, name, kind)) = place(data)? else { return Ok(None) };
    if kind == Kind::Sqlite {
        return past_set_aside(data, &home, &name, n);
    }
    let busy = |e: String| busy(e, format!("系统自己的数据库正被别的程序占着写，等了 {} 秒也没轮到，这条记录没有建：请稍后再试。", WAIT.as_secs()));
    let key = PathBuf::from(data.path().unwrap_or_default());
    let above = top(data)?;
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
    loop {
        let again = kept.is_some();
        let mut app = match kept.take() {
            Some(app) => app,
            None => open(&home, &name, WAIT).map_err(busy)?,
        };
        app.stop_at(Some(Instant::now() + WAIT));
        let taken = server::take_ids(&mut *app, n, above);
        app.stop_at(None);
        match taken {
            Ok(ids) => {
                KEPT.lock().unwrap_or_else(|e| e.into_inner()).insert(key, app);
                return Ok(Some(ids));
            }
            Err(_) if again => continue,
            Err(e) => return Err(busy(e)),
        }
    }
}

/// For a test: what another program writes there right after the next commit of a run's own transaction there
/// (`appdata::Own::finish`), or its giving that transaction back before a wait (`appdata::Own::pause`), of system
/// `name` in `home`, on a connection of its own. Debug builds only; once.
static AFTER_OWN: std::sync::Mutex<BTreeMap<PathBuf, String>> = std::sync::Mutex::new(BTreeMap::new());

#[doc(hidden)]
pub fn after_own_commit_for_test(home: &std::path::Path, name: &str, sql: &str) {
    if cfg!(debug_assertions) {
        AFTER_OWN.lock().unwrap_or_else(|e| e.into_inner()).insert(home.join(name), sql.to_string());
    }
}

/// `after_own_commit_for_test`'s write, at that commit or giving back.
pub(crate) fn own_committed(home: &std::path::Path, name: &str) {
    let Some(sql) = AFTER_OWN.lock().unwrap_or_else(|e| e.into_inner()).remove(&home.join(name)).filter(|_| cfg!(debug_assertions)) else { return };
    if let Err(e) = crate::appdata::connect_until(home, name, Some(Instant::now() + WAIT)).and_then(|mut c| c.batch(&sql).map_err(said)) {
        eprintln!("（测试）提交以后别的程序的写没有写成：{e}");
    }
}

/// `new_ids` on SQLite: none while data.db's next `n` numbers are all among those set aside there (`RESERVED`), which
/// no other program's row takes. Past them (a run that makes more records than are left), another program's row may
/// already have one, or take one before the run commits, so:
/// - this process holds the write lock there (a batch's transaction there, a run's own: `Driver::held_here`): no
///   other program writes there until that transaction ends: a batch's writes these records there; a run's own
///   takes them in before it commits when it wrote there (`take_in`, which sets more aside past them), and else sets
///   their numbers aside (`handed`) before it commits or gives its transaction back (`Own::finish`, `Own::pause`),
///   the records going there after (`push`). They are numbered past every number committed there, and data.db's
///   next with them; nothing is waited for. A holder that is another run's transaction and ends without a commit
///   (the first try of a function not yet seen to only read, on the harness's reader, run again on its writer)
///   leaves them to the next holder that commits: another program's row there may take one of the numbers before
///   they go there, and they are refused then (`push`), not written over.
/// - else, as `new_id` does, under the write lock there, waited for `WAIT` at most (another program writing), then
///   refused: data.db's next raised past every number there, and the tables' next numbers to `RESERVE` past the last
///   of them.
fn past_set_aside(data: &Connection, home: &std::path::Path, name: &str, n: usize) -> Result<Option<Vec<i64>>, String> {
    // None set aside yet (moved by an older build, no pass since): every number past data.db's is.
    let wide = i64::try_from(n).unwrap_or(i64::MAX);
    let mark = setting(data, RESERVED)?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    if top(data)?.saturating_add(wide) <= mark {
        return Ok(None);
    }
    let busy = |e: String| busy(e, format!("系统自己的数据库正被别的程序占着写，等了 {} 秒也没轮到，这条记录没有建：请稍后再试。", WAIT.as_secs()));
    let mut app = open(home, name, WAIT).map_err(busy)?;
    let here = app.held_here();
    if !here {
        app.stop_at(Some(Instant::now() + WAIT));
        app.begin(Begin::Write).map_err(|e| busy(said(e)))?;
    }
    // Once the lock is held, or this process holds it, what follows has no limit.
    app.stop_at(None);
    let done = (|| {
        let mut tops = vec!["SELECT seq AS top FROM sqlite_sequence WHERE seq <= ? AND name IN (SELECT name FROM _collections)".to_string()];
        tops.extend(moved_defs(&mut *app)?.keys().map(|t| format!("SELECT max(id) FROM {} WHERE id <= ?", Kind::Sqlite.quote(t))));
        let args = vec![json!(TOP_ID); tops.len()];
        let there = few(&mut *app, &format!("SELECT coalesce(max(top), 0) AS top FROM ({})", tops.join(" UNION ALL ")), &args)?;
        keep_ids(data, there.first().and_then(|r| r["top"].as_i64()).unwrap_or(0))?;
        let first = top(data)? + 1;
        if !here {
            let next = first.saturating_add(wide - 1).saturating_add(RESERVE).min(TOP_ID);
            app.run("UPDATE sqlite_sequence SET seq = ? WHERE seq < ? AND name IN (SELECT name FROM _collections)", &[json!(next), json!(next)], Want::Run).map_err(said)?;
            set(data, RESERVED, &next.to_string())?;
        }
        Ok((first..).take(n).collect())
    })();
    match (done, here) {
        (Ok(ids), false) => app.commit().map(|()| Some(ids)).map_err(said),
        (Ok(ids), true) => {
            let last = ids.last().copied().unwrap_or(0);
            let mut handed = HANDED.lock().unwrap_or_else(|e| e.into_inner());
            let at = handed.entry(system_key(home, name)).or_default();
            *at = (*at).max(last);
            Ok(Some(ids))
        }
        (Err(e), _) => {
            app.rollback();
            Err(e)
        }
    }
}

/// Up to which number data.db numbered records past those set aside while this process held the write lock there
/// (`past_set_aside`), by system (its home and name): for the run whose transaction there holds it to set them aside
/// before it commits (`handed`).
static HANDED: std::sync::Mutex<BTreeMap<PathBuf, i64>> = std::sync::Mutex::new(BTreeMap::new());

/// What `past_set_aside` numbered on system `name` at `home` while this process held the write lock there, taken: for
/// a run whose transaction there holds that lock to set aside before it commits or gives the transaction back
/// (`level`). The records go there after (`push`), unless its own write took them in first (`take_in`), and another
/// program's row there must not take one of their numbers meanwhile.
pub(crate) fn handed(home: &std::path::Path, name: &str) -> Option<i64> {
    let mut handed = HANDED.lock().unwrap_or_else(|e| e.into_inner());
    match handed.is_empty() {
        true => None,
        false => handed.remove(&system_key(home, name)),
    }
}

/// A system, as one path whichever way its data folder `home` was named (data.db's own path is the real one, a link
/// resolved).
fn system_key(home: &std::path::Path, name: &str) -> PathBuf {
    std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf()).join(name)
}

/// Before a function run's `sql` statement writes there, at the harness's writer (`data`, its transaction; `app`,
/// the run's there): the record numbers set aside (`RESERVED`) given back while no other program has taken one since,
/// so that the rows it adds are numbered past data.db's last, as with none set aside. Up to which number, when it gave
/// any back: the run sets them aside again before it commits (`level`), pass (`reserve`) or no pass, for a statement
/// may write and add no line to the log (an UPDATE that matches no row, one that fails). Nothing for a system whose
/// content is in data.db.
pub fn give_back(data: &Connection, app: &mut dyn Driver) -> Result<Option<i64>, crate::owndb::Fail> {
    let Some(mark) = setting(data, RESERVED).map_err(crate::owndb::Fail::statement)?.and_then(|s| s.parse::<i64>().ok()) else { return Ok(None) };
    let top = top(data).map_err(crate::owndb::Fail::statement)?;
    let (out, _) = app.run("UPDATE sqlite_sequence SET seq = ? WHERE seq = ? AND name IN (SELECT name FROM _collections)", &[json!(top), json!(mark)], Want::Run)?;
    Ok(out["changes"].as_i64().is_none_or(|n| n > 0).then_some(mark))
}

/// data.db's next record id past `top`: no record made here (`insert_record`, `access::insert_live`) takes one up to it.
fn keep_ids(data: &Connection, top: i64) -> Result<(), String> {
    exec(data, "UPDATE sqlite_sequence SET seq = ?1 WHERE name = 'records' AND seq < ?1", [top]).map_err(db)?;
    exec(data, "INSERT INTO sqlite_sequence(name, seq) SELECT 'records', ?1 WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'records')", [top]).map(drop).map_err(db)
}

/// A release whose records go to the system's database (`changes::run_publish`): what a start needs to publish it
/// again when the system's database kept them and data.db did not (`replay`).
pub struct Release {
    /// The environment's name (`App::harness_id`): a start replays only its own.
    pub harness: String,
    pub actor: String,
    pub note: String,
    pub targets: Vec<String>,
    /// `changes::fingerprint` of the targets' drafts before the release: replayed only while they are still so.
    pub fingerprint: String,
    /// The definitions it puts live: the tables there follow them in its transaction there (`follow`).
    pub defs: Vec<CollectionDef>,
}

/// A release's line in the system's database, written in its transaction, and its token in data.db's: a start that
/// finds the two different publishes it again (`replay`). One line an environment; none for one with no name.
fn note_release(data: &Connection, app: &mut dyn Driver, release: Option<&Release>) -> Result<(), NotPushed> {
    let Some(r) = release.filter(|r| !r.harness.is_empty()) else { return Ok(()) };
    let token = format!("{:016x}", rand::random::<u64>());
    set(data, RELEASE, &token).map_err(failed)?;
    let targets = json!(r.targets).to_string();
    let args = [json!(r.harness), json!(token), json!(r.actor), json!(r.note), json!(targets), json!(r.fingerprint)];
    let line = match app.kind() {
        "Postgres" => server::release_line(Kind::Postgres),
        "MySQL" => server::release_line(Kind::Mysql),
        _ => "INSERT OR REPLACE INTO _hc_releases(harness, token, actor, note, targets, fingerprint) VALUES (?, ?, ?, ?, ?, ?)",
    };
    app.run(line, &args, Want::Run)
        .map(drop)
        .map_err(|e| failed(said(e)))
}

/// At start, and after a live restore put both of a system's files back (`backup`): `catch_up`, then `replay`.
/// Refused, it is said in the server's log, and what was not published waits on the publish page.
pub fn catch_up_and_replay(app: &crate::App, sys: &crate::System) {
    if let Err(e) = catch_up(sys).and_then(|()| replay(app, sys)) {
        eprintln!("{} system {}: {e}", crate::appdata::utc_now(), sys.name);
    }
}

/// At start, after `catch_up`: this environment's last release that the system's database kept and data.db did not
/// (a stop between the two commits) is published again, as the person who made it, while its drafts are as they
/// were. Otherwise it is said here, and what it held besides the records waits on the publish page. Looked at once.
pub fn replay(app: &crate::App, sys: &crate::System) -> Result<(), String> {
    let data = sys.conn();
    let Some((home, name, _)) = place(&data)? else { return Ok(()) };
    let Some(harness) = sys.harness.get().filter(|h| !h.is_empty()) else { return Ok(()) };
    let rows = few(&mut *open(&home, &name, LONG)?, "SELECT token, actor, note, targets, fingerprint FROM _hc_releases WHERE harness = ?", &[json!(harness)])?;
    let Some(r) = rows.first() else { return Ok(()) };
    let s = |k: &str| r[k].as_str().unwrap_or_default().to_string();
    if setting(&data, RELEASE)?.is_some_and(|t| t == s("token")) {
        return Ok(());
    }
    set(&data, RELEASE, &s("token"))?;
    let targets = serde_json::from_str::<Vec<String>>(&s("targets")).map_err(|e| e.to_string())?.iter().map(|t| crate::changes::Target::parse(t)).collect::<Result<Vec<_>, _>>()?;
    let ledger = app.ledger().read();
    let why = if crate::changes::fingerprint(&data, &targets)? != s("fingerprint") {
        "它们的草稿之后又改过".to_string()
    } else {
        match crate::schedule::actor_now(&ledger, &s("actor")).filter(|a| a.can(crate::auth::Scope::Publish)) {
            None => format!("“{}”已经不在了或没有发布权限了", s("actor")),
            Some(who) => match crate::changes::publish(&data, &ledger, &who, Some(&targets), &s("note")) {
                Ok(_) => return Ok(()),
                Err(e) => e,
            },
        }
    };
    Err(format!("上一次发布没有做完（系统自己的数据库存下了，这里没有）：记录已经是那次的样子，其余的改动还在待发布里，没有重新发布，因为{why}。"))
}

/// Whether the system's database has a change data.db has not looked at (`own_seen`): another program's write, or a
/// stop between the two commits. Asked by a reader (`System::look_outside`) on `kept`, a connection kept for it from
/// one look to the next (opened when there is none, dropped when it fails): false when the content is in data.db,
/// and when it cannot tell.
pub fn behind(data: &Connection, kept: &mut Option<Box<dyn Driver>>) -> bool {
    let Ok(Some((home, name, kind))) = place(data) else { return false };
    // A server is never asked on a reader's own thread: each look is the catch-up's, on its thread (`caught_up`).
    if kind != Kind::Sqlite {
        return true;
    }
    let seen: i64 = setting(data, SEEN).ok().flatten().and_then(|s| s.parse().ok()).unwrap_or(0);
    if kept.is_none() {
        *kept = open(&home, &name, crate::cache::FRESH).ok();
    }
    let Some(app) = kept.as_mut() else { return false };
    app.stop_at(Some(Instant::now() + crate::cache::FRESH));
    match logged(app.as_mut()) {
        Ok(top) => top > seen,
        Err(_) => {
            *kept = None;
            false
        }
    }
}

/// At start: what the system's own database has that data.db lacks is copied in, and what data.db's outbox still
/// holds (a writer that did not push, a previous program after a fallback) is written there, late. A record both
/// changed keeps the system's, and data.db's becomes its draft.
pub fn catch_up(sys: &crate::System) -> Result<(), String> {
    catch_up_on(&sys.conn())
}

/// `catch_up` on `data`, the system's writer already held (a take-out, which copies both databases after it).
pub fn catch_up_on(data: &Connection) -> Result<(), String> {
    caught_up(data, LONG)
}

/// A write here refused for a conflict (`push`), once it is undone: caught up as at start, so that a try again
/// reads what the system's database has and is not refused for the same change, and outbox rows left from before
/// (a writer that did not push) do not refuse every write after them.
pub fn settle(data: &Connection) {
    if !data.in_transaction() {
        let _ = caught_up(data, WAIT);
    }
}

/// `settle` on a thread of its own (`System::catch_up_soon`): the system's write lock waited for `SHORT` at most.
/// Whether data.db caught up. Not when another program holds that lock, nor while a stopped move holds the system
/// (`appdata::hold`, said at each start): then it is tried again later.
pub fn settle_soon(data: &Connection) -> bool {
    caught_up(data, SHORT).is_ok()
}

/// data.db caught up with the system's database, whose write lock is waited for `wait` at most; the copy itself has
/// no limit: as long as the log is (a release's, a write's settle, as a start's). How it went is said (`said_of`).
fn caught_up(data: &Connection, wait: Duration) -> Result<(), String> {
    let Some((home, name, kind)) = place(data)? else { return Ok(()) };
    let tried = match kind {
        Kind::Sqlite => caught_up_here(data, &home, &name, wait),
        _ => caught_up_there(data, &home, &name, wait),
    };
    // A wait for a lock is no failure: tried again later. On a server, data.db's own write lock (`SHORT`) too. Nor a
    // system a stopped move holds (`appdata::hold`): the start says why, and it goes on once the move is put right.
    said_of(data, &name, &tried, |e| e.contains("占着写") || e.contains(crate::appdata::HELD_WORDS) || (kind != Kind::Sqlite && e.contains(crate::db::BUSY)));
    tried
}

/// A system's catch-ups failing since `since`, said last at `said`, `n` failures since.
struct Failing {
    since: String,
    said: Instant,
    n: u64,
}

/// A catch-up's outcome said in the server's log and in `own_failed` (for the publish page) alike, so that a server
/// that is stuck writes neither at every look: the first failure; then, while they keep failing, one a minute at
/// most, with how many since; then the first that goes through, which takes `own_failed` away. The first that goes
/// through in this process takes away one left from before it, unsaid. A failure `quiet` names is said nowhere.
fn said_of(data: &Connection, name: &str, tried: &Result<(), String>, quiet: impl Fn(&str) -> bool) {
    static LOOKS: std::sync::Mutex<BTreeMap<PathBuf, Option<Failing>>> = std::sync::Mutex::new(BTreeMap::new());
    let key = PathBuf::from(data.path().unwrap_or_default());
    let mut looks = LOOKS.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::appdata::utc_now();
    match tried {
        Ok(()) => match looks.insert(key, None) {
            Some(None) => {}
            Some(Some(f)) => {
                eprintln!("{now} 系统“{name}”自己的数据库又追上了（从 {} 起没追上 {} 次）。", f.since, f.n);
                let _ = unset(data, FAILED);
            }
            None => {
                let _ = unset(data, FAILED);
            }
        },
        Err(e) if quiet(e) => {}
        Err(e) => {
            let every = match SAY_EVERY_MS.load(std::sync::atomic::Ordering::Relaxed) {
                0 => Duration::from_secs(60),
                ms => Duration::from_millis(ms),
            };
            match looks.get_mut(&key) {
                Some(Some(f)) => {
                    f.n += 1;
                    if f.said.elapsed() < every {
                        return;
                    }
                    eprintln!("{now} 系统“{name}”自己的数据库还是追不上（从 {} 起 {} 次）：{e}", f.since, f.n);
                    f.said = Instant::now();
                }
                _ => {
                    eprintln!("{now} 系统“{name}”自己的数据库追不上了（之后还追不上，每分钟最多说一次）：{e}");
                    looks.insert(key, Some(Failing { since: now.clone(), said: Instant::now(), n: 1 }));
                }
            }
            let _ = set(data, FAILED, &format!("{now} {e}"));
        }
    }
}

/// `caught_up` on a SQLite file.
fn caught_up_here(data: &Connection, home: &std::path::Path, name: &str, wait: Duration) -> Result<(), String> {
    let mut app = open(home, name, wait)?;
    let tx = data.savepoint("hc_own_catch_up").map_err(db)?;
    app.begin(Begin::Write).map_err(said)?;
    app.stop_at(None);
    if let Err(e) = exchange(data, &mut *app, Both::Theirs, false, None) {
        app.rollback();
        return Err(e.said);
    }
    app.commit().map_err(said)?;
    tx.release().map_err(db)
}

/// `caught_up` on a server (`server::caught_up`), on a connection kept from one catch-up to the next, a system's
/// each (one at a time: dropped when it fails, opened when there is none). The connection waits `WAIT`; the log's
/// first answer `wait`, `WAIT` at least: the system's writer is held meanwhile, so for the background look (`SHORT`,
/// and a write's `settle`) a server that does not answer, or a log another program holds, holds a write here about
/// `WAIT`, not `LONG`, while a catch-up that must happen (a start's, a take-out's, a backup's: `LONG`) waits for it.
/// After that answer, no limit: a long log is read and copied whole.
fn caught_up_there(data: &Connection, home: &std::path::Path, name: &str, wait: Duration) -> Result<(), String> {
    static KEPT: std::sync::Mutex<BTreeMap<PathBuf, Box<dyn Driver>>> = std::sync::Mutex::new(BTreeMap::new());
    let key = PathBuf::from(data.path().unwrap_or_default());
    let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
    let mut app = match kept {
        Some(app) => app,
        None => open(home, name, WAIT)?,
    };
    app.stop_at(Some(Instant::now() + wait.max(WAIT)));
    server::caught_up(data, &mut *app, wait.max(WAIT))?;
    app.stop_at(None);
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).insert(key, app);
    Ok(())
}

/// Why the last catch-up failed, with when (`own_failed`), while no pass has copied since: for the publish page.
/// Nothing for a system whose content is in data.db: a catch-up that began before the command moved it back and
/// failed after, waiting for its lock, writes its failure after the command cleared it, and none runs to clear it.
pub fn stuck(data: &Connection) -> Result<Option<String>, String> {
    if !is_moved(data)? {
        return Ok(None);
    }
    setting(data, FAILED)
}

/// A write refused for record `id` of collection `tbl`, which the system's database changed since data.db last looked
/// (`sql`: see `push`).
fn changed_there(id: i64, tbl: &str, sql: bool) -> NotPushed {
    let said = match sql {
        true => format!("记录 {id}（集合 {tbl}）在系统自己的数据库里刚被改过（这次运行用 sql 改的，或者别的程序改的），这次运行又用 db 写了它，这次的改动没有存下：一次运行里，一条记录只用一种写法，sql 或者 db。"),
        false => format!("记录 {id} 刚刚在系统自己的数据库里被别的程序改过（集合 {tbl}），这次的改动没有存下：请重新读一遍再改。"),
    };
    NotPushed { changed: true, settle: true, unknown: false, said }
}

/// What to do with a record data.db changed (it is in the outbox) that the system's database changed too, since
/// data.db last looked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Both {
    /// The write is refused: the person is told to try again.
    Refuse,
    /// The system's is kept, data.db's becomes the record's draft (start, move back).
    Theirs,
}

/// The two brought together, both transactions open (the system's with its write lock): what the system's database
/// changed since data.db last looked (`own_seen`) is copied into data.db, and the rows held back before are looked at
/// again; then what is in data.db's outbox is written there. data.db is then even with the system's log. Every line
/// past `own_seen` counts, whoever wrote it, a release's own migrations included (`push_into`). `sql`: see `push`.
/// The records it wrote there. A batch committed here and maybe not there is looked at first (`resolve`).
fn exchange(data: &Connection, app: &mut dyn Driver, both: Both, sql: bool, mut known: Option<&mut Known>) -> Result<Vec<i64>, NotPushed> {
    if app.kind() != "SQLite" {
        return server::exchange(data, app, both, sql);
    }
    let fail = |e: String| failed(e);
    resolve(data, app, known.as_ref().map(|k| k.token)).map_err(fail)?;
    let seen = seen(data).map_err(fail)?.max(known.as_ref().map_or(0, |k| k.floor));
    let past = format!("SELECT n FROM _hc_changes WHERE n > ? ORDER BY n LIMIT 1 OFFSET {CARRY}");
    if both == Both::Refuse && !sql && !few(app, &past, &[json!(seen)]).map_err(fail)?.is_empty() {
        return Err(failed(format!("{CATCHING_UP}。")));
    }
    // Read once a batch: nothing else changes them under its write lock.
    let defs = match known.as_deref_mut().and_then(|k| k.defs.take()) {
        Some(defs) => defs,
        None => {
            if let Some(k) = known.as_deref_mut() {
                k.upserts.clear();
            }
            moved_defs(app).map_err(fail)?
        }
    };
    // The log's lines a page at a time, each kept only as its (table, id): 1,000,000 of them as rows would hold
    // most of a catch-up's memory.
    let (mut last, mut theirs) = (seen, Vec::<(String, i64)>::new());
    each(app, "SELECT n, tbl, id FROM _hc_changes WHERE n >= ? ORDER BY n", "n", seen.saturating_add(1), &mut |page| {
        for r in page {
            last = r["n"].as_i64().unwrap_or(last);
            theirs.push((r["tbl"].as_str().unwrap_or_default().to_string(), r["id"].as_i64().unwrap_or_default()));
        }
    })
    .map_err(fail)?;
    let mut out: Vec<i64> = {
        let mut st = data.prepare("SELECT id FROM own_out ORDER BY id").map_err(|e| failed(db(e)))?;
        st.query_map([], |r| r.get(0)).map_err(|e| failed(db(e)))?.collect::<Result<_, _>>().map_err(|e| failed(db(e)))?
    };
    let ours: HashSet<i64> = out.iter().copied().collect();
    for (tbl, id) in theirs.iter().filter(|(_, id)| ours.contains(id)) {
        match both {
            Both::Refuse => return Err(changed_there(*id, tbl, sql)),
            Both::Theirs => {
                // What data.db had live waits as the record's draft, unless a draft is there already.
                data.execute("UPDATE records SET draft = published WHERE id = ?1 AND draft IS NULL AND draft_deleted = 0 AND published IS NOT NULL", [id]).map_err(|e| failed(db(e)))?;
                eprintln!("{} 记录 {id}（集合 {tbl}）在这里和系统自己的数据库里都改过：留下系统自己数据库里的，这里的改动成了它的草稿。", crate::appdata::utc_now());
                out.retain(|o| o != id);
            }
        }
    }
    // An id the log names is not given again here, the row there gone or not (another program's, used and deleted
    // between two looks).
    if let Some(top) = theirs.iter().map(|(_, id)| *id).filter(|id| *id <= TOP_ID).max() {
        keep_ids(data, top).map_err(fail)?;
    }
    let mut copied = HashSet::new();
    for (tbl, id) in &theirs {
        if !copied.insert((tbl.clone(), *id)) {
            continue;
        }
        let Some(def) = defs.get(tbl) else { continue };
        let row = row_of(app, def, *id)?;
        if copy_in(data, def, *id, row.as_deref()).map_err(fail)? && !out.contains(id) {
            out.push(*id);
        }
    }
    held_again(data, app, both, copied.into_iter().collect(), &mut out, &defs)?;
    for id in &out {
        write_out(data, app, &defs, *id)?;
    }
    let (top, due) = reserve(data, sql, known.as_deref_mut()).map_err(fail)?;
    if let Some(next) = due {
        level(app, next).map_err(fail)?;
    }
    // What was written there, and what was copied here (its outbox rows are not to go back there).
    exec(data, "DELETE FROM own_out", []).map_err(|e| failed(db(e)))?;
    // own_seen: the last change copied above, then on past this pass's own writes there (`write_out`, the log's
    // triggers). Never past a change this pass did not copy: the next one copies it.
    let (last, all) = past_own(app, last, &out).map_err(fail)?;
    set(data, SEEN, &last.to_string()).map_err(fail)?;
    unset(data, FAILED).map_err(fail)?;
    if let Some(k) = known {
        k.looked = true;
        k.clean = all && !holds(data).map_err(fail)?;
        (k.last, k.fresh, k.defs) = (last, top, Some(defs));
    }
    Ok(out)
}

/// After a pass copied in what the log named (`named`): rows held back looked at again, and the records data.db is
/// to write there (`out`) whose row there is held taken out of it, or the write refused, as `both` says (`exchange`,
/// on SQLite or on a server, `server::exchange`).
fn held_again(data: &Connection, app: &mut dyn Driver, both: Both, named: Vec<(String, i64)>, out: &mut Vec<i64>, defs: &BTreeMap<String, CollectionDef>) -> Result<(), NotPushed> {
    let fail = |e: String| failed(e);
    // Rows held back are looked at again, those just held too: one put right there since, or whose relation names a
    // record that is live now (one copied above, after it), goes live; one gone there is held no longer. Not one
    // this write changes (below). A write looks again only at those the log named; a start, the background catch-up
    // and the move back at all of them. ponytail: a held row that a change here alone lets in (a record it names,
    // published) waits for the next of those; looking at all of them in every write would cost each write a read
    // there for every held row.
    let held: Vec<(String, i64)> = match both {
        Both::Refuse => {
            let mut named = named;
            named.sort();
            let mut held = vec![];
            for (tbl, id) in named {
                if data.query_row("SELECT EXISTS (SELECT 1 FROM own_held WHERE tbl = ?1 AND id = ?2)", params![tbl, id], |r| r.get::<_, bool>(0)).map_err(|e| failed(db(e)))? {
                    held.push((tbl, id));
                }
            }
            held
        }
        Both::Theirs => {
            let mut st = data.prepare("SELECT tbl, id FROM own_held ORDER BY tbl, id").map_err(|e| failed(db(e)))?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| failed(db(e)))?.collect::<Result<_, _>>().map_err(|e| failed(db(e)))?
        }
    };
    let held: Vec<(String, i64)> = held.into_iter().filter(|h| !out.contains(&h.1)).collect();
    for (tbl, id) in held {
        match defs.get(&tbl) {
            Some(def) => {
                if copy_in(data, def, id, row_of(app, def, id)?.as_deref()).map_err(fail)? {
                    out.push(id);
                }
            }
            None => drop(data.execute("DELETE FROM own_held WHERE tbl = ?1 AND id = ?2", params![tbl, id]).map_err(|e| failed(db(e)))?),
        }
    }
    // A record whose row there is held (`copy_in`) is not written over that row: it is another program's newer write
    // of the record, or a row that took a draft's id. A write is refused, and says why; at a start or a move back it
    // stays as it is, and held.
    let mut taken = vec![];
    for id in out.iter() {
        let row: Option<(String, String, bool)> = data
            .query_row("SELECT h.tbl, h.why, h.draft FROM own_held h JOIN records r ON r.id = h.id AND r.collection = h.tbl WHERE h.id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .map_err(|e| failed(db(e)))?;
        let Some((tbl, why, draft)) = row else { continue };
        match (both, draft) {
            (Both::Refuse, true) => return Err(failed(format!("记录 {id}（集合 {tbl}）这次没有发布，免得写掉系统自己数据库里同一个编号的那一行：{why}。"))),
            (Both::Refuse, false) => {
                return Err(NotPushed {
                    changed: true,
                    settle: false,
                    unknown: false,
                    said: format!("记录 {id}（集合 {tbl}）的改动没有存下，免得写掉别的程序在系统自己数据库里对它的改动：那一行放不到网站上（{why}）。先在那边把它改好，它上了网站以后再改这条记录。"),
                });
            }
            (Both::Theirs, _) => {
                // What data.db has live waits as the record's draft, as in a conflict (above): the row there, once
                // put right and copied in, is not written over it.
                data.execute("UPDATE records SET draft = published WHERE id = ?1 AND draft IS NULL AND draft_deleted = 0 AND published IS NOT NULL", [id]).map_err(|e| failed(db(e)))?;
                eprintln!("{} 记录 {id}（集合 {tbl}）在系统自己数据库里的那一行没有放到网站上（{why}）：这里的没有写过去，成了它的草稿。", crate::appdata::utc_now());
                taken.push(*id);
            }
        }
    }
    out.retain(|id| !taken.contains(id));
    Ok(())
}

/// A run's pass in its batch while the log there has nothing past `own_seen` the batch has not accounted for
/// (`Known::ready`): nothing there to copy in or to conflict with, and no row held here. Nothing is read there: its
/// records' writes, and the numbers set aside again when fewer than half are left, are what it hands on to be
/// written there once the run is kept (`There::hand_on`, `away`), and `own_seen` goes on past their lines there. A
/// line it did not write (another row's, by a trigger there) ends that: the batch is run again.
fn quick(data: &Connection, k: &mut Known) -> Result<(Vec<i64>, Pass), NotPushed> {
    let mut out: Vec<i64> = {
        let mut st = data.prepare("DELETE FROM own_out RETURNING id").map_err(|e| failed(db(e)))?;
        st.query_map([], |r| r.get(0)).map_err(|e| failed(db(e)))?.collect::<Result<_, _>>().map_err(|e| failed(db(e)))?
    };
    out.sort_unstable();
    let Known { defs, upserts, fresh, .. } = &mut *k;
    let Some(defs) = defs.as_ref() else { return Err(failed("系统自己数据库里集合的定义还没读到。".to_string())) };
    let outs = out.iter().map(|id| out_of(data, defs, *id, Some((*fresh, &mut *upserts)))).collect::<Result<Vec<_>, _>>()?;
    let (_, level) = reserve(data, false, Some(k)).map_err(failed)?;
    k.quick += 1;
    Ok((out.clone(), (out, Job { outs, level })))
}

/// Every collection table's next id there past every id data.db has given, and `RESERVE` more, set aside. In a
/// batch, only once fewer than half of them are left (`Known::next`); after a run that writes by `sql` (`sql`),
/// always: its statements had them given back (`give_back`), and until they are set aside again another program's
/// next row would take the number data.db gives next. Its next statement gives them back again. data.db's highest
/// id, and the next id to set there (`level`), when one is due: data.db says it is set aside in the same transaction.
fn reserve(data: &Connection, sql: bool, known: Option<&mut Known>) -> Result<(i64, Option<i64>), String> {
    let top = top(data)?;
    let next = top.saturating_add(RESERVE).min(TOP_ID);
    match known {
        Some(k) if !sql && top.saturating_add(RESERVE / 2) <= k.next => Ok((top, None)),
        known => {
            set(data, RESERVED, &next.to_string())?;
            if let Some(k) = known {
                k.next = k.next.max(next);
            }
            Ok((top, Some(next)))
        }
    }
}

/// Every collection table's next id there raised to `next` (`reserve`; `give_back`'s, by the run).
pub fn level(app: &mut dyn Driver, next: i64) -> Result<(), String> {
    app.run("UPDATE sqlite_sequence SET seq = ? WHERE seq < ? AND name IN (SELECT name FROM _collections)", &[json!(next), json!(next)], Want::Run).map(drop).map_err(said)
}

/// The log's last line there from `last` on that a pass's own writes (`wrote`) made, read a page at a time, and
/// whether that is the log's end (no line past it).
fn past_own(app: &mut dyn Driver, mut last: i64, wrote: &[i64]) -> Result<(i64, bool), String> {
    let wrote: HashSet<i64> = wrote.iter().copied().collect();
    loop {
        let page = few(app, &format!("SELECT n, id FROM _hc_changes WHERE n > ? ORDER BY n LIMIT {}", crate::appdata::MAX_ROWS), &[json!(last)])?;
        for r in &page {
            match (r["n"].as_i64(), r["id"].as_i64().filter(|id| wrote.contains(id))) {
                (Some(n), Some(_)) => last = n,
                _ => return Ok((last, false)),
            }
        }
        if page.len() < crate::appdata::MAX_ROWS {
            return Ok((last, true));
        }
    }
}

/// data.db's last look at the system's log (`own_seen`).
fn seen(data: &Connection) -> Result<i64, String> {
    Ok(setting(data, SEEN)?.and_then(|s| s.parse().ok()).unwrap_or(0))
}

/// Whether data.db holds back any row of the system's database (`own_held`).
fn holds(data: &Connection) -> Result<bool, String> {
    data.query_row("SELECT EXISTS (SELECT 1 FROM own_held)", [], |r| r.get(0)).map_err(db)
}

/// A batch data.db committed whose commit in the system's database may have been lost (`There::commit`: the two at
/// once), looked at before any other exchange: its records are listed (`own_sent`), with its token here and there.
/// The same token there: it is there, and the list goes. An older one: the commit there was lost, and its records go
/// back in the outbox, to be written there now. A newer one: a later batch committed there and not here. Unless the
/// same, `own_seen` goes back to the log's last line when the listed batch began (`own_base`): the numbers of lines a
/// lost commit took are given again there, and every line since is copied again (an equal row is left alone).
/// `there`: the token there, when the caller knows it already (`Known`).
fn resolve(data: &Connection, app: &mut dyn Driver, there: Option<i64>) -> Result<(), String> {
    if !sent(data)? {
        return Ok(());
    }
    let number = |v: Option<String>| v.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    let mine = number(setting(data, BATCH)?);
    let there = match there {
        Some(t) => t,
        None => batch_token(app)?,
    };
    if there != mine {
        if there < mine {
            data.execute("INSERT OR IGNORE INTO own_out(id) SELECT id FROM own_sent", []).map_err(db)?;
            eprintln!("{} 上一批运行的记录这里存下了，系统自己的数据库里没有存下：现在重新写过去。", crate::appdata::utc_now());
        }
        let base = number(setting(data, BASE)?);
        if number(setting(data, SEEN)?) > base {
            set(data, SEEN, &base.to_string())?;
        }
    }
    exec(data, "DELETE FROM own_sent", []).map(drop).map_err(db)
}

/// Whether data.db lists a batch's records not yet known to be in the system's database (`resolve`). A system moved
/// before there was a list has none.
fn sent(data: &Connection) -> Result<bool, String> {
    data.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'own_sent')", [], |r| r.get::<_, bool>(0))
        .map_err(db)
        .and_then(|made| match made {
            false => Ok(false),
            true => data.query_row("SELECT EXISTS (SELECT 1 FROM own_sent)", [], |r| r.get(0)).map_err(db),
        })
}

/// The token of the last batch the system's database committed (`_hc_batch`), 0 for none.
fn batch_token(app: &mut dyn Driver) -> Result<i64, String> {
    if few(app, "SELECT name FROM sqlite_master WHERE type = 'table' AND name = '_hc_batch'", &[])?.is_empty() {
        return Ok(0);
    }
    Ok(few(app, "SELECT coalesce(max(token), 0) AS t FROM _hc_batch", &[])?.first().and_then(|r| r["t"].as_i64()).unwrap_or(0))
}

/// The two ways the system's database is read, as its driver answers one statement with `appdata::MAX_ROWS` rows
/// and one more at most: `every` for a read whose length the data decides, a page at a time; `few` for one short by
/// its nature, refused should it not be.
///
/// Every row `sql` reads (it ends `WHERE … <key> >= ? ORDER BY <key>`, `key` an integer), from `key` = `from` on.
/// Every page in one transaction there, so no row moves from one page to another between two reads: the caller's,
/// or one of its own.
fn every(app: &mut dyn Driver, sql: &str, key: &str, from: i64) -> Result<Vec<Value>, String> {
    let mut out = vec![];
    each(app, sql, key, from, &mut |page| out.extend(page))?;
    Ok(out)
}

/// `every`, each page handed to `take` as it is read, and not kept.
fn each(app: &mut dyn Driver, sql: &str, key: &str, from: i64, take: &mut dyn FnMut(Vec<Value>)) -> Result<(), String> {
    let own = !app.in_transaction();
    if own {
        app.begin(Begin::Read).map_err(said)?;
    }
    let read = (|| {
        let mut from = Some(from);
        while let Some(at) = from {
            let page = few(app, &format!("{sql} LIMIT {}", crate::appdata::MAX_ROWS), &[json!(at)])?;
            from = match page.len() < crate::appdata::MAX_ROWS {
                true => None,
                false => match page.last().and_then(|r| r[key].as_i64()) {
                    Some(k) => k.checked_add(1),
                    None => return Err(format!("系统自己的数据库答的一页没有 {key}，读不到下一页：{sql}")),
                },
            };
            take(page);
        }
        Ok(())
    })();
    if own {
        app.rollback();
    }
    read
}

/// The rows of `sql`, a read short by its nature (an aggregate, one id, a `LIMIT`; see `every`).
fn few(app: &mut dyn Driver, sql: &str, args: &[Value]) -> Result<Vec<Value>, String> {
    match app.run(sql, args, Want::All).map_err(said)?.0 {
        Value::Array(rows) if rows.len() > crate::appdata::MAX_ROWS => {
            Err(format!("系统自己的数据库对一句查询答了超过 {} 行，读不全，这次没有做：{sql}", crate::appdata::MAX_ROWS))
        }
        Value::Array(rows) => Ok(rows),
        other => Err(format!("系统自己的数据库答的不是一行一行的：{other}")),
    }
}

/// The last change the system's log holds.
pub fn logged(app: &mut dyn Driver) -> Result<i64, String> {
    Ok(few(app, "SELECT coalesce(max(n), 0) AS n FROM _hc_changes", &[])?.first().and_then(|r| r["n"].as_i64()).unwrap_or(0))
}

/// `logged`, in the same query, with whether a statement that reads there may write: through a function of the
/// database's own that may change data (Postgres: a volatile one that is no trigger's, in any schema but the
/// system's; MySQL: a stored function the connection's user can see, and so call). With none, a read changes no row,
/// and a run there reads the log after its statements that write only (`appdata::Own::sql`), asked with the log
/// after its first that reads. Any other kind of server: always.
pub fn logged_reads(app: &mut dyn Driver) -> Result<(i64, bool), String> {
    let fns = match app.kind() {
        "Postgres" => "EXISTS (SELECT 1 FROM pg_proc p JOIN pg_namespace s ON s.oid = p.pronamespace WHERE s.nspname NOT IN ('pg_catalog', 'information_schema') AND p.provolatile = 'v' AND p.prorettype NOT IN ('trigger'::regtype, 'event_trigger'::regtype))",
        "MySQL" => "EXISTS (SELECT 1 FROM information_schema.ROUTINES WHERE ROUTINE_TYPE = 'FUNCTION' AND ROUTINE_SCHEMA NOT IN ('mysql', 'sys', 'information_schema', 'performance_schema'))",
        _ => return logged(app).map(|n| (n, true)),
    };
    let row = few(app, &format!("SELECT coalesce((SELECT max(n) FROM _hc_changes), 0) AS n, {fns} AS fns"), &[])?;
    let row = row.first().cloned().unwrap_or_default();
    Ok((row["n"].as_i64().unwrap_or(0), row["fns"].as_bool().or_else(|| row["fns"].as_i64().map(|n| n != 0)).unwrap_or(true)))
}

/// Row `id` of `def`'s table there, in `columns` order; `None` when there is none.
fn row_of(app: &mut dyn Driver, def: &CollectionDef, id: i64) -> Result<Option<Vec<Value>>, NotPushed> {
    let sql = format!("SELECT * FROM {} WHERE id = ?", app.quote(&def.name));
    let rows = few(app, &sql, &[json!(id)]).map_err(failed)?;
    Ok(rows.first().map(|r| columns(def).iter().map(|c| r[*c].clone()).collect()))
}

/// The definitions of the collections the system's database holds, by name.
fn moved_defs(app: &mut dyn Driver) -> Result<BTreeMap<String, CollectionDef>, String> {
    if app.kind() != "SQLite" {
        return server::defs_there(app);
    }
    every(app, "SELECT rowid AS k, name, definition FROM _collections WHERE rowid >= ? ORDER BY rowid", "k", i64::MIN)?
        .iter()
        .map(|r| {
            let name = r["name"].as_str().unwrap_or_default().to_string();
            let def = serde_json::from_str(r["definition"].as_str().unwrap_or_default()).map_err(|e| format!("系统自己数据库里集合 {name} 的定义读不出来：{e}"))?;
            Ok((name, def))
        })
        .collect()
}

/// The live records data.db holds, as `owncoll::record` takes them: the live copy, `id`, and what each carries
/// beside its fields, as data.db keeps it (the times as it writes them). `which`: an SQL condition on `records`.
fn live(data: &Connection, which: &str, value: crate::db::Value) -> Result<Vec<(String, Value)>, String> {
    let sql = format!("SELECT id, collection, published, owner, slug, version, submitted_at, updated_at FROM records WHERE published IS NOT NULL AND {which} ORDER BY id");
    let mut st = data.prepare(&sql).map_err(db)?;
    let rows = st
        .query_map([value], |r| {
            let mut doc: Value = serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default();
            if !doc.is_object() {
                doc = json!({});
            }
            doc["id"] = json!(r.get::<_, i64>(0)?);
            doc["_owner"] = json!(r.get::<_, Option<i64>>(3)?);
            doc["_slug"] = json!(r.get::<_, Option<String>>(4)?);
            doc["_version"] = json!(r.get::<_, i64>(5)?);
            doc["_submitted_at"] = json!(r.get::<_, Option<String>>(6)?);
            doc["_updated_at"] = json!(r.get::<_, Option<String>>(7)?);
            Ok((r.get::<_, String>(1)?, doc))
        })
        .map_err(db)?;
    rows.collect::<Result<_, _>>().map_err(db)
}

/// Most live records, and about the most bytes of them, a move to a server and back holds at once (`live_pieces`):
/// a piece ends at the record that passes the bytes.
const PIECE: usize = 4_096;
const PIECE_BYTES: usize = 4 << 20;

/// Collection `collection`'s live records, as `live` reads them, handed to `take` a piece at a time (`PIECE`,
/// `PIECE_BYTES`), by id: never the collection whole.
fn live_pieces(data: &Connection, collection: &str, take: &mut dyn FnMut(Vec<(String, Value)>) -> Result<(), String>) -> Result<(), String> {
    let mut after = 0i64;
    loop {
        // The next `PIECE` ids, cut where the bytes before a record reach `PIECE_BYTES`.
        let which = format!(
            "id IN (SELECT id FROM (SELECT id, sum(n) OVER (ORDER BY id) - n AS before FROM (SELECT id, length(CAST(published AS BLOB)) AS n FROM records WHERE published IS NOT NULL AND collection = ?1 AND id > {after} ORDER BY id LIMIT {PIECE})) WHERE before < {PIECE_BYTES})"
        );
        let piece = live(data, &which, crate::db::Value::Text(collection.to_string()))?;
        let Some(last) = piece.last().and_then(|(_, r)| r["id"].as_i64()) else { return Ok(()) };
        after = last;
        take(piece)?;
    }
}

/// The ids of collection `collection`'s live records past `after`, up to `upto` when given.
fn live_ids(data: &Connection, collection: &str, after: i64, upto: Option<i64>) -> Result<Vec<i64>, String> {
    let mut st = data.prepare("SELECT id FROM records WHERE published IS NOT NULL AND collection = ?1 AND id > ?2 AND id <= ?3 ORDER BY id").map_err(db)?;
    let rows = st.query_map(params![collection, after, upto.unwrap_or(i64::MAX)], |r| r.get(0)).map_err(db)?;
    rows.collect::<Result<_, _>>().map_err(db)
}

/// Writes record `id` as data.db has it to the system's database: its row, or none when it is no longer live.
fn write_out(data: &Connection, app: &mut dyn Driver, defs: &BTreeMap<String, CollectionDef>, id: i64) -> Result<(), NotPushed> {
    let out = out_of(data, defs, id, None)?;
    // Another collection's row there that is held under this id (`copy_in`: another program's, never live) is not
    // this record's.
    let mut held = |tbl: &str, id: i64| data.query_row("SELECT EXISTS (SELECT 1 FROM own_held WHERE tbl = ?1 AND id = ?2)", params![tbl, id], |r| r.get::<_, bool>(0)).map_err(|e| failed(db(e)));
    write_away(app, &out, &|t| defs.contains_key(t), &mut held)
}

/// A record's write there, as data.db has it (`out_of`), made by `write_away`.
struct Out {
    id: i64,
    /// Past data.db's highest id when the batch looked (`Known::fresh`): no row there but in its own collection's
    /// table, so the log is not asked.
    fresh: bool,
    /// Live: its collection, the statement that writes its row (`upsert`), and the row.
    now: Option<(String, String, Vec<Value>)>,
    /// Not live: its collection here, if it is still a record.
    here: Option<String>,
}

/// Record `id`'s write there, read from data.db. `quick`, in a quick pass: data.db's highest id when the batch
/// looked (`Known::fresh`), past which a record has no row there but in its own collection's table, which its row
/// here names, deleted or not (only a release that deletes a collection deletes rows of `records`); and the batch's
/// statements that write a record.
fn out_of(data: &Connection, defs: &BTreeMap<String, CollectionDef>, id: i64, quick: Option<(i64, &mut HashMap<String, String>)>) -> Result<Out, NotPushed> {
    let now = live(data, "id = ?1", crate::db::Value::Integer(id)).map_err(failed)?.pop();
    let here: Option<String> = match &now {
        Some(_) => None,
        None => data.query_row("SELECT collection FROM records WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(|e| failed(db(e)))?,
    };
    let fresh = quick.as_ref().is_some_and(|(fresh, _)| id > *fresh);
    let now = match now {
        None => None,
        Some((collection, rec)) => {
            let Some(def) = defs.get(&collection) else {
                return Err(failed(format!("集合 {collection} 还不在系统自己的数据库里：这次的改动没有存下。")));
            };
            let text = match quick {
                Some((_, upserts)) => upserts.entry(collection.clone()).or_insert_with(|| upsert(def)).clone(),
                None => upsert(def),
            };
            Some((collection, text, cells(def, &rec)))
        }
    };
    Ok(Out { id, fresh, now, here })
}

/// Record `out.id` written there (`out_of`): its row over the one with its id, or none, and the row with its id in
/// any other collection's table (one of `names`) taken away, unless `held` says that row is held back here.
fn write_away(app: &mut dyn Driver, out: &Out, names: &dyn Fn(&str) -> bool, held: &mut dyn FnMut(&str, i64) -> Result<bool, NotPushed>) -> Result<(), NotPushed> {
    let (q, id) = (|n: &str| Kind::Sqlite.quote(n), out.id);
    // Where the id may be there: wherever the log has seen it, and its collection here (a row that came over at the
    // move and was never changed since is not in the log).
    // One row a table at most (`_hc_changes_row`): `few`.
    let mut there: Vec<String> = match out.fresh {
        true => vec![],
        false => few(app, "SELECT DISTINCT tbl FROM _hc_changes WHERE id = ?", &[json!(id)]).map_err(failed)?.iter().filter_map(|r| r["tbl"].as_str().map(String::from)).collect(),
    };
    let here = out.now.as_ref().map(|(c, _, _)| c).or(out.here.as_ref());
    if let Some(c) = here.filter(|c| !there.contains(c)) {
        there.push(c.clone());
    }
    for tbl in there.iter().filter(|t| names(t) && out.now.as_ref().is_none_or(|(c, _, _)| c != *t)) {
        if held(tbl, id)? {
            continue;
        }
        if !few(app, &format!("SELECT id FROM {} WHERE id = ?", q(tbl)), &[json!(id)]).map_err(failed)?.is_empty() {
            if out.now.is_some() {
                return Err(failed(format!("系统自己的数据库里，集合 {tbl} 已经有一条编号 {id} 的记录（别的程序写的）：这次的改动没有存下。")));
            }
            app.run(&format!("DELETE FROM {} WHERE id = ?", q(tbl)), &[json!(id)], Want::Run).map_err(|e| failed(said(e)))?;
        }
    }
    let Some((_, text, cells)) = &out.now else { return Ok(()) };
    app.run(text, cells, Want::Run).map(drop).map_err(|e| failed(format!("系统自己的数据库没有收下这次的改动：{}", e.said)))
}

/// Copies record `id` of `def`'s collection as the system's database has it (`row`, in `columns` order; `None`:
/// gone there) into data.db. The fields and `_i18n` / `_page` go into the live copy over what it had, so keys the
/// definition no longer declares stay; a row equal to what data.db has is left alone. What goes live is the row as
/// a function's write of it would be (`fit`): when that cleaned it, true, and it is to be written back there. A row
/// that cannot go live (`fit`), or whose id another collection's record or a draft has here, is held back
/// (`own_held`, listed on the publish page): what data.db had of it stays live. A row gone there takes its record off
/// the site, whatever here points at it: the system's database is what is live, and a pointer then names nothing (a
/// release that touches the pointing record is refused, naming both).
fn copy_in(data: &Connection, def: &CollectionDef, id: i64, row: Option<&[Value]>) -> Result<bool, String> {
    let here: Option<(String, Option<String>, Option<String>, i64)> = data
        .query_row("SELECT collection, published, draft, version FROM records WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()
        .map_err(db)?;
    let Some(row) = row else {
        // Only this collection's record leaves the site: a row with the id of another's was held, never live.
        if here.as_ref().is_some_and(|(c, p, ..)| *c == def.name && p.is_some()) {
            data.execute("UPDATE records SET published = NULL, updated_at = datetime('now') WHERE id = ?1", [id]).map_err(db)?;
            crate::media::note_uses(data, id, None)?;
        }
        unhold(data, def, id)?;
        return Ok(false);
    };
    let theirs = record(def, row);
    match &here {
        Some((c, ..)) if *c != def.name => return hold(data, def, id, &format!("这里编号 {id} 是别的集合的记录"), false),
        // A draft's id, taken there by a row that is not that draft: never made one record with the draft, whose
        // release would write over it. Levelling keeps apart only the ids each side gives by itself (`new_id`); the
        // draft's own row is what a release of this environment stopped between its two commits left (`replay`).
        Some((_, None, Some(draft), version)) if !drafted(def, draft, &theirs) => {
            let why = match version {
                0 => format!("这里编号 {id} 是一条还没发布的草稿：先在那边给那一行换个编号或者删掉"),
                // Live here once: deleted there, and added there again under its own id.
                _ => format!("这是这里的记录 {id}，在那边删掉以后又加了回来，可这里它还有没发布的草稿：丢掉这条草稿，那一行就回到网站上"),
            };
            return hold(data, def, id, &why, true);
        }
        _ => {}
    }
    // A row that holds the record's draft is that release's (above): what the admin wrote, not another program's.
    let own = here.as_ref().and_then(|(_, _, d, _)| d.as_deref()).is_some_and(|d| drafted(def, d, &theirs));
    let mine = live(data, "id = ?1", crate::db::Value::Integer(id))?.pop();
    if mine.as_ref().is_some_and(|(_, m)| record(def, &cells(def, m)) == theirs) {
        return unhold(data, def, id).map(|()| false);
    }
    let mut doc = match here.and_then(|(_, p, ..)| p).and_then(|p| serde_json::from_str::<Value>(&p).ok()) {
        Some(Value::Object(o)) => o,
        _ => serde_json::Map::new(),
    };
    for f in &def.fields {
        match &theirs[&f.name] {
            // Left out of a record new here, a field with a default gets it (`fit`). A record here whose live copy
            // has no key of such a field (put back from a version older than the field: a restore fills no default)
            // reads the default; a NULL there is kept as one.
            Value::Null if !doc.contains_key(&f.name) && (f.default.is_none() || mine.is_none()) => {}
            v => drop(doc.insert(f.name.clone(), v.clone())),
        }
    }
    for k in [crate::langs::KEY, crate::canvas::PAGE] {
        match theirs.get(k) {
            Some(v) => drop(doc.insert(k.to_string(), v.clone())),
            None => drop(doc.remove(k)),
        }
    }
    let doc = Value::Object(doc);
    let (doc, cleaned) = match fit(data, def, id, &doc, &theirs, mine.as_ref().map(|(_, m)| m), own) {
        // A time set to NULL there is written back too, as data.db gives it.
        Ok(fitted) => {
            let cleaned = fitted != doc || theirs["_updated_at"].is_null();
            (fitted, cleaned)
        }
        Err(why) => return hold(data, def, id, &why, false),
    };
    let text = doc.to_string();
    let (owner, slug, at, updated) = (theirs["_owner"].as_i64(), theirs["_slug"].as_str(), theirs["_submitted_at"].as_str(), theirs["_updated_at"].as_str());
    data.execute(
        "INSERT INTO records(id, collection, published, owner, slug, submitted_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, coalesce(?7, datetime('now'))) \
         ON CONFLICT(id) DO UPDATE SET published = excluded.published, owner = excluded.owner, slug = excluded.slug, submitted_at = excluded.submitted_at, \
         updated_at = excluded.updated_at",
        params![id, def.name, text, owner, slug, at, updated],
    )
    .map_err(db)?;
    // As the system's database numbers it: data.db's own trigger raised it as the live copy changed. One more when
    // it was cleaned, as the cleaned row is written back there with it.
    let version = theirs["_version"].as_i64().unwrap_or(0) + i64::from(cleaned);
    data.execute("UPDATE records SET version = ?2 WHERE id = ?1", params![id, version]).map_err(db)?;
    unhold(data, def, id)?;
    crate::media::note_uses(data, id, Some(&text))?;
    Ok(cleaned)
}

/// The first record that reads differently in `here` and `there` (a collection's live records, as `record` gives
/// them), and the first of its columns that does (`columns`: the fields first), with both values.
fn differs(def: &CollectionDef, here: &[Value], there: &[Value]) -> String {
    let by_id = |rows: &[Value]| rows.iter().map(|r| (r["id"].as_i64().unwrap_or_default(), r.clone())).collect::<BTreeMap<_, _>>();
    let (here, there) = (by_id(here), by_id(there));
    let short = |v: Option<&Value>| {
        let s = v.map_or("没有".to_string(), Value::to_string);
        match s.chars().count() > 60 {
            true => format!("{}…", s.chars().take(60).collect::<String>()),
            false => s,
        }
    };
    let ids: std::collections::BTreeSet<i64> = here.keys().chain(there.keys()).copied().collect();
    ids.into_iter()
        .find_map(|id| match (here.get(&id), there.get(&id)) {
            (Some(_), None) => Some(format!("记录 {id} 只在这里有")),
            (None, Some(_)) => Some(format!("记录 {id} 只在那边有")),
            (Some(a), Some(b)) => columns(def).into_iter().find(|k| a.get(*k) != b.get(*k)).map(|k| format!("记录 {id} 的 {k}：这里是 {}，那边是 {}", short(a.get(k)), short(b.get(k)))),
            (None, None) => None,
        })
        .unwrap_or_default()
}

/// Whether row `theirs` holds the fields draft `draft` holds: the draft's own row, not another program's.
fn drafted(def: &CollectionDef, draft: &str, theirs: &Value) -> bool {
    let Ok(draft) = serde_json::from_str::<Value>(draft) else { return false };
    let mine = record(def, &cells(def, &draft));
    def.fields.iter().all(|f| mine.get(&f.name) == theirs.get(&f.name))
}

/// What a row another program wrote there goes live as (`Ok`), as a function's write of it would: a record new here
/// with the defaults of the fields it leaves out (`schema::fill_defaults`); its fields as the definition takes them
/// (`schema::normalize`: types, options, required fields; rich text and translations sanitised); rich text the row
/// changed with nothing a write from the site keeps out either (`access::clean`: pictures), while rich text it left
/// as data.db has it keeps the admin's pictures, as does a row that holds the record's draft (`own`: a release's of
/// this environment); every record a relation names live here; a slug that is one and no other record's; an id a
/// script holds exactly. Why it cannot (`Err`). Who owns a file it names is not asked: no member wrote it.
fn fit(data: &Connection, def: &CollectionDef, id: i64, doc: &Value, theirs: &Value, mine: Option<&Value>, own: bool) -> Result<Value, String> {
    let said = |e: String| e.trim_end_matches('。').to_string();
    // A row new here only: a record made here whose id passed the top (the next ids after a row taken just under it)
    // is this harness's own, and a change there to it is copied in as any other.
    if id > TOP_ID && mine.is_none() {
        // ponytail: SQLite's own next id for that table stays past it once the row is gone; said, not put back.
        return Err(format!("编号 {id} 太大：这里只收 {TOP_ID}（2^52）以内的编号，免得一行就把以后的编号都推到网页里的脚本存不准的地方；那边这张表以后自己给的编号也会比它大（删掉这一行也一样），要在那边把 sqlite_sequence 里这张表的数改小"));
    }
    let doc = match mine {
        None => crate::schema::fill_defaults(def, doc.clone()).map_err(said)?,
        Some(_) => doc.clone(),
    };
    let mut fit = crate::schema::normalize(def, &doc, &json!({})).map_err(said)?;
    if !own {
        let site = crate::access::clean(def, fit.clone());
        for f in def.fields.iter().filter(|f| mine.is_none_or(|m| m.get(&f.name) != theirs.get(&f.name))) {
            if let Some(v) = site.get(&f.name) {
                fit[&f.name] = v.clone();
            }
        }
    }
    crate::access::check_live_relations(data, def, &fit).map_err(said)?;
    let Some(slug) = theirs["_slug"].as_str().filter(|s| mine.is_none_or(|m| m["_slug"].as_str() != Some(*s))) else { return Ok(fit) };
    crate::routes::check_slug(slug).map_err(said)?;
    match data.query_row(crate::routes::TAKEN_SQL, params![def.name, id, slug], |r| r.get::<_, bool>(0)).map_err(db)? {
        false => Ok(fit),
        true => Err(format!("网址名“{slug}”已经有别的记录在用")),
    }
}

/// Row `id` of `def`'s table held back from the live site, and why; said in the server's log when it is new or the
/// reason changed.
/// `draft`: its id is a draft's here (`copy_in`), which is not published over it.
fn hold(data: &Connection, def: &CollectionDef, id: i64, why: &str, draft: bool) -> Result<bool, String> {
    // Its id is given to no record made here (a visitor's form, `db.create`), which would be written over it there.
    if id <= TOP_ID {
        keep_ids(data, id)?;
    }
    let noted = data
        .execute(
            "INSERT INTO own_held(tbl, id, why, draft) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(tbl, id) DO UPDATE SET why = excluded.why, draft = excluded.draft WHERE why IS NOT excluded.why",
            params![def.name, id, why, i64::from(draft)],
        )
        .map_err(db)?;
    if noted > 0 {
        eprintln!("{} 系统自己的数据库里集合 {} 的记录 {id} 没有放到网站上：{why}。", crate::appdata::utc_now(), def.name);
    }
    Ok(false)
}

fn unhold(data: &Connection, def: &CollectionDef, id: i64) -> Result<(), String> {
    data.execute("DELETE FROM own_held WHERE tbl = ?1 AND id = ?2", params![def.name, id]).map(drop).map_err(db)
}

/// The rows of the system's database held back from the live site (`copy_in`), with why: for the publish page.
/// None for a system whose content is in data.db.
/// The first 200, and how many there are.
pub fn held(data: &Connection) -> Result<(Vec<Value>, i64), String> {
    if !is_moved(data)? {
        return Ok((vec![], 0));
    }
    let all: i64 = data.query_row("SELECT count(*) FROM own_held", [], |r| r.get(0)).map_err(db)?;
    let mut st = data.prepare("SELECT tbl, id, why FROM own_held ORDER BY tbl, id LIMIT 200").map_err(db)?;
    let rows = st.query_map([], |r| Ok(json!({ "collection": r.get::<_, String>(0)?, "id": r.get::<_, i64>(1)?, "why": r.get::<_, String>(2)? }))).map_err(db)?;
    Ok((rows.collect::<Result<_, _>>().map_err(db)?, all))
}

/// A system made new (`systems::create_with`, a new data folder's `site` in `store::open_environment_as`): its
/// content in its own database from its first moment, by `move_in`'s move with nothing to rehearse on, SQLite or a
/// server. Whether it is there: not when the server does not answer or refuses the harness's triggers (said in the
/// log; `move-content` moves it later). On a system already moved, nothing (a new folder started again after a
/// stop); on one that holds a collection or a record already, nothing either: it was there before (a folder whose
/// ledger is gone), and is not converted.
pub fn start(data: &Connection, home: &std::path::Path, name: &str) -> Result<bool, String> {
    let Ok(kind) = kind_named(name) else { return Ok(false) };
    if is_moved(data)? {
        return Ok(true);
    }
    let held = data.query_row("SELECT EXISTS(SELECT 1 FROM collections) OR EXISTS(SELECT 1 FROM records)", [], |r| r.get::<_, bool>(0)).map_err(db)?;
    if held {
        return Ok(false);
    }
    // A server's: the move there (`server::move_in`) on a connection of its own, its limits gone with it. One that does
    // not answer now, or refuses the harness's triggers: the content stays in data.db, as a system made before keeps
    // it, until `move-content` moves it; why, in the server's log.
    let opened = open(home, name, LONG).and_then(|mut app| match kind {
        Kind::Sqlite => Ok(app),
        _ => server::triggers_allowed(&mut *app).map(|()| app),
    });
    let mut app = match opened {
        Ok(app) => app,
        Err(e) if kind != Kind::Sqlite => {
            eprintln!("{} 系统“{name}”的内容先放在 harness 这里，没有放进它自己的数据库（{e}）：好了以后用 cms-harness move-content {name} 搬过去。", crate::appdata::utc_now());
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    match kind {
        Kind::Sqlite => fill(data, &mut *app, name)?,
        _ => server::move_in(data, &mut *app, name)?,
    };
    Ok(true)
}

/// `cms-harness move-content <system>`: the system's live collections go into tables of its own database, which is
/// what is live from then on. Rehearsed first on copies of both databases in a folder of its own; then done.
pub fn move_in(sys: &crate::System) -> Result<String, String> {
    let kind = kind_named(&sys.name)?;
    sweep(&sys.home);
    let data = sys.conn();
    let place = crate::store::system_file(&sys.home, &sys.name);
    let canonical = |p: &std::path::Path| std::fs::canonicalize(p).ok();
    if data.path().and_then(|p| canonical(std::path::Path::new(p))).is_none_or(|p| Some(p) != canonical(&place)) {
        return Err(format!("系统“{}”的数据不在 {}：没有搬。", sys.name, place.display()));
    }
    if is_moved(&data)? {
        return Err(format!("系统“{}”的内容已经在它自己的数据库里了。", sys.name));
    }
    // A server: no rehearsal (there is no copy of its database to try on), on a connection of its own, never one of
    // the system's pool, whose next run would find the move's limits on it (`server::limits`).
    if kind != Kind::Sqlite {
        let (collections, records) = server::move_in(&data, &mut *open(&sys.home, &sys.name, LONG)?, &sys.name)?;
        return Ok(format!("系统“{}”的 {collections} 个集合、{records} 条线上记录搬进了它自己的数据库（{}，在服务器上：没有副本可以先试，没搬成时什么都不留下）：从现在起那里的表是线上的内容。", sys.name, crate::appdata::kind(&sys.name)));
    }
    let dir = sys.home.join(format!(".move-content-{:08x}", rand::random::<u32>()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("建不了试搬用的文件夹：{e}"))?;
    let tried = (|| {
        let (data_copy, app_copy) = (dir.join("data.db"), dir.join("app.db"));
        crate::backup::save_db(&data, &data_copy)?;
        crate::appdata::copy(&sys.home, &sys.name, &app_copy)?;
        let copy = rehearsed(&data_copy)?;
        let mut app = crate::owndb::Sqlite::new(crate::appdata::open_file(&app_copy, &sys.name)?);
        fill(&copy, &mut app, &sys.name)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    let tried = tried.map_err(|e| format!("先在副本上试搬，没有成功，什么都没有动：{}", in_time(e, "搬")))?;
    let mut app = open(&sys.home, &sys.name, LONG)?;
    let done = fill(&data, &mut *app, &sys.name).map_err(|e| in_time(e, "搬"))?;
    if done != tried {
        eprintln!("{} 系统 {}：试搬是 {tried:?}，真搬是 {done:?}（之间有别的程序写了）。", crate::appdata::utc_now(), sys.name);
    }
    Ok(format!("系统“{}”的 {} 个集合、{} 条线上记录搬进了它自己的数据库（先在副本上试过）：从现在起那里的表是线上的内容。", sys.name, done.0, done.1))
}

/// The rehearsal's copy of data.db, with the functions the search index's triggers call (`search::register`), as
/// every connection that writes there has: a record copied in from the system's database runs them.
fn rehearsed(data_copy: &std::path::Path) -> Result<Connection, String> {
    let copy = crate::store::connect(&data_copy.to_string_lossy()).map_err(db)?;
    crate::search::register(&copy).map_err(db)?;
    Ok(copy)
}

/// The move's and the move back's own words for the write lock of the system's database not had in `LONG` (another
/// program writing there), instead of a function run's.
fn in_time(e: String, what: &str) -> String {
    e.replace(
        "一直被别的运行占着写，等到这次运行的时间用完也没轮到，这次运行的改动全部撤回了：请再试一次。",
        &format!("一直被别的程序占着写，{what}内容等它的写锁等了 {} 秒也没等到：什么都没有动，稍后再{what}。", long().as_secs_f64()),
    )
}

/// The move itself, on `data` and `app`: one transaction in the system's database (tables, rows, indexes, triggers,
/// the log, `_collections`), committed, then data.db's in one. How many collections and records it moved.
///
/// data.db's write lock is taken first, before anything is read there, and held until `content_home` is set: a
/// server beside the command (another process) cannot commit a write between the rows read and the move, which
/// would then be in data.db alone. Its writers wait, or are told the database is busy, while the move runs. The
/// same order as `push` and `caught_up`: data.db, then the system's database.
fn fill(data: &Connection, app: &mut dyn Driver, name: &str) -> Result<(usize, usize), String> {
    let q = |n: &str| Kind::Sqlite.quote(n);
    // A system's connection begins its outermost savepoint with the write lock (`Connection::wait_for_writers`).
    let tx = data.savepoint("hc_own_move").map_err(db)?;
    if is_moved(data)? {
        return Err(format!("系统“{name}”的内容已经在它自己的数据库里了。"));
    }
    app.stop_at(Some(Instant::now() + long()));
    app.begin(Begin::Write).map_err(said)?;
    // No time limit once it has the lock: a big collection takes what it takes.
    app.stop_at(None);
    let done = (|| {
        leftovers(data, app)?;
        let defs = crate::changes::live_defs(data)?;
        let tables = every(app, "SELECT rowid AS k, name FROM sqlite_master WHERE type = 'table' AND rowid >= ? ORDER BY rowid", "k", i64::MIN)?;
        let tables: HashSet<String> = tables.iter().filter_map(|t| t["name"].as_str().map(String::from)).collect();
        if let Some((taken, _)) = defs.iter().find(|(n, _)| tables.contains(n)) {
            return Err(format!("系统自己的数据库里已经有一张叫 {taken} 的表，和集合同名：没有搬。"));
        }
        app.batch(&format!("{};\n{CHANGES}\n{BATCH_TABLE}", definitions_table(Kind::Sqlite))).map_err(said)?;
        let top = top(data)?;
        // The numbers data.db gives next set aside there, as each pass does (`reserve`): another program's rows are
        // numbered past them from the first moment, so a run's create, numbered here alone, never takes one of theirs.
        let next = top.saturating_add(RESERVE).min(TOP_ID);
        let (mut repeats, mut moved) = (vec![], 0);
        for (cname, def) in &defs {
            let made = create(Kind::Sqlite, def);
            app.batch(&made[0]).map_err(said)?;
            let cols = columns(def);
            let insert = format!("INSERT INTO {}({}) VALUES ({})", q(cname), cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", "), vec!["?"; cols.len()].join(", "));
            let records = live(data, "collection = ?1", crate::db::Value::Text(cname.clone()))?;
            for (_, rec) in &records {
                app.run(&insert, &cells(def, rec), Want::Run).map_err(|e| format!("集合 {cname} 的记录 {} 搬不进去：{}", rec["id"], e.said))?;
            }
            moved += records.len();
            repeats.extend(self::repeats(app, def)?);
            if repeats.is_empty() {
                app.batch(&made[1..].join(";\n")).map_err(said)?;
            }
            app.batch(&log_triggers(def)).map_err(said)?;
            app.run("INSERT INTO _collections(name, definition) VALUES (?, ?)", &[json!(cname), json!(json!(def).to_string())], Want::Run).map_err(said)?;
            app.run("DELETE FROM sqlite_sequence WHERE name = ?", &[json!(cname)], Want::Run).map_err(said)?;
            app.run("INSERT INTO sqlite_sequence(name, seq) VALUES (?, ?)", &[json!(cname), json!(next)], Want::Run).map_err(said)?;
            // Every row back as it went in.
            let rows = every(app, &format!("SELECT * FROM {} WHERE id >= ? ORDER BY id", q(cname)), "id", i64::MIN)?;
            let there: Vec<Value> = rows.iter().map(|r| record(def, &cols.iter().map(|c| r[*c].clone()).collect::<Vec<_>>())).collect();
            let here: Vec<Value> = records.iter().map(|(_, r)| record(def, &cells(def, r))).collect();
            if there != here {
                return Err(format!("集合 {cname} 搬进去以后读出来和原来的不一样（{}）：没有搬。", differs(def, &here, &there)));
            }
        }
        app.batch(DEFS_FIXED).map_err(said)?;
        if !repeats.is_empty() {
            return Err(format!("唯一的字段里有重复的值，搬进去以后数据库会拒绝它们：{}。先改掉重复的再搬。", repeats.join("；")));
        }
        Ok((defs.len(), moved, next))
    })();
    let (collections, records, next) = match done {
        Ok(done) => done,
        Err(e) => {
            app.rollback();
            return Err(e);
        }
    };
    held_for_test(data);
    app.commit().map_err(said)?;
    // data.db second: a stop before it leaves data.db as it was, and what the system's database has then is taken
    // away by the next move (`leftovers`).
    data.execute_batch(OUTBOX).map_err(db)?;
    set(data, HOME, name)?;
    set(data, SEEN, "0")?;
    set(data, RESERVED, &next.to_string())?;
    unset(data, LEFT)?;
    tx.release().map_err(db)?;
    Ok((collections, records))
}

/// The test of a write made while a move or a move back runs (`HC_TEST_OWNCOLL_HOLD`, a debug build): the move of the
/// real files (not the rehearsal's copies) waits here, its reads done and nothing committed, until that file is gone.
fn held_for_test(data: &Connection) {
    let Some(hold) = std::env::var_os("HC_TEST_OWNCOLL_HOLD").filter(|_| cfg!(debug_assertions)).map(PathBuf::from) else { return };
    if !data.path().is_some_and(|p| !p.contains(".move-content-")) {
        return;
    }
    let _ = std::fs::write(hold.with_extension("reached"), b"");
    let until = Instant::now() + Duration::from_secs(30);
    while hold.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The rehearsals' folders (`.move-content-*`, a copy of both databases each) that a stop left in the data folder
/// `home`: those an hour old, so a move another command is rehearsing now keeps its own.
fn sweep(home: &std::path::Path) {
    let old = |e: &std::fs::DirEntry| e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(3600)));
    for e in std::fs::read_dir(home).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(".move-content-") && old(&e) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// What a stopped move or move back left in the system's database, taken away when nothing changed there since: a
/// move that stopped between its two commits (nothing in the log yet), or a move back that did (the log as it was
/// then, `own_left`). Anything else is refused, so a write made since is never lost.
fn leftovers(data: &Connection, app: &mut dyn Driver) -> Result<(), String> {
    let there = few(app, "SELECT count(*) AS n FROM sqlite_master WHERE type = 'table' AND name IN ('_collections', '_hc_changes')", &[])?;
    match there.first().and_then(|r| r["n"].as_i64()) {
        Some(2) => {}
        Some(0) => return Ok(()),
        _ => return Err("系统自己的数据库里有一张 _collections 或 _hc_changes 表，不是 harness 搬内容时留下的那一对：没有搬。".into()),
    }
    let top = logged(app)?;
    let left: i64 = setting(data, LEFT)?.and_then(|s| s.parse().ok()).unwrap_or(0);
    if top != left {
        return Err("系统自己的数据库里还有上一次搬内容留下的集合表，之后又被改过：没有搬，免得丢掉那些改动。先看一下那几张表。".into());
    }
    drop_all(app)
}

/// Takes the collections' tables, their triggers, `_collections` and the log out of the system's database.
fn drop_all(app: &mut dyn Driver) -> Result<(), String> {
    let mut ddl: Vec<String> = names(app)?.iter().map(|n| format!("DROP TABLE IF EXISTS {}", Kind::Sqlite.quote(n))).collect();
    ddl.extend(["DROP TABLE _collections", "DROP TABLE _hc_changes", "DROP TABLE IF EXISTS _hc_releases", "DROP TABLE IF EXISTS _hc_batch"].map(String::from));
    app.batch(&ddl.join(";\n")).map_err(said)
}

/// `cms-harness move-content <system> --back`: what the system's database has that data.db lacks is copied in, and
/// what data.db has that it lacks is written there, then every live row is read back equal on both sides and data.db
/// is what is live again; then the collections' tables, `_collections` and the log leave the system's database.
/// Rehearsed first on copies of both databases, as the move is. The system's write lock is held from the copy to
/// the end, so no write there is lost between.
pub fn move_out(sys: &crate::System) -> Result<String, String> {
    sweep(&sys.home);
    let data = sys.conn();
    let Some((home, name, kind)) = place(&data)? else { return Err(format!("系统“{}”的内容本来就在 harness 这里。", sys.name)) };
    // A server: no rehearsal, on a connection of its own, as the move there (`move_in`).
    if kind != Kind::Sqlite {
        let count = server::move_back(&data, &mut *open(&home, &name, LONG)?)?;
        return Ok(format!("系统“{}”的内容（{count} 条线上记录）搬回了 harness（{}，在服务器上：没有副本可以先试）：系统自己数据库里的集合表已经拿掉。", sys.name, crate::appdata::kind(&sys.name)));
    }
    let dir = sys.home.join(format!(".move-content-{:08x}", rand::random::<u32>()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("建不了试搬用的文件夹：{e}"))?;
    let tried = (|| {
        let (data_copy, app_copy) = (dir.join("data.db"), dir.join("app.db"));
        crate::backup::save_db(&data, &data_copy)?;
        crate::appdata::copy(&sys.home, &sys.name, &app_copy)?;
        let copy = rehearsed(&data_copy)?;
        let mut app = crate::owndb::Sqlite::new(crate::appdata::open_file(&app_copy, &sys.name)?);
        back(&copy, &mut app)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    tried.map_err(|e| format!("先在副本上试着搬回，没有成功，什么都没有动：{}", in_time(e, "搬回")))?;
    let count = back(&data, &mut *open(&home, &name, LONG)?).map_err(|e| in_time(e, "搬回"))?;
    Ok(format!("系统“{}”的内容（{count} 条线上记录）搬回了 harness（先在副本上试过）：系统自己数据库里的集合表已经拿掉。", sys.name))
}

/// The move back itself, on `data` and `app`: data.db's transaction committed first, then the system's, which drops
/// the tables. How many live records data.db has.
fn back(data: &Connection, app: &mut dyn Driver) -> Result<i64, String> {
    // data.db's write lock first, as everywhere (`fill`).
    let tx = data.savepoint("hc_own_back").map_err(db)?;
    app.stop_at(Some(Instant::now() + long()));
    app.begin(Begin::Write).map_err(said)?;
    // No time limit once it has the lock, as the move (`fill`).
    app.stop_at(None);
    let done = (|| {
        // The log as it is before this writes there, which the write lock keeps: what it is again should the
        // commit there fail, and the next move then finds nothing changed since (`leftovers`).
        let left = logged(app)?.to_string();
        exchange(data, app, Both::Theirs, false, None).map_err(String::from)?;
        let (held, all) = held(data)?;
        if all > 0 {
            let some: Vec<String> = held.iter().take(3).map(|h| format!("集合 {} 的记录 {}：{}", h["collection"].as_str().unwrap_or_default(), h["id"], h["why"].as_str().unwrap_or_default())).collect();
            return Err(format!("系统自己的数据库里有 {all} 条记录没有放到网站上，先在那边改好再搬回（{}）。", some.join("；")));
        }
        // Every live row read back equal: what data.db has of each collection is what its table there has.
        for (cname, def) in &moved_defs(app)? {
            let rows = every(app, &format!("SELECT * FROM {} WHERE id >= ? ORDER BY id", Kind::Sqlite.quote(cname)), "id", i64::MIN)?;
            let there: Vec<Value> = rows.iter().map(|r| record(def, &columns(def).iter().map(|c| r[*c].clone()).collect::<Vec<_>>())).collect();
            let here: Vec<Value> = live(data, "collection = ?1", crate::db::Value::Text(cname.clone()))?.iter().map(|(_, r)| record(def, &cells(def, r))).collect();
            if there != here {
                return Err(format!("集合 {cname} 在这里和在系统自己的数据库里读出来不一样（{}）：没有搬回。", differs(def, &here, &there)));
            }
        }
        data.execute_batch(OUTBOX_GONE).map_err(db)?;
        unset(data, HOME)?;
        unset(data, SEEN)?;
        unset(data, RELEASE)?;
        unset(data, FAILED)?;
        unset(data, BATCH)?;
        unset(data, BASE)?;
        unset(data, RESERVED)?;
        set(data, LEFT, &left)?;
        let count: i64 = data.query_row("SELECT count(*) FROM records WHERE published IS NOT NULL", [], |r| r.get(0)).map_err(db)?;
        held_for_test(data);
        // data.db first: from here it is what is live.
        tx.release().map_err(db)?;
        Ok(count)
    })();
    let count = match done {
        Ok(count) => count,
        Err(e) => {
            app.rollback();
            return Err(e);
        }
    };
    // The test of a stop between the two commits of a move back (`HC_TEST_OWNCOLL_CRASH=back`, a debug build, the
    // real files and not the rehearsal's copies): data.db has the content, the system's database its tables still.
    if cfg!(debug_assertions) && std::env::var("HC_TEST_OWNCOLL_CRASH").is_ok_and(|v| v == "back") && data.path().is_some_and(|p| !p.contains(".move-content-")) {
        std::process::abort();
    }
    drop_all(app).and_then(|()| app.commit().map_err(said)).map_err(|e| format!("内容已经搬回 harness，可系统自己数据库里的集合表没能拿掉（下次搬进去之前会拿掉）：{e}"))?;
    // Nothing is left there to take away.
    unset(data, LEFT)?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use crate::appdata::MAX_ROWS;
    use crate::owndb::{Begin, Driver};

    /// A read of more rows than the driver answers to one statement: `few` refuses it rather than use the rows it
    /// got, `every` reads them all.
    #[test]
    fn a_short_read_that_is_not_short_is_refused_and_a_long_one_is_read_whole() {
        let mut app = crate::owndb::Sqlite::new(crate::db::Connection::open_in_memory().unwrap());
        let many = format!("WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < {}) SELECT x FROM c", MAX_ROWS + 1);
        let refused = super::few(&mut app, &many, &[]).unwrap_err();
        assert!(refused.contains("读不全"), "{refused}");
        assert_eq!(super::few(&mut app, &format!("{many} LIMIT {MAX_ROWS}"), &[]).unwrap().len(), MAX_ROWS);
        let all = super::every(&mut app, &format!("SELECT x FROM ({many}) WHERE x >= ? ORDER BY x"), "x", 1).unwrap();
        assert_eq!(all.iter().map(|r| r["x"].as_i64().unwrap()).collect::<Vec<_>>(), (1..=MAX_ROWS as i64 + 1).collect::<Vec<_>>());
        // Its pages are read in one transaction: its own, ended after, or the one already open, left open.
        assert!(!app.in_transaction());
        app.begin(Begin::Write).unwrap();
        assert_eq!(super::every(&mut app, &format!("SELECT x FROM ({many}) WHERE x >= ? ORDER BY x"), "x", 1).unwrap().len(), MAX_ROWS + 1);
        assert!(app.in_transaction());
        app.rollback();
    }
}
