//! The one place that talks to the database engine. Everything else uses `db::Connection` and the few types beside
//! it, which mirror the part of rusqlite's API this project grew up on, so a second engine can sit behind the same
//! calls. No rusqlite or postgres type shows in the public surface.
//!
//! A row is read whole into owned values before a closure sees it, so `query_map` has run its query to the end by
//! the time it returns; a failure part-way comes out as the last item, as a cursor would have given it.
//!
//! # Two engines
//! `Connection::open` picks by the address: `postgres://…` is Postgres (`pg.rs`), anything else a SQLite file.
//! `engine()` says which, for the few places that must know. The SQL handed through is SQLite's dialect on both:
//! `?1` parameters, `datetime('now')`, and so on. On its way to Postgres the parameters are written in as literals,
//! SQLite's column types are respelled (text is told to sort and compare byte by byte, as SQLite's does), and the
//! functions in `compat.sql` are defined there when a database is opened. Postgres hands every value back as
//! text, which `FromSql::from_text` reads.
//!
//! SQL that cannot be the same for both is written twice where it belongs, chosen by `engine()`: a document's
//! fields (`query::field`, which `rules` uses too), the triggers (`cache`, `routes`, `search`), the full-text
//! index (`search`), and one test for a value in a list (`access::pointed_at`).
//!
//! Where the engines differ:
//! - `open_in_memory`, `path`: SQLite's database is one file (or memory) named by a path; Postgres has no path.
//!   `open_scratch` is Postgres's throwaway database, `open_schema` a schema of a database that stays until dropped.
//! - `enforce_foreign_keys`, `use_wal`, `checkpoint`, `trim_log`: SQLite pragmas; Postgres needs none of them.
//! - `columns`, `tables`, `indexes`: SQLite's `pragma_table_info` and `sqlite_master`, or Postgres's catalogs.
//! - `number_rows`: SQLite numbers the rows of every table (`rowid`); a Postgres table gets a column of that name.
//! - `last_id`, `set_last_id`: where each keeps the number it last gave a row (`sqlite_sequence`, a sequence).
//! - `lock`, `unlock`: an advisory lock for what two servers must not do at once; a SQLite file has one writer.
//!   `take_turn` is one held to the end of a transaction.
//! - `stop_at`: SQLite's progress handler, Postgres's `statement_timeout`.
//! - `server`: where a Postgres database is; SQLite has `path`.
//! - `savepoint`: with no transaction around it, it begins one itself: Postgres refuses a savepoint outside one.
//! - `wait_for_writers`: a SQLite file has one writer, and the others wait their turn for a while (a busy timeout,
//!   the write lock taken as a transaction begins). Postgres locks rows: a writer waits there for the row it wants,
//!   as long as the other holds it, and two transactions that read before they write are not kept apart.
//! - `Engine::like`: SQLite's `LIKE` ignores the case of ASCII letters, which on Postgres is `ILIKE`.
//! - A backup is a SQLite file: SQLite copies itself (`VACUUM INTO`) and a restore swaps the file; Postgres is
//!   copied out and in row by row (`backup.rs`, `convert.rs`).
//! - `create_fts_table`: an FTS5 virtual table. (`search.rs` reads it with `MATCH` and `bm25`, by `rowid`.) Postgres
//!   has none: `search.rs` keeps a table of its own there.
//! - `create_text_function`: a Rust function SQL can call (`hc_text` and `hc_terms`, called by the search triggers).
//!   Postgres cannot call Rust, so `search.rs` does that work itself there.
//! - `Transaction`: dropping one asks SQLite whether it is still open; on Postgres it is, until committed. There a
//!   statement that fails spoils the whole transaction (every later one fails, and so does `commit`), where SQLite
//!   undoes that statement alone and carries on. Code that means to carry on puts a `savepoint` around what may
//!   fail (`hooks::fire`, each data call of a function, each page a publish checks).
//! - Values read back: SQLite's are typed and read strictly; Postgres's are text, so `get_ref` gives `Text` there.
//!
//! # Readers
//! `readers` opens more connections to the same database that only read: a SQLite file opened read-only (in WAL
//! mode they read while the writer writes), or a Postgres session whose transactions are read-only. One that is
//! asked to write fails, and says so loudly (`refused`). `snapshot` gives a reader one view of the database until
//! `end_snapshot`: a read transaction on SQLite, a REPEATABLE READ one on Postgres, where a statement that fails is
//! undone alone so the view goes on as it does on SQLite.

mod pg;
mod tls;

use rusqlite::types::{Value as Native, ValueRef};
use std::path::Path;
use std::cell::Cell;
use std::rc::Rc;

/// Whether `target` is the address of a Postgres server (and not the path of a SQLite file).
pub fn is_postgres(target: &str) -> bool {
    pg::is_url(target)
}

/// Which database engine a connection talks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Sqlite,
    Postgres,
}

impl Engine {
    /// The operator that matches a pattern whatever the case of ASCII letters, as SQLite's `LIKE` does. For what a
    /// person typed; a pattern made from a path stays `LIKE`.
    pub fn like(self) -> &'static str {
        match self {
            Engine::Sqlite => "LIKE",
            Engine::Postgres => "ILIKE",
        }
    }
}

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

