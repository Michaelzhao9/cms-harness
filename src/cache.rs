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
//!
//! A hit compares the page's counters with the ones this server last read, not with the database's own: read again
//! once they are `FRESH` old, and at once after this server writes (`Cache::wrote`, as its writer lets go). So a
//! hit asks the database nothing, a publish here is seen by the very next request, and one made by another server
//! on the same database (which says nothing to this one) within `FRESH`.

use crate::db::{params_from_iter, Connection};
use axum::body::Bytes;
use axum::http::{header, HeaderName, HeaderValue};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Smaller answers are not worth gzipping: gzip's own header and the work take back most of what it saves.
pub const GZIP_MIN: usize = 1024;

/// Whether an answer of this `Content-Type` is text that gzip shrinks: pages, styles, scripts, JSON, XML, SVG.
/// Event streams are not, whatever their length.
pub fn compressible(kind: &str) -> bool {
    let kind = kind.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    match kind.split_once('/') {
        Some(("text", sub)) => sub != "event-stream",
        Some(("application", sub)) => matches!(sub, "json" | "javascript" | "xml") || sub.ends_with("+json") || sub.ends_with("+xml"),
        Some(("image", "svg+xml")) => true,
        _ => false,
    }
}

/// `bytes` gzipped.
pub fn gzip(bytes: &[u8]) -> Bytes {
    use std::io::Write;
    let mut gz = flate2::write::GzEncoder::new(Vec::with_capacity(bytes.len() / 4), flate2::Compression::default());
    // Writing to memory does not fail.
    let _ = gz.write_all(bytes);
    gz.finish().unwrap_or_default().into()
}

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

/// How long what this server read of the database is trusted for a hit (`Recent`): the longest a page another
/// server outdated is still served here.
pub const FRESH: Duration = Duration::from_millis(100);

/// Something every request asks the database, as this server last read it: read again once it is `FRESH` old, or
/// once this server has written since (`Cache::writes`).
pub struct Recent<T> {
    last: Mutex<Option<Held<T>>>,
}

struct Held<T> {
    value: T,
    /// When it was read, and the count of writes it was read at.
    at: Instant,
    seen: u64,
    /// When `last_or` last found the database too busy to read it again: it goes on with this value until `FRESH`
    /// after, rather than try again for every request. That makes the value no fresher (`fresh`, `get`).
    busy: Option<Instant>,
}

impl<T: Clone> Held<T> {
    /// The value, while it is fresh; or, with `busy`, while the database was found busy a moment ago.
    fn good(&self, writes: u64, busy: bool) -> Option<T> {
        let fresh = self.seen == writes && self.at.elapsed() < FRESH;
        (fresh || (busy && self.busy.is_some_and(|b| b.elapsed() < FRESH))).then(|| self.value.clone())
    }
}

impl<T> Default for Recent<T> {
    fn default() -> Self {
        Recent { last: Mutex::new(None) }
    }
}

