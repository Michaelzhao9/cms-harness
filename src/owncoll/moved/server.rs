//! The bookkeeping of a system's content in a database on a server (Postgres, MySQL), the counterpart of the SQLite
//! statements in `moved`: the one counter every collection's record numbers come from (`_hc_ids`), the releases, the
//! last batch, the place, a row's numbers and versions on each collection table, the guard on `_collections`, and
//! the log of changed records with its reader and its sweep; the move there and back on a connection the caller opens
//! (`move_in`, `move_back`), which no command calls yet.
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

use super::super::{cells, columns, create, definitions_table, field_type, record, Kind};
use super::{failed, Both, NotPushed, Release, TOP_ID};
use crate::db::{params, Connection};
use crate::owndb::{Begin, Driver, Ends, Fail, Want};
use crate::schema::CollectionDef;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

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
/// `_hc_place` first: whatever a move that stops leaves there (MySQL keeps each table change as it is made), the next
/// move finds by it (`leftovers`).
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
                "CREATE TABLE _hc_place(k integer PRIMARY KEY CHECK (k = 1), token text NOT NULL)".into(),
                format!("COMMENT ON TABLE _hc_place IS '{}'", note.replace('\'', "''")),
                "CREATE SEQUENCE _hc_ids".into(),
                "CREATE TABLE _hc_releases(harness text PRIMARY KEY, token text NOT NULL, actor text NOT NULL, note text NOT NULL, targets text NOT NULL, fingerprint text NOT NULL)".into(),
                "CREATE TABLE _hc_batch(k integer PRIMARY KEY CHECK (k = 1), token bigint NOT NULL)".into(),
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
            format!("CREATE TABLE _hc_place(k INT PRIMARY KEY, token VARCHAR(64) NOT NULL) COMMENT='{}'", note.replace('\'', "''")),
            "CREATE TABLE _hc_ids(n BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY)".into(),
            "CREATE TABLE _hc_releases(harness VARCHAR(191) PRIMARY KEY, token VARCHAR(64) NOT NULL, actor TEXT NOT NULL, note MEDIUMTEXT NOT NULL, targets MEDIUMTEXT NOT NULL, fingerprint VARCHAR(191) NOT NULL) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin".into(),
            "CREATE TABLE _hc_batch(k INT PRIMARY KEY, token BIGINT NOT NULL)".into(),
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

/// The most placeholders one statement there takes: 16 bits, on Postgres (the protocol's count) and MySQL (a
/// prepared statement's).
const PLACEHOLDERS: usize = u16::MAX as usize;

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
    let mut due = due_lines(db, copied)?;
    between();
    let defs: BTreeMap<String, CollectionDef> = defs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    with_rows(db, &mut due, &defs)?;
    Ok(due)
}

/// Every line of the log there whose stamp data.db has not copied (`copied`), without its row.
fn due_lines(db: &mut dyn Driver, copied: &HashMap<(String, i64), i64>) -> Result<Vec<Line>, Fail> {
    Ok(lines(db)?.into_iter().filter(|l| copied.get(&(l.tbl.clone(), l.id)) != Some(&l.n)).collect())
}