// Not a `From` impl: that would put a rusqlite type in the public surface.
fn wrap(e: rusqlite::Error) -> Error {
    match &e {
        rusqlite::Error::QueryReturnedNoRows => Error::QueryReturnedNoRows,
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => Error::Constraint(e.to_string()),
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

    /// From the text Postgres sends a value as, whatever its type there: `12`, `1.5`, `t`, `\x0aff`.
    fn from_text(text: &str) -> Option<Self>;
}

impl<T: FromSql> FromSql for Option<T> {
    fn from_sql(value: &Value) -> Option<Self> {
        match value {
            Value::Null => Some(None),
            v => T::from_sql(v).map(Some),
        }
    }

    fn from_text(text: &str) -> Option<Self> {
        T::from_text(text).map(Some)
    }
}

impl FromSql for String {
    fn from_sql(value: &Value) -> Option<Self> {
        match value {
            Value::Text(t) => Some(t.clone()),
            _ => None,
        }
    }

    fn from_text(text: &str) -> Option<Self> {
        Some(text.to_string())
    }
}

impl FromSql for Vec<u8> {
    fn from_sql(value: &Value) -> Option<Self> {
        match value {
            Value::Blob(b) => Some(b.clone()),
            _ => None,
        }
    }

    fn from_text(text: &str) -> Option<Self> {
        hex::decode(text.strip_prefix("\\x")?).ok()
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

    fn from_text(text: &str) -> Option<Self> {
        text.parse().ok()
    }
}

impl FromSql for bool {
    fn from_sql(value: &Value) -> Option<Self> {
        i64::from_sql(value).map(|n| n != 0)
    }

    fn from_text(text: &str) -> Option<Self> {
        i64::from_text(text).map(|n| n != 0)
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

            fn from_text(text: &str) -> Option<Self> {
                // A truth is `t` or `f` there, 1 or 0 in SQLite.
                match text {
                    "t" => Some(1),
                    "f" => Some(0),
                    n => n.parse().ok(),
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
    /// From Postgres: every value is `Text` (or `Null`) whatever its type there, and is read by `from_text`.
    text: bool,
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
        Row { names: names.clone(), values: (0..names.len()).map(value).collect(), text: false }
    }

    pub fn get<I: RowIndex, T: FromSql>(&self, idx: I) -> Result<T> {
        let i = idx.idx();
        let value = self.get_ref(i)?;
        if let (true, Value::Text(t)) = (self.text, value) {
            return T::from_text(t).ok_or_else(|| Error::Other(format!("Cannot read {t:?} as {} at index: {i}, name: {}", std::any::type_name::<T>(), self.names[i])));
        }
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
    inner: Prepared<'conn>,
    /// The connection's: none of its runs begins after its deadline, and each run is counted.
    clock: &'conn Clock,
}

enum Prepared<'conn> {
    Sqlite(rusqlite::Statement<'conn>),
    /// Nothing is prepared on Postgres: the SQL waits here for its values.
    Postgres(&'conn pg::Client, String),
}

fn names(statement: &rusqlite::Statement<'_>) -> Rc<[String]> {
    statement.column_names().into_iter().map(String::from).collect()
}

/// Runs `sql` on Postgres: its rows, and how many rows it changed.
fn pg_rows(pg: &pg::Client, sql: &str, params: impl Params) -> Result<(Vec<Row>, usize)> {
    let reply = pg.query(sql, &params.into_values())?;
    let names: Rc<[String]> = reply.names.into();
    let row = |values: Vec<Option<String>>| Row { names: names.clone(), values: values.into_iter().map(|v| v.map_or(Value::Null, Value::Text)).collect(), text: true };
    Ok((reply.rows.into_iter().map(row).collect(), reply.counts.last().map_or(0, |n| *n as usize)))
}

impl Statement<'_> {
    /// How many columns a row has. ponytail: Postgres learns it by running the query for no rows, so there it is 0
    /// for a statement that takes parameters or is not a SELECT; describe the statement if anything needs those.
    pub fn column_count(&self) -> usize {
        match &self.inner {
            Prepared::Sqlite(s) => s.column_count(),
            Prepared::Postgres(pg, sql) => pg.query(&format!("SELECT * FROM ({}) AS q LIMIT 0", sql.trim_end().trim_end_matches(';')), &[]).map_or(0, |r| r.names.len()),
        }
    }

    pub fn execute<P: Params>(&mut self, params: P) -> Result<usize> {
        self.clock.begin()?;
        match &mut self.inner {
            Prepared::Sqlite(s) => s.execute(bind(params)).map_err(wrap),
            Prepared::Postgres(pg, sql) => Ok(pg_rows(pg, sql, params)?.1),
        }
    }

    pub fn exists<P: Params>(&mut self, params: P) -> Result<bool> {
        self.clock.begin()?;
        match &mut self.inner {
            Prepared::Sqlite(s) => s.exists(bind(params)).map_err(wrap),
            Prepared::Postgres(pg, sql) => Ok(!pg_rows(pg, sql, params)?.0.is_empty()),
        }
    }

    /// The first row through `f`; `Error::QueryReturnedNoRows` when there is none.
    pub fn query_row<T, P: Params, F: FnOnce(&Row) -> Result<T>>(&mut self, params: P, f: F) -> Result<T> {
        self.clock.begin()?;
        let s = match &mut self.inner {
            Prepared::Sqlite(s) => s,
            Prepared::Postgres(pg, sql) => return f(pg_rows(pg, sql, params)?.0.first().ok_or(Error::QueryReturnedNoRows)?),
        };
        let (names, writes) = (names(s), !s.readonly());
        let mut rows = s.query(bind(params)).map_err(wrap)?;
        let row = Row::read(rows.next().map_err(wrap)?.ok_or(Error::QueryReturnedNoRows)?, &names);
        // `INSERT … RETURNING` has done its work by the first row, but only finishes (and, outside a transaction,
        // commits) at the end: step there, so a failure to finish is reported as `execute` would report it.
        while writes && rows.next().map_err(wrap)?.is_some() {}
        f(&row)
    }

    /// Every row through `f`, read before this returns.
    pub fn query_map<T, P: Params, F: FnMut(&Row) -> Result<T>>(&mut self, params: P, mut f: F) -> Result<std::vec::IntoIter<Result<T>>> {
        self.clock.begin()?;
        let s = match &mut self.inner {
            Prepared::Sqlite(s) => s,
            // Postgres computes every row or none: there is no failure part-way.
            Prepared::Postgres(pg, sql) => return Ok(pg_rows(pg, sql, params)?.0.iter().map(f).collect::<Vec<_>>().into_iter()),
        };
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
    inner: Inner,
    /// Postgres: a transaction is open. (SQLite can be asked.)
    in_tx: Cell<bool>,
    /// SQLite: a transaction takes the write lock as it begins (`wait_for_writers`).
    write_first: Cell<bool>,
    /// SQLite: how long it waits for a lock another connection holds: rusqlite's five seconds until
    /// `wait_for_writers` says.
    patience: Cell<std::time::Duration>,
    /// One of `readers`: it only reads.
    reader: bool,
    /// After its deadline no statement begins (`stop_at`), until the transaction ends.
    clock: Clock,
}

/// Opens one more connection to a database, for reading only (`Connection::readers`).
pub type Opener = Box<dyn Fn() -> Result<Connection> + Send + Sync>;

enum Inner {
    Sqlite(rusqlite::Connection),
    Postgres(pg::Client),
}

fn not_on_postgres<T>(what: &str) -> Result<T> {
    Err(Error::Other(format!("{what} is not available on Postgres yet")))
}

impl Connection {
    /// Opens the database at `target`: `postgres://…` (or `postgresql://…`) is a Postgres server, anything else the
    /// path of a SQLite file.
    pub fn open<P: AsRef<Path>>(target: P) -> Result<Connection> {
        Ok(Connection::new(match target.as_ref().to_str() {
            Some(url) if pg::is_url(url) => Inner::Postgres(pg::Client::open(url)?),
            _ => Inner::Sqlite(rusqlite::Connection::open(target).map_err(wrap)?),
        }))
    }

    fn new(inner: Inner) -> Connection {
        Connection { inner, in_tx: Cell::new(false), write_first: Cell::new(false), patience: Cell::new(std::time::Duration::from_secs(5)), reader: false, clock: Clock::default() }
    }

    /// How more connections to this database are opened, each for reading only: asked to write, one fails
    /// (`refused`). `None` for a SQLite database in memory, which no second connection can see.
    pub fn readers(&self) -> Option<Opener> {
        let reader = |inner| Connection { reader: true, ..Connection::new(inner) };
        match &self.inner {
            Inner::Sqlite(c) => {
                let path = c.path().filter(|p| !p.is_empty())?.to_string();
                Some(Box::new(move || {
                    use rusqlite::OpenFlags;
                    let c = rusqlite::Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(wrap)?;
                    // Refused before it runs, whatever the file allows. And a reader waits out the moments the
                    // writer has the log to itself (a checkpoint) instead of failing.
                    c.pragma_update(None, "query_only", true).map_err(wrap)?;
                    c.busy_timeout(std::time::Duration::from_secs(5)).map_err(wrap)?;
                    Ok(reader(Inner::Sqlite(c)))
                }))
            }
            Inner::Postgres(pg) => {
                let again = pg.again();
                Some(Box::new(move || Ok(reader(Inner::Postgres(again()?)))))
            }
        }
    }

    /// Whether this is one of `readers`.
    pub fn read_only(&self) -> bool {
        self.reader
    }

    /// Begins a reader's view: from its first read until `end_snapshot`, everything it reads is the database as
    /// that read found it, whatever is committed meanwhile. A statement that fails leaves the view open.
    pub fn snapshot(&self) -> Result<()> {
        match &self.inner {
            Inner::Sqlite(c) => c.execute_batch("BEGIN DEFERRED").map_err(wrap),
            Inner::Postgres(pg) => {
                pg.view();
                self.in_tx.set(true);
                Ok(())
            }
        }
    }

    /// Ends the view, so nothing old is seen by whoever uses the connection next. A failure means the connection
    /// is of no more use.
    pub fn end_snapshot(&self) -> Result<()> {
        match &self.inner {
            // Already over when SQLite itself gave it up (it does after a few kinds of failure).
            Inner::Sqlite(c) if c.is_autocommit() => Ok(()),
            Inner::Sqlite(c) => c.execute_batch("ROLLBACK").map_err(wrap),
            Inner::Postgres(pg) => {
                self.in_tx.set(false);
                pg.end_view()
            }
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
        rusqlite::Connection::open_in_memory().map(|c| Connection::new(Inner::Sqlite(c))).map_err(wrap)
    }

    /// What `open_in_memory` is, on the Postgres server at `url`: an empty schema of its own, dropped when the
    /// connection closes.
    pub fn open_scratch(url: &str) -> Result<Connection> {
        Ok(Connection::new(Inner::Postgres(pg::Client::open_scratch(url)?)))
    }

    /// Postgres: the schema `name` of the database at `url` and nothing else of it, made when it is not there:
    /// a copy of the data beside the data (`rehearse`). Not dropped when the connection closes. A name is
    /// lowercase letters, digits and `_`.
    pub fn open_schema(url: &str, name: &str) -> Result<Connection> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') || !pg::is_url(url) {
            return Err(Error::Other(format!("\"{name}\" is not the name of a schema of a Postgres database")));
        }
        Ok(Connection::new(Inner::Postgres(pg::Client::open_schema(url, name)?)))
    }

    pub fn engine(&self) -> Engine {
        match self.inner {
            Inner::Sqlite(_) => Engine::Sqlite,
            Inner::Postgres(_) => Engine::Postgres,
        }
    }

    /// How many statements this connection has begun. On Postgres each is a trip to the server, so this is what a
    /// page or a request costs there, which SQLite in the same process hides.
    pub fn statements(&self) -> u64 {
        self.clock.begun.get()
    }

    /// A transaction has ended, and with it the deadline set in it, as `SET LOCAL` ends on Postgres.
    fn ended(&self) {
        self.in_tx.set(false);
        self.clock.deadline.set(None);
    }

    /// Runs one statement; the number of rows it changed.
    pub fn execute<P: Params>(&self, sql: &str, params: P) -> Result<usize> {
        self.clock.begin()?;
        match &self.inner {
            Inner::Sqlite(c) => c.execute(sql, bind(params)).map_err(|e| self.failed(sql, e)),
            Inner::Postgres(pg) => Ok(pg_rows(pg, sql, params)?.1),
        }
    }

    /// Runs several statements separated by `;`, without parameters. (On Postgres, all of them or none.)
    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        self.clock.begin()?;
        self.batch(sql)
    }

    /// `execute_batch` whatever the time: what undoes work, and `stop_at` itself.
    fn batch(&self, sql: &str) -> Result<()> {
        match &self.inner {
            Inner::Sqlite(c) => c.execute_batch(sql).map_err(|e| self.failed(sql, e)),
            Inner::Postgres(pg) => pg.query(sql, &[]).map(drop),
        }
    }

    pub fn prepare(&self, sql: &str) -> Result<Statement<'_>> {
        let inner = match &self.inner {
            Inner::Sqlite(c) => {
                let statement = c.prepare(sql).map_err(wrap)?;
                // A reader does not run what would write, even to see it refused.
                if self.reader && !statement.readonly() {
                    return Err(refused(sql, Error::Other("attempt to write a readonly database".into())));
                }
                Prepared::Sqlite(statement)
            }
            Inner::Postgres(pg) => Prepared::Postgres(pg, sql.to_string()),
        };
        Ok(Statement { inner, clock: &self.clock })
    }

    /// The first row of a query through `f`; `Error::QueryReturnedNoRows` when there is none.
    pub fn query_row<T, P: Params, F: FnOnce(&Row) -> Result<T>>(&self, sql: &str, params: P, f: F) -> Result<T> {
        self.prepare(sql)?.query_row(params, f)
    }

    /// Begins a transaction that rolls back when dropped without `commit`. Unchecked: nothing stops a second one
    /// on the same connection until it is asked for.
    pub fn unchecked_transaction(&self) -> Result<Transaction<'_>> {
        // SQLite refuses a second one; Postgres would only warn, and the first `commit` would then end both.
        if matches!(self.inner, Inner::Postgres(_)) && self.in_tx.get() {
            return Err(Error::Other("cannot start a transaction within a transaction".into()));
        }
        self.execute_batch(self.begin())?;
        self.in_tx.set(true);
        Ok(Transaction { conn: self, ended: false })
    }

    /// How a transaction begins here.
    fn begin(&self) -> &'static str {
        match self.inner {
            Inner::Sqlite(_) if self.write_first.get() => "BEGIN IMMEDIATE",
            Inner::Sqlite(_) => "BEGIN DEFERRED",
            Inner::Postgres(_) => "BEGIN",
        }
    }

    /// Whether a transaction is open.
    pub fn in_transaction(&self) -> bool {
        match &self.inner {
            Inner::Sqlite(c) => !c.is_autocommit(),
            Inner::Postgres(_) => self.in_tx.get(),
        }
    }

    /// Marks a point the work after it can be undone to, leaving what came before. With no transaction open it is
    /// one of its own: `release` keeps the work for good, `rollback` (or dropping it) undoes it.
    pub fn savepoint(&self, name: &'static str) -> Result<Savepoint<'_>> {
        // With none around it, it begins one as `unchecked_transaction` does: Postgres refuses a savepoint outside
        // a transaction, and the one SQLite would begin for it by itself takes no write lock.
        let outermost = !self.in_transaction();
        match outermost {
            true => self.execute_batch(&format!("{}; SAVEPOINT {name}", self.begin()))?,
            false => self.execute_batch(&format!("SAVEPOINT {name}"))?,
        }
        self.in_tx.set(true);
        Ok(Savepoint { conn: self, name, outermost, ended: false })
    }

    // Where the engines differ; see the list at the top.

    /// The database file: `Some("")` for one in memory, `None` on Postgres.
    pub fn path(&self) -> Option<&str> {
        match &self.inner {
            Inner::Sqlite(c) => c.path(),
            Inner::Postgres(_) => None,
        }
    }

    /// The Postgres server and database, as `host/database` (`host:port/database` off the usual port): never the
    /// user or the password. `None` on SQLite.
    pub fn server(&self) -> Option<&str> {
        match &self.inner {
            Inner::Sqlite(_) => None,
            Inner::Postgres(pg) => Some(&pg.place),
        }
    }

    /// Postgres: waits until no other connection holds this database's (this schema's) lock, then holds it until
    /// `unlock`, or until the connection closes. For what two servers starting at once must not both do. A
    /// SQLite file has one writer at a time as it is.
    pub fn lock(&self) -> Result<()> {
        match self.inner {
            Inner::Sqlite(_) => Ok(()),
            Inner::Postgres(_) => self.execute_batch("SELECT pg_advisory_lock(4200, hashtext(current_schema()))"),
        }
    }

    pub fn unlock(&self) -> Result<()> {
        match self.inner {
            Inner::Sqlite(_) => Ok(()),
            Inner::Postgres(_) => self.execute_batch("SELECT pg_advisory_unlock(4200, hashtext(current_schema()))"),
        }
    }

    /// Postgres, in a transaction: waits until no other connection's transaction has taken this database's turn,
    /// then has it until this one ends. For what runs on a clock (a function's run), so that another server's
    /// run is waited for before the clock starts, not on it. A SQLite transaction here has had the file's write
    /// lock since it began (`wait_for_writers`).
    // ponytail: only function runs take a turn, so a run still waits on its clock for rows another server's
    // publish or submission holds. Have every transaction take it as it begins if those waits ever stop runs.
    pub fn take_turn(&self) -> Result<()> {
        match self.inner {
            Inner::Sqlite(_) => Ok(()),
            // Its own key: 4201 is the search index's (`search::refresh`), which has nothing to wait for here.
            Inner::Postgres(_) => self.execute_batch("SELECT pg_advisory_xact_lock(4202, hashtext(current_schema()))"),
        }
    }

    /// Stops a statement still running at `deadline`, which then fails, and begins none after it (but what undoes
    /// work); `None` stops none. SQLite asks a progress handler as the statement goes; Postgres is told
    /// `statement_timeout` for what is left of the transaction, counted from now, so it is told again before each
    /// statement that has less time left.
    pub fn stop_at(&self, deadline: Option<std::time::Instant>) -> Result<()> {
        self.clock.deadline.set(None);
        match &self.inner {
            Inner::Sqlite(c) => c.progress_handler(1000, deadline.map(|at| move || std::time::Instant::now() > at)),
            Inner::Postgres(_) => self.batch(&match deadline {
                Some(at) => format!("SET LOCAL statement_timeout = {}", at.saturating_duration_since(std::time::Instant::now()).as_millis().max(1)),
                None => "SET LOCAL statement_timeout TO DEFAULT".into(),
            })?,
        }
        self.clock.deadline.set(deadline);
        Ok(())
    }

    /// SQLite: a write waits up to `wait` for another process that is writing to the file (the command line, a
    /// backup) instead of failing, and from here on a transaction takes the write lock as it begins: SQLite
    /// refuses at once, without waiting, one that has read and then wants to write while another writer is at
    /// work. Postgres needs neither: a writer there waits for the rows another holds until that one ends.
    pub fn wait_for_writers(&self, wait: std::time::Duration) -> Result<()> {
        if let Inner::Sqlite(c) = &self.inner {
            c.busy_timeout(wait).map_err(wrap)?;
            self.patience.set(wait);
            self.write_first.set(true);
        }
        Ok(())
    }

    /// SQLite leaves foreign keys unchecked unless each connection asks; Postgres always checks.
    pub fn enforce_foreign_keys(&self) -> Result<()> {
        match self.inner {
            Inner::Sqlite(_) => self.execute_batch("PRAGMA foreign_keys = ON;"),
            Inner::Postgres(_) => Ok(()),
        }
    }

    /// Readers and the writer stop blocking each other, which on Postgres they never do. In-memory databases
    /// cannot use WAL; that is not an error.
    /// Keeps this connection to its own file: no attaching another database, and no pragma but the few the harness
    /// itself uses (`query_only`, the journal mode, listing a table's columns). Whatever SQL it is given — a
    /// system's migrations, a script's `sql(…)` — is refused there by SQLite itself, not by reading the text.
    /// (Postgres: nothing to do here; a schema of its own is what keeps it apart.)
    pub fn confine(&self) -> Result<()> {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        if let Inner::Sqlite(c) = &self.inner {
            c.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
                AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
                AuthAction::Pragma { pragma_name, .. } if !matches!(pragma_name, "query_only" | "journal_mode" | "table_info" | "table_xinfo") => Authorization::Deny,
                _ if ctx.database_name.is_some_and(|d| d != "main" && d != "temp") => Authorization::Deny,
                _ => Authorization::Allow,
            }));
        }
        Ok(())
    }

    pub fn use_wal(&self) {
        if let Inner::Sqlite(_) = self.inner {
            let _ = self.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()));
        }
    }

    /// Folds the write-ahead log into the database file, so the file alone is the whole database.
    pub fn checkpoint(&self) -> Result<()> {
        match self.inner {
            Inner::Sqlite(_) => self.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);"),
            Inner::Postgres(_) => Ok(()),
        }
    }

    /// SQLite: once the log is longer than `limit` bytes, folds it into the database file and empties it,
    /// waiting a moment for the readers in its way. For the writer, between transactions. The checkpoint SQLite
    /// makes by itself after a commit never waits: it stops at the oldest state a reader is still on, and the
    /// log cannot start over while a reader is in it. So with readers that are never all idle at once the log
    /// only grows: 900 MB in 40 seconds of reading and writing flat out, when this was measured.
    pub fn trim_log(&self, limit: u64) {
        let Inner::Sqlite(c) = &self.inner else { return };
        let long = c.path().is_some_and(|path| std::fs::metadata(format!("{path}-wal")).is_ok_and(|log| log.len() > limit));
        if long && c.is_autocommit() {
            // Readers are in the way for as long as a request takes. One that takes longer is not waited for:
            // what can be folded in is, and the writer that lets go next tries again.
            let _ = c.busy_timeout(std::time::Duration::from_millis(100));
            let _ = self.checkpoint();
            let _ = c.busy_timeout(self.patience.get());
        }
    }

    /// The tables there are, by name. (Not SQLite's own.)
    pub fn tables(&self) -> Result<Vec<String>> {
        let sql = match self.inner {
            Inner::Sqlite(_) => "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            Inner::Postgres(_) => "SELECT tablename FROM pg_tables WHERE schemaname = current_schema() ORDER BY tablename",
        };
        self.prepare(sql)?.query_map([], |r| r.get(0))?.collect()
    }

    /// The indexes there are, by name: each with its definition in the engine's own words (empty for one SQLite
    /// made by itself).
    pub fn indexes(&self) -> Result<Vec<(String, String)>> {
        let sql = match self.inner {
            Inner::Sqlite(_) => "SELECT name, coalesce(sql, '') FROM sqlite_master WHERE type = 'index' ORDER BY name",
            Inner::Postgres(_) => "SELECT indexname, indexdef FROM pg_indexes WHERE schemaname = current_schema() ORDER BY indexname",
        };
        self.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    }

    /// Whether an index of this name is there.
    pub fn has_index(&self, name: &str) -> bool {
        let sql = match self.inner {
            Inner::Sqlite(_) => "SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1",
            Inner::Postgres(_) => "SELECT 1 FROM pg_indexes WHERE schemaname = current_schema() AND indexname = ?1",
        };
        self.prepare(sql).and_then(|mut s| s.exists([name])).unwrap_or(false)
    }

    /// Lets SQL name single rows of a table that has no key, as `rowid`: SQLite numbers every row so; a Postgres
    /// table is given a column of that name. (After the table's own columns, so nothing else sees it.)
    pub fn number_rows(&self, table: &str) -> Result<()> {
        match self.inner {
            Inner::Sqlite(_) => Ok(()),
            Inner::Postgres(_) => self.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN IF NOT EXISTS rowid BIGINT GENERATED ALWAYS AS IDENTITY")),
        }
    }

    /// The columns of `table`, in order. (Not the `rowid` SQLite gives every row.)
    pub fn columns(&self, table: &str) -> Result<Vec<String>> {
        let sql = match self.inner {
            Inner::Sqlite(_) => "SELECT name FROM pragma_table_info(?1)",
            Inner::Postgres(_) => "SELECT column_name FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = lower(?1) ORDER BY ordinal_position",
        };
        self.prepare(sql)?.query_map([table], |r| r.get(0))?.collect()
    }

    /// Whether `table` has `column`: how a migration knows it has already run.
    pub fn has_column(&self, table: &str, column: &str) -> Result<bool> {
        Ok(self.columns(table)?.iter().any(|c| c.eq_ignore_ascii_case(column)))
    }

    /// The last number the database itself gave a row of `table` as its `id`, where it keeps one: SQLite for an
    /// AUTOINCREMENT table (that is how an id is never given twice), Postgres for every `INTEGER PRIMARY KEY`.
    pub fn last_id(&self, table: &str) -> Result<Option<i64>> {
        let sql = match self.inner {
            Inner::Sqlite(_) => "SELECT seq FROM sqlite_sequence WHERE name = ?1",
            Inner::Postgres(_) => "SELECT pg_sequence_last_value(pg_get_serial_sequence(?1, 'id')::regclass)",
        };
        Ok(self.query_row(sql, [table], |r| r.get::<_, Option<i64>>(0)).optional()?.flatten())
    }

    /// Makes the next `id` the database gives a row of `table` come after `n`.
    pub fn set_last_id(&self, table: &str, n: i64) -> Result<()> {
        match self.inner {
            // Only an AUTOINCREMENT table keeps a count (once it has had a row); the others number a new row after
            // the highest there is.
            Inner::Sqlite(_) => {
                self.execute("INSERT INTO sqlite_sequence(name, seq) SELECT name, 0 FROM sqlite_master WHERE name = ?1 AND sql LIKE '%AUTOINCREMENT%' AND name NOT IN (SELECT name FROM sqlite_sequence)", [table])?;
                self.execute("UPDATE sqlite_sequence SET seq = ?2 WHERE name = ?1", params![table, n]).map(drop)
            }
            // A sequence starts at 1: a count of 0 (a SQLite table that has numbered no row yet) is "next is 1".
            Inner::Postgres(_) => self.query_row("SELECT setval(pg_get_serial_sequence(?1, 'id'), greatest(?2, 1), ?2 >= 1)", params![table, n], |_| Ok(())),
        }
    }

    /// A full-text table with one text column, addressed by `rowid`.
    pub fn create_fts_table(&self, table: &str, column: &str) -> Result<()> {
        match self.inner {
            Inner::Sqlite(_) => self.execute_batch(&format!("CREATE VIRTUAL TABLE IF NOT EXISTS {table} USING fts5({column}, tokenize = 'unicode61');")),
            Inner::Postgres(_) => not_on_postgres("A full-text table"),
        }
    }

    /// Makes `name(text)` callable from SQL on this connection: NULL gives NULL, text gives `f(text)`.
    pub fn create_text_function(&self, name: &str, f: fn(&str) -> String) -> Result<()> {
        use rusqlite::functions::FunctionFlags;
        let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
        match &self.inner {
            Inner::Sqlite(c) => c.create_scalar_function(name, 1, flags, move |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|t| f(&t)))).map_err(wrap),
            Inner::Postgres(_) => not_on_postgres("A function written in Rust"),
        }
    }
}

