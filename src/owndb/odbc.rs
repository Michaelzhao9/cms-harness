//! A system's own database reached through ODBC: what an `odbc:` address names. The rest of the address is an ODBC
//! connection string, given to the driver manager as it is: `odbc:Driver={ODBC Driver 18 for SQL Server};
//! Server=db,1433;Database=shop;UID=shop;PWD=…` names a vendor's driver (registered in `/etc/odbcinst.ini`, or a
//! path to its library), `odbc:DSN=shop;UID=…;PWD=…` a source named in `/etc/odbc.ini`.
//!
//! - The driver manager (unixODBC) is built into the harness, so it starts and runs everywhere with nothing
//!   installed; a vendor's driver is loaded only when an address names it, and that driver is the server owner's to
//!   install. On Windows the system's own `odbc32.dll` is the manager. The built-in manager looks for a driver
//!   registered by file name alone in `/usr/lib` and `/usr/local/lib` only: Debian's packages register theirs so
//!   (`psqlodbcw.so`), and the address then names the file's whole path (`Driver=/usr/lib/…/odbc/psqlodbcw.so`).
//! - What an address may need to add, by driver: MariaDB's and MySQL's take one statement per call unless it says
//!   `OPTION=67108864` (MariaDB's) or `MULTI_STATEMENTS=1` (MySQL's), and a migration is several. Oracle's client
//!   needs `NLS_LANG=.AL32UTF8` in the server's environment (a connection is refused without it: it would read
//!   Chinese as `????`).
//! - Set here, by kind, when a connection opens: Postgres and Oracle sessions are in UTC (their drivers read a time
//!   with its zone into a stamp in the session's zone and leave the zone out), Oracle's dates and numbers are written
//!   as the other kinds write them.
//! - A run begins with a statement that asks nothing (`SELECT 1`), so a connection the server ended while it was idle
//!   is found there and replaced, as on the other kinds; after any failure the driver is asked whether its connection
//!   is gone (`SQL_ATTR_CONNECTION_DEAD`), whatever words it failed with.
//! - Each connection has a thread that owns it; statements go to it over a channel and the caller waits for the
//!   answer until the run's deadline, from the first statement on a new connection on (`connect_until`'s limit holds
//!   until the caller sets another). A statement still going then is cancelled (`SQLCancel` from the caller's side,
//!   the way ODBC is made to be cancelled), given a grace to say so, and its connection is given up. Oracle's driver
//!   answers the cancel and does nothing: its statement is given up after the grace, and the server's session waits
//!   on until the statement ends.
//! - Calls are ODBC's wide (UTF-16) ones, so text in any of the server's encodings (GBK included) arrives as the
//!   driver converts it. Values come back by the type the driver says: integers and floats as numbers, a bit as a
//!   boolean (psqlODBC's, which it gives as text, too), a date, a time stamp and a time with its zone as text written
//!   here as Postgres writes them, a uuid in small letters, Oracle's integers as numbers and its decimals with every
//!   digit of their scale, everything else (a decimal, a time) as the driver writes it as text. Bytes that are not
//!   text are not read, as on the other kinds.
//! - A run's transaction is SERIALIZABLE (a trial's READ COMMITTED: it keeps nothing and should hold nothing live runs
//!   wait for): of two runs that read a row and then change it, one is undone as a conflict (`40001`) and run again
//!   from the start once, instead of overwriting the other's change.
//! - What the driver manager or a driver says goes to the log and to the builder only after every password of the
//!   address is taken out of it; the address itself is never written anywhere.
//! - Nothing in ODBC says whether a transaction has written, or whether a commit that got no answer was kept:
//!   `written` and `committed` say they cannot.

use super::{Begin, Driver, Ends, Fail, Want};
use odbc_api::handles::{AsStatementRef, Record, SqlResult, SqlText, Statement, StatementImpl};
use odbc_api::parameter::{InputParameter, VarWCharBox};
use odbc_api::sys::{self, ConnectionAttribute, HStmt, Pointer};
use odbc_api::{Bit, ConnectionOptions, Cursor, DataType, Nullable, Preallocated};
use serde_json::{json, Map, Value};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a cancelled statement is given to say so before its connection is given up.
const GRACE: Duration = Duration::from_secs(2);

/// The kinds of server a driver may say it reaches, where they differ in what the harness asks of them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dbms {
    SqlServer,
    Postgres,
    Mysql,
    Mariadb,
    Oracle,
    Other,
}

impl Dbms {
    /// From what the driver says the server is (`SQL_DBMS_NAME`).
    fn of(name: &str) -> Dbms {
        let n = name.to_ascii_lowercase();
        if n.contains("sql server") {
            Dbms::SqlServer
        } else if n.contains("postgres") {
            Dbms::Postgres
        } else if n.contains("mariadb") {
            Dbms::Mariadb
        } else if n.contains("mysql") {
            Dbms::Mysql
        } else if n.contains("oracle") {
            Dbms::Oracle
        } else {
            Dbms::Other
        }
    }

    fn name(self) -> &'static str {
        match self {
            Dbms::SqlServer => "SQL Server",
            Dbms::Postgres => "Postgres",
            Dbms::Mysql => "MySQL",
            Dbms::Mariadb => "MariaDB",
            Dbms::Oracle => "Oracle",
            Dbms::Other => "ODBC",
        }
    }

    /// A statement that asks the server nothing, sent where a run begins so that a connection the server ended while
    /// it was idle is found there and replaced: none where the kind's words for it are not known.
    fn ping(self) -> Option<&'static str> {
        match self {
            Dbms::Oracle => Some("SELECT 1 FROM DUAL"),
            Dbms::Other => None,
            _ => Some("SELECT 1"),
        }
    }

    /// What a new connection is set to first, where the kind needs it. Oracle: dates and stamps read and written as
    /// the other kinds write them (its own default is `01-MAR-26`), a decimal point whatever the server's language,
    /// and a table's storage made when the table is (otherwise its first insert, in a SERIALIZABLE run, is refused
    /// as a conflict: `ORA-08177`).
    fn setup(self) -> Option<&'static str> {
        match self {
            Dbms::Oracle => Some(
                "ALTER SESSION SET NLS_DATE_FORMAT = 'YYYY-MM-DD HH24:MI:SS' NLS_TIMESTAMP_FORMAT = 'YYYY-MM-DD HH24:MI:SS.FF' \
                 NLS_TIMESTAMP_TZ_FORMAT = 'YYYY-MM-DD HH24:MI:SS.FF TZH:TZM' NLS_NUMERIC_CHARACTERS = '.,' \
                 DEFERRED_SEGMENT_CREATION = FALSE TIME_ZONE = '+00:00'",
            ),
            // psqlODBC reads a `timestamptz` into a stamp in the session's zone, the zone left out (and refuses it as
            // bytes): in UTC that is what Postgres's own driver gives, `+00` after it. What the session's zone decides
            // is then decided in UTC (`now()::timestamp`, a time written with no zone).
            Dbms::Postgres => Some("SET TIME ZONE 'UTC'"),
            _ => None,
        }
    }

    /// The statement that names the schema a connection's unqualified names are in, where the kind has one.
    fn schema_query(self) -> Option<&'static str> {
        match self {
            Dbms::SqlServer => Some("SELECT SCHEMA_NAME()"),
            Dbms::Postgres => Some("SELECT current_schema()"),
            Dbms::Oracle => Some("SELECT SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA') FROM DUAL"),
            _ => None,
        }
    }
}

