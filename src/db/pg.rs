//! The Postgres engine behind `db::Connection`.
//!
//! - The driver (the synchronous `postgres` crate) blocks on a runtime of its own, which panics when called from
//!   inside another runtime, and request handlers are. So each connection has a thread that owns the driver's
//!   client; statements go to it over a channel and the caller waits for the reply, as it waits for SQLite.
//! - Parameters are written into the SQL as literals (`inline`): Postgres types a parameter from its context and
//!   refuses a value of another type, where SQLite takes anything. `inline` is the SQL-injection boundary.
//! - Statements go by the simple query protocol, so every result value comes back as text; `db::Row` converts.
//! - A reader (`again`) is one more connection to the same database on which a transaction is read-only, and its
//!   view (`view`) is one such transaction held open: REPEATABLE READ, so all of it sees one state of the database.
//! - TLS as the address's `sslmode` says, the way libpq reads it (`tls`); every connection is opened by `connect`.

use super::{tls, Error, Result, Value};
use postgres::SimpleQueryMessage;
use std::borrow::Cow;
use std::cell::Cell;
use std::fmt::Write;
use std::sync::mpsc;

/// The functions SQLite has and Postgres lacks, as far as this project's SQL uses them.
const COMPAT: &str = include_str!("compat.sql");

/// What every session needs before `inline` is safe: a backslash in a string is a backslash, and text is UTF-8.
const SESSION: &str = "SET standard_conforming_strings = on; SET client_encoding = 'UTF8';";

pub fn is_url(target: &str) -> bool {
    target.starts_with("postgres://") || target.starts_with("postgresql://")
}

/// What one trip to the server brought back.
#[derive(Default)]
pub struct Reply {
    pub names: Vec<String>,
    /// The rows of the last statement that returned any, each value in its text form.
    pub rows: Vec<Vec<Option<String>>>,
    /// How many rows each statement changed or returned, in order.
    pub counts: Vec<u64>,
}

/// A reader's view of the database.
#[derive(Clone, Copy, PartialEq)]
enum View {
    /// None: each statement sees what is committed when it runs.
    Off,
    /// Asked for: it begins with the next statement, in the same trip to the server.
    Wanted,
    Open,
}

/// How a view begins: a transaction that only reads, and a savepoint a failed statement is undone to.
const BEGIN_VIEW: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SAVEPOINT hc_view;";

pub struct Client {
    /// Where the database is, for people: `host/database`, the port after the host when it is not the usual one.
    /// The user and the password are not in it.
    pub place: String,
    /// What opening one more connection here takes (`again`): the address, password and all, which is why it is
    /// never shown, and the schema when it is not the database's usual one.
    url: String,
    schema: Option<String>,
    /// It only reads: asked to write, it says so loudly (`super::refused`).
    reader: bool,
    view: Cell<View>,
    /// Statements sent without waiting for their answer (`end_view`): those answers are read before the next.
    unread: Cell<usize>,
    /// One of them failed: a transaction may still be open, or the server is gone.
    broken: Cell<bool>,
    // An `Option` so dropping can hang up before it waits for the thread.
    jobs: Option<mpsc::Sender<String>>,
    replies: mpsc::Receiver<Result<Reply>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

fn closed() -> Error {
    Error::Other("the Postgres connection is closed".into())
}

impl Client {
    /// The database at `url`, with SQLite's functions defined in its current schema.
    pub fn open(url: &str) -> Result<Client> {
        // Two servers starting at once would otherwise both replace the same functions.
        Client::connect(url, format!("{SESSION} BEGIN; SELECT pg_advisory_xact_lock(4200); {COMPAT}; COMMIT;"), None)
    }

    /// A schema of its own on the server at `url`, dropped when the connection closes.
    pub fn open_scratch(url: &str) -> Result<Client> {
        let schema = format!("t_{:016x}", rand::random::<u64>());
        let mut client = Client::connect(url, format!("{SESSION} CREATE SCHEMA {schema}; SET search_path = {schema}; {COMPAT}"), Some(format!("DROP SCHEMA {schema} CASCADE")))?;
        client.schema = Some(schema);
        Ok(client)
    }

