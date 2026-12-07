//! A system's own database, whatever kind it is: what `sql(…)` reaches, what its migrations shape (`appdata`).
//!
//! `app.db` (SQLite, in the system's folder) unless the server's environment names another for the system
//! (`appdata::outside`): a URL whose scheme picks the kind. Each kind is one module with a `Driver`, and one line in
//! `open`; nothing else knows which kind a system has, beyond what a person is told (`Driver::kind`).
//!
//! A run takes one connection of its own from the system's `Pool`, in a transaction of its own, for as long as it
//! runs (`appdata::Own`): on a server database runs from different people go on side by side, and the database's
//! own locking decides between them; on SQLite they read side by side and write one at a time.

mod mysql;
mod odbc;
mod postgres;
mod sqlite;
mod tls;

pub use sqlite::{path_of as sqlite_path, Sqlite};
pub use odbc::seen as odbc_kind;

use serde_json::Value;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// How a run's transaction begins.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Begin {
    /// It may only read at first: SQLite takes its one write lock at the first write, if it comes.
    Read,
    /// It is expected to write: SQLite takes the write lock now, so the run never finds what it read changed
    /// under it when it comes to write.
    Write,
    /// The database refuses every write in it.
    ReadOnly,
    /// A trial's, never kept: on a server, what it reads takes no lock that live runs would wait for.
    Trial,
}

/// How long connecting to a server may take, its first answer included, when the caller has no sooner limit.
pub const CONNECTING: Duration = Duration::from_secs(10);

/// The most threads one system keeps toward its database server, each with its socket, those given up on included.
/// A server that takes connections and never answers leaves each one waiting for as long as the network lets it.
/// Far above what a system's runs use: as many as its readers (at most 64) and its writer, with `IDLE` kept.
const THREADS: usize = 256;

static LIVE: Mutex<std::collections::BTreeMap<String, usize>> = Mutex::new(std::collections::BTreeMap::new());

/// One of system `.0`'s threads toward its server, counted while it lives (`THREADS`).
pub(crate) struct Live(String);

impl Live {
    pub(crate) fn new(name: &str) -> Result<Live, String> {
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        let n = live.entry(name.to_string()).or_default();
        if *n >= THREADS {
            return Err(format!("已经有 {THREADS} 个连到它的连接在等它回应，新的先不开了：服务器可能卡住了，没有在回答"));
        }
        *n += 1;
        Ok(Live(name.to_string()))
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        if let Some(n) = LIVE.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&self.0) {
            *n -= 1;
        }
    }
}

/// How many threads system `name` keeps toward its server now, those given up on included (`THREADS`).
pub fn threads(name: &str) -> usize {
    LIVE.lock().unwrap_or_else(|e| e.into_inner()).get(name).copied().unwrap_or(0)
}

/// How long ending a run's transaction may take on a server (a commit, a rollback): the run's own time is over by
/// then, and the writer of the harness's database may be held meanwhile.
pub const SETTLE: Duration = Duration::from_secs(5);

/// How long one statement or commit on a server may go without an answer where its caller set no deadline: past
/// it the server, though still connected, is taken as gone, the statement is stopped there and the connection given
/// up (`call` in each driver). Work that keeps answering has no limit; one that answers nothing would hold its caller,
/// the writer of a system's database among them, for ever. Five minutes; a test may set it.
static SILENT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(5 * 60 * 1000);

pub(crate) fn silent() -> Duration {
    Duration::from_millis(SILENT_MS.load(std::sync::atomic::Ordering::Relaxed))
}

/// Whether a statement of `text` changes a table's shape or builds an index (`CREATE`, `ALTER`, `DROP`, `RENAME`,
/// `TRUNCATE`, `REINDEX`): work a server may do for a long time without a word, which `silent` does not cut, nor a
/// migration's (`Driver::migrate`). Plain writes, a wait for a lock and a commit keep it. Read roughly: a `;` in a
/// string may be taken for a statement's end.
pub(crate) fn shapes(text: &str) -> bool {
    text.split(';').any(|s| matches!(mysql::first_word(s).as_str(), "create" | "alter" | "drop" | "rename" | "truncate" | "reindex"))
}

/// What a statement that went unanswered that long is told as.
pub(crate) const SILENT_SAID: &str = "服务器连着，但 5 分钟没有回答这条 sql：当它断了，连接放弃了，这次运行的改动全部撤回了。";

