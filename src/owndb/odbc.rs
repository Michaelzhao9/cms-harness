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
//! - One statement a call: an address that turns several on (`MULTI_STATEMENTS=1`, MariaDB's `OPTION` bit 67108864)
//!   is refused at connect, and a migration's statements go one at a time (`statements`). A function's statement
//!   holds no word that opens or ends a transaction (`controls`), on every kind. Oracle's client needs `NLS_LANG=.AL32UTF8` in the server's environment (a connection is refused without it: it would read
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
//! - Whether a transaction has written is asked of Postgres, and read from the session's counts of rows written on
//!   MySQL and MariaDB; elsewhere any statement counts as one that wrote (`written`). A transaction about to be committed writes a row of its own in
//!   `_hc_commits`, as on MySQL (`ticket`): after a commit that got no answer, a new connection writes the row again
//!   and is refused if it was kept (`committed`). One still held open on the server (the commit never reached it)
//!   is ended there first, as the native drivers do, except on Oracle (that takes `ALTER SYSTEM`): there it is
//!   not known until the server ends it. The harness's tables are made as the native drivers make them where there
//!   is one (Postgres, MySQL): the same database reached by either address holds the same tables.
//! - The kind is what the server says it is, its version text included (`named`): the trial note and the admin name
//!   it (`seen`, `appdata::kind`). A connection's thread counts toward the system's most (`super::Live`).

