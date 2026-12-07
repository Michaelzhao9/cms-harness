//! The one place that talks to the database engine, SQLite. Everything else uses `db::Connection` and the few
//! types beside it, which mirror the part of rusqlite's API this project grew up on. No rusqlite type shows in the
//! public surface.
//!
//! A row is read whole into owned values before a closure sees it, so `query_map` has run its query to the end by
//! the time it returns; a failure part-way comes out as the last item, as a cursor would have given it.
//!
//! - `open_in_memory`, `path`: the database is one file (or memory) named by a path.
//! - `enforce_foreign_keys`, `use_wal`, `checkpoint`, `trim_log`: SQLite pragmas.
//! - `columns`, `tables`, `indexes`: SQLite's `pragma_table_info` and `sqlite_master`.
//! - `last_id`, `set_last_id`: where SQLite keeps the number it last gave a row (`sqlite_sequence`).
//! - `stop_at`: SQLite's progress handler.
//! - `savepoint`: with no transaction around it, it begins one itself, which takes the write lock as
//!   `unchecked_transaction` does.
//! - `wait_for_writers`: a SQLite file has one writer, and the others wait their turn for a while (a busy timeout,
//!   the write lock taken as a transaction begins).
//! - A backup is a SQLite file: SQLite copies itself (`VACUUM INTO`) and a restore swaps the file.
//! - `create_fts_table`: an FTS5 virtual table. (`search.rs` reads it with `MATCH` and `bm25`, by `rowid`.)
//! - `create_text_function`: a Rust function SQL can call (`hc_text` and `hc_terms`, called by the search triggers).
//!
//! # Readers
//! `readers` opens more connections to the same database that only read: the SQLite file opened read-only (in WAL
//! mode they read while the writer writes). One that is asked to write fails, and says so loudly (`refused`).
//! `snapshot` gives a reader one view of the database until `end_snapshot`: a read transaction.

use rusqlite::types::{Value as Native, ValueRef};
use std::path::Path;
use std::cell::Cell;
use std::rc::Rc;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What went wrong, in the engine's words.
#[derive(Debug)]
pub enum Error {
    /// `query_row` found nothing; `optional()` turns this into `None`.
    QueryReturnedNoRows,
    /// A UNIQUE, CHECK, NOT NULL or foreign key rule refused the statement.
    Constraint(String),
    Other(String),
}

impl Error {
    pub fn is_constraint(&self) -> bool {
        matches!(self, Error::Constraint(_))
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::QueryReturnedNoRows => f.write_str("Query returned no rows"),
            Error::Constraint(m) | Error::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

/// A reader was asked to write. Said loudly, so that no write is quietly lost on one: a test build stops right
/// there; a release build says it on stderr and hands on the engine's refusal.
fn refused(sql: &str, e: Error) -> Error {
    let sql: String = sql.chars().take(200).collect();
    if cfg!(debug_assertions) {
        panic!("a read connection was asked to write: {sql}");
    }
    eprintln!("读连接被要求写入，已拒绝（{e}）：{sql}");
    e
}

/// What a write is told when another program held the file's write lock for longer than it waits (a command moving
/// a system's content, a backup).
pub const BUSY: &str = "数据库正被另一个程序写着（比如正在运行的命令），等了一会儿也没轮到，这次没有写进去：请稍后再试";

// Not a `From` impl: that would put a rusqlite type in the public surface.
fn wrap(e: rusqlite::Error) -> Error {
    match &e {
        rusqlite::Error::QueryReturnedNoRows => Error::QueryReturnedNoRows,
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => Error::Constraint(e.to_string()),
        // SQLite's own words kept after it, for what looks for them (`owndb::sqlite`).
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::DatabaseBusy => Error::Other(format!("{BUSY}。（{e}）")),
        _ => Error::Other(e.to_string()),
    }
}

/// `query_row(…).optional()`: no row is `None` instead of an error.
pub trait OptionalExtension<T> {
    fn optional(self) -> Result<Option<T>>;
}

impl<T> OptionalExtension<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// One stored value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Value {
    fn kind(&self) -> &'static str {
        match self {
            Value::Null => "Null",
            Value::Integer(_) => "Integer",
            Value::Real(_) => "Real",
            Value::Text(_) => "Text",
            Value::Blob(_) => "Blob",
        }
    }
}

/// A Rust value that can fill a `?` in a statement.
pub trait ToSql {
    fn to_sql(&self) -> Value;
}

impl<T: ToSql + ?Sized> ToSql for &T {
    fn to_sql(&self) -> Value {
        (**self).to_sql()
    }
}

impl<T: ToSql> ToSql for Option<T> {
    fn to_sql(&self) -> Value {
        self.as_ref().map_or(Value::Null, ToSql::to_sql)
    }
}

impl ToSql for Value {
    fn to_sql(&self) -> Value {
        self.clone()
    }
}

impl ToSql for str {
    fn to_sql(&self) -> Value {
        Value::Text(self.to_string())
    }
}

impl ToSql for String {
    fn to_sql(&self) -> Value {
        Value::Text(self.clone())
    }
}

impl ToSql for f64 {
    fn to_sql(&self) -> Value {
        Value::Real(*self)
    }
}

macro_rules! integer_to_sql {
    ($($t:ty)*) => {$(
        impl ToSql for $t {
            fn to_sql(&self) -> Value {
                Value::Integer(i64::from(*self))
            }
        }
    )*};
}
// i32 is what a bare literal in `params![…]` is.
integer_to_sql!(i64 i32 u16 bool);

/// What a statement takes as its parameters: `[]`, an array of one type, `params![…]` or `params_from_iter(…)`.
pub trait Params {
    fn into_values(self) -> Vec<Value>;
}

impl Params for Vec<Value> {
    fn into_values(self) -> Vec<Value> {
        self
    }
}

// Its own impl, so a bare `[]` has a type.
impl Params for [&dyn ToSql; 0] {
    fn into_values(self) -> Vec<Value> {
        vec![]
    }
}

macro_rules! array_params {
    ($($n:literal)*) => {$(
        impl<T: ToSql> Params for [T; $n] {
            fn into_values(self) -> Vec<Value> {
                self.iter().map(ToSql::to_sql).collect()
            }
        }
    )*};
}
array_params!(1 2 3 4);

/// Parameters of mixed types: `params![id, name]`.
#[doc(hidden)]
#[macro_export]
macro_rules! __db_params {
    ($($p:expr),* $(,)?) => {
        Vec::<$crate::db::Value>::from([$($crate::db::ToSql::to_sql(&$p)),*])
    };
}
pub use __db_params as params;