thread_local! {
    /// Inside `at_once`: whether what runs there has needed to wait yet.
    static AT_ONCE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// `f`, run on what is in memory alone: every `Recent` it asks answers from what it holds while that is fresh, and
/// reads nothing. `None` when it would have had to read the database or wait for whoever is reading it (what it
/// made then is thrown away): the caller runs it again where waiting is allowed. So the async threads answer the
/// common request themselves and hand on only what needs the database.
pub fn at_once<T>(f: impl FnOnce() -> T) -> Option<T> {
    /// Puts back the mode around this one, even when `f` panics (the thread goes on to other requests), and tells
    /// the one around it that this one waited.
    struct Outer(Option<bool>);
    impl Drop for Outer {
        fn drop(&mut self) {
            let waited = AT_ONCE.replace(self.0) == Some(true);
            if waited && self.0.is_some() {
                AT_ONCE.set(Some(true));
            }
        }
    }
    let outer = Outer(AT_ONCE.replace(Some(false)));
    let out = f();
    let waited = AT_ONCE.get() == Some(true);
    drop(outer);
    (!waited).then_some(out)
}

/// Says, inside `at_once`, that what runs there needed to wait, and is to be run again elsewhere; whether it is
/// inside.
pub fn would_wait() -> bool {
    let inside = AT_ONCE.get().is_some();
    if inside {
        AT_ONCE.set(Some(true));
    }
    inside
}

impl<T: Clone> Recent<T> {
    /// The value, and whether it was read just now. `read` is asked while the others wait, so requests at the same
    /// moment share its one trip; when it fails (`None`) nothing is kept. Inside `at_once` it is never asked:
    /// the value is the one held while that is fresh, else nothing.
    pub fn get(&self, writes: u64, read: impl FnOnce() -> Option<T>) -> Option<(T, bool)> {
        self.read_or(writes, read, false)
    }

    /// The value as `get` has it, for whoever must go on rather than wait for a database that is busy (where a
    /// request goes is decided from every system's, not only the one it is for). `read` starts only a read that need
    /// not wait (`System::read_now`); when it cannot (`None`) the value is the last one read, however old, and it is
    /// tried again `FRESH` later (inside `at_once` too: no request waits for it meanwhile). That value is never
    /// taken for a fresh one by `get` or `fresh`. Nothing before the first read.
    pub fn last_or(&self, writes: u64, read: impl FnOnce() -> Option<T>) -> Option<T> {
        self.read_or(writes, read, true).map(|(v, _)| v)
    }

    /// `last_or`, where nothing is no answer: before the first read, when `read` cannot be had now (every reader
    /// out, as when a system just opened is asked by many requests at once), `wait` reads, waiting for a reader. Once
    /// something was read, never waits. (Inside `at_once`, nothing waits: nothing, as `last_or`.)
    pub fn last_or_wait(&self, writes: u64, read: impl FnOnce() -> Option<T>, wait: impl FnOnce() -> Option<T>) -> Option<T> {
        self.last_or(writes, read).or_else(|| self.last_or(writes, wait))
    }

    fn read_or(&self, writes: u64, read: impl FnOnce() -> Option<T>, last_if_not: bool) -> Option<(T, bool)> {
        if AT_ONCE.get().is_some() {
            let held = self.held(writes, last_if_not);
            if held.is_none() {
                would_wait();
            }
            return held.map(|v| (v, false));
        }
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = last.as_ref().and_then(|h| h.good(writes, last_if_not)) {
            return Some((v, false));
        }
        let at = Instant::now();
        let Some(value) = read() else {
            if !last_if_not {
                return None;
            }
            let held = last.as_mut()?;
            held.busy = Some(at);
            return Some((held.value.clone(), false));
        };
        *last = Some(Held { value: value.clone(), at, seen: writes, busy: None });
        Some((value, true))
    }

    /// The value while it is still good, without reading it again: for whoever would rather go on without than
    /// wait for the database.
    /// Nor does it wait for whoever is reading it again just now (`get` holds on for as long as its read takes,
    /// which is as long as the database takes): it is asked from the async runtime, whose threads must not stop.
    pub fn fresh(&self, writes: u64) -> Option<T> {
        self.held(writes, false)
    }

    /// `fresh`; with `busy`, also the value `last_or` went on with a moment ago.
    fn held(&self, writes: u64, busy: bool) -> Option<T> {
        let last = match self.last.try_lock() {
            Ok(last) => last,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        last.as_ref()?.good(writes, busy)
    }

    fn forget(&self) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// What every page depends on, besides what it read: the site's settings and its address rules.
pub const ALWAYS: [&str; 2] = ["settings", "routes"];

/// One cached response, shared by every hit: nothing of it is copied or parsed again to answer.
pub struct Entry {
    deps: Vec<(String, i64)>,
    pub status: u16,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Bytes,
    /// The body gzipped once, for the clients that take it; none for a body too small to be worth it, or one
    /// gzip does not shrink (a picture).
    pub gz: Option<Bytes>,
    /// The same answer whatever query the address is asked with: a site file that is not a page.
    pub any_query: bool,
    /// Served until then and no longer, when it says.
    pub until: Option<Instant>,
    /// How many records it holds, for what the shield counts (`api`).
    pub items: u32,
}

impl Entry {
    /// An answer to keep (`Cache::keep`): its headers as they went out, the ones that cannot be headers left out.
    pub fn new(status: u16, headers: Vec<(String, String)>, body: Vec<u8>) -> Entry {
        let headers = headers.into_iter().filter_map(|(k, v)| Some((HeaderName::try_from(k).ok()?, HeaderValue::try_from(v).ok()?))).collect();
        Entry { deps: vec![], status, headers, body: body.into(), gz: None, any_query: false, until: None, items: 0 }
    }

    /// What it takes to keep it under `key`.
    fn size(&self, key: &str) -> usize {
        let headers: usize = self.headers.iter().map(|(k, v)| k.as_str().len() + v.len()).sum();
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
    /// Every counter, as this server last read them.
    // ponytail: the whole table each time, a few rows a site file; read only the keys kept pages depend on if a
    // site ever has tens of thousands of files.
    counters: Recent<Arc<HashMap<String, i64>>>,
    /// How many times this server's writer has let go (`wrote`).
    writes: AtomicU64,
    /// Addresses a visitor's page is being drawn for just now, each with who waits for it (`flight`).
    flights: Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
}

/// The drawing of a page for visitors under way (`Cache::flight`): when it ends, whoever waits for it looks again.
pub struct Flight<'a>(&'a Cache, String);

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        let waiting = self.0.flights.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
        if let Some(waiting) = waiting {
            waiting.notify_waiters();
        }
    }
}

#[derive(Default)]
struct Pages {
    map: HashMap<String, Arc<Entry>>,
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
    /// The cached response for `key`, when nothing it depends on has changed since: as far as this server knows,
    /// which is at most `FRESH` behind the database. `conn` is asked only when that is not fresh. `writes` is
    /// `writes()` as it was when the view `conn` reads in began (`systems::Read::writes`): the counters read there
    /// are no newer than that, whatever this server wrote while the request was reading something else.
    pub fn get(&self, conn: &Connection, writes: u64, key: &str) -> Option<Arc<Entry>> {
        let entry = self.entry(key)?;
        let same = |now: &HashMap<String, i64>| entry.deps.iter().all(|(k, n)| now.get(k).copied().unwrap_or(0) == *n);
        let all = || conn.prepare("SELECT key, n FROM epochs").and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()).ok().map(Arc::new);
        let (known, just_read) = self.counters.get(writes, all)?;
        if same(&known) {
            return Some(entry);
        }
        // Counters read a while ago may be older than the page: another server published, and this one rendered
        // from that. Asked for this page's own, rather than rendering it again until they are read anew.
        let keys: Vec<String> = entry.deps.iter().map(|(k, _)| k.clone()).collect();
        (!just_read && same(&counters(conn, &keys))).then_some(entry)
    }

    /// `get` without a connection: the cached response when what this server knows of the counters is still fresh
    /// and says nothing changed. `None` otherwise, and the caller takes a reader and asks `get`. So a page that is
    /// kept is answered without a database connection at all, on exactly the reading `get` would have trusted.
    pub fn peek(&self, key: &str) -> Option<Arc<Entry>> {
        let known = self.counters.fresh(self.writes())?;
        let entry = self.entry(key)?;
        entry.deps.iter().all(|(k, n)| known.get(k).copied().unwrap_or(0) == *n).then_some(entry)
    }

    /// What is kept under `key`, while its time lasts.
    fn entry(&self, key: &str) -> Option<Arc<Entry>> {
        let entry = self.pages.lock().unwrap_or_else(|e| e.into_inner()).map.get(key).cloned()?;
        entry.until.is_none_or(|until| Instant::now() < until).then_some(entry)
    }

    /// This server's writer is letting go: what it read of the counters may be out of date.
    pub fn wrote(&self) {
        self.writes.fetch_add(1, Ordering::SeqCst);
    }

    /// How many times this server has written (`wrote`): what `Recent` reads again after.
    pub fn writes(&self) -> u64 {
        self.writes.load(Ordering::SeqCst)
    }

    /// Keeps a response with the counters of what it read, as `conn` sees them: the connection it was rendered
    /// on, still in the view it was rendered in. Gives back the gzip copy it made, for the answer being sent.
    pub fn put(&self, conn: &Connection, key: String, deps: BTreeSet<String>, status: u16, headers: Vec<(String, String)>, body: Vec<u8>) -> Option<Bytes> {
        self.keep(conn, key, deps, Entry::new(status, headers, body))
    }

    /// `put`, of an answer made with `Entry::new` and told more of how it may be served.
    pub fn keep(&self, conn: &Connection, key: String, deps: BTreeSet<String>, mut entry: Entry) -> Option<Bytes> {
        let keys: Vec<String> = deps.into_iter().chain(ALWAYS.iter().map(|s| s.to_string())).collect::<BTreeSet<_>>().into_iter().collect();
        let now = counters(conn, &keys);
        entry.deps = keys.into_iter().map(|k| { let n = now.get(&k).copied().unwrap_or(0); (k, n) }).collect();
        let text = entry.headers.iter().find(|(k, _)| *k == header::CONTENT_TYPE).is_none_or(|(_, v)| v.to_str().is_ok_and(compressible));
        let gz = (entry.body.len() >= GZIP_MIN && text).then(|| gzip(&entry.body));
        entry.gz = gz.clone();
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
        pages.map.insert(key, Arc::new(entry));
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

    /// One visitor draws a page nothing is kept for: the first to ask for `key` gets the `Flight` and draws it; whoever asks meanwhile waits here for that, without a thread or a
    /// connection, and gets `None` once it is done, to look in the cache again. So a write to what a busy page
    /// shows has it drawn once, not once for every visitor who comes before it is kept again.
    pub async fn flight(&self, key: &str) -> Option<Flight<'_>> {
        let waiting;
        let done = {
            let mut flights = self.flights.lock().unwrap_or_else(|e| e.into_inner());
            match flights.get(key) {
                Some(w) => waiting = w.clone(),
                None => {
                    flights.insert(key.to_string(), Arc::default());
                    return Some(Flight(self, key.to_string()));
                }
            }
            // Listening before the lock is let go: the end of the drawing cannot slip in between.
            let mut done = Box::pin(waiting.notified());
            done.as_mut().enable();
            done
        };
        done.await;
        None
    }

    /// Forgets everything (after a restore swaps the database under it).
    pub fn clear(&self) {
        *self.pages.lock().unwrap_or_else(|e| e.into_inner()) = Pages::default();
        self.counters.forget();
    }
}