/// Each of `due`'s rows as it is there (`defs`' columns), read after them in the same transaction; none for a line of
/// a table `defs` does not name, or of a whole table (id 0), or whose row is gone.
fn with_rows(db: &mut dyn Driver, due: &mut [Line], defs: &BTreeMap<String, CollectionDef>) -> Result<(), Fail> {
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
    for l in due.iter_mut() {
        l.row = found.remove(&(l.tbl.clone(), l.id));
    }
    Ok(())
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


/// data.db's name for itself in a database on a server, written into `_hc_place` by each move, so that what a move
/// left there is told from another data.db's content (another harness's, or another system's on the same database).
/// Made at the first move to a server, before anything is made there, and kept for good.
const PLACE: &str = "own_place";

/// Every table of the bookkeeping, `_hc_place` last (Postgres's counters are sequences, not among them).
const BOOKS: [&str; 6] = ["_hc_releases", "_hc_batch", "_hc_ids", "_hc_n", "_hc_changes", "_hc_place"];

pub(super) fn kind_of(db: &dyn Driver) -> Result<Kind, String> {
    match db.kind() {
        "Postgres" => Ok(Kind::Postgres),
        "MySQL" => Ok(Kind::Mysql),
        other => Err(format!("内容搬进 {other} 的数据库，目前只做 SQLite、Postgres 和 MySQL。")),
    }
}

/// Which of the tables `names` the database has.
fn present(db: &mut dyn Driver, kind: Kind, names: &[&str]) -> Result<HashSet<String>, String> {
    if names.is_empty() {
        return Ok(HashSet::new());
    }
    let marks = vec!["?"; names.len()].join(", ");
    let sql = match kind {
        Kind::Postgres => format!("SELECT tablename AS t FROM pg_tables WHERE schemaname = current_schema() AND tablename IN ({marks})"),
        _ => format!("SELECT TABLE_NAME AS t FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME IN ({marks})"),
    };
    let args: Vec<Value> = names.iter().map(|n| json!(n)).collect();
    Ok(super::few(db, &sql, &args)?.iter().filter_map(|r| r["t"].as_str().map(String::from)).collect())
}

/// The collections `_collections` there names, with their definitions, a page at a time by name: outside any
/// transaction (MySQL: under `LOCK TABLES`, where one would let the locks go), or in the one open.
pub(super) fn defs_there(db: &mut dyn Driver) -> Result<BTreeMap<String, CollectionDef>, String> {
    let mut out = BTreeMap::new();
    loop {
        let page = match out.keys().next_back() {
            None => super::few(db, &format!("SELECT name, definition FROM _collections ORDER BY name LIMIT {PAGE}"), &[])?,
            Some(last) => super::few(db, &format!("SELECT name, definition FROM _collections WHERE name > ? ORDER BY name LIMIT {PAGE}"), &[json!(last)])?,
        };
        let full = page.len() == PAGE;
        for r in page {
            let name = r["name"].as_str().unwrap_or_default().to_string();
            let def = serde_json::from_str(r["definition"].as_str().unwrap_or_default()).map_err(|e| format!("系统自己数据库里集合 {name} 的定义读不出来：{e}"))?;
            out.insert(name, def);
        }
        if !full {
            return Ok(out);
        }
    }
}

/// No time limit on a statement there (a big collection, a big release, takes what it takes), and `wait` on each
/// wait for another's lock (the server's own lock timeout: whole seconds on MySQL, one at least). The settings stay
/// with the session: a connection kept for the next look has its wait set again at each, before its first answer.
fn limits(db: &mut dyn Driver, kind: Kind, wait: std::time::Duration) -> Result<(), String> {
    db.stop_at(None);
    lock_wait(db, kind, wait)
}

/// `wait` on each wait there for another's lock, the statement's own time left as it is.
pub(super) fn lock_wait(db: &mut dyn Driver, kind: Kind, wait: std::time::Duration) -> Result<(), String> {
    db.batch(&match kind {
        Kind::Postgres => format!("SET lock_timeout = '{}ms'", wait.as_millis().max(1)),
        _ => format!("SET SESSION lock_wait_timeout = {0}; SET SESSION innodb_lock_wait_timeout = {0}", wait.as_secs().max(1)),
    })
    .map_err(super::said)
}

/// A batch's wait for another's lock there (`push_run`), in its transaction just begun: on Postgres for that
/// transaction alone; on MySQL for the connection, which the pool lends to runs too: set back to the server's own by
/// `lock_wait_out` before it goes back.
pub(super) fn lock_wait_in(db: &mut dyn Driver, kind: Kind, wait: std::time::Duration) -> Result<(), String> {
    match kind {
        Kind::Sqlite => Ok(()),
        Kind::Postgres => db.batch(&format!("SET LOCAL lock_timeout = '{}ms'", wait.as_millis().max(1))).map_err(super::said),
        Kind::Mysql => lock_wait(db, kind, wait),
    }
}

/// MySQL's waits for another's lock set back to the server's own (`lock_wait_in`); the answer waited for `WAIT` at
/// most. Nothing elsewhere.
pub(super) fn lock_wait_out(db: &mut dyn Driver) {
    if db.kind() == "MySQL" {
        db.stop_at(Some(std::time::Instant::now() + super::WAIT));
        let _ = db.batch("SET SESSION lock_wait_timeout = DEFAULT; SET SESSION innodb_lock_wait_timeout = DEFAULT");
    }
}

/// Every writer of `tables` held off until the end, readers not: Postgres, in the transaction open, before its first
/// read (which fixes what it sees); MySQL, `LOCK TABLES`, under which no transaction may begin (one lets the locks go).
fn lock(db: &mut dyn Driver, kind: Kind, tables: &[String], what: &str) -> Result<(), String> {
    let list: Vec<String> = tables.iter().map(|t| kind.quote(t)).collect();
    let sql = match kind {
        Kind::Postgres => format!("LOCK TABLE {} IN EXCLUSIVE MODE", list.join(", ")),
        _ => format!("LOCK TABLES {}", list.iter().map(|t| format!("{t} WRITE")).collect::<Vec<_>>().join(", ")),
    };
    db.batch(&sql).map_err(|e| format!("系统自己数据库里的集合表一直被别的程序占着写，{what}内容等它的写锁等了 {} 秒也没等到（{}）：什么都没有动，稍后再{what}。", super::long().as_secs_f64(), e.said))
}

/// What `lock` holds, let go: Postgres's transaction ended (kept, `keep`), MySQL's tables unlocked.
fn unlock(db: &mut dyn Driver, kind: Kind, keep: bool) -> Result<(), String> {
    match (kind, keep) {
        (Kind::Postgres, true) => db.commit().map_err(super::said),
        (Kind::Postgres, false) => {
            db.rollback();
            Ok(())
        }
        _ => db.batch("UNLOCK TABLES").map_err(super::said),
    }
}

/// The log as it is, `count:sum` of its stamps: any write since changes it (a new stamp is a number never given).
fn fingerprint(db: &mut dyn Driver) -> Result<String, String> {
    let r = super::few(db, "SELECT count(*) AS c, coalesce(sum(n), 0) AS s FROM _hc_changes", &[])?;
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    Ok(r.first().map_or_else(|| "0:0".into(), |r| format!("{}:{}", text(&r["c"]), text(&r["s"]))))
}

/// The collection tables `names`, `_collections` and the bookkeeping taken away, those of `there` the database has:
/// the collection tables first (their triggers with them), `_hc_place` last, so that what a stop leaves on MySQL is
/// still found by `leftovers`. In the transaction or under the locks of `lock`.
fn drop_all(db: &mut dyn Driver, kind: Kind, names: &[String], there: &HashSet<String>) -> Result<(), String> {
    let mut ddl: Vec<String> = names.iter().chain([&"_collections".to_string()]).filter(|n| there.contains(*n)).map(|n| format!("DROP TABLE {}", kind.quote(n))).collect();
    match kind {
        Kind::Postgres => ddl.extend(removal(kind, &[])),
        _ => ddl.extend(BOOKS.iter().filter(|t| there.contains(**t)).map(|t| format!("DROP TABLE {t}"))),
    }
    for sql in ddl {
        db.batch(&sql).map_err(super::said)?;
    }
    Ok(())
}

/// What a move or a move back that stopped left there, taken away when it is this data.db's (`_hc_place`'s token is
/// `own_place`) and nothing changed there since: the log as the move back left it (`own_left`), or none, after a move
/// that stopped. Anything else is refused, so that a write made since, or another harness's content, is never lost.
/// Its own transaction there (MySQL: under `LOCK TABLES`), committed.
fn leftovers(data: &Connection, db: &mut dyn Driver, kind: Kind) -> Result<(), String> {
    let mut there = present(db, kind, &["_collections"].into_iter().chain(BOOKS).collect::<Vec<_>>())?;
    if there.is_empty() {
        return Ok(());
    }
    // The bookkeeping makes `_hc_place` first, and the move back takes it away last.
    if !there.contains("_hc_place") || (there.contains("_collections") && !there.contains("_hc_changes")) {
        let mut found: Vec<&String> = there.iter().collect();
        found.sort();
        return Err(format!("系统自己的数据库里已经有 {}，不是 harness 搬内容时留下的那一套：没有搬。", found.iter().map(|t| t.as_str()).collect::<Vec<_>>().join("、")));
    }
    let token = super::few(db, "SELECT token FROM _hc_place", &[])?.first().and_then(|r| r["token"].as_str().map(String::from));
    if token.is_some() && token != super::setting(data, PLACE)? {
        return Err("系统自己的数据库里已经有别的 harness（另一份数据）搬进去的内容：没有搬，也没有拿掉它们。两份数据不能共用一个数据库放内容。".into());
    }
    let names: Vec<String> = match there.contains("_collections") {
        true => super::few(db, "SELECT name FROM _collections", &[])?.iter().filter_map(|r| r["name"].as_str().map(String::from)).collect(),
        false => vec![],
    };
    there.extend(present(db, kind, &names.iter().map(String::as_str).collect::<Vec<_>>())?);
    let mut held: Vec<String> = names.iter().chain([&"_collections".to_string()]).filter(|n| there.contains(*n)).cloned().collect();
    held.extend(BOOKS.iter().filter(|t| there.contains(**t) && (kind == Kind::Mysql || **t == "_hc_changes")).map(|t| t.to_string()));
    if kind == Kind::Postgres {
        db.begin(Begin::Write).map_err(super::said)?;
    }
    if let Err(e) = lock(db, kind, &held, "搬") {
        db.rollback();
        return Err(e);
    }
    let done = (|| {
        if there.contains("_hc_changes") && fingerprint(db)? != super::setting(data, super::LEFT)?.unwrap_or_else(|| "0:0".into()) {
            return Err("系统自己的数据库里还有上一次搬内容留下的集合表，之后又被改过：没有搬，免得丢掉那些改动。先看一下那几张表。".to_string());
        }
        drop_all(db, kind, &names, &there)
    })();
    let ended = unlock(db, kind, done.is_ok());
    done.and(ended)?;
    super::unset(data, super::LEFT)
}

/// `move-content` to a server: the system's live collections go into tables of its database there (`db`, the
/// harness's connection to it), which is what is live from then on. How many collections and records it moved.
///
/// data.db's write lock first, as everywhere: a first transaction takes away what an earlier move left (`leftovers`)
/// and keeps data.db's name there (`own_place`), committed before anything is made there; then the move, data.db's
/// second transaction committed after the one there. Postgres: the move is one transaction there. MySQL keeps each
/// table change as it is made: the tables, `_collections` naming each before it is made, then the rows in one
/// transaction, then the indexes and triggers; a stop or a failure leaves what the next move takes away first (a
/// failure, at once, when nothing changed there since).
pub fn move_in(data: &Connection, db: &mut dyn Driver, name: &str) -> Result<(usize, usize), String> {
    let kind = kind_of(db)?;
    triggers_allowed(db)?;
    limits(db, kind, super::long())?;
    let already = || format!("系统“{name}”的内容已经在它自己的数据库里了。");
    let place = {
        let tx = data.savepoint("hc_own_place").map_err(super::db)?;
        if super::is_moved(data)? {
            return Err(already());
        }
        leftovers(data, db, kind)?;
        let place = match super::setting(data, PLACE)? {
            Some(place) => place,
            None => {
                let place = format!("{:016x}", rand::random::<u64>());
                super::set(data, PLACE, &place)?;
                place
            }
        };
        tx.release().map_err(super::db)?;
        place
    };
    let tx = data.savepoint("hc_own_move").map_err(super::db)?;
    if super::is_moved(data)? {
        return Err(already());
    }
    let defs = crate::changes::live_defs(data)?;
    if let Some(taken) = present(db, kind, &defs.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>())?.into_iter().next() {
        return Err(format!("系统自己的数据库里已经有一张叫 {taken} 的表，和集合同名：没有搬。"));
    }
    let top = super::top(data)?;
    if kind == Kind::Postgres {
        db.begin(Begin::Write).map_err(super::said)?;
    }
    let done = match fill(data, db, kind, &defs, top, &place) {
        Ok(done) => done,
        Err(e) => {
            match kind {
                Kind::Postgres => db.rollback(),
                _ => {
                    db.rollback();
                    let _ = leftovers(data, db, kind);
                }
            }
            return Err(e);
        }
    };
    if kind == Kind::Postgres {
        db.commit().map_err(super::said)?;
    }
    stop_for_test("move-between");
    // data.db second: a stop before it leaves data.db as it was, and the next move takes away what is there.
    data.execute_batch(super::OUTBOX).map_err(super::db)?;
    data.execute_batch(&format!("{COPIED}; DELETE FROM own_copied;")).map_err(super::db)?;
    super::set(data, super::HOME, name)?;
    super::set(data, super::SEEN, "0")?;
    super::unset(data, super::LEFT)?;
    tx.release().map_err(super::db)?;
    Ok(done)
}

/// The move there itself (see `move_in`), in the transaction open on Postgres.
fn fill(data: &Connection, db: &mut dyn Driver, kind: Kind, defs: &[(String, CollectionDef)], top: i64, place: &str) -> Result<(usize, usize), String> {
    let said = super::said;
    let schema = match kind {
        Kind::Postgres => super::few(db, "SELECT current_schema() AS s", &[])?.first().and_then(|r| r["s"].as_str().map(String::from)).unwrap_or_default(),
        _ => String::new(),
    };
    for sql in bookkeeping(kind, &schema) {
        db.batch(&sql).map_err(said)?;
        if sql.starts_with("CREATE TABLE _hc_place") {
            db.run("INSERT INTO _hc_place(k, token) VALUES (1, ?)", &[json!(place)], Want::Run).map_err(said)?;
        }
    }
    db.batch(&definitions_table(kind)).map_err(said)?;
    for (cname, def) in defs {
        // Named before its table is made: a stop between leaves a name with no table, which the next move passes.
        db.run("INSERT INTO _collections(name, definition) VALUES (?, ?)", &[json!(cname), json!(json!(def).to_string())], Want::Run).map_err(said)?;
        db.batch(&create(kind, def)[0]).map_err(said)?;
    }
    // The rows in one transaction, and the counter past data.db's last id.
    if kind == Kind::Mysql {
        db.begin(Begin::Write).map_err(said)?;
    }
    // Many rows a statement, within the server's limits: the placeholders, and on MySQL half its packet. 8 MB a
    // statement at most, whatever the packet: what the move holds in memory stays small (64 MB on MySQL 8.4).
    let most = match kind {
        Kind::Mysql => super::few(db, "SELECT @@max_allowed_packet AS n", &[])?.first().and_then(|r| int(&r["n"])).and_then(|n| usize::try_from(n).ok()).unwrap_or(1 << 22) / 2,
        _ => usize::MAX,
    }
    .min(8 << 20);
    let mut moved = 0;
    for (cname, def) in defs {
        let cols = columns(def);
        let head = format!("INSERT INTO {}({}) VALUES ", kind.quote(cname), cols.iter().map(|c| kind.quote(c)).collect::<Vec<_>>().join(", "));
        let one = format!("({})", vec!["?"; cols.len()].join(", "));
        let rows_most = (PLACEHOLDERS / cols.len()).max(1);
        let mut put = |batch: &[Value], first: &Value, last: &Value| {
            let n = batch.len() / cols.len();
            db.run(&format!("{head}{}", vec![one.as_str(); n].join(", ")), batch, Want::Run).map(drop).map_err(|e| format!("集合 {cname} 的记录 {first} 到 {last} 搬不进去：{}", e.said))
        };
        super::live_pieces(data, cname, &mut |piece| {
            let (mut batch, mut bytes, mut first) = (Vec::new(), 0, None);
            for (i, (_, rec)) in piece.iter().enumerate() {
                let row = cells(def, rec);
                let size: usize = row.iter().map(|c| 16 + c.as_str().map_or_else(|| c.to_string().len(), str::len)).sum();
                if !batch.is_empty() && (batch.len() / cols.len() == rows_most || bytes + size > most) {
                    put(&batch, first.unwrap_or(&Value::Null), &piece[i - 1].1["id"])?;
                    (batch, bytes) = (Vec::new(), 0);
                }
                if batch.is_empty() {
                    first = Some(&rec["id"]);
                }
                batch.extend(row);
                bytes += size;
            }
            if let Some((_, last)) = piece.last().filter(|_| !batch.is_empty()) {
                put(&batch, first.unwrap_or(&Value::Null), &last["id"])?;
            }
            moved += piece.len();
            Ok(())
        })?;
    }
    if top > 0 {
        let raise = match kind {
            Kind::Postgres => "SELECT setval('_hc_ids', ?) AS n",
            _ => "INSERT INTO _hc_ids(n) VALUES (?)",
        };
        db.run(raise, &[json!(top)], Want::All).map_err(said)?;
    }
    if kind == Kind::Mysql {
        db.commit().map_err(said)?;
    }
    for (cname, def) in defs {
        for sql in &create(kind, def)[1..] {
            db.batch(sql).map_err(|e| format!("集合 {cname} 的索引建不了（唯一的字段里有重复的值？）：{}", e.said))?;
        }
        for sql in table(kind, def) {
            db.batch(&sql).map_err(said)?;
        }
    }
    for sql in fixed(kind) {
        db.batch(&sql).map_err(said)?;
    }
    // Every row back as it went in.
    for (cname, def) in defs {
        if let Some(d) = unlike(data, db, kind, def, &|_| false)? {
            return Err(format!("集合 {cname} 搬进去以后读出来和原来的不一样（{d}）：没有搬。"));
        }
    }
    Ok((defs.len(), moved))
}

/// What differs first between collection `def`'s live records in data.db and its rows there, leaving out the records
/// `ours` names; nothing when they read alike. A piece of data.db's at a time (`live_pieces`), against the rows there
/// between its ids; then whether a row is there past the last of them.
fn unlike(data: &Connection, db: &mut dyn Driver, kind: Kind, def: &CollectionDef, ours: &dyn Fn(i64) -> bool) -> Result<Option<String>, String> {
    let mine = |r: &Value| int(&r["id"]).is_some_and(|id| !ours(id));
    let (mut after, mut differ) = (None, None);
    super::live_pieces(data, &def.name, &mut |piece| {
        let last = piece.last().and_then(|(_, r)| r["id"].as_i64());
        if differ.is_none() {
            let here: Vec<Value> = piece.iter().filter(|(_, r)| mine(r)).map(|(_, r)| record(def, &cells(def, r))).collect();
            let mut there = vec![];
            pages_in(db, kind, def, after, last, &mut |page| {
                there.extend(page.iter().filter(|r| mine(r)).map(|r| record(def, &row(def, r))));
                Ok(())
            })?;
            if there != here {
                differ = Some(super::differs(def, &here, &there));
            }
        }
        after = last;
        Ok(())
    })?;
    while differ.is_none() {
        let rows = page(db, kind, def, after, None)?;
        if let Some(r) = rows.iter().find(|r| mine(r)) {
            differ = Some(super::differs(def, &[], &[record(def, &row(def, r))]));
        }
        if rows.len() < PAGE {
            break;
        }
        after = rows.last().and_then(|r| int(&r["id"]));
    }
    Ok(differ)
}

/// Row `r` (as the driver gives it) in `columns` order.
fn row(def: &CollectionDef, r: &Value) -> Vec<Value> {
    columns(def).iter().map(|c| r[*c].clone()).collect()
}

/// Every row of `def`'s table there, by id, a page at a time handed to `take` (each read on its own: on Postgres in
/// the transaction open, on MySQL under its locks).
fn pages(db: &mut dyn Driver, kind: Kind, def: &CollectionDef, take: &mut dyn FnMut(Vec<Value>) -> Result<(), String>) -> Result<(), String> {
    pages_in(db, kind, def, None, None, take)
}

/// `pages`, of the rows whose id is past `after` and up to `upto` (when given).
fn pages_in(db: &mut dyn Driver, kind: Kind, def: &CollectionDef, mut after: Option<i64>, upto: Option<i64>, take: &mut dyn FnMut(Vec<Value>) -> Result<(), String>) -> Result<(), String> {
    loop {
        let rows = page(db, kind, def, after, upto)?;
        let full = rows.len() == PAGE;
        after = rows.last().and_then(|r| int(&r["id"]));
        take(rows)?;
        if !full {
            return Ok(());
        }
    }
}

/// The first `PAGE` rows of `def`'s table there whose id is past `after` and up to `upto`, by id.
fn page(db: &mut dyn Driver, kind: Kind, def: &CollectionDef, after: Option<i64>, upto: Option<i64>) -> Result<Vec<Value>, String> {
    let names = columns(def).iter().map(|c| kind.quote(c)).collect::<Vec<_>>().join(", ");
    let (mut which, mut args) = (vec![], vec![]);
    for (bound, op) in [(after, ">"), (upto, "<=")] {
        if let Some(b) = bound {
            which.push(format!("id {op} ?"));
            args.push(json!(b));
        }
    }
    let which = if which.is_empty() { String::new() } else { format!(" WHERE {}", which.join(" AND ")) };
    super::few(db, &format!("SELECT {names} FROM {}{which} ORDER BY id LIMIT {PAGE}", kind.quote(&def.name)), &args)
}

/// `move-content --back` from a server: what the tables there have is copied into data.db, and data.db is what is
/// live again; then the collection tables, `_collections` and the bookkeeping leave the database there. How many live
/// records data.db has. Refused when `_hc_place` there does not hold this data.db's name.
///
/// Every writer of the collection tables there is held off first (`lock`), waiting for one already writing to
/// commit, and until the end: every row there is copied (a full read, not the log alone, so a change no trigger saw,
/// a `TRUNCATE` on MySQL, is taken too). A record data.db changed and has not written there (its outbox) keeps data.db's
/// version, unless the log there names it since data.db last copied it: then the one there is live, and data.db's
/// becomes its draft. data.db commits first; a stop before the tables there are taken away leaves them for the next
/// move, which takes them away while the log is as it was (`own_left`).
pub fn move_back(data: &Connection, db: &mut dyn Driver) -> Result<i64, String> {
    let kind = kind_of(db)?;
    limits(db, kind, super::long())?;
    let tx = data.savepoint("hc_own_back").map_err(super::db)?;
    if !super::is_moved(data)? {
        return Err("系统的内容本来就在 harness 这里。".into());
    }
    // This data.db's content, not another's that the address names (`leftovers`).
    let token = match present(db, kind, &["_hc_place"])?.is_empty() {
        true => None,
        false => super::few(db, "SELECT token FROM _hc_place", &[])?.first().and_then(|r| r["token"].as_str().map(String::from)),
    };
    if token.is_none() || token != super::setting(data, PLACE)? {
        return Err("系统自己的数据库里的内容不是这份数据搬进去的（另一个 harness 的，或者地址指错了数据库）：没有搬回，什么都没有动。".into());
    }
    // Read before anything is locked: Postgres fixes what a transaction sees at its first read.
    let defs = defs_there(db)?;
    let names: Vec<String> = defs.keys().cloned().collect();
    let mut there = present(db, kind, &names.iter().map(String::as_str).chain(["_collections"]).chain(BOOKS).collect::<Vec<_>>())?;
    there.extend(names.iter().cloned());
    let mut held: Vec<String> = names.iter().cloned().chain(["_collections".to_string()]).collect();
    held.extend(BOOKS.iter().filter(|t| there.contains(**t) && (kind == Kind::Mysql || **t == "_hc_changes")).map(|t| t.to_string()));
    if kind == Kind::Postgres {
        db.begin(Begin::Write).map_err(super::said)?;
    }
    if let Err(e) = lock(db, kind, &held, "搬回") {
        db.rollback();
        return Err(e);
    }
    let done = (|| {
        let left = fingerprint(db)?;
        take_back(data, db, kind, &defs)?;
        data.execute_batch(&format!("{}\nDROP TABLE IF EXISTS own_copied;", super::OUTBOX_GONE)).map_err(super::db)?;
        for key in [super::HOME, super::SEEN, super::RELEASE, super::FAILED, super::BATCH, super::BASE, super::RESERVED] {
            super::unset(data, key)?;
        }
        super::set(data, super::LEFT, &left)?;
        let count: i64 = data.query_row("SELECT count(*) FROM records WHERE published IS NOT NULL", [], |r| r.get(0)).map_err(super::db)?;
        // data.db first: from here it is what is live.
        tx.release().map_err(super::db)?;
        Ok(count)
    })();
    let count = match done {
        Ok(count) => count,
        Err(e) => {
            let _ = unlock(db, kind, false);
            return Err(e);
        }
    };
    stop_for_test("back");
    drop_all(db, kind, &names, &there)
        .and_then(|()| unlock(db, kind, true))
        .map_err(|e| {
            let _ = unlock(db, kind, false);
            format!("内容已经搬回 harness，可系统自己数据库里的集合表没能拿掉（下次搬进去之前会拿掉）：{e}")
        })?;
    // Nothing is left there to take away.
    super::unset(data, super::LEFT)?;
    Ok(count)
}

/// The rows there copied into data.db (see `move_back`), and read back equal; refused while a row there cannot go
/// live (`copy_in` holds it).
fn take_back(data: &Connection, db: &mut dyn Driver, kind: Kind, defs: &BTreeMap<String, CollectionDef>) -> Result<(), String> {
    let dbe = super::db;
    // What the log names since data.db last copied it: a record (tbl, id), or a whole table emptied (id 0).
    let copied = copied(data)?;
    let named: Vec<Line> = lines(db).map_err(super::said)?.into_iter().filter(|l| copied.get(&(l.tbl.clone(), l.id)) != Some(&l.n)).collect();
    let (ids, emptied): (HashSet<i64>, HashSet<&str>) = (named.iter().map(|l| l.id).collect(), named.iter().filter(|l| l.id == 0).map(|l| l.tbl.as_str()).collect());
    // data.db's outbox: kept as data.db has it, or, named there, its draft.
    let out: Vec<(i64, Option<String>)> = {
        let mut st = data.prepare("SELECT o.id, r.collection FROM own_out o LEFT JOIN records r ON r.id = o.id ORDER BY o.id").map_err(dbe)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(dbe)?.collect::<Result<_, _>>().map_err(dbe)?
    };
    let mut kept: HashSet<i64> = HashSet::new();
    for (id, collection) in out {
        match ids.contains(&id) || collection.as_deref().is_some_and(|c| emptied.contains(c)) {
            true => {
                data.execute("UPDATE records SET draft = published WHERE id = ?1 AND draft IS NULL AND draft_deleted = 0 AND published IS NOT NULL", [id]).map_err(dbe)?;
                eprintln!("{} 记录 {id} 在这里和系统自己的数据库里都改过：留下系统自己数据库里的，这里的改动成了它的草稿。", crate::appdata::utc_now());
            }
            false => {
                kept.insert(id);
            }
        }
    }
    // Every row there copied in, and every live record here with none there taken off the site; a record data.db's
    // copy cleaned (`copy_in`) is data.db's from here.
    let (mut cleaned, mut top) = (HashSet::new(), 0);
    for (cname, def) in defs {
        let mut after = 0;
        pages(db, kind, def, &mut |page| {
            let mut seen = HashSet::new();
            for r in &page {
                let Some(id) = int(&r["id"]) else { continue };
                seen.insert(id);
                top = top.max(id.min(TOP_ID));
                if !kept.contains(&id) && super::copy_in(data, def, id, Some(row(def, r).as_slice()))? {
                    cleaned.insert(id);
                }
            }
            // The live records here between this page's ids and the last page's (past it, after the last page) with
            // no row there.
            let last = page.last().and_then(|r| int(&r["id"]));
            for id in super::live_ids(data, cname, after, last.filter(|_| page.len() == PAGE))? {
                if !seen.contains(&id) && !kept.contains(&id) {
                    super::copy_in(data, def, id, None)?;
                }
            }
            after = last.unwrap_or(after);
            Ok(())
        })?;
    }
    // A row held for a record another collection's row named before it was copied: looked at again until no more
    // go live.
    loop {
        let held: Vec<(String, i64)> = {
            let mut st = data.prepare("SELECT tbl, id FROM own_held ORDER BY tbl, id").map_err(dbe)?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(dbe)?.collect::<Result<_, _>>().map_err(dbe)?
        };
        let mut fewer = false;
        for (tbl, id) in &held {
            let Some(def) = defs.get(tbl) else { continue };
            let rows = super::few(db, &format!("SELECT {} FROM {} WHERE id = ?", columns(def).iter().map(|c| kind.quote(c)).collect::<Vec<_>>().join(", "), kind.quote(tbl)), &[json!(id)])?;
            if super::copy_in(data, def, *id, rows.first().map(|r| row(def, r)).as_deref())? {
                cleaned.insert(*id);
            }
            fewer |= !data.query_row("SELECT EXISTS (SELECT 1 FROM own_held WHERE tbl = ?1 AND id = ?2)", params![tbl, id], |r| r.get::<_, bool>(0)).map_err(dbe)?;
        }
        if !fewer {
            break;
        }
    }
    let (held, all) = super::held(data)?;
    if all > 0 {
        let some: Vec<String> = held.iter().take(3).map(|h| format!("集合 {} 的记录 {}：{}", h["collection"].as_str().unwrap_or_default(), h["id"], h["why"].as_str().unwrap_or_default())).collect();
        return Err(format!("系统自己的数据库里有 {all} 条记录没有放到网站上，先在那边改好再搬回（{}）。", some.join("；")));
    }
    // No id given there is given again here: rows', and the counter's.
    let counter = match kind {
        Kind::Postgres => "SELECT CASE WHEN is_called THEN last_value ELSE 0 END AS n FROM _hc_ids",
        _ => "SELECT coalesce(max(n), 0) AS n FROM _hc_ids",
    };
    let given = super::few(db, counter, &[])?.first().and_then(|r| int(&r["n"])).unwrap_or(0);
    super::keep_ids(data, top.max(given.min(TOP_ID)))?;
    // Every live row read back equal, but those data.db keeps as its own.
    let ours = |id: i64| kept.contains(&id) || cleaned.contains(&id);
    for (cname, def) in defs {
        if let Some(d) = unlike(data, db, kind, def, &ours)? {
            return Err(format!("集合 {cname} 在这里和在系统自己的数据库里读出来不一样（{d}）：没有搬回。"));
        }
    }
    Ok(())
}

/// The test of a stop between a move's or a move back's two commits on a server (`HC_TEST_OWNCOLL_CRASH`, a debug
/// build): `at` is where this one is.
fn stop_for_test(at: &str) {
    if cfg!(debug_assertions) && std::env::var("HC_TEST_OWNCOLL_CRASH").is_ok_and(|v| v == at) {
        std::process::abort();
    }
}

/// `db.run`, a failure that is another program's change since the transaction's snapshot (Postgres's serialization
/// failure, MySQL's deadlock: `Ends::Stale`) said as `refused`; any other in the driver's words.
fn asked(db: &mut dyn Driver, sql: &str, args: &[Value], want: Want, refused: &dyn Fn() -> NotPushed) -> Result<Vec<Value>, NotPushed> {
    match db.run(sql, args, want) {
        Ok((Value::Array(rows), _)) => Ok(rows),
        Ok(_) => Ok(vec![]),
        Err(e) if e.ends == Ends::Stale => Err(refused()),
        Err(e) => Err(failed(e.said)),
    }
}

/// Row `id` of collection table `tbl` there locked as it is now (`FOR UPDATE`: not as the transaction's snapshot had
/// it), then its line under the same kind of lock: the order another program's write takes them (the row, then its
/// trigger's line), so the two never wait for each other the other way round. Whether the row is there. A line whose
/// stamp data.db has not copied (`copied`) is another program's change committed since the pass read the log:
/// refused (`refused`), never written over. Postgres refuses such a row by itself, the same way. No line: nothing
/// changed it since the sweep took its line away.
fn lock_row(db: &mut dyn Driver, tbl: &str, id: i64, copied: &HashMap<(String, i64), i64>, refused: &dyn Fn() -> NotPushed) -> Result<bool, NotPushed> {
    let sql = format!("SELECT id FROM {} WHERE id = ? FOR UPDATE", db.quote(tbl));
    let there = !asked(db, &sql, &[json!(id)], Want::All, refused)?.is_empty();
    let line = asked(db, "SELECT n FROM _hc_changes WHERE tbl = ? AND id = ? FOR UPDATE", &[json!(tbl), json!(id)], Want::All, refused)?;
    match line.first().and_then(|r| int(&r["n"])) {
        Some(n) if copied.get(&(tbl.to_string(), id)) != Some(&n) => Err(refused()),
        _ => Ok(there),
    }
}

/// Row `cells` (`columns` order) of `def`'s table there: over the row with its id when `there` (`lock_row`), else
/// added. Not `ON DUPLICATE KEY UPDATE`, which on MySQL takes a match on any unique field for the row and would write
/// over another record's.
fn write_row(db: &mut dyn Driver, def: &CollectionDef, cells: &[Value], there: bool, refused: &dyn Fn() -> NotPushed) -> Result<(), NotPushed> {
    let cols = columns(def);
    let t = db.quote(&def.name);
    let (sql, args): (String, Vec<Value>) = match there {
        true => {
            let set: Vec<String> = cols[1..].iter().map(|c| format!("{} = ?", db.quote(c))).collect();
            (format!("UPDATE {t} SET {} WHERE id = ?", set.join(", ")), cells[1..].iter().chain(&cells[..1]).cloned().collect())
        }
        false => (format!("INSERT INTO {t}({}) VALUES ({})", cols.iter().map(|c| db.quote(c)).collect::<Vec<_>>().join(", "), vec!["?"; cols.len()].join(", ")), cells.to_vec()),
    };
    asked(db, &sql, &args, Want::Run, refused).map(drop).map_err(|mut e| {
        if !e.changed {
            e.said = format!("系统自己的数据库没有收下这次的改动：{}", e.said);
        }
        e
    })
}

/// Whether data.db holds row `id` of table `tbl` there back (`own_held`).
fn held_here(data: &Connection, tbl: &str, id: i64) -> Result<bool, NotPushed> {
    data.query_row("SELECT EXISTS (SELECT 1 FROM own_held WHERE tbl = ?1 AND id = ?2)", params![tbl, id], |r| r.get(0)).map_err(|e| failed(super::db(e)))
}

/// Record `id` written there as data.db has it (`moved::out_of`): its row in its collection's table, or none; and a
/// row with its id in another collection's table (one the log names it in) taken away, unless data.db holds that row
/// back (another program's, never live). Every row it touches is locked first (`lock_row`).
fn put_record(data: &Connection, db: &mut dyn Driver, defs: &BTreeMap<String, CollectionDef>, id: i64, copied: &HashMap<(String, i64), i64>, sql: bool) -> Result<(), NotPushed> {
    let out = super::out_of(data, defs, id, None)?;
    let mut tables: Vec<String> = super::few(db, "SELECT tbl FROM _hc_changes WHERE id = ?", &[json!(id)]).map_err(failed)?.iter().filter_map(|r| r["tbl"].as_str().map(String::from)).collect();
    tables.extend(out.now.as_ref().map(|(c, ..)| c.clone()).or_else(|| out.here.clone()));
    tables.sort();
    tables.dedup();
    for tbl in tables.iter().filter(|t| defs.contains_key(*t)) {
        let refused = || super::changed_there(id, tbl, sql);
        match &out.now {
            Some((c, _, cells)) if c == tbl => {
                let there = lock_row(db, tbl, id, copied, &refused)?;
                write_row(db, &defs[tbl], cells, there, &refused)?;
            }
            now => {
                if held_here(data, tbl, id)? || !lock_row(db, tbl, id, copied, &refused)? {
                    continue;
                }
                if now.is_some() {
                    return Err(failed(format!("系统自己的数据库里，集合 {tbl} 已经有一条编号 {id} 的记录（别的程序写的）：这次的改动没有存下。")));
                }
                let sql = format!("DELETE FROM {} WHERE id = ?", db.quote(tbl));
                asked(db, &sql, &[json!(id)], Want::Run, &refused)?;
            }
        }
    }
    Ok(())
}

/// The lines data.db's own writes there made, for records `ids`, noted as copied (`note_copied`): read in the
/// transaction that wrote them, which sees its own. A line another program committed since that transaction's
/// snapshot is not seen, and stays for the next pass.
fn note_own(data: &Connection, db: &mut dyn Driver, ids: &[i64]) -> Result<(), NotPushed> {
    for some in ids.chunks(PAGE) {
        let args: Vec<Value> = some.iter().map(|id| json!(id)).collect();
        let sql = format!("SELECT tbl, id, n FROM _hc_changes WHERE id IN ({})", vec!["?"; some.len()].join(", "));
        let mine: Vec<Line> = super::few(db, &sql, &args)
            .map_err(failed)?
            .iter()
            .filter_map(|r| Some(Line { tbl: r["tbl"].as_str()?.to_string(), id: int(&r["id"])?, n: int(&r["n"])?, row: None }))
            .collect();
        note_copied(data, &mine).map_err(failed)?;
    }
    Ok(())
}

/// `moved::exchange` on a server, in the transaction open there (`moved::writes`: REPEATABLE READ). The lines whose
/// stamp data.db has not copied are read first and their rows after them, in that one snapshot, and copied in; one
/// that names a record data.db's outbox holds (or that emptied its table) is a conflict, as `both` says. Then each
/// outbox record is written there (`put_record`), each row it touches locked as it is now, so that another
/// program's change committed after the snapshot refuses the write as a conflict, never is written over. data.db
/// notes the stamps it copied and those its own writes made, in its transaction, which commits after the one
/// there. The records written there.
pub(super) fn exchange(data: &Connection, db: &mut dyn Driver, both: Both, sql: bool) -> Result<Vec<i64>, NotPushed> {
    exchange_with(data, db, both, sql, &mut || {})
}

/// A write's pass there (`exchange`) with `between` run once it has read the log and the rows, before it writes: for
/// a test, another program's commit there meanwhile. Its transaction there begun and ended here.
#[doc(hidden)]
pub fn push_between(data: &Connection, db: &mut dyn Driver, between: &mut dyn FnMut()) -> Result<Vec<i64>, String> {
    db.begin(Begin::Trial).map_err(super::said)?;
    match exchange_with(data, db, Both::Refuse, false, between) {
        Ok(out) => db.commit().map(|()| out).map_err(super::said),
        Err(e) => {
            db.rollback();
            Err(e.said)
        }
    }
}

fn exchange_with(data: &Connection, db: &mut dyn Driver, both: Both, sql: bool, between: &mut dyn FnMut()) -> Result<Vec<i64>, NotPushed> {
    let fail = |e: String| failed(e);
    let kind = kind_of(db).map_err(fail)?;
    let defs = defs_there(db).map_err(fail)?;
    let mut copied = copied(data).map_err(fail)?;
    let mut due = due_lines(db, &copied).map_err(|e| fail(e.said))?;
    if both == Both::Refuse && !sql && due.len() > super::CARRY {
        return Err(failed(format!("{}。", super::CATCHING_UP)));
    }
    with_rows(db, &mut due, &defs).map_err(|e| fail(e.said))?;
    between();
    let dbe = |e: crate::db::Error| failed(super::db(e));
    let outbox: Vec<(i64, Option<String>)> = {
        let mut st = data.prepare("SELECT o.id, r.collection FROM own_out o LEFT JOIN records r ON r.id = o.id ORDER BY o.id").map_err(dbe)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(dbe)?.collect::<Result<_, _>>().map_err(dbe)?
    };
    let mut out: Vec<i64> = outbox.iter().map(|(id, _)| *id).collect();
    for l in &due {
        let hit: Vec<i64> = outbox.iter().filter(|(id, c)| out.contains(id) && ((l.id == 0 && c.as_deref() == Some(l.tbl.as_str())) || (l.id != 0 && *id == l.id))).map(|(id, _)| *id).collect();
        for id in hit {
            match both {
                Both::Refuse => return Err(super::changed_there(id, &l.tbl, sql)),
                Both::Theirs => {
                    data.execute("UPDATE records SET draft = published WHERE id = ?1 AND draft IS NULL AND draft_deleted = 0 AND published IS NOT NULL", [id]).map_err(dbe)?;
                    eprintln!("{} 记录 {id}（集合 {}）在这里和系统自己的数据库里都改过：留下系统自己数据库里的，这里的改动成了它的草稿。", crate::appdata::utc_now(), l.tbl);
                    out.retain(|o| *o != id);
                }
            }
        }
    }
    if let Some(top) = due.iter().map(|l| l.id).filter(|id| *id <= TOP_ID).max() {
        super::keep_ids(data, top).map_err(fail)?;
    }
    for l in &due {
        let Some(def) = defs.get(&l.tbl) else { continue };
        if l.id != 0 {
            if super::copy_in(data, def, l.id, l.row.as_ref().map(|r| row(def, r)).as_deref()).map_err(fail)? && !out.contains(&l.id) {
                out.push(l.id);
            }
            continue;
        }
        // The whole table emptied (Postgres's `TRUNCATE`): every row there copied in, every live record here with
        // none there taken off the site.
        let mut seen = HashSet::new();
        pages(db, kind, def, &mut |page| {
            for r in &page {
                let Some(id) = int(&r["id"]) else { continue };
                seen.insert(id);
                if super::copy_in(data, def, id, Some(row(def, r).as_slice()))? && !out.contains(&id) {
                    out.push(id);
                }
            }
            Ok(())
        })
        .map_err(fail)?;
        for id in super::live_ids(data, &def.name, 0, None).map_err(fail)? {
            if !seen.contains(&id) && !out.contains(&id) {
                super::copy_in(data, def, id, None).map_err(fail)?;
            }
        }
    }
    note_copied(data, &due).map_err(fail)?;
    copied.extend(due.iter().map(|l| ((l.tbl.clone(), l.id), l.n)));
    let named: Vec<(String, i64)> = due.iter().filter(|l| l.id != 0).map(|l| (l.tbl.clone(), l.id)).collect();
    super::held_again(data, db, both, named, &mut out, &defs)?;
    for id in &out {
        put_record(data, db, &defs, *id, &copied, sql)?;
    }
    data.execute("DELETE FROM own_out", []).map_err(dbe)?;
    super::unset(data, super::FAILED).map_err(fail)?;
    note_own(data, db, &out)?;
    Ok(out)
}

/// Whether a release (`release`) changes a collection's definition from what `_collections` there holds.
pub(super) fn changes_defs(db: &mut dyn Driver, release: Option<&Release>) -> Result<bool, String> {
    let Some(release) = release.filter(|r| !r.defs.is_empty()) else { return Ok(false) };
    let there = defs_there(db)?;
    Ok(release.defs.iter().any(|d| there.get(&d.name) != Some(d)))
}

/// The names MySQL's triggers on `def`'s table have (`table`).
fn mysql_triggers(name: &str) -> Vec<String> {
    ["bi", "bu", "ai", "au", "ad"].iter().map(|w| Kind::Mysql.quote(&format!("_hc_{w}_{name}"))).collect()
}

/// What a release that puts definitions live (`Release::defs`) changes in the tables there, on MySQL, which keeps
/// each table change as it is made: before the release's transaction, each table held against every other writer
/// while it changes (`LOCK TABLES`), and only what leaves a release refused after it harmless: a new table, a new
/// column, a column changed to its field's new type, the indexes, the triggers made again (they name the columns).
/// A field taken out keeps its column there: no write names it, and the harness never drops it. `_collections` is
/// written in the release's transaction (`follow`). Nothing on Postgres, where that transaction does it all.
pub(super) fn prepare(db: &mut dyn Driver, release: Option<&Release>) -> Result<(), NotPushed> {
    let Some(release) = release else { return Ok(()) };
    if db.kind() != "MySQL" {
        return Ok(());
    }
    let (kind, fail) = (Kind::Mysql, |e: String| failed(e));
    let there = defs_there(db).map_err(fail)?;
    for def in release.defs.iter().filter(|d| there.get(&d.name) != Some(*d)) {
        let name = &def.name;
        let t = kind.quote(name);
        if present(db, kind, &[name]).map_err(fail)?.is_empty() {
            db.batch(&create(kind, def)[0]).map_err(|e| failed(super::said(e)))?;
        } else if !there.contains_key(name) {
            // One this release made before it was refused (its triggers are there), or another program's.
            let ours = super::few(db, "SELECT count(*) AS n FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = DATABASE() AND TRIGGER_NAME = ?", &[json!(format!("_hc_bi_{name}"))]).map_err(fail)?;
            if ours.first().and_then(|r| int(&r["n"])) != Some(1) {
                return Err(failed(format!("系统自己的数据库里已经有一张叫 {name} 的表，和集合同名：这次发布没有做。先在那边给那张表换个名字，或者给集合换个名字。")));
            }
        }
        db.batch(&format!("LOCK TABLES {t} WRITE")).map_err(|e| failed(format!("系统自己数据库里集合 {name} 的表一直被别的程序占着写（{}）：这次发布没有做，稍后再发布。", e.said)))?;
        let done = (|| -> Result<(), String> {
            let said = super::said;
            let cols: HashSet<String> = db.columns(name).map_err(said)?.into_iter().map(|c| c.name).collect();
            for f in &def.fields {
                let (c, ty) = (kind.quote(&f.name), field_type(kind, f));
                match (cols.contains(&f.name), there.get(name).and_then(|o| o.field(&f.name))) {
                    (false, _) => db.batch(&format!("ALTER TABLE {t} ADD COLUMN {c} {ty}")).map_err(said)?,
                    // A field brought back keeps the column it left there: its type too, unless it is changed.
                    (true, o) if o.is_none_or(|o| field_type(kind, o) != ty) => db.batch(&format!("ALTER TABLE {t} MODIFY COLUMN {c} {ty}")).map_err(|e| format!("系统自己的数据库里，集合 {name} 的字段 {} 改不了类型（{}）：MySQL 转不过来那边已有的值时会这样，先在那边改好它们，再发布。", f.name, e.said.trim_end_matches('。')))?,
                    _ => {}
                }
                let h = super::super::hashed(&f.name);
                if f.unique && super::super::long(f) && !cols.contains(&h) {
                    db.batch(&format!("ALTER TABLE {t} ADD COLUMN {} CHAR(64) AS (SHA2({c}, 256)) VIRTUAL", kind.quote(&h))).map_err(said)?;
                }
            }
            let mine: Vec<String> = super::few(db, "SELECT DISTINCT INDEX_NAME AS i FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? AND INDEX_NAME LIKE 'hc:%'", &[json!(name)])?.iter().filter_map(|r| r["i"].as_str().map(String::from)).collect();
            let wanted: Vec<(String, String)> = super::super::index_names(def).into_iter().zip(create(kind, def).into_iter().skip(1)).collect();
            for gone in mine.iter().filter(|i| !wanted.iter().any(|(w, _)| w == *i)) {
                db.batch(&format!("ALTER TABLE {t} DROP INDEX {}", kind.quote(gone))).map_err(said)?;
            }
            for (_, sql) in wanted.iter().filter(|(w, _)| !mine.contains(w)) {
                db.batch(sql).map_err(|e| format!("集合 {name} 的索引建不了（唯一的字段里有重复的值？）：{}", e.said))?;
            }
            for trigger in mysql_triggers(name) {
                db.batch(&format!("DROP TRIGGER IF EXISTS {trigger}")).map_err(said)?;
            }
            for sql in table(kind, def) {
                db.batch(&sql).map_err(said)?;
            }
            Ok(())
        })();
        let _ = db.batch("UNLOCK TABLES");
        done.map_err(fail)?;
    }
    Ok(())
}

/// Postgres's table `new.name` changed in place from `old`'s definition, in the release's transaction: its indexes
/// taken away (made again after its rows), each field's column taken away, added, or changed to its new type by the
/// server's own conversion. A value there the server cannot convert, or something of another program's on a column
/// that goes, stops the release, in the server's words.
fn change(db: &mut dyn Driver, old: &CollectionDef, new: &CollectionDef) -> Result<(), String> {
    let q = |n: &str| Kind::Postgres.quote(n);
    let t = q(&new.name);
    for name in super::super::index_names(old) {
        db.batch(&format!("DROP INDEX IF EXISTS {}", q(&name))).map_err(super::said)?;
    }
    let refused = |f: &str, e: Fail| format!("系统自己的数据库里，集合 {} 的字段 {f} 改不了（{}）：那边已有的值转不过来，或者别的程序在这张表上建的索引、触发器或视图用到它时会这样，先在那边改好，再发布。", new.name, e.said.trim_end_matches('。'));
    for f in old.fields.iter().filter(|f| new.field(&f.name).is_none()) {
        db.batch(&format!("ALTER TABLE {t} DROP COLUMN {}", q(&f.name))).map_err(|e| refused(&f.name, e))?;
    }
    for f in &new.fields {
        let (c, ty) = (q(&f.name), field_type(Kind::Postgres, f));
        match old.field(&f.name) {
            None => db.batch(&format!("ALTER TABLE {t} ADD COLUMN {c} {ty}")).map_err(super::said)?,
            Some(o) if field_type(Kind::Postgres, o) != ty => db.batch(&format!("ALTER TABLE {t} ALTER COLUMN {c} TYPE {ty} USING {c}::{ty}")).map_err(|e| refused(&f.name, e))?,
            Some(_) => {}
        }
    }
    Ok(())
}

/// `moved::follow` on a server, in the release's transaction there: the tables made to follow the definitions it puts
/// live (on Postgres here, a new table with its triggers, a changed one by `change`; on MySQL by `prepare`, before),
/// then each record data.db has live written as it has it now (`lock_row`, `write_row`), but one held back or whose
/// line there data.db has not copied (another program changed it since), and every one of a table another program
/// emptied; Postgres's indexes after the rows; `_collections` naming the new definitions; a row held back looked at
/// again under its new definition. The lines the release's own writes made are noted as copied.
pub(super) fn follow(data: &Connection, db: &mut dyn Driver, release: Option<&Release>) -> Result<(), NotPushed> {
    let Some(release) = release else { return Ok(()) };
    let fail = |e: String| failed(e);
    let dbe = |e: crate::db::Error| failed(super::db(e));
    let kind = kind_of(db).map_err(fail)?;
    let there = defs_there(db).map_err(fail)?;
    let changing: Vec<&CollectionDef> = release.defs.iter().filter(|d| there.get(&d.name) != Some(*d)).collect();
    if changing.is_empty() {
        return Ok(());
    }
    let copied = copied(data).map_err(fail)?;
    let due = due_lines(db, &copied).map_err(|e| fail(e.said))?;
    let mine: HashSet<i64> = release.targets.iter().filter_map(|t| t.strip_prefix("record:")?.parse().ok()).collect();
    let mut wrote = vec![];
    for def in changing {
        let name = &def.name;
        if kind == Kind::Postgres {
            match there.get(name) {
                Some(old) => change(db, old, def).map_err(fail)?,
                None => {
                    if !present(db, kind, &[name]).map_err(fail)?.is_empty() {
                        return Err(failed(format!("系统自己的数据库里已经有一张叫 {name} 的表，和集合同名：这次发布没有做。先在那边给那张表换个名字，或者给集合换个名字。")));
                    }
                    db.batch(&create(kind, def)[0]).map_err(|e| failed(super::said(e)))?;
                    for sql in table(kind, def) {
                        db.batch(&sql).map_err(|e| failed(super::said(e)))?;
                    }
                }
            }
        }
        let held = |data: &Connection| -> Result<Vec<(i64, bool)>, NotPushed> {
            let mut st = data.prepare("SELECT id, draft FROM own_held WHERE tbl = ?1 ORDER BY id").map_err(dbe)?;
            st.query_map([name], |r| Ok((r.get(0)?, r.get(1)?))).map_err(dbe)?.collect::<Result<_, _>>().map_err(dbe)
        };
        let mut left: HashSet<i64> = held(data)?.into_iter().map(|(id, _)| id).collect();
        left.extend(due.iter().filter(|l| l.tbl == *name).map(|l| l.id));
        if !left.contains(&0) {
            // A piece at a time (`live_pieces`); a write refused there ends the walk, said as it was.
            let mut refused_there: Option<NotPushed> = None;
            let walked = super::live_pieces(data, name, &mut |piece| {
                for (_, rec) in &piece {
                    let id = rec["id"].as_i64().unwrap_or_default();
                    if left.contains(&id) {
                        continue;
                    }
                    let refused = || super::changed_there(id, name, false);
                    let written = lock_row(db, name, id, &copied, &refused).and_then(|row_there| {
                        write_row(db, def, &cells(def, rec), row_there, &refused).map_err(|mut e| {
                            e.said = format!("集合 {name} 的记录 {id} 写不进系统自己的数据库：{}", e.said);
                            e
                        })
                    });
                    if let Err(e) = written {
                        refused_there = Some(e);
                        return Err(String::new());
                    }
                    wrote.push(id);
                }
                Ok(())
            });
            if let Some(e) = refused_there {
                return Err(e);
            }
            walked.map_err(fail)?;
        }
        if kind == Kind::Postgres {
            for sql in &create(kind, def)[1..] {
                db.batch(sql).map_err(|e| failed(format!("系统自己的数据库里，集合 {name} 的唯一的字段有重复的值（算上没放到网站上的行），建不了唯一的索引（{}）：先在那边改掉重复的，再发布。", e.said.trim_end_matches('。'))))?;
            }
        }
        let wrote_def = (|| {
            if let Some(sql) = open_defs(kind, true) {
                db.batch(sql)?;
            }
            let upsert = match kind {
                Kind::Postgres => "INSERT INTO _collections(name, definition) VALUES (?, ?) ON CONFLICT (name) DO UPDATE SET definition = EXCLUDED.definition",
                _ => "INSERT INTO _collections(name, definition) VALUES (?, ?) ON DUPLICATE KEY UPDATE definition = VALUES(definition)",
            };
            db.run(upsert, &[json!(name), json!(json!(def).to_string())], Want::Run)?;
            if let Some(sql) = open_defs(kind, false) {
                db.batch(sql)?;
            }
            Ok::<(), Fail>(())
        })();
        wrote_def.map_err(|e| failed(super::said(e)))?;
        for (id, _) in held(data)? {
            let rows = super::few(db, &format!("SELECT {} FROM {} WHERE id = ?", columns(def).iter().map(|c| kind.quote(c)).collect::<Vec<_>>().join(", "), kind.quote(name)), &[json!(id)]).map_err(fail)?;
            super::copy_in(data, def, id, rows.first().map(|r| row(def, r)).as_deref()).map_err(fail)?;
        }
        for (id, _) in held(data)?.into_iter().filter(|(id, draft)| !draft && !mine.contains(id)) {
            data.execute("DELETE FROM own_out WHERE id = ?1", [id]).map_err(dbe)?;
        }
    }
    note_own(data, db, &wrote)
}

/// `moved::new_id` on a server (`db`, a connection of its own, no transaction there): the counter's next number taken
/// there first, so no row another program adds takes it; data.db's next id raised to it, the record inserted
/// (`insert`), and the counter raised past the id data.db gave when that is higher. A number taken and not used
/// leaves a gap in the ids, nothing more.
pub(super) fn new_id(data: &Connection, db: &mut dyn Driver, insert: impl FnOnce() -> Result<i64, String>) -> Result<i64, String> {
    let kind = kind_of(db)?;
    let next = match kind {
        Kind::Postgres => super::few(db, "SELECT nextval('_hc_ids') AS n", &[])?,
        _ => {
            db.run("INSERT INTO _hc_ids() VALUES ()", &[], Want::Run).map_err(super::said)?;
            super::few(db, "SELECT LAST_INSERT_ID() AS n", &[])?
        }
    };
    let next = next.first().and_then(|r| int(&r["n"])).ok_or("系统自己的数据库没有给出下一个记录编号")?;
    super::keep_ids(data, next - 1)?;
    let id = insert()?;
    if id > next {
        raise(db, kind, id)?;
    }
    Ok(id)
}

/// `n` numbers taken from the counter there (`moved::new_ids`), each past `above` (data.db's highest id): the counter
/// raised to it first when one was not. Not in a row when another program takes numbers meanwhile.
pub(super) fn take_ids(db: &mut dyn Driver, n: usize, above: i64) -> Result<Vec<i64>, String> {
    let kind = kind_of(db)?;
    let take = |db: &mut dyn Driver| -> Result<Vec<i64>, String> {
        let mut ids = Vec::with_capacity(n);
        while ids.len() < n {
            match kind {
                Kind::Postgres => {
                    let rows = super::few(db, &format!("SELECT nextval('_hc_ids') AS n FROM generate_series(1, {})", (n - ids.len()).min(PAGE)), &[])?;
                    ids.extend(rows.iter().filter_map(|r| int(&r["n"])));
                }
                _ => {
                    db.run("INSERT INTO _hc_ids() VALUES ()", &[], Want::Run).map_err(super::said)?;
                    ids.extend(super::few(db, "SELECT LAST_INSERT_ID() AS n", &[])?.first().and_then(|r| int(&r["n"])));
                }
            }
        }
        Ok(ids)
    };
    let ids = take(db)?;
    if ids.iter().all(|id| *id > above) {
        return Ok(ids);
    }
    raise(db, kind, above)?;
    take(db)
}

/// The counter there raised to `id` at least: on Postgres under the advisory lock the trigger's raise takes, let go
/// at once; on MySQL a number written into its AUTO_INCREMENT table, which raises it past that.
fn raise(db: &mut dyn Driver, kind: Kind, id: i64) -> Result<(), String> {
    match kind {
        Kind::Postgres => {
            db.batch(&format!("SELECT pg_advisory_lock({IDS_KEY})")).map_err(super::said)?;
            let done = db.run("SELECT setval('_hc_ids', ?) AS n FROM _hc_ids WHERE (CASE WHEN is_called THEN last_value ELSE 0 END) < ?", &[json!(id), json!(id)], Want::All).map(drop);
            let _ = db.batch(&format!("SELECT pg_advisory_unlock({IDS_KEY})"));
            done.map_err(super::said)
        }
        _ => db.run("INSERT IGNORE INTO _hc_ids(n) VALUES (?)", &[json!(id)], Want::Run).map(drop).map_err(super::said),
    }
}

/// The statement that writes an environment's release line there (`moved::note_release`).
pub(super) fn release_line(kind: Kind) -> &'static str {
    match kind {
        Kind::Postgres => "INSERT INTO _hc_releases(harness, token, actor, note, targets, fingerprint) VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (harness) DO UPDATE SET token = EXCLUDED.token, actor = EXCLUDED.actor, note = EXCLUDED.note, targets = EXCLUDED.targets, fingerprint = EXCLUDED.fingerprint",
        _ => "REPLACE INTO _hc_releases(harness, token, actor, note, targets, fingerprint) VALUES (?, ?, ?, ?, ?, ?)",
    }
}

