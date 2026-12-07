//! A system's own database in a SQLite file: `app.db` in its folder, or the file a `sqlite:` address names.
//! Runs read side by side (WAL) and write one at a time: the file has one write lock, which a run waits for
//! until its time is up.

use super::{Begin, Driver, Ends, Fail, Want};
use crate::appdata::{json_of, param};
use crate::db::{Connection, Value as Sql};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

pub struct Sqlite {
    conn: Connection,
    /// The transaction began without the write lock and has not written yet (`Begin::Read`).
    deferred: bool,
    /// `query_only` is on for this transaction (`Begin::ReadOnly`).
    read_only: bool,
    /// When the run it is lent to stops: how long a write waits for the lock.
    deadline: Option<Instant>,
    /// Its file's turn to write, among this process's connections to it (`None` in memory); and whether it has it.
    gate: Option<Arc<Gate>>,
    holding: bool,
    /// A statement of the open transaction was one that writes (SQLite says so of each exactly).
    wrote: bool,
}

/// The connections of this process to one file take turns at its write lock here: one waiting is woken as the
/// one before it finishes, where SQLite's own waiting (`busy_timeout`, left for other processes) sleeps between
/// tries, up to a tenth of a second at a time, and many runs waiting at once spend most of it asleep.
#[derive(Default)]
struct Gate {
    taken: Mutex<bool>,
    freed: Condvar,
}

impl Gate {
    /// For the file at `path`: the one every connection to it shares.
    fn of(path: &str) -> Arc<Gate> {
        static GATES: LazyLock<Mutex<HashMap<String, Weak<Gate>>>> = LazyLock::new(Mutex::default);
        let mut gates = GATES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(gate) = gates.get(path).and_then(Weak::upgrade) {
            return gate;
        }
        gates.retain(|_, g| g.strong_count() > 0);
        let gate = Arc::new(Gate::default());
        gates.insert(path.to_string(), Arc::downgrade(&gate));
        gate
    }

