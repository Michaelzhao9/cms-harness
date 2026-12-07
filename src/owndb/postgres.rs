//! A system's own database on a Postgres server: what a `postgres://` (or `postgresql://`) address names.
//!
//! - The driver (the synchronous `postgres` crate) blocks on a runtime of its own, which panics inside another
//!   runtime, and request handlers are one. So each connection has a thread that owns the driver's client;
//!   statements go to it over a channel and the caller waits for the answer, as it waits for SQLite. While it
//!   waits it watches the run's clock: a statement still going at the deadline is cancelled on the server.
//! - Each statement goes in one trip (`query_typed`): its values as text, which the server reads as whatever type
//!   the statement gives them, and SQLite's `?` and `?N` written as Postgres's `$N` (`numbered`). Rows come back
//!   in binary and are read here by type (`cell`): numbers and booleans as they are, everything else as its text.
//! - A run's transaction is REPEATABLE READ: one that comes to change a row another run changed since it began
//!   fails with a serialization failure instead of overwriting it, and is run again from the start once (`Ends::Stale`).
//! - Postgres ends a transaction's use at its first failed statement, so a failed statement ends the run.

use super::tls::{self, Tls};
use super::{Begin, Driver, Ends, Fail, Want};
use bytes::BytesMut;
use postgres::fallible_iterator::FallibleIterator;
use postgres::types::{to_sql_checked, Format, FromSql, IsNull, Kind, ToSql, Type};
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::error::Error as _;
use std::fmt::Write as _;
use std::sync::mpsc;
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce(&mut postgres::Client) + Send>;

pub struct Postgres {
    /// The connection's thread takes these in order; `None` once it is closed.
    jobs: Option<mpsc::Sender<Job>>,
    cancel: postgres::CancelToken,
    tls: Option<Tls>,
    /// How to reach the server on a connection of its own, and this connection's process there and when it began:
    /// to end it when it goes silent (`call`).
    me: (postgres::Config, i32, String),
    /// The system's, for counting its threads (`Live`).
    name: String,
    deadline: Option<Instant>,
    /// The next call changes a table's shape, builds an index or is a migration: `silent` does not cut it.
    shaping: bool,
    /// A transaction is open, as far as what was sent says.
    open: bool,
    /// The connection is of no more use: the server went, or a statement would not stop.
    broken: bool,
    /// The transaction's id as `written` found it, until the next statement: what `ticket` gives.
    named: Option<String>,
    /// Why the open transaction cannot be kept: the server failed one of the driver's own questions in it, which
    /// ends it there. Its commit keeps nothing and says so (`commit`).
    dead: Option<String>,
    /// The server's timeline as the connection was made (the first eight figures of its WAL file's name), put in
    /// each ticket: a transaction's id is asked after on that timeline only (`committed`). `None` where the
    /// server does not say (a standby, a service that keeps its WAL to itself): such tickets are asked by id alone.
    line: Option<String>,
}

/// How long a cancelled statement is given to say so before its connection is given up.
const GRACE: Duration = Duration::from_secs(2);

/// What a connection that does not answer any more is told as.
fn gone() -> Fail {
    Fail::run("和 Postgres 服务器的连接断了，这次运行的改动全部撤回了：请再试一次。")
}

/// What every connection is opened with. Keepalive after a minute quiet, as MySQL's: a server that vanished
/// without closing its connections is found out in minutes, not the driver's two hours, and the threads of the
/// connections given up on it stop counting against `owndb::THREADS`.
fn settings(config: &mut postgres::Config) {
    config.connect_timeout(super::CONNECTING).keepalives_idle(std::time::Duration::from_secs(60));
}

