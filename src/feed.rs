//! The change feed: each change of a live record, numbered in the order the changes were made, so a client that
//! has read a collection follows it from there (`GET /api/v1/content/<c>/changes?after=N`, or a stream of the
//! same) instead of reading it all again. Kept by the database, like a record's version: whatever writes a
//! record (a publish, a visitor, a function) is in it. What a reader is told of it goes through the collection's
//! read rule, as a list does.

use crate::db::{params, Connection};

/// A week of changes is kept; a client further behind than that reads the collection again.
pub const KEEP_DAYS: i64 = 7;
/// Changes looked at in one answer.
pub const MAX_PAGE: i64 = 100;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS record_feed(id INTEGER PRIMARY KEY AUTOINCREMENT, collection TEXT NOT NULL, record INTEGER NOT NULL,
  removed INTEGER NOT NULL DEFAULT 0, owner INTEGER, at TEXT NOT NULL DEFAULT (datetime('now')));
CREATE INDEX IF NOT EXISTS record_feed_collection ON record_feed(collection, id);
CREATE INDEX IF NOT EXISTS record_feed_at ON record_feed(at);";

/// SQLite writes one transaction at a time, so a change's number is also the order the changes became visible.
pub const TRIGGERS: &str = "
CREATE TRIGGER IF NOT EXISTS records_feed_insert AFTER INSERT ON records WHEN new.published IS NOT NULL BEGIN
  INSERT INTO record_feed(collection, record, removed, owner) VALUES (new.collection, new.id, 0, new.owner);
END;
CREATE TRIGGER IF NOT EXISTS records_feed_update AFTER UPDATE OF published ON records WHEN new.published IS NOT old.published BEGIN
  INSERT INTO record_feed(collection, record, removed, owner) VALUES (new.collection, new.id, new.published IS NULL, new.owner);
END;
CREATE TRIGGER IF NOT EXISTS records_feed_delete AFTER DELETE ON records WHEN old.published IS NOT NULL BEGIN
  INSERT INTO record_feed(collection, record, removed, owner) VALUES (old.collection, old.id, 1, old.owner);
END;";

/// Postgres runs transactions side by side, and one that took a number first may become visible last: a client
/// that had read past the later number would never see the earlier change. So a change is numbered as its
/// transaction commits, one commit at a time (key 4203), and the numbers are the order changes became visible.
pub const PG_TRIGGERS: &str = r#"
CREATE OR REPLACE FUNCTION hc_record_feed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  PERFORM pg_advisory_xact_lock(4203, hashtext(current_schema()));
  IF TG_OP = 'DELETE' THEN
    INSERT INTO record_feed(collection, record, removed, owner) VALUES (OLD.collection, OLD.id, 1, OLD.owner);
  ELSE
    INSERT INTO record_feed(collection, record, removed, owner) VALUES (NEW.collection, NEW.id, CASE WHEN NEW.published IS NULL THEN 1 ELSE 0 END, NEW.owner);
  END IF;
  RETURN NULL;
END $$;
DO $$
BEGIN
  -- A constraint trigger cannot be replaced: each is made once.
  IF NOT EXISTS (SELECT 1 FROM pg_trigger WHERE tgrelid = 'records'::regclass AND tgname = 'records_feed_insert') THEN
    CREATE CONSTRAINT TRIGGER records_feed_insert AFTER INSERT ON records DEFERRABLE INITIALLY DEFERRED
      FOR EACH ROW WHEN (NEW.published IS NOT NULL) EXECUTE FUNCTION hc_record_feed();
    CREATE CONSTRAINT TRIGGER records_feed_update AFTER UPDATE OF published ON records DEFERRABLE INITIALLY DEFERRED
      FOR EACH ROW WHEN (NEW.published IS DISTINCT FROM OLD.published) EXECUTE FUNCTION hc_record_feed();
    CREATE CONSTRAINT TRIGGER records_feed_delete AFTER DELETE ON records DEFERRABLE INITIALLY DEFERRED
      FOR EACH ROW WHEN (OLD.published IS NOT NULL) EXECUTE FUNCTION hc_record_feed();
  END IF;
END $$;"#;