/// Parameters from a list built at run time.
pub fn params_from_iter<I>(iter: I) -> Vec<Value>
where
    I: IntoIterator,
    I::Item: ToSql,
{
    iter.into_iter().map(|p| p.to_sql()).collect()
}

fn bind(params: impl Params) -> impl rusqlite::Params {
    rusqlite::params_from_iter(params.into_values().into_iter().map(|v| match v {
        Value::Null => Native::Null,
        Value::Integer(n) => Native::Integer(n),
        Value::Real(n) => Native::Real(n),
        Value::Text(t) => Native::Text(t),
        Value::Blob(b) => Native::Blob(b),
    }))
}

/// A Rust type a stored value can be read as; `None` when the value is of another kind or does not fit.
pub trait FromSql: Sized {
    fn from_sql(value: &Value) -> Option<Self>;
}

impl<T: FromSql> FromSql for Option<T> {
    fn from_sql(value: &Value) -> Option<Self> {
        match value {
            Value::Null => Some(None),
            v => T::from_sql(v).map(Some),
        }
    }
}

impl FromSql for String {
    fn from_sql(value: &Value) -> Option<Self> {
        match value {
            Value::Text(t) => Some(t.clone()),
            _ => None,
        }
    }
}

impl FromSql for Vec<u8> {
    fn from_sql(value: &Value) -> Option<Self> {
        match value {
            Value::Blob(b) => Some(b.clone()),
            _ => None,
        }
    }
}

impl FromSql for f64 {
    fn from_sql(value: &Value) -> Option<Self> {
        match value {
            Value::Integer(n) => Some(*n as f64),
            Value::Real(n) => Some(*n),
            _ => None,
        }
    }
}

impl FromSql for bool {
    fn from_sql(value: &Value) -> Option<Self> {
        i64::from_sql(value).map(|n| n != 0)
    }
}

macro_rules! integer_from_sql {
    ($($t:ty)*) => {$(
        impl FromSql for $t {
            fn from_sql(value: &Value) -> Option<Self> {
                match value {
                    Value::Integer(n) => <$t>::try_from(*n).ok(),
                    _ => None,
                }
            }
        }
    )*};
}
integer_from_sql!(i64 u32);

/// How a column is asked for: by position. A trait so `row.get::<_, T>(0)` reads as it always has.
pub trait RowIndex {
    fn idx(&self) -> usize;
}

impl RowIndex for usize {
    fn idx(&self) -> usize {
        *self
    }
}

/// One row of a result, owned: the values, and the column names for error messages.
pub struct Row {
    names: Rc<[String]>,
    values: Vec<Value>,
}

impl Row {
    /// The names of the row's columns, in order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    fn read(row: &rusqlite::Row<'_>, names: &Rc<[String]>) -> Row {
        let value = |i| match row.get_ref_unwrap(i) {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) => Value::Integer(n),
            ValueRef::Real(n) => Value::Real(n),
            // Everything written here is a Rust string, so text is UTF-8; anything else is shown rather than refused.
            ValueRef::Text(t) => Value::Text(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(b) => Value::Blob(b.to_vec()),
        };
        Row { names: names.clone(), values: (0..names.len()).map(value).collect() }
    }

    pub fn get<I: RowIndex, T: FromSql>(&self, idx: I) -> Result<T> {
        let i = idx.idx();
        let value = self.get_ref(i)?;
        T::from_sql(value).ok_or_else(|| match value {
            // A type that reads integers (it reads 0) refused this one: it is too large for it.
            Value::Integer(n) if T::from_sql(&Value::Integer(0)).is_some() => Error::Other(format!("Integer {n} out of range at index {i}")),
            v => Error::Other(format!("Invalid column type {} at index: {i}, name: {}", v.kind(), self.names[i])),
        })
    }

    /// The value as it is stored.
    pub fn get_ref<I: RowIndex>(&self, idx: I) -> Result<&Value> {
        let i = idx.idx();
        self.values.get(i).ok_or_else(|| Error::Other(format!("Invalid column index: {i}")))
    }
}

/// When a connection's statements may still begin (`Connection::stop_at`), and how many have (`Connection::statements`).
#[derive(Default)]
struct Clock {
    deadline: Cell<Option<std::time::Instant>>,
    begun: Cell<u64>,
}

impl Clock {
    /// Past the deadline a statement is not begun: as if the engine had stopped it at once. One that is, is counted.
    fn begin(&self) -> Result<()> {
        if self.deadline.get().is_some_and(|at| std::time::Instant::now() > at) {
            return Err(Error::Other("interrupted".into()));
        }
        self.begun.set(self.begun.get() + 1);
        Ok(())
    }
}

/// A prepared statement, to run more than once or to read many rows from.
pub struct Statement<'conn> {
    /// Kept by the connection when dropped: the same text asked again is not read again.
    inner: rusqlite::CachedStatement<'conn>,
    /// The connection's: none of its runs begins after its deadline, and each run is counted.
    clock: &'conn Clock,
}

fn names(statement: &rusqlite::Statement<'_>) -> Rc<[String]> {
    statement.column_names().into_iter().map(String::from).collect()
}

