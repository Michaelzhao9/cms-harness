//! A system's whole back end moved into a system's own database that is not the file it is in (`systems::moving`):
//! when either system keeps its content in its own database, the file cannot go whole (`appdata::relocate`), and the
//! back end's tables, with their rows, its indexes, triggers and views, and what the harness keeps of them there
//! (the migrations' record `_hc_migrations`, the changes made by hand `_hc_history`), are copied into the other one and
//! taken out of this one. The content's tables are not among them: they go with their collections (`ends`).

use crate::db::{Connection, OptionalExtension, Value as Cell};

/// Something the back end made in its system's own database, as SQLite keeps it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Object {
    pub kind: String,
    pub name: String,
    pub sql: String,
}

fn db(e: crate::db::Error) -> String {
    e.to_string()
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// What the back end made in database `c`, in the order it was made: everything but SQLite's own, the harness's
/// (`_hc_…`, `hc:…`) and the content's tables (`content`: `_collections` and the tables it names, for a system that
/// keeps its content there).
pub fn objects(c: &Connection, content: &[String]) -> Result<Vec<Object>, String> {
    let mut st = c.prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master ORDER BY rowid").map_err(db)?;
    let all: Vec<Object> = st.query_map([], |r| Ok(Object { kind: r.get(0)?, name: r.get(1)?, sql: r.get(2)? })).map_err(db)?.collect::<Result<_, _>>().map_err(db)?;
    let harness = |n: &str| ["_hc_", "hc:", "sqlite_"].iter().any(|p| n.starts_with(p)) || content.iter().any(|t| t == n);
    Ok(all.into_iter().filter(|o| !harness(&o.name) && !o.sql.is_empty()).collect())
}

/// Refused, in words, for a virtual table among `objects` (a full-text index): its rows are not copied as a table's.
pub fn no_virtual(objects: &[Object]) -> Result<(), String> {
    match objects.iter().find(|o| o.kind == "table" && o.sql.to_ascii_uppercase().starts_with("CREATE VIRTUAL")) {
        Some(v) => Err(format!("后端在系统自己的数据库里有一张虚拟表 {}（全文搜索之类）：这样的表跟着后端搬到另一个数据库里，还没有做", v.name)),
        None => Ok(()),
    }
}

/// `objects` copied from `from` into `to` (both in a transaction of their own): its tables with their rows (by their
/// columns, generated ones made again there) and their next ids, then the rest in the order it was made; and the
/// lines of `_hc_migrations` and `_hc_history`, the latter after `to`'s own (renumbered, with what each undoes).
/// Refused, in words, for a virtual table (a full-text index), or a name `to` has already.
pub fn copy(to: &Connection, from: &Connection, objects: &[Object]) -> Result<(), String> {
    no_virtual(objects)?;
    for o in objects {
        let taken: i64 = to.query_row("SELECT count(*) FROM sqlite_master WHERE lower(name) = lower(?1)", [&o.name], |r| r.get(0)).map_err(db)?;
        if taken > 0 {
            return Err(format!("要去的系统自己的数据库里已经有叫 {} 的表或者索引，和后端建的同名：先在一边改掉名字，再挪", o.name));
        }
    }
    let tables: Vec<&Object> = objects.iter().filter(|o| o.kind == "table").collect();
    // Shadow tables a virtual one made are made with it; none is here (refused above).
    for t in &tables {
        to.execute_batch(&t.sql).map_err(|e| format!("后端的表 {} 在要去的系统里建不起来：{e}", t.name))?;
        rows(from, to, &t.name)?;
        let seq: Option<i64> = from.query_row("SELECT seq FROM sqlite_sequence WHERE name = ?1", [&t.name], |r| r.get(0)).optional().map_err(db)?;
        if let Some(seq) = seq {
            to.execute("DELETE FROM sqlite_sequence WHERE name = ?1", [&t.name]).map_err(db)?;
            to.execute("INSERT INTO sqlite_sequence(name, seq) VALUES (?1, ?2)", crate::db::params![t.name, seq]).map_err(db)?;
        }
    }
    for o in objects.iter().filter(|o| o.kind != "table") {
        to.execute_batch(&o.sql).map_err(|e| format!("后端的 {} {} 在要去的系统里建不起来：{e}", o.kind, o.name))?;
    }
    crate::appdata::sqlite_record_table(to).map_err(db)?;
    let mut st = from.prepare("SELECT name, applied_at, sha FROM _hc_migrations").map_err(db)?;
    let lines: Vec<(String, String, Option<String>)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(db)?.collect::<Result<_, _>>().map_err(db)?;
    for (name, at, sha) in lines {
        to.execute("INSERT OR REPLACE INTO _hc_migrations(name, applied_at, sha) VALUES (?1, ?2, ?3)", crate::db::params![name, at, sha]).map_err(db)?;
    }
    let past: i64 = to.query_row("SELECT max(coalesce((SELECT max(id) FROM _hc_history), 0), coalesce((SELECT seq FROM sqlite_sequence WHERE name = '_hc_history'), 0))", [], |r| r.get(0)).map_err(db)?;
    rows_moved(from, to, past)
}

/// `_hc_history`'s lines of `from`, after `to`'s: numbered on from `past`, and what each undoes with them.
fn rows_moved(from: &Connection, to: &Connection, past: i64) -> Result<(), String> {
    for mut line in lines(from, "SELECT id, at, actor, app_table, row_key, old_row, new_row, undoes FROM _hc_history ORDER BY id")? {
        for i in [0, 7] {
            if let Cell::Integer(n) = line[i] {
                line[i] = Cell::Integer(n + past);
            }
        }
        to.execute("INSERT INTO _hc_history(id, at, actor, app_table, row_key, old_row, new_row, undoes) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)", line).map_err(db)?;
    }
    Ok(())
}

/// Every row `sql` reads in `c`, its cells as stored.
// ponytail: read whole into memory, as `Connection::query_map` reads; page by rowid if a back end's table ever holds
// more than memory comfortably takes.
fn lines(c: &Connection, sql: &str) -> Result<Vec<Vec<Cell>>, String> {
    let mut st = c.prepare(sql).map_err(db)?;
    let n = st.column_count();
    st.query_map([], |r| (0..n).map(|i| r.get_ref(i).cloned()).collect()).map_err(db)?.collect::<Result<_, _>>().map_err(db)
}

/// The rows of table `name` in `from`, into the same table in `to`, by the columns `to` has (not the generated ones).
fn rows(from: &Connection, to: &Connection, name: &str) -> Result<(), String> {
    let cols = to.columns(name).map_err(db)?;
    let list = cols.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ");
    let marks = (1..=cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    let insert = format!("INSERT INTO {}({list}) VALUES ({marks})", quote(name));
    for row in lines(from, &format!("SELECT {list} FROM {}", quote(name)))? {
        to.execute(&insert, row).map_err(|e| format!("后端的表 {name} 的行写不进要去的系统：{e}"))?;
    }
    Ok(())
}

/// `objects` out of `c`, and what the harness kept of them there: the back end went with them.
pub fn drop_all(c: &Connection, objects: &[Object]) -> Result<(), String> {
    for kind in ["trigger", "view", "index", "table"] {
        for o in objects.iter().filter(|o| o.kind == kind) {
            c.execute_batch(&format!("DROP {} IF EXISTS {}", kind.to_ascii_uppercase(), quote(&o.name))).map_err(db)?;
            if kind == "table" {
                c.execute("DELETE FROM sqlite_sequence WHERE name = ?1", [&o.name]).map_err(db)?;
            }
        }
    }
    c.execute_batch("DELETE FROM _hc_migrations; DELETE FROM _hc_history;").map_err(db)
}

/// What the rows of the tables among `objects` in `c` are, in one line (SHA-256 of each table's name and rows, the
/// tables by name, the rows as SQLite gives them): taken of the source's back end when the move copies it, kept in the
/// move's mark, so a start after a stop can tell a copy nobody wrote to since.
// ponytail: each table read whole, as `lines` reads; page by rowid if a back end's table outgrows memory.
pub fn fingerprint(c: &Connection, objects: &[Object]) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut names: Vec<&str> = objects.iter().filter(|o| o.kind == "table").map(|o| o.name.as_str()).collect();
    names.sort_unstable();
    let mut sum = Sha256::new();
    for name in names {
        sum.update(format!("{name}\n"));
        for row in lines(c, &format!("SELECT * FROM {}", quote(name)))? {
            sum.update(format!("{row:?}\n"));
        }
    }
    Ok(hex::encode(sum.finalize()))
}

/// After a stop: what `c` has of the back end that `other` has too, as it is there, taken out of `c` (`objects` of
/// each, `content` theirs), with the lines of `_hc_migrations` and `_hc_history` both have. The side the move is
/// undone or finished on: a back end of `c`'s own that is not the one that moved is left as it is. Its tables'
/// rows not as the move copied them (`copied`, their `fingerprint` then; none: not known), because another program
/// wrote there after the stop: all of it kept in `c`, nothing taken out, `Err` of its tables' names for the
/// server's log.
pub fn drop_same(c: &Connection, c_content: &[String], other: &Connection, other_content: &[String], copied: Option<&str>) -> Result<Result<Vec<String>, Vec<String>>, String> {
    let theirs = objects(other, other_content)?;
    let same: Vec<Object> = objects(c, c_content)?.into_iter().filter(|o| theirs.contains(o)).collect();
    let tables: Vec<String> = same.iter().filter(|o| o.kind == "table").map(|o| o.name.clone()).collect();
    if !tables.is_empty() && copied != Some(fingerprint(c, &same)?.as_str()) {
        return Ok(Err(tables));
    }
    for kind in ["trigger", "view", "index", "table"] {
        for o in same.iter().filter(|o| o.kind == kind) {
            c.execute_batch(&format!("DROP {} IF EXISTS {}", kind.to_ascii_uppercase(), quote(&o.name))).map_err(db)?;
            if kind == "table" {
                c.execute("DELETE FROM sqlite_sequence WHERE name = ?1", [&o.name]).map_err(db)?;
            }
        }
    }
    let migrations = "SELECT name, sha FROM _hc_migrations";
    let mine = lines(other, migrations)?;
    for l in lines(c, migrations)?.into_iter().filter(|l| mine.contains(l)) {
        c.execute("DELETE FROM _hc_migrations WHERE name = ?1 AND sha IS ?2", l).map_err(db)?;
    }
    let history = "SELECT at, actor, app_table, row_key, old_row, new_row FROM _hc_history";
    let mine = lines(other, history)?;
    for l in lines(c, history)?.into_iter().filter(|l| mine.contains(l)) {
        c.execute("DELETE FROM _hc_history WHERE at IS ?1 AND actor IS ?2 AND app_table IS ?3 AND row_key IS ?4 AND old_row IS ?5 AND new_row IS ?6", l).map_err(db)?;
    }
    Ok(Ok(same.into_iter().map(|o| o.name).collect()))
}