/// Postgres changes no index of `records` while changes to it wait for the commit to be numbered: this numbers
/// them now, and the rest of the transaction's as they are made. The turn taken for it (key 4203) is held until
/// the commit, so the numbers are still in the order the changes became visible. (SQLite: nothing waits.)
pub fn settle(conn: &Connection) -> Result<(), String> {
    if conn.engine() == crate::db::Engine::Postgres {
        conn.execute_batch("SET CONSTRAINTS records_feed_insert, records_feed_update, records_feed_delete IMMEDIATE").map_err(db)?;
    }
    Ok(())
}

fn db(e: crate::db::Error) -> String {
    format!("读取变化失败：{e}")
}

/// Where the feed is now: every change made after this has a higher number. Never before what is forgotten, even
/// when all of it is.
pub fn cursor(conn: &Connection) -> Result<i64, String> {
    let last: i64 = conn.query_row("SELECT COALESCE(max(id), 0) FROM record_feed", [], |r| r.get(0)).map_err(db)?;
    Ok(last.max(pruned(conn)?))
}

/// The highest number already gone (`prune`): a client that asks from before it has missed changes.
pub fn pruned(conn: &Connection) -> Result<i64, String> {
    let n: Option<String> = conn.query_row("SELECT value FROM site_settings WHERE key = 'feed_pruned'", [], |r| r.get(0)).ok();
    Ok(n.and_then(|n| n.parse().ok()).unwrap_or(0))
}

/// What `changed` found.
pub struct Changed {
    /// Each record once, at its latest change, in the order of those changes, and whether it is gone.
    pub records: Vec<(i64, bool)>,
    /// The number to ask from next time.
    pub cursor: i64,
    /// More changes wait after it.
    pub more: bool,
}

/// What changed in a collection after `after`, as far as `owner` (some: only that member's records) lets it be
/// looked at.
pub fn changed(conn: &Connection, collection: &str, after: i64, owner: Option<i64>, limit: i64) -> Result<Changed, String> {
    let now = cursor(conn)?;
    let rows: Vec<(i64, i64, bool)> = conn
        .prepare("SELECT id, record, removed FROM record_feed WHERE collection = ?1 AND id > ?2 AND id <= ?3 AND (?4 IS NULL OR owner = ?4) ORDER BY id LIMIT ?5")
        .and_then(|mut s| s.query_map(params![collection, after, now, owner, limit + 1], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)))?.collect())
        .map_err(db)?;
    let more = rows.len() as i64 > limit;
    let rows = &rows[..rows.len().min(limit as usize)];
    // Past the last change looked at; with nothing more, past every change so far, even other collections' and
    // other members': the next question starts there.
    let next = if more { rows.last().map_or(after, |r| r.0) } else { now.max(after) };
    let mut latest: Vec<(i64, i64, bool)> = vec![];
    for &(id, record, removed) in rows.iter().rev() {
        if !latest.iter().any(|l| l.1 == record) {
            latest.push((id, record, removed));
        }
    }
    latest.reverse();
    Ok(Changed { records: latest.into_iter().map(|(_, record, removed)| (record, removed)).collect(), cursor: next, more })
}

/// Forgets the changes older than `KEEP_DAYS`, and remembers how far that went.
pub fn prune(conn: &Connection) -> Result<(), String> {
    // The cutoff is asked first and compared as a value. Postgres takes `datetime()` for volatile, and compared with
    // it held the writer while it went through every change kept: 80 ms at 180k changes, every 20 seconds.
    let cutoff: String = conn.query_row(&format!("SELECT datetime('now', '-{KEEP_DAYS} days')"), [], |r| r.get(0)).map_err(db)?;
    let gone: Option<i64> = conn.query_row("SELECT max(id) FROM record_feed WHERE at < ?1", [&cutoff], |r| r.get(0)).map_err(db)?;
    if let Some(n) = gone {
        conn.execute("DELETE FROM record_feed WHERE id <= ?1", [n]).map_err(db)?;
        conn.execute("INSERT INTO site_settings(key, value) VALUES ('feed_pruned', ?1) ON CONFLICT (key) DO UPDATE SET value = excluded.value", [n.to_string()]).map_err(db)?;
    }
    Ok(())
}