/// A transaction: use it as the connection, `commit` to keep the work, drop it to undo.
pub struct Transaction<'conn> {
    conn: &'conn Connection,
    /// Postgres: it has been committed.
    ended: bool,
}

impl Transaction<'_> {
    pub fn commit(mut self) -> Result<()> {
        // On Postgres a statement that fails spoils its transaction, and `COMMIT` then quietly rolls back: ask for
        // something first, so a spoiled one is an error here (and is rolled back when this drops).
        let done = self.conn.execute_batch(match self.conn.inner {
            Inner::Sqlite(_) => "COMMIT",
            Inner::Postgres(_) => "SELECT 1; COMMIT",
        });
        self.ended = done.is_ok();
        if self.ended {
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
        let open = match &self.conn.inner {
            Inner::Sqlite(c) => !c.is_autocommit(),
            Inner::Postgres(_) => !self.ended,
        };
        if open {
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
        // As in `Transaction::commit`: on Postgres a failed statement has spoiled everything since the savepoint,
        // and that is an error here, not a quiet undoing. (Dropping this then rolls back.)
        let done = self.conn.execute_batch(&match self.outermost {
            true => format!("RELEASE {}; COMMIT", self.name),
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

    /// On SQLite, and on Postgres when `HC_TEST_DATABASE_URL` names a server.
    fn both(check: fn(&Connection)) {
        check(&Connection::open_in_memory().unwrap());
        if let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") {
            check(&Connection::open_scratch(&url).unwrap());
        }
    }

    #[test]
    fn savepoints_keep_or_undo_with_or_without_a_transaction_around_them() {
        both(|conn| {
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
            // A statement that fails: whatever the engine makes of the savepoint then, the transaction around it
            // carries on once the savepoint is gone.
            assert!(tx.execute("INSERT INTO t VALUES (5)", []).unwrap_err().is_constraint());
            let kept = s.release().is_ok();
            assert_eq!(kept, conn.engine() == Engine::Sqlite, "SQLite undoes the one statement, Postgres everything since the savepoint");
            tx.execute("INSERT INTO t VALUES (6)", []).unwrap();
            tx.commit().unwrap();
            assert_eq!(all(conn), if kept { vec![1, 3, 5, 6] } else { vec![1, 3, 6] });
            // And all of it is over: a new transaction begins.
            conn.unchecked_transaction().unwrap().commit().unwrap();
        });
    }

    #[test]
    fn tables_and_indexes_are_listed_and_keyless_rows_can_be_named() {
        both(|conn| {
            conn.execute_batch("CREATE TABLE b(key TEXT NOT NULL); CREATE TABLE a(id INTEGER PRIMARY KEY, name TEXT); CREATE INDEX \"x:a:name\" ON a(name);").unwrap();
            conn.number_rows("b").unwrap();
            conn.number_rows("b").unwrap();
            assert_eq!(conn.tables().unwrap(), ["a", "b"]);
            let named: Vec<(String, String)> = conn.indexes().unwrap().into_iter().filter(|(name, _)| name.starts_with("x:")).collect();
            assert!(matches!(named.as_slice(), [(name, sql)] if name == "x:a:name" && sql.contains("name")), "{named:?}");
            let row = |key: &str| conn.query_row("INSERT INTO b(key) VALUES (?1) RETURNING rowid", [key], |r| r.get::<_, i64>(0)).unwrap();
            let (one, two) = (row("k"), row("k"));
            assert_eq!(conn.execute("DELETE FROM b WHERE rowid IN (?1, ?2)", [one, two + 5]).unwrap(), 1);
            assert_eq!(conn.query_row("SELECT rowid FROM b", [], |r| r.get::<_, i64>(0)).unwrap(), two);
            // Text sorts by its bytes on both, and LIKE's case-blind match is asked for by name.
            conn.execute("INSERT INTO a(name) VALUES ('b'), ('B'), ('a'), ('é'), (NULL)", []).unwrap();
            let sorted: Vec<Option<String>> = conn.prepare("SELECT name FROM a ORDER BY name NULLS FIRST").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            assert_eq!(sorted, [None, Some("B".into()), Some("a".into()), Some("b".into()), Some("é".into())]);
            let like = conn.engine().like();
            assert_eq!(conn.query_row(&format!("SELECT count(*) FROM a WHERE name {like} 'B' OR name {like} 'É'"), [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        });
    }

    #[test]
    fn columns_are_listed_and_ids_go_on_from_where_they_are_told() {
        both(|conn| {
            conn.execute_batch("CREATE TABLE a(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT); CREATE TABLE b(id INTEGER PRIMARY KEY, n INTEGER)").unwrap();
            assert_eq!(conn.columns("a").unwrap(), ["id", "name"]);
            assert!(conn.has_column("A", "NAME").unwrap() && !conn.has_column("a", "nope").unwrap() && !conn.has_column("nope", "id").unwrap());
            let next = |table: &str| conn.query_row(&format!("INSERT INTO {table} DEFAULT VALUES RETURNING id"), [], |r| r.get::<_, i64>(0)).unwrap();
            // A table that has never had a row, told where another database's had got to.
            assert_eq!(conn.last_id("a").unwrap(), None);
            conn.set_last_id("a", 41).unwrap();
            assert_eq!((next("a"), conn.last_id("a").unwrap()), (42, Some(42)));
            // Rows that came with their numbers: the next one comes after the highest, however each engine knows.
            conn.execute("INSERT INTO b(id) VALUES (5)", []).unwrap();
            conn.set_last_id("b", 5).unwrap();
            assert_eq!(next("b"), 6);
            // A lock taken twice is given back twice.
            conn.lock().and_then(|()| conn.lock()).and_then(|()| conn.unlock()).and_then(|()| conn.unlock()).unwrap();
            assert_eq!(conn.server().is_some(), conn.engine() == Engine::Postgres);
        });
    }

    #[test]
    fn times_and_small_documents_are_read_alike() {
        both(|conn| {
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
        });
    }

    /// Against a real server, when `HC_TEST_DATABASE_URL` names one: the same calls, the same answers.
    #[test]
    fn postgres_answers_the_same_calls() {
        let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") else { return };
        let conn = Connection::open_scratch(&url).unwrap();
        assert!(conn.engine() == Engine::Postgres && conn.path().is_none());
        conn.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT UNIQUE, score REAL, raw BLOB, flag INTEGER, at TEXT DEFAULT (datetime('now')))").unwrap();
        assert!(conn.has_column("t", "score").unwrap() && !conn.has_column("t", "nope").unwrap());
        // Whatever is in a value, it comes back as it went in, and the table is still there afterwards.
        let hostile = ["it's", "'", "\\", "\\'; DROP TABLE t; --", "'; DROP TABLE t; --", "$$ ?1 $1 /* -- \"", "陶瓷'杯\n\t", ""];
        for (i, name) in hostile.iter().enumerate() {
            let raw: Vec<u8> = (0..=255).collect();
            let id: i64 = conn
                .query_row("INSERT INTO t(name, score, raw, flag) VALUES (?1, ?2, ?3, ?4) RETURNING id", params![name, -1.5 * i as f64, Value::Blob(raw.clone()), i % 2 == 0], |r| r.get(0))
                .unwrap();
            let row = conn.query_row("SELECT name, score, raw, flag, id, at FROM t WHERE id = ?1 AND name = ?2", params![id, name], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, Vec<u8>>(2)?, r.get::<_, bool>(3)?, r.get::<_, Option<u32>>(4)?, r.get::<_, String>(5)?))
            });
            let (back, score, bytes, flag, same, at) = row.unwrap();
            assert_eq!((back.as_str(), score, bytes, flag, same), (*name, -1.5 * i as f64, raw, i % 2 == 0, Some(id as u32)));
            assert_eq!(at.len(), "2026-01-01 00:00:00".len(), "{at}");
        }
        assert_eq!(conn.query_row("SELECT count(*), max(score), raw IS NULL FROM t WHERE flag = ?1 GROUP BY 3", [1], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?, r.get::<_, bool>(2)?))).unwrap(), (4, 0.0, false));
        assert_eq!(conn.query_row("SELECT ?1, ?2, ?3", params![Option::<i64>::None, f64::INFINITY, i64::MIN], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, f64>(1)?, r.get::<_, i64>(2)?))).unwrap(), (None, f64::INFINITY, i64::MIN));
        assert!(conn.execute("INSERT INTO t(name) VALUES (?1)", ["a\0b"]).is_err());
        // No row, a constraint, nonsense, a value that does not fit, a wrong count of parameters.
        assert!(matches!(conn.query_row("SELECT name FROM t WHERE id = 99", [], |r| r.get::<_, String>(0)), Err(Error::QueryReturnedNoRows)));
        assert_eq!(conn.query_row("SELECT 1 WHERE false", [], |r| r.get::<_, i64>(0)).optional().unwrap(), None);
        assert!(conn.execute("INSERT INTO t(name) VALUES (?1)", ["it's"]).unwrap_err().is_constraint());
        assert!(!conn.execute("nonsense", []).unwrap_err().is_constraint());
        assert!(conn.query_row("SELECT -1", [], |r| r.get::<_, u32>(0)).is_err());
        assert!(conn.execute("DELETE FROM t WHERE id = ?1", params![1, 2]).is_err());
        assert_eq!(conn.execute("UPDATE t SET flag = 0 WHERE flag = 1", []).unwrap(), 4);
        // A dropped transaction is undone, a committed one kept; and all of it works from inside a runtime.
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            {
                let tx = conn.unchecked_transaction().unwrap();
                tx.execute("DELETE FROM t", []).unwrap();
            }
            let tx = conn.unchecked_transaction().unwrap();
            tx.execute("DELETE FROM t WHERE id > ?1", [2]).unwrap();
            tx.commit().unwrap();
        });
        let left: Vec<i64> = conn.prepare("SELECT id FROM t ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(left, [1, 2]);
        // A statement that fails spoils the transaction: committing it is an error, not a silent rollback.
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute("DELETE FROM t WHERE id = 1", []).unwrap();
        assert!(tx.execute("nonsense", []).is_err());
        assert!(tx.commit().is_err());
        assert_eq!(conn.query_row("SELECT count(*), count(*) > 1 FROM t", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).unwrap(), (2, 1));
        assert_eq!(conn.prepare("SELECT id, name FROM t").unwrap().column_count(), 2);
    }
}