/// For a test: `silent`'s five minutes as `after`. Debug builds only.
#[doc(hidden)]
pub fn silent_for_test(after: Duration) {
    if cfg!(debug_assertions) {
        SILENT_MS.store(u64::try_from(after.as_millis()).unwrap_or(u64::MAX).max(1), std::sync::atomic::Ordering::Relaxed);
    }
}

/// What a statement's failure means for the run it is part of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ends {
    /// Only the statement: the run may carry on.
    Statement,
    /// The run's changes cannot be kept (a conflict with another run, or the transaction can no longer be used):
    /// everything the run wrote is undone and it ends as failed.
    Run,
    /// SQLite: the run read, and another run wrote before it came to write. Nothing is lost by running it again
    /// from the start with the write lock taken first.
    Stale,
    /// A commit was sent and its answer never came: whether the database kept the transaction is not known
    /// (`Driver::committed` may say).
    Unknown,
}

/// A failure, as the script and the builder are told it, and what it means for the run.
#[derive(Debug)]
pub struct Fail {
    pub said: String,
    pub ends: Ends,
}

impl Fail {
    pub fn statement(said: impl Into<String>) -> Fail {
        Fail { said: said.into(), ends: Ends::Statement }
    }

    pub fn run(said: impl Into<String>) -> Fail {
        Fail { said: said.into(), ends: Ends::Run }
    }
}

/// How `sql(…)` wants the answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Want {
    /// Every row, as objects by column name.
    All,
    /// The first row, or null.
    One,
    /// How many rows changed, and the id of the row made last.
    Run,
}

/// A column of one table, as the back office reads and writes it (`Driver::columns`, `appforms`).
#[derive(Clone, Debug)]
pub struct Column {
    pub name: String,
    /// The database's own name of its type, in lowercase: `integer`, `character varying(80)`, `tinyint(1)`.
    pub kind: String,
    /// Its place in the table's primary key, from 1; 0 when it is not in it.
    pub key: usize,
    /// Worked out by the database itself: never written.
    pub generated: bool,
    /// Bytes: shown as how many there are, never written by hand.
    pub binary: bool,
    /// Of a type the forms cannot write back as they show it (MySQL's `BIT`): read as its text, never written by hand.
    pub as_text: bool,
    /// What reads it as a value `run` hands back: the column itself, its text, or for bytes how many there are.
    pub read: String,
    /// It as text, to search in.
    pub text: String,
}

/// What the back office writes differently on each kind (`appforms`).
pub struct Dialect {
    /// Finds text in text whatever the case of its letters: `LIKE`, `ILIKE`.
    pub like: &'static str,
    /// `INSERT … RETURNING` is understood.
    pub returning: bool,
    /// After `INSERT INTO t`: a row with every column at its default.
    pub defaults: &'static str,
    /// What names a row of a table without a primary key, where anything does (SQLite's `rowid`).
    pub row_id: Option<&'static str>,
    /// Before `VALUES`, for a row put back with the number the database would otherwise make itself (Postgres's
    /// identity columns).
    pub overriding: &'static str,
}

/// For `Driver::unsettled`: the condition that takes the commits environment `harness` noted (`App::harness_id`;
/// hex, no `%` or `_` in it), and its values. An unnamed one (its ledger could neither give nor keep a name at that
/// start) takes the ones without a name, and only those: to a named one they are another's, whose harness half it
/// cannot see, and it would say them lost and take them away.
pub fn mine(harness: &str) -> (&'static str, Vec<Value>) {
    match harness.is_empty() {
        true => ("id NOT LIKE '%.%'", vec![]),
        false => ("id LIKE ?", vec![Value::from(format!("{harness}.%"))]),
    }
}

