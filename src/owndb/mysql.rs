//! A system's own database on a MySQL server (5.7 or later; InnoDB tables): what a `mysql://` address names.
//!
//! - Statements are prepared (and kept, per connection, by the driver) with the script's `?` as MySQL's own, and
//!   rows come back by the binary protocol: numbers as they are, a boolean as 1 or 0 (MySQL has none of its own),
//!   a decimal, a time or JSON as MySQL writes it as text.
//! - A run's transaction is SERIALIZABLE: what it reads it holds, so of two runs that read a row and then change
//!   it, one waits or is undone as a deadlock (`Ends::Stale`, run again from the start once) instead of
//!   overwriting the other's change.
//! - MySQL ends the transaction itself at any change of a table (`CREATE`, `ALTER`, `DROP`…), so a run may not make
//!   one, and migrations are applied one by one when a release is kept, not tried first (`transactional_ddl`).
//! - Each connection has a thread that owns the driver's connection; statements go to it over a channel and the
//!   caller waits for the answer until the run's deadline. A statement still going then is stopped (`KILL QUERY`,
//!   on a connection of its own), and a server that does not even answer that is not waited for: the caller goes
//!   on, the connection is given up, and its thread ends whenever the server or the network lets it.
//! - Asked, the server says whether the transaction has written (`session_track_transaction_info`): a run gives
//!   back a transaction before a wait only when it has not (`Driver::written`).

use super::{Begin, Driver, Ends, Fail, Want};
use mysql::consts::{CapabilityFlags, ColumnType as T};
use mysql::prelude::Queryable;
use mysql::session_state_change::SessionStateChange;
use serde_json::{json, Map, Value};
use std::sync::mpsc;
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce(&mut mysql::Conn) + Send>;

pub struct Mysql {
    /// The connection's thread takes these in order; `None` once it is closed.
    jobs: Option<mpsc::Sender<Job>>,
    /// How to reach the server on a connection of its own, and this connection's id there: to stop its statement.
    opts: mysql::Opts,
    id: u32,
    deadline: Option<Instant>,
    open: bool,
    /// What the server said last of the open transaction (`written`).
    state: Option<String>,
    /// A statement of its was stopped, or the server went: it is not lent again.
    spent: bool,
}

/// How long a stopped statement is given to say so before its connection is given up.
const GRACE: Duration = Duration::from_secs(2);

fn gone() -> Fail {
    Fail::run("和 MySQL 服务器的连接断了，这次运行的改动全部撤回了：请再试一次。")
}

/// What the server said with its last answer of the transaction's state, when it said anything.
fn tracked(c: &mysql::Conn) -> Option<String> {
    c.session_state_changes().ok()?.iter().find_map(|info| match info.decode().ok()? {
        SessionStateChange::TransactionState(t) => Some(t.as_str().into_owned()),
        _ => None,
    })
}

