//! The bookkeeping of a system's content in a database on a server (Postgres, MySQL), the counterpart of the SQLite
//! statements in `moved`: the one counter every collection's record numbers come from (`_hc_ids`), the releases, the
//! last batch, the place, a row's numbers and versions on each collection table, the guard on `_collections`, and
//! the log of changed records with its reader and its sweep. Nothing here opens a database; nothing in the harness
//! calls it yet.
//!
//! **The log is a set, not an order.** `_hc_changes` keeps one line per record changed there, `(tbl, id)` its
//! primary key, stamped `n`: a fresh number at each change (a sequence on Postgres, a counter table on MySQL),
//! never an order, since a number is given at the write and not at the commit. data.db notes the stamp it copied
//! (`own_copied`); a pass copies every line whose stamp differs (`pass`), and the sweep takes away the lines whose
//! stamp is still the copied one (`sweep`). No writer waits for another because of it: an upsert on the primary
//! key locks only its own line (a unique secondary key would lock the gap before a line it found, on MySQL).
//!
//! **Who runs them.** Postgres: the functions run as their owner (`SECURITY DEFINER`, with a fixed `search_path`),
//! so another program's role takes a record number with nothing granted on the counter. MySQL: a trigger runs as its
//! definer already; with the binary log on (MySQL 8 by default), a user without SUPER makes no trigger unless the
//! server sets `log_bin_trust_function_creators` (ERROR 1419).
//!
//! **No lock between writers.** Nothing here makes one writer of a collection table wait for another's commit:
//! - Postgres: an id of its own raises the counter under an advisory lock let go at once, not at the commit
//!   (`setval` is not undone with a transaction, and two raises at the same time could otherwise lower it); let go
//!   too when the raise fails or is cancelled, as a session's lock outlives its transaction.
//! - MySQL: the counter is an AUTO_INCREMENT table, which InnoDB raises past an id written into it, at once. Its
//!   rows are not taken away in the trigger (a `DELETE` there would wait for every earlier inserter's commit): one
//!   row a number given, until the harness trims them, keeping the top row, which MySQL 5.7 counts its next number
//!   from at a restart.
//!
//! `open_defs` lets the harness write `_collections`: for the transaction (or, on MySQL, until set back). It is not a
//! lock: it only keeps another program from changing the definitions by mistake.

use super::super::{columns, Kind};
use super::TOP_ID;
use crate::db::Connection;
use crate::owndb::{Begin, Driver, Ends, Fail, Want};
use crate::schema::CollectionDef;
use serde_json::{json, Value};
use std::collections::HashMap;

/// What `_collections` refuses to anyone but the harness.
const FIXED: &str = "_collections 是 harness 搬内容时记下的集合定义，不能改";

/// Postgres's advisory lock key for raising `_hc_ids` (the bytes of "hc_ids").
const IDS_KEY: i64 = 0x68_63_5f_69_64_73;

/// The removal statements, as the place's comment says them on each kind.
fn removal_said(kind: Kind) -> &'static str {
    match kind {
        Kind::Postgres => "DROP FUNCTION _hc_before(), _hc_fixed(), _hc_log(), _hc_truncated() CASCADE; DROP TABLE _hc_releases, _hc_batch, _hc_place, _hc_changes; DROP SEQUENCE _hc_ids, _hc_n;",
        _ => "DROP TABLE _hc_releases, _hc_batch, _hc_place, _hc_ids, _hc_changes, _hc_n, and each trigger whose name begins _hc_ (DROP TRIGGER ...).",
    }
}