impl Postgres {
    /// The database at `url`, connected. A failure says what went wrong in words that hold nothing of the
    /// address, which has a password in it; the server's own words go to its log.
    /// Given up at `until` when the server does not answer.
    pub fn open(url: &str, name: &str, until: Instant) -> Result<Postgres, String> {
        let failed = |why: &str| format!("系统“{name}”的数据库（Postgres）连不上：{why}（数据库地址在服务器环境变量 {} 里）。", crate::appdata::env_key(name));
        let (mut config, tls) = tls::read(url).map_err(|e| {
            // A word of the address it could not read may be in it: not said even in the log, unless it is about TLS.
            if e.contains("ssl") {
                failed(&e)
            } else {
                eprintln!("system {name}: its Postgres address is not one the driver reads");
                failed("地址的写法 Postgres 读不懂")
            }
        })?;
        settings(&mut config);
        let config_kept = config.clone();
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (said, heard) = mpsc::channel();
        let tls_kept = tls.clone();
        let live = super::Live::new(name).map_err(|e| failed(&e))?;
        std::thread::Builder::new()
            .name("postgres".into())
            .spawn(move || {
                let _live = live;
                let opened = match tls {
                    Some(tls) => config.connect(tls),
                    None => config.connect(postgres::NoTls),
                };
                let mut pg = match opened {
                    Ok(pg) => pg,
                    Err(e) => return drop(said.send(Err(e))),
                };
                // The oldest server taken is the first with `txid_current_if_assigned` and `txid_status` (`xid`,
                // `committed`), asked as the connection is made, within its time.
                // With the server process the connection is, and when it began: one process number is another's later.
                let version = pg
                    .simple_query("SELECT current_setting('server_version_num'), current_setting('server_version'), pg_backend_pid()::text, (SELECT backend_start::text FROM pg_stat_activity WHERE pid = pg_backend_pid())")
                    .map(|said| {
                        said.into_iter().find_map(|m| match m {
                            postgres::SimpleQueryMessage::Row(r) => Some((
                                (r.get(0).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0), r.get(1).unwrap_or_default().to_string()),
                                (r.get(2).and_then(|n| n.parse::<i32>().ok()).unwrap_or(0), r.get(3).unwrap_or_default().to_string()),
                            )),
                            _ => None,
                        })
                    });
                let line = pg.simple_query("SELECT substr(pg_walfile_name(pg_current_wal_lsn()), 1, 8)").ok().and_then(|said| {
                    said.into_iter().find_map(|m| match m {
                        postgres::SimpleQueryMessage::Row(r) => r.get(0).map(String::from),
                        _ => None,
                    })
                });
                let _ = said.send(version.map(|v| {
                    let (v, me) = v.unwrap_or_default();
                    (pg.cancel_token(), v, line, me)
                }));
                for job in inbox {
                    job(&mut pg);
                }
            })
            .map_err(|e| failed(&e.to_string()))?;
        // The driver's own limit is on reaching the server; one that takes the connection and says nothing is not
        // waited for either, and the thread left with it ends when the server or the network lets it.
        let (cancel, line, (pid, began)) = match heard.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Ok((_, (number, version), _, _))) if number < 100_000 => return Err(failed(&format!("服务器是 Postgres {version}，harness 要 Postgres 10 或更新的版本"))),
            Ok(Ok((cancel, _, line, me))) => (cancel, line, me),
            Ok(Err(e)) => {
                eprintln!("system {name}: connecting to its Postgres database: {e}{}", e.source().map(|s| format!(": {s}")).unwrap_or_default());
                let why = tls::said(&e).unwrap_or_else(|| match e.code().map(|c| c.code()) {
                    Some("28P01" | "28000") => "服务器不认这个用户名或密码".into(),
                    Some("3D000") => "服务器上没有地址里的这个数据库".into(),
                    Some(_) => "服务器拒绝了连接".into(),
                    None if e.to_string().contains("timed out") => "等了 10 秒服务器也没有回应".into(),
                    None => "到不了服务器（地址或端口不对，或者服务器没开）".into(),
                });
                return Err(failed(&why));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(failed("服务器没有回应")),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(failed("连接的线程意外结束了")),
        };
        Ok(Postgres { jobs: Some(jobs), cancel, tls: tls_kept, me: (config_kept, pid, began), name: name.to_string(), deadline: None, shaping: false, open: false, broken: false, named: None, dead: None, line })
    }

    /// `f` on the connection's thread, waited for until the deadline; a statement still going then is cancelled.
    fn call<R: Send + 'static>(&mut self, f: impl FnOnce(&mut postgres::Client) -> R + Send + 'static) -> Result<R, Fail> {
        let shaping = std::mem::take(&mut self.shaping);
        let (answer, heard) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |pg| drop(answer.send(f(pg))));
        match self.jobs.as_ref().filter(|_| !self.broken).map(|jobs| jobs.send(job)) {
            Some(Ok(())) => {}
            _ => return Err(self.lost()),
        }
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
        // The server is asked to stop the statement, on a thread of its own: the driver's cancel blocks on a
        // runtime too. The statement's answer is then its failure (`57014`).
        // Counted with the connections (`Live`); past the most, not asked: the connection is given up all the same.
        // Given up for its silence, it is ended there too, even when its statement is over and only the answer was
        // lost: its transaction, open still, would hold what it holds until the server's own timeout. Only the
        // process that began when this connection did: its number may be another's since.
        let (cancel, tls, me) = (self.cancel.clone(), self.tls.clone(), quiet.then(|| self.me.clone()));
        if let Ok(live) = super::Live::new(&self.name) {
            std::thread::spawn(move || {
                let _live = live;
                match tls.clone() {
                    Some(tls) => drop(cancel.cancel_query(tls)),
                    None => drop(cancel.cancel_query(postgres::NoTls)),
                }
                if let Some((config, pid, began)) = me.filter(|m| m.1 != 0 && !m.2.is_empty()) {
                    let other = match tls {
                        Some(tls) => config.connect(tls),
                        None => config.connect(postgres::NoTls),
                    };
                    if let Ok(mut other) = other {
                        let _ = other.execute("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE pid = $1 AND backend_start::text = $2", &[&pid, &began]);
                    }
                }
            });
        }
        let answer = heard.recv_timeout(GRACE);
        // A cancel that reaches the server after the statement ended stops whatever the connection runs next:
        // it runs nothing more.
        self.broken = true;
        if quiet {
            return Err(Fail::run(super::SILENT_SAID));
        }
        answer.map_err(|_| {
            Fail::run("这次运行的时间用完了，正在做的那条 sql 停不下来，连接放弃了；这次运行的改动全部撤回了。")
        })
    }

    fn lost(&mut self) -> Fail {
        self.broken = true;
        gone()
    }

    /// The open transaction's id and the server process the connection is, and its timeline where known (`xid:pid:line`; `Some(None)`: it has no id
    /// yet, having written nothing: Postgres gives one at its first write); `None` when the server did not say.
    /// One the server failed has ended the transaction there: it cannot be kept (`dead`).
    fn xid(&mut self) -> Option<Option<String>> {
        self.named = None;
        if !self.open {
            return Some(None);
        }
        let got = self.call(|pg| pg.simple_query("SELECT txid_current_if_assigned()::text || ':' || pg_backend_pid()"));
        let line = self.line.as_ref().map(|l| format!(":{l}")).unwrap_or_default();
        match got {
            Ok(Ok(said)) => said.into_iter().find_map(|m| match m {
                postgres::SimpleQueryMessage::Row(r) => Some(r.get(0).map(|t| format!("{t}{line}"))),
                _ => None,
            }),
            Ok(Err(e)) => {
                let e = self.fail(e);
                self.dead = Some(e.said);
                None
            }
            Err(_) => None,
        }
    }

    /// Statements without values, by the simple protocol: the transaction's own, and migrations.
    fn simple(&mut self, text: &str) -> Result<(), Fail> {
        self.shaping |= super::shapes(text);
        let text = text.to_string();
        let done = self.call(move |pg| pg.batch_execute(&text))?;
        done.map_err(|e| self.fail(e))
    }

    fn fail(&mut self, e: postgres::Error) -> Fail {
        if e.is_closed() {
            return self.lost();
        }
        let Some(db) = e.as_db_error() else {
            // Not the server's answer: what state the connection is in is not known, and it is not used again.
            self.broken = true;
            return Fail::run(format!("sql 没有运行成功：{e}"));
        };
        match db.code().code() {
            // The server ended the connection (shut down, restarted) or it failed: not used again. Not `08P01`,
            // which is also what a statement sent with too few values gets, the connection fine.
            code if code != "08P01" && (code.starts_with("08") || code.starts_with("57P")) => self.lost(),
            // Not lost: what it read was changed by a run that kept its change first. Again from the start.
            "40001" => Fail { said: "系统自己的数据（Postgres）在这次运行读过以后被别的运行改了，这次运行的改动全部撤回了：请再试一次。".into(), ends: Ends::Stale },
            "40P01" => Fail { said: "这次运行和别的运行互相等着对方的锁（死锁），Postgres 撤回了这一次：请再试一次。".into(), ends: Ends::Stale },
            "57014" => Fail::run("这次运行的时间用完了，正在做的那条 sql 被停下了。"),
            // A wait for another's lock past `lock_timeout` (the harness's writes there set it), as MySQL's 1205.
            "55P03" => Fail::run("这次运行等别的运行占着的数据等得太久，Postgres 不再等了，这次运行的改动全部撤回了：请再试一次。"),
            "25006" => Fail::statement("这里只能查询，不能改数据。"),
            _ => {
                let more = [db.detail(), db.hint()].into_iter().flatten().collect::<Vec<_>>().join(" ");
                let more = if more.is_empty() { String::new() } else { format!("（{more}）") };
                Fail::run(format!("sql 没有运行成功：{}{more}。在 Postgres 上一条 sql 出错，这次运行的改动就全部撤回。", db.message()))
            }
        }
    }
}