    /// The schema `schema` of the database at `url`, made when it is not there, and nothing else of the database:
    /// where a copy of the data is rehearsed on. Whoever made it drops it. The name goes into SQL as it is.
    pub fn open_schema(url: &str, schema: &str) -> Result<Client> {
        let mut client = Client::connect(url, format!("{SESSION} CREATE SCHEMA IF NOT EXISTS {schema}; SET search_path = {schema}; {COMPAT}"), None)?;
        client.schema = Some(schema.to_string());
        Ok(client)
    }

    /// How one more connection to the same database (and schema) is opened, for reading only: a transaction on
    /// it is read-only unless it says otherwise, and nothing here says otherwise.
    pub fn again(&self) -> impl Fn() -> Result<Client> + Send + Sync {
        let (url, schema) = (self.url.clone(), self.schema.clone());
        move || {
            let path = schema.as_ref().map(|s| format!("SET search_path = {s};")).unwrap_or_default();
            let mut client = Client::connect(&url, format!("{SESSION} {path} SET default_transaction_read_only = on;"), None)?;
            // So that one more opened from it is on the same schema too.
            (client.reader, client.schema) = (true, schema.clone());
            Ok(client)
        }
    }

    fn connect(url: &str, first: String, last: Option<String>) -> Result<Client> {
        let (jobs, inbox) = mpsc::channel::<String>();
        let (outbox, replies) = mpsc::channel();
        let (config, tls) = tls::read(url)?;
        let (place, kept) = (place(&config), url.to_string());
        let work = move || {
            let opened = match tls {
                Some(tls) => config.connect(tls),
                None => config.connect(postgres::NoTls),
            };
            let mut pg = match opened {
                Ok(pg) => pg,
                Err(e) => return drop(outbox.send(Err(tls::said(&e).unwrap_or_else(|| wrap(e))))),
            };
            let _ = outbox.send(run(&mut pg, &first));
            for sql in inbox {
                if outbox.send(run(&mut pg, &sql)).is_err() {
                    break;
                }
            }
            if let Some(sql) = last {
                let _ = pg.batch_execute(&sql);
            }
        };
        let worker = std::thread::Builder::new().name("postgres".into()).spawn(work).map_err(|e| Error::Other(e.to_string()))?;
        let client = Client { place, url: kept, schema: None, reader: false, view: Cell::new(View::Off), unread: Cell::new(0), broken: Cell::new(false), jobs: Some(jobs), replies, worker: Some(worker) };
        client.replies.recv().map_err(|_| closed())??;
        Ok(client)
    }

    fn send(&self, sql: &str) -> Result<()> {
        self.jobs.as_ref().and_then(|jobs| jobs.send(sql.to_string()).ok()).ok_or_else(closed)
    }

    /// Runs SQL that is already Postgres's, as it is.
    pub fn run(&self, sql: &str) -> Result<Reply> {
        self.send(sql)?;
        // Answers come in the order the statements went.
        for _ in 0..self.unread.replace(0) {
            if !matches!(self.replies.recv(), Ok(Ok(_))) {
                self.broken.set(true);
            }
        }
        self.replies.recv().map_err(|_| closed())?
    }

