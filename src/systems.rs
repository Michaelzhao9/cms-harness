//! Systems: what the harness holds. A system is one body of data with its back end, in a database of its own; the
//! harness keeps a small ledger of its own beside them (`App::ledger`). Here is one system as the server holds it:
//! its writer and readers, and what the server keeps in memory about that one database.

use crate::db::{self, Connection};
use crate::{cache, func, App};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

mod batch;
mod moving;
pub use batch::{End, Joined, BUDGET};
pub use moving::move_end;

/// One database as the server holds it, and the state that belongs to that database and to no other.
pub struct System {
    /// What the system is called: `site` for the one an environment has from the start.
    pub name: String,
    /// The folder its files are under.
    pub dir: PathBuf,
    /// The environment's data folder, where the server's own key is (`services`).
    pub home: PathBuf,
    /// Connections of their own for requests that only read (`read`). Before the writer here, so that they close
    /// before it when the server stops: the last connection to close a SQLite file folds the log into it and
    /// removes the log, and a reader cannot.
    readers: Readers,
    /// The one connection that writes: whatever may write takes its turn on it (`conn`).
    // ponytail: one writer behind a lock, so writes (function runs among them) queue, as SQLite has one writer.
    conn: Mutex<Connection>,
    /// Function runs at the writer that share one commit (`join`).
    batches: batch::Batches,
    /// Rendered live pages, kept until something they read is published again. Its count of writes is also what
    /// the server's short-lived readings of this database go by (`cache::Recent`).
    pub cache: cache::Cache,
    /// Where the change feed is, as last read: what every open stream asks before it looks for itself (`api`).
    pub feed_at: cache::Recent<i64>,
    /// Its live 端, as last read: what the front door asks of every system for every request (`ends::find`).
    pub ends: cache::Recent<Vec<crate::ends::End>>,
    /// The functions (by address) whose last run wrote: they go straight to the writer. The rest start on a reader.
    pub fn_writes: Mutex<std::collections::HashSet<String>>,
    /// The functions (by address) whose last run at the writer was quick and did nothing a batch may not: they may
    /// join a batch (`join`).
    pub fn_quick: Mutex<std::collections::HashSet<String>>,
    /// Its live functions as last loaded, and the largest body they take (`func::live`).
    pub fns: func::Kept,
    /// The client addresses with a function run at the writer, or waiting for their turn at one (`web::func`).
    pub fn_turns: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// How many function runs wait for an outside service now (`func::OnReader`).
    pub service_waits: AtomicUsize,
    /// The site is in several languages, as the last page drawn found it: a kept page then depends on the
    /// languages a browser asks for (`pages::vary`).
    pub many_langs: AtomicBool,
    /// Its own data (`appdata`) for a system taken out, when it is a SQLite file:
    /// opened the first time something asks for it, one holder at a time.
    app: Mutex<Option<Connection>>,
    /// Its own database for function runs (`appdata::Own`): connections, opened at the first run that asks, and the
    /// count of writes (`cache::Cache::writes`) its migrations were last checked at.
    own: Mutex<OwnState>,
    /// The functions whose last run only read the system's own tables: on SQLite they begin without its one write
    /// lock, side by side (`owndb::Begin::Read`). The rest take it first.
    own_reads: Mutex<std::collections::HashSet<String>>,
    /// The routes of its back end as published (`appdata::routes`), as last read: what every request to the site
    /// asks (`routes`).
    live_routes: cache::Recent<Arc<Vec<crate::appdata::Route>>>,
    /// The same, kept however old, with the count of writes it was read at: what the front door goes by before
    /// anything is read for a request (`routes_seen`). `None` until the first read.
    seen_routes: Mutex<Option<(u64, Arc<Vec<crate::appdata::Route>>)>>,
    /// What its front ends really asked for while someone ran them in the admin's preview (`wrap::saw`).
    // ponytail: in memory, so a restart forgets it; it is rebuilt by opening the preview again. Keep it in the
    // system's database if what was seen must outlast the server.
    pub asked: Mutex<Vec<crate::wrap::Seen>>,
    /// When the server next looks for runs whose own database kept what the harness did not (`appdata::settle`):
    /// never until it starts, or a commit gets no answer.
    settle_at: Mutex<Option<std::time::Instant>>,
    /// The second look `settle_soon` asks for, once the rows of that moment are old enough to be looked at.
    settle_again: Mutex<Option<std::time::Instant>>,
    /// Since when those looks have had no answer from its own database to what became of a lost commit: no
    /// connection, an ask that got none. Empty once a look got every answer it asked for. A run is said not to be
    /// known only after an hour of this (`appdata::settle`), not after one look that failed. By the wall's clock: a
    /// machine may be up for less than the hour.
    pub unanswered: Mutex<Option<std::time::SystemTime>>,
    /// The environment it is in, as its ledger names it (`App::harness_id`): what the commits it notes in its own
    /// database begin with, so that another environment on the same database leaves them alone (`appdata::settle`).
    pub harness: std::sync::OnceLock<String>,
    /// Its content lives in its own database and data.db is behind it (another program wrote there, or a write was
    /// refused there for a conflict while the writer was in a transaction): caught up on a thread of its own
    /// (`catch_up_soon`).
    own_behind: AtomicBool,
    /// That thread is at work: one at a time.
    own_catching: AtomicBool,
    /// When a reader last looked whether data.db is behind the system's own database (`look_outside`).
    own_look: cache::Recent<()>,
    /// Itself as the harness holds it, for that thread (`App::add_system`). Unset for a system the harness does not
    /// hold (a copy being taken out): it is never caught up in the background.
    pub(crate) me: std::sync::OnceLock<std::sync::Weak<System>>,
}