impl Drop for Postgres {
    /// The thread ends with the channel, after whatever it is doing; the server ends what was left open.
    fn drop(&mut self) {
        self.jobs = None;
    }
}

/// What a statement's value is sent as: its text, for the server to read as the type the statement wants.
#[derive(Debug)]
struct Param(Value);

impl ToSql for Param {
    fn to_sql(&self, _: &Type, out: &mut BytesMut) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match &self.0 {
            Value::Null => return Ok(IsNull::Yes),
            Value::String(s) => out.extend_from_slice(s.as_bytes()),
            Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
            other => out.extend_from_slice(other.to_string().as_bytes()),
        }
        Ok(IsNull::No)
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

/// A value as a row holds it, read by its type; `Err` for a type read nowhere here.
struct Cell(Value);

impl<'a> FromSql<'a> for Cell {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Cell, Box<dyn std::error::Error + Sync + Send>> {
        cell(ty, raw).map(Cell).ok_or_else(|| "unread".into())
    }

    fn from_sql_null(_: &Type) -> Result<Cell, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Cell(Value::Null))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

fn be<const N: usize>(raw: &[u8]) -> Option<[u8; N]> {
    raw.get(..N)?.try_into().ok()
}

/// A value of type `ty` in Postgres's binary form, as JSON: numbers and booleans as they are, text and JSON as
/// text, and a decimal, a time or a uuid as Postgres writes it as text.
fn cell(ty: &Type, raw: &[u8]) -> Option<Value> {
    let text = || Some(json!(std::str::from_utf8(raw).ok()?));
    Some(match *ty {
        Type::BOOL => json!(*raw.first()? != 0),
        Type::INT2 => json!(i16::from_be_bytes(be(raw)?)),
        Type::INT4 => json!(i32::from_be_bytes(be(raw)?)),
        Type::INT8 => json!(i64::from_be_bytes(be(raw)?)),
        Type::OID => json!(u32::from_be_bytes(be(raw)?)),
        Type::FLOAT4 => float(f32::from_be_bytes(be(raw)?) as f64),
        Type::FLOAT8 => float(f64::from_be_bytes(be(raw)?)),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN | Type::JSON | Type::XML | Type::CHAR => text()?,
        // A version byte, then the text.
        Type::JSONB => json!(std::str::from_utf8(raw.get(1..)?).ok()?),
        Type::NUMERIC => json!(numeric(raw)?),
        Type::DATE => json!(match i32::from_be_bytes(be(raw)?) {
            i32::MAX => "infinity".into(),
            i32::MIN => "-infinity".into(),
            days => date(days as i64),
        }),
        Type::TIMESTAMP | Type::TIMESTAMPTZ => json!(match i64::from_be_bytes(be(raw)?) {
            i64::MAX => "infinity".into(),
            i64::MIN => "-infinity".into(),
            // The server sends a time with a zone as UTC.
            micros => format!("{} {}{}", date(micros.div_euclid(DAY)), clock(micros.rem_euclid(DAY)), if *ty == Type::TIMESTAMPTZ { "+00" } else { "" }),
        }),
        Type::TIME => json!(clock(i64::from_be_bytes(be(raw)?))),
        Type::UUID => {
            let h = hex::encode(raw.get(..16)?);
            json!(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
        }
        _ => match ty.kind() {
            Kind::Enum(_) => text()?,
            Kind::Domain(inner) => cell(inner, raw)?,
            _ if ty.name() == "citext" => text()?,
            _ => return None,
        },
    })
}

fn float(f: f64) -> Value {
    serde_json::Number::from_f64(f).map_or_else(|| json!(f.to_string()), Value::Number)
}

const DAY: i64 = 86_400_000_000;

/// Days from 2000-01-01, Postgres's day 0, as `YYYY-MM-DD` (a year from 1 on: as far back as anyone writes).
fn date(days: i64) -> String {
    // Days from 0000-03-01, by 400-year eras (Howard Hinnant's `civil_from_days`).
    let z = days + 10_957 + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + i64::from(m <= 2))
}

/// Microseconds from midnight as `HH:MM:SS`, and its fraction when there is one.
fn clock(micros: i64) -> String {
    let s = micros / 1_000_000;
    let mut out = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    if micros % 1_000_000 != 0 {
        let _ = write!(out, ".{:06}", micros % 1_000_000);
        out.truncate(out.trim_end_matches('0').len());
    }
    out
}

/// A `numeric` in its binary form (digits in base 10000) as Postgres writes it as text.
fn numeric(raw: &[u8]) -> Option<String> {
    let word = |i: usize| raw.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let (count, weight, sign, scale) = (word(0)? as usize, word(2)? as i16 as i64, word(4)?, word(6)? as usize);
    match sign {
        0xC000 => return Some("NaN".into()),
        0xD000 => return Some("Infinity".into()),
        0xF000 => return Some("-Infinity".into()),
        _ => {}
    }
    let digits: Vec<u16> = (0..count).map(|i| word(8 + 2 * i)).collect::<Option<_>>()?;
    // The group `i` places after the first: the first has weight `weight`.
    let group = |i: i64| usize::try_from(i).ok().and_then(|i| digits.get(i)).copied().unwrap_or(0);
    let mut out = String::from(if sign == 0x4000 { "-" } else { "" });
    if weight < 0 {
        out.push('0');
    }
    for i in 0..=weight {
        let _ = if i == 0 { write!(out, "{}", group(i)) } else { write!(out, "{:04}", group(i)) };
    }
    if scale > 0 {
        let mut fraction = String::new();
        let mut i = weight + 1;
        while fraction.len() < scale {
            let _ = write!(fraction, "{:04}", group(i));
            i += 1;
        }
        fraction.truncate(scale);
        out = format!("{out}.{fraction}");
    }
    Some(out)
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
                if b.get(i + 1 + tag) != Some(&b'$') || b.get(i + 1).is_some_and(u8::is_ascii_digit) {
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

/// `text` with SQLite's placeholders (`?`, `?N`) written as Postgres's (`$N`), outside strings, quoted names and
/// comments. As it is when it already uses Postgres's own (`$1`): then a `?` is the JSON operator.
fn numbered(text: &str) -> Cow<'_, str> {
    let parts = pieces(text);
    let code = || parts.iter().filter(|(code, _)| *code).map(|(_, t)| t.as_bytes());
    let dollar = code().any(|t| t.windows(2).enumerate().any(|(i, w)| w[0] == b'$' && w[1].is_ascii_digit() && (i == 0 || !is_word(t[i - 1]))));
    if dollar || !code().any(|t| t.contains(&b'?')) {
        return Cow::Borrowed(text);
    }
    let (mut out, mut highest) = (String::with_capacity(text.len() + 8), 0);
    for (code, t) in &parts {
        if !code {
            out.push_str(t);
            continue;
        }
        let mut parts = t.split('?');
        out.push_str(parts.next().unwrap_or_default());
        for part in parts {
            let digits = part.bytes().take_while(u8::is_ascii_digit).count();
            // A bare `?` is the one after the highest so far, as SQLite numbers it.
            let n = if digits == 0 { highest + 1 } else { part[..digits].parse().unwrap_or(0) };
            highest = highest.max(n);
            let _ = write!(out, "${n}{}", &part[digits..]);
        }
    }
    Cow::Owned(out)
}

/// The words that begin each statement of `text`, in lower case, outside strings and comments.
fn openings(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut fresh = true;
    for (code, t) in pieces(text) {
        if !code {
            // A string or a quoted name begins its statement with no word of its own.
            fresh &= t.starts_with("--") || t.starts_with("/*");
            continue;
        }
        for (i, stretch) in t.split(';').enumerate() {
            fresh |= i > 0;
            let word: String = stretch.trim_start().chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            if fresh && !word.is_empty() {
                out.push(word.to_ascii_lowercase());
                fresh = false;
            } else if !stretch.trim().is_empty() {
                fresh = false;
            }
        }
    }
    out
}

/// The first statement in `text` that would end the run's transaction or change its connection for the runs
/// after it: those are the harness's to say, and the connection goes on to other runs.
pub(super) fn refused(text: &str) -> Option<String> {
    let words = openings(text);
    let lower = text.to_ascii_lowercase();
    words.into_iter().find(|w| {
        matches!(w.as_str(), "begin" | "start" | "commit" | "end" | "rollback" | "abort" | "savepoint" | "release" | "prepare" | "reset" | "discard" | "listen" | "unlisten" | "load")
            // `SET LOCAL` and `SET CONSTRAINTS` last as long as the transaction.
            || (w == "set" && !lower.split_whitespace().skip_while(|t| *t != "set").nth(1).is_some_and(|t| t == "local" || t == "constraints"))
    })
}

pub(super) fn refusal(word: &str) -> Fail {
    Fail::statement(format!(
        "这里不能写 {}：事务由 harness 开始和结束，连接还要给别的运行用（要改设置就写 SET LOCAL，只在这次运行里有效）。",
        word.to_ascii_uppercase()
    ))
}

/// Whether a statement that begins with `first` may change data: anything but a query.
fn writes(text: &str, first: Option<&str>) -> bool {
    match first {
        Some("select" | "values" | "show" | "explain" | "table") => false,
        Some("with") => {
            let lower = text.to_ascii_lowercase();
            ["insert", "update", "delete", "merge"].iter().any(|w| lower.contains(w))
        }
        _ => true,
    }
}

/// The parameter's type left for the server to decide, as it decides a literal's.
fn unspecified() -> Type {
    Type::new("unspecified".into(), 0, Kind::Pseudo, "pg_catalog".into())
}

impl Driver for Postgres {
    fn kind(&self) -> &'static str {
        "Postgres"
    }

    fn begin(&mut self, how: Begin) -> Result<(), Fail> {
        self.rollback();
        self.named = None;
        self.dead = None;
        self.simple(if how == Begin::ReadOnly { "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY" } else { "BEGIN ISOLATION LEVEL REPEATABLE READ" })?;
        self.open = true;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), Fail> {
        if let Some(why) = self.dead.take() {
            self.rollback();
            return Err(Fail::run(format!("Postgres 上这次运行的事务已经失败了，改动全部撤回了：{why}")));
        }
        // Never sent: the server ends what was left open, keeping nothing.
        if self.broken {
            self.open = false;
            return Err(gone());
        }
        // Postgres answers the COMMIT of a failed transaction with ROLLBACK, and the driver does not show which
        // it said: a statement before it in the same message fails instead, and the COMMIT is not run.
        let sent = self.call(|pg| pg.batch_execute("SELECT 1; COMMIT"));
        let said = match sent {
            Ok(Ok(())) => {
                self.open = false;
                return Ok(());
            }
            Ok(Err(e)) => self.fail(e),
            Err(e) => e,
        };
        // Sent, and the connection went (or would not stop) before the answer: kept or not, it cannot say.
        if self.broken {
            self.open = false;
            return Err(Fail { said: "提交发出去以后没有等到 Postgres 的回答".into(), ends: Ends::Unknown });
        }
        // The server answered no: the transaction is ended, and the connection fit for the next one.
        self.rollback();
        Err(Fail::run(said.said))
    }

    fn rollback(&mut self) {
        if std::mem::take(&mut self.open) && self.simple("ROLLBACK").is_err() {
            self.broken = true;
        }
    }

    fn in_transaction(&mut self) -> bool {
        self.open || self.broken
    }

    fn written(&mut self) -> Option<bool> {
        let id = self.xid();
        self.named = id.clone().flatten();
        id.map(|id| id.is_some())
    }

    fn ticket(&mut self, id: &str, run: Option<&str>) -> Option<String> {
        let named = match self.named.take() {
            Some(named) => Some(named),
            None => self.xid().flatten(),
        };
        // Postgres says itself whether a transaction was kept (`committed`). The row is for a run with the
        // harness's data to keep too, found by `appdata::settle` should the harness's half be lost.
        if let (Some(run), true) = (run, named.is_some()) {
            let (id, run) = (id.to_string(), run.to_string());
            match self.call(move |pg| pg.execute("INSERT INTO _hc_commits(id, run, at) VALUES ($1, $2, clock_timestamp())", &[&id, &run])) {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    let e = self.fail(e);
                    self.dead = Some(format!("提交之前要写的那一行没有写成（{}）", e.said));
                }
                Err(_) => self.dead = Some("提交之前要写的那一行没有写成".into()),
            }
        }
        named
    }