/// A statement handle, for the caller to cancel while the connection's thread waits in it.
struct Running(HStmt);
// SAFETY: ODBC lets `SQLCancel` be called on a statement from another thread than the one executing it; the handle
// is only used that way, and only while `Watched` keeps it registered (it is freed after).
unsafe impl Send for Running {}

/// The statement running on a connection, if any.
type Slot = Arc<Mutex<Option<Running>>>;

/// The connection, on its own thread.
struct Link {
    db: std::mem::ManuallyDrop<odbc_api::handles::Connection<'static>>,
    running: Slot,
    dbms: Dbms,
    /// The isolation level and access mode set last (`SQL_ATTR_TXN_ISOLATION`, `SQL_ATTR_ACCESS_MODE`).
    set: Option<(usize, usize)>,
}

impl Drop for Link {
    /// Whatever is open is undone, then the connection ends. A driver that cannot end it keeps its handle: freeing a
    /// connected handle fails, and the thread is ending anyway.
    fn drop(&mut self) {
        let _ = self.db.rollback();
        if self.db.disconnect().into_result(&*self.db).is_ok() {
            // SAFETY: dropped once, here, as the link ends.
            unsafe { std::mem::ManuallyDrop::drop(&mut self.db) };
        }
    }
}

/// A statement, its handle freed when it goes without the panic `odbc-api` gives when the driver will not: a driver
/// whose connection the server ended may not.
struct Stmt<'c>(Option<Preallocated<StatementImpl<'c>>>);

impl<'c> std::ops::Deref for Stmt<'c> {
    type Target = Preallocated<StatementImpl<'c>>;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("a statement lives until it is dropped")
    }
}

impl std::ops::DerefMut for Stmt<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("a statement lives until it is dropped")
    }
}

impl Drop for Stmt<'_> {
    fn drop(&mut self) {
        if let Some(stmt) = self.0.take() {
            let handle = stmt.into_handle().into_sys();
            // SAFETY: this statement's handle, used by nothing after this.
            let _ = unsafe { sys::SQLFreeHandle(sys::HandleType::Stmt, handle.as_handle()) };
        }
    }
}

/// While it lives, the statement it was made with is the one the caller cancels.
struct Watched<'a>(&'a Slot);

impl Drop for Watched<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// What a statement gave: its rows (the names of its columns, then the values), how many rows it changed when the
/// driver says, and the id of the row it made.
type Ran = (Vec<String>, Vec<Vec<Value>>, Option<usize>, Value);

