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
//! SQLite's column types are respelled, and the functions in `compat.sql` are defined there when a database is
//! opened. Postgres hands every value back as text, which `FromSql::from_text` reads.
//!
//! Where the engines differ:
//! - `open_in_memory`, `path`: SQLite's database is one file (or memory) named by a path; Postgres has no path.
//!   `open_scratch` is Postgres's throwaway database.
//! - `enforce_foreign_keys`, `use_wal`, `checkpoint`: SQLite pragmas; Postgres needs none of them.
//! - `has_column`: `pragma_table_info` or `information_schema`; the migrations in `store::setup` ask.
//! - `copy_to`: `VACUUM INTO`, the consistent copy a backup zips. (`backup.rs` also swaps the database file itself.)
//!   Not on Postgres yet.
//! - `create_fts_table`: an FTS5 virtual table. (`search.rs` reads it with `MATCH` and `bm25`, by `rowid`.) Not on
//!   Postgres yet.
//! - `create_text_function`: a Rust function SQL can call (`hc_text` and `hc_terms`, called by the search triggers).
//!   Not on Postgres yet.
//! - `Transaction`: dropping one asks SQLite whether it is still open; on Postgres it is, until committed. There a
//!   statement that fails spoils the whole transaction (every later one fails, and so does `commit`), where SQLite
//!   undoes that statement alone and carries on.
//! - Values read back: SQLite's are typed and read strictly; Postgres's are text, so `get_ref` gives `Text` there.

mod pg;

use rusqlite::types::{Value as Native, ValueRef};
use std::path::Path;
use std::rc::Rc;

/// Which database engine a connection talks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Sqlite,
    Postgres,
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

/// A prepared statement, to run more than once or to read many rows from.
pub struct Statement<'conn> {
    inner: Prepared<'conn>,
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
        match &mut self.inner {
            Prepared::Sqlite(s) => s.execute(bind(params)).map_err(wrap),
            Prepared::Postgres(pg, sql) => Ok(pg_rows(pg, sql, params)?.1),
        }
    }

    pub fn exists<P: Params>(&mut self, params: P) -> Result<bool> {
        match &mut self.inner {
            Prepared::Sqlite(s) => s.exists(bind(params)).map_err(wrap),
            Prepared::Postgres(pg, sql) => Ok(!pg_rows(pg, sql, params)?.0.is_empty()),
        }
    }

    /// The first row through `f`; `Error::QueryReturnedNoRows` when there is none.
    pub fn query_row<T, P: Params, F: FnOnce(&Row) -> Result<T>>(&mut self, params: P, f: F) -> Result<T> {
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
}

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
        let inner = match target.as_ref().to_str() {
            Some(url) if pg::is_url(url) => Inner::Postgres(pg::Client::open(url)?),
            _ => Inner::Sqlite(rusqlite::Connection::open(target).map_err(wrap)?),
        };
        Ok(Connection { inner })
    }

    pub fn open_in_memory() -> Result<Connection> {
        rusqlite::Connection::open_in_memory().map(|c| Connection { inner: Inner::Sqlite(c) }).map_err(wrap)
    }

    /// What `open_in_memory` is, on the Postgres server at `url`: an empty schema of its own, dropped when the
    /// connection closes.
    pub fn open_scratch(url: &str) -> Result<Connection> {
        Ok(Connection { inner: Inner::Postgres(pg::Client::open_scratch(url)?) })
    }

    pub fn engine(&self) -> Engine {
        match self.inner {
            Inner::Sqlite(_) => Engine::Sqlite,
            Inner::Postgres(_) => Engine::Postgres,
        }
    }

    /// Runs one statement; the number of rows it changed.
    pub fn execute<P: Params>(&self, sql: &str, params: P) -> Result<usize> {
        match &self.inner {
            Inner::Sqlite(c) => c.execute(sql, bind(params)).map_err(wrap),
            Inner::Postgres(pg) => Ok(pg_rows(pg, sql, params)?.1),
        }
    }

    /// Runs several statements separated by `;`, without parameters. (On Postgres, all of them or none.)
    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        match &self.inner {
            Inner::Sqlite(c) => c.execute_batch(sql).map_err(wrap),
            Inner::Postgres(pg) => pg.query(sql, &[]).map(drop),
        }
    }

    pub fn prepare(&self, sql: &str) -> Result<Statement<'_>> {
        let inner = match &self.inner {
            Inner::Sqlite(c) => Prepared::Sqlite(c.prepare(sql).map_err(wrap)?),
            Inner::Postgres(pg) => Prepared::Postgres(pg, sql.to_string()),
        };
        Ok(Statement { inner })
    }

    /// The first row of a query through `f`; `Error::QueryReturnedNoRows` when there is none.
    pub fn query_row<T, P: Params, F: FnOnce(&Row) -> Result<T>>(&self, sql: &str, params: P, f: F) -> Result<T> {
        self.prepare(sql)?.query_row(params, f)
    }

    /// Begins a transaction that rolls back when dropped without `commit`. Unchecked: nothing stops a second one
    /// on the same connection except the engine.
    pub fn unchecked_transaction(&self) -> Result<Transaction<'_>> {
        self.execute_batch(match self.inner {
            Inner::Sqlite(_) => "BEGIN DEFERRED",
            Inner::Postgres(_) => "BEGIN",
        })?;
        Ok(Transaction { conn: self, ended: false })
    }

    // Where the engines differ; see the list at the top.

    /// The database file: `Some("")` for one in memory, `None` on Postgres.
    pub fn path(&self) -> Option<&str> {
        match &self.inner {
            Inner::Sqlite(c) => c.path(),
            Inner::Postgres(_) => None,
        }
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

    /// Whether `table` has `column`: how a migration knows it has already run.
    pub fn has_column(&self, table: &str, column: &str) -> Result<bool> {
        let sql = match self.inner {
            Inner::Sqlite(_) => "SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2",
            Inner::Postgres(_) => "SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = lower(?1) AND column_name = lower(?2)",
        };
        self.prepare(sql)?.exists([table, column])
    }

    /// Writes a consistent copy of the whole database to a new file at `path`.
    pub fn copy_to(&self, path: &Path) -> Result<()> {
        match self.inner {
            Inner::Sqlite(_) => self.execute("VACUUM INTO ?1", [&*path.to_string_lossy()]).map(drop),
            Inner::Postgres(_) => not_on_postgres("A copy of the database (backup)"),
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
            let _ = self.conn.execute_batch("ROLLBACK");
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
        assert!(conn.copy_to(Path::new("x")).unwrap_err().to_string().contains("not available on Postgres yet"));
    }
}
