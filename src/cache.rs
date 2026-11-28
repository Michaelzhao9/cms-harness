//! Rendered live pages, kept until something they used changes. A render records what it read: site files,
//! collections, the address rules. Triggers bump a counter for each of those whenever its published state changes
//! (a publish, a scheduled publish, a visitor's submission, a restore); a cached page is served only while every
//! counter it depends on is unchanged. So a dynamic site answers at the speed of a static one, and a publish
//! recomputes exactly the pages it touched, nothing more.
//!
//! The reader that renders a page and the writer that publishes are two connections, and a publish can commit
//! while a page is being rendered. What keeps that page from outliving the publish: a reader has one view of the
//! database for the whole request (`App::read`), and `put` reads the counters through that same reader. So a page
//! is always kept with the counters of the very state it was rendered from, never with newer ones; the triggers
//! bump them in the transaction that changes the content, so a later view has both or neither. The next request
//! sees the publish's counters, finds they differ, and renders again.

use crate::db::{params_from_iter, Connection};
use axum::body::Bytes;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Mutex;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS epochs(key TEXT PRIMARY KEY, n INTEGER NOT NULL);";

/// What bumps the counters. In SQLite's trigger syntax.
pub const TRIGGERS: &str = "
CREATE TRIGGER IF NOT EXISTS epochs_records_insert AFTER INSERT ON records WHEN new.published IS NOT NULL BEGIN
  INSERT INTO epochs VALUES ('c:' || new.collection, 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
  INSERT INTO epochs VALUES ('records', 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
END;
CREATE TRIGGER IF NOT EXISTS epochs_records_update AFTER UPDATE OF published, slug ON records
  WHEN new.published IS NOT NULL OR old.published IS NOT NULL BEGIN
  INSERT INTO epochs VALUES ('c:' || new.collection, 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
  INSERT INTO epochs VALUES ('records', 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
END;
CREATE TRIGGER IF NOT EXISTS epochs_records_delete AFTER DELETE ON records BEGIN
  INSERT INTO epochs VALUES ('c:' || old.collection, 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
  INSERT INTO epochs VALUES ('records', 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
END;
CREATE TRIGGER IF NOT EXISTS epochs_collections AFTER UPDATE OF published, deleted ON collections BEGIN
  INSERT INTO epochs VALUES ('c:' || new.name, 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
  INSERT INTO epochs VALUES ('routes', 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
END;
CREATE TRIGGER IF NOT EXISTS epochs_files_insert AFTER INSERT ON site_files WHEN new.published IS NOT NULL BEGIN
  INSERT INTO epochs VALUES ('f:' || new.path, 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
  INSERT INTO epochs VALUES ('routes', 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
END;
CREATE TRIGGER IF NOT EXISTS epochs_files_update AFTER UPDATE OF published ON site_files BEGIN
  INSERT INTO epochs VALUES ('f:' || new.path, 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
  INSERT INTO epochs SELECT 'routes', 1 WHERE new.path LIKE '%_item.html' OR (old.published IS NULL) != (new.published IS NULL)
    ON CONFLICT(key) DO UPDATE SET n = n + 1;
END;
CREATE TRIGGER IF NOT EXISTS epochs_files_delete AFTER DELETE ON site_files BEGIN
  INSERT INTO epochs VALUES ('f:' || old.path, 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
  INSERT INTO epochs VALUES ('routes', 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
END;
CREATE TRIGGER IF NOT EXISTS epochs_options AFTER UPDATE OF published ON options BEGIN
  INSERT INTO epochs VALUES ('settings', 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
END;
CREATE TRIGGER IF NOT EXISTS epochs_options_insert AFTER INSERT ON options WHEN new.published IS NOT NULL BEGIN
  INSERT INTO epochs VALUES ('settings', 1) ON CONFLICT(key) DO UPDATE SET n = n + 1;
END;";

/// The same for Postgres, where a trigger calls a function: one per table, which looks at what happened (`TG_OP`)
/// and bumps what SQLite's triggers on that table bump, on the same conditions.
pub const PG_TRIGGERS: &str = r#"
CREATE OR REPLACE FUNCTION hc_bump(k text) RETURNS void LANGUAGE sql AS $$
  INSERT INTO epochs VALUES (k, 1) ON CONFLICT (key) DO UPDATE SET n = epochs.n + 1 $$;

CREATE OR REPLACE FUNCTION hc_epochs_records() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF TG_OP = 'DELETE' THEN
    PERFORM hc_bump('c:' || OLD.collection), hc_bump('records');
  ELSIF TG_OP = 'INSERT' THEN
    IF NEW.published IS NOT NULL THEN PERFORM hc_bump('c:' || NEW.collection), hc_bump('records'); END IF;
  ELSIF NEW.published IS NOT NULL OR OLD.published IS NOT NULL THEN
    PERFORM hc_bump('c:' || NEW.collection), hc_bump('records');
  END IF;
  RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER epochs_records AFTER INSERT OR UPDATE OF published, slug OR DELETE ON records
  FOR EACH ROW EXECUTE FUNCTION hc_epochs_records();

CREATE OR REPLACE FUNCTION hc_epochs_collections() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  PERFORM hc_bump('c:' || NEW.name), hc_bump('routes');
  RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER epochs_collections AFTER UPDATE OF published, deleted ON collections
  FOR EACH ROW EXECUTE FUNCTION hc_epochs_collections();

CREATE OR REPLACE FUNCTION hc_epochs_files() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF TG_OP = 'DELETE' THEN
    PERFORM hc_bump('f:' || OLD.path), hc_bump('routes');
  ELSIF TG_OP = 'INSERT' THEN
    IF NEW.published IS NOT NULL THEN PERFORM hc_bump('f:' || NEW.path), hc_bump('routes'); END IF;
  ELSE
    PERFORM hc_bump('f:' || NEW.path);
    IF NEW.path LIKE '%_item.html' OR (OLD.published IS NULL) <> (NEW.published IS NULL) THEN PERFORM hc_bump('routes'); END IF;
  END IF;
  RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER epochs_files AFTER INSERT OR UPDATE OF published OR DELETE ON site_files
  FOR EACH ROW EXECUTE FUNCTION hc_epochs_files();

CREATE OR REPLACE FUNCTION hc_epochs_options() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF TG_OP = 'UPDATE' OR NEW.published IS NOT NULL THEN PERFORM hc_bump('settings'); END IF;
  RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER epochs_options AFTER INSERT OR UPDATE OF published ON options
  FOR EACH ROW EXECUTE FUNCTION hc_epochs_options();
"#;

/// What every page depends on, besides what it read: the site's settings and its address rules.
pub const ALWAYS: [&str; 2] = ["settings", "routes"];

/// One cached response. The bodies are shared, not copied, by every hit.
#[derive(Clone)]
pub struct Entry {
    deps: Vec<(String, i64)>,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Bytes,
    /// The body gzipped once, for the clients that take it; none for a body too small to be worth it.
    pub gz: Option<Bytes>,
}

impl Entry {
    /// What it takes to keep it under `key`.
    fn size(&self, key: &str) -> usize {
        let headers: usize = self.headers.iter().map(|(k, v)| k.len() + v.len()).sum();
        let deps: usize = self.deps.iter().map(|(k, _)| k.len() + 8).sum();
        // The key is held twice: in the map and in the order.
        2 * key.len() + self.body.len() + self.gz.as_ref().map_or(0, Bytes::len) + headers + deps
    }
}

/// The cache of live pages: so many, and so many bytes of them. The key holds the whole query string, so anyone
/// can ask for one page under endless addresses; past either limit the oldest pages go.
// ponytail: oldest written, not least recently read; an LRU if big sites churn through it.
#[derive(Default)]
pub struct Cache {
    pages: Mutex<Pages>,
}

#[derive(Default)]
struct Pages {
    map: HashMap<String, Entry>,
    /// The keys of `map`, oldest first.
    order: VecDeque<String>,
    bytes: usize,
}

const LIMIT: usize = 5000;
/// The bytes of pages kept (keys, headers and bodies).
pub const MAX_BYTES: usize = 64 << 20;
/// One page larger than this is not kept: a handful of them would push everything else out.
pub const MAX_ENTRY: usize = MAX_BYTES / 16;

fn counters(conn: &Connection, keys: &[String]) -> HashMap<String, i64> {
    if keys.is_empty() {
        return HashMap::new();
    }
    let marks = vec!["?"; keys.len()].join(",");
    conn.prepare(&format!("SELECT key, n FROM epochs WHERE key IN ({marks})"))
        .and_then(|mut s| s.query_map(params_from_iter(keys), |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .unwrap_or_default()
}

impl Cache {
    /// The cached response for `key`, when nothing it depends on has changed since.
    pub fn get(&self, conn: &Connection, key: &str) -> Option<Entry> {
        let entry = self.pages.lock().unwrap_or_else(|e| e.into_inner()).map.get(key).cloned()?;
        let keys: Vec<String> = entry.deps.iter().map(|(k, _)| k.clone()).collect();
        let now = counters(conn, &keys);
        entry.deps.iter().all(|(k, n)| now.get(k).copied().unwrap_or(0) == *n).then_some(entry)
    }

    /// Keeps a response with the counters of what it read, as `conn` sees them: the connection it was rendered
    /// on, still in the view it was rendered in. Gives back the gzip copy it made, for the answer being sent.
    pub fn put(&self, conn: &Connection, key: String, deps: BTreeSet<String>, status: u16, headers: Vec<(String, String)>, body: Vec<u8>) -> Option<Bytes> {
        let keys: Vec<String> = deps.into_iter().chain(ALWAYS.iter().map(|s| s.to_string())).collect::<BTreeSet<_>>().into_iter().collect();
        let now = counters(conn, &keys);
        let deps = keys.into_iter().map(|k| { let n = now.get(&k).copied().unwrap_or(0); (k, n) }).collect();
        let gz = (body.len() >= crate::web::gzip::MIN).then(|| crate::web::gzip::gzip(&body));
        let entry = Entry { deps, status, headers, body: body.into(), gz: gz.clone() };
        let size = entry.size(&key);
        let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        let pages = &mut *pages;
        // The copy it replaces goes first, so a page now too large to keep leaves no stale one behind.
        if let Some(old) = pages.map.remove(&key) {
            pages.bytes -= old.size(&key);
            pages.order.retain(|k| *k != key);
        }
        if size > MAX_ENTRY {
            return gz;
        }
        pages.bytes += size;
        pages.order.push_back(key.clone());
        pages.map.insert(key, entry);
        while pages.map.len() > LIMIT || pages.bytes > MAX_BYTES {
            let Some(oldest) = pages.order.pop_front() else { break };
            if let Some(gone) = pages.map.remove(&oldest) {
                pages.bytes -= gone.size(&oldest);
            }
        }
        gz
    }

    /// The bytes held: every page's key, headers and body.
    pub fn bytes(&self) -> usize {
        self.pages.lock().unwrap_or_else(|e| e.into_inner()).bytes
    }

    /// Forgets everything (after a restore swaps the database under it).
    pub fn clear(&self) {
        *self.pages.lock().unwrap_or_else(|e| e.into_inner()) = Pages::default();
    }
}