impl Link {
    fn statement(&self) -> Result<Stmt<'_>, odbc_api::Error> {
        let stmt = self.db.allocate_statement().into_result(&*self.db)?;
        // SAFETY: a statement handle just allocated on this connection, which outlives it.
        Ok(Stmt(Some(unsafe { Preallocated::new(stmt) })))
    }

    /// Registers `stmt` as the one to cancel until the guard is dropped, which must be before `stmt` is.
    fn watch<'a>(&'a self, stmt: &mut Preallocated<StatementImpl<'_>>) -> Watched<'a> {
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = Some(Running(stmt.as_stmt_ref().as_sys()));
        Watched(&self.running)
    }

    fn attribute(&self, attribute: ConnectionAttribute, value: usize) -> Result<(), odbc_api::Error> {
        // SAFETY: both attributes take an integer passed in place of the pointer.
        unsafe { self.db.set_attribute(attribute, value as Pointer, 0) }.into_result(&*self.db)
    }

    /// The next transaction's isolation level and access mode, set only when they change.
    fn prepare(&mut self, isolation: usize, mode: usize) -> Result<(), odbc_api::Error> {
        if self.set != Some((isolation, mode)) {
            self.set = None;
            self.attribute(ConnectionAttribute::TXN_ISOLATION, isolation)?;
            // A driver that cannot keep a transaction read-only is not trusted to: `appdata::read` undoes what a
            // query did all the same.
            let _ = self.attribute(ConnectionAttribute::ACCESS_MODE, mode);
            self.set = Some((isolation, mode));
        }
        Ok(())
    }

    /// One statement with its values: its rows, at most `most` of them.
    fn run(&self, text: &str, params: &[Box<dyn InputParameter>], most: usize, last_id: bool) -> Result<Result<Ran, String>, odbc_api::Error> {
        let mut stmt = self.statement()?;
        let watched = self.watch(&mut stmt);
        let (names, rows) = match stmt.execute(text, params)? {
            Some(mut cursor) => match read(&mut cursor, most, self.dbms)? {
                Ok(got) => got,
                Err(said) => return Ok(Err(said)),
            },
            None => (vec![], vec![]),
        };
        let changed = if names.is_empty() { stmt.row_count()? } else { Some(rows.len()) };
        drop(watched);
        drop(stmt);
        // The id of the row made: what the statement gave back (`RETURNING`, `OUTPUT`), or what the server keeps.
        let id = match rows.first().and_then(|r| r.first()) {
            Some(v) => v.clone(),
            None if last_id => {
                let ask = match self.dbms {
                    Dbms::Mysql | Dbms::Mariadb => "SELECT LAST_INSERT_ID()",
                    // `SCOPE_IDENTITY()` is the statement's batch's: this is another.
                    Dbms::SqlServer => "SELECT CAST(@@IDENTITY AS BIGINT)",
                    _ => return Ok(Ok((names, rows, changed, Value::Null))),
                };
                let mut stmt = self.statement()?;
                let _watched = self.watch(&mut stmt);
                let got = match stmt.execute(ask, ())? {
                    Some(mut cursor) => read(&mut cursor, 1, self.dbms)?.ok().and_then(|(_, r)| r.into_iter().next()?.into_iter().next()),
                    None => None,
                };
                got.filter(|v| v.as_i64().is_some_and(|id| id > 0)).unwrap_or(Value::Null)
            }
            None => Value::Null,
        };
        Ok(Ok((names, rows, changed, id)))
    }

    /// Statements without values, every result gone through so that a failure of any of them is said.
    fn batch(&self, text: &str) -> Result<(), odbc_api::Error> {
        let mut stmt = self.statement()?;
        let _watched = self.watch(&mut stmt);
        let mut st = stmt.as_stmt_ref();
        // SAFETY: no buffers are bound to the statement; its results are only stepped over.
        let mut done = unsafe { st.exec_direct(&SqlText::new(text)) };
        loop {
            match done {
                // `SQL_NO_DATA`: a statement that changed no row, or the end of the results.
                SqlResult::NoData => {}
                other => other.into_result(&st)?,
            }
            done = unsafe { st.more_results() };
            if matches!(done, SqlResult::NoData) {
                return Ok(());
            }
        }
    }

    /// The tables of `catalog` (and `schema`, when the kind has one), each with its columns in order.
    fn tables(&self, catalog: &str, schema: &str) -> Result<Vec<(String, Vec<String>)>, odbc_api::Error> {
        let mut stmt = self.statement()?;
        let watched = self.watch(&mut stmt);
        let (_, listed) = read(&mut stmt.tables_cursor(catalog, schema, "%", "TABLE")?, usize::MAX, self.dbms)?.unwrap_or_default();
        drop(watched);
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let ours: Vec<(String, String)> = listed
            .iter()
            .map(|r| (text(&r[1]), text(&r[2])))
            .filter(|(s, _)| !SYSTEM_SCHEMAS.contains(&s.as_str()) && !s.starts_with("db_"))
            .collect();
        let mut out: Vec<(String, Vec<String>)> = vec![];
        for (s, t) in ours {
            let mut stmt = self.statement()?;
            let _watched = self.watch(&mut stmt);
            let (_, mut columns) = read(&mut stmt.columns_cursor(catalog, &s, &escape(&t), "%")?, usize::MAX, self.dbms)?.unwrap_or_default();
            // By `ORDINAL_POSITION`, the 17th.
            columns.retain(|c| text(&c[2]) == t);
            columns.sort_by_key(|c| c.get(16).and_then(Value::as_i64).unwrap_or_default());
            out.push((t, columns.iter().map(|c| text(&c[3])).collect()));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

/// Schemas of the servers' own tables: never a system's.
const SYSTEM_SCHEMAS: [&str; 6] = ["sys", "INFORMATION_SCHEMA", "information_schema", "pg_catalog", "guest", "SYS"];

/// `name` as a catalog function's pattern that matches only it.
fn escape(name: &str) -> String {
    name.replace('\\', "\\\\").replace('_', "\\_").replace('%', "\\%")
}

/// Rows: the names of their columns, then each row's values in order.
type Rows = (Vec<String>, Vec<Vec<Value>>);

/// How a column's values are read, from the type the driver says it has (and its type's name where the type alone
/// does not tell).
#[derive(Clone, Copy, PartialEq)]
enum How {
    Unsigned,
    Signed,
    Float,
    Bit,
    Date,
    Stamp,
    /// A time with its zone on Oracle and Postgres, whose drivers give it as a stamp in the session's zone (set to UTC)
    /// with the zone left out: written as Postgres's own driver writes one, `+00` after it.
    StampUtc,
    /// A number with no digits after the point, whose type is a decimal: Oracle's integers (`NUMBER(10)`, `INT`).
    Whole,
    /// Oracle's decimal with digits after the point, which it writes with as few as it needs (`12.3`, `.5`):
    /// written with all of them, as the other kinds write one.
    Scaled(usize),
    /// psqlODBC's boolean, which it hands over as `1` or `0` unless its address says otherwise.
    Flag,
    Guid,
    Text,
}

/// `text` with the harness's record of migrations named as `dbms` takes it: Oracle takes no name that begins with
/// `_` unless it is in quotes. Only the harness's own statements name it (`appdata` refuses any other that does).
fn names(text: &str, dbms: Dbms) -> String {
    if dbms == Dbms::Oracle {
        text.replace("_hc_migrations", "\"_hc_migrations\"")
    } else {
        text.to_string()
    }
}

/// Whether a type of this name holds a time with its zone (`timestamptz`, `TIMESTAMP WITH TIME ZONE`), not one
/// without (`timestamp without time zone`).
fn zoned(type_name: &str) -> bool {
    type_name.contains("tz") || (type_name.contains("zone") && !type_name.contains("without"))
}

/// The name of column `i`'s type as the server calls it (`SQL_DESC_TYPE_NAME`), in small letters; empty where the
/// driver does not say.
fn type_name(cursor: &mut impl Cursor, i: u16) -> String {
    let mut buf = [0u16; 64];
    let mut bytes: i16 = 0;
    // SAFETY: the buffer and its length in bytes are this call's own, and the handle is the cursor's.
    let done = unsafe {
        sys::SQLColAttributeW(
            cursor.as_stmt_ref().as_sys(),
            i,
            sys::Desc::TypeName,
            buf.as_mut_ptr() as Pointer,
            i16::try_from(std::mem::size_of_val(&buf)).unwrap_or(i16::MAX),
            &mut bytes,
            std::ptr::null_mut(),
        )
    };
    if done != sys::SqlReturn::SUCCESS && done != sys::SqlReturn::SUCCESS_WITH_INFO {
        return String::new();
    }
    let len = (usize::try_from(bytes).unwrap_or(0) / 2).min(buf.len());
    String::from_utf16_lossy(&buf[..len]).to_lowercase()
}

/// The rows of `cursor`, at most `most`; `Err` inside for a column read nowhere here.
fn read(cursor: &mut impl Cursor, most: usize, dbms: Dbms) -> Result<Result<Rows, String>, odbc_api::Error> {
    let n = u16::try_from(cursor.num_result_cols()?).unwrap_or(0);
    let mut columns = vec![];
    for i in 1..=n {
        let (name, ty) = (cursor.col_name(i)?, cursor.col_data_type(i)?);
        if matches!(ty, DataType::Binary { .. } | DataType::Varbinary { .. } | DataType::LongVarbinary { .. }) {
            return Ok(Err(format!("第 {i} 列“{name}”是二进制数据，这里读不出来：在 sql 里把它转成文字（比如十六进制）")));
        }
        let how = match ty {
            DataType::TinyInt | DataType::SmallInt | DataType::Integer | DataType::BigInt => {
                if cursor.column_is_unsigned(i)? { How::Unsigned } else { How::Signed }
            }
            DataType::Real | DataType::Float { .. } | DataType::Double => How::Float,
            DataType::Bit => How::Bit,
            DataType::Date => How::Date,
            // A time with its zone: in UTC where the driver drops the zone, else as the server writes it, zone and all.
            DataType::Timestamp { .. } if matches!(dbms, Dbms::Oracle | Dbms::Postgres) && zoned(&type_name(cursor, i)) => How::StampUtc,
            DataType::Timestamp { .. } if zoned(&type_name(cursor, i)) => How::Text,
            DataType::Timestamp { .. } => How::Stamp,
            DataType::Decimal { scale: 0, .. } | DataType::Numeric { scale: 0, .. } if dbms == Dbms::Oracle => How::Whole,
            DataType::Decimal { scale, .. } | DataType::Numeric { scale, .. } if dbms == Dbms::Oracle && scale > 0 => {
                How::Scaled(usize::try_from(scale).unwrap_or(0))
            }
            DataType::Other { data_type: sys::SqlDataType::EXT_GUID, .. } => How::Guid,
            DataType::Char { .. } | DataType::Varchar { .. } | DataType::WChar { .. } | DataType::WVarchar { .. }
                if dbms == Dbms::Postgres && type_name(cursor, i) == "bool" =>
            {
                How::Flag
            }
            _ => How::Text,
        };
        columns.push((name, how));
    }
    let mut rows = vec![];
    let mut text = vec![];
    while rows.len() < most {
        let Some(mut row) = cursor.next_row()? else { break };
        let mut values = Vec::with_capacity(columns.len());
        for (i, (_, how)) in (1..).zip(&columns) {
            let mut text_of = |row: &mut odbc_api::CursorRow| -> Result<Option<String>, odbc_api::Error> {
                Ok(row.get_wide_text(i, &mut text)?.then(|| String::from_utf16_lossy(&text)))
            };
            let v = match how {
                How::Unsigned => {
                    let mut x = Nullable::<u64>::null();
                    row.get_data(i, &mut x)?;
                    x.into_opt().map(|v| json!(v))
                }
                How::Signed => {
                    let mut x = Nullable::<i64>::null();
                    row.get_data(i, &mut x)?;
                    x.into_opt().map(|v| json!(v))
                }
                How::Float => {
                    let mut x = Nullable::<f64>::null();
                    row.get_data(i, &mut x)?;
                    // Oracle says a number of no declared kind (`count(*)`, `1`) is a float: a whole one is an integer.
                    x.into_opt().map(|f| match f {
                        f if dbms == Dbms::Oracle && f.fract() == 0.0 && f.abs() < 9e15 => json!(f as i64),
                        f => float(f),
                    })
                }
                How::Bit => {
                    let mut x = Nullable::<Bit>::null();
                    row.get_data(i, &mut x)?;
                    // Not `as_bool`, which panics on a byte other than 0 and 1, as Oracle's driver gives.
                    x.into_opt().map(|b| json!(b.0 != 0))
                }
                How::Date => {
                    let mut x = Nullable::<sys::Date>::null();
                    row.get_data(i, &mut x)?;
                    x.into_opt().map(|d| json!(format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)))
                }
                // Postgres's way on every kind: MySQL's own driver writes a column's every digit (`30.500`), but
                // MariaDB's ODBC driver says a `DATETIME(3)` has none, so how many there are is not known here.
                How::Stamp => {
                    let mut x = Nullable::<sys::Timestamp>::null();
                    row.get_data(i, &mut x)?;
                    x.into_opt().map(|t| json!(stamp(&t)))
                }
                How::StampUtc => {
                    let mut x = Nullable::<sys::Timestamp>::null();
                    row.get_data(i, &mut x)?;
                    x.into_opt().map(|t| json!(format!("{}+00", stamp(&t))))
                }
                How::Whole => text_of(&mut row)?.map(|t| t.parse::<i64>().map_or_else(|_| json!(t), |n| json!(n))),
                How::Scaled(scale) => text_of(&mut row)?.map(|t| json!(scaled(&t, *scale))),
                How::Flag => text_of(&mut row)?.map(|t| json!(matches!(t.as_str(), "1" | "t" | "true"))),
                // In small letters, as Postgres and the uuid standard write it; drivers hand it over in capitals.
                How::Guid => text_of(&mut row)?.map(|t| json!(t.to_lowercase())),
                How::Text => text_of(&mut row)?.map(|t| json!(t)),
            };
            values.push(v.unwrap_or(Value::Null));
        }
        rows.push(values);
    }
    Ok(Ok((columns.into_iter().map(|(name, _)| name).collect(), rows)))
}

/// Whether `NLS_LANG` (`language_territory.charset`) names UTF-8 as the client's character set.
fn utf8_client(nls_lang: Option<&str>) -> bool {
    nls_lang.and_then(|v| v.rsplit_once('.')).is_some_and(|(_, set)| matches!(set.to_ascii_uppercase().as_str(), "AL32UTF8" | "UTF8"))
}

/// A decimal as Oracle writes it, with `scale` digits after the point and one before it.
fn scaled(text: &str, scale: usize) -> String {
    let (sign, digits) = text.strip_prefix('-').map_or(("", text), |d| ("-", d));
    if !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return text.to_string();
    }
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let whole = if whole.is_empty() { "0" } else { whole };
    format!("{sign}{whole}.{part:0<scale$}")
}