use super::{Begin, Driver, Ends, Fail, Want};
use odbc_api::handles::{AsStatementRef, Record, SqlResult, SqlText, Statement, StatementImpl};
use odbc_api::parameter::{InputParameter, VarCell, VarCharBox, VarWCharBox, WideText};
use odbc_api::sys::{self, ConnectionAttribute, HStmt, Pointer};
use odbc_api::buffers::Indicator;
use odbc_api::{Bit, ConnectionOptions, Cursor, DataType, Nullable, Preallocated};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

    /// What tells servers of one protocol apart (`named`): their version text.
    fn version_query(self) -> Option<&'static str> {
        match self {
            Dbms::Postgres => Some("SELECT version()"),
            Dbms::Mysql | Dbms::Mariadb => Some("SELECT CONCAT(VERSION(), ' ', @@version_comment)"),
            _ => None,
        }
    }

    /// This connection's number on the server, for another to end it by (`end`).
    /// The names of the columns the server works out in table `?` of schema `?` (no schema: the current one).
    fn generated(self) -> Option<&'static str> {
        Some(match self {
            // `attgenerated` is Postgres 12's: read so that an older server, or one made from it, has none.
            Dbms::Postgres => {
                "SELECT a.attname FROM pg_attribute a WHERE a.attrelid = to_regclass(format('%I.%I', coalesce(nullif(CAST(? AS TEXT), ''), current_schema()), CAST(? AS TEXT)))
                    AND a.attnum > 0 AND NOT a.attisdropped AND coalesce(to_jsonb(a) ->> 'attgenerated', '') <> ''"
            }
            // Not `EXTRA`: MySQL says `DEFAULT_GENERATED` there of a column with a default that is an expression.
            Dbms::Mysql | Dbms::Mariadb => {
                "SELECT column_name FROM information_schema.columns
                  WHERE table_schema = coalesce(nullif(?, ''), DATABASE()) AND table_name = ? AND coalesce(generation_expression, '') <> ''"
            }
            Dbms::SqlServer => {
                "SELECT c.name FROM sys.columns c JOIN sys.tables t ON t.object_id = c.object_id
                  WHERE SCHEMA_NAME(t.schema_id) = coalesce(nullif(?, ''), SCHEMA_NAME()) AND t.name = ? AND c.is_computed = 1"
            }
            Dbms::Oracle => {
                "SELECT column_name FROM all_tab_cols
                  WHERE owner = coalesce(?, SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA')) AND table_name = ? AND virtual_column = 'YES'"
            }
            Dbms::Other => return None,
        })
    }

    fn session_query(self) -> Option<&'static str> {
        match self {
            Dbms::Postgres => Some("SELECT pg_backend_pid()"),
            Dbms::Mysql | Dbms::Mariadb => Some("SELECT CONNECTION_ID()"),
            Dbms::SqlServer => Some("SELECT @@SPID"),
            _ => None,
        }
    }

    /// Ends connection `n` on the server, its open transaction undone. Oracle's takes `ALTER SYSTEM`, which a
    /// system's own user is rarely given: none.
    fn end(self, n: i64) -> Option<String> {
        match self {
            Dbms::Postgres => Some(format!("SELECT pg_terminate_backend({n})")),
            Dbms::Mysql | Dbms::Mariadb | Dbms::SqlServer => Some(format!("KILL {n}")),
            _ => None,
        }
    }

    /// Waiting for a row another transaction holds is given up after a second, and then as before: kinds whose
    /// setting outlives the transaction set it back.
    fn short_wait(self) -> (Option<&'static str>, Option<&'static str>) {
        match self {
            Dbms::Postgres => (Some("SET LOCAL lock_timeout = '1s'"), None),
            Dbms::Mysql | Dbms::Mariadb => (Some("SET SESSION innodb_lock_wait_timeout = 1"), Some("SET SESSION innodb_lock_wait_timeout = DEFAULT")),
            Dbms::SqlServer => (Some("SET LOCK_TIMEOUT 1000"), Some("SET LOCK_TIMEOUT -1")),
            _ => (None, None),
        }
    }

    /// Column `q` as text, to search in (`Driver::columns`).
    fn as_text(self, q: &str) -> String {
        match self {
            Dbms::Postgres => format!("CAST({q} AS TEXT)"),
            Dbms::Mysql | Dbms::Mariadb => format!("CAST({q} AS CHAR)"),
            Dbms::SqlServer => format!("CAST({q} AS NVARCHAR(MAX))"),
            Dbms::Oracle => format!("TO_CHAR({q})"),
            Dbms::Other => format!("CAST({q} AS VARCHAR(4000))"),
        }
    }

    /// How many bytes column `q`, of the type named `type_name`, holds.
    fn length(self, q: &str, type_name: &str) -> String {
        match self {
            Dbms::SqlServer => format!("DATALENGTH({q})"),
            Dbms::Oracle if type_name.contains("lob") => format!("DBMS_LOB.GETLENGTH({q})"),
            Dbms::Oracle => format!("UTL_RAW.LENGTH({q})"),
            _ => format!("OCTET_LENGTH({q})"),
        }
    }

    /// The harness's own tables, each made by its statements where it is not there yet (`record_table`): the
    /// record of migrations; a row for each commit, to ask after it by (`ticket`, `appdata::settle`), its time
    /// written by the harness as UTC text, compared as text; the changes made to rows by hand (`appforms`). On a
    /// kind not known here only the first: its words for a number the database makes itself are not known.
    fn harness_tables(self) -> Vec<(&'static str, Vec<&'static str>)> {
        // Where a native driver makes the same table (Postgres, MySQL), it is made as that does: the database
        // reached by either address holds one table. A commit's time is the server's own, in UTC (`commit_times`).
        let migrations = match self {
            Dbms::Postgres => "CREATE TABLE _hc_migrations(name TEXT PRIMARY KEY, applied_at TEXT NOT NULL, sha TEXT)",
            _ => "CREATE TABLE _hc_migrations(name VARCHAR(255) PRIMARY KEY, applied_at VARCHAR(32) NOT NULL, sha VARCHAR(64))",
        };
        let migrations = ("_hc_migrations", vec![migrations]);
        let commits = match self {
            Dbms::Postgres => "CREATE TABLE _hc_commits(id TEXT PRIMARY KEY, run TEXT, at TIMESTAMPTZ NOT NULL DEFAULT now())",
            Dbms::Mysql | Dbms::Mariadb => "CREATE TABLE _hc_commits(id VARCHAR(32) PRIMARY KEY, run TEXT, at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, \
                                            KEY _hc_commits_at(at)) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4",
            Dbms::SqlServer => "CREATE TABLE _hc_commits(id VARCHAR(32) PRIMARY KEY, run NVARCHAR(1000), at DATETIME2 NOT NULL DEFAULT SYSUTCDATETIME())",
            _ => "CREATE TABLE _hc_commits(id VARCHAR2(32) PRIMARY KEY, run NVARCHAR2(1000), at TIMESTAMP DEFAULT SYS_EXTRACT_UTC(SYSTIMESTAMP) NOT NULL)",
        };
        let mut commits = ("_hc_commits", vec![commits]);
        if !matches!(self, Dbms::Mysql | Dbms::Mariadb) {
            commits.1.push("CREATE INDEX _hc_commits_at ON _hc_commits(at)");
        }
        let history = match self {
            Dbms::Postgres => "CREATE TABLE _hc_history(id BIGSERIAL PRIMARY KEY, at TEXT NOT NULL, actor TEXT NOT NULL, app_table TEXT NOT NULL, row_key TEXT NOT NULL, \
                               old_row TEXT, new_row TEXT, undoes BIGINT)",
            Dbms::Mysql | Dbms::Mariadb => "CREATE TABLE _hc_history(id BIGINT AUTO_INCREMENT PRIMARY KEY, at VARCHAR(32) NOT NULL, actor VARCHAR(255) NOT NULL, \
                               app_table VARCHAR(64) NOT NULL, row_key TEXT NOT NULL, old_row LONGTEXT, new_row LONGTEXT, undoes BIGINT, \
                               KEY _hc_history_row(app_table, row_key(191), id), KEY _hc_history_undoes(undoes)) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4",
            Dbms::SqlServer => "CREATE TABLE _hc_history(id BIGINT IDENTITY(1,1) PRIMARY KEY, at NVARCHAR(32) NOT NULL, actor NVARCHAR(255) NOT NULL, \
                               app_table NVARCHAR(128) NOT NULL, row_key NVARCHAR(400) NOT NULL, old_row NVARCHAR(MAX), new_row NVARCHAR(MAX), undoes BIGINT)",
            Dbms::Oracle => "CREATE TABLE _hc_history(id NUMBER(19) GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, at VARCHAR2(32) NOT NULL, \
                               actor NVARCHAR2(255) NOT NULL, app_table VARCHAR2(128) NOT NULL, row_key NVARCHAR2(1000) NOT NULL, old_row NCLOB, new_row NCLOB, \
                               undoes NUMBER(19))",
            Dbms::Other => return vec![migrations],
        };
        let mut history = vec![history];
        if !matches!(self, Dbms::Mysql | Dbms::Mariadb) {
            history.extend(["CREATE INDEX _hc_history_row ON _hc_history(app_table, row_key, id)", "CREATE INDEX _hc_history_undoes ON _hc_history(undoes)"]);
        }
        vec![migrations, commits, ("_hc_history", history)]
    }

    /// Of `_hc_commits`: the time a minute ago, an hour ago, and its column `at` as text, all in UTC.
    fn commit_times(self) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Dbms::Postgres => Some(("now() - interval '1 minute'", "now() - interval '1 hour'", "to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS')")),
            Dbms::Mysql | Dbms::Mariadb => Some((
                "CURRENT_TIMESTAMP - INTERVAL 1 MINUTE",
                "CURRENT_TIMESTAMP - INTERVAL 1 HOUR",
                "DATE_FORMAT(CONVERT_TZ(at, @@session.time_zone, '+00:00'), '%Y-%m-%d %H:%i:%s')",
            )),
            Dbms::SqlServer => Some(("DATEADD(minute, -1, SYSUTCDATETIME())", "DATEADD(hour, -1, SYSUTCDATETIME())", "CONVERT(VARCHAR(19), at, 120)")),
            Dbms::Oracle => Some((
                "SYS_EXTRACT_UTC(SYSTIMESTAMP) - INTERVAL '1' MINUTE",
                "SYS_EXTRACT_UTC(SYSTIMESTAMP) - INTERVAL '1' HOUR",
                "TO_CHAR(at, 'YYYY-MM-DD HH24:MI:SS')",
            )),
            Dbms::Other => None,
        }
    }

    /// A statement that asks the server nothing, sent where a run begins so that a connection the server ended while
    /// it was idle is found there and replaced: none where the kind's words for it are not known.
    fn ping(self) -> Option<&'static str> {
        match self {
            Dbms::Oracle => Some("SELECT 1 FROM DUAL"),
            // A query of no table opens no transaction there, and the run's first savepoint needs one.
            Dbms::SqlServer => Some("SELECT TOP 0 1 FROM sys.objects"),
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
/// driver says, the id of the row it made, and whether the server sent more than one result.
type Ran = (Vec<String>, Vec<Vec<Value>>, Option<usize>, Value, bool);

/// The results after the first, gone through: a failure in any of them is the statement's (SQL Server sends a
/// trigger's count first, a failure after it), and the last count is the statement's. Whether there was another.
fn rest(st: &mut impl Statement, mut changed: Option<usize>) -> Result<(Option<usize>, bool), odbc_api::Error> {
    let mut more = false;
    loop {
        // SAFETY: no buffers are bound to the statement; its results are only stepped over.
        match unsafe { st.more_results() } {
            SqlResult::NoData => return Ok((changed, more)),
            done => done.into_result(st)?,
        }
        more = true;
        if st.num_result_cols().into_result(st)? == 0 {
            changed = usize::try_from(st.row_count().into_result(st)?).ok().or(changed);
        }
    }
}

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
        let first = match stmt.execute(text, params)? {
            Some(mut cursor) => {
                let got = rows_of(&mut cursor, most, self.dbms);
                // Not closed (that would drop the results after it): the rows not read go with the next result.
                let mut st = cursor.into_stmt();
                match got {
                    Ok(Ok((names, rows))) => {
                        let (changed, more) = rest(&mut st, Some(rows.len()))?;
                        Some((names, rows, changed, more))
                    }
                    other => {
                        let _ = st.close_cursor();
                        return other.map(|r| r.map(|_| unreachable!("the rows were read")));
                    }
                }
            }
            None => None,
        };
        let (names, rows, changed, more) = match first {
            Some(first) => first,
            None => {
                let changed = stmt.row_count()?;
                let (changed, more) = rest(&mut stmt.as_stmt_ref(), changed)?;
                (vec![], vec![], changed, more)
            }
        };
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
                    _ => return Ok(Ok((names, rows, changed, Value::Null, more))),
                };
                let mut stmt = self.statement()?;
                let _watched = self.watch(&mut stmt);
                let got = match stmt.execute(ask, ())? {
                    Some(cursor) => read(cursor, 1, self.dbms)?.ok().and_then(|(_, r)| r.into_iter().next()?.into_iter().next()),
                    None => None,
                };
                got.filter(|v| v.as_i64().is_some_and(|id| id > 0)).unwrap_or(Value::Null)
            }
            None => Value::Null,
        };
        Ok(Ok((names, rows, changed, id, more)))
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

    /// The tables' names, each with its schema.
    fn names(&self, catalog: &str, schema: &str) -> Result<Vec<(String, String)>, odbc_api::Error> {
        let mut stmt = self.statement()?;
        let _watched = self.watch(&mut stmt);
        let (_, listed) = read(stmt.tables_cursor(catalog, schema, "%", "TABLE")?, usize::MAX, self.dbms)?.unwrap_or_default();
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        Ok(listed
            .iter()
            .map(|r| (text(&r[1]), text(&r[2])))
            .filter(|(s, _)| !SYSTEM_SCHEMAS.contains(&s.as_str()) && !s.starts_with("db_"))
            .collect())
    }

    /// The tables of `catalog` (and `schema`, when the kind has one), each with its columns in order.
    fn tables(&self, catalog: &str, schema: &str) -> Result<Vec<(String, Vec<String>)>, odbc_api::Error> {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let mut out: Vec<(String, Vec<String>)> = vec![];
        for (s, t) in self.names(catalog, schema)? {
            let mut stmt = self.statement()?;
            let _watched = self.watch(&mut stmt);
            let (_, mut columns) = read(stmt.columns_cursor(catalog, &s, &escape(&t), "%")?, usize::MAX, self.dbms)?.unwrap_or_default();
            // By `ORDINAL_POSITION`, the 17th.
            columns.retain(|c| text(&c[2]) == t);
            columns.sort_by_key(|c| c.get(16).and_then(Value::as_i64).unwrap_or_default());
            out.push((t, columns.iter().map(|c| text(&c[3])).collect()));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

impl Link {
    /// The columns of table `table` as the catalog says (`SQLColumns`, `SQLPrimaryKeys`), in order: each with the
    /// ODBC type, the server's name of its type, its place in the primary key (0: not in it) and whether the server
    /// works it out (asked of the kind's own catalog: ODBC's does not say). None when there is no such table.
    fn columns(&self, catalog: &str, schema: &str, table: &str, generated: Option<&str>) -> Result<Vec<Listed>, odbc_api::Error> {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let mut stmt = self.statement()?;
        let watched = self.watch(&mut stmt);
        let (_, listed) = read(stmt.tables_cursor(catalog, schema, &escape(table), "TABLE")?, usize::MAX, self.dbms)?.unwrap_or_default();
        drop(watched);
        let Some(schema) = listed.iter().find(|r| text(&r[2]) == table).map(|r| text(&r[1])) else { return Ok(vec![]) };
        let mut stmt = self.statement()?;
        let watched = self.watch(&mut stmt);
        let (_, mut columns) = read(stmt.columns_cursor(catalog, &schema, &escape(table), "%")?, usize::MAX, self.dbms)?.unwrap_or_default();
        drop(watched);
        columns.retain(|c| text(&c[2]) == table);
        columns.sort_by_key(|c| c.get(16).and_then(Value::as_i64).unwrap_or_default());
        let mut stmt = self.statement()?;
        let _watched = self.watch(&mut stmt);
        let given = |s: &str| Some(s.to_string()).filter(|s| !s.is_empty());
        let (catalog, schema) = (given(catalog), given(&schema));
        let (_, keys) = read(stmt.primary_keys_cursor(catalog.as_deref(), schema.as_deref(), table)?, usize::MAX, self.dbms)?.unwrap_or_default();
        drop(_watched);
        // A kind that cannot say has none: the server refuses a write to one all the same.
        let generated = match generated {
            Some(sql) => {
                let params = [param(&json!(schema.unwrap_or_default()), self.dbms), param(&json!(table), self.dbms)];
                self.run(sql, &params, usize::MAX, false).ok().and_then(Result::ok).map(|(_, rows, ..)| rows).unwrap_or_default()
            }
            None => vec![],
        };
        Ok(columns
            .iter()
            .map(|c| {
                let name = text(&c[3]);
                let key = keys.iter().find(|k| text(&k[3]) == name).and_then(|k| k[4].as_i64()).unwrap_or(0);
                let worked_out = generated.iter().any(|g| g.first().is_some_and(|g| text(g) == name));
                (name, c[4].as_i64().unwrap_or(0), text(&c[5]).to_lowercase(), usize::try_from(key).unwrap_or(0), worked_out)
            })
            .collect())
    }
}

/// A column as `Link::columns` lists it: its name, ODBC type, the server's name of its type, place in the key, and
/// whether the server works it out.
type Listed = (String, i64, String, usize, bool);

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
    /// Oracle's numbers it calls floats (`count(*)`, `1`, a plain `NUMBER`): read as their digits, so that a whole one
    /// is an integer and none past 15 digits changes on the way.
    Number,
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

/// `text` with the harness's own tables (`_hc_…`) named as `dbms` takes them: Oracle takes no name that begins with
/// `_` unless it is in quotes. Only the harness's own statements name them (`appdata` refuses a script's that does).
fn names(text: &str, dbms: Dbms) -> String {
    if dbms != Dbms::Oracle {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut rest = text;
    while let Some(at) = rest.find("_hc_") {
        let (head, tail) = rest.split_at(at);
        let len = tail.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(tail.len());
        out.push_str(head);
        // Part of another name, or in quotes already.
        if head.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '"') {
            out.push_str(&tail[..len]);
        } else {
            out.push_str(&format!("\"{}\"", &tail[..len]));
        }
        rest = &tail[len..];
    }
    out.push_str(rest);
    out
}

/// The kind as a person reads it (`Driver::kind`, `appdata::kind`), from what the driver says the server is and
/// its version text, which tells a server that speaks another's protocol.
/// The version number in Postgres's `version()` text (`PostgreSQL 9.6.24 on …`), when older than 10: the oldest
/// the harness takes, as natively (`txid_current_if_assigned`, `txid_status`).
fn too_old(version: &str) -> Option<&str> {
    let number = version.strip_prefix("PostgreSQL ")?.split_whitespace().next()?;
    (number.split('.').next()?.parse::<u32>().ok()? < 10).then_some(number)
}

fn named(dbms: Dbms, dbms_name: &str, version: &str) -> &'static str {
    const MARKS: [(&str, &str); 13] = [
        ("-YB-", "YugabyteDB"),
        ("CockroachDB", "CockroachDB"),
        ("openGauss", "openGauss"),
        ("GaussDB", "GaussDB"),
        ("KingbaseES", "KingbaseES"),
        ("TiDB", "TiDB"),
        ("OceanBase", "OceanBase"),
        ("Dolt", "Dolt"),
        ("MatrixOne", "MatrixOne"),
        ("-PXC-", "PolarDB-X"),
        ("Vitess", "Vitess"),
        ("TDSQL", "TDSQL"),
        ("MariaDB", "MariaDB"),
    ];
    let said = format!("{dbms_name} {version}");
    match MARKS.iter().find(|(mark, _)| said.contains(mark)) {
        Some((_, kind)) => kind,
        None if dbms == Dbms::Other => intern(dbms_name.trim()),
        None => dbms.name(),
    }
}

/// `name` for as long as the process runs.
fn intern(name: &str) -> &'static str {
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    if name.is_empty() {
        return "ODBC";
    }
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = names.iter().find(|n| **n == name) {
        return n;
    }
    // ponytail: kept once per name a driver says, a handful in a process.
    let n: &'static str = Box::leak(name.to_string().into_boxed_str());
    names.push(n);
    n
}