impl Statement<'_> {
    /// How many columns a row has.
    pub fn column_count(&self) -> usize {
        self.inner.column_count()
    }

    /// Whether it only reads: SQLite's own word, whatever the text looks like (`WITH … DELETE` writes).
    pub fn readonly(&self) -> bool {
        self.inner.readonly()
    }

    pub fn execute<P: Params>(&mut self, params: P) -> Result<usize> {
        self.clock.begin()?;
        self.inner.execute(bind(params)).map_err(wrap)
    }

    pub fn exists<P: Params>(&mut self, params: P) -> Result<bool> {
        self.clock.begin()?;
        self.inner.exists(bind(params)).map_err(wrap)
    }

    /// The first row through `f`; `Error::QueryReturnedNoRows` when there is none.
    pub fn query_row<T, P: Params, F: FnOnce(&Row) -> Result<T>>(&mut self, params: P, f: F) -> Result<T> {
        self.clock.begin()?;
        let s = &mut self.inner;
        let (names, writes) = (names(s), !s.readonly());
        let mut rows = s.query(bind(params)).map_err(wrap)?;
        let row = Row::read(rows.next().map_err(wrap)?.ok_or(Error::QueryReturnedNoRows)?, &names);
        // `INSERT … RETURNING` has done its work by the first row, but only finishes (and, outside a transaction,
        // commits) at the end: step there, so a failure to finish is reported as `execute` would report it.
        while writes && rows.next().map_err(wrap)?.is_some() {}
        f(&row)
    }

    /// Each row through `f` as it is read, none kept: `f` says whether to go on (an `Err` of its own stops it too).
    /// The database's failures are said as `fail` says them.
    pub fn each<P: Params, E>(&mut self, params: P, fail: impl Fn(Error) -> E, mut f: impl FnMut(&Row) -> std::result::Result<bool, E>) -> std::result::Result<(), E> {
        self.clock.begin().map_err(&fail)?;
        let s = &mut self.inner;
        let names = names(s);
        let mut rows = s.query(bind(params)).map_err(|e| fail(wrap(e)))?;
        while let Some(row) = rows.next().map_err(|e| fail(wrap(e)))? {
            if !f(&Row::read(row, &names))? {
                break;
            }
        }
        Ok(())
    }

    /// Every row through `f`, read before this returns.
    pub fn query_map<T, P: Params, F: FnMut(&Row) -> Result<T>>(&mut self, params: P, mut f: F) -> Result<std::vec::IntoIter<Result<T>>> {
        self.clock.begin()?;
        let s = &mut self.inner;
        let names = names(s);
        let mut rows = s.query(bind(params)).map_err(wrap)?;
        let mut out = vec![];
        loop {
            match rows.next() {
                Ok(Some(row)) => out.push(f(&Row::read(row, &names))),
                Ok(None) => break,
                // Where a cursor would have stopped: the rows before it stand, the failure is the last item.
                Err(e) => {
                    out.push(Err(wrap(e)));
                    break;
                }
            }
        }
        Ok(out.into_iter())
    }
}

pub struct Connection {
    inner: rusqlite::Connection,
    /// A transaction takes the write lock as it begins (`wait_for_writers`).
    write_first: Cell<bool>,
    /// How long it waits for a lock another connection holds: rusqlite's five seconds until `wait_for_writers` says.
    patience: Cell<std::time::Duration>,
    /// The log's length from which `trim_log` waits for the readers again: its last wait found one in the way.
    trim_after: Cell<Option<u64>>,
    /// One of `readers`: it only reads.
    reader: bool,
    /// After its deadline no statement begins (`stop_at`), until the transaction ends.
    clock: Clock,
    /// Whose database this is, when its holder said (`belongs_to`): the environment's data folder, and the name of
    /// the system.
    system: std::cell::RefCell<Option<(std::path::PathBuf, String)>>,
}

/// The names in folder `dir` that `keep` takes, in order, to `each` a piece at a time: listed through a table in a
/// database of its own on the disk (SQLite's private temporary one, gone when it is closed), so a folder of any size
/// is never in memory whole. A folder that cannot be read has none.
pub fn each_name_in(dir: &std::path::Path, keep: &dyn Fn(&str) -> bool, each: &mut dyn FnMut(String) -> std::result::Result<(), String>) -> std::result::Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(()) };
    let fail = |e: Error| format!("列出 {} 里的文件失败：{e}", dir.display());
    let names = Connection::open("").and_then(|n| n.execute_batch("CREATE TABLE n(name TEXT PRIMARY KEY) WITHOUT ROWID; BEGIN").map(|()| n)).map_err(fail)?;
    for name in entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| keep(n)) {
        names.execute("INSERT INTO n(name) VALUES (?1)", [&name]).map_err(fail)?;
    }
    names.execute_batch("COMMIT").map_err(fail)?;
    let mut after = String::new();
    loop {
        let piece: Vec<String> = names.prepare("SELECT name FROM n WHERE name > ?1 ORDER BY name LIMIT 4096").and_then(|mut s| s.query_map([&after], |r| r.get(0))?.collect()).map_err(fail)?;
        let Some(last) = piece.last() else { return Ok(()) };
        after = last.clone();
        for name in piece {
            each(name)?;
        }
    }
}

/// Opens one more connection to a database, for reading only (`Connection::readers`).
pub type Opener = Box<dyn Fn() -> Result<Connection> + Send + Sync>;