fn float(f: f64) -> Value {
    serde_json::Number::from_f64(f).map_or_else(|| json!(f.to_string()), Value::Number)
}

/// A time stamp as `YYYY-MM-DD HH:MM:SS`, and its fraction when there is one, as Postgres writes it.
fn stamp(t: &sys::Timestamp) -> String {
    let mut out = format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second);
    if t.fraction != 0 {
        let fraction = format!("{:09}", t.fraction);
        out.push('.');
        out.push_str(fraction.trim_end_matches('0'));
    }
    out
}

/// A script's value as an ODBC parameter: text as wide text (the driver converts it to the server's encoding), a
/// boolean as 1 or 0 (as `true`/`false` text on Postgres, which takes no number for a boolean), a list or an object
/// as its JSON text, null as a null of text, which every type takes.
fn param(v: &Value, dbms: Dbms) -> Box<dyn InputParameter> {
    let wide = |s: &str| Box::new(VarWCharBox::from_vec(s.encode_utf16().collect())) as Box<dyn InputParameter>;
    match v {
        Value::Null => Box::new(VarWCharBox::null()),
        Value::Bool(b) if dbms == Dbms::Postgres => wide(if *b { "true" } else { "false" }),
        // Oracle's driver refuses a 64-bit integer (an error with no words): numbers go as their digits, which the
        // server reads by the column's type.
        Value::Bool(b) if dbms == Dbms::Oracle => wide(if *b { "1" } else { "0" }),
        Value::Number(n) if dbms == Dbms::Oracle => wide(&n.to_string()),
        Value::Bool(b) => Box::new(i64::from(*b)),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => Box::new(i),
            // Past an i64: its digits.
            _ if n.is_u64() => wide(&n.to_string()),
            (_, Some(f)) => Box::new(f),
            _ => wide(&n.to_string()),
        },
        Value::String(s) => wide(s),
        other => wide(&other.to_string()),
    }
}