/// What makes the bookkeeping in a database of `kind` (a server's), before any collection table's triggers.
/// `schema`: Postgres's, where they are made (`current_schema()`), which its functions name as theirs.
pub fn bookkeeping(kind: Kind, schema: &str) -> Vec<String> {
    let note = format!("CMS Harness: which database this is to the harness. To stop the harness for good: {}", removal_said(kind));
    match kind {
        Kind::Sqlite => vec![],
        Kind::Postgres => {
            let path = format!("SECURITY DEFINER SET search_path = {}, pg_temp", Kind::Postgres.quote(schema));
            let (q, top) = (|n: &str| Kind::Postgres.quote(n), TOP_ID);
            // A row's content: every column but `id` and what the harness keeps beside the fields.
            let beside: Vec<String> = std::iter::once("id").chain(super::super::META.iter().copied().filter(|m| ![crate::langs::KEY, crate::canvas::PAGE].contains(m))).map(|m| format!("'{m}'")).collect();
            vec![
                "CREATE SEQUENCE _hc_ids".into(),
                "CREATE TABLE _hc_releases(harness text PRIMARY KEY, token text NOT NULL, actor text NOT NULL, note text NOT NULL, targets text NOT NULL, fingerprint text NOT NULL)".into(),
                "CREATE TABLE _hc_batch(k integer PRIMARY KEY CHECK (k = 1), token bigint NOT NULL)".into(),
                "CREATE TABLE _hc_place(k integer PRIMARY KEY CHECK (k = 1), token text NOT NULL)".into(),
                format!("COMMENT ON TABLE _hc_place IS '{}'", note.replace('\'', "''")),
                // A row added without an id takes the next; one with an id of its own (up to `TOP_ID`) raises the
                // counter past it. One added without `_updated_at` gets the time, as data.db writes it. Content
                // changed and `_version` left as it was: raised, as data.db's version moves.
                format!(
                    "CREATE FUNCTION _hc_before() RETURNS trigger LANGUAGE plpgsql {path} AS $$
BEGIN
  IF TG_OP = 'INSERT' THEN
    IF NEW.id IS NULL THEN
      NEW.id := nextval('_hc_ids');
    ELSIF NEW.id <= {top} AND NEW.id > (SELECT CASE WHEN is_called THEN last_value ELSE 0 END FROM _hc_ids) THEN
      BEGIN
        PERFORM pg_advisory_lock({IDS_KEY});
        IF NEW.id > (SELECT CASE WHEN is_called THEN last_value ELSE 0 END FROM _hc_ids) THEN
          PERFORM setval('_hc_ids', NEW.id);
        END IF;
        PERFORM pg_advisory_unlock({IDS_KEY});
      EXCEPTION WHEN OTHERS OR query_canceled THEN
        PERFORM pg_advisory_unlock({IDS_KEY});
        RAISE;
      END;
    END IF;
    IF NEW.{u} IS NULL THEN
      NEW.{u} := to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS');
    END IF;
  ELSIF NEW.{v} IS NOT DISTINCT FROM OLD.{v} AND (to_jsonb(NEW) - ARRAY[{beside}]) IS DISTINCT FROM (to_jsonb(OLD) - ARRAY[{beside}]) THEN
    NEW.{v} := OLD.{v} + 1;
  END IF;
  RETURN NEW;
END $$",
                    u = q("_updated_at"),
                    v = q("_version"),
                    beside = beside.join(", "),
                ),
                format!("CREATE FUNCTION _hc_fixed() RETURNS trigger LANGUAGE plpgsql {path} AS $$\nBEGIN\n  IF current_setting('hc.defs', true) IS DISTINCT FROM 'open' THEN\n    RAISE EXCEPTION '{FIXED}';\n  END IF;\n  RETURN NULL;\nEND $$"),
                "CREATE SEQUENCE _hc_n".into(),
                "CREATE TABLE _hc_changes(tbl text NOT NULL, id bigint NOT NULL, n bigint NOT NULL, PRIMARY KEY (tbl, id))".into(),
                // The record a row was before and is after, each stamped afresh: the old id of a row whose id
                // changed is a record gone. `NEW` is not read in a delete (unassigned on Postgres 10).
                format!(
                    "CREATE FUNCTION _hc_log() RETURNS trigger LANGUAGE plpgsql {path} AS $$
DECLARE
  k bigint := nextval('_hc_n');
BEGIN
  IF TG_OP <> 'INSERT' THEN
    INSERT INTO _hc_changes(tbl, id, n) VALUES (TG_TABLE_NAME, OLD.id, k) ON CONFLICT (tbl, id) DO UPDATE SET n = EXCLUDED.n;
  END IF;
  IF TG_OP = 'INSERT' THEN
    INSERT INTO _hc_changes(tbl, id, n) VALUES (TG_TABLE_NAME, NEW.id, k) ON CONFLICT (tbl, id) DO UPDATE SET n = EXCLUDED.n;
  ELSIF TG_OP = 'UPDATE' THEN
    IF NEW.id IS DISTINCT FROM OLD.id THEN
      INSERT INTO _hc_changes(tbl, id, n) VALUES (TG_TABLE_NAME, NEW.id, k) ON CONFLICT (tbl, id) DO UPDATE SET n = EXCLUDED.n;
    END IF;
  END IF;
  RETURN NULL;
END $$"
                ),
                // A table emptied at once (no row trigger fires): a line for the whole table, id 0.
                format!("CREATE FUNCTION _hc_truncated() RETURNS trigger LANGUAGE plpgsql {path} AS $$\nBEGIN\n  INSERT INTO _hc_changes(tbl, id, n) VALUES (TG_TABLE_NAME, 0, nextval('_hc_n')) ON CONFLICT (tbl, id) DO UPDATE SET n = EXCLUDED.n;\n  RETURN NULL;\nEND $$"),
            ]
        }
        Kind::Mysql => vec![
            "CREATE TABLE _hc_ids(n BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY)".into(),
            "CREATE TABLE _hc_releases(harness VARCHAR(191) PRIMARY KEY, token VARCHAR(64) NOT NULL, actor TEXT NOT NULL, note MEDIUMTEXT NOT NULL, targets MEDIUMTEXT NOT NULL, fingerprint VARCHAR(191) NOT NULL) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin".into(),
            "CREATE TABLE _hc_batch(k INT PRIMARY KEY, token BIGINT NOT NULL)".into(),
            format!("CREATE TABLE _hc_place(k INT PRIMARY KEY, token VARCHAR(64) NOT NULL) COMMENT='{}'", note.replace('\'', "''")),
            // The log's stamps: one row a stamp given, trimmed by the sweep down to the top row, which MySQL 5.7
            // counts its next number from at a restart.
            "CREATE TABLE _hc_n(n BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY)".into(),
            "CREATE TABLE _hc_changes(tbl VARCHAR(64) NOT NULL, id BIGINT NOT NULL, n BIGINT NOT NULL, PRIMARY KEY (tbl, id)) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin".into(),
        ],
    }
}

