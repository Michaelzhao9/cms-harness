pub mod auth;
pub mod db;
pub mod store;
pub mod schema;
pub mod changes;
pub mod check;
pub mod query;
pub mod api;
pub mod media;
pub mod attach;
pub mod tools;
pub mod rehearse;
pub mod render;
pub mod requests;
pub mod routines;
pub mod rules;
pub mod site;
pub mod llm;
pub mod channels;
pub mod chatgpt;
// Claude Code is reached over a Unix socket; where there are none, a stand-in says so.
#[cfg(unix)]
pub mod claude_code;
#[cfg(not(unix))]
#[path = "claude_code_other.rs"]
pub mod claude_code;
pub mod chat;
pub mod assistant;
pub mod skills;
pub mod websearch;
pub mod members;
pub mod ops;
pub mod pages;
pub mod reach;
pub mod release;
pub mod access;
pub mod backup;
pub mod cache;
pub mod convert;
pub mod ends;
pub mod canvas;
pub mod export;
pub mod feed;
pub mod func;
pub mod calls;
pub mod hand;
pub mod hooks;
pub mod i18n;
pub mod langs;
pub mod routes;
pub mod schedule;
pub mod search;
pub mod serve;
pub mod services;
pub mod shield;
pub mod timers;
pub mod tls;
pub mod upgrade;
pub mod web;
pub mod wrap;

use crate::db::Connection;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::Instant;

pub type Shared = Arc<App>;

pub struct App {
    pub data_dir: PathBuf,
    pub origin: String,
    pub site_name: String,
    /// The origin is https: cookies get `Secure` and responses get HSTS.
    pub secure_cookies: bool,
    /// Connections of their own for requests that only read (`read`). Before the writer here, so that they close
    /// before it when the server stops: the last connection to close a SQLite file folds the log into it and
    /// removes the log, and a reader cannot.
    readers: Readers,
    /// The one connection that writes: whatever may write takes its turn on it (`conn`).
    // ponytail: one writer behind a lock, so writes (function runs among them) queue. Postgres could take several
    // writers at once if write throughput matters.
    conn: Mutex<Connection>,
    /// Admin chat conversations, in memory only.
    pub chat: chat::Store,
    /// The surfaces' assistants: each member's conversation, and what else they keep in memory. Nothing in it is
    /// the back office's assistant's, and nothing of that one's is in it.
    pub assistant: assistant::Store,
    model: RwLock<Option<Arc<dyn llm::Model>>>,
    /// The chat model the server's environment sets (`LLM_*`), set once at startup; Settings shows it read-only.
    pub env_model: OnceLock<llm::Settings>,
    /// `HC_ADMIN_ORIGIN` from the environment, set once at startup: `Some(origin)` forces separate addresses, `None`
    /// (`off`) forces one address. Unset, the choice saved in Settings → Address applies.
    pub env_admin_origin: OnceLock<Option<String>>,
    /// After a switch made here, admin requests on other hosts are still answered (GETs redirect) until then.
    pub old_admin_until: Mutex<Option<Instant>>,
    /// The one-time answer `/_hc/ping` gives while a switch checks that the new admin address reaches us.
    pub ping_nonce: Mutex<Option<String>>,
    /// The workers waiting for chat-app connections' messages, by connection (`channels::link`).
    pub channels: Mutex<std::collections::HashMap<i64, tokio::task::AbortHandle>>,
    /// The ChatGPT sign-in a builder has been offered and has not come back from.
    pub chatgpt: Mutex<chatgpt::Attempt>,
    /// Rendered live pages, kept until something they read is published again.
    pub cache: cache::Cache,
    /// The admin origin saved in Settings → Address, as last read (`App::admin_address`).
    pub admin_origin: cache::Recent<Option<String>>,
    /// `HC_END_SUBDOMAINS` from the environment, set once at startup: it decides surfaces on subdomains when set.
    pub env_end_subdomains: OnceLock<bool>,
    /// surfaces on subdomains as saved in Settings → Address, as last read (`ends::on_subdomains`).
    pub end_subdomains: cache::Recent<bool>,
    /// Where the change feed is, as last read: what every open stream asks before it looks for itself (`api`).
    pub feed_at: cache::Recent<i64>,
    /// The shield: who is asking how often, and the settings that decide what they get.
    pub shield: shield::Shield,
    /// The functions (by address) whose last run wrote: they go straight to the writer. The rest start on a reader.
    pub fn_writes: Mutex<std::collections::HashSet<String>>,
    /// The client addresses with a function run at the writer, or waiting for their turn at one (`web::func`).
    pub fn_turns: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// How many function runs wait for an outside service now (`func::OnReader`).
    pub service_waits: std::sync::atomic::AtomicUsize,
    /// The site is in several languages, as the last page drawn found it: a kept page then depends on the
    /// languages a browser asks for (`pages::vary`).
    pub many_langs: std::sync::atomic::AtomicBool,
    /// What the server has been doing, for the page that shows it (`/admin/ops`). Decides nothing.
    pub ops: ops::Ops,
}