/// What the harness asks of a system's own database. Values cross as JSON: integers, floats, text, booleans and
/// null each way; whatever else a column holds (a decimal, a time, JSON) comes back as its text.
pub trait Driver: Send {
    /// The kind, as a person reads it: `SQLite`, `Postgres`, `MySQL`.
    fn kind(&self) -> &'static str;
    fn begin(&mut self, how: Begin) -> Result<(), Fail>;
    fn commit(&mut self) -> Result<(), Fail>;
    /// Ends the transaction, if one is open, keeping nothing of it.
    fn rollback(&mut self);
    fn in_transaction(&mut self) -> bool;
    /// One statement, `params` in place of its `?` in order: rows (`All`, `One`) or what it changed (`Run`); and
    /// whether it wrote.
    fn run(&mut self, text: &str, params: &[Value], want: Want) -> Result<(Value, bool), Fail>;
    /// Whether statement `text` would write, as the database says before it runs; true where it cannot say.
    fn writes(&mut self, _text: &str) -> bool {
        true
    }
    /// Whether the open transaction has written anything, as the database itself says: a statement that looks like
    /// a read may write (`SELECT place_order(?)`). `None` when it cannot say for certain. A transaction is given
    /// back unkept only when this says it wrote nothing (`appdata::Own::pause`).
    fn written(&mut self) -> Option<bool>;
    /// Another connection of this process to the same database holds its turn to write (SQLite's one write lock a
    /// file, taken in turns here): a batch's transaction there, a run's own. False where the database has no such
    /// turn (a server's writers take row locks).
    fn held_here(&self) -> bool {
        false
    }
    /// Just before the commit of a transaction that wrote: what names it to another connection (`committed`), when
    /// the database can say afterwards whether it was kept; `None` when it cannot. `id`: the commit's own, new each
    /// time; `run`: which run, when it has the harness's data to keep too, for `appdata::settle` to find it by. One
    /// it could not write ends the transaction: its commit keeps nothing.
    fn ticket(&mut self, _id: &str, _run: Option<&str>) -> Option<String> {
        None
    }
    /// On a connection of its own, after a commit that got no answer: whether the transaction `ticket` named was
    /// kept (`Some(true)`) or undone (`Some(false)`); `None` while the database cannot say.
    fn committed(&mut self, _ticket: &str) -> Option<bool> {
        None
    }
    /// The rows of commits `ticket` wrote over a minute ago, the oldest first, at most a thousand: each with its
    /// `id`, `run` and `at`, as text. Those of runs without the harness's data to keep (`run` null, MySQL's) were only
    /// to be asked after at once: older than a minute they are removed here instead. Only those of environment
    /// `harness` (an `id` that begins with it and a dot), and those from before environments had names (an `id`
    /// without a dot): another environment's on the same database are its own to look at.
    fn unsettled(&mut self, _harness: &str) -> Result<Vec<Value>, Fail> {
        Ok(vec![])
    }
    /// Several statements without parameters: a migration, or the harness's own bookkeeping.
    fn batch(&mut self, text: &str) -> Result<(), Fail>;
    /// A migration's text, inside the transaction that is open: nothing in it may end that transaction. Where
    /// the kind cannot change a table inside a transaction (`transactional_ddl`), each statement is kept as it ends.
    fn migrate(&mut self, text: &str) -> Result<(), Fail>;
    /// Statements still running at `deadline` are stopped, and fail; `None` stops none.
    fn stop_at(&mut self, deadline: Option<Instant>);
    /// Its tables, each with its columns in order: the system's own, not the harness's record of migrations.
    fn tables(&mut self) -> Result<Vec<(String, Vec<String>)>, Fail>;
    /// `name` as an identifier in this kind's SQL.
    fn quote(&self, name: &str) -> String;
    /// The columns of table `table`, in order; none when there is no such table.
    fn columns(&mut self, table: &str) -> Result<Vec<Column>, Fail>;
    fn dialect(&self) -> Dialect;
    /// Makes, when they are not there, the harness's tables in the database: which migrations it has had, and the
    /// changes made to its rows by hand (`_hc_history`, `appforms`).
    fn record_table(&mut self) -> Result<(), Fail>;
    /// Whether a change of a table is undone with the transaction it was made in.
    fn transactional_ddl(&self) -> bool {
        true
    }
    /// Where changes are kept as made: of the last migration that failed, how many of its statements ended before
    /// it; `None` when not known.
    fn ran(&self) -> Option<usize> {
        None
    }
    /// A new connection to the same database, for when this one was given up.
    fn again(&self) -> Result<Box<dyn Driver>, String> {
        Err("这种数据库不另开连接".into())
    }
}

/// Opens a new connection, given up at the time given, if any.
type Open = Box<dyn Fn(Option<Instant>) -> Result<Box<dyn Driver>, String> + Send + Sync>;

/// Connections to one system's own database, each lent to one run at a time.
pub struct Pool {
    open: Open,
    /// Each with when it came back.
    idle: Mutex<Vec<(Instant, Box<dyn Driver>)>>,
    /// How many are lent out now; told when one comes back.
    out: Mutex<usize>,
    back: Condvar,
}

/// The most connections kept idle for the next runs.
const IDLE: usize = 16;

/// How long a connection is kept idle: past it a server, or what stands between, may have closed it unasked.
const IDLE_FOR: std::time::Duration = std::time::Duration::from_secs(240);