impl Mysql {
    /// The database at `url`, connected. A failure says what went wrong in words that hold nothing of the
    /// address, which has a password in it; the server's own words go to its log.
    /// Given up at `until` when the server does not answer.
    pub fn open(url: &str, name: &str, until: Instant) -> Result<Mysql, String> {
        let failed = |why: &str| format!("系统“{name}”的数据库（MySQL）连不上：{why}（数据库地址在服务器环境变量 {} 里）。", crate::appdata::env_key(name));
        let opts = mysql::Opts::from_url(url).map_err(|e| {
            eprintln!("system {name}: its MySQL address is not one the driver reads: {e}");
            failed("地址的写法 MySQL 读不懂")
        })?;
        // No limit on how long the server may take to answer: a run's own deadline is kept by its caller
        // (`call`), and a migration is waited for however long it takes. A network that drops everything is found
        // out by the system's keepalive.
        let opts: mysql::Opts = mysql::OptsBuilder::from_opts(opts)
            .tcp_connect_timeout(Some(super::CONNECTING))
            .tcp_keepalive_time_ms(Some(60_000))
            .additional_capabilities(CapabilityFlags::CLIENT_SESSION_TRACK)
            .into();
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (said, heard) = mpsc::channel();
        let given = opts.clone();
        std::thread::Builder::new()
            .name("mysql".into())
            .spawn(move || {
                let mut c = match mysql::Conn::new(given) {
                    Ok(c) => c,
                    Err(e) => return drop(said.send(Err(e))),
                };
                // Told when asked (`written`); a server without it says nothing, and nothing is given back before
                // a wait.
                let _ = c.query_drop("SET SESSION session_track_transaction_info = 'STATE'");
                let _ = said.send(Ok(c.connection_id()));
                for job in inbox {
                    job(&mut c);
                }
            })
            .map_err(|e| failed(&e.to_string()))?;
        // One that takes the connection and says nothing is not waited for; the thread left with it ends when the
        // server or the network lets it.
        let id = match heard.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Ok(id)) => id,
            Ok(Err(e)) => {
                eprintln!("system {name}: connecting to its MySQL database: {e}");
                return Err(failed(match &e {
                    mysql::Error::MySqlError(e) if e.code == 1045 => "服务器不认这个用户名或密码",
                    mysql::Error::MySqlError(e) if e.code == 1049 => "服务器上没有地址里的这个数据库",
                    mysql::Error::MySqlError(_) => "服务器拒绝了连接",
                    mysql::Error::TlsError(_) => "和服务器建立加密连接没有成功",
                    _ => "到不了服务器（地址或端口不对，或者服务器没开）",
                }));
            }
            Err(_) => return Err(failed("服务器没有回应")),
        };
        Ok(Mysql { jobs: Some(jobs), opts, id, deadline: None, open: false, state: None, spent: false })
    }

    /// `f` on the connection's thread, waited for until the deadline; a statement still going then is stopped.
    fn call<R: Send + 'static>(&mut self, f: impl FnOnce(&mut mysql::Conn) -> R + Send + 'static) -> Result<R, Fail> {
        let (answer, heard) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |c| {
            let out = f(c);
            drop(answer.send((out, tracked(c))));
        });
        match self.jobs.as_ref().filter(|_| !self.spent).map(|jobs| jobs.send(job)) {
            Some(Ok(())) => {}
            _ => return Err(self.lost()),
        }
        let got = match self.deadline {
            None => heard.recv().map_err(|_| self.lost())?,
            Some(at) => match heard.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(got) => got,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(self.lost()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Asked on a connection and a thread of their own, given a few seconds: a server that does not
                    // answer this one may not answer that one either.
                    let (opts, id) = (self.opts.clone(), self.id);
                    std::thread::spawn(move || {
                        let short = Some(Duration::from_secs(5));
                        if let Ok(mut c) = mysql::Conn::new(mysql::OptsBuilder::from_opts(opts).read_timeout(short).write_timeout(short)) {
                            let _ = c.query_drop(format!("KILL QUERY {id}"));
                        }
                    });
                    // A stop that reaches the server after the statement ended stops whatever runs next here:
                    // nothing more does.
                    self.spent = true;
                    heard.recv_timeout(GRACE).map_err(|_| Fail::run("这次运行的时间用完了，正在做的那条 sql 停不下来，连接放弃了；这次运行的改动全部撤回了。"))?
                }
            },
        };
        let (out, state) = got;
        if state.is_some() {
            self.state = state;
        }
        Ok(out)
    }

    fn lost(&mut self) -> Fail {
        self.spent = true;
        gone()
    }

    fn fail(&mut self, e: mysql::Error) -> Fail {
        // Refused before anything was sent: the connection is as it was.
        if let mysql::Error::DriverError(mysql::DriverError::MismatchedStmtParams(wants, got)) = e {
            return Fail::statement(format!("sql 没有运行成功：这条语句要 {wants} 个值，给了 {got} 个。"));
        }
        let mysql::Error::MySqlError(e) = e else {
            eprintln!("a MySQL connection failed: {e}");
            return self.lost();
        };
        match e.code {
            // InnoDB undid the whole transaction, choosing it to break a deadlock: nothing is lost by doing it
            // again from the start.
            1213 => Fail { said: "这次运行和别的运行互相等着对方读过、要改的数据（死锁），MySQL 撤回了这一次：请再试一次。".into(), ends: Ends::Stale },
            1205 => Fail::run("这次运行等别的运行占着的数据等得太久，MySQL 不再等了，这次运行的改动全部撤回了：请再试一次。"),
            1317 => Fail::run("这次运行的时间用完了，正在做的那条 sql 被停下了。"),
            1792 => Fail::statement("这里只能查询，不能改数据。"),
            _ => Fail::statement(format!("sql 没有运行成功：{}", e.message)),
        }
    }

    /// Statements without values: the transaction's own, migrations, bookkeeping.
    fn simple(&mut self, text: &str) -> Result<(), Fail> {
        let text = text.to_string();
        let done = self.call(move |c| each(c, &text))?;
        done.map_err(|e| self.fail(e))
    }
}

impl Drop for Mysql {
    /// The thread ends with the channel, after whatever it is doing; the server ends what was left open.
    fn drop(&mut self) {
        self.jobs = None;
    }
}