/// What makes the triggers of `def`'s table there (made by `owncoll::create`): record numbers, `_updated_at` and
/// `_version` before a write.
pub fn table(kind: Kind, def: &CollectionDef) -> Vec<String> {
    let q = |n: &str| kind.quote(n);
    let t = q(&def.name);
    match kind {
        Kind::Sqlite => vec![],
        // The log's triggers fire whatever `session_replication_role` says (a restore, a subscriber's apply):
        // only `DISABLE TRIGGER` stops them.
        Kind::Postgres => vec![
            format!("CREATE TRIGGER _hc_before BEFORE INSERT OR UPDATE ON {t} FOR EACH ROW EXECUTE PROCEDURE _hc_before()"),
            format!("CREATE TRIGGER _hc_log AFTER INSERT OR UPDATE OR DELETE ON {t} FOR EACH ROW EXECUTE PROCEDURE _hc_log()"),
            format!("ALTER TABLE {t} ENABLE ALWAYS TRIGGER _hc_log"),
            format!("CREATE TRIGGER _hc_truncated AFTER TRUNCATE ON {t} FOR EACH STATEMENT EXECUTE PROCEDURE _hc_truncated()"),
            format!("ALTER TABLE {t} ENABLE ALWAYS TRIGGER _hc_truncated"),
        ],
        Kind::Mysql => {
            let named = |what: &str| q(&format!("_hc_{what}_{}", def.name));
            let tbl = format!("'{}'", def.name.replace('\'', "''"));
            let content: Vec<String> = def.fields.iter().map(|f| f.name.as_str()).chain([crate::langs::KEY, crate::canvas::PAGE]).map(|c| format!("NEW.{c} <=> OLD.{c}", c = q(c))).collect();
            let (u, v) = (q("_updated_at"), q("_version"));
            vec![
                // A row added without an id (or with 0) takes the next; one with an id of its own, up to `TOP_ID`,
                // raises the counter past it (a number already there: nothing).
                format!(
                    "CREATE TRIGGER {} BEFORE INSERT ON {t} FOR EACH ROW BEGIN
  IF NEW.id IS NULL OR NEW.id = 0 THEN
    INSERT INTO _hc_ids() VALUES ();
    SET NEW.id = LAST_INSERT_ID();
  ELSEIF NEW.id <= {TOP_ID} THEN
    INSERT IGNORE INTO _hc_ids(n) VALUES (NEW.id);
  END IF;
  IF NEW.{u} IS NULL THEN
    SET NEW.{u} = DATE_FORMAT(UTC_TIMESTAMP(), '%Y-%m-%d %H:%i:%s');
  END IF;
END",
                    named("bi")
                ),
                format!(
                    "CREATE TRIGGER {} BEFORE UPDATE ON {t} FOR EACH ROW BEGIN
  IF NEW.{v} <=> OLD.{v} AND NOT ({content}) THEN
    SET NEW.{v} = OLD.{v} + 1;
  END IF;
END",
                    named("bu"),
                    content = content.join(" AND "),
                ),
                log(&named("ai"), &t, &tbl, &["NEW.id"]),
                log(&named("au"), &t, &tbl, &["OLD.id", "NEW.id"]),
                log(&named("ad"), &t, &tbl, &["OLD.id"]),
            ]
        }
    }
}