    fn committed(&mut self, ticket: &str) -> Option<bool> {
        let mut parts = ticket.splitn(3, ':');
        let (id, pid, line) = (parts.next()?.to_string(), parts.next()?.parse::<i32>().ok()?, parts.next().map(String::from));
        // A ticket's id is another transaction's on another timeline: a standby made primary gives out ids from
        // where it had got to, and the run's may never have reached it. Not known there, and nobody's session ended.
        if line.is_some() && line != self.line {
            return None;
        }
        let said = self.call(move |pg| {
            let said = pg.query_one("SELECT txid_status($1::text::bigint)", &[&id]).map(|r| r.get::<_, Option<String>>(0));
            // Not finished: the commit may not have reached the server, and the connection that sent it be open
            // there still, its transaction and its locks with it (a network that lost what was sent, not the
            // connection). It is ended by the process the ticket names, and only while that process holds the
            // ticket's transaction (its low 32 bits, as the server shows it): after a failover the number may be
            // another session's. Ended, the transaction ends one way or the other, and is asked after again.
            if matches!(&said, Ok(Some(s)) if s == "in progress") {
                let _ = pg.execute(
                    "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE pid = $1 AND backend_xid::text::bigint = $2::text::bigint % 4294967296",
                    &[&pid, &id],
                );
            }
            said
        });
        match said.ok()?.ok()?.as_deref() {
            Some("committed") => Some(true),
            Some("aborted") => Some(false),
            _ => None,
        }
    }