/// Every statement of `text`, the first that fails said: the driver's own `query_drop` passes over a failure after
/// the first statement.
fn each(c: &mut mysql::Conn, text: &str) -> Result<(), mysql::Error> {
    let mut result = c.query_iter(text)?;
    while let Some(set) = result.iter() {
        for row in set {
            row?;
        }
    }
    Ok(())
}

/// The first word of `text`, in lower case, after any comments.
fn first_word(text: &str) -> String {
    let mut rest = text.trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map_or("", |(_, r)| r).trim_start();
        } else if rest.starts_with("-- ") || rest.starts_with('#') {
            rest = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
        } else {
            break;
        }
    }
    rest.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_lowercase()
}

/// A script's value as MySQL takes it: a boolean as 1 or 0, a list or an object as its JSON text.
fn param(v: &Value) -> mysql::Value {
    match v {
        Value::Null => mysql::Value::NULL,
        Value::Bool(b) => mysql::Value::Int(i64::from(*b)),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => mysql::Value::Int(i),
            (_, Some(u)) => mysql::Value::UInt(u),
            _ => mysql::Value::Double(n.as_f64().unwrap_or_default()),
        },
        Value::String(s) => mysql::Value::Bytes(s.clone().into_bytes()),
        other => mysql::Value::Bytes(other.to_string().into_bytes()),
    }
}

/// What a statement gave: its rows, whether it wrote, how many rows it changed, the id of the row it made.
type Ran = (Vec<Value>, bool, u64, Option<u64>);

/// MySQL's character set number for bytes that are not text.
const BINARY: u16 = 63;

/// A value of `column` as JSON; `None` for one read nowhere here (bytes that are not text, a shape).
fn cell(column: &mysql::Column, v: mysql::Value) -> Option<Value> {
    Some(match v {
        mysql::Value::NULL => Value::Null,
        mysql::Value::Int(i) => json!(i),
        mysql::Value::UInt(u) => json!(u),
        mysql::Value::Float(f) => serde_json::Number::from_f64(f as f64).map_or(Value::Null, Value::Number),
        mysql::Value::Double(f) => serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number),
        mysql::Value::Bytes(b) => match column.column_type() {
            T::MYSQL_TYPE_BIT | T::MYSQL_TYPE_GEOMETRY => return None,
            T::MYSQL_TYPE_DECIMAL | T::MYSQL_TYPE_NEWDECIMAL | T::MYSQL_TYPE_JSON => json!(String::from_utf8(b).ok()?),
            _ if column.character_set() == BINARY => return None,
            _ => json!(String::from_utf8(b).ok()?),
        },
        mysql::Value::Date(y, m, d, h, mi, s, us) => match column.column_type() {
            T::MYSQL_TYPE_DATE => json!(format!("{y:04}-{m:02}-{d:02}")),
            _ => json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}{}", fraction(us, column.decimals()))),
        },
        mysql::Value::Time(neg, days, h, mi, s, us) => {
            json!(format!("{}{:02}:{mi:02}:{s:02}{}", if neg { "-" } else { "" }, days * 24 + u32::from(h), fraction(us, column.decimals())))
        }
    })
}

/// Microseconds as the `digits` places a column shows.
fn fraction(us: u32, digits: u8) -> String {
    let digits = usize::from(digits.min(6));
    match digits {
        0 => String::new(),
        _ => format!(".{}", &format!("{us:06}")[..digits]),
    }
}