/// MySQL's trigger `name` on table `t` (`tbl` its name as a string) that stamps the lines of records `ids` (`NEW.id`,
/// `OLD.id`) afresh, after the write: one stamp for the row's change, both lines when its id changed.
fn log(name: &str, t: &str, tbl: &str, ids: &[&str]) -> String {
    let event = match ids {
        ["NEW.id"] => "INSERT",
        ["OLD.id"] => "DELETE",
        _ => "UPDATE",
    };
    let upsert = |id: &str| format!("INSERT INTO _hc_changes(tbl, id, n) VALUES ({tbl}, {id}, k) ON DUPLICATE KEY UPDATE n = k;");
    let lines = match ids {
        [old, new] => format!("{}\n  IF NOT ({new} <=> {old}) THEN\n    {}\n  END IF;", upsert(old), upsert(new)),
        [id] => upsert(id),
        _ => unreachable!("one or two ids"),
    };
    format!("CREATE TRIGGER {name} AFTER {event} ON {t} FOR EACH ROW BEGIN\n  DECLARE k BIGINT;\n  INSERT INTO _hc_n() VALUES ();\n  SET k = LAST_INSERT_ID();\n  {lines}\nEND")
}

/// The triggers that keep `_collections` as the harness wrote it (`open_defs` lets it).
pub fn fixed(kind: Kind) -> Vec<String> {
    match kind {
        Kind::Sqlite => vec![],
        Kind::Postgres => vec!["CREATE TRIGGER _hc_fixed BEFORE INSERT OR UPDATE OR DELETE ON _collections FOR EACH STATEMENT EXECUTE PROCEDURE _hc_fixed()".into()],
        Kind::Mysql => ["INSERT", "UPDATE", "DELETE"]
            .iter()
            .map(|on| format!("CREATE TRIGGER `_hc_collections_{}` BEFORE {on} ON _collections FOR EACH ROW BEGIN\n  IF @hc_defs IS NULL THEN\n    SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = '{FIXED}';\n  END IF;\nEND", on.to_lowercase()))
            .collect(),
    }
}

/// What lets the harness write `_collections` (`on`), and what ends that. Postgres: for the transaction.
pub fn open_defs(kind: Kind, on: bool) -> Option<&'static str> {
    match (kind, on) {
        (Kind::Sqlite, _) => None,
        (Kind::Postgres, true) => Some("SET LOCAL hc.defs = 'open'"),
        (Kind::Postgres, false) => Some("SET LOCAL hc.defs = ''"),
        (Kind::Mysql, true) => Some("SET @hc_defs = 1"),
        (Kind::Mysql, false) => Some("SET @hc_defs = NULL"),
    }
}