    fn unsettled(&mut self, harness: &str) -> Result<Vec<Value>, Fail> {
        let (of, mine) = crate::owndb::mine(harness);
        let (rows, _) = self.run(
            &format!("SELECT id, run, to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') || ' UTC' AS at FROM _hc_commits WHERE at < now() - interval '1 minute' AND {of} ORDER BY at LIMIT 1000"),
            &mine,
            Want::All,
        )?;
        Ok(rows.as_array().cloned().unwrap_or_default())
    }

    fn run(&mut self, text: &str, params: &[Value], want: Want) -> Result<(Value, bool), Fail> {
        self.named = None;
        if let Some(word) = refused(text) {
            return Err(refusal(&word));
        }
        let wrote = writes(text, openings(text).first().map(String::as_str));
        let sql = numbered(text).into_owned();
        let values: Vec<Param> = params.iter().cloned().map(Param).collect();
        let most = crate::appdata::MAX_ROWS + 1;
        let got = self.call(move |pg| -> Result<(Vec<Value>, Option<u64>), Result<postgres::Error, String>> {
            let typed = values.iter().map(|v| (v as &dyn ToSql, unspecified()));
            let mut it = pg.query_typed_raw(&sql, typed).map_err(Ok)?;
            let mut rows = vec![];
            while let Some(row) = it.next().map_err(Ok)? {
                if rows.len() == most {
                    continue;
                }
                let mut o = Map::new();
                for (i, column) in row.columns().iter().enumerate() {
                    let value = row.try_get::<_, Cell>(i).map_err(|_| {
                        Err(format!("第 {} 列“{}”是 Postgres 的 {} 类型，这里读不出来：在 sql 里把它写成 {}::text", i + 1, column.name(), column.type_().name(), column.name()))
                    })?;
                    o.insert(column.name().to_string(), value.0);
                }
                rows.push(Value::Object(o));
            }
            Ok((rows, it.rows_affected()))
        })?;
        let (rows, changed) = match got {
            Ok(got) => got,
            Err(Ok(e)) => return Err(self.fail(e)),
            Err(Err(said)) => return Err(Fail::run(said)),
        };
        let out = match want {
            // The id of the row made is what its `RETURNING` gave.
            Want::Run => json!({ "changes": changed.unwrap_or(0), "last_id": rows.first().and_then(|r| r.as_object()?.values().next().cloned()).unwrap_or(Value::Null) }),
            Want::All | Want::One => Value::Array(rows),
        };
        Ok((out, wrote))
    }