/// The first word of `text`, in lower case, after any comments.
fn first_word(text: &str) -> String {
    let mut rest = text.trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map_or("", |(_, r)| r).trim_start();
        } else if rest.starts_with("--") {
            rest = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
        } else {
            break;
        }
    }
    rest.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_lowercase()
}

/// Whether a statement may change data: anything but a query.
fn writes(text: &str) -> bool {
    match first_word(text).as_str() {
        "select" | "values" | "show" | "explain" => false,
        "with" => {
            let lower = text.to_ascii_lowercase();
            ["insert", "update", "delete", "merge"].iter().any(|w| lower.contains(w))
        }
        _ => true,
    }
}

/// The harness's own savepoints (`appdata`), in the words of a kind whose SQL has others for them: SQL Server's
/// `SAVE TRANSACTION`, and none to release on SQL Server and Oracle (a savepoint lasts to the end of the transaction).
fn savepoint(text: &str, dbms: Dbms) -> Option<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let upper: Vec<String> = words.iter().map(|w| w.to_ascii_uppercase()).collect();
    let upper: Vec<&str> = upper.iter().map(String::as_str).collect();
    let name = words.last()?;
    match (dbms, upper.as_slice()) {
        (Dbms::SqlServer, ["SAVEPOINT", _]) => Some(format!("SAVE TRANSACTION {name}")),
        (Dbms::SqlServer, ["ROLLBACK", "TO", "SAVEPOINT", _]) => Some(format!("ROLLBACK TRANSACTION {name}")),
        (Dbms::SqlServer | Dbms::Oracle, ["RELEASE", "SAVEPOINT", _]) => Some(String::new()),
        _ => None,
    }
}

/// The passwords in an ODBC connection string (`PWD=…`, `Password=…`, a value in braces as written), to take out
/// of anything a driver says before it is logged or shown.
fn secrets(conn: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = conn;
    while !rest.is_empty() {
        let Some((key, after)) = rest.split_once('=') else { break };
        // `{…}` holds `;` as it is and `}}` for a `}`.
        let (value, next) = if let Some(braced) = after.strip_prefix('{') {
            let mut end = 0;
            let b = braced.as_bytes();
            while end < b.len() {
                if b[end] == b'}' {
                    if b.get(end + 1) == Some(&b'}') {
                        end += 2;
                        continue;
                    }
                    break;
                }
                end += 1;
            }
            let value = braced[..end.min(braced.len())].replace("}}", "}");
            let next = braced.get(end + 1..).unwrap_or("");
            (value, next.split_once(';').map_or("", |(_, r)| r))
        } else {
            let (v, r) = after.split_once(';').unwrap_or((after, ""));
            (v.to_string(), r)
        };
        let key = key.trim().to_ascii_lowercase();
        if (key == "pwd" || key == "password") && !value.is_empty() {
            out.push(value);
        }
        rest = next;
    }
    out
}

/// `said` with every password in it replaced, and the bracketed names of the driver manager and driver in front of
/// it taken off (`[unixODBC][Microsoft][ODBC Driver 18 for SQL Server][SQL Server]…`).
fn clean(said: &str, secrets: &[String]) -> String {
    let mut out = said.trim();
    while let Some(after) = out.strip_prefix('[').and_then(|r| r.split_once(']')).map(|(_, r)| r) {
        out = after.trim_start();
    }
    let mut out = out.trim_end().to_string();
    for s in secrets {
        out = out.replace(s.as_str(), "***");
    }
    out
}

fn record(e: &odbc_api::Error) -> Option<&Record> {
    match e {
        odbc_api::Error::Diagnostics { record, .. } | odbc_api::Error::UnableToRepresentNull(record) => Some(record),
        _ => None,
    }
}

/// What the driver said, as text.
fn message(record: &Record) -> String {
    #[allow(clippy::unnecessary_cast)]
    let units: Vec<u16> = record.message.iter().map(|c| *c as u16).collect();
    String::from_utf16_lossy(&units)
}

type Job = Box<dyn FnOnce(&mut Link) + Send>;

pub struct Odbc {
    /// The connection's thread takes these in order; `None` once it is closed.
    jobs: Option<mpsc::Sender<Job>>,
    /// Closed when the thread has ended its connection.
    ended: mpsc::Receiver<()>,
    running: Slot,
    deadline: Option<Instant>,
    dbms: Dbms,
    quote: char,
    catalog: String,
    schema: String,
    /// Taken out of whatever a driver says.
    secrets: Vec<String>,
    /// A transaction is open, as far as what was sent says.
    open: bool,
    /// A statement of the open transaction failed on a kind that undoes the whole transaction then (Postgres): a
    /// commit would keep nothing, and is refused instead of said to have kept it.
    aborted: bool,
    /// The connection is of no more use: the server went, or a statement would not stop.
    broken: bool,
    /// The last call's answer came after its deadline, in the grace: its failure was the cancel.
    late: bool,
}

fn gone(kind: &str) -> Fail {
    Fail::run(format!("和 {kind} 服务器的连接断了，这次运行的改动全部撤回了：请再试一次。"))
}