    /// Runs the project's SQL: its types translated, its parameters written in.
    pub fn query(&self, sql: &str, values: &[Value]) -> Result<Reply> {
        let text = inline(&translate(sql), values)?;
        let done = match self.view.get() {
            View::Off => self.run(&text),
            // The view's first statement: the view begins in the same trip.
            View::Wanted => {
                self.view.set(View::Open);
                match self.run(&format!("{BEGIN_VIEW}\n{text}")) {
                    Ok(mut reply) => {
                        // Not the two statements that began it.
                        reply.counts.drain(..reply.counts.len().min(2));
                        Ok(reply)
                    }
                    Err(e) => {
                        // What failed is undone, and the view goes on. Text Postgres could not read at all began
                        // nothing: then the view begins now.
                        if self.run("ROLLBACK TO hc_view").is_err() {
                            let _ = self.run(BEGIN_VIEW);
                        }
                        Err(e)
                    }
                }
            }
            // A statement that fails would spoil the whole transaction: it is undone alone, as SQLite undoes it.
            View::Open => self.run(&text).inspect_err(|_| drop(self.run("ROLLBACK TO hc_view"))),
        };
        match done {
            Err(e) if self.reader && e.to_string().contains("read-only transaction") => Err(super::refused(sql, e)),
            done => done,
        }
    }

    /// A reader's view begins with the next statement: from then until `end_view`, every statement sees the
    /// database as that one found it.
    pub fn view(&self) {
        self.view.set(View::Wanted);
    }

