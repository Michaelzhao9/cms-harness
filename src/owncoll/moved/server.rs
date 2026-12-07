//! The bookkeeping of a system's content in a database on a server (Postgres, MySQL), the counterpart of the SQLite
//! statements in `moved`: the one counter every collection's record numbers come from (`_hc_ids`), the releases, the
//! last batch, the place, a row's numbers and versions on each collection table, and the guard on `_collections`.
//! Statements only, one each; nothing here opens a database. The log of changed rows is not here yet: how it is read
//! without a lock on the server is the lead's to accept first.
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

use super::super::Kind;
use super::TOP_ID;
use crate::schema::CollectionDef;

/// What `_collections` refuses to anyone but the harness.
const FIXED: &str = "_collections 是 harness 搬内容时记下的集合定义，不能改";

/// Postgres's advisory lock key for raising `_hc_ids` (the bytes of "hc_ids").
const IDS_KEY: i64 = 0x68_63_5f_69_64_73;

/// The removal statements, as the place's comment says them on each kind.
fn removal_said(kind: Kind) -> &'static str {
    match kind {
        Kind::Postgres => "DROP FUNCTION _hc_before(), _hc_fixed() CASCADE; DROP TABLE _hc_releases, _hc_batch, _hc_place; DROP SEQUENCE _hc_ids;",
        _ => "DROP TABLE _hc_releases, _hc_batch, _hc_place, _hc_ids, and each trigger whose name begins _hc_ (DROP TRIGGER ...).",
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
            ]
        }
        Kind::Mysql => vec![
            "CREATE TABLE _hc_ids(n BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY)".into(),
            "CREATE TABLE _hc_releases(harness VARCHAR(191) PRIMARY KEY, token VARCHAR(64) NOT NULL, actor TEXT NOT NULL, note MEDIUMTEXT NOT NULL, targets MEDIUMTEXT NOT NULL, fingerprint VARCHAR(191) NOT NULL) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin".into(),
            "CREATE TABLE _hc_batch(k INT PRIMARY KEY, token BIGINT NOT NULL)".into(),
            format!("CREATE TABLE _hc_place(k INT PRIMARY KEY, token VARCHAR(64) NOT NULL) COMMENT='{}'", note.replace('\'', "''")),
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
        Kind::Postgres => vec![format!("CREATE TRIGGER _hc_before BEFORE INSERT OR UPDATE ON {t} FOR EACH ROW EXECUTE PROCEDURE _hc_before()")],
        Kind::Mysql => {
            let named = |what: &str| q(&format!("_hc_{what}_{}", def.name));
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
            ]
        }
    }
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
            "DROP FUNCTION IF EXISTS _hc_before(), _hc_fixed() CASCADE".into(),
            "DROP TABLE IF EXISTS _hc_releases, _hc_batch, _hc_place".into(),
            "DROP SEQUENCE IF EXISTS _hc_ids".into(),
        ],
        Kind::Mysql => {
            let mut out: Vec<String> = tables.iter().flat_map(|t| ["bi", "bu"].map(|w| format!("DROP TRIGGER IF EXISTS {}", Kind::Mysql.quote(&format!("_hc_{w}_{t}"))))).collect();
            out.extend(["insert", "update", "delete"].map(|w| format!("DROP TRIGGER IF EXISTS `_hc_collections_{w}`")));
            out.push("DROP TABLE IF EXISTS _hc_releases, _hc_batch, _hc_place, _hc_ids".into());
            out
        }
    }
}