impl System {
    /// Its own data (`appdata`) as a SQLite file, for a system taken out: opened (and made) on first use, with every
    /// published migration it has not had yet applied first (`own_pool`; `conn`: this system's own database, where
    /// the migrations are files). Held for as long as the guard lives: one at a time. A database on a server is not
    /// reached this way, and the caller is told so.
    pub fn app(&self, conn: &Connection) -> Result<std::sync::MutexGuard<'_, Option<Connection>>, String> {
        let Some(file) = crate::appdata::file(&self.home, &self.name) else {
            return Err(crate::appdata::not_here(&self.name, "拿出去（take-out）只能用在 SQLite 的数据上"));
        };
        self.own_pool(conn, std::time::Instant::now() + std::time::Duration::from_secs(30))?;
        let mut held = self.app.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_none() {
            *held = Some(crate::appdata::open_file(&file, &self.name)?);
        }
        Ok(held)
    }

    /// The connections to its own database that runs take (`appdata::Own`), opened on first use, with every
    /// published migration it has not had yet applied first. They are checked again only once the system's
    /// database has been written to since (a publish, a version switched) or the connections were closed (a
    /// restore, a move).
    /// A publish applies the migrations it puts live itself, and is stopped by one that fails (`appdata::stage`);
    /// what is found unapplied here came another way (a backup put back, a version switched), and one that fails
    /// says so to whoever asked for the data, all of them undone. Data it already holds is copied aside first.
    /// `until`: the caller's own time limit, past which the look at what is to be done is not waited for.
    pub fn own_pool(&self, conn: &Connection, until: std::time::Instant) -> Result<Arc<crate::owndb::Pool>, String> {
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        let pool = self.pool_of(&mut own)?;
        let writes = self.cache.writes();
        if own.checked != Some(writes) {
            // Every run of the system waits for this: the look at what is to be done not past the caller's limit or
            // half a minute, for a server that stopped answering. Migrations found to do are done within
            // `appdata::MIGRATING` on a server (`migrate`).
            let until = until.min(std::time::Instant::now() + std::time::Duration::from_secs(30));
            let mut app = pool.take(Some(until))?;
            app.stop_at(Some(until));
            let done = crate::appdata::migrate(conn, &self.home, &self.name, &mut *app, || crate::appdata::backup(&self.home, &self.name, crate::owncoll::moved::is_moved(conn)?));
            pool.give(app);
            done?;
            own.checked = Some(writes);
        }
        Ok(pool)
    }

    /// The pool `own_pool` lends from, its migrations not looked at: for a system whose content is in its own
    /// database (`owncoll::moved`), whose collection tables no migration makes. Closed as the runs' are.
    pub fn own_conns(&self) -> Result<Arc<crate::owndb::Pool>, String> {
        self.pool_of(&mut self.own.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn pool_of(&self, own: &mut OwnState) -> Result<Arc<crate::owndb::Pool>, String> {
        if own.closed {
            return Err(format!("系统“{}”自己的数据正在被换下来（恢复备份、搬动），这次没有动它：稍后再试。", self.name));
        }
        Ok(own
            .pool
            .get_or_insert_with(|| {
                let (home, name) = (self.home.clone(), self.name.clone());
                Arc::new(crate::owndb::Pool::new(move |until| crate::appdata::connect_until(&home, &name, until)))
            })
            .clone())
    }

    /// Whether the last run of function `func` only read the system's own tables.
    pub fn own_reads(&self, func: &str) -> bool {
        self.own_reads.lock().unwrap_or_else(|e| e.into_inner()).contains(func)
    }

    /// What a run of function `func` did to the system's own tables: whether it wrote (or would have).
    pub fn own_learn(&self, func: &str, wrote: bool) {
        let mut reads = self.own_reads.lock().unwrap_or_else(|e| e.into_inner());
        match wrote {
            true => drop(reads.remove(func)),
            // Function files are few; past this many something is off, and what was learnt is learnt again.
            false if reads.len() >= 10_000 => reads.clear(),
            false => drop(reads.insert(func.to_string())),
        }
    }

    /// Its own data's connections closed, and kept closed (nothing opens them again) until what this returns is
    /// dropped: for whoever moves `app.db` from under them (a restore, a move). Taken after the system's writer, as
    /// everywhere; one held by a run that waits for that writer is not waited for long: the caller is told to try
    /// again instead.
    pub fn close_app(&self) -> Result<Closed<'_>, String> {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let busy = || format!("系统“{}”自己的数据（app.db）一直有运行在用，这次没有动它：稍后再试。", self.name);
        let held = loop {
            match self.app.try_lock() {
                Ok(mut held) => {
                    held.take();
                    break held;
                }
                Err(std::sync::TryLockError::Poisoned(e)) => {
                    let mut held = e.into_inner();
                    held.take();
                    break held;
                }
                Err(std::sync::TryLockError::WouldBlock) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(20)),
                Err(std::sync::TryLockError::WouldBlock) => return Err(busy()),
            }
        };
        // The runs' connections: none is lent from here on, and those lent are waited for.
        let pool = {
            let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
            own.closed = true;
            own.checked = None;
            own.peek = None;
            own.pool.take()
        };
        let closed = Closed { _app: held, own: &self.own };
        if pool.is_some_and(|p| !p.wait_idle(until)) {
            return Err(busy());
        }
        Ok(closed)
    }

    /// The system `name` over `conn`, with its files under `dir`, in the environment whose data folder is `home`.
    pub fn new(name: &str, home: PathBuf, dir: PathBuf, conn: Connection) -> System {
        // One for each core, four at least and eight at most: each is a connection the database keeps open, with a
        // cache of its own, and on a small server a slow render must not hold up every other page.
        // ponytail: each system gets as many readers as the server has cores; share one budget across systems if
        // many systems keep many connections open.
        let max = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(4, 8);
        // The writer knows whose it is: a publish finds the system's own data by it.
        conn.belongs_to(&home, name);
        // A database new under an old name counts from the start again.
        crate::site::forget_checks(&conn);
        System {
            name: name.to_string(),
            dir,
            home,
            readers: Readers { open: Mutex::new(conn.readers().map(Arc::new)), pool: Mutex::new(Pool { idle: vec![], made: 0, max }), back: Condvar::new() },
            conn: Mutex::new(conn),
            batches: Default::default(),
            cache: cache::Cache::default(),
            feed_at: Default::default(),
            ends: Default::default(),
            fn_writes: Mutex::default(),
            fn_quick: Mutex::default(),
            fns: Default::default(),
            fn_turns: Mutex::default(),
            service_waits: Default::default(),
            many_langs: Default::default(),
            app: Mutex::new(None),
            own: Mutex::default(),
            own_reads: Mutex::default(),
            live_routes: Default::default(),
            seen_routes: Mutex::new(None),
            asked: Mutex::default(),
            settle_at: Mutex::new(None),
            settle_again: Mutex::new(None),
            unanswered: Mutex::new(None),
            harness: Default::default(),
            own_behind: Default::default(),
            own_catching: Default::default(),
            own_look: Default::default(),
            me: Default::default(),
        }
    }

    /// Its content in its own database and data.db behind it: caught up on a thread of its own, one at a time, once
    /// the writer is free, waiting briefly for the system's write lock (`owncoll::moved::settle_soon`). When another
    /// program holds that lock it stays to do, and the next look (`look_outside`, `FRESH` later) tries again. No
    /// request waits for it.
    pub fn catch_up_soon(&self) {
        use std::sync::atomic::Ordering::{AcqRel, Release};
        self.own_behind.store(true, Release);
        if self.own_catching.swap(true, AcqRel) {
            return;
        }
        let Some(me) = self.me.get().and_then(std::sync::Weak::upgrade) else {
            self.own_catching.store(false, Release);
            return;
        };
        std::thread::spawn(move || {
            if me.own_behind.swap(false, AcqRel) {
                let writer = me.conn();
                if !crate::owncoll::moved::settle_soon(&writer) {
                    me.own_behind.store(true, Release);
                }
            }
            me.own_catching.store(false, Release);
        });
    }

    /// Whether a catch-up `catch_up_soon` began is still at work: a test waits for it to end, whatever the machine's
    /// speed.
    #[doc(hidden)]
    pub fn catching_up(&self) -> bool {
        self.own_catching.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Its content in its own database: at most every `FRESH`, a request that reads looks whether that database has
    /// a change data.db has not (another program's write, `owncoll::moved::behind`), on a connection kept for that,
    /// and has data.db caught up in the background (`catch_up_soon`). For a system whose content is in data.db, one
    /// read of a setting every `FRESH`.
    fn look_outside(&self, conn: &Connection) {
        self.own_look.get(0, || {
            // Not waited for: a run's migrations hold it for as long as they take (`own_pool`). Looked at next time.
            let mut own = match self.own.try_lock() {
                Ok(own) => Some(own),
                Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => None,
            };
            let behind = own.as_mut().is_some_and(|own| !own.closed && crate::owncoll::moved::behind(conn, &mut own.peek));
            drop(own);
            if behind || self.own_behind.load(std::sync::atomic::Ordering::Acquire) {
                self.catch_up_soon();
            }
            Some(())
        });
    }

    /// The server looks soon for runs whose own database kept what the harness did not (`appdata::settle`), and
    /// again two minutes later: a look sees only rows over a minute old (`Driver::unsettled`), and the first may
    /// come before those of a commit just lost, or of a stop just before this start, are.
    pub fn settle_soon(&self) {
        let now = std::time::Instant::now();
        *self.settle_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
        *self.settle_again.lock().unwrap_or_else(|e| e.into_inner()) = Some(now + std::time::Duration::from_secs(120));
    }

    /// Looks for them, when it is time: soon after `settle_soon` and two minutes on, then every hour, and a minute
    /// after a look that did not get through or left rows for the next.
    pub fn settle_when_due(&self) {
        let now = std::time::Instant::now();
        {
            let mut at = self.settle_at.lock().unwrap_or_else(|e| e.into_inner());
            if !at.is_some_and(|at| at <= now) {
                return;
            }
            // Empty while it looks: a `settle_soon` meanwhile is kept for the next tick.
            *at = None;
        }
        let next = match crate::appdata::settle(self) {
            Ok((_, false)) => std::time::Duration::from_secs(3600),
            Ok((_, true)) => std::time::Duration::from_secs(60),
            Err(e) => {
                eprintln!("system {}: the look at its own database's commits did not get through: {e}", self.name);
                std::time::Duration::from_secs(60)
            }
        };
        let again = self.settle_again.lock().unwrap_or_else(|e| e.into_inner()).take();
        let mut at = self.settle_at.lock().unwrap_or_else(|e| e.into_inner());
        *at = Some(next_look(now, next, *at, again));
    }

    /// `routes`, taking a reader only when they are read again: a request whose routes are fresh asks no
    /// connection, and inside `cache::at_once` none is ever taken.
    pub fn routes_now(&self) -> Arc<Vec<crate::appdata::Route>> {
        match self.live_routes.fresh(self.cache.writes()) {
            Some(routes) => routes,
            // Thrown away by `at_once`, which runs it again where it may wait.
            None if cache::would_wait() => Arc::default(),
            // The reader is taken before their lock, as by every caller of `routes`: one that waited for a reader
            // while holding it would wait for ever on requests that hold readers and wait for it. With every reader
            // out, as last read: where a request goes is decided from other systems' routes too, and no request
            // waits for a system that is busy when it is not the one it is for.
            None => match self.read_now() {
                Some(conn) => self.routes(&conn),
                None => self.live_routes.last_or(self.cache.writes(), || None).unwrap_or_default(),
            },
        }
    }

    /// The routes of its back end as published, read again (on `conn`, one of its own connections) once what is
    /// held is no longer fresh. A routes file that cannot be read is no routes, as when it is served.
    pub fn routes(&self, conn: &Read) -> Arc<Vec<crate::appdata::Route>> {
        let writes = conn.writes();
        let read = || Some(Arc::new(crate::inbox::open(conn, crate::appdata::routes(conn, true).ok().flatten().unwrap_or_default())));
        match self.live_routes.get(writes, read) {
            Some((routes, true)) => {
                *self.seen_routes.lock().unwrap_or_else(|e| e.into_inner()) = Some((writes, routes.clone()));
                routes
            }
            Some((routes, false)) => routes,
            None => Arc::default(),
        }
    }

    /// Its published routes as last read, however long ago, with no query; and whether they should be read again
    /// (never read, or the system was written to since).
    pub fn routes_seen(&self) -> (Arc<Vec<crate::appdata::Route>>, bool) {
        match self.seen_routes.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some((at, routes)) => (routes.clone(), *at != self.cache.writes()),
            None => (Arc::default(), true),
        }
    }

    /// The bytes of its site files stored by reference: `<dir>/site-files` (`site::Stored::Blob`).
    pub fn site_files(&self) -> PathBuf {
        self.dir.join(crate::site::FILES_DIR)
    }

    /// Its uploads: `<dir>/uploads`, members' own in `m/` under it.
    pub fn uploads(&self) -> PathBuf {
        self.dir.join("uploads")
    }

    /// Where thumbnails of its pictures are kept.
    pub fn thumbs(&self) -> PathBuf {
        self.dir.join("thumbs")
    }

    /// The address its uploads are served at: `/uploads/` for system `site`, `/uploads/~<name>/` for another.
    pub fn upload_url(&self) -> String {
        match self.name.as_str() {
            SITE => "/uploads/".into(),
            name => format!("/uploads/~{name}/"),
        }
    }

    /// The writer, for whatever may write: one holder at a time, the others wait their turn.
    pub fn conn(&self) -> Writer<'_> {
        cache::would_wait();
        let writer = Writer(self.conn.lock().unwrap_or_else(|e| e.into_inner()), &self.cache);
        self.commit_open(&writer);
        writer
    }

    /// The writer, waited for until `until` at most (none: as long as it takes).
    // ponytail: asks again every 2 ms; a lock that waits with a limit if many runs wait this way.
    pub fn conn_until(&self, until: Option<std::time::Instant>) -> Option<Writer<'_>> {
        let Some(until) = until else { return Some(self.conn()) };
        cache::would_wait();
        loop {
            let held = match self.conn.try_lock() {
                Ok(held) => held,
                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    continue;
                }
                Err(std::sync::TryLockError::WouldBlock) => return None,
            };
            let writer = Writer(held, &self.cache);
            self.commit_open(&writer);
            return Some(writer);
        }
    }

    /// A connection for a request that only reads: one of the readers, which wait neither for the writer nor for
    /// each other. It sees the database as its first read finds it for as long as it is held, so it is held for
    /// one request and no longer; dropped, it goes back. Where there are no readers (a database in memory,
    /// `HC_READERS=0`, none could be opened) it is the writer, as it always was. So never take one while holding
    /// the writer or another one.
    // ponytail: a reader the database hung up on while it was idle fails the one request that finds out, and is
    // closed after it. Ask it something first if idle connections get cut where this runs.
    pub fn read(&self) -> Read<'_> {
        self.reading(true).expect("waits until it has one")
    }

    /// `read`, but nothing rather than waiting: while every reader is out (where there are none, while the writer
    /// is held). For what decides where a request goes, which goes on with what it last read instead.
    pub fn read_now(&self) -> Option<Read<'_>> {
        self.reading(false)
    }

    fn reading(&self, wait: bool) -> Option<Read<'_>> {
        // Inside `cache::at_once`, where nothing may wait: what is made with it is thrown away and made again
        // where waiting is allowed.
        cache::would_wait();
        // Before the view begins: whatever this server writes later is not in what it reads.
        let writes = self.cache.writes();
        if let Some(conn) = self.readers.take(wait)? {
            self.look_outside(&conn);
            if conn.snapshot().is_ok() {
                return Some(Read(Held::Reader(&self.readers, Some(conn)), writes));
            }
            self.readers.give(conn, false);
        }
        let writer = match self.conn.try_lock() {
            Ok(writer) => writer,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) if wait => self.conn.lock().unwrap_or_else(|e| e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let writer = Writer(writer, &self.cache);
        // What a batch of runs has not committed is not read here.
        self.commit_open(&writer);
        self.look_outside(&writer);
        Some(Read(Held::Writer(writer, std::cell::Cell::new(false)), writes))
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

    /// Whether its reads go apart from its writer: a database more than one connection can open, readers allowed.
    pub fn has_readers(&self) -> bool {
        self.readers.open.lock().unwrap_or_else(|e| e.into_inner()).is_some() && self.readers.lock().max > 0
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

/// What a system keeps of its own database's connections for runs (`System::own_pool`).
#[derive(Default)]
struct OwnState {
    pool: Option<Arc<crate::owndb::Pool>>,
    checked: Option<u64>,
    /// Closed for whoever moves the data from under them (`System::close_app`).
    closed: bool,
    /// The connection a look at the system's database is made on (`System::look_outside`).
    peek: Option<Box<dyn crate::owndb::Driver>>,
}

/// A system's own data closed while this is held (`System::close_app`).
pub struct Closed<'a> {
    _app: MutexGuard<'a, Option<Connection>>,
    own: &'a Mutex<OwnState>,
}

impl Drop for Closed<'_> {
    fn drop(&mut self) {
        self.own.lock().unwrap_or_else(|e| e.into_inner()).closed = false;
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
        // A batch of runs left open for the next run (`Joined::finish`): whoever commits it does what follows.
        if self.0.in_transaction() {
            return;
        }
        // SQLite: the log is kept from growing without end under readers that never all stop.
        self.0.trim_log(LOG_LIMIT);
        // What it wrote is committed: a cached page is not served on the page cache's old reading of the counters.
        self.1.wrote();
    }
}