impl App {
    /// The admin's own origin when separate addresses is on: the environment's, else the one saved in Settings →
    /// Address.
    pub fn admin_address(&self) -> Option<String> {
        use crate::db::OptionalExtension;
        match self.env_admin_origin.get() {
            Some(env) => env.clone(),
            // Asked on every request: as this server last read it, at most `cache::FRESH` ago and never before its
            // own last write, so a request does not wait on the database for it. Not kept when it could not be read.
            None => self
                .admin_origin
                .get(self.cache.writes(), || self.read().query_row("SELECT value FROM site_settings WHERE key = 'admin_origin'", [], |r| r.get::<_, String>(0)).optional().ok())
                .and_then(|(origin, _)| origin),
        }
    }

    /// The site's name: the published `site_name` setting (the draft with `draft`), else `HC_SITE_NAME`.
    pub fn name(&self, conn: &Connection, draft: bool) -> String {
        crate::changes::setting(conn, "site_name", draft).as_str().map_or_else(|| self.site_name.clone(), String::from)
    }

    pub fn new(conn: Connection, data_dir: PathBuf, origin: String, site_name: String) -> Shared {
        // One for each core, four at least and eight at most: each is a connection the database keeps open, with a
        // cache of its own, and on a small server a slow render must not hold up every other page.
        let max = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(4, 8);
        // Where the server's own key is, for the parts that seal a secret with only a connection in hand.
        services::home(&data_dir);
        let readers = Readers { open: conn.readers(), pool: Mutex::new(Pool { idle: vec![], made: 0, max }), back: Condvar::new() };
        let shield = shield::Shield::default();
        shield.load(&conn);
        Arc::new(App {
            readers,
            shield,
            data_dir,
            secure_cookies: origin.starts_with("https://"),
            origin,
            site_name,
            conn: Mutex::new(conn),
            chat: chat::Store::default(),
            assistant: assistant::Store::default(),
            model: RwLock::new(None),
            env_model: OnceLock::new(),
            env_admin_origin: OnceLock::new(),
            old_admin_until: Mutex::new(None),
            ping_nonce: Mutex::new(None),
            chatgpt: Mutex::default(),
            channels: Mutex::default(),
            cache: cache::Cache::default(),
            fn_writes: Mutex::default(),
            fn_turns: Mutex::default(),
            service_waits: Default::default(),
            ops: Default::default(),
            many_langs: Default::default(),
            admin_origin: Default::default(),
            env_end_subdomains: OnceLock::new(),
            end_subdomains: Default::default(),
            feed_at: Default::default(),
        })
    }

    /// The chat model, when one is configured.
    pub fn model(&self) -> Option<Arc<dyn llm::Model>> {
        self.model.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_model(&self, model: Arc<dyn llm::Model>) {
        *self.model.write().unwrap_or_else(|e| e.into_inner()) = Some(model);
    }

    /// The writer, for whatever may write: one holder at a time, the others wait their turn.
    pub fn conn(&self) -> Writer<'_> {
        Writer(self.conn.lock().unwrap_or_else(|e| e.into_inner()), &self.cache)
    }

    /// A connection for a request that only reads: one of the readers, which wait neither for the writer nor for
    /// each other. It sees the database as its first read finds it for as long as it is held, so it is held for
    /// one request and no longer; dropped, it goes back. Where there are no readers (a database in memory,
    /// `HC_READERS=0`, none could be opened) it is the writer, as it always was. So never take one while holding
    /// the writer or another one.
    // ponytail: a reader the database hung up on while it was idle fails the one request that finds out, and is
    // closed after it. Ask it something first if idle connections get cut where this runs.
    pub fn read(&self) -> Read<'_> {
        if let Some(conn) = self.readers.take() {
            if conn.snapshot().is_ok() {
                return Read(Held::Reader(&self.readers, Some(conn)));
            }
            self.readers.give(conn, false);
        }
        Read(Held::Writer(self.conn()))
    }

    /// A run on a reader, as this server runs it: how it gets the writer, and how many runs may wait for an outside
    /// service at once (half the readers, one at least), each holding its reader meanwhile.
    pub fn on_reader<'a>(&'a self, writer: &'a func::Upgrade<'a>, at_once: bool) -> func::OnReader<'a> {
        let most = (self.readers.lock().max / 2).max(1);
        func::OnReader { writer, at_once, waiting: &self.service_waits, most }
    }

    /// The readers now: how many are open, how many of those are idle, and how many there may be.
    pub fn readers(&self) -> (usize, usize, usize) {
        let pool = self.readers.lock();
        (pool.made, pool.idle.len(), pool.max)
    }

    /// How many readers there may be (`HC_READERS`). With none, every read uses the writer.
    pub fn set_readers(&self, max: usize) {
        let mut pool = self.readers.lock();
        // Those idle are closed and opened again as needed; those out are closed as they come back, if over.
        let idle = std::mem::take(&mut pool.idle);
        pool.made -= idle.len();
        pool.max = max;
        self.readers.back.notify_all();
    }

    /// Closes every reader, waiting for those out to come back, and opens none until what this returns is dropped:
    /// for whoever replaces the database under them (a restore). Reads meanwhile queue for the writer.
    pub fn pause_readers(&self) -> Paused<'_> {
        let mut pool = self.readers.lock();
        let max = std::mem::replace(&mut pool.max, 0);
        // Requests waiting for a reader go to the writer; from here on only this waits to be told.
        self.readers.back.notify_all();
        loop {
            let idle = std::mem::take(&mut pool.idle);
            pool.made -= idle.len();
            if pool.made == 0 {
                return Paused { readers: &self.readers, max };
            }
            pool = self.readers.back.wait(pool).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// The writer while it is held (`App::conn`).
pub struct Writer<'a>(MutexGuard<'a, Connection>, &'a cache::Cache);

impl std::ops::Deref for Writer<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.0
    }
}