/// The kind each system's database was found to be at its last connection here.
static SEEN: Mutex<std::collections::BTreeMap<String, &'static str>> = Mutex::new(std::collections::BTreeMap::new());

/// The kind system `system`'s database was found to be, once a connection to it has been made (`appdata::kind`).
pub fn seen(system: &str) -> Option<&'static str> {
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).get(system).copied()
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
/// The rows of `cursor` (`rows_of`), and the cursor closed here: odbc-api panics when a driver refuses the close, as
/// one does whose statement a cancel reached as it ended (the run's time ran out just then).
fn read<S: Statement>(mut cursor: odbc_api::CursorImpl<S>, most: usize, dbms: Dbms) -> Result<Result<Rows, String>, odbc_api::Error> {
    let got = rows_of(&mut cursor, most, dbms);
    let _ = cursor.into_stmt().close_cursor();
    got
}

fn rows_of(cursor: &mut impl Cursor, most: usize, dbms: Dbms) -> Result<Result<Rows, String>, odbc_api::Error> {
    let n = u16::try_from(cursor.num_result_cols()?).unwrap_or(0);
    let mut columns = vec![];
    for i in 1..=n {
        let (name, ty) = (cursor.col_name(i)?, cursor.col_data_type(i)?);
        if matches!(ty, DataType::Binary { .. } | DataType::Varbinary { .. } | DataType::LongVarbinary { .. }) {
            return Ok(Err(format!("第 {i} 列“{name}”是二进制数据，这里读不出来：在 sql 里把它写成 {}，或者转成十六进制", dbms.as_text(&name))));
        }
        let how = match ty {
            // Oracle's driver reads a small integer of its catalog's (`KEY_SEQ`) as 0 into a 64-bit one: its digits.
            DataType::TinyInt | DataType::SmallInt | DataType::Integer | DataType::BigInt if dbms == Dbms::Oracle => How::Whole,
            DataType::TinyInt | DataType::SmallInt | DataType::Integer | DataType::BigInt => {
                if cursor.column_is_unsigned(i)? { How::Unsigned } else { How::Signed }
            }
            DataType::Real | DataType::Float { .. } | DataType::Double if dbms == Dbms::Oracle => How::Number,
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
    let (mut text, mut part) = (vec![], vec![0u16; 32 * 1024]);
    while rows.len() < most {
        let Some(mut row) = cursor.next_row()? else { break };
        let mut values = Vec::with_capacity(columns.len());
        for (i, (_, how)) in (1..).zip(&columns) {
            // In parts, each as long as the driver says is left, until it says the part fits. Not by the length it
            // says first, as `get_wide_text` does: MariaDB's says a long text's short, and `get_wide_text` panics.
            let mut text_of = |row: &mut odbc_api::CursorRow| -> Result<Option<String>, odbc_api::Error> {
                text.clear();
                loop {
                    let mut cell = VarCell::<&mut [u16], WideText>::from_buffer(&mut part, Indicator::NoTotal);
                    row.get_data(i, &mut cell)?;
                    let Some(bytes) = cell.len_in_bytes() else { return Ok(None) };
                    let done = cell.is_complete();
                    text.extend_from_slice(&part[..bytes / 2]);
                    if done {
                        return Ok(Some(String::from_utf16_lossy(&text)));
                    }
                }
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
                    x.into_opt().map(float)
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
                How::Number => text_of(&mut row)?.map(|t| match (t.parse::<i64>(), t.parse::<f64>()) {
                    (Ok(n), _) => json!(n),
                    (_, Ok(f)) => float(f),
                    _ => json!(t),
                }),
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
    // MariaDB's driver, turning UTF-16 into the UTF-8 it sends, reads on past the end of a long text of Chinese
    // (valgrind: by 90 KB past one of 2 MB), which crashed the process: text goes to it as UTF-8 already.
    let wide = |s: &str| match dbms {
        Dbms::Mysql | Dbms::Mariadb => Box::new(VarCharBox::from_string(s.to_string())) as Box<dyn InputParameter>,
        _ => Box::new(VarWCharBox::from_vec(s.encode_utf16().collect())) as Box<dyn InputParameter>,
    };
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

/// The words and marks of `text` in lower case, each with where it starts, outside its strings, quoted names and
/// comments: `'…'` (a `\` escaping on MySQL's kinds), `"…"`, `` `…` ``, `[…]`, Postgres's `$tag$…$tag$`, `--` and
/// (MySQL's) `#` to the line's end, `/* … */`.
fn tokens(text: &str, dbms: Dbms) -> Vec<(usize, String)> {
    let b = text.as_bytes();
    let mysql = matches!(dbms, Dbms::Mysql | Dbms::Mariadb);
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'@' || c == b'$' || c >= 0x80 || (c == b'#' && !mysql);
    let (mut out, mut i) = (vec![], 0);
    let after = |from: usize, close: &[u8]| b[from..].windows(close.len()).position(|w| w == close).map_or(b.len(), |n| from + n + close.len());
    while i < b.len() {
        let c = b[i];
        i = match c {
            b'\'' | b'"' | b'`' => {
                let mut j = i + 1;
                while j < b.len() {
                    if mysql && b[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if b[j] == c {
                        // A quote written twice is one inside.
                        if b.get(j + 1) == Some(&c) {
                            j += 2;
                            continue;
                        }
                        break;
                    }
                    j += 1;
                }
                j + 1
            }
            b'[' if dbms == Dbms::SqlServer => after(i + 1, b"]"),
            b'-' if b.get(i + 1) == Some(&b'-') => after(i, b"\n"),
            b'#' if mysql => after(i, b"\n"),
            b'/' if b.get(i + 1) == Some(&b'*') => after(i + 2, b"*/"),
            b'$' if dbms == Dbms::Postgres && b[i + 1..].iter().position(|&x| x == b'$').is_some_and(|n| b[i + 1..i + 1 + n].iter().all(|&x| x.is_ascii_alphanumeric() || x == b'_')) => {
                let n = b[i + 1..].iter().position(|&x| x == b'$').unwrap_or(0);
                let tag = &b[i..i + n + 2];
                after(i + tag.len(), tag)
            }
            _ if word(c) => {
                let end = b[i..].iter().position(|&x| !word(x)).map_or(b.len(), |n| i + n);
                out.push((i, text[i..end].to_lowercase()));
                end
            }
            _ if c.is_ascii_whitespace() => i + 1,
            _ => {
                out.push((i, (c as char).to_string()));
                i + 1
            }
        };
    }
    out
}

/// The first word in `text` that would end the run's transaction, open one of its own, or change the connection for
/// the runs after it, wherever it stands: SQL Server needs no `;` before a second statement (`SELECT 1 COMMIT` is two),
/// and a function's statement may hold none. A name that is one of these words is written quoted. ODBC's call escape
/// too: the procedure it calls may end the transaction.
fn controls(text: &str, dbms: Dbms) -> Option<String> {
    let words = tokens(text, dbms);
    let at = |i: usize| words.get(i).map_or("", |(_, w)| w.as_str());
    (0..words.len()).find_map(|i| {
        let w = at(i).trim_start_matches('@');
        let back = |n: usize| i.checked_sub(n).map_or("", at);
        let hit = match w {
            // ODBC's call escape (`{call p}`, `{?= call f}`), which the driver makes a call of a procedure.
            "call" => back(1) == "{" || (back(1) == "=" && back(2) == "?" && back(3) == "{"),
            "begin" | "commit" | "rollback" | "savepoint" | "autocommit" | "implicit_transactions" | "xact_abort" => true,
            "start" => at(i + 1) == "transaction",
            "release" => at(i + 1) == "savepoint",
            "save" => matches!(at(i + 1), "tran" | "transaction"),
            // T-SQL: a session's setting (`SET NOCOUNT ON`), not a value (`SET a = 1`, `SET t.a = 1`, `SET @v = 1`).
            "set" if dbms == Dbms::SqlServer => {
                let mut j = i + 1;
                while at(j + 1) == "." {
                    j += 2;
                }
                at(i + 1) != "=" && at(j + 1) != "="
            }
            "exec" | "execute" | "sp_executesql" => dbms == Dbms::SqlServer,
            _ => false,
        };
        hit.then(|| w.to_string())
    })
}

/// A script's statements, one by one, for MySQL's kinds, whose drivers take one at a time: split at each `;` outside
/// strings, comments and the body of a routine or a trigger (`BEGIN … END`, `CASE … END`).
fn statements(text: &str) -> Vec<&str> {
    let words = tokens(text, Dbms::Mysql);
    let at = |i: usize| words.get(i).map_or("", |(_, w)| w.as_str());
    let (mut out, mut from, mut depth) = (vec![], 0, 0usize);
    for (i, (pos, w)) in words.iter().enumerate() {
        match w.as_str() {
            // `BEGIN;` and `BEGIN WORK` begin a transaction, not a body.
            "begin" if !matches!(at(i + 1), ";" | "work" | "") => depth += 1,
            "case" => depth += 1,
            "end" if !matches!(at(i + 1), "if" | "loop" | "while" | "repeat") => depth = depth.saturating_sub(1),
            ";" if depth == 0 => {
                out.push(text[from..*pos].trim());
                from = pos + 1;
            }
            _ => {}
        }
    }
    out.push(text[from..].trim());
    out.retain(|s| !s.is_empty());
    out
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
        "values" | "show" | "explain" => false,
        // `SELECT … INTO` makes a table; T-SQL needs no `;` before a second statement.
        "select" | "with" => {
            let lower = text.to_ascii_lowercase();
            ["insert", "update", "delete", "merge", "into"].iter().any(|w| lower.contains(w))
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

/// The connections' threads alive in this process, each counted while it lives.
static ALIVE: AtomicUsize = AtomicUsize::new(0);

struct Alive;

impl Alive {
    fn new() -> Alive {
        ALIVE.fetch_add(1, Ordering::SeqCst);
        Alive
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        ALIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A process that exits while a connection's thread lives ends there, with the status it exits with, before the
/// drivers' own ending runs: Oracle's frees every connection as the process ends (`finiSqora`), one a thread given up
/// on is still in included, and the process crashed or hung there. Linux's C library only (`on_exit`).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn end_without_drivers() {
    extern "C" {
        fn on_exit(ending: extern "C" fn(i32, *mut std::ffi::c_void), arg: *mut std::ffi::c_void) -> i32;
        fn _exit(status: i32) -> !;
    }
    extern "C" fn ending(status: i32, _: *mut std::ffi::c_void) {
        if ALIVE.load(Ordering::SeqCst) > 0 {
            // SAFETY: ends the process at once, as it was ending; Rust's own output is written out before `exit`.
            unsafe { _exit(status) }
        }
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: `ending` only reads a counter, and may end the process.
    ONCE.call_once(|| unsafe {
        on_exit(ending, std::ptr::null_mut());
    });
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn end_without_drivers() {}

/// The passwords in an ODBC connection string (`PWD=…`, `Password=…`, a value in braces as written), to take out
/// of anything a driver says before it is logged or shown.
/// The attributes of a connection string whose values are no secret: what a driver says may show them.
const SHOWN: [&str; 15] = ["driver", "dsn", "filedsn", "server", "servername", "host", "hostname", "port", "database", "db", "dbq", "uid", "user", "username", "charset"];

fn secrets(conn: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = conn;
    while !rest.is_empty() {
        let Some((key, after)) = rest.split_once('=') else { break };
        // `{…}` holds `;` as it is and `}}` for a `}`.
        let (value, next) = if let Some(braced) = after.trim_start().strip_prefix('{') {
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
        // After `;;` or an attribute with no value (`Encrypt;PWD=…`), the key is what follows the last `;`.
        let key = key.rsplit(';').next().unwrap_or(key).trim().to_ascii_lowercase();
        let password = key == "pwd" || key == "password";
        // Every other attribute's value too (tokens, keys, secrets, a driver's options that hold a password), but
        // those of a short list that hold none, and a switch's or a number's (`Encrypt=yes`, `Port=5432`).
        let shown = SHOWN.contains(&key.as_str());
        let value_is = value.trim().to_ascii_lowercase();
        let switch = matches!(value_is.as_str(), "" | "yes" | "no" | "true" | "false" | "on" | "off") || value_is.bytes().all(|c| c.is_ascii_digit());
        if (password && !value.is_empty()) || (!shown && !switch) {
            // A driver may say it as written in the string too, a `}` doubled.
            if value.contains('}') {
                out.push(value.replace('}', "}}"));
            }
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
    running: Slot,
    deadline: Option<Instant>,
    /// The next call changes a table's shape, builds an index or is a migration: `silent` does not cut it.
    shaping: bool,
    dbms: Dbms,
    /// The kind as a person reads it (`named`).
    kind: &'static str,
    quote: char,
    catalog: String,
    schema: String,
    /// Taken out of whatever a driver says.
    secrets: Vec<String>,
    /// A transaction is open, as far as what was sent says.
    open: bool,
    /// A statement of the open transaction failed in a way that undoes the whole transaction (any on Postgres, a
    /// deadlock on others): a commit would keep nothing, and is refused instead of said to have kept it.
    aborted: bool,
    /// The connection is of no more use: the server went, or a statement would not stop.
    broken: bool,
    /// The last call's answer came after its deadline, in the grace: its failure was the cancel.
    late: bool,
    /// A statement of the open transaction may have written, as far as what was sent says (`written`).
    maybe: bool,
    /// Why the open transaction cannot be kept, said at its commit: its ticket's row was not written.
    dead: Option<String>,
    /// Its number on the server (`Dbms::session_query`), in its tickets.
    session: Option<i64>,
    /// On MySQL and MariaDB themselves: the question that counts the rows this connection has written (its
    /// `Handler_*` counters), asked where a run begins and in `written`.
    counter: Option<&'static str>,
    /// What `counter` said where the open transaction began.
    counted: Option<i64>,
    /// The connection string and the system's name, for `again`. Never said anywhere.
    address: (String, String),
    /// Set once a call is given up at its deadline: the connection's thread then starts no further statement of a
    /// migration it is going through one at a time.
    given_up: Arc<AtomicBool>,
    /// Of the last migration that failed on MySQL's kinds: how many of its statements ended, each kept, before it.
    ran: Option<usize>,
}

/// A new connection, with what was found out as it opened: the server's name for its kind, the quote for names, the
/// catalog and schema, the kind as a person reads it, the connection's number on the server, and the version of a
/// Postgres older than the harness takes.
type Opened = (Link, String, char, String, String, &'static str, Option<i64>, Option<String>, Option<&'static str>);

fn gone(kind: &str) -> Fail {
    Fail::run(format!("和 {kind} 服务器的连接断了，这次运行的改动全部撤回了：请再试一次。"))
}

impl Odbc {
    /// The database the connection string `conn` names, connected. A failure says what went wrong in words that
    /// hold nothing of the address, which has a password in it. Given up at `until` when it does not answer.
    pub fn open(conn: &str, name: &str, until: Instant) -> Result<Odbc, String> {
        let secrets = secrets(conn);
        let address = (conn.to_string(), name.to_string());
        let failed = |why: &str| format!("系统“{name}”的数据库（ODBC）连不上：{why}（数据库地址在服务器环境变量 {} 里）。", crate::appdata::env_key(name));
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (said, heard) = mpsc::channel();
        let running: Slot = Arc::default();
        let slot = running.clone();
        let conn = conn.to_string();
        let seconds = until.saturating_duration_since(Instant::now()).as_secs().max(1);
        let live = super::Live::new(name).map_err(|e| failed(&e))?;
        end_without_drivers();
        std::thread::Builder::new()
            .name("odbc".into())
            .spawn(move || {
                // Dropped after the link, once its connection has ended.
                let _alive = Alive::new();
                let _live = live;
                let opened = (|| -> Result<Opened, odbc_api::Error> {
                    let env = odbc_api::environment()?;
                    let options = ConnectionOptions { login_timeout_sec: Some(u32::try_from(seconds).unwrap_or(u32::MAX)), ..ConnectionOptions::default() };
                    let db = env.connect_with_connection_string(&conn, options)?.into_handle();
                    drop(conn);
                    // A link at once: a failure from here on ends the connection as the link goes (a connected
                    // handle dropped as it is makes `odbc-api` panic, and leaves the server's session open).
                    let mut link = Link { db: std::mem::ManuallyDrop::new(db), running: slot, dbms: Dbms::Other, set: None };
                    let db = &*link.db;
                    let mut buf = Vec::with_capacity(128);
                    db.fetch_database_management_system_name(&mut buf).into_result(db)?;
                    #[allow(clippy::unnecessary_cast)]
                    let dbms_name = String::from_utf16_lossy(&buf.iter().map(|c| *c as u16).collect::<Vec<_>>());
                    let quote = db.identifier_quote_char().into_result(db)?.filter(|c| *c != ' ').unwrap_or('"');
                    let mut buf = Vec::with_capacity(256);
                    let catalog = match db.fetch_current_catalog(&mut buf).into_result(db) {
                        #[allow(clippy::unnecessary_cast)]
                        Ok(()) => String::from_utf16_lossy(&buf.iter().map(|c| *c as u16).collect::<Vec<_>>()),
                        Err(_) => String::new(),
                    };
                    // A driver for a store that keeps no transactions takes autocommit off and keeps each statement.
                    let none = db.transaction_capable().into_result(db).is_ok_and(|t| t == sys::TransactionCapable::NONE);
                    link.dbms = Dbms::of(&dbms_name);
                    // Kept as it runs, with no transaction around it: Postgres undoes a setting with the transaction
                    // it was set in, and a `COMMIT` here would be one no run sent.
                    if let Some(setup) = link.dbms.setup() {
                        link.batch(setup)?;
                    }
                    // One statement a call: a function's text cannot hold a second (a `COMMIT`). The harness sends a
                    // migration's statements one at a time (`statements`).
                    let several = matches!(link.dbms, Dbms::Mysql | Dbms::Mariadb) && link.batch("SELECT 1; SELECT 1").is_ok();
                    link.db.set_autocommit(false).into_result(&*link.db)?;
                    let version = match link.dbms.version_query() {
                        Some(ask) => {
                            let got = link.run(ask, &[], 1, false)?.ok().and_then(|(_, rows, ..)| rows.into_iter().next()?.into_iter().next());
                            let _ = link.db.rollback();
                            got.and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
                        }
                        None => String::new(),
                    };
                    let kind = named(link.dbms, &dbms_name, &version);
                    let schema = match link.dbms.schema_query() {
                        Some(ask) => {
                            let got = link.run(ask, &[], 1, false)?.ok().and_then(|(_, rows, ..)| rows.into_iter().next()?.into_iter().next());
                            let _ = link.db.rollback();
                            got.and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
                        }
                        None => String::new(),
                    };
                    let session = match link.dbms.session_query() {
                        Some(ask) => {
                            // Not had (a server of the kind that does not keep it): its connections are not ended.
                            let got = link.run(ask, &[], 1, false).ok().and_then(Result::ok).and_then(|(_, rows, ..)| rows.into_iter().next()?.into_iter().next());
                            let _ = link.db.rollback();
                            got.and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()))
                        }
                        None => None,
                    };
                    let counter = match kind {
                        "MySQL" => Some(
                            "SELECT CAST(SUM(VARIABLE_VALUE) AS SIGNED) AS n FROM performance_schema.session_status \
                             WHERE VARIABLE_NAME IN ('Handler_write', 'Handler_update', 'Handler_delete')",
                        ),
                        "MariaDB" => Some(
                            "SELECT CAST(SUM(VARIABLE_VALUE) AS SIGNED) AS n FROM information_schema.SESSION_STATUS \
                             WHERE VARIABLE_NAME IN ('HANDLER_WRITE', 'HANDLER_UPDATE', 'HANDLER_DELETE')",
                        ),
                        _ => None,
                    };
                    // Only where it answers with a number (not every server keeps these).
                    let counter = counter.filter(|ask| {
                        let got = link.run(ask, &[], 1, false).ok().and_then(Result::ok).and_then(|(_, rows, ..)| rows.into_iter().next()?.into_iter().next());
                        let _ = link.db.rollback();
                        got.is_some_and(|v| v.as_i64().is_some())
                    });
                    let old = if several {
                        Some("地址开了一次送几条 sql（MULTI_STATEMENTS=1，或者 OPTION 里的 67108864）：请去掉，harness 自己一条一条地送迁移里的语句".to_string())
                    } else if none {
                        Some("ODBC 驱动说这个数据库不支持事务：一次运行的改动没法全部存下或全部撤回".to_string())
                    } else if kind == "Postgres" {
                        too_old(&version).map(|v| format!("服务器是 Postgres {v}，harness 要 Postgres 10 或更新的版本"))
                    } else {
                        None
                    };
                    link.set = None;
                    Ok((link, dbms_name, quote, catalog, schema, kind, session, old, counter))
                })();
                let mut link = match opened {
                    Ok((link, dbms_name, quote, catalog, schema, kind, session, old, counter)) => {
                        let _ = said.send(Ok((dbms_name, quote, catalog, schema, kind, session, old, counter)));
                        link
                    }
                    Err(e) => return drop(said.send(Err(e))),
                };
                for job in inbox {
                    job(&mut link);
                }
            })
            .map_err(|e| failed(&e.to_string()))?;
        let (dbms_name, quote, catalog, schema, kind, session, old, counter) = match heard.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Ok(got)) => got,
            Ok(Err(e)) => {
                let said = record(&e).map(message).unwrap_or_else(|| e.to_string());
                // Not even the log has the driver's words, only their code: a password with a `;` in it outside
                // braces is read as more than one attribute, and a driver may quote the rest as a name it does not
                // take. What is told is in words of its own, as the other kinds'.
                let code = record(&e).map_or_else(|| "none".to_string(), |r| format!("{} {}", r.state.as_str(), r.native_error));
                eprintln!("system {name}: connecting to its database through ODBC failed, the driver's code {code}");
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
                    _ if said.contains("certificate") => "数据库服务器的 TLS 证书没有通过这台服务器的验证".to_string(),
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
        if let Some(why) = old {
            return Err(failed(&why));
        }
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string(), kind);
        // The limit it was opened with holds for the first statements too, until the caller sets its own.
        Ok(Odbc {
            jobs: Some(jobs),
            running,
            deadline: Some(until),
            shaping: false,
            dbms: Dbms::of(&dbms_name),
            kind,
            session,
            quote,
            catalog,
            schema,
            secrets,
            open: false,
            aborted: false,
            broken: false,
            late: false,
            maybe: false,
            dead: None,
            counter,
            counted: None,
            address,
            given_up: Arc::default(),
            ran: None,
        })
    }

    /// `f` on the connection's thread, waited for until the deadline; a statement still going then is cancelled.
    fn call<R: Send + 'static>(&mut self, f: impl FnOnce(&mut Link) -> R + Send + 'static) -> Result<R, Fail> {
        let shaping = std::mem::take(&mut self.shaping);
        let (answer, heard) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |link| drop(answer.send(f(link))));
        match self.jobs.as_ref().filter(|_| !self.broken).map(|jobs| jobs.send(job)) {
            Some(Ok(())) => {}
            _ => return Err(self.lost()),
        }
        self.late = false;
        // No deadline: no limit while the server answers; none in `silent` and it is taken as gone, unless it changes
        // a table's shape, builds an index or is a migration (`shapes`): those have no limit.
        let (deadline, quiet) = match self.deadline {
            Some(at) => (Some(at), false),
            None if shaping => (None, false),
            None => (Some(Instant::now() + super::silent()), true),
        };
        let waited = match deadline {
            Some(at) => heard.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => heard.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        match waited {
            Ok(r) => return Ok(r),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(self.lost()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        self.given_up.store(true, Ordering::SeqCst);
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
        if quiet {
            return Err(Fail::run(super::SILENT_SAID));
        }
        answer.map_err(|_| Fail::run("这次运行的时间用完了，正在做的那条 sql 停不下来，连接放弃了；这次运行的改动全部撤回了。"))
    }

    /// Whether the driver knows the connection is gone (`SQL_ATTR_CONNECTION_DEAD`), asked while time is left.
    fn dead(&mut self) -> bool {
        if self.deadline.is_some_and(|d| d <= Instant::now()) {
            return false;
        }
        self.call(|link| link.db.is_dead().into_result(&*link.db).unwrap_or(false)).unwrap_or(true)
    }

    /// SQL Server, after a failure in the open transaction: whether it is gone or can no longer be kept
    /// (`XACT_STATE()` 0 or -1), or not known.
    fn undone(&mut self) -> bool {
        let got = self.call(|link| link.run("SELECT XACT_STATE() AS s", &[], 1, false)).ok().and_then(Result::ok).and_then(Result::ok);
        got.and_then(|(_, rows, ..)| rows.into_iter().next()?.into_iter().next()?.as_i64()) != Some(1)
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
            // MySQL's kinds name the user and the harness's host (`'user'@'host'`), parts of the address.
            (_, Dbms::Mysql | Dbms::Mariadb, 1044 | 1142 | 1143 | 1370) => {
                Fail::statement(format!("sql 没有运行成功：数据库的用户没有这样做的权限（{kind} {}）。", rec.native_error))
            }
            (_, Dbms::Mysql | Dbms::Mariadb, 1205) | (_, Dbms::SqlServer, 1222) | ("HYT00", _, _) => {
                Fail::run(format!("这次运行等别的运行占着的数据等得太久，{kind} 不再等了，这次运行的改动全部撤回了：请再试一次。"))
            }
            (_, Dbms::Postgres, _) => Fail::run(format!("sql 没有运行成功：{said}。在 Postgres 上一条 sql 出错，这次运行的改动就全部撤回。")),
            // Some failures undo the whole transaction there (a value that does not convert, a trigger's ROLLBACK), and
            // the driver opens a new one at the next statement without a word: the server is asked.
            (_, Dbms::SqlServer, _) if self.open && self.undone() => {
                Fail::run(format!("sql 没有运行成功：{said}。SQL Server 因为这个错撤回了这次运行的全部改动。"))
            }
            // The lock table full: the whole transaction is undone.
            (_, Dbms::Mysql | Dbms::Mariadb, 1206) => Fail::run(format!("sql 没有运行成功：{said}。{kind} 已经把这次运行的改动全部撤回了。")),
            _ => Fail::statement(format!("sql 没有运行成功：{said}")),
        };
        // A deadlock undoes the whole transaction on MySQL's kinds and SQL Server too (Oracle's, the statement).
        let whole = fail.ends == Ends::Stale && matches!(self.dbms, Dbms::Mysql | Dbms::Mariadb | Dbms::SqlServer);
        if self.open && (self.dbms == Dbms::Postgres || whole || (self.dbms == Dbms::SqlServer && fail.ends == Ends::Run)) {
            self.aborted = true;
        }
        fail
    }

    /// The ticket's row `id` written in a trial undone at once (`committed`): whether it was there already, `None`
    /// when not known; and whether another transaction held it past a second, when `short`.
    fn rewrite(&mut self, id: &str, short: bool) -> (Option<bool>, bool) {
        if self.begin(Begin::Trial).is_err() {
            return (None, false);
        }
        let (dbms, row) = (self.dbms, [json!(id)]);
        let text = names("INSERT INTO _hc_commits(id) VALUES (?)", dbms);
        let (wait, unwait) = if short { dbms.short_wait() } else { (None, None) };
        let got = self.call(move |link| {
            if let Some(wait) = wait {
                link.batch(wait)?;
            }
            let params: Vec<Box<dyn InputParameter>> = row.iter().map(|v| param(v, dbms)).collect();
            let got = link.run(&text, &params, 0, false).map(|r| r.is_ok());
            if let Some(unwait) = unwait {
                let _ = link.batch(unwait);
            }
            got
        });
        let said = match &got {
            Ok(Ok(true)) => (Some(false), false),
            Ok(Err(e)) => match record(e) {
                Some(r) if r.state.as_str().starts_with("23") => (Some(true), false),
                Some(r) => (None, matches!((dbms, r.state.as_str(), r.native_error), (Dbms::Postgres, "55P03", _) | (Dbms::Mysql | Dbms::Mariadb, _, 1205) | (Dbms::SqlServer, _, 1222))),
                None => (None, false),
            },
            _ => (None, false),
        };
        self.rollback();
        said
    }

    fn simple(&mut self, text: &str) -> Result<(), Fail> {
        let shaping = std::mem::take(&mut self.shaping) || super::shapes(text);
        let text = savepoint(text, self.dbms).unwrap_or_else(|| names(text, self.dbms));
        if text.is_empty() {
            return Ok(());
        }
        self.shaping = shaping;
        let one_by_one = matches!(self.dbms, Dbms::Mysql | Dbms::Mariadb);
        let done = self.call(move |link| match one_by_one {
            true => statements(&text).into_iter().try_for_each(|s| link.batch(s)),
            false => link.batch(&text),
        })?;
        let done = done.map_err(|e| self.fail(&e));
        self.alone(done, true)
    }

    /// A migration on MySQL's kinds, which keep a changed table as it is changed: its statements one at a time, each
    /// kept as it ends where no transaction is open (as the native driver runs it, in autocommit), so that what
    /// `ran` counts is what stays. None is begun after the call was given up at its deadline.
    fn one_by_one(&mut self, text: &str) -> Result<(), Fail> {
        self.ran = Some(0);
        let text = names(text, self.dbms);
        let (keep, given_up, ended) = (!self.open, self.given_up.clone(), Arc::new(AtomicUsize::new(0)));
        let counted = ended.clone();
        let done = self.call(move |link| {
            for s in statements(&text) {
                if given_up.load(Ordering::SeqCst) {
                    return Ok(false);
                }
                link.batch(s).map_err(|e| (e, false))?;
                if keep {
                    link.db.commit().into_result(&*link.db).map_err(|e| (e, true))?;
                }
                counted.fetch_add(1, Ordering::SeqCst);
            }
            Ok(true)
        });
        // Not known whether the statement it stopped at was kept: the call not answered within the grace (it may
        // still end on the server), the commit after it failed (a table change is kept as it ends), or the link
        // lost (no record, an `08` state: it may have ended and its answer been lost).
        let unknown = match &done {
            Err(_) => true,
            Ok(Err((e, committing))) => *committing || record(e).is_none_or(|r| r.state.as_str().starts_with("08")),
            Ok(Ok(_)) => false,
        };
        self.ran = (!unknown).then(|| ended.load(Ordering::SeqCst));
        let done = match done? {
            Ok(true) => Ok(()),
            Ok(false) => Err(Fail::run("这次运行的时间用完了，正在做的那条 sql 被停下了。")),
            Err((e, _)) => Err(self.fail(&e)),
        };
        self.alone(done, true)
    }

    /// What ran outside a transaction the harness began is kept (or undone) at once, as on the other kinds: with
    /// autocommit off, as a run needs it, ODBC would otherwise hold it open until the next run's. A read (`keep`
    /// false) is ended with a rollback: it has nothing to keep.
    fn alone<T>(&mut self, done: Result<T, Fail>, keep: bool) -> Result<T, Fail> {
        if self.open {
            return done;
        }
        match done {
            Ok(v) => self.end(keep).map(|()| v),
            Err(e) => {
                if self.end(false).is_err() {
                    self.broken = true;
                }
                Err(e)
            }
        }
    }

    /// Outside a run the catalog is read, and the harness's tables made, at READ COMMITTED: Oracle reads its
    /// catalog with statements of its own, which a SERIALIZABLE transaction may refuse (ORA-08177) while another
    /// connection makes a table.
    fn plain(&mut self) -> Result<(), Fail> {
        if self.open {
            return Ok(());
        }
        let done = self.call(|link| link.prepare(READ_COMMITTED, READ_WRITE))?;
        done.map_err(|e| self.fail(&e))
    }

    fn end(&mut self, commit: bool) -> Result<(), Fail> {
        let done = self.call(move |link| if commit { link.db.commit().into_result(&*link.db) } else { link.db.rollback().into_result(&*link.db) })?;
        done.map_err(|e| self.fail(&e))
    }
}

/// ODBC's isolation levels and access modes (`SQL_TXN_*`, `SQL_MODE_*`).
const READ_COMMITTED: usize = 2;
const SERIALIZABLE: usize = 8;
const READ_WRITE: usize = 0;
const READ_ONLY: usize = 1;

impl Driver for Odbc {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn begin(&mut self, how: Begin) -> Result<(), Fail> {
        self.rollback();
        let (isolation, mode) = match how {
            Begin::Read | Begin::Write => (SERIALIZABLE, READ_WRITE),
            Begin::Trial => (READ_COMMITTED, READ_WRITE),
            Begin::ReadOnly => (READ_COMMITTED, READ_ONLY),
        };
        let (ping, counter) = (self.dbms.ping(), self.counter);
        let done = self.call(move |link| {
            link.prepare(isolation, mode)?;
            match counter {
                // The ping, and the rows written so far.
                Some(ask) => Ok(link.run(ask, &[], 1, false)?.ok().and_then(|(_, rows, ..)| rows.into_iter().next()?.into_iter().next()?.as_i64())),
                None => ping.map_or(Ok(None), |p| link.batch(p).map(|()| None)),
            }
        })?;
        // What the ping began is ended, or the connection is not used again.
        let done = done.map(|counted| self.counted = counted);
        if let Err(e) = done {
            let fail = self.fail(&e);
            if !self.broken && self.end(false).is_err() {
                self.broken = true;
            }
            return Err(fail);
        }
        // ODBC begins the transaction itself at the first statement after a commit or a rollback (the ping).
        self.open = true;
        self.aborted = false;
        self.maybe = false;
        self.dead = None;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), Fail> {
        if std::mem::take(&mut self.aborted) {
            self.rollback();
            return Err(Fail::run(format!("这次运行里有一条 sql 出错了，{} 已经把这次运行的改动全部撤回了。", self.kind)));
        }
        if let Some(why) = self.dead.take() {
            self.rollback();
            return Err(Fail::run(format!("{why}，这次运行的改动全部撤回了。")));
        }
        let sent = !self.broken;
        // Postgres's as a statement, which can be cancelled (psqlODBC cannot cancel `SQLEndTran`): a check it makes
        // as it commits may take as long as it likes (a deferred trigger, a standby it waits for).
        let dbms = self.dbms;
        let answer = self.call(move |link| match dbms {
            Dbms::Postgres => link.batch("COMMIT"),
            _ => link.db.commit().into_result(&*link.db),
        });
        // A commit that failed leaves the transaction ended all the same.
        self.open = false;
        let unknown = || Fail { said: format!("提交以后没有等到 {} 的回答", dbms.name()), ends: Ends::Unknown };
        match answer {
            Ok(Ok(())) => Ok(()),
            // Answered no (stopped at the run's time, among others): nothing was kept. Unless the answer was that
            // the connection went.
            // Late, only the cancel's answer or a rollback's says nothing was kept (on most kinds no cancel is sent: a
            // late failure may be a connection lost after the server kept it). A refusal leaves the transaction open on
            // some servers: it is ended here, or the connection is not used again.
            Ok(Err(e)) => {
                let stopped = record(&e).is_some_and(|r| matches!(r.state.as_str(), "HY008" | "57014") || r.state.as_str().starts_with("40"));
                let late = self.late;
                let said = self.fail(&e);
                let unsure = if late { !stopped } else { self.broken };
                if !self.broken && self.end(false).is_err() {
                    self.broken = true;
                }
                Err(if unsure { unknown() } else { said })
            }
            // Sent and not answered: kept or not, it is not known, and `appdata` asks after it (`committed`).
            Err(_) if sent => Err(unknown()),
            Err(said) => Err(said),
        }
    }

    fn rollback(&mut self) {
        self.aborted = false;
        self.dead = None;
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
        // As Postgres's own driver: what would end the run's transaction or change the connection is the harness's.
        if self.dbms == Dbms::Postgres {
            if let Some(word) = super::postgres::refused(text) {
                return Err(super::postgres::refusal(&word));
            }
        }
        if let Some(word) = controls(text, self.dbms) {
            return Err(Fail::statement(format!(
                "sql 里不能有 {}：事务由 harness 开始和结束，连接还要给别的运行用（表名、列名叫这个词的，加上引号）。",
                word.to_ascii_uppercase()
            )));
        }
        let wrote = writes(text);
        // Any statement may write: a query through a function it calls, or on SQL Server as `SELECT … INTO`, or by a
        // second statement it holds (T-SQL needs no `;` between them).
        self.maybe = true;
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
            // A second statement ran, past the check for one (a `;` in a comment): what it did to the transaction
            // and the connection is not known. SQL Server's own: a trigger's count comes as a result of its own.
            Ok(Ok(got)) if got.4 && dbms != Dbms::SqlServer => {
                self.broken = true;
                Err(Fail::run("sql 一次只能有一条语句：这一条里还有一条，也运行了（它可能已经提交了这次运行前面的改动），这次运行到这里结束。"))
            }
            Ok(Ok(got)) => Ok(got),
            Ok(Err(said)) => Err(Fail::statement(said)),
            Err(e) => Err(self.fail(&e)),
        };
        // Outside a transaction a statement is the harness's own (a run's are inside one): one that reads has
        // nothing to keep.
        let (names, rows, changed, id, _) = self.alone(got, wrote)?;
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

    /// Asked where the database can say: Postgres (whether the transaction has a number of its own) and Oracle
    /// (whether it has begun one, which a query does not). Elsewhere what was sent says, and a statement that may have
    /// written counts as one that did: a service is then not called after it, and the run is not given back.
    fn written(&mut self) -> Option<bool> {
        if !self.open {
            return Some(false);
        }
        // Postgres itself only (10 and later): a server made from it may not have the function, and a question that
        // fails ends a transaction there.
        // A transaction the server undid has nothing left to keep.
        if self.aborted && self.dbms != Dbms::Postgres {
            return Some(false);
        }
        if let (Some(ask), Some(before)) = (self.counter, self.counted) {
            let now = self.call(move |link| link.run(ask, &[], 1, false)).ok().and_then(Result::ok).and_then(Result::ok);
            let now = now.and_then(|(_, rows, ..)| rows.into_iter().next()?.into_iter().next()?.as_i64());
            return Some(now.is_none_or(|n| n > before));
        }
        // Oracle gives a SERIALIZABLE transaction its id as it begins, written or not, and its counts of what a
        // session changed are for administrators: every statement counts there.
        let ask = match self.dbms {
            Dbms::Postgres if self.kind == "Postgres" => "SELECT txid_current_if_assigned() IS NOT NULL AS w",
            _ => return Some(self.maybe),
        };
        let said = match self.call(move |link| link.run(ask, &[], 1, false)) {
            Ok(Ok(Ok((_, rows, ..)))) => rows.first().and_then(|r| r.first()).map(|v| v.as_bool().unwrap_or(v.as_i64() != Some(0))),
            _ => None,
        };
        // A question that failed ends a Postgres transaction: its commit keeps nothing. It says nothing of what
        // was written before it.
        if said.is_none() {
            self.aborted = true;
        }
        said
    }

    /// A row of its own in `_hc_commits`, written with the transaction: kept with it or undone with it.
    fn ticket(&mut self, id: &str, run: Option<&str>) -> Option<String> {
        if !self.open || self.dbms == Dbms::Other {
            return None;
        }
        // Cut to the column (a thousand characters on SQL Server and Oracle).
        let run = run.map(|r| r.chars().take(1000).collect::<String>());
        let row = [json!(id), run.map_or(Value::Null, |r| json!(r))];
        // As rows (none), so no id of the row is asked for: on MySQL's kinds that is a second trip.
        // On Postgres stamped as it is written, as natively: `now()` is when the transaction began, and a long one's
        // row would look a minute old to a look while its commit is still to come.
        let insert = match self.dbms {
            Dbms::Postgres => "INSERT INTO _hc_commits(id, run, at) VALUES (?, ?, clock_timestamp())",
            _ => "INSERT INTO _hc_commits(id, run) VALUES (?, ?)",
        };
        if let Err(e) = self.run(insert, &row, Want::All) {
            self.dead = Some(format!("提交之前要写的那一行没有写成（{}）", e.said));
            return None;
        }
        // With it, this connection's number on the server, asked in the transaction (behind a pool of connections,
        // PgBouncer's, the one at connect may be another's): the one to end should its commit get no answer. Only
        // where the kind answered at connect: a question that fails ends a Postgres transaction.
        let session = match self.dbms.session_query().filter(|_| self.session.is_some()) {
            Some(ask) => self.run(ask, &[], Want::One).ok().and_then(|(rows, _)| {
                let v = rows.get(0)?.as_object()?.values().next()?.clone();
                v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
            }),
            None => None,
        };
        Some(format!("{}:{id}", session.map(|n| n.to_string()).unwrap_or_default()))
    }

    /// Writes the ticket's row again, in a transaction of its own that is undone: refused as there already, it was
    /// kept; taken, it was not. Held, the transaction that wrote it is open on the server still, the commit not
    /// reached (a network that lost what was sent, not the connection), on the connection the ticket names: nothing
    /// else would hold the row, so that number is not another's. Ended there, the transaction is undone, and the row
    /// written again. Where the connection cannot be ended from here (Oracle), the row is waited for until the time
    /// set (`stop_at`), and is then not known.
    fn committed(&mut self, ticket: &str) -> Option<bool> {
        let (session, id) = ticket.split_once(':')?;
        let end = session.parse().ok().and_then(|n| self.dbms.end(n));
        let (said, held) = self.rewrite(id, end.is_some());
        let Some(end) = end.filter(|_| held) else { return said };
        let _ = self.call(move |link| {
            let _ = link.batch(&end);
            let _ = link.db.rollback();
        });
        self.rewrite(id, false).0
    }

    fn unsettled(&mut self, harness: &str) -> Result<Vec<Value>, Fail> {
        let Some((old, older, at)) = self.dbms.commit_times() else { return Ok(vec![]) };
        // This environment's: another's are its own to look at.
        let (of, mine) = super::mine(harness);
        // The row of a run without the harness's data is its ticket alone: kept an hour, as long as such a run is
        // asked after (`appdata::settle`), so that a run written down late (its record waits for the system's
        // writer) still finds it, as natively. Only the runs with the harness's data are looked at.
        // ponytail: every such row at once; a system that writes faster than a statement can remove them an hour
        // leaves them for the next look.
        self.run(&format!("DELETE FROM _hc_commits WHERE run IS NULL AND at < {older} AND {of}"), &mine, Want::Run)?;
        let (q, r, a) = (self.quote("id"), self.quote("run"), self.quote("at"));
        let (top, limit) = match self.dbms {
            Dbms::SqlServer => ("TOP 1000 ", ""),
            Dbms::Oracle => ("", " FETCH FIRST 1000 ROWS ONLY"),
            _ => ("", " LIMIT 1000"),
        };
        let text = format!("SELECT {top}id AS {q}, run AS {r}, {at} AS {a} FROM _hc_commits WHERE run IS NOT NULL AND at < {old} AND {of} ORDER BY at{limit}");
        let (rows, _) = self.run(&text, &mine, Want::All)?;
        Ok(rows
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| {
                let mut row = row.clone();
                row["at"] = json!(format!("{} UTC", row["at"].as_str().unwrap_or_default()));
                row
            })
            .collect())
    }

    fn batch(&mut self, text: &str) -> Result<(), Fail> {
        self.maybe = true;
        // Text that ends the open transaction (not `ROLLBACK TO` a savepoint): what it held is kept or gone by then,
        // and a commit after it would be another's.
        let words = tokens(text, self.dbms);
        let ends = words.iter().enumerate().any(|(i, (_, w))| w == "commit" || (w == "rollback" && words.get(i + 1).is_none_or(|(_, n)| n != "to")));
        let done = self.simple(text);
        if self.open && ends {
            self.aborted = true;
        }
        done
    }

    fn migrate(&mut self, text: &str) -> Result<(), Fail> {
        self.maybe = true;
        // Refused before it is sent: none of it was done.
        self.ran = Some(0);
        if self.dbms == Dbms::Postgres {
            if let Some(word) = super::postgres::refused(text) {
                return Err(super::postgres::refusal(&word));
            }
        }
        let word = first_word(text);
        if ["begin", "start", "commit", "rollback", "end", "use", "set", "save"].contains(&word.as_str()) {
            return Err(Fail::statement(format!("迁移不能自己开始、结束事务或者改连接的设置（{}）", word.to_ascii_uppercase())));
        }
        self.shaping = true;
        if !matches!(self.dbms, Dbms::Mysql | Dbms::Mariadb) {
            self.ran = None;
            return self.simple(text).map_err(|e| Fail { said: e.said.trim_end_matches("。在 Postgres 上一条 sql 出错，这次运行的改动就全部撤回。").to_string(), ..e });
        }
        self.one_by_one(text)
    }

    fn stop_at(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }

    fn tables(&mut self) -> Result<Vec<(String, Vec<String>)>, Fail> {
        self.plain()?;
        let (catalog, schema) = (self.catalog.clone(), self.schema.clone());
        let got = self.call(move |link| link.tables(&catalog, &schema))?;
        let got = got.map_err(|e| self.fail(&e));
        let mut tables = self.alone(got, false)?;
        // A kind may keep the names it was not given quoted in capitals (`_HC_MIGRATIONS`).
        tables.retain(|(t, _)| !t.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("_hc_")));
        Ok(tables)
    }

    fn quote(&self, name: &str) -> String {
        let q = self.quote;
        let close = if q == '[' { ']' } else { q };
        format!("{q}{}{close}", name.replace(close, &format!("{close}{close}")))
    }

    fn columns(&mut self, table: &str) -> Result<Vec<super::Column>, Fail> {
        self.plain()?;
        let (catalog, schema, table) = (self.catalog.clone(), self.schema.clone(), table.to_string());
        // Not asked of a server made from Postgres: a question that fails there ends the transaction it is in.
        let generated = self.dbms.generated().filter(|_| self.dbms != Dbms::Postgres || self.kind == "Postgres");
        let got = self.call(move |link| link.columns(&catalog, &schema, &table, generated))?.map_err(|e| self.fail(&e));
        let listed = self.alone(got, false)?;
        Ok(listed
            .into_iter()
            .map(|(name, ty, type_name, key, generated)| {
                let q = self.quote(&name);
                // MySQL's bits, of any width (its drivers say `SQL_BIT` of one, bytes of more): shown as ones and
                // zeros, as natively, and not written back (that text would be its characters' bytes).
                let bits = matches!(self.dbms, Dbms::Mysql | Dbms::Mariadb) && type_name == "bit";
                // `SQL_BINARY`, `SQL_VARBINARY`, `SQL_LONGVARBINARY`, and types a driver says are another of its own.
                let binary = !bits && (matches!(ty, -4..=-2) || ["bytea", "blob", "raw", "image"].iter().any(|t| type_name.contains(t)));
                // `SQL_BIT`: the forms' yes or no, whatever the server calls it.
                let kind = if !bits && (ty == -7 || type_name == "bool") { "boolean".to_string() } else { type_name.clone() };
                super::Column {
                    key,
                    generated,
                    binary,
                    as_text: bits,
                    read: if binary { self.dbms.length(&q, &type_name) } else if bits { format!("BIN({q})") } else { q.clone() },
                    text: self.dbms.as_text(&q),
                    name,
                    kind,
                }
            })
            .collect())
    }

    fn dialect(&self) -> super::Dialect {
        let (like, returning, defaults, overriding) = match self.dbms {
            Dbms::Postgres => ("ILIKE", true, "DEFAULT VALUES", " OVERRIDING SYSTEM VALUE"),
            Dbms::Mysql | Dbms::Mariadb => ("LIKE", false, "() VALUES ()", ""),
            // Oracle has no words for a row of defaults only: such a row is refused there by the server.
            _ => ("LIKE", false, "DEFAULT VALUES", ""),
        };
        super::Dialect { like, returning, defaults, row_id: None, overriding }
    }

    fn record_table(&mut self) -> Result<(), Fail> {
        self.plain()?;
        let (catalog, schema) = (self.catalog.clone(), self.schema.clone());
        let listed = self.call(move |link| link.names(&catalog, &schema))?.map_err(|e| self.fail(&e));
        let listed = self.alone(listed, false)?;
        for (table, statements) in self.dbms.harness_tables() {
            if listed.iter().any(|(_, t)| t.eq_ignore_ascii_case(table)) {
                continue;
            }
            let mut made = Ok(());
            for statement in statements {
                made = self.simple(statement);
                if made.is_err() {
                    break;
                }
            }
            // Another connection made it meanwhile.
            if made.is_err() {
                let (catalog, schema) = (self.catalog.clone(), self.schema.clone());
                let again = self.call(move |link| link.names(&catalog, &schema)).ok().and_then(Result::ok);
                let _ = self.alone(Ok(()), false);
                if again.is_some_and(|l| l.iter().any(|(_, t)| t.eq_ignore_ascii_case(table))) {
                    continue;
                }
                return made;
            }
        }
        Ok(())
    }

    /// Postgres and the servers made from it, and SQL Server: CockroachDB and YugabyteDB keep a changed table.
    fn transactional_ddl(&self) -> bool {
        matches!(self.kind, "SQL Server" | "Postgres" | "openGauss" | "GaussDB" | "KingbaseES")
    }

    /// Counted on MySQL's kinds only (`one_by_one`). Elsewhere a migration is one text the driver runs as it
    /// will: on a kind that keeps a changed table and is not one of those (Oracle, CockroachDB), not known.
    fn ran(&self) -> Option<usize> {
        self.ran
    }

    fn again(&self) -> Result<Box<dyn Driver>, String> {
        Odbc::open(&self.address.0, &self.address.1, Instant::now() + super::CONNECTING).map(|d| Box::new(d) as Box<dyn Driver>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_postgres_older_than_10_is_told_by_its_version_text() {
        assert_eq!(too_old("PostgreSQL 9.6.24 on x86_64-pc-linux-musl, compiled by gcc"), Some("9.6.24"));
        assert_eq!(too_old("PostgreSQL 10.23 on aarch64-unknown-linux-musl"), None);
        assert_eq!(too_old("PostgreSQL 18.1 (Debian 18.1-1.pgdg13+2) on aarch64-unknown-linux-gnu"), None);
        assert_eq!(too_old("CockroachDB CCL v24.1.0"), None);
    }

    #[test]
    fn passwords_are_found_however_the_string_writes_them() {
        assert_eq!(secrets("Driver={X};Server=db;UID=u;PWD=marker-1;Database=d"), ["marker-1"]);
        assert_eq!(secrets("DSN=shop;password={a;b}}c};Encrypt=yes"), ["a;b}}c", "a;b}c"]);
        assert_eq!(secrets("DSN=shop; Pwd = s3 "), [" s3 "]);
        assert!(secrets("DSN=shop;UID=u").is_empty());
        assert_eq!(secrets("DSN=shop;;PWD=p1"), ["p1"]);
        assert_eq!(secrets("DSN=shop;Encrypt;PWD=p2"), ["p2"]);
        assert_eq!(secrets("DSN=shop;PWD= {p;3}"), ["p;3"]);
        assert_eq!(secrets("DSN=shop;Auth_AccessToken=tk-4;UseKeyring=yes;Port=5432;SSLMode=verify-full"), ["tk-4", "verify-full"]);
        assert!(secrets("Driver={X};Server=db;Database=d;UID=u;Encrypt=yes").is_empty());
        let found = secrets("DSN=shop;password={a;b}}c};Encrypt=yes");
        let said = clean("[unixODBC][Driver][SQL Server]Login failed: a;b}c and marker-1, as written a;b}}c", &[found, vec!["marker-1".into()]].concat());
        assert_eq!(said, "Login failed: *** and ***, as written ***");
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
        assert_eq!(
            names("CREATE INDEX _hc_history_row ON _hc_history(app_table) -- a_hc_b \"_hc_x\"", Dbms::Oracle),
            "CREATE INDEX \"_hc_history_row\" ON \"_hc_history\"(app_table) -- a_hc_b \"_hc_x\""
        );
        assert_eq!(named(Dbms::Postgres, "PostgreSQL", "PostgreSQL 15.2-YB-2.25.0.0 on x86_64"), "YugabyteDB");
        assert_eq!(named(Dbms::Postgres, "PostgreSQL", "PostgreSQL 18.1 on aarch64"), "Postgres");
        assert_eq!(named(Dbms::Mysql, "MySQL", "8.0.11-TiDB-v8.5.1 TiDB Server (Apache License 2.0)"), "TiDB");
        assert_eq!(named(Dbms::Other, "KingbaseES", ""), "KingbaseES");
        assert_eq!(named(Dbms::Other, "DM8", ""), "DM8");
        assert_eq!(named(Dbms::Other, " ", ""), "ODBC");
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
        assert!(writes("SELECT * INTO copy FROM t"));
        assert!(writes("SELECT 1 UPDATE t SET a = 1"));
        // Words that end a transaction or change the connection, wherever they stand, outside strings and comments.
        for (text, dbms, word) in [
            ("SELECT 1 COMMIT", Dbms::SqlServer, Some("commit")),
            ("SELECT 1 /* a */ SET IMPLICIT_TRANSACTIONS OFF", Dbms::SqlServer, Some("set")),
            ("SELECT 1; SET @@implicit_transactions = 0", Dbms::Mysql, Some("implicit_transactions")),
            ("SELECT 1 SET NOCOUNT ON", Dbms::SqlServer, Some("set")),
            ("SELECT 1 EXEC('x')", Dbms::SqlServer, Some("exec")),
            ("UPDATE t SET a = 1, b.c = 2 WHERE d = 'commit'", Dbms::SqlServer, None),
            ("UPDATE t SET [commit] = 1 -- rollback", Dbms::SqlServer, None),
            ("SELECT 'it\\'s; commit' FROM t", Dbms::Mysql, None),
            ("SELECT 1; SET autocommit = 1", Dbms::Mysql, Some("autocommit")),
            ("SELECT \"commit\", $$ rollback $$ FROM t", Dbms::Postgres, None),
            ("SELECT 1; START TRANSACTION", Dbms::Postgres, Some("start")),
            ("SELECT start, release FROM t", Dbms::Oracle, None),
            // ODBC's call escape, which the driver turns into a call of a procedure that may commit.
            ("SELECT 1 {call place(1)}", Dbms::SqlServer, Some("call")),
            ("{?= call f(1)}", Dbms::Postgres, Some("call")),
            ("SELECT 1; { CALL p }", Dbms::Mysql, Some("call")),
            ("SELECT call, '{call p}' FROM t", Dbms::Mysql, None),
        ] {
            assert_eq!(controls(text, dbms).as_deref(), word, "{text}");
        }
        // A script's statements for MySQL's kinds, a routine's body whole.
        let script = "CREATE TABLE a(x INT); -- one; two\nCREATE TRIGGER t BEFORE INSERT ON a FOR EACH ROW BEGIN IF NEW.x < 0 THEN SET NEW.x = 0; END IF; \
                      SET NEW.x = CASE WHEN NEW.x > 9 THEN 9 ELSE NEW.x END; END;\nINSERT INTO a VALUES (';')";
        let got = statements(script);
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(got[1].starts_with("-- one; two\nCREATE TRIGGER") && got[1].ends_with("END"), "{got:?}");
        assert_eq!(got[2], "INSERT INTO a VALUES (';')");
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