    /// Waits for the turn until `until`: whether it came.
    fn take(&self, until: Instant) -> bool {
        let mut taken = self.taken.lock().unwrap_or_else(|e| e.into_inner());
        while *taken {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            taken = self.freed.wait_timeout(taken, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        *taken = true;
        true
    }

    fn give(&self) {
        *self.taken.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.freed.notify_one();
    }
}

/// How long the log may get before a writer empties it: as for the harness's own data (`systems::LOG_LIMIT`).
const LOG_LIMIT: u64 = 16 << 20;

/// SQLite's word for a lock another connection holds, whichever lock and however long it was waited for.
fn locked(e: &crate::db::Error) -> bool {
    e.to_string().contains("database is locked")
}

impl Sqlite {
    /// A connection on `conn`, a file of the system's own data opened and set up (`appdata::open`).
    pub fn new(conn: Connection) -> Sqlite {
        let gate = conn.path().filter(|p| !p.is_empty()).map(Gate::of);
        Sqlite { conn, deferred: false, read_only: false, deadline: None, gate, holding: false, wrote: false }
    }

    /// This connection's turn to write, waited for while the run has time.
    fn turn(&mut self) -> Result<(), Fail> {
        match &self.gate {
            Some(gate) if !self.holding => {
                if !gate.take(self.deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(5))) {
                    return Err(Fail::run("系统自己的数据（SQLite）一直被别的运行占着写，等到这次运行的时间用完也没轮到，这次运行的改动全部撤回了：请再试一次。"));
                }
                self.holding = true;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Gives the turn back, once no transaction holds the write lock.
    fn done(&mut self) {
        if self.holding && !self.conn.in_transaction() {
            self.holding = false;
            if let Some(gate) = &self.gate {
                gate.give();
            }
        }
    }

    /// The file a `sqlite:` address names (`sqlite:/path/app.db`, `sqlite:///path/app.db`), opened and set up.
    pub fn open_url(url: &str, name: &str) -> Result<Sqlite, String> {
        let file = path_of(url);
        crate::appdata::open_file(std::path::Path::new(file), name).map(Sqlite::new)
    }

    /// The connection, for what only SQLite does (the back office, a copy of the file).
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    fn fail(&self, e: crate::db::Error, wrote: bool) -> Fail {
        if locked(&e) {
            // Read without the lock, and another run wrote before this one came to write: what it read is old.
            if self.deferred && wrote {
                return Fail { said: "系统自己的数据在这次运行读过以后被别的运行改了，这次运行要从头再来。".into(), ends: Ends::Stale };
            }
            return Fail::run(format!("系统自己的数据（SQLite）一直被别的运行占着写，等到这次运行的时间用完也没轮到，这次运行的改动全部撤回了：请再试一次。（{e}）"));
        }
        let said = e.to_string();
        if said == "interrupted" {
            return Fail::run("这次运行的时间用完了，正在做的那条 sql 被停下了。");
        }
        Fail::statement(format!("sql 没有运行成功：{said}"))
    }
}

/// The file in a `sqlite:` address.
pub fn path_of(url: &str) -> &str {
    let rest = url.strip_prefix("sqlite:").unwrap_or(url);
    rest.strip_prefix("//").unwrap_or(rest)
}

impl Driver for Sqlite {
    fn kind(&self) -> &'static str {
        "SQLite"
    }

    fn begin(&mut self, how: Begin) -> Result<(), Fail> {
        // A run waits for the write lock as long as it has time left, and no longer.
        let wait = self.deadline.map_or(Duration::from_secs(5), |at| at.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)));
        let _ = self.conn.wait_for_writers(wait);
        if how == Begin::ReadOnly {
            self.conn.execute_batch("PRAGMA query_only = ON").map_err(|e| self.fail(e, false))?;
            self.read_only = true;
        }
        if how == Begin::Write {
            self.turn()?;
        }
        let began = self.conn.execute_batch(if how == Begin::Write { "BEGIN IMMEDIATE" } else { "BEGIN DEFERRED" });
        self.deferred = how != Begin::Write;
        self.done();
        began.map_err(|e| self.fail(e, false))
    }

    fn commit(&mut self) -> Result<(), Fail> {
        let done = self.conn.execute_batch("COMMIT").map_err(|e| self.fail(e, false));
        // The log kept from growing without end under readers that never all stop, as the harness's own
        // (`Connection::trim_log`): by the writer, its turn still held.
        if done.is_ok() && self.holding {
            self.conn.trim_log(LOG_LIMIT);
        }
        // What a failed commit left open is ended, and the flags with it.
        self.rollback();
        done
    }

    fn rollback(&mut self) {
        if self.conn.in_transaction() {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
        if std::mem::take(&mut self.read_only) {
            let _ = self.conn.execute_batch("PRAGMA query_only = OFF");
        }
        self.deferred = false;
        self.wrote = false;
        self.done();
    }

    fn in_transaction(&mut self) -> bool {
        self.conn.in_transaction()
    }

    fn run(&mut self, text: &str, params: &[Value], want: Want) -> Result<(Value, bool), Fail> {
        let values: Vec<Sql> = params.iter().map(param).collect::<Result<_, _>>().map_err(Fail::statement)?;
        let st = self.conn.prepare(text).map_err(|e| self.fail(e, false))?;
        let wrote = !st.readonly();
        drop(st);
        self.wrote |= wrote;
        if wrote && !self.read_only {
            self.turn()?;
        }
        let mut st = self.conn.prepare(text).map_err(|e| self.fail(e, false))?;
        let out = match want {
            Want::Run => match st.execute(values) {
                Ok(changed) => Ok(json!({ "changes": changed, "last_id": self.conn.last_insert_rowid() })),
                Err(e) => Err(e),
            },
            Want::All | Want::One => st
                .query_map(values, |r| {
                    let mut o = Map::new();
                    for (i, name) in r.names().iter().enumerate() {
                        o.insert(name.clone(), json_of(r.get_ref(i)?));
                    }
                    Ok(Value::Object(o))
                })
                .and_then(|rows| rows.take(crate::appdata::MAX_ROWS + 1).collect::<Result<Vec<_>, _>>())
                .map(Value::Array),
        };
        drop(st);
        self.done();
        match out {
            Ok(v) => {
                self.deferred &= !wrote;
                Ok((v, wrote))
            }
            Err(e) if self.read_only && e.to_string().contains("readonly") => Err(Fail::statement("这里只能查询，不能改数据。")),
            Err(e) => Err(self.fail(e, wrote)),
        }
    }

    fn written(&mut self) -> Option<bool> {
        Some(self.wrote)
    }

    fn held_here(&self) -> bool {
        !self.holding && self.gate.as_ref().is_some_and(|g| *g.taken.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn writes(&mut self, text: &str) -> bool {
        self.conn.prepare(text).map_or(true, |st| !st.readonly())
    }

    fn batch(&mut self, text: &str) -> Result<(), Fail> {
        self.turn()?;
        let done = self.conn.execute_batch(text).map_err(|e| self.fail(e, true));
        self.done();
        done
    }

    fn migrate(&mut self, text: &str) -> Result<(), Fail> {
        // The database refuses whatever would end the transaction (`Connection::confine_inside_transaction`).
        self.conn.confine_inside_transaction().map_err(|e| self.fail(e, false))?;
        let ran = self.conn.execute_batch(text);
        self.conn.confine().map_err(|e| self.fail(e, false))?;
        ran.map_err(|e| match e.to_string() {
            e if e.contains("not authorized") => Fail::statement("里面有不许写的语句（连别的数据库、改设置，或者自己开始、结束事务，比如 COMMIT、ROLLBACK、BEGIN、SAVEPOINT）"),
            e => Fail::statement(e),
        })
    }

    fn stop_at(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
        let _ = self.conn.stop_at(deadline);
    }

    fn tables(&mut self) -> Result<Vec<(String, Vec<String>)>, Fail> {
        let tables = self.conn.tables().map_err(|e| self.fail(e, false))?;
        let mut out = vec![];
        for t in tables.into_iter().filter(|t| !t.starts_with("_hc_") && !t.starts_with("sqlite_")) {
            let columns = self.conn.columns(&t).map_err(|e| self.fail(e, false))?;
            out.push((t, columns));
        }
        Ok(out)
    }

    fn quote(&self, name: &str) -> String {
        format!("\"{}\"", name.replace('"', "\"\""))
    }

    fn columns(&mut self, table: &str) -> Result<Vec<super::Column>, Fail> {
        let (rows, _) = self.run("SELECT name, lower(type) AS kind, pk, hidden FROM pragma_table_xinfo(?)", &[json!(table)], Want::All)?;
        Ok(rows
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                let (name, kind) = (r["name"].as_str().unwrap_or_default().to_string(), r["kind"].as_str().unwrap_or_default().to_string());
                let q = self.quote(&name);
                let binary = kind.contains("blob");
                super::Column {
                    key: r["pk"].as_u64().unwrap_or(0) as usize,
                    // 2 and 3: worked out from the other columns, kept or not.
                    generated: matches!(r["hidden"].as_i64(), Some(2 | 3)),
                    binary,
                    as_text: false,
                    read: if binary { format!("length(CAST({q} AS BLOB))") } else { q.clone() },
                    text: format!("CAST({q} AS TEXT)"),
                    name,
                    kind,
                }
            })
            .collect())
    }

    fn dialect(&self) -> super::Dialect {
        super::Dialect { like: "LIKE", returning: true, defaults: "DEFAULT VALUES", row_id: Some("rowid"), overriding: "" }
    }

    fn record_table(&mut self) -> Result<(), Fail> {
        crate::appdata::sqlite_record_table(&self.conn).map_err(|e| self.fail(e, false))
    }
}

impl Drop for Sqlite {
    fn drop(&mut self) {
        self.rollback();
    }
}