/// What takes every object of the bookkeeping away, the triggers on the collection tables `tables` and on
/// `_collections` included, and leaves those tables as they are.
pub fn removal(kind: Kind, tables: &[String]) -> Vec<String> {
    match kind {
        Kind::Sqlite => vec![],
        Kind::Postgres => vec![
            "DROP FUNCTION IF EXISTS _hc_before(), _hc_fixed(), _hc_log(), _hc_truncated() CASCADE".into(),
            "DROP TABLE IF EXISTS _hc_releases, _hc_batch, _hc_place, _hc_changes".into(),
            "DROP SEQUENCE IF EXISTS _hc_ids, _hc_n".into(),
        ],
        Kind::Mysql => {
            let mut out: Vec<String> = tables.iter().flat_map(|t| ["bi", "bu", "ai", "au", "ad"].map(|w| format!("DROP TRIGGER IF EXISTS {}", Kind::Mysql.quote(&format!("_hc_{w}_{t}"))))).collect();
            out.extend(["insert", "update", "delete"].map(|w| format!("DROP TRIGGER IF EXISTS `_hc_collections_{w}`")));
            out.push("DROP TABLE IF EXISTS _hc_releases, _hc_batch, _hc_place, _hc_ids, _hc_changes, _hc_n".into());
            out
        }
    }
}

/// data.db's note of what it copied from the log there: each line's stamp as it was when its row was copied.
pub const COPIED: &str = "CREATE TABLE IF NOT EXISTS own_copied(tbl TEXT NOT NULL, id INTEGER NOT NULL, n INTEGER NOT NULL, PRIMARY KEY(tbl, id))";

/// What may not make a trigger on MySQL, as the server says it (ERROR 1419).
const NEED_SUPER: &str = "log_bin_trust_function_creators";

/// What the harness says then.
const REFUSED_TRIGGERS: &str = "这个 MySQL 开着二进制日志（binary log），数据库的用户没有 SUPER 权限，不能建触发器，内容放不过去：请服务器的管理员把 log_bin_trust_function_creators 设成 1（托管的数据库在它的参数组里设），或者给这个用户 SUPER 权限，再来一次。harness 自己不改服务器的设置。";

/// Whether the database lets the harness's user make triggers, asked before anything is made there. MySQL with the
/// binary log on refuses a user without SUPER unless the server's owner sets `log_bin_trust_function_creators`
/// (ERROR 1419): a trigger on a table that is not there is refused for that first, and otherwise for the missing
/// table, so asking makes nothing. The harness never sets a server's setting itself.
pub fn triggers_allowed(db: &mut dyn Driver) -> Result<(), String> {
    if db.kind() != "MySQL" {
        return Ok(());
    }
    match db.batch("CREATE TRIGGER _hc_may BEFORE INSERT ON _hc_not_a_table FOR EACH ROW SET @hc_may = 1") {
        Err(e) if e.said.contains(NEED_SUPER) => Err(REFUSED_TRIGGERS.into()),
        _ => Ok(()),
    }
}

/// A line of the log there: record `id` of collection `tbl` changed, stamped `n`; id 0, the whole table emptied
/// (`TRUNCATE`, Postgres). With its row as it is there (`pass`), none when it is gone.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub tbl: String,
    pub id: i64,
    pub n: i64,
    pub row: Option<Value>,
}

/// Most lines or rows one statement reads (`Driver::run` hands back at most `appdata::MAX_ROWS`).
const PAGE: usize = 500;