    fn batch(&mut self, text: &str) -> Result<(), Fail> {
        self.simple(text)
    }

    fn migrate(&mut self, text: &str) -> Result<(), Fail> {
        if let Some(word) = refused(text) {
            return Err(Fail::statement(format!("里面有 {}：迁移在 harness 的事务里做，不能自己开始、结束事务或者改连接的设置", word.to_ascii_uppercase())));
        }
        self.shaping = true;
        self.simple(text).map_err(|e| Fail { said: e.said.trim_end_matches("。在 Postgres 上一条 sql 出错，这次运行的改动就全部撤回。").to_string(), ..e })
    }

    fn stop_at(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }

    fn tables(&mut self) -> Result<Vec<(String, Vec<String>)>, Fail> {
        let (rows, _) = self.run(
            "SELECT c.table_name AS t, c.column_name AS c FROM information_schema.columns c JOIN information_schema.tables t
               ON t.table_schema = c.table_schema AND t.table_name = c.table_name
             WHERE c.table_schema = current_schema() AND t.table_type = 'BASE TABLE' AND c.table_name NOT LIKE '\\_hc\\_%'
             ORDER BY c.table_name, c.ordinal_position",
            &[],
            Want::All,
        )?;
        let mut out: Vec<(String, Vec<String>)> = vec![];
        for r in rows.as_array().into_iter().flatten() {
            let (t, c) = (r["t"].as_str().unwrap_or_default(), r["c"].as_str().unwrap_or_default().to_string());
            match out.last_mut() {
                Some((last, columns)) if last == t => columns.push(c),
                _ => out.push((t.to_string(), vec![c])),
            }
        }
        Ok(out)
    }