/// `moved::caught_up` on a server, `db` its connection there, kept by the caller: a look at the log first, outside
/// data.db's write lock; with nothing to copy, nothing to write and nothing held back, nothing more. Else data.db's
/// write lock, then a transaction there (`exchange`, the system's version kept in a conflict), committed there and
/// then in data.db. Then the lines copied are swept away there, a failure of that said in the log only.
pub(super) fn caught_up(data: &Connection, db: &mut dyn Driver, wait: std::time::Duration) -> Result<(), String> {
    let kind = kind_of(db)?;
    // Its first answer within the caller's wait (`caught_up_there`: the background look's `WAIT`): a server that does
    // not answer, or a log another program holds, holds the system's writer that long at most. Once it answers, no
    // limit: a long log is read whole, and copied whole; each wait for a row's lock there has `wait`.
    // The lock wait first: a connection kept from the last look has that look's.
    lock_wait(db, kind, wait)?;
    super::few(db, "SELECT 1 AS one FROM _hc_changes LIMIT 1", &[])?;
    db.stop_at(None);
    let copied = copied(data)?;
    let due = due_lines(db, &copied).map_err(super::said)?;
    if !due.is_empty() || super::outbox(data)? || super::holds(data)? {
        let tx = data.savepoint("hc_own_catch_up").map_err(super::db)?;
        db.begin(Begin::Trial).map_err(super::said)?;
        if let Err(e) = exchange(data, db, Both::Theirs, false) {
            db.rollback();
            return Err(e.said);
        }
        db.commit().map_err(super::said)?;
        tx.release().map_err(super::db)?;
    }
    if let Err(e) = sweep(db, kind, data) {
        eprintln!("{} {}", crate::appdata::utc_now(), e.said);
    }
    Ok(())
}