impl std::ops::DerefMut for Writer<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.0
    }
}

/// How long SQLite's write-ahead log may get before a writer empties it (`Connection::trim_log`). Left to itself
/// SQLite folds it in at 4 MB, when no reader is in the way.
const LOG_LIMIT: u64 = 16 << 20;

impl Drop for Writer<'_> {
    /// What the readers leave to the writer, done before it lets go.
    fn drop(&mut self) {
        // SQLite: the log is kept from growing without end under readers that never all stop.
        self.0.trim_log(LOG_LIMIT);
        // Postgres indexes what was written for search here, not in a trigger (`search::refresh`), and a reader
        // cannot: so no writer lets go with that undone, and a search on a reader finds what was just written.
        // (One short query when nothing changed; nothing at all on SQLite.)
        let _ = search::refresh(&self.0);
        // What it wrote is committed: a cached page is not served on the page cache's old reading of the counters.
        self.1.wrote();
    }
}

/// The readers: read-only connections to the same database, opened as they are first needed.
struct Readers {
    /// Opens one more; `None` when no second connection can see the database (SQLite in memory).
    open: Option<db::Opener>,
    pool: Mutex<Pool>,
    /// Told when a reader comes back or is closed (one waiter), and when `max` changes (all of them).
    back: Condvar,
}

struct Pool {
    idle: Vec<Connection>,
    /// How many are open, idle or out.
    made: usize,
    max: usize,
}

impl Readers {
    fn lock(&self) -> MutexGuard<'_, Pool> {
        self.pool.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A reader, waiting for one to come back when all are out. `None` when there are none to be had.
    fn take(&self) -> Option<Connection> {
        let open = self.open.as_ref()?;
        let mut pool = self.lock();
        loop {
            if pool.max == 0 {
                return None;
            }
            if let Some(conn) = pool.idle.pop() {
                return Some(conn);
            }
            if pool.made == pool.max {
                pool = self.back.wait(pool).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            // Opened without the lock: the others go on taking and giving back meanwhile.
            pool.made += 1;
            drop(pool);
            match open() {
                Ok(conn) => return Some(conn),
                Err(e) => {
                    pool = self.lock();
                    pool.made -= 1;
                    // ponytail: the pool stays as small as it has got until a restart (down to none: reads use
                    // the writer). Try again after a while if a database refuses connections only for a time.
                    pool.max = pool.made;
                    eprintln!("打不开新的读连接：{e}。读请求{}。", if pool.max == 0 { "改用写连接" } else { "共用已经打开的读连接" });
                    self.back.notify_all();
                }
            }
        }
    }

    /// A reader comes back. One that is broken, or one more than are wanted now, is closed instead.
    fn give(&self, conn: Connection, sound: bool) {
        let mut pool = self.lock();
        let closed = if sound && pool.made <= pool.max {
            pool.idle.push(conn);
            None
        } else {
            pool.made -= 1;
            Some(conn)
        };
        drop(pool);
        self.back.notify_one();
        drop(closed);
    }
}

/// A connection held for one request that only reads (`App::read`).
pub struct Read<'a>(Held<'a>);

impl Read<'_> {
    /// It is the writer itself (there are no readers): taking the writer again would wait for ever.
    pub fn is_writer(&self) -> bool {
        matches!(self.0, Held::Writer(_))
    }
}

// A few are alive at a time, one for each request that reads: their size does not matter.
#[allow(clippy::large_enum_variant)]
enum Held<'a> {
    /// One of the readers, until it is given back.
    Reader(&'a Readers, Option<Connection>),
    Writer(Writer<'a>),
}

impl std::ops::Deref for Read<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        match &self.0 {
            Held::Reader(_, conn) => conn.as_ref().expect("held until dropped"),
            Held::Writer(conn) => conn,
        }
    }
}

impl Drop for Read<'_> {
    fn drop(&mut self) {
        if let Held::Reader(readers, conn) = &mut self.0 {
            if let Some(conn) = conn.take() {
                // Its view ends here: the next request it serves sees what is committed by then.
                let sound = conn.end_snapshot().is_ok();
                readers.give(conn, sound);
            }
        }
    }
}

/// The readers are closed while this is held (`App::pause_readers`).
pub struct Paused<'a> {
    readers: &'a Readers,
    max: usize,
}

impl Drop for Paused<'_> {
    fn drop(&mut self) {
        self.readers.lock().max = self.max;
        self.readers.back.notify_all();
    }
}