impl Connection {
    /// Opens the SQLite file at `path`.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Connection> {
        Ok(Connection::new(rusqlite::Connection::open(path).map_err(wrap)?))
    }

    fn new(inner: rusqlite::Connection) -> Connection {
        inner.set_prepared_statement_cache_capacity(256);
        Connection { inner, write_first: Cell::new(false), patience: Cell::new(std::time::Duration::from_secs(5)), trim_after: Cell::new(None), reader: false, clock: Clock::default(), system: Default::default() }
    }

    /// Says whose database this is: system `name`'s, in the environment whose data folder is `home`. What works on
    /// a system with its connection alone (a publish) finds the system's own data by it (`appdata::path`).
    pub fn belongs_to(&self, home: &Path, name: &str) {
        *self.system.borrow_mut() = Some((home.to_path_buf(), name.to_string()));
    }

    /// The data folder and the system this connection was said to be of (`belongs_to`); `None` for one nobody said
    /// it of: a reader, a connection opened for one job.
    pub fn system(&self) -> Option<(std::path::PathBuf, String)> {
        self.system.borrow().clone()
    }

    /// How more connections to this database are opened, each for reading only: asked to write, one fails
    /// (`refused`). `None` for a database in memory, which no second connection can see.
    pub fn readers(&self) -> Option<Opener> {
        let path = self.inner.path().filter(|p| !p.is_empty())?.to_string();
        Some(Box::new(move || {
            use rusqlite::OpenFlags;
            let c = rusqlite::Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(wrap)?;
            // Refused before it runs, whatever the file allows. And a reader waits out the moments the
            // writer has the log to itself (a checkpoint) instead of failing.
            c.pragma_update(None, "query_only", true).map_err(wrap)?;
            c.busy_timeout(std::time::Duration::from_secs(5)).map_err(wrap)?;
            Ok(Connection { reader: true, ..Connection::new(c) })
        }))
    }

    /// Whether this is one of `readers`.
    pub fn read_only(&self) -> bool {
        self.reader
    }

    /// Begins a reader's view: from its first read until `end_snapshot`, everything it reads is the database as
    /// that read found it, whatever is committed meanwhile. A statement that fails leaves the view open.
    pub fn snapshot(&self) -> Result<()> {
        self.inner.execute_batch("BEGIN DEFERRED").map_err(wrap)
    }

    /// Ends the view, so nothing old is seen by whoever uses the connection next. A failure means the connection
    /// is of no more use.
    pub fn end_snapshot(&self) -> Result<()> {
        // Already over when SQLite itself gave it up (it does after a few kinds of failure).
        match self.inner.is_autocommit() {
            true => Ok(()),
            false => self.inner.execute_batch("ROLLBACK").map_err(wrap),
        }
    }

    /// SQLite's failure in our words; a reader refused a write says so (`refused`).
    fn failed(&self, sql: &str, e: rusqlite::Error) -> Error {
        let read_only = matches!(&e, rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ReadOnly);
        match self.reader && read_only {
            true => refused(sql, wrap(e)),
            false => wrap(e),
        }
    }

    pub fn open_in_memory() -> Result<Connection> {
        rusqlite::Connection::open_in_memory().map(Connection::new).map_err(wrap)
    }

    /// The `rowid` of the row this connection last inserted.
    pub fn last_insert_rowid(&self) -> i64 {
        self.inner.last_insert_rowid()
    }

    /// How many statements this connection has begun: what a page or a request costs.
    pub fn statements(&self) -> u64 {
        self.clock.begun.get()
    }

    /// A transaction has ended, and with it the deadline set in it.
    fn ended(&self) {
        self.clock.deadline.set(None);
    }

    /// Runs one statement; the number of rows it changed.
    pub fn execute<P: Params>(&self, sql: &str, params: P) -> Result<usize> {
        self.clock.begin()?;
        self.inner.execute(sql, bind(params)).map_err(|e| self.failed(sql, e))
    }

    /// Runs several statements separated by `;`, without parameters.
    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        self.clock.begin()?;
        self.batch(sql)
    }

    /// `execute_batch` whatever the time: what undoes work.
    fn batch(&self, sql: &str) -> Result<()> {
        self.inner.execute_batch(sql).map_err(|e| self.failed(sql, e))
    }

    pub fn prepare(&self, sql: &str) -> Result<Statement<'_>> {
        let statement = self.inner.prepare_cached(sql).map_err(wrap)?;
        // A reader does not run what would write, even to see it refused.
        if self.reader && !statement.readonly() {
            return Err(refused(sql, Error::Other("attempt to write a readonly database".into())));
        }
        Ok(Statement { inner: statement, clock: &self.clock })
    }

    /// The first row of a query through `f`; `Error::QueryReturnedNoRows` when there is none.
    pub fn query_row<T, P: Params, F: FnOnce(&Row) -> Result<T>>(&self, sql: &str, params: P, f: F) -> Result<T> {
        self.prepare(sql)?.query_row(params, f)
    }

    /// Begins a transaction that rolls back when dropped without `commit`. Unchecked: nothing stops a second one
    /// on the same connection until it is asked for (SQLite refuses it).
    pub fn unchecked_transaction(&self) -> Result<Transaction<'_>> {
        self.execute_batch(self.begin())?;
        Ok(Transaction { conn: self })
    }

    /// How a transaction begins here.
    fn begin(&self) -> &'static str {
        match self.write_first.get() {
            true => "BEGIN IMMEDIATE",
            false => "BEGIN DEFERRED",
        }
    }

    /// Whether a transaction is open.
    pub fn in_transaction(&self) -> bool {
        !self.inner.is_autocommit()
    }

    /// Marks a point the work after it can be undone to, leaving what came before. With no transaction open it is
    /// one of its own: `release` keeps the work for good, `rollback` (or dropping it) undoes it.
    pub fn savepoint(&self, name: &'static str) -> Result<Savepoint<'_>> {
        // With none around it, it begins one as `unchecked_transaction` does (the one SQLite would begin for it by
        // itself takes no write lock), and is that transaction, with no SQLite savepoint of its own: nothing goes
        // back to it but the whole transaction. A named one there would keep every page the transaction touches in
        // the sub-journal, in memory (`temp_store`), which SQLite walks from its start each time a statement inside
        // ends: a transaction of many statements would cost the square of their number.
        let outermost = self.inner.is_autocommit();
        match outermost {
            true => self.execute_batch(self.begin())?,
            false => self.execute_batch(&format!("SAVEPOINT {name}"))?,
        }
        Ok(Savepoint { conn: self, name, outermost, ended: false })
    }

    /// The database file: `Some("")` for one in memory.
    pub fn path(&self) -> Option<&str> {
        self.inner.path()
    }

    /// Stops a statement still running at `deadline`, which then fails, and begins none after it (but what undoes
    /// work); `None` stops none. SQLite asks a progress handler as the statement goes.
    pub fn stop_at(&self, deadline: Option<std::time::Instant>) -> Result<()> {
        self.inner.progress_handler(1000, deadline.map(|at| move || std::time::Instant::now() > at));
        self.clock.deadline.set(deadline);
        Ok(())
    }

    /// A write waits up to `wait` for another process that is writing to the file (the command line, a backup)
    /// instead of failing, and from here on a transaction takes the write lock as it begins: SQLite refuses at
    /// once, without waiting, one that has read and then wants to write while another writer is at work.
    pub fn wait_for_writers(&self, wait: std::time::Duration) -> Result<()> {
        self.inner.busy_timeout(wait).map_err(wrap)?;
        self.patience.set(wait);
        self.write_first.set(true);
        Ok(())
    }

    /// SQLite leaves foreign keys unchecked unless each connection asks.
    pub fn enforce_foreign_keys(&self) -> Result<()> {
        self.execute_batch("PRAGMA foreign_keys = ON;")
    }

    /// Keeps this connection to its own file: no attaching another database, and no pragma but the few the harness
    /// itself uses (`query_only`, the journal mode, listing a table's columns) and the change counter a full-text index
    /// reads (`data_version`). Whatever SQL it is given — a
    /// system's migrations, a script's `sql(…)` — is refused there by SQLite itself, not by reading the text.
    pub fn confine(&self) -> Result<()> {
        self.confined(false)
    }

    /// `confine`, and nothing that begins or ends a transaction or a savepoint either: for the SQL of others run
    /// inside a transaction the harness holds (a system's migrations), which can then keep no half of it with a
    /// `COMMIT` of its own. `confine` lifts it again, and must before the harness ends the transaction itself.
    pub fn confine_inside_transaction(&self) -> Result<()> {
        self.confined(true)
    }

    fn confined(&self, inside_transaction: bool) -> Result<()> {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        self.inner.authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
            AuthAction::Transaction { .. } | AuthAction::Savepoint { .. } if inside_transaction => Authorization::Deny,
            // `data_version` only reads a number: a full-text index (fts5) asks it at every read.
            AuthAction::Pragma { pragma_name, .. } if !matches!(pragma_name, "query_only" | "journal_mode" | "table_info" | "table_xinfo" | "data_version") => Authorization::Deny,
            // Where SQLite names the database for every other action, `ALTER TABLE … DROP COLUMN` names the column:
            // an altered table is judged by the database the action itself carries.
            AuthAction::AlterTable { database_name: "main" | "temp", .. } => Authorization::Allow,
            _ if ctx.database_name.is_some_and(|d| d != "main" && d != "temp") => Authorization::Deny,
            _ => Authorization::Allow,
        }));
        Ok(())
    }

    /// Readers and the writer stop blocking each other. Whether the file is in WAL now: in-memory databases cannot
    /// be, and a file another connection holds cannot be switched.
    pub fn use_wal(&self) -> bool {
        self.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0)).is_ok_and(|m| m.eq_ignore_ascii_case("wal"))
    }

    /// Folds the write-ahead log into the database file, so the file alone is the whole database.
    pub fn checkpoint(&self) -> Result<()> {
        self.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
    }

    /// Once the log is longer than `limit` bytes, folds it into the database file and empties it, waiting a moment
    /// for the readers in its way. For the writer, between transactions. The checkpoint SQLite makes by itself
    /// after a commit never waits: it stops at the oldest state a reader is still on, and the log cannot start
    /// over while a reader is in it. So with readers that are never all idle at once the log only grows: 900 MB in
    /// 40 seconds of reading and writing flat out, when this was measured.
    ///
    /// How long the log gets: past `limit`, the writer waits a moment for the readers in its way at its next
    /// commit. A wait that finds them still in it (a long request, the copy before migrations) is not made again
    /// until the log has grown by another quarter of `limit`; the commits in between try without waiting, and
    /// empty the log as soon as the readers are gone. So the log stays under `limit`, plus a quarter of it and one
    /// transaction for each wait that found the readers still in it, and a reader that stays costs the writer one
    /// wait for each quarter of `limit` written, not one at every commit. Nothing shortens the log past what a
    /// reader that stays is still reading: it is emptied at the first commit after that reader goes.
    pub fn trim_log(&self, limit: u64) {
        let c = &self.inner;
        let Some(log) = c.path().and_then(|path| std::fs::metadata(format!("{path}-wal")).ok()).map(|m| m.len()) else { return };
        if log <= limit || !c.is_autocommit() {
            return;
        }
        // Readers are in the way for as long as a request takes: a moment's wait finds them gone.
        let patient = self.trim_after.get().is_none_or(|from| log >= from);
        let _ = c.busy_timeout(if patient { std::time::Duration::from_millis(100) } else { std::time::Duration::ZERO });
        // SQLite's own call, not the pragma: a connection kept to its file (`confine`) is refused the pragma.
        // SAFETY: the handle is this connection's, open for as long as `c` is, and the name a C string.
        let done = unsafe {
            rusqlite::ffi::sqlite3_wal_checkpoint_v2(c.handle(), c"main".as_ptr(), rusqlite::ffi::SQLITE_CHECKPOINT_TRUNCATE, std::ptr::null_mut(), std::ptr::null_mut())
        };
        let _ = c.busy_timeout(self.patience.get());
        if done == rusqlite::ffi::SQLITE_OK {
            self.trim_after.set(None);
        } else if patient {
            self.trim_after.set(Some(log + limit / 4));
        }
    }

    /// The tables there are, by name. (Not SQLite's own, whose names begin `sqlite_`: a table named `sqlitex` is
    /// somebody's.)
    pub fn tables(&self) -> Result<Vec<String>> {
        self.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name")?.query_map([], |r| r.get(0))?.collect()
    }

    /// The indexes there are, by name: each with its definition (empty for one SQLite made by itself).
    pub fn indexes(&self) -> Result<Vec<(String, String)>> {
        self.prepare("SELECT name, coalesce(sql, '') FROM sqlite_master WHERE type = 'index' ORDER BY name")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    }

    /// Whether an index of this name is there.
    pub fn has_index(&self, name: &str) -> bool {
        self.prepare("SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1").and_then(|mut s| s.exists([name])).unwrap_or(false)
    }

    /// The columns of `table`, in order. (Not the `rowid` SQLite gives every row.)
    pub fn columns(&self, table: &str) -> Result<Vec<String>> {
        self.prepare("SELECT name FROM pragma_table_info(?1)")?.query_map([table], |r| r.get(0))?.collect()
    }

    /// Whether `table` has `column`: how a migration knows it has already run.
    pub fn has_column(&self, table: &str, column: &str) -> Result<bool> {
        Ok(self.columns(table)?.iter().any(|c| c.eq_ignore_ascii_case(column)))
    }

    /// The last number the database itself gave a row of `table` as its `id`, where it keeps one: an AUTOINCREMENT
    /// table (that is how an id is never given twice).
    pub fn last_id(&self, table: &str) -> Result<Option<i64>> {
        Ok(self.query_row("SELECT seq FROM sqlite_sequence WHERE name = ?1", [table], |r| r.get::<_, Option<i64>>(0)).optional()?.flatten())
    }

    /// Makes the next `id` the database gives a row of `table` come after `n`.
    pub fn set_last_id(&self, table: &str, n: i64) -> Result<()> {
        // Only an AUTOINCREMENT table keeps a count (once it has had a row); the others number a new row after the
        // highest there is.
        self.execute("INSERT INTO sqlite_sequence(name, seq) SELECT name, 0 FROM sqlite_master WHERE name = ?1 AND sql LIKE '%AUTOINCREMENT%' AND name NOT IN (SELECT name FROM sqlite_sequence)", [table])?;
        self.execute("UPDATE sqlite_sequence SET seq = ?2 WHERE name = ?1", params![table, n]).map(drop)
    }

    /// A full-text table with one text column, addressed by `rowid`.
    pub fn create_fts_table(&self, table: &str, column: &str) -> Result<()> {
        self.execute_batch(&format!("CREATE VIRTUAL TABLE IF NOT EXISTS {table} USING fts5({column}, tokenize = 'unicode61');"))
    }

    /// Makes `name(text)` callable from SQL on this connection: NULL gives NULL, text gives `f(text)`.
    pub fn create_text_function(&self, name: &str, f: fn(&str) -> String) -> Result<()> {
        use rusqlite::functions::FunctionFlags;
        let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
        self.inner.create_scalar_function(name, 1, flags, move |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|t| f(&t)))).map_err(wrap)
    }
}