    /// Ends the view, without waiting for the server to say so: whatever is asked next is answered after it. A
    /// failure means the connection is of no more use; that an earlier view did not end is only known here.
    pub fn end_view(&self) -> Result<()> {
        if self.view.replace(View::Off) == View::Open {
            self.send("ROLLBACK")?;
            self.unread.set(self.unread.get() + 1);
        }
        match self.broken.get() {
            true => Err(closed()),
            false => Ok(()),
        }
    }
}

fn place(config: &postgres::Config) -> String {
    let host = match config.get_hosts().first() {
        Some(postgres::config::Host::Tcp(name)) => name.clone(),
        // A socket on this machine.
        _ => "localhost".into(),
    };
    let port = config.get_ports().first().filter(|p| **p != 5432).map(|p| format!(":{p}")).unwrap_or_default();
    // Postgres takes the user's name for a database that is not named.
    format!("{host}{port}/{}", config.get_dbname().or(config.get_user()).unwrap_or_default())
}

impl Drop for Client {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(pg: &mut postgres::Client, sql: &str) -> Result<Reply> {
    let mut reply = Reply::default();
    for message in pg.simple_query(sql).map_err(wrap)? {
        match message {
            SimpleQueryMessage::RowDescription(columns) => {
                reply.names = columns.iter().map(|c| c.name().to_string()).collect();
                reply.rows.clear();
            }
            SimpleQueryMessage::Row(row) => {
                let value = |i| row.try_get(i).map(|v| v.map(String::from)).map_err(wrap);
                reply.rows.push((0..row.len()).map(value).collect::<Result<_>>()?);
            }
            SimpleQueryMessage::CommandComplete(n) => reply.counts.push(n),
            _ => {}
        }
    }
    Ok(reply)
}

fn wrap(e: postgres::Error) -> Error {
    match e.as_db_error() {
        // Class 23: integrity constraint violation.
        Some(db) if db.code().code().starts_with("23") => Error::Constraint(db.message().to_string()),
        Some(db) => Error::Other(db.message().to_string()),
        // Not from the server (it could not be reached, say): the driver's sentence, then the reason under it.
        None => Error::Other(std::error::Error::source(&e).map_or_else(|| e.to_string(), |cause| format!("{e}: {cause}"))),
    }
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// Splits SQL into the stretches a rewrite may read (`true`) and the strings, quoted names, dollar-quoted bodies
/// and comments it must copy untouched, as Postgres's own lexer would find them. Something left unclosed runs to
/// the end, so nothing after it is ever rewritten.
fn pieces(sql: &str) -> Vec<(bool, &str)> {
    let b = sql.as_bytes();
    // Where the quoted run opening at `from` ends, with `''` (or `""`) standing for the quote itself.
    let quoted = |from: usize, quote: u8, backslash: bool| {
        let mut i = from + 1;
        while i < b.len() {
            if backslash && b[i] == b'\\' {
                i += 2;
            } else if b[i] != quote {
                i += 1;
            } else if b.get(i + 1) == Some(&quote) {
                i += 2;
            } else {
                return i + 1;
            }
        }
        b.len()
    };
    // Whether the code character before `at` belongs to a name, so that what follows cannot begin a token.
    let in_name = |start: usize, at: usize| at > start && (is_word(b[at - 1]) || b[at - 1] == b'$');
    let (mut out, mut start, mut i) = (vec![], 0, 0);
    while i < b.len() {
        let end = match b[i] {
            // `E'…'` is the one string where a backslash escapes the next character.
            b'\'' => quoted(i, b'\'', i > start && (b[i - 1] | 0x20) == b'e' && !in_name(start, i - 1)),
            b'"' => quoted(i, b'"', false),
            b'-' if b.get(i + 1) == Some(&b'-') => sql[i..].find(['\n', '\r']).map_or(b.len(), |n| i + n),
            b'/' if b.get(i + 1) == Some(&b'*') => {
                // Postgres nests block comments.
                let (mut depth, mut j) = (1, i + 2);
                while depth > 0 && j < b.len() {
                    match &b[j..(j + 2).min(b.len())] {
                        b"/*" => (depth, j) = (depth + 1, j + 2),
                        b"*/" => (depth, j) = (depth - 1, j + 2),
                        _ => j += 1,
                    }
                }
                j
            }
            // `$tag$ … $tag$`; a `$` inside a name, or before a digit, is not one.
            b'$' if !in_name(start, i) => {
                let tag = b[i + 1..].iter().take_while(|c| is_word(**c)).count();
                if b.get(i + 1 + tag) != Some(&b'$') || b[i + 1].is_ascii_digit() {
                    i += 1;
                    continue;
                }
                let open = &sql[i..i + tag + 2];
                sql[i + open.len()..].find(open).map_or(b.len(), |n| i + n + 2 * open.len())
            }
            _ => {
                i += 1;
                continue;
            }
        };
        let end = end.min(b.len());
        if start < i {
            out.push((true, &sql[start..i]));
        }
        out.push((false, &sql[i..end]));
        (start, i) = (end, end);
    }
    if start < b.len() {
        out.push((true, &sql[start..]));
    }
    out
}

/// `sql` with every `?N` and bare `?` replaced by the literal for its value. Text is quoted with `'` doubled, which
/// is the whole of quoting once `SESSION` has been set; a NUL, which Postgres cannot store, is refused.
pub fn inline(sql: &str, values: &[Value]) -> Result<String> {
    let mut out = String::with_capacity(sql.len() + 16 * values.len());
    let mut highest = 0;
    for (code, text) in pieces(sql) {
        if !code {
            out.push_str(text);
            continue;
        }
        let mut parts = text.split('?');
        out.push_str(parts.next().unwrap_or_default());
        for part in parts {
            let digits = part.bytes().take_while(u8::is_ascii_digit).count();
            // A bare `?` is the one after the highest so far, as in SQLite.
            let n = if digits == 0 { highest + 1 } else { part[..digits].parse::<usize>().map_err(|_| Error::Other(format!("bad parameter ?{}", &part[..digits])))? };
            let value = n.checked_sub(1).and_then(|i| values.get(i)).ok_or_else(|| wrong_count(values.len(), n))?;
            highest = highest.max(n);
            // Spaces, so the literal is a token of its own whatever stands beside it (`E?1` must not become `E'…'`).
            out.push(' ');
            literal(value, &mut out)?;
            out.push(' ');
            out.push_str(&part[digits..]);
        }
    }
    if highest != values.len() {
        return Err(wrong_count(values.len(), highest));
    }
    Ok(out)
}

fn wrong_count(got: usize, needed: usize) -> Error {
    Error::Other(format!("Wrong number of parameters passed to query. Got {got}, needed {needed}"))
}

fn literal(value: &Value, out: &mut String) -> Result<()> {
    let _ = match value {
        Value::Null => write!(out, "NULL"),
        // In brackets: `a-?1` must not become `a--5`, a comment.
        Value::Integer(n) if *n < 0 => write!(out, "({n})"),
        Value::Integer(n) => write!(out, "{n}"),
        // Quoted, so NaN and the infinities can be said, and typed, so it is a float as SQLite's REAL is.
        Value::Real(n) => write!(out, "'{n:e}'::float8"),
        Value::Text(t) if t.contains('\0') => return Err(Error::Other("text with a NUL character cannot be stored in Postgres".into())),
        Value::Text(t) => write!(out, "'{}'", t.replace('\'', "''")),
        Value::Blob(b) => write!(out, "'\\x{}'::bytea", hex::encode(b)),
    };
    Ok(())
}

/// SQLite's column types as Postgres spells them, in `CREATE TABLE` and `ALTER TABLE` statements only: an
/// `INTEGER PRIMARY KEY` numbers its own rows, `INTEGER` holds 64 bits, `REAL` is a double, `BLOB` is bytes, and
/// `TEXT` sorts and compares byte by byte (`COLLATE "C"`), as SQLite's does, whatever the database's own order.
pub fn translate(sql: &str) -> Cow<'_, str> {
    // Most SQL does not say TABLE at all.
    if !sql.as_bytes().windows(5).any(|w| w.eq_ignore_ascii_case(b"TABLE")) {
        return Cow::Borrowed(sql);
    }
    // `rest` after these words, if it begins with them.
    fn after<'a>(mut rest: &'a str, words: &[&str]) -> Option<&'a str> {
        for word in words {
            rest = rest.trim_start();
            let n = rest.bytes().take_while(|b| is_word(*b)).count();
            if !rest[..n].eq_ignore_ascii_case(word) {
                return None;
            }
            rest = &rest[n..];
        }
        Some(rest)
    }
    let mut out = String::with_capacity(sql.len() + 64);
    // Words seen in the current statement, whether it began CREATE or ALTER, and whether it is about a table.
    let (mut seen, mut begins, mut table) = (0, false, false);
    // Whether a column's name comes next (after `(`, `,` or COLUMN), and whether the word just before this one,
    // with nothing but spaces between, was such a name: then this word is its type.
    let (mut naming, mut named) = (false, false);
    for (code, text) in pieces(sql) {
        if !code {
            out.push_str(text);
            // A quoted name is a name like any other; a string or a comment is not one.
            (named, naming) = (naming && text.starts_with('"'), false);
            continue;
        }
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            let n = rest.bytes().take_while(|b| is_word(*b)).count();
            if n == 0 {
                if c == ';' {
                    (seen, begins, table) = (0, false, false);
                }
                naming = c == '(' || c == ',' || (naming && c.is_whitespace());
                named &= c.is_whitespace();
                out.push(c);
                rest = &rest[c.len_utf8()..];
                continue;
            }
            let word = &rest[..n];
            rest = &rest[n..];
            seen += 1;
            begins |= seen == 1 && (word.eq_ignore_ascii_case("CREATE") || word.eq_ignore_ascii_case("ALTER"));
            // The third word, for `CREATE TEMP TABLE`.
            table |= begins && seen <= 3 && word.eq_ignore_ascii_case("TABLE");
            match word.to_ascii_uppercase().as_str() {
                "INTEGER" if table => match after(rest, &["PRIMARY", "KEY"]) {
                    Some(tail) => {
                        out.push_str("BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY");
                        rest = after(tail, &["AUTOINCREMENT"]).unwrap_or(tail);
                    }
                    None => out.push_str("BIGINT"),
                },
                "REAL" if table => out.push_str("DOUBLE PRECISION"),
                "BLOB" if table => out.push_str("BYTEA"),
                // After a column's name only: a column may itself be called `text`.
                "TEXT" if table && named => out.push_str("TEXT COLLATE \"C\""),
                _ => out.push_str(word),
            }
            (named, naming) = (naming, word.eq_ignore_ascii_case("COLUMN"));
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sql(sql: &str, values: &[Value]) -> String {
        inline(sql, values).unwrap()
    }

    fn text(t: &str) -> Value {
        Value::Text(t.into())
    }

    #[test]
    fn each_kind_of_value_has_its_literal() {
        let values = [Value::Null, Value::Integer(7), Value::Integer(-7), Value::Real(1.5), text("a"), Value::Blob(vec![0, 255])];
        assert_eq!(sql("VALUES (?1,?2,?3,?4,?5,?6)", &values), r"VALUES ( NULL , 7 , (-7) , '1.5e0'::float8 , 'a' , '\x00ff'::bytea )");
        assert_eq!(sql("SELECT ?", &[Value::Integer(i64::MIN)]), "SELECT  (-9223372036854775808) ");
        for (n, said) in [(f64::NAN, "'NaN'::float8"), (f64::INFINITY, "'inf'::float8"), (f64::NEG_INFINITY, "'-inf'::float8"), (-0.25, "'-2.5e-1'::float8"), (1e300, "'1e300'::float8")] {
            assert_eq!(sql("?", &[Value::Real(n)]).trim(), said);
        }
        // A negative number after a minus is not a comment.
        assert_eq!(sql("SELECT 1-?1", &[Value::Integer(-1)]), "SELECT 1- (-1) ");
    }

    #[test]
    fn text_cannot_leave_its_quotes() {
        for (value, said) in [
            ("it's", "'it''s'"),
            ("'", "''''"),
            ("''", "''''''"),
            ("'; DROP TABLE t; --", "'''; DROP TABLE t; --'"),
            // A backslash is a backslash: it does not hide the quote after it.
            (r"\", r"'\'"),
            (r"\'; DROP TABLE t; --", r"'\''; DROP TABLE t; --'"),
            ("a\nb\t\r", "'a\nb\t\r'"),
            ("?1 ?2 $1 $$ /* -- \"", "'?1 ?2 $1 $$ /* -- \"'"),
            ("陶瓷'杯", "'陶瓷''杯'"),
            ("", "''"),
        ] {
            assert_eq!(sql("?1", &[text(value)]).trim(), said, "{value:?}");
        }
        // A value is written once, as it is: a placeholder inside one is not filled in turn.
        assert_eq!(sql("SELECT ?1, ?2", &[text("?2"), text("x")]), "SELECT  '?2' ,  'x' ");
        assert!(inline("SELECT ?1", &[text("a\0b")]).is_err());
        // Whatever stands beside the placeholder, the literal is its own token: no `E'…'`, no `'a''b'`.
        assert_eq!(sql("SELECT E?1'x'", &[text(r"\'")]), r"SELECT E '\''' 'x'");
    }

    #[test]
    fn placeholders_are_found_only_in_code() {
        let one = [Value::Integer(1)];
        for kept in [
            "'?1 it''s ?'",
            "\"a?1\"",
            "-- ?1",
            "/* ?1 /* ? */ ?2 */",
            "$$ ?1 $$",
            "$body$ ?1 $$ ? $body$",
            // An escape string ends where Postgres ends it, not at the `\'` inside.
            r"E'\' ?1'",
            r"e'\\\' ?2'",
            "'unclosed ?1",
            "/* unclosed ?1",
            "$$ unclosed ?1",
        ] {
            let q = format!("SELECT ?1, {kept}");
            assert_eq!(sql(&q, &one), format!("SELECT  1 , {kept}"), "{kept}");
        }
        // After each of them, code again.
        assert_eq!(sql("SELECT 'a', ?1 -- c\n, ?2 /* c */, ?3, $$b$$, ?4", &[text("w"), text("x"), text("y"), text("z")]), "SELECT 'a',  'w'  -- c\n,  'x'  /* c */,  'y' , $$b$$,  'z' ");
        // A backslash in a plain string is not an escape, and `$1` or a `$` inside a name opens nothing.
        assert_eq!(sql(r"SELECT '\', ?1", &one), r"SELECT '\',  1 ");
        assert_eq!(sql("SELECT a$b$, ?1, 'x$b$'", &one), "SELECT a$b$,  1 , 'x$b$'");
        assert_eq!(sql("SELECT $1, ?1, $2", &one), "SELECT $1,  1 , $2");
        // `e` at the end of a name does not make the string after it an escape string.
        assert_eq!(sql(r"SELECT name'\', ?1", &one), r"SELECT name'\',  1 ");
    }

    #[test]
    fn placeholders_are_numbered_as_sqlite_numbers_them() {
        let abc = [text("a"), text("b"), text("c")];
        assert_eq!(sql("?, ?, ?", &abc), " 'a' ,  'b' ,  'c' ");
        assert_eq!(sql("?3, ?1, ?2, ?1", &abc), " 'c' ,  'a' ,  'b' ,  'a' ");
        assert_eq!(sql("?2, ?, ?1", &abc), " 'b' ,  'c' ,  'a' ");
        let mut ten = vec![Value::Integer(0); 9];
        ten.push(text("ten"));
        assert_eq!(sql("SELECT ?10, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9", &ten), "SELECT  'ten' ,  0 ,  0 ,  0 ,  0 ,  0 ,  0 ,  0 ,  0 ,  0 ");
        for (q, values) in [("?1, ?2", &abc[..1]), ("?1", &abc[..2]), ("?0", &abc[..1]), ("?", &abc[..0]), ("SELECT 1", &abc[..1]), ("?99999999999999999999", &abc[..1])] {
            assert!(inline(q, values).is_err(), "{q}");
        }
        assert_eq!(sql("SELECT 1", &[]), "SELECT 1");
    }

    #[test]
    fn column_types_are_translated_in_table_statements_only() {
        assert_eq!(
            translate("CREATE TABLE IF NOT EXISTS t(id INTEGER PRIMARY KEY AUTOINCREMENT, n integer NOT NULL DEFAULT 0, score REAL, raw BLOB, note TEXT DEFAULT 'an INTEGER, a REAL');"),
            "CREATE TABLE IF NOT EXISTS t(id BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, n BIGINT NOT NULL DEFAULT 0, score DOUBLE PRECISION, raw BYTEA, note TEXT COLLATE \"C\" DEFAULT 'an INTEGER, a REAL');"
        );
        // A column called `text` keeps its name; its type, and one added later, are told how to compare.
        assert_eq!(translate("CREATE TABLE o(event TEXT NOT NULL, text TEXT, n INTEGER)"), "CREATE TABLE o(event TEXT COLLATE \"C\" NOT NULL, text TEXT COLLATE \"C\", n BIGINT)");
        assert_eq!(translate("ALTER TABLE t ADD COLUMN text TEXT"), "ALTER TABLE t ADD COLUMN text TEXT COLLATE \"C\"");
        assert_eq!(translate("CREATE TABLE t(\"a b\" TEXT, c TEXT DEFAULT 'TEXT', d INTEGER CHECK(CAST(d AS TEXT) <> ''))"), "CREATE TABLE t(\"a b\" TEXT COLLATE \"C\", c TEXT COLLATE \"C\" DEFAULT 'TEXT', d BIGINT CHECK(CAST(d AS TEXT) <> ''))");
        assert_eq!(translate("create temp table n(id INTEGER  PRIMARY\n KEY CHECK(id = 1))"), "create temp table n(id BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY CHECK(id = 1))");
        assert_eq!(translate("SELECT 1; ALTER TABLE t ADD COLUMN owner INTEGER; SELECT CAST(x AS INTEGER)"), "SELECT 1; ALTER TABLE t ADD COLUMN owner BIGINT; SELECT CAST(x AS INTEGER)");
        for same in ["SELECT CAST(x AS REAL) FROM t", "CREATE INDEX i ON t(CAST(x AS INTEGER))", "INSERT INTO t VALUES ('CREATE TABLE x(a INTEGER)')", "CREATE TABLE t(\"INTEGER\" BOOLEAN, integers DATE)"] {
            assert_eq!(translate(same), same);
        }
    }
}
