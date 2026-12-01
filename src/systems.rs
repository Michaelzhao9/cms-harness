//! Systems: what the harness holds. A system is one body of data with its back end, in a database of its own; the
//! harness keeps a small ledger of its own beside them (`App::ledger`). Here is one system as the server holds it:
//! its writer and readers, and what the server keeps in memory about that one database.

use crate::db::{self, Connection};
use crate::{cache, func, search};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// One database as the server holds it, and the state that belongs to that database and to no other.
pub struct System {
    /// What the system is called: `site` for the one an environment has from the start.
    pub name: String,
    /// The folder its files are under.
    pub dir: PathBuf,
    /// Connections of their own for requests that only read (`read`). Before the writer here, so that they close
    /// before it when the server stops: the last connection to close a SQLite file folds the log into it and
    /// removes the log, and a reader cannot.
    readers: Readers,
    /// The one connection that writes: whatever may write takes its turn on it (`conn`).
    // ponytail: one writer behind a lock, so writes (function runs among them) queue. Postgres could take several
    // writers at once if write throughput matters.
    conn: Mutex<Connection>,
    /// Rendered live pages, kept until something they read is published again. Its count of writes is also what
    /// the server's short-lived readings of this database go by (`cache::Recent`).
    pub cache: cache::Cache,
    /// Where the change feed is, as last read: what every open stream asks before it looks for itself (`api`).
    pub feed_at: cache::Recent<i64>,
    /// The functions (by address) whose last run wrote: they go straight to the writer. The rest start on a reader.
    pub fn_writes: Mutex<std::collections::HashSet<String>>,
    /// The client addresses with a function run at the writer, or waiting for their turn at one (`web::func`).
    pub fn_turns: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// How many function runs wait for an outside service now (`func::OnReader`).
    pub service_waits: AtomicUsize,
    /// The site is in several languages, as the last page drawn found it: a kept page then depends on the
    /// languages a browser asks for (`pages::vary`).
    pub many_langs: AtomicBool,
}

impl System {
    /// The system `name` over `conn`, with its files under `dir`.
    pub fn new(name: &str, dir: PathBuf, conn: Connection) -> System {
        // One for each core, four at least and eight at most: each is a connection the database keeps open, with a
        // cache of its own, and on a small server a slow render must not hold up every other page.
        // ponytail: each system gets as many readers as the server has cores; share one budget across systems if
        // many systems keep many connections open.
        let max = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(4, 8);
        System {
            name: name.to_string(),
            dir,
            readers: Readers { open: conn.readers(), pool: Mutex::new(Pool { idle: vec![], made: 0, max }), back: Condvar::new() },
            conn: Mutex::new(conn),
            cache: cache::Cache::default(),
            feed_at: Default::default(),
            fn_writes: Mutex::default(),
            fn_turns: Mutex::default(),
            service_waits: Default::default(),
            many_langs: Default::default(),
        }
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

/// The writer while it is held (`System::conn`).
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

/// A connection held for one request that only reads (`System::read`).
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

/// The readers are closed while this is held (`System::pause_readers`).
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