impl Odbc {
    /// The database the connection string `conn` names, connected. A failure says what went wrong in words that
    /// hold nothing of the address, which has a password in it. Given up at `until` when it does not answer.
    pub fn open(conn: &str, name: &str, until: Instant) -> Result<Odbc, String> {
        let secrets = secrets(conn);
        let failed = |why: &str| format!("系统“{name}”的数据库（ODBC）连不上：{why}（数据库地址在服务器环境变量 {} 里）。", crate::appdata::env_key(name));
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (said, heard) = mpsc::channel();
        let (ending, ended) = mpsc::channel::<()>();
        let running: Slot = Arc::default();
        let slot = running.clone();
        let conn = conn.to_string();
        let seconds = until.saturating_duration_since(Instant::now()).as_secs().max(1);
        std::thread::Builder::new()
            .name("odbc".into())
            .spawn(move || {
                // Dropped after the link, once its connection has ended.
                let _ending = ending;
                let opened = (|| -> Result<(Link, String, char, String, String), odbc_api::Error> {
                    let env = odbc_api::environment()?;
                    let options = ConnectionOptions { login_timeout_sec: Some(u32::try_from(seconds).unwrap_or(u32::MAX)), ..ConnectionOptions::default() };
                    let db = env.connect_with_connection_string(&conn, options)?.into_handle();
                    drop(conn);
                    db.set_autocommit(false).into_result(&db)?;
                    let mut buf = Vec::with_capacity(128);
                    db.fetch_database_management_system_name(&mut buf).into_result(&db)?;
                    #[allow(clippy::unnecessary_cast)]
                    let dbms_name = String::from_utf16_lossy(&buf.iter().map(|c| *c as u16).collect::<Vec<_>>());
                    let quote = db.identifier_quote_char().into_result(&db)?.filter(|c| *c != ' ').unwrap_or('"');
                    let mut buf = Vec::with_capacity(256);
                    let catalog = match db.fetch_current_catalog(&mut buf).into_result(&db) {
                        #[allow(clippy::unnecessary_cast)]
                        Ok(()) => String::from_utf16_lossy(&buf.iter().map(|c| *c as u16).collect::<Vec<_>>()),
                        Err(_) => String::new(),
                    };
                    let mut link = Link { db: std::mem::ManuallyDrop::new(db), running: slot, dbms: Dbms::of(&dbms_name), set: None };
                    if let Some(setup) = link.dbms.setup() {
                        // Kept: a setting Postgres sets inside a transaction goes if that is undone.
                        link.batch(setup)?;
                        link.db.commit().into_result(&*link.db)?;
                    }
                    let schema = match link.dbms.schema_query() {
                        Some(ask) => {
                            let got = link.run(ask, &[], 1, false)?.ok().and_then(|(_, rows, _, _)| rows.into_iter().next()?.into_iter().next());
                            let _ = link.db.rollback();
                            got.and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
                        }
                        None => String::new(),
                    };
                    link.set = None;
                    Ok((link, dbms_name, quote, catalog, schema))
                })();
                let mut link = match opened {
                    Ok((link, dbms_name, quote, catalog, schema)) => {
                        let _ = said.send(Ok((dbms_name, quote, catalog, schema)));
                        link
                    }
                    Err(e) => return drop(said.send(Err(e))),
                };
                for job in inbox {
                    job(&mut link);
                }
            })
            .map_err(|e| failed(&e.to_string()))?;
        let (dbms_name, quote, catalog, schema) = match heard.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Ok(got)) => got,
            Ok(Err(e)) => {
                let said = record(&e).map(message).unwrap_or_else(|| e.to_string());
                let said = clean(&said, &secrets);
                eprintln!("system {name}: connecting to its database through ODBC: {said}");
                // In words of its own, as the other kinds: what the driver said names the server, the user and the
                // driver's file, parts of the address, and goes to the log only.
                let why = match record(&e).map(|r| r.state.as_str().to_string()).as_deref() {
                    // unixODBC takes a name it has no entry for as a file name, so a missing driver says "Can't open lib".
                    Some("IM002") => "地址里的驱动或数据源名在这台服务器上找不到（ODBC 驱动要装在服务器上）".to_string(),
                    _ if said.contains("Can't open lib") => "找不到 ODBC 驱动文件：驱动要装在服务器上，并在 /etc/odbcinst.ini 里登记它的完整路径，\
                                                             或在地址里直接写 Driver=/驱动文件的/完整路径.so"
                        .to_string(),
                    // psqlODBC says a refused password as `08001`.
                    Some("28000") => "服务器不认这个用户名或密码".to_string(),
                    Some("08001") if said.contains("password authentication failed") => "服务器不认这个用户名或密码".to_string(),
                    Some("HYT00") => format!("等了 {seconds} 秒服务器也没有回应"),
                    Some(s) if s.starts_with("08") => "到不了服务器（地址或端口不对，或者服务器没开）".to_string(),
                    _ => "服务器拒绝了连接".to_string(),
                };
                return Err(failed(&why));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(failed("服务器没有回应")),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(failed("连接的线程意外结束了")),
        };
        // Oracle's client reads text in the character set `NLS_LANG` names, ASCII when it names none: Chinese in a
        // `VARCHAR2` would read as `????` (and be written back so). Its own setting, read when the driver loads.
        if Dbms::of(&dbms_name) == Dbms::Oracle && !utf8_client(std::env::var("NLS_LANG").ok().as_deref()) {
            return Err(failed("Oracle 的驱动按服务器环境变量 NLS_LANG 里的字符集读文字，不是 UTF-8 时中文会读成问号：服务器的环境里要加上 NLS_LANG=.AL32UTF8"));
        }
        // The limit it was opened with holds for the first statements too, until the caller sets its own.
        Ok(Odbc {
            jobs: Some(jobs),
            ended,
            running,
            deadline: Some(until),
            dbms: Dbms::of(&dbms_name),
            quote,
            catalog,
            schema,
            secrets,
            open: false,
            aborted: false,
            broken: false,
            late: false,
        })
    }

    /// `f` on the connection's thread, waited for until the deadline; a statement still going then is cancelled.
    fn call<R: Send + 'static>(&mut self, f: impl FnOnce(&mut Link) -> R + Send + 'static) -> Result<R, Fail> {
        let (answer, heard) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |link| drop(answer.send(f(link))));
        match self.jobs.as_ref().filter(|_| !self.broken).map(|jobs| jobs.send(job)) {
            Some(Ok(())) => {}
            _ => return Err(self.lost()),
        }
        self.late = false;
        let Some(deadline) = self.deadline else { return heard.recv().map_err(|_| self.lost()) };
        match heard.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(r) => return Ok(r),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(self.lost()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        // On a thread of its own: a driver may block on the network to send it. The statement's answer is then its
        // failure, said by each kind in its own words (`HY008`, Postgres's `57014`), which `fail` says as the run's
        // time used up; an answer that is not a failure (a commit that ended in the grace) is what it says.
        let running = self.running.clone();
        std::thread::spawn(move || {
            let held = running.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(Running(stmt)) = held.as_ref() {
                // SAFETY: the handle stays allocated while it is registered, and the lock is held.
                let _ = unsafe { sys::SQLCancel(*stmt) };
            }
        });
        let answer = heard.recv_timeout(GRACE);
        // A cancel the driver takes after the statement ended may stop what the connection runs next: it runs
        // nothing more.
        self.broken = true;
        self.late = true;
        answer.map_err(|_| Fail::run("这次运行的时间用完了，正在做的那条 sql 停不下来，连接放弃了；这次运行的改动全部撤回了。"))
    }

    /// Whether the driver knows the connection is gone (`SQL_ATTR_CONNECTION_DEAD`), asked while time is left.
    fn dead(&mut self) -> bool {
        if self.deadline.is_some_and(|d| d <= Instant::now()) {
            return false;
        }
        self.call(|link| link.db.is_dead().into_result(&*link.db).unwrap_or(false)).unwrap_or(true)
    }

    fn lost(&mut self) -> Fail {
        self.broken = true;
        gone(self.dbms.name())
    }

    fn fail(&mut self, e: &odbc_api::Error) -> Fail {
        if self.late {
            return Fail::run("这次运行的时间用完了，正在做的那条 sql 被停下了。");
        }
        let Some(rec) = record(e) else {
            // Not the server's answer: what state the connection is in is not known, and it is not used again.
            self.broken = true;
            return Fail::run(format!("sql 没有运行成功：{}", clean(&e.to_string(), &self.secrets)));
        };
        // Whatever its words (psqlODBC says a connection the server ended in the server's), one the driver knows is
        // gone is not used again.
        if self.dead() {
            return self.lost();
        }
        let said = clean(&message(rec), &self.secrets);
        let kind = self.dbms.name();
        let fail = match (rec.state.as_str(), self.dbms, rec.native_error) {
            ("40001" | "40P01", _, _) | (_, Dbms::Oracle, 8177 | 60) => Fail { said: format!("这次运行和别的运行冲突（死锁，或者读过的数据被别的运行先改了），{kind} 撤回了这一次：请再试一次。"), ends: Ends::Stale },
            ("25006", _, _) => Fail::statement("这里只能查询，不能改数据。"),
            (s, _, _) if s.starts_with("08") => return self.lost(),
            (_, Dbms::Mysql | Dbms::Mariadb, 1205) | (_, Dbms::SqlServer, 1222) | ("HYT00", _, _) => {
                Fail::run(format!("这次运行等别的运行占着的数据等得太久，{kind} 不再等了，这次运行的改动全部撤回了：请再试一次。"))
            }
            (_, Dbms::Postgres, _) => Fail::run(format!("sql 没有运行成功：{said}。在 Postgres 上一条 sql 出错，这次运行的改动就全部撤回。")),
            // Their ODBC drivers take one statement at a time unless the address says otherwise.
            (_, Dbms::Mysql | Dbms::Mariadb, 1064) => {
                Fail::statement(format!("sql 没有运行成功：{said}。一次给几条 sql（比如一个迁移文件）的，数据库地址里要加上 MULTI_STATEMENTS=1"))
            }
            _ => Fail::statement(format!("sql 没有运行成功：{said}")),
        };
        if self.dbms == Dbms::Postgres && self.open {
            self.aborted = true;
        }
        fail
    }

    fn simple(&mut self, text: &str) -> Result<(), Fail> {
        let text = savepoint(text, self.dbms).unwrap_or_else(|| names(text, self.dbms));
        if text.is_empty() {
            return Ok(());
        }
        let done = self.call(move |link| link.batch(&text))?;
        let done = done.map_err(|e| self.fail(&e));
        self.alone(done)
    }

    /// What ran outside a transaction the harness began is kept (or undone) at once, as on the other kinds: with
    /// autocommit off, as a run needs it, ODBC would otherwise hold it open until the next run's.
    fn alone<T>(&mut self, done: Result<T, Fail>) -> Result<T, Fail> {
        if self.open {
            return done;
        }
        match done {
            Ok(v) => self.end(true).map(|()| v),
            Err(e) => {
                if self.end(false).is_err() {
                    self.broken = true;
                }
                Err(e)
            }
        }
    }

    fn end(&mut self, commit: bool) -> Result<(), Fail> {
        let done = self.call(move |link| if commit { link.db.commit().into_result(&*link.db) } else { link.db.rollback().into_result(&*link.db) })?;
        done.map_err(|e| self.fail(&e))
    }
}