    fn quote(&self, name: &str) -> String {
        format!("\"{}\"", name.replace('"', "\"\""))
    }

    fn columns(&mut self, table: &str) -> Result<Vec<super::Column>, Fail> {
        let (rows, _) = self.run(
            "SELECT a.attname AS name, format_type(a.atttypid, a.atttypmod) AS kind, coalesce((SELECT k.n FROM unnest(i.indkey) WITH ORDINALITY AS k(att, n) WHERE k.att = a.attnum), 0) AS key,
                    coalesce(to_jsonb(a) ->> 'attgenerated', '') <> '' AS generated
               FROM pg_attribute a LEFT JOIN pg_index i ON i.indrelid = a.attrelid AND i.indisprimary
              WHERE a.attrelid = to_regclass(quote_ident(?)) AND a.attnum > 0 AND NOT a.attisdropped
              ORDER BY a.attnum",
            &[json!(table)],
            Want::All,
        )?;
        Ok(rows
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                let (name, kind) = (r["name"].as_str().unwrap_or_default().to_string(), r["kind"].as_str().unwrap_or_default().to_lowercase());
                let q = self.quote(&name);
                let binary = kind == "bytea";
                // What `cell` reads as it is, by the type's whole name less its size (`numeric(10,2)`, `timestamp(3)
                // with time zone`): a type of the owner's named `date_kind`, `daterange` or `jsonpath` is not among them.
                // The rest as Postgres writes it, which it reads back the same way.
                let base = match (kind.find('('), kind.find(')')) {
                    (Some(a), Some(b)) if a < b => format!("{}{}", &kind[..a], &kind[b + 1..]),
                    _ => kind.clone(),
                };
                let read_as_is = [
                    "boolean", "smallint", "integer", "bigint", "real", "double precision", "numeric", "text", "character", "character varying", "json", "jsonb", "date",
                    "timestamp without time zone", "timestamp with time zone", "uuid",
                ]
                .contains(&base.as_str());
                super::Column {
                    key: r["key"].as_u64().unwrap_or(0) as usize,
                    generated: r["generated"] == true,
                    binary,
                    as_text: false,
                    read: if binary { format!("octet_length({q})") } else if read_as_is { q.clone() } else { format!("CAST({q} AS TEXT)") },
                    text: format!("CAST({q} AS TEXT)"),
                    name,
                    kind,
                }
            })
            .collect())
    }

    fn dialect(&self) -> super::Dialect {
        super::Dialect { like: "ILIKE", returning: true, defaults: "DEFAULT VALUES", row_id: None, overriding: " OVERRIDING SYSTEM VALUE" }
    }

    fn record_table(&mut self) -> Result<(), Fail> {
        self.simple("CREATE TABLE IF NOT EXISTS _hc_migrations(name TEXT PRIMARY KEY, applied_at TEXT NOT NULL, sha TEXT)")?;
        // A row for each commit of a run that had the harness's data to keep too (`ticket`, `appdata::settle`).
        // Made once; a connection opened beside another that makes it at the same moment finds it made.
        self.simple(
            "DO $$ BEGIN
               IF to_regclass('_hc_commits') IS NULL THEN
                 CREATE TABLE _hc_commits(id TEXT PRIMARY KEY, run TEXT, at TIMESTAMPTZ NOT NULL DEFAULT now());
                 CREATE INDEX _hc_commits_at ON _hc_commits(at);
               END IF;
             EXCEPTION WHEN duplicate_table OR unique_violation THEN NULL;
             END $$",
        )?;
        // The changes made to its rows by hand (`appforms`), made the same way.
        self.simple(
            "DO $$ BEGIN
               IF to_regclass('_hc_history') IS NULL THEN
                 CREATE TABLE _hc_history(id BIGSERIAL PRIMARY KEY, at TEXT NOT NULL, actor TEXT NOT NULL, app_table TEXT NOT NULL, row_key TEXT NOT NULL,
                   old_row TEXT, new_row TEXT, undoes BIGINT);
                 CREATE INDEX _hc_history_row ON _hc_history(app_table, row_key, id);
                 CREATE INDEX _hc_history_undoes ON _hc_history(undoes);
               END IF;
             EXCEPTION WHEN duplicate_table OR unique_violation THEN NULL;
             END $$",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_whose_server_vanished_is_found_out_in_minutes() {
        let mut config = postgres::Config::new();
        settings(&mut config);
        assert_eq!(config.get_keepalives_idle(), std::time::Duration::from_secs(60));
        assert_eq!(config.get_connect_timeout(), Some(&super::super::CONNECTING));
    }

    #[test]
    fn placeholders_are_numbered_only_in_code() {
        assert_eq!(numbered("SELECT ?, ?, ?"), "SELECT $1, $2, $3");
        assert_eq!(numbered("?2, ?, ?1"), "$2, $3, $1");
        for kept in ["'?1 it''s ?'", "\"a?1\"", "-- ?1", "/* ?1 /* ? */ ?2 */", "$$ ?1 $$", "$body$ ?1 $$ ? $body$", r"E'\' ?1'"] {
            assert_eq!(numbered(&format!("SELECT ?, {kept}")), format!("SELECT $1, {kept}"), "{kept}");
        }
        // Postgres's own numbering stays, and a `?` with it is the JSON operator.
        assert_eq!(numbered("SELECT $1, doc ? 'k'"), "SELECT $1, doc ? 'k'");
        assert_eq!(numbered("SELECT a$1"), "SELECT a$1");
    }

    #[test]
    fn what_would_end_the_transaction_or_change_the_connection_is_refused() {
        for bad in ["COMMIT", "  rollback", "select 1; COMMIT", "/* c */ BEGIN", "SET search_path = x", "set role admin", "DISCARD ALL", "end"] {
            assert!(refused(bad).is_some(), "{bad}");
        }
        for good in ["SELECT 'commit'", "SET LOCAL statement_timeout = 10", "SET CONSTRAINTS ALL DEFERRED", "UPDATE t SET end_at = 1", "CREATE FUNCTION f() RETURNS int AS $$ BEGIN RETURN 1; END $$ LANGUAGE plpgsql", "INSERT INTO t VALUES ('x;commit')"] {
            assert_eq!(refused(good), None, "{good}");
        }
    }

    #[test]
    fn values_are_read_as_postgres_writes_them() {
        assert_eq!(date(0), "2000-01-01");
        assert_eq!(date(-1), "1999-12-31");
        assert_eq!(date(9_190), "2025-02-28");
        assert_eq!(date(9_556), "2026-03-01");
        assert_eq!(clock(3_723_000_500), "01:02:03.0005");
        assert_eq!(clock(0), "00:00:00");
        // 12345.6789: weight 1, groups 1 2345 6789, scale 4.
        let n = |groups: &[u16], weight: i16, sign: u16, scale: u16| {
            let mut b = vec![];
            for w in [groups.len() as u16, weight as u16, sign, scale].into_iter().chain(groups.iter().copied()) {
                b.extend_from_slice(&w.to_be_bytes());
            }
            numeric(&b).unwrap()
        };
        assert_eq!(n(&[1, 2345, 6789], 1, 0, 4), "12345.6789");
        assert_eq!(n(&[500], -1, 0x4000, 2), "-0.05");
        assert_eq!(n(&[1234], -2, 0, 8), "0.00001234");
        assert_eq!(n(&[3], 0, 0, 2), "3.00");
        assert_eq!(n(&[1], 2, 0, 0), "100000000");
        assert_eq!(n(&[], 0, 0, 0), "0");
    }
}