impl Pool {
    pub fn new(open: impl Fn(Option<Instant>) -> Result<Box<dyn Driver>, String> + Send + Sync + 'static) -> Pool {
        Pool { open: Box::new(open), idle: Mutex::default(), out: Mutex::new(0), back: Condvar::new() }
    }

    /// A connection for one run: an idle one, or a new one, not waited for past `until`.
    // ponytail: no most at once; a system's runs are as many as its readers and its writer, so its connections
    // are too. Cap them here if runs come from elsewhere in numbers.
    pub fn take(&self, until: Option<Instant>) -> Result<Box<dyn Driver>, String> {
        self.take_idle(until).map(|(conn, _)| conn)
    }

    /// `take`, and whether the connection was an idle one.
    pub fn take_idle(&self, until: Option<Instant>) -> Result<(Box<dyn Driver>, bool), String> {
        let idle = {
            let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
            idle.retain(|(since, _)| since.elapsed() < IDLE_FOR);
            idle.pop()
        };
        let conn = match idle {
            Some((_, c)) => (c, true),
            None => ((self.open)(until)?, false),
        };
        *self.out.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Ok(conn)
    }

    /// A new connection, every idle one dropped: one taken was found dead, and those idle beside it likely are too
    /// (the server restarted).
    pub fn renew(&self, until: Option<Instant>) -> Result<Box<dyn Driver>, String> {
        self.idle.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let conn = (self.open)(until)?;
        *self.out.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Ok(conn)
    }

    /// A connection comes back. One left in a transaction is ended first; one that cannot be is closed.
    pub fn give(&self, mut conn: Box<dyn Driver>) {
        conn.stop_at(Some(Instant::now() + SETTLE));
        conn.rollback();
        conn.stop_at(None);
        if !conn.in_transaction() {
            let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
            if idle.len() < IDLE {
                idle.push((Instant::now(), conn));
            }
        }
        *self.out.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.back.notify_all();
    }

    /// Waits until none is lent out, or `until`. Whether none is.
    pub fn wait_idle(&self, until: Instant) -> bool {
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        while *out > 0 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            out = self.back.wait_timeout(out, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }
}

/// The database `url` names, connected: the kind is its scheme. `name`: the system, for what a person is told.
/// A failure says which system and which kind, never the address: it holds a password.
pub fn connect(url: &str, name: &str) -> Result<Box<dyn Driver>, String> {
    connect_until(url, name, None)
}

/// `connect`, given up at `until` (and after `CONNECTING` in any case) when a server does not answer.
pub fn connect_until(url: &str, name: &str, until: Option<Instant>) -> Result<Box<dyn Driver>, String> {
    let until = until.unwrap_or_else(|| Instant::now() + CONNECTING).min(Instant::now() + CONNECTING);
    let key = crate::appdata::env_key(name);
    match url.split_once(':').map_or("", |(scheme, _)| scheme) {
        "sqlite" => Sqlite::open_url(url, name).map(|d| Box::new(d) as Box<dyn Driver>),
        // A connection string, not a URL: `in_place` is not its rule.
        "odbc" => odbc::Odbc::open(&url["odbc:".len()..], name, until).map(|d| Box::new(d) as Box<dyn Driver>),
        _ if !in_place(url) => Err(format!("系统“{name}”的数据库地址（服务器环境变量 {key}）里，用户名和密码中的 @ / ? # 要写成 %40 %2F %3F %23：不然密码有一段会被当成服务器、数据库或参数。")),
        "postgres" | "postgresql" => postgres::Postgres::open(url, name, until).map(|d| Box::new(d) as Box<dyn Driver>),
        "mysql" => mysql::Mysql::open(url, name, until).map(|d| Box::new(d) as Box<dyn Driver>),
        // Nothing of the address is said: without a scheme, what comes before the first `:` is the user name.
        _ => Err(format!("系统“{name}”的数据库地址（服务器环境变量 {key}）开头不认识：可以是 sqlite:、postgres://、mysql:// 或 odbc:。")),
    }
}

/// Whether the user name and password in `url` keep to their place. With an `@`, `/`, `?` or `#` in them unescaped
/// the drivers read a piece of the password as the host, the database or a parameter, and say it in the log.
fn in_place(url: &str) -> bool {
    let rest = url.split_once("://").map_or("", |(_, rest)| rest);
    let host_ends = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest.matches('@').count() <= 1 && rest.find('@').is_none_or(|at| at < host_ends)
}