impl Driver for Mysql {
    fn kind(&self) -> &'static str {
        "MySQL"
    }

    fn begin(&mut self, how: Begin) -> Result<(), Fail> {
        self.rollback();
        let start = if how == Begin::ReadOnly { "START TRANSACTION READ ONLY" } else { "START TRANSACTION" };
        // A live run reads with shared locks, so that one that writes what it read loses no other run's update (a
        // deadlock instead, run again); a trial keeps nothing, and its reads lock nothing live runs would wait for.
        let level = if how == Begin::Trial { "REPEATABLE READ" } else { "SERIALIZABLE" };
        self.simple(&format!("SET TRANSACTION ISOLATION LEVEL {level}; {start}"))?;
        self.open = true;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), Fail> {
        let done = self.simple("COMMIT");
        self.open = false;
        self.state = None;
        done
    }

    fn rollback(&mut self) {
        if std::mem::take(&mut self.open) && self.simple("ROLLBACK").is_err() {
            self.spent = true;
        }
        self.state = None;
    }

    fn in_transaction(&mut self) -> bool {
        self.open || self.spent
    }

    fn written(&mut self) -> Option<bool> {
        if !self.open {
            return Some(false);
        }
        // Set again, the server says the whole state as it is now (the end of a query's rows says nothing): `W`
        // in it once a table that keeps transactions was written, or locked to be (`SELECT … FOR UPDATE`),
        // whatever the statement looked like. A server that says nothing cannot say.
        self.state = None;
        match self.call(|c| c.query_drop("SET SESSION session_track_transaction_info = 'STATE'")) {
            Ok(Ok(())) => self.state.as_deref().map(|s| s.contains('W')),
            _ => None,
        }
    }

    fn run(&mut self, text: &str, params: &[Value], want: Want) -> Result<(Value, bool), Fail> {
        // A script's statement is already one of the kinds that read or change rows (`appdata::allowed`); text in
        // `/*! */` runs as sql on MySQL, so whatever it holds would pass that check unread.
        if text.contains("/*!") {
            return Err(Fail::statement("这里不能写 /*! … */：MySQL 会把里面的文字当成 sql 来运行。"));
        }
        let values: Vec<mysql::Value> = params.iter().map(param).collect();
        let most = crate::appdata::MAX_ROWS + 1;
        let text = text.to_string();
        let got = self.call(move |c| -> Result<Result<Ran, String>, mysql::Error> {
            let values = if values.is_empty() { mysql::Params::Empty } else { mysql::Params::Positional(values) };
            let mut result = c.exec_iter(text.as_str(), values)?;
            // What a write says is read before the rows: past them the result is the next one's, if any.
            let (changed, last) = (result.affected_rows(), result.last_insert_id());
            let wrote = result.columns().as_ref().is_empty();
            let mut rows = vec![];
            let mut unread = None;
            for row in result.by_ref() {
                let row = row?;
                if rows.len() == most || unread.is_some() {
                    continue;
                }
                let columns = row.columns();
                let mut o = Map::new();
                for (i, v) in row.unwrap().into_iter().enumerate() {
                    let column = &columns[i];
                    match cell(column, v) {
                        Some(v) => drop(o.insert(column.name_str().into_owned(), v)),
                        None => unread = Some(format!("第 {} 列“{}”的类型这里读不出来：在 sql 里把它写成 CAST({} AS CHAR) 或 HEX({})", i + 1, column.name_str(), column.name_str(), column.name_str())),
                    }
                }
                rows.push(Value::Object(o));
            }
            Ok(match unread {
                Some(said) => Err(said),
                None => Ok((rows, wrote, changed, last)),
            })
        });
        let (rows, wrote, changed, last) = match got? {
            Ok(Ok(got)) => got,
            Ok(Err(said)) => return Err(Fail::statement(said)),
            Err(e) => return Err(self.fail(e)),
        };
        let out = match want {
            Want::Run => json!({ "changes": changed, "last_id": last.filter(|id| *id > 0) }),
            Want::All | Want::One => Value::Array(rows),
        };
        Ok((out, wrote))
    }

    fn batch(&mut self, text: &str) -> Result<(), Fail> {
        self.simple(text)
    }

    fn migrate(&mut self, text: &str) -> Result<(), Fail> {
        let word = first_word(text);
        if ["start", "begin", "commit", "rollback", "use", "set"].contains(&word.as_str()) {
            return Err(Fail::statement(format!("迁移不能自己开始、结束事务或者改连接的设置（{}）", word.to_ascii_uppercase())));
        }
        self.batch(text)
    }

    fn stop_at(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }

    fn tables(&mut self) -> Result<Vec<(String, Vec<String>)>, Fail> {
        let (rows, _) = self.run(
            "SELECT c.table_name AS t, c.column_name AS c FROM information_schema.columns c JOIN information_schema.tables t
               ON t.table_schema = c.table_schema AND t.table_name = c.table_name
             WHERE c.table_schema = DATABASE() AND t.table_type = 'BASE TABLE' AND c.table_name NOT LIKE '\\_hc\\_%'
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
        format!("`{}`", name.replace('`', "``"))
    }

    fn record_table(&mut self) -> Result<(), Fail> {
        self.batch("CREATE TABLE IF NOT EXISTS _hc_migrations(name VARCHAR(255) PRIMARY KEY, applied_at VARCHAR(32) NOT NULL, sha VARCHAR(64))")
    }

    fn transactional_ddl(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_word_is_found_after_comments() {
        assert_eq!(first_word("  /* x */ -- y\n # z\n Commit"), "commit");
        assert_eq!(first_word("select 1"), "select");
        assert_eq!(first_word("(SELECT 1)"), "");
        assert_eq!(fraction(500_000, 1), ".5");
        assert_eq!(fraction(500_000, 3), ".500");
        assert_eq!(fraction(5, 0), "");
    }
}