/// A transaction: use it as the connection, `commit` to keep the work, drop it to undo.
pub struct Transaction<'conn> {
    conn: &'conn Connection,
}

impl Transaction<'_> {
    pub fn commit(self) -> Result<()> {
        let done = self.conn.execute_batch("COMMIT");
        if done.is_ok() {
            self.conn.ended();
        }
        done
    }
}

impl std::ops::Deref for Transaction<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.conn
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        // Still open: it was not committed, or the commit failed.
        if !self.conn.inner.is_autocommit() {
            let _ = self.conn.batch("ROLLBACK");
            self.conn.ended();
        }
    }
}

/// A savepoint: `release` keeps the work since it, `rollback` or dropping it undoes that work.
pub struct Savepoint<'conn> {
    conn: &'conn Connection,
    name: &'static str,
    /// It began the transaction it is in, and ends it.
    outermost: bool,
    ended: bool,
}

impl Savepoint<'_> {
    pub fn release(mut self) -> Result<()> {
        let done = self.conn.execute_batch(&match self.outermost {
            true => "COMMIT".to_string(),
            false => format!("RELEASE {}", self.name),
        });
        self.ended = done.is_ok();
        if self.ended && self.outermost {
            self.conn.ended();
        }
        done
    }

    pub fn rollback(self) {}
}