fn int(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

/// Every line of the log there, read a page at a time in the order of its key.
fn lines(db: &mut dyn Driver) -> Result<Vec<Line>, Fail> {
    let mut out: Vec<Line> = vec![];
    loop {
        let (sql, after) = match out.last() {
            None => (format!("SELECT tbl, id, n FROM _hc_changes ORDER BY tbl, id LIMIT {PAGE}"), vec![]),
            Some(l) => (format!("SELECT tbl, id, n FROM _hc_changes WHERE tbl > ? OR (tbl = ? AND id > ?) ORDER BY tbl, id LIMIT {PAGE}"), vec![json!(l.tbl), json!(l.tbl), json!(l.id)]),
        };
        let (rows, _) = db.run(&sql, &after, Want::All)?;
        let rows = rows.as_array().cloned().unwrap_or_default();
        let full = rows.len() == PAGE;
        for r in rows {
            let (Some(tbl), Some(id), Some(n)) = (r["tbl"].as_str(), int(&r["id"]), int(&r["n"])) else { continue };
            out.push(Line { tbl: tbl.to_string(), id, n, row: None });
        }
        if !full {
            return Ok(out);
        }
    }
}

/// The lines there whose stamp data.db has not copied (`copied`, from `own_copied`), each with its row (`defs`'
/// columns) as it is there. The lines are read first and their rows after them, in one snapshot (`Begin::Trial`:
/// REPEATABLE READ, on MySQL a consistent read that locks nothing), so no row is older than the stamp it comes
/// with: a change committed after the lines were read is a new stamp, for the next pass. A line of a table `defs`
/// does not name comes without a row.
pub fn pass(db: &mut dyn Driver, copied: &HashMap<(String, i64), i64>, defs: &HashMap<String, CollectionDef>) -> Result<Vec<Line>, Fail> {
    pass_between(db, copied, defs, &mut || {})
}

/// `pass`, with `between` run after the lines were read and before the rows are: for a test, another program's
/// commit there.
#[doc(hidden)]
pub fn pass_between(db: &mut dyn Driver, copied: &HashMap<(String, i64), i64>, defs: &HashMap<String, CollectionDef>, between: &mut dyn FnMut()) -> Result<Vec<Line>, Fail> {
    db.begin(Begin::Trial)?;
    let read = read_pass(db, copied, defs, between);
    db.rollback();
    read
}

fn read_pass(db: &mut dyn Driver, copied: &HashMap<(String, i64), i64>, defs: &HashMap<String, CollectionDef>, between: &mut dyn FnMut()) -> Result<Vec<Line>, Fail> {
    let mut due: Vec<Line> = lines(db)?.into_iter().filter(|l| copied.get(&(l.tbl.clone(), l.id)) != Some(&l.n)).collect();
    between();
    let mut tables: Vec<&str> = due.iter().filter(|l| l.id != 0).map(|l| l.tbl.as_str()).collect();
    tables.sort_unstable();
    tables.dedup();
    let mut found: HashMap<(String, i64), Value> = HashMap::new();
    for tbl in tables.into_iter().map(str::to_string).collect::<Vec<_>>() {
        let Some(def) = defs.get(&tbl) else { continue };
        let ids: Vec<Value> = due.iter().filter(|l| l.tbl == tbl && l.id != 0).map(|l| json!(l.id)).collect();
        let names = columns(def).iter().map(|c| db.quote(c)).collect::<Vec<_>>().join(", ");
        for some in ids.chunks(PAGE) {
            let sql = format!("SELECT {names} FROM {} WHERE id IN ({})", db.quote(&tbl), vec!["?"; some.len()].join(", "));
            let (rows, _) = db.run(&sql, some, Want::All)?;
            for row in rows.as_array().into_iter().flatten() {
                if let Some(id) = int(&row["id"]) {
                    found.insert((tbl.clone(), id), row.clone());
                }
            }
        }
    }
    for l in &mut due {
        l.row = found.remove(&(l.tbl.clone(), l.id));
    }
    Ok(due)
}

/// What data.db has copied of the log there (`own_copied`).
pub fn copied(data: &Connection) -> Result<HashMap<(String, i64), i64>, String> {
    let mut st = data.prepare("SELECT tbl, id, n FROM own_copied").map_err(|e| e.to_string())?;
    let rows = st.query_map([], |r| Ok(((r.get::<_, String>(0)?, r.get::<_, i64>(1)?), r.get::<_, i64>(2)?))).map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

/// Notes `lines`' stamps as copied: in data.db's transaction that copies their rows, which commits after the one
/// there, so a line is never noted ahead of its row.
pub fn note_copied(data: &Connection, lines: &[Line]) -> Result<(), String> {
    let mut st = data.prepare("INSERT OR REPLACE INTO own_copied(tbl, id, n) VALUES (?1, ?2, ?3)").map_err(|e| e.to_string())?;
    for l in lines {
        st.execute(crate::db::params![l.tbl, l.id, l.n]).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Whether this MySQL (`version`, as `SELECT VERSION()` says it) skips rows another transaction holds
/// (`FOR UPDATE SKIP LOCKED`): MySQL 8 and later, MariaDB 10.6 and later.
fn skips_locked(version: &str) -> bool {
    let mut parts = version.split(|c: char| !c.is_ascii_digit()).filter_map(|p| p.parse::<u32>().ok());
    let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    match version.to_ascii_lowercase().contains("mariadb") {
        true => (major, minor) >= (10, 6),
        false => major >= 8,
    }
}

/// Takes away the lines there whose stamp is still the one data.db copied, and then data.db's notes of them (and
/// its notes of lines no longer there): a line another transaction holds, or one changed since, stays for a later
/// sweep. Postgres and MySQL 8 skip a held line (`SKIP LOCKED`); MySQL 5.7 waits for it at most a second
/// (`innodb_lock_wait_timeout`, this connection's own) and leaves it. On MySQL, the stamps' and record numbers'
/// counter rows below the top go too. Run on a connection of its own, after data.db's commit; how many lines went.
///
/// MySQL's statements lock no gap a writer would wait on: one at a time by primary key outside a transaction, or
/// MySQL 8's two in READ COMMITTED, except with a binary log written as statements, which refuses InnoDB's writes
/// in READ COMMITTED: REPEATABLE READ there, where a line that changed since it was read stays locked until the
/// sweep's two statements end.
pub fn sweep(db: &mut dyn Driver, kind: Kind, data: &Connection) -> Result<usize, Fail> {
    let copied = copied(data).map_err(Fail::statement)?;
    let there = lines(db)?;
    let present: HashMap<(String, i64), i64> = there.iter().map(|l| ((l.tbl.clone(), l.id), l.n)).collect();
    let due: Vec<&Line> = there.iter().filter(|l| copied.get(&(l.tbl.clone(), l.id)) == Some(&l.n)).collect();
    let mut gone: Vec<(String, i64, i64)> = copied.iter().filter(|(k, _)| !present.contains_key(*k)).map(|((t, i), n)| (t.clone(), *i, *n)).collect();
    let mut went = 0;
    if kind == Kind::Mysql {
        db.batch("SET SESSION innodb_lock_wait_timeout = 1")?;
    }
    // MySQL: the level of its transaction where it skips held lines; none where it does not (one line at a time).
    let skip = match kind {
        Kind::Mysql => {
            let (said, _) = db.run("SELECT VERSION() AS v, @@log_bin AS b, @@binlog_format AS f", &[], Want::One)?;
            let statements = int(&said[0]["b"]) == Some(1) && said[0]["f"].as_str().is_some_and(|f| f.eq_ignore_ascii_case("STATEMENT"));
            said[0]["v"].as_str().is_some_and(skips_locked).then_some(if statements { "REPEATABLE READ" } else { "READ COMMITTED" })
        }
        _ => None,
    };
    for some in due.chunks(PAGE / 2) {
        let (cond, params) = matching(some, true);
        let deleted: Vec<(String, i64)> = match kind {
            Kind::Postgres => {
                let sql = format!("WITH s AS (SELECT tbl, id FROM _hc_changes WHERE {cond} FOR UPDATE SKIP LOCKED) DELETE FROM _hc_changes c USING s WHERE c.tbl = s.tbl AND c.id = s.id RETURNING c.tbl, c.id");
                db.run(&sql, &params, Want::All)?.0.as_array().into_iter().flatten().filter_map(|r| Some((r["tbl"].as_str()?.to_string(), int(&r["id"])?))).collect()
            }
            _ => mysql_sweep(db, some, skip)?,
        };
        went += deleted.len();
        gone.extend(some.iter().filter(|l| deleted.contains(&(l.tbl.clone(), l.id))).map(|l| (l.tbl.clone(), l.id, l.n)));
    }
    if kind == Kind::Mysql {
        for t in ["_hc_n", "_hc_ids"] {
            trim(db, t);
        }
    }
    let mut st = data.prepare("DELETE FROM own_copied WHERE tbl = ?1 AND id = ?2 AND n = ?3").map_err(|e| Fail::statement(e.to_string()))?;
    for (t, i, n) in gone {
        st.execute(crate::db::params![t, i, n]).map_err(|e| Fail::statement(e.to_string()))?;
    }
    Ok(went)
}

/// `(tbl = ? AND id = ?[ AND n = ?]) OR …` for `lines`, and its values.
fn matching(lines: &[&Line], stamped: bool) -> (String, Vec<Value>) {
    let one = if stamped { "(tbl = ? AND id = ? AND n = ?)" } else { "(tbl = ? AND id = ?)" };
    let params = lines.iter().flat_map(|l| [json!(l.tbl), json!(l.id)].into_iter().chain(stamped.then(|| json!(l.n)))).collect();
    (vec![one; lines.len()].join(" OR "), params)
}

/// MySQL's sweep of `lines`: where it skips held lines, in a transaction of level `skip` (the held ones skipped, then
/// the others deleted); else one line at a time outside a transaction, a held one waited for a second and left.
/// The lines that went.
fn mysql_sweep(db: &mut dyn Driver, lines: &[&Line], skip: Option<&str>) -> Result<Vec<(String, i64)>, Fail> {
    let Some(level) = skip else {
        let mut went = vec![];
        for l in lines {
            let (cond, params) = matching(&[l], true);
            match db.run(&format!("DELETE FROM _hc_changes WHERE {cond}"), &params, Want::Run) {
                Ok((changed, _)) if changed["changes"].as_u64() == Some(1) => went.push((l.tbl.clone(), l.id)),
                Ok(_) => {}
                // A held line: a lock wait of a second, this statement undone, the line left.
                Err(e) if e.ends == Ends::Run => {}
                Err(e) => return Err(e),
            }
        }
        return Ok(went);
    };
    db.batch(&format!("SET TRANSACTION ISOLATION LEVEL {level}; START TRANSACTION"))?;
    let done = (|| -> Result<Vec<(String, i64)>, Fail> {
        let (cond, params) = matching(lines, true);
        let (rows, _) = db.run(&format!("SELECT tbl, id FROM _hc_changes WHERE {cond} FOR UPDATE SKIP LOCKED"), &params, Want::All)?;
        let free: Vec<(String, i64)> = rows.as_array().into_iter().flatten().filter_map(|r| Some((r["tbl"].as_str()?.to_string(), int(&r["id"])?))).collect();
        let mine: Vec<&Line> = lines.iter().copied().filter(|l| free.contains(&(l.tbl.clone(), l.id))).collect();
        if !mine.is_empty() {
            let (cond, params) = matching(&mine, false);
            db.run(&format!("DELETE FROM _hc_changes WHERE {cond}"), &params, Want::Run)?;
        }
        Ok(free)
    })();
    match done {
        Ok(went) => db.batch("COMMIT").map(|()| went),
        Err(e) => {
            let _ = db.batch("ROLLBACK");
            Err(e)
        }
    }
}

/// MySQL's counter table `t` down to its top row, outside a transaction: the range ends at the top row, so a row
/// added after it waits for nothing; a row below it an open transaction holds is waited for a second, and the trim
/// left for the next sweep.
fn trim(db: &mut dyn Driver, t: &str) {
    let Ok((top, _)) = db.run(&format!("SELECT max(n) AS n FROM {t}"), &[], Want::One) else { return };
    if let Some(top) = int(&top[0]["n"]) {
        let _ = db.run(&format!("DELETE FROM {t} WHERE n < ?"), &[json!(top)], Want::Run);
    }
}