/// The readers: read-only connections to the same database, opened as they are first needed.
struct Readers {
    /// Opens one more; `None` when no second connection can see the database (SQLite in memory). Changed only
    /// with the readers paused (`System::replace`).
    open: Mutex<Option<Arc<db::Opener>>>,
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

    /// A reader, waiting for one to come back when all are out; not to `wait`, nothing then (the outer `None`).
    /// `Some(None)` when there are none to be had.
    fn take(&self, wait: bool) -> Option<Option<Connection>> {
        let Some(open) = self.open.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return Some(None) };
        let mut pool = self.lock();
        loop {
            if pool.max == 0 {
                return Some(None);
            }
            if let Some(conn) = pool.idle.pop() {
                return Some(Some(conn));
            }
            if pool.made == pool.max {
                if !wait {
                    return None;
                }
                pool = self.back.wait(pool).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            // Opened without the lock: the others go on taking and giving back meanwhile.
            pool.made += 1;
            drop(pool);
            match open() {
                Ok(conn) => return Some(Some(conn)),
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

/// A connection held for one request that only reads (`System::read`), and the count of this server's writes
/// (`cache::Cache::writes`) as its view began.
pub struct Read<'a>(Held<'a>, u64);

impl Read<'_> {
    /// It is the writer itself (there are no readers): taking the writer again would wait for ever.
    pub fn is_writer(&self) -> bool {
        matches!(self.0, Held::Writer(..))
    }

    /// One view of the database from here until it is dropped, as a reader always has: for a request that only
    /// reads and keeps what it made (a page, a content answer), which on the writer (no readers) would otherwise
    /// read across another server's commit and be kept with counters newer than what it shows. Not for what may
    /// write through it: a run takes its own transaction there, and a write in a view begun earlier fails when
    /// another server has committed since.
    pub fn one_view(&self) {
        if let Held::Writer(conn, viewed) = &self.0 {
            if !viewed.get() && !conn.in_transaction() && conn.snapshot().is_ok() {
                viewed.set(true);
            }
        }
    }

    /// The count of this server's writes as its view began: what is read through it is kept under (`cache::Recent`),
    /// so a write committed after it is read again for.
    pub fn writes(&self) -> u64 {
        self.1
    }
}

// A few are alive at a time, one for each request that reads: their size does not matter.
#[allow(clippy::large_enum_variant)]
enum Held<'a> {
    /// One of the readers, until it is given back.
    Reader(&'a Readers, Option<Connection>),
    /// The writer, and whether a view on it is this one's to end (`one_view`).
    Writer(Writer<'a>, std::cell::Cell<bool>),
}



impl std::ops::Deref for Read<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        match &self.0 {
            Held::Reader(_, conn) => conn.as_ref().expect("held until dropped"),
            Held::Writer(conn, _) => conn,
        }
    }
}

impl Drop for Read<'_> {
    fn drop(&mut self) {
        match &mut self.0 {
            Held::Reader(readers, conn) => {
                if let Some(conn) = conn.take() {
                    // Its view ends here: the next request it serves sees what is committed by then.
                    let sound = conn.end_snapshot().is_ok();
                    readers.give(conn, sound);
                }
            }
            // What it read in, ended (`one_view`): nothing was written in it.
            Held::Writer(conn, viewed) => {
                if viewed.get() {
                    let _ = conn.end_snapshot();
                }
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

/// The system every environment has from the start, and the one a request or a tool call that names none is for.
pub const SITE: &str = "site";

/// How long a system's name may be.
const MAX_NAME: usize = 32;

/// Whether `name` will do for a new system: lowercase letters, digits and `-`, a letter first and no `-` last, at
/// most `MAX_NAME`; not `site`, and not `ledger` (what the harness's own database is called in the code).
pub fn check_name(name: &str) -> Result<(), String> {
    let shaped = name.len() <= MAX_NAME
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with('-')
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !shaped {
        return Err(format!("系统的名字“{name}”不能用：只能用小写字母、数字和 -，小写字母开头、不以 - 结尾，最多 {MAX_NAME} 个字符。"));
    }
    if [SITE, "ledger"].contains(&name) {
        return Err(format!("系统的名字不能是“{name}”：它已经另有用处。"));
    }
    Ok(())
}

/// System `site` in the ledger's list, once: an environment from before the list has it too. (The ledger's
/// `engine` column is always `sqlite`: older versions also wrote `postgres` there.)
pub(crate) fn register_site(ledger: &Connection, title: &str) -> db::Result<()> {
    ledger.execute("INSERT INTO systems(name, title, engine, location) VALUES (?1, ?2, 'sqlite', 'systems/site/data.db') ON CONFLICT(name) DO NOTHING", db::params![SITE, title]).map(drop)
}

/// A system as the ledger lists it: (name, title, location, created_at).
type Listed = (String, String, String, String);

/// The systems the ledger lists: `site`, then the others in the order they were made.
fn listed(ledger: &Connection) -> db::Result<Vec<Listed>> {
    let mut q = ledger.prepare("SELECT name, title, location, created_at FROM systems ORDER BY name <> 'site', created_at, name")?;
    let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    rows.collect()
}

/// Each listed system's name and title.
pub(crate) fn titles(ledger: &Connection) -> Vec<(String, String)> {
    listed(ledger).unwrap_or_default().into_iter().map(|(n, t, ..)| (n, t)).collect()
}

/// Each listed system's name and location.
pub(crate) fn locations(ledger: &Connection) -> Vec<(String, String)> {
    listed(ledger).unwrap_or_default().into_iter().map(|(n, _, l, _)| (n, l)).collect()
}

/// Every system the harness holds: its name, title and when it was made.
pub fn list(app: &App) -> Result<Value, String> {
    let rows = listed(&app.ledger().read()).map_err(|e| format!("读取系统列表失败：{e}"))?;
    Ok(Value::Array(rows.into_iter().map(|(name, title, _, created_at)| json!({ "name": name, "title": title, "created_at": created_at })).collect()))
}

/// The database of a system the ledger lists, opened and set up: a SQLite file under the data folder.
fn open(app: &App, location: &str) -> Result<Connection, String> {
    crate::store::open(&app.data_dir.join(location).to_string_lossy()).map_err(|e| format!("打不开数据库（{location}）：{e}"))
}

/// Opens every system the ledger lists besides `site` (which `App::new` was given): at start. One that cannot be
/// opened is said and left out; the others are served.
pub fn open_all(app: &App) -> Result<(), String> {
    let rows = listed(&app.ledger().read()).map_err(|e| format!("读取系统列表失败：{e}"))?;
    for (name, _, location, _) in rows.into_iter().filter(|r| r.0 != SITE) {
        match open(app, &location) {
            Ok(conn) => app.add_system(Arc::new(System::new(&name, app.data_dir.clone(), app.data_dir.join("systems").join(&name), conn))),
            Err(e) => eprintln!("系统“{name}”没有打开：{e}"),
        }
    }
    // A move left two systems' own databases changed places: neither is read from or written to until it is put
    // right (`moving::hold`), here too, where no start puts it right (a command, a second server).
    moving::hold(app);
    Ok(())
}

/// What a stop left, put right by the server that holds the data folder (`server.lock`) as it starts, before it
/// serves anything: each system's throwaway copies of its own data removed (`appdata::sweep`), and a look soon at
/// runs whose own database kept what the harness did not (`appdata::settle`). Never by a command, nor by a second
/// harness on the same folder: a copy it would remove may be in use there.
/// When the look after the one begun at `now` is due: `next` on, or sooner when a look was asked for meanwhile
/// (`asked`) or a second one is still to come (`again`).
fn next_look(now: std::time::Instant, next: std::time::Duration, asked: Option<std::time::Instant>, again: Option<std::time::Instant>) -> std::time::Instant {
    [Some(now + next), asked, again.filter(|again| *again > now)].into_iter().flatten().min().unwrap_or(now + next)
}

/// What a stopped move holds (`moving::hold`) looked at again: after a restore put in another ledger, with its own
/// marks, and the archive's files.
pub(crate) fn hold_moves(app: &App) {
    moving::hold(app);
}

pub fn starting(app: &App) {
    // A move of an 端 that stopped between its commits, put right before any system catches up with its own
    // database: its catch-up would take a table left there for a collection of its own.
    moving::settle_moves(app);
    for sys in app.systems() {
        crate::appdata::sweep(&sys.home, &sys.name);
        // Content in the system's own database: what it has that data.db lacks (a stop between the two commits,
        // another program's writes) is copied in before anything is served.
        crate::owncoll::moved::catch_up_and_replay(app, &sys);
        sys.settle_soon();
    }
}

/// Makes a new system: its own database (`systems/<name>/data.db`) with a system's tables, its folder for uploads,
/// and its line in the ledger. Empty: no 端, no pages, no accounts. Its content is in its own database from the
/// start (`owncoll::moved::start`), on a server too, except in a system made for an 端 (`PerEnd`, `systems::moving`):
/// an 端 brings its collections into data.db, not into a server.
/// `people`: how its 端 take accounts — `Shared` (one list of people for the whole system, each with their roles,
/// every 端 letting in whom it lets in: a system made new) or `PerEnd` (each 端 its own list, as an 端 moved in
/// from `site` brings it).
pub fn create(app: &App, name: &str, title: &str) -> Result<Value, String> {
    create_with(app, name, title, People::Shared)
}

/// How a system's 端 take accounts (`create`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum People {
    Shared,
    PerEnd,
}

pub fn create_with(app: &App, name: &str, title: &str, people: People) -> Result<Value, String> {
    check_name(name)?;
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 40 || crate::schema::unseen(title) {
        return Err("系统的标题（title）要是 1 到 40 个字，里面不能有看不见的字符。".into());
    }
    let read = |e: db::Error| format!("读取系统列表失败：{e}");
    if listed(&app.ledger().read()).map_err(read)?.iter().any(|r| r.0 == name) {
        return Err(format!("已经有叫“{name}”的系统了。"));
    }
    let dir = app.data_dir.join("systems").join(name);
    let location = format!("systems/{name}/data.db");
    // What is there already is somebody's: a system is never made over it.
    if app.data_dir.join(&location).exists() {
        return Err(format!("“{name}”的位置（{location}）上已经有数据了，没有动它：换一个名字，或者先把那里的数据挪走。"));
    }
    crate::store::private_dir(&dir).map_err(|e| format!("创建系统的文件夹失败：{e}"))?;
    let undo = || drop(std::fs::remove_dir_all(&dir));
    let conn = match open(app, &location) {
        Ok(c) => c,
        Err(e) => {
            undo();
            return Err(e);
        }
    };
    // Its content in its own database from its first moment, before the ledger lists it (`owncoll::moved::start`).
    // Not on a server for an 端 moved in: its collections come into data.db (`owncoll::moved::ends_move`).
    let started = match people == People::PerEnd && crate::appdata::file(&app.data_dir, name).is_none() {
        true => Ok(false),
        false => crate::owncoll::moved::start(&conn, &app.data_dir, name),
    };
    if let Err(e) = started {
        drop(conn);
        undo();
        return Err(format!("没有建成系统“{name}”：{e}"));
    }
    // The new database is nobody else's yet: holding it while the ledger is written makes nobody wait.
    let added = app.ledger().conn().execute("INSERT INTO systems(name, title, engine, location) VALUES (?1, ?2, 'sqlite', ?3)", db::params![name, title, location]);
    if let Err(e) = added {
        drop(conn);
        undo();
        return Err(format!("记下新系统失败：{e}"));
    }
    if people == People::Shared {
        // One list of people for the whole system (`ends::load`): its 端 take the system's accounts unless one says
        // otherwise.
        let _ = conn.execute("INSERT INTO site_settings(key, value) VALUES ('accounts', 'system') ON CONFLICT(key) DO UPDATE SET value = 'system'", []);
    }
    app.add_system(Arc::new(System::new(name, app.data_dir.clone(), dir, conn)));
    Ok(json!({ "name": name, "title": title }))
}

/// Deletes system `name` and everything in it, for good: its database, its uploads, its own data (`app.db`, in its
/// folder), its line in the ledger. A backup of it, its own data included, is taken first (`backup::save_system`),
/// and nothing is deleted when that fails. `site` stays, and so does a system a move not put right yet names.
pub fn delete(app: &App, name: &str) -> Result<Value, String> {
    if name == SITE {
        return Err("系统 site 不能删。".into());
    }
    let Some(system) = app.system(name) else {
        let known: Vec<String> = app.systems().iter().map(|s| s.name.clone()).collect();
        return Err(format!("没有叫“{name}”的系统。现有的系统：{}。", known.join("、")));
    };
    // A move not put right names it: its folder may hold the other system's own database, which would go with it.
    if let Some(end) = moving::marked_with(app, name) {
        return Err(format!("没有删“{name}”：端“{end}”的一次挪端停在了一半，还没理好，这个系统的文件夹里可能放着另一个系统自己的数据库（服务器日志里说了为什么）：先把那里说的问题解决，重启一次让它理好，再删。"));
    }
    let saved = crate::backup::save_system(app, &system).map_err(|e| format!("没有删“{name}”：删之前要先备份它，这份备份没有写成（{e}）。"))?;
    take_out(app, name, system)?;
    Ok(json!({ "name": name, "deleted": true, "backup": saved.file_name().map(|f| f.to_string_lossy().into_owned()) }))
}

/// System `name` gone from the harness with everything in it, with no backup: what `delete` does once it has one,
/// and what undoes a system just made for a move that failed (`move_end`).
fn take_out(app: &App, name: &str, system: Arc<System>) -> Result<(), String> {
    // Taken out first, so no new request or call finds it; then its line in the ledger, without holding its
    // connection (`App::ledger`).
    app.remove_system(name);
    if let Err(e) = app.ledger().conn().execute("DELETE FROM systems WHERE name = ?1", [name]) {
        app.add_system(system);
        return Err(format!("从系统列表里去掉“{name}”失败：{e}"));
    }
    crate::node::stop_system(&app.data_dir, name);
    let dir = system.dir.clone();
    // ponytail: a request still holding the system finishes on it; its SQLite file is removed from under it (Unix
    // keeps it open until then). On Windows the folder stays until a restart; remove it there if that matters.
    drop(system);
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        eprintln!("系统“{name}”的文件夹 {} 没删掉：{e}", dir.display());
    }
    Ok(())
}

/// Whether `actor` may work on `sys`: one who has the whole environment may on every system; one given 端 of their
/// own on a system holding one of them, drafted or live (the site itself, the empty name, is system `site`'s).
pub fn reaches(actor: &crate::auth::Actor, sys: &System) -> bool {
    let Some(mine) = &actor.ends else { return true };
    if sys.name == SITE && mine.iter().any(String::is_empty) {
        return true;
    }
    let theirs = crate::reach::surfaces(&sys.read());
    mine.iter().any(|m| theirs.contains(m))
}

/// The 端 of `ends` that are on `sys`'s side: the site itself (the empty name) is system `site`'s alone, so on another
/// system it gives nothing (that system's root, its back end, is not the site's).
pub fn narrowed(ends: &Option<Vec<String>>, sys: &System) -> Option<Vec<String>> {
    ends.as_ref().map(|e| e.iter().filter(|n| sys.name == SITE || !n.is_empty()).cloned().collect())
}

/// Whether `actor` may work on `sys` here: as `reaches` says, and on `site` when they reach no system at all (their
/// 端 are gone, or they were given none), where they are shown nothing.
pub fn may(app: &App, actor: &crate::auth::Actor, sys: &System) -> bool {
    reaches(actor, sys) || (sys.name == SITE && reachable(app, actor).is_empty())
}

/// The systems `actor` may work on (`reaches`), `site` first.
pub fn reachable(app: &App, actor: &crate::auth::Actor) -> Vec<Arc<System>> {
    app.systems().into_iter().filter(|s| reaches(actor, s)).collect()
}

/// The system a call or a page of `actor`'s is for: `named` when they may work on it; with none named, `site` when
/// they may, else the first system holding one of their 端 (decision 13 of the systems plan). One who reaches no
/// system at all is on `site`, where they are shown nothing.
pub fn for_actor(app: &App, actor: &crate::auth::Actor, named: Option<&str>) -> Result<Arc<System>, String> {
    match named.filter(|n| !n.is_empty()) {
        Some(n) => {
            let not_theirs = || format!("没有叫“{n}”的系统：list_systems 列出这个环境里的系统。");
            let sys = app.system(n).ok_or_else(not_theirs)?;
            // One they may not work on is answered as one that is not there.
            if !may(app, actor, &sys) {
                return Err(not_theirs());
            }
            Ok(sys)
        }
        None if actor.ends.is_none() => Ok(app.site()),
        None => Ok(reachable(app, actor).into_iter().next().unwrap_or_else(|| app.site())),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    #[test]
    fn a_look_soon_after_a_lost_commit_is_followed_by_a_second_not_by_an_hour() {
        let now = Instant::now();
        let (hour, minute) = (Duration::from_secs(3600), Duration::from_secs(60));
        // Nothing asked: an hour.
        assert_eq!(super::next_look(now, hour, None, None), now + hour);
        // The second look `settle_soon` asked for comes first; one already past is not waited for.
        assert_eq!(super::next_look(now, hour, None, Some(now + 2 * minute)), now + 2 * minute);
        assert_eq!(super::next_look(now, hour, None, Some(now)), now + hour);
        // A look asked for while this one ran is not lost, nor put after the next.
        assert_eq!(super::next_look(now, minute, Some(now + Duration::from_secs(5)), Some(now + 2 * minute)), now + Duration::from_secs(5));
    }
}