impl Drop for Savepoint<'_> {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let _ = self.conn.batch(&match self.outermost {
            true => "ROLLBACK".to_string(),
            false => format!("ROLLBACK TO {0}; RELEASE {0}", self.name),
        });
        if self.outermost {
            self.conn.ended();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The outermost savepoint is the transaction: kept by `release`, undone by `rollback` and by being dropped; one
    /// inside it undoes only its own work, which the outermost then keeps; asked for again while one is open, it is
    /// one inside it, and a transaction cannot begin there.
    #[test]
    fn the_outermost_savepoint_is_the_transaction_and_those_inside_it_undo_their_own_work() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t(v)").unwrap();
        let all = |c: &Connection| -> Vec<i64> {
            let mut st = c.prepare("SELECT v FROM t ORDER BY v").unwrap();
            st.query_map([], |r| r.get(0)).unwrap().collect::<std::result::Result<_, _>>().unwrap()
        };
        assert!(!conn.in_transaction());
        let kept = conn.savepoint("outer").unwrap();
        assert!(conn.in_transaction());
        conn.execute("INSERT INTO t VALUES (1)", []).unwrap();
        kept.release().unwrap();
        assert!(!conn.in_transaction());
        assert_eq!(all(&conn), [1]);

        let dropped = conn.savepoint("outer").unwrap();
        conn.execute("INSERT INTO t VALUES (2)", []).unwrap();
        drop(dropped);
        assert!(!conn.in_transaction());
        let undone = conn.savepoint("outer").unwrap();
        conn.execute("INSERT INTO t VALUES (3)", []).unwrap();
        undone.rollback();
        assert!(!conn.in_transaction());
        assert_eq!(all(&conn), [1]);

        let outer = conn.savepoint("outer").unwrap();
        conn.execute("INSERT INTO t VALUES (4)", []).unwrap();
        let inner = conn.savepoint("inner").unwrap();
        conn.execute("INSERT INTO t VALUES (5)", []).unwrap();
        inner.rollback();
        assert!(conn.in_transaction());
        let again = conn.savepoint("outer").unwrap();
        conn.execute("INSERT INTO t VALUES (6)", []).unwrap();
        assert!(conn.unchecked_transaction().is_err());
        again.release().unwrap();
        assert!(conn.in_transaction(), "a second one asked for inside is not the transaction");
        let kept_inner = conn.savepoint("inner").unwrap();
        conn.execute("INSERT INTO t VALUES (7)", []).unwrap();
        kept_inner.release().unwrap();
        outer.release().unwrap();
        assert!(!conn.in_transaction());
        assert_eq!(all(&conn), [1, 4, 6, 7]);
    }

    #[test]
    fn values_round_trip_and_errors_read_as_before() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT UNIQUE, score REAL, raw BLOB, flag INTEGER)").unwrap();
        let id: i64 = conn
            .query_row("INSERT INTO t(name, score, raw, flag) VALUES (?1, ?2, ?3, ?4) RETURNING id", params!["a", 1.5, Value::Blob(vec![1]), true], |r| r.get(0))
            .unwrap();
        let row = conn.query_row("SELECT name, score, raw, flag, id FROM t WHERE id = ?1", [id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, Vec<u8>>(2)?, r.get::<_, bool>(3)?, r.get::<_, Option<u32>>(4)?))
        });
        assert_eq!(row.unwrap(), ("a".to_string(), 1.5, vec![1], true, Some(1)));
        // Wrong type, out of range, no row, constraint: the messages rusqlite gave.
        let text = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap_err().to_string();
        assert_eq!(text("SELECT id FROM t"), "Invalid column type Integer at index: 0, name: id");
        assert_eq!(conn.query_row("SELECT -1", [], |r| r.get::<_, u32>(0)).unwrap_err().to_string(), "Integer -1 out of range at index 0");
        assert_eq!(text("SELECT name FROM t WHERE id = 9"), "Query returned no rows");
        assert_eq!(conn.query_row("SELECT 1 WHERE 0", [], |r| r.get::<_, i64>(0)).optional().unwrap(), None);
        let e = conn.execute("INSERT INTO t(name) VALUES (?1)", ["a"]).unwrap_err();
        assert!(e.is_constraint() && e.to_string() == "UNIQUE constraint failed: t.name", "{e}");
        assert!(!conn.execute("nonsense", []).unwrap_err().is_constraint());
    }

    #[test]
    fn a_dropped_transaction_rolls_back_and_a_failing_row_ends_the_list() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t(n INTEGER)").unwrap();
        {
            let tx = conn.unchecked_transaction().unwrap();
            tx.execute("INSERT INTO t VALUES (1)", []).unwrap();
        }
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute("INSERT INTO t VALUES (2)", []).unwrap();
        tx.execute("INSERT INTO t VALUES (3)", []).unwrap();
        tx.commit().unwrap();
        let all: Vec<i64> = conn.prepare("SELECT n FROM t ORDER BY n").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(all, [2, 3]);
        // The second row cannot be computed: the first is kept, the failure comes last. (Unsorted, so SQLite hands
        // rows over as it reads them.)
        let rows: Vec<Result<i64>> = conn.prepare("SELECT abs(CASE n WHEN 3 THEN -9223372036854775807 - 1 ELSE n END) FROM t").unwrap().query_map([], |r| r.get(0)).unwrap().collect();
        assert!(matches!(rows.as_slice(), [Ok(2), Err(Error::Other(_))]), "{rows:?}");
    }

    #[test]
    fn a_savepoint_inside_that_fails_leaves_the_transaction_to_the_outermost() {
        let conn = &Connection::open_in_memory().unwrap();
        // The outermost runs no `SAVEPOINT` (its name is not used); one inside that SQLite refuses (here its name;
        // in use, memory) fails and leaves the transaction open, which the outermost then ends.
        let outer = conn.savepoint("not a name").unwrap();
        assert!(conn.savepoint("not a name").is_err());
        assert!(conn.in_transaction());
        drop(outer);
        assert!(!conn.in_transaction());
    }

    #[test]
    fn savepoints_keep_or_undo_with_or_without_a_transaction_around_them() {
        let conn = &Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t(n INTEGER PRIMARY KEY)").unwrap();
        let all = |conn: &Connection| -> Vec<i64> { conn.prepare("SELECT n FROM t ORDER BY n").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect() };
        // Alone, it is a transaction of its own: released it is kept, dropped it is undone.
        let s = conn.savepoint("a").unwrap();
        conn.execute("INSERT INTO t VALUES (1)", []).unwrap();
        s.release().unwrap();
        let s = conn.savepoint("a").unwrap();
        conn.execute("INSERT INTO t VALUES (2)", []).unwrap();
        s.rollback();
        assert_eq!(all(conn), [1]);
        // Inside a transaction (or another savepoint) it undoes its own part and leaves the rest to them.
        let tx = conn.unchecked_transaction().unwrap();
        assert!(conn.unchecked_transaction().is_err(), "a second transaction is refused");
        tx.execute("INSERT INTO t VALUES (3)", []).unwrap();
        let s = tx.savepoint("a").unwrap();
        tx.execute("INSERT INTO t VALUES (4)", []).unwrap();
        drop(s);
        let s = tx.savepoint("a").unwrap();
        tx.execute("INSERT INTO t VALUES (5)", []).unwrap();
        // A statement that fails: SQLite undoes that one statement, and the savepoint keeps the rest.
        assert!(tx.execute("INSERT INTO t VALUES (5)", []).unwrap_err().is_constraint());
        s.release().unwrap();
        tx.execute("INSERT INTO t VALUES (6)", []).unwrap();
        tx.commit().unwrap();
        assert_eq!(all(conn), [1, 3, 5, 6]);
        // And all of it is over: a new transaction begins.
        conn.unchecked_transaction().unwrap().commit().unwrap();
    }

    #[test]
    fn tables_and_indexes_are_listed_and_keyless_rows_can_be_named() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE b(key TEXT NOT NULL); CREATE TABLE a(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT); CREATE INDEX \"x:a:name\" ON a(name); CREATE TABLE sqlitex(a);").unwrap();
        // SQLite's own (`sqlite_sequence`) left out; one whose name only begins alike is listed.
        assert_eq!(conn.tables().unwrap(), ["a", "b", "sqlitex"]);
        let named: Vec<(String, String)> = conn.indexes().unwrap().into_iter().filter(|(name, _)| name.starts_with("x:")).collect();
        assert!(matches!(named.as_slice(), [(name, sql)] if name == "x:a:name" && sql.contains("name")), "{named:?}");
        let row = |key: &str| conn.query_row("INSERT INTO b(key) VALUES (?1) RETURNING rowid", [key], |r| r.get::<_, i64>(0)).unwrap();
        let (one, two) = (row("k"), row("k"));
        assert_eq!(conn.execute("DELETE FROM b WHERE rowid IN (?1, ?2)", [one, two + 5]).unwrap(), 1);
        assert_eq!(conn.query_row("SELECT rowid FROM b", [], |r| r.get::<_, i64>(0)).unwrap(), two);
        // Text sorts by its bytes, and LIKE matches whatever the case of ASCII letters.
        conn.execute("INSERT INTO a(name) VALUES ('b'), ('B'), ('a'), ('é'), (NULL)", []).unwrap();
        let sorted: Vec<Option<String>> = conn.prepare("SELECT name FROM a ORDER BY name NULLS FIRST").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(sorted, [None, Some("B".into()), Some("a".into()), Some("b".into()), Some("é".into())]);
        assert_eq!(conn.query_row("SELECT count(*) FROM a WHERE name LIKE 'B' OR name LIKE 'É'", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    }

    #[test]
    fn columns_are_listed_and_ids_go_on_from_where_they_are_told() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE a(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT); CREATE TABLE b(id INTEGER PRIMARY KEY, n INTEGER)").unwrap();
        assert_eq!(conn.columns("a").unwrap(), ["id", "name"]);
        assert!(conn.has_column("A", "NAME").unwrap() && !conn.has_column("a", "nope").unwrap() && !conn.has_column("nope", "id").unwrap());
        let next = |table: &str| conn.query_row(&format!("INSERT INTO {table} DEFAULT VALUES RETURNING id"), [], |r| r.get::<_, i64>(0)).unwrap();
        // A table that has never had a row, told where another database's had got to.
        assert_eq!(conn.last_id("a").unwrap(), None);
        conn.set_last_id("a", 41).unwrap();
        assert_eq!((next("a"), conn.last_id("a").unwrap()), (42, Some(42)));
        // Rows that came with their numbers: the next one comes after the highest.
        conn.execute("INSERT INTO b(id) VALUES (5)", []).unwrap();
        conn.set_last_id("b", 5).unwrap();
        assert_eq!(next("b"), 6);
    }

    #[test]
    fn times_and_small_documents_are_read_alike() {
        let conn = Connection::open_in_memory().unwrap();
        let time = |t: &str, shift: &str| conn.query_row("SELECT datetime(?1, ?2)", [t, shift], |r| r.get::<_, Option<String>>(0)).unwrap();
        for (t, shift, said) in [
            ("2026-12-01", "+0 minutes", Some("2026-12-01 00:00:00")),
            ("2026-12-01 09:00", "-480 minutes", Some("2026-12-01 01:00:00")),
            ("2026-12-01T09:00:30", "+8 hours", Some("2026-12-01 17:00:30")),
            ("2026-12-01 09:00:30.5", "+30 days", Some("2026-12-31 09:00:30")),
            ("2026-12-01 09:00+08:00", "+0 minutes", Some("2026-12-01 01:00:00")),
            ("2026-12-01 09:00Z", "+1 hour", Some("2026-12-01 10:00:00")),
            // Not a time: nothing, and no error.
            ("下周一", "+0 minutes", None),
            ("tomorrow", "+0 minutes", None),
            ("2026-13-01", "+0 minutes", None),
            ("2026-12-01 25:00", "+0 minutes", None),
            ("", "+0 minutes", None),
        ] {
            assert_eq!(time(t, shift).as_deref(), said, "{t} {shift}");
        }
        assert_eq!(conn.query_row("SELECT datetime('now') > '2026-01-01', length(datetime('now', '-15 minutes'))", [], |r| Ok((r.get::<_, bool>(0)?, r.get::<_, i64>(1)?))).unwrap(), (true, 19));
        // Seconds since 1970, counted and read back; a count that is not given is now's.
        let (count, back, said): (i64, String, String) = conn
            .query_row("SELECT unixepoch('2027-01-15 08:00:00'), datetime(?1, 'unixepoch'), strftime('%Y-%m-%dT%H:%M:%SZ', coalesce(?2, unixepoch()), 'unixepoch')", params![1_800_000_000_i64, Some(86_400_i64)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        assert_eq!((count, back.as_str(), said.as_str()), (1_800_000_000, "2027-01-15 08:00:00", "1970-01-02T00:00:00Z"));
        let (now, since, ahead): (i64, String, i64) = conn
            .query_row("SELECT unixepoch(), strftime('%Y', coalesce(?1, unixepoch()), 'unixepoch'), unixepoch(datetime('now', '+2 seconds')) - unixepoch('now')", [None::<i64>], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        assert!(now > 1_780_000_000 && since.as_str() >= "2026" && (1..=3).contains(&ahead), "{now} {since} {ahead}");
        // `json_extract` where its answer is read as text, or asked whether it is there.
        let doc = r#"{"title":"标题","n":3,"single":true,"off":false,"none":null,"_i18n":{"zh-TW":{"_slug":"繁"}}}"#;
        let field = |path: &str| conn.query_row("SELECT json_extract(?1, ?2), json_extract(?1, ?2) IS NULL", [doc, path], |r| Ok((r.get::<_, Option<String>>(0).ok().flatten(), r.get::<_, bool>(1)?))).unwrap();
        assert_eq!(field("$.title"), (Some("标题".into()), false));
        assert_eq!(field("$._i18n.\"zh-TW\"._slug"), (Some("繁".into()), false));
        assert_eq!((field("$.none"), field("$.missing"), field("$._i18n.en._slug")), ((None, true), (None, true), (None, true)));
        let truth = |path: &str| conn.query_row("SELECT json_extract(?1, ?2)", [doc, path], |r| r.get::<_, Option<bool>>(0)).unwrap();
        assert_eq!((truth("$.single"), truth("$.off"), truth("$.missing")), (Some(true), Some(false), None));
        assert_eq!(conn.query_row("SELECT json_extract(?1, '$.n')", [doc], |r| r.get::<_, i64>(0)).unwrap(), 3);
    }

    /// A database file of a test's own in WAL, its log's length, and its removal.
    fn wal_file(name: &str) -> (std::path::PathBuf, Connection) {
        let file = std::env::temp_dir().join(format!("hc-db-{name}-{}.db", std::process::id()));
        let w = Connection::open(&file).unwrap();
        assert!(w.use_wal());
        w.execute_batch("CREATE TABLE t(a)").unwrap();
        (file, w)
    }

    fn log_len(file: &std::path::Path) -> u64 {
        std::fs::metadata(format!("{}-wal", file.display())).map_or(0, |m| m.len())
    }

    fn remove(file: &std::path::Path) {
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", file.display()));
        }
    }

    #[test]
    fn a_reader_that_stays_in_the_way_of_trimming_the_log_is_waited_for_once_a_stretch_not_every_commit() {
        let (file, w) = wal_file("trim");
        let r = Connection::open(&file).unwrap();
        r.execute_batch("BEGIN").unwrap();
        r.query_row("SELECT count(*) FROM t", [], |x| x.get::<_, i64>(0)).unwrap();
        // Past the limit: waited for once.
        w.execute_batch("INSERT INTO t VALUES (randomblob(100000))").unwrap();
        w.trim_log(64 << 10);
        // A small write after: not waited for again.
        w.execute_batch("INSERT INTO t VALUES (3)").unwrap();
        let next = std::time::Instant::now();
        w.trim_log(64 << 10);
        assert!(next.elapsed() < std::time::Duration::from_millis(50), "{:?}", next.elapsed());
        // The reader gone, the next try empties the log.
        drop(r);
        w.trim_log(64 << 10);
        assert_eq!(log_len(&file), 0);
        drop(w);
        remove(&file);
    }

    /// Readers that take turns, never both out, after one that stayed in the way of the first wait: the log is
    /// held to its limit and a quarter for each wait that found them still in it, not to whatever a stretch of
    /// time lets the writer add.
    #[test]
    fn the_log_stays_short_under_readers_that_move_on_after_one_stayed() {
        let (file, w) = wal_file("turns");
        let limit: u64 = 1 << 20;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let readers: Vec<_> = [0u64, 3]
            .into_iter()
            .map(|offset| {
                let (file, stop) = (file.clone(), stop.clone());
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(offset));
                    let c = Connection::open(&file).unwrap();
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        c.execute_batch("BEGIN").unwrap();
                        c.query_row("SELECT count(*) FROM t", [], |x| x.get::<_, i64>(0)).unwrap();
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        c.execute_batch("COMMIT").unwrap();
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                })
            })
            .collect();
        let stays = Connection::open(&file).unwrap();
        stays.execute_batch("BEGIN").unwrap();
        stays.query_row("SELECT count(*) FROM t", [], |x| x.get::<_, i64>(0)).unwrap();
        let mut stays = Some(stays);
        let mut most = 0;
        for _ in 0..300 {
            w.execute_batch("INSERT INTO t VALUES (randomblob(128000))").unwrap();
            let long = log_len(&file) > limit;
            w.trim_log(limit);
            // In the way of the first wait only.
            if long {
                stays = None;
            }
            most = most.max(log_len(&file));
        }
        assert!(stays.is_none());
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        readers.into_iter().for_each(|r| r.join().unwrap());
        assert!(most < 2 * limit, "the log reached {most} bytes");
        drop(w);
        remove(&file);
    }
}