impl Drop for Odbc {
    /// The thread ends with the channel, after whatever it is doing; what was left open is undone as it ends. A
    /// connection still of use is waited for that long, as it is quick: a driver whose process ends while it is still
    /// closing a connection may crash (Oracle's does).
    fn drop(&mut self) {
        self.jobs = None;
        if !self.broken {
            let _ = self.ended.recv_timeout(GRACE);
        }
    }
}

/// ODBC's isolation levels and access modes (`SQL_TXN_*`, `SQL_MODE_*`).
const READ_COMMITTED: usize = 2;
const SERIALIZABLE: usize = 8;
const READ_WRITE: usize = 0;
const READ_ONLY: usize = 1;

impl Driver for Odbc {
    fn kind(&self) -> &'static str {
        self.dbms.name()
    }

    fn begin(&mut self, how: Begin) -> Result<(), Fail> {
        self.rollback();
        let (isolation, mode) = match how {
            Begin::Read | Begin::Write => (SERIALIZABLE, READ_WRITE),
            Begin::Trial => (READ_COMMITTED, READ_WRITE),
            Begin::ReadOnly => (READ_COMMITTED, READ_ONLY),
        };
        let ping = self.dbms.ping();
        let done = self.call(move |link| {
            link.prepare(isolation, mode)?;
            ping.map_or(Ok(()), |p| link.batch(p))
        })?;
        done.map_err(|e| self.fail(&e))?;
        // ODBC begins the transaction itself at the first statement after a commit or a rollback (the ping).
        self.open = true;
        self.aborted = false;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), Fail> {
        if std::mem::take(&mut self.aborted) {
            self.rollback();
            return Err(Fail::run("这次运行里有一条 sql 出错了，Postgres 已经把这次运行的改动全部撤回了。"));
        }
        let done = self.end(true);
        // A commit that failed leaves the transaction ended all the same.
        self.open = false;
        // One that got no answer may have been kept: nothing is said undone (`appdata` says it is not known).
        done.map_err(|e| match self.broken {
            true => Fail { said: format!("提交以后没有等到 {} 的回答", self.dbms.name()), ..e },
            false => e,
        })
    }

    fn rollback(&mut self) {
        self.aborted = false;
        if std::mem::take(&mut self.open) && self.end(false).is_err() {
            self.broken = true;
        }
    }

    fn in_transaction(&mut self) -> bool {
        self.open || self.broken
    }

    fn run(&mut self, text: &str, params: &[Value], want: Want) -> Result<(Value, bool), Fail> {
        // As the MySQL driver: `/*! */` runs as sql there, so whatever it holds would pass `appdata`'s check unread.
        if matches!(self.dbms, Dbms::Mysql | Dbms::Mariadb) && text.contains("/*!") {
            return Err(Fail::statement("这里不能写 /*! … */：MySQL 会把里面的文字当成 sql 来运行。"));
        }
        let wrote = writes(text);
        let first = first_word(text);
        let dbms = self.dbms;
        let values: Vec<Value> = params.to_vec();
        let text = names(text, dbms);
        let most = crate::appdata::MAX_ROWS + 1;
        let last_id = want == Want::Run && (first == "insert" || first == "replace");
        let got = self.call(move |link| {
            let params: Vec<Box<dyn InputParameter>> = values.iter().map(|v| param(v, dbms)).collect();
            link.run(&text, &params, most, last_id)
        })?;
        let got = match got {
            Ok(Ok(got)) => Ok(got),
            Ok(Err(said)) => Err(Fail::statement(said)),
            Err(e) => Err(self.fail(&e)),
        };
        let (names, rows, changed, id) = self.alone(got)?;
        let out = match want {
            Want::Run => json!({ "changes": changed.unwrap_or(0), "last_id": id }),
            Want::All | Want::One => Value::Array(
                rows.into_iter()
                    .map(|r| Value::Object(names.iter().cloned().zip(r).collect::<Map<String, Value>>()))
                    .collect(),
            ),
        };
        Ok((out, wrote))
    }

    fn written(&mut self) -> Option<bool> {
        if !self.open {
            return Some(false);
        }
        None
    }

    fn batch(&mut self, text: &str) -> Result<(), Fail> {
        self.simple(text)
    }

    fn migrate(&mut self, text: &str) -> Result<(), Fail> {
        let word = first_word(text);
        if ["begin", "start", "commit", "rollback", "end", "use", "set", "save"].contains(&word.as_str()) {
            return Err(Fail::statement(format!("迁移不能自己开始、结束事务或者改连接的设置（{}）", word.to_ascii_uppercase())));
        }
        self.simple(text).map_err(|e| Fail { said: e.said.trim_end_matches("。在 Postgres 上一条 sql 出错，这次运行的改动就全部撤回。").to_string(), ..e })
    }

    fn stop_at(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }

    fn tables(&mut self) -> Result<Vec<(String, Vec<String>)>, Fail> {
        let (catalog, schema) = (self.catalog.clone(), self.schema.clone());
        let got = self.call(move |link| link.tables(&catalog, &schema))?;
        let got = got.map_err(|e| self.fail(&e));
        let mut tables = self.alone(got)?;
        tables.retain(|(t, _)| !t.starts_with("_hc_"));
        Ok(tables)
    }

    fn quote(&self, name: &str) -> String {
        let q = self.quote;
        let close = if q == '[' { ']' } else { q };
        format!("{q}{}{close}", name.replace(close, &format!("{close}{close}")))
    }

    fn record_table(&mut self) -> Result<(), Fail> {
        let (catalog, schema) = (self.catalog.clone(), self.schema.clone());
        let listed = self.call(move |link| link.tables(&catalog, &schema))?.map_err(|e| self.fail(&e));
        if self.alone(listed)?.iter().any(|(t, _)| t == "_hc_migrations") {
            return Ok(());
        }
        let made = self.simple("CREATE TABLE _hc_migrations(name VARCHAR(255) PRIMARY KEY, applied_at VARCHAR(32) NOT NULL, sha VARCHAR(64))");
        // Another connection made it meanwhile.
        if made.is_err() {
            let (catalog, schema) = (self.catalog.clone(), self.schema.clone());
            let listed = self.call(move |link| link.tables(&catalog, &schema)).ok().and_then(Result::ok);
            let _ = self.alone(Ok(()));
            if listed.is_some_and(|l| l.iter().any(|(t, _)| t == "_hc_migrations")) {
                return Ok(());
            }
        }
        made
    }

    fn transactional_ddl(&self) -> bool {
        matches!(self.dbms, Dbms::SqlServer | Dbms::Postgres)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_found_however_the_string_writes_them() {
        assert_eq!(secrets("Driver={X};Server=db;UID=u;PWD=marker-1;Database=d"), ["marker-1"]);
        assert_eq!(secrets("DSN=shop;password={a;b}}c};Encrypt=yes"), ["a;b}c"]);
        assert_eq!(secrets("DSN=shop; Pwd = s3 "), [" s3 "]);
        assert!(secrets("DSN=shop;UID=u").is_empty());
        let said = clean("[unixODBC][Driver][SQL Server]Login failed: a;b}c and marker-1", &["a;b}c".into(), "marker-1".into()]);
        assert_eq!(said, "Login failed: *** and ***");
    }

    #[test]
    fn savepoints_are_said_in_each_kind_s_words() {
        assert_eq!(savepoint("SAVEPOINT hc_run", Dbms::SqlServer).as_deref(), Some("SAVE TRANSACTION hc_run"));
        assert_eq!(savepoint("ROLLBACK TO SAVEPOINT hc_run", Dbms::SqlServer).as_deref(), Some("ROLLBACK TRANSACTION hc_run"));
        assert_eq!(savepoint("RELEASE SAVEPOINT hc_run", Dbms::SqlServer).as_deref(), Some(""));
        assert_eq!(savepoint("RELEASE SAVEPOINT hc_run", Dbms::Oracle).as_deref(), Some(""));
        assert_eq!(savepoint("SAVEPOINT hc_run", Dbms::Postgres), None);
        assert_eq!(savepoint("CREATE TABLE t(x INT)", Dbms::SqlServer), None);
        assert_eq!(names("SELECT name FROM _hc_migrations", Dbms::Oracle), "SELECT name FROM \"_hc_migrations\"");
        assert_eq!(names("SELECT name FROM _hc_migrations", Dbms::Postgres), "SELECT name FROM _hc_migrations");
        assert_eq!([scaled("12.3", 2), scaled("-.5", 2), scaled("7", 2), scaled("1.25", 2)], ["12.30", "-0.50", "7.00", "1.25"]);
        assert!(utf8_client(Some(".AL32UTF8")) && utf8_client(Some("SIMPLIFIED CHINESE_CHINA.al32utf8")));
        assert!(!utf8_client(None) && !utf8_client(Some("AMERICAN_AMERICA.ZHS16GBK")) && !utf8_client(Some("AMERICAN")));
        assert!(zoned("timestamptz") && zoned("timestamp with local time zone") && !zoned("timestamp without time zone"));
    }

    #[test]
    fn queries_are_told_from_writes_and_stamps_written_as_postgres_does() {
        assert!(!writes(" /* c */ -- d\n SELECT 1"));
        assert!(!writes("WITH a AS (SELECT 1) SELECT * FROM a"));
        assert!(writes("WITH a AS (SELECT 1) DELETE FROM t"));
        assert!(writes("EXEC place 1"));
        let t = |fraction| sys::Timestamp { year: 2026, month: 3, day: 1, hour: 10, minute: 20, second: 30, fraction };
        assert_eq!(stamp(&t(0)), "2026-03-01 10:20:30");
        assert_eq!(stamp(&t(500_000_000)), "2026-03-01 10:20:30.5");
        assert_eq!(stamp(&t(1_000)), "2026-03-01 10:20:30.000001");
        assert_eq!(Dbms::of("Microsoft SQL Server"), Dbms::SqlServer);
        assert_eq!(Dbms::of("MariaDB"), Dbms::Mariadb);
        assert_eq!(Dbms::of("PostgreSQL"), Dbms::Postgres);
        assert_eq!(Dbms::of("DM8"), Dbms::Other);
    }
}
