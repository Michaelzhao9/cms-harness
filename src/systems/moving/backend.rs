//! A system's whole back end moved into a system's own database that is not the file it is in (`systems::moving`):
//! when either system keeps its content in its own database, the file cannot go whole (`appdata::relocate`), and the
//! back end's tables, with their rows, its indexes, triggers and views, and what the harness keeps of them there
//! (the migrations' record `_hc_migrations`, the changes made by hand `_hc_history`), are copied into the other one and
//! taken out of this one. The content's tables are not among them: they go with their collections (`ends`).
//!
//! A table is read a piece at a time in the order of its key (`each_row`), never whole, whatever its size. A full-text
//! index (fts5) is made again there from its own SQL and filled: its rows copied, or made again from the table it
//! indexes; the tables it keeps itself (`_data`, `_idx`, …) come with it, not as tables of their own.

use crate::db::{Connection, OptionalExtension, Value as Cell};

/// Something the back end made in its system's own database, as SQLite keeps it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Object {
    pub kind: String,
    pub name: String,
    pub sql: String,
}

/// What a copy added to the other database's `_hc_history`: the lines numbered `past + 1` to `past + last` (`last`
/// the highest number this one had). A start after a stop takes them out of the side that gives the back end up.
#[derive(Clone, Copy, Debug)]
pub struct Copied {
    pub past: i64,
    pub last: i64,
}

/// The rows a piece holds at most, and the bytes a piece aims at: what `each_row` holds at once.
const MOST: usize = 4096;
const AIM: usize = 4 << 20;

/// The tables an fts5 index keeps for itself, `<index>_<suffix>`: made with it.
const SHADOWS: [&str; 5] = ["data", "idx", "content", "docsize", "config"];

fn db(e: crate::db::Error) -> String {
    e.to_string()
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The module a virtual table is made by (`fts5`, `rtree`, …), lower case; none for any other object.
fn module(o: &Object) -> Option<String> {
    let upper = o.sql.to_ascii_uppercase();
    if o.kind != "table" || !upper.starts_with("CREATE VIRTUAL") {
        return None;
    }
    let at = upper.find("USING")? + "USING".len();
    Some(o.sql[at..].trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect::<String>().to_ascii_lowercase())
}

/// What the back end made in database `c`, in the order it was made: everything but SQLite's own, the harness's
/// (`_hc_…`, `hc:…`), the content's tables (`content`: `_collections` and the tables it names, for a system that
/// keeps its content there), and the tables an fts5 index keeps for itself.
pub fn objects(c: &Connection, content: &[String]) -> Result<Vec<Object>, String> {
    let mut st = c.prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master ORDER BY rowid").map_err(db)?;
    let all: Vec<Object> = st.query_map([], |r| Ok(Object { kind: r.get(0)?, name: r.get(1)?, sql: r.get(2)? })).map_err(db)?.collect::<Result<_, _>>().map_err(db)?;
    let harness = |n: &str| ["_hc_", "hc:", "sqlite_"].iter().any(|p| n.starts_with(p)) || content.iter().any(|t| t == n);
    let shadows: Vec<String> = all.iter().filter(|o| module(o).as_deref() == Some("fts5")).flat_map(|v| SHADOWS.map(|s| format!("{}_{s}", v.name).to_ascii_lowercase())).collect();
    Ok(all.into_iter().filter(|o| !harness(&o.name) && !o.sql.is_empty() && !(o.kind == "table" && shadows.contains(&o.name.to_ascii_lowercase()))).collect())
}

/// Refused, in words, for a virtual table among `objects` made by another module than fts5: what makes it and keeps
/// its rows is the module's, not a table's.
pub fn no_virtual(objects: &[Object]) -> Result<(), String> {
    match objects.iter().find_map(|o| module(o).filter(|m| m != "fts5").map(|m| (o, m))) {
        Some((v, m)) => Err(format!(
            "后端在系统自己的数据库里有一张 {m} 虚拟表 {}：这种表还不能跟着后端搬到另一个数据库里（全文索引 fts5 可以）。先写一个迁移在这边去掉它，挪过去以后在那边再建、再填",
            v.name
        )),
        None => Ok(()),
    }
}

/// `objects` copied from `from` into `to` (both in a transaction of their own): its tables with their rows (by their
/// columns, generated ones made again there; each row's rowid kept where no `INTEGER PRIMARY KEY` stands for it) and
/// their next ids, fts5 indexes made again (their rows copied, or made again from the table they index); then the
/// rest in the order it was made; and the lines of `_hc_migrations` and `_hc_history`, the latter after `to`'s own
/// (renumbered, with what each undoes). Refused, in words, for a virtual table of another module, a contentless fts5
/// index, or a name `to` has already.
pub fn copy(to: &Connection, from: &Connection, objects: &[Object]) -> Result<Copied, String> {
    no_virtual(objects)?;
    for o in objects {
        let taken: i64 = to.query_row("SELECT count(*) FROM sqlite_master WHERE lower(name) = lower(?1)", [&o.name], |r| r.get(0)).map_err(db)?;
        if taken > 0 {
            return Err(format!("要去的系统自己的数据库里已经有叫 {} 的表或者索引，和后端建的同名：先在一边改掉名字，再挪", o.name));
        }
    }
    // An fts5 index that keeps no text of its own (it indexes another table, or none) is made again from that table
    // once every table is filled.
    let mut rebuilt = vec![];
    for t in objects.iter().filter(|o| o.kind == "table") {
        to.execute_batch(&t.sql).map_err(|e| format!("后端的表 {} 在要去的系统里建不起来：{e}", t.name))?;
        if module(t).is_some() {
            let own_text: i64 = from.query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND lower(name) = lower(?1)", [format!("{}_content", t.name)], |r| r.get(0)).map_err(db)?;
            if own_text == 0 {
                rebuilt.push(t.name.clone());
                continue;
            }
        }
        rows(from, to, &t.name)?;
        let seq: Option<i64> = from.query_row("SELECT seq FROM sqlite_sequence WHERE name = ?1", [&t.name], |r| r.get(0)).optional().map_err(db)?;
        if let Some(seq) = seq {
            to.execute("DELETE FROM sqlite_sequence WHERE name = ?1", [&t.name]).map_err(db)?;
            to.execute("INSERT INTO sqlite_sequence(name, seq) VALUES (?1, ?2)", crate::db::params![t.name, seq]).map_err(db)?;
        }
    }
    for v in rebuilt {
        let q = quote(&v);
        to.execute(&format!("INSERT INTO {q}({q}) VALUES ('rebuild')"), []).map_err(|e| match e.to_string().contains("contentless") {
            true => format!("后端的全文索引 {v} 不存原文（content=''）：到了那边没法照着原文再建，跟着后端搬不过去。先写一个迁移在这边去掉它，挪过去以后在那边再建、再填"),
            false => format!("后端的全文索引 {v} 在要去的系统里重建不起来：{e}"),
        })?;
    }
    for o in objects.iter().filter(|o| o.kind != "table") {
        to.execute_batch(&o.sql).map_err(|e| format!("后端的 {} {} 在要去的系统里建不起来：{e}", o.kind, o.name))?;
    }
    crate::appdata::sqlite_record_table(to).map_err(db)?;
    for line in lines(from, "SELECT name, applied_at, sha FROM _hc_migrations")? {
        to.execute("INSERT OR REPLACE INTO _hc_migrations(name, applied_at, sha) VALUES (?1, ?2, ?3)", line).map_err(db)?;
    }
    history(from, to)
}

/// `_hc_history`'s lines of `from`, after `to`'s: numbered on from the highest number `to` has given, and what each
/// undoes with them.
fn history(from: &Connection, to: &Connection) -> Result<Copied, String> {
    let past: i64 = to.query_row("SELECT max(coalesce((SELECT max(id) FROM _hc_history), 0), coalesce((SELECT seq FROM sqlite_sequence WHERE name = '_hc_history'), 0))", [], |r| r.get(0)).map_err(db)?;
    let last: i64 = from.query_row("SELECT coalesce(max(id), 0) FROM _hc_history", [], |r| r.get(0)).map_err(db)?;
    let mut st = to.prepare("INSERT INTO _hc_history(id, at, actor, app_table, row_key, old_row, new_row, undoes) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)").map_err(db)?;
    each_row(from, "_hc_history", "id, at, actor, app_table, row_key, old_row, new_row, undoes", "1", &[], &mut |_, mut line| {
        for i in [0, 7] {
            if let Cell::Integer(n) = line[i] {
                line[i] = Cell::Integer(n + past);
            }
        }
        st.execute(line).map(drop).map_err(db)
    })?;
    Ok(Copied { past, last })
}

/// Every row `sql` reads in `c`, its cells as stored: for `_hc_migrations`, one line per migration file the system
/// has.
fn lines(c: &Connection, sql: &str) -> Result<Vec<Vec<Cell>>, String> {
    let mut st = c.prepare(sql).map_err(db)?;
    let n = st.column_count();
    st.query_map([], |r| (0..n).map(|i| r.get_ref(i).cloned()).collect()).map_err(db)?.collect::<Result<_, _>>().map_err(db)
}

/// How table `table` of `c` is read a piece at a time: the key its rows are taken in the order of (its rowid, by a
/// name no column of it has; for a table without one, the columns of its primary key), and whether the rowid is a
/// value of its own a copy keeps (no `INTEGER PRIMARY KEY` stands for it).
pub struct Key {
    pub cols: Vec<String>,
    pub rowid: bool,
}

pub fn key(c: &Connection, table: &str) -> Result<Key, String> {
    let mut st = c.prepare("SELECT name, type, pk FROM pragma_table_xinfo(?1)").map_err(db)?;
    let info: Vec<(String, String, i64)> = st.query_map([table], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(db)?.collect::<Result<_, _>>().map_err(db)?;
    let mut pk: Vec<&(String, String, i64)> = info.iter().filter(|(_, _, k)| *k > 0).collect();
    pk.sort_by_key(|(_, _, k)| *k);
    let free = ["rowid", "_rowid_", "oid"].into_iter().find(|a| !info.iter().any(|(n, _, _)| n.eq_ignore_ascii_case(a)));
    if let Some(alias) = free.filter(|a| c.prepare(&format!("SELECT {a} FROM {} LIMIT 0", quote(table))).is_ok()) {
        let stands_for = pk.len() == 1 && pk[0].1.eq_ignore_ascii_case("INTEGER");
        return Ok(Key { cols: vec![alias.to_string()], rowid: !stands_for });
    }
    if pk.is_empty() {
        return Err(format!("后端的表 {table} 没有可以按顺序一段一段读的键（它的列占了 rowid、_rowid_、oid 三个名字，又没有主键）：先给它改个列名，再挪"));
    }
    Ok(Key { cols: pk.into_iter().map(|(n, _, _)| n.clone()).collect(), rowid: false })
}

/// What `each_row` gives each row to: the cells of its key, then the cells of `select`.
pub type Each<'a> = dyn FnMut(&[Cell], Vec<Cell>) -> Result<(), String> + 'a;

/// The cells `select` (a list of columns) gives of each row of `table` in `c` where `cond` holds (its arguments
/// `args`, `?1` on), in the order of the table's `key`, to `each` with the key's cells: a piece at a time, `MOST`
/// rows at most and no more than `AIM` bytes and one row, so the table is never in memory whole.
pub fn each_row(c: &Connection, table: &str, select: &str, cond: &str, args: &[Cell], each: &mut Each) -> Result<(), String> {
    let key = key(c, table)?;
    let k = key.cols.iter().map(|n| if key.rowid || ["rowid", "_rowid_", "oid"].contains(&n.as_str()) { n.clone() } else { quote(n) }).collect::<Vec<_>>().join(", ");
    let n = args.len();
    let marks = (n + 1..=n + key.cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    let first = format!("SELECT {k}, {select} FROM {} WHERE ({cond}) ORDER BY {k} LIMIT ?{}", quote(table), n + 1);
    let next = format!("SELECT {k}, {select} FROM {} WHERE ({cond}) AND ({k}) > ({marks}) ORDER BY {k} LIMIT ?{}", quote(table), n + key.cols.len() + 1);
    let (mut first_st, mut next_st) = (c.prepare(&first).map_err(db)?, c.prepare(&next).map_err(db)?);
    let width = first_st.column_count();
    let mut piece = 256;
    let mut last: Option<Vec<Cell>> = None;
    loop {
        let mut a = args.to_vec();
        let st = match &last {
            None => &mut first_st,
            Some(k) => {
                a.extend(k.iter().cloned());
                &mut next_st
            }
        };
        a.push(Cell::Integer(piece as i64));
        // Rows past `AIM` bytes are passed over, not kept: the next piece begins with them.
        let mut bytes = 0;
        let rows: Vec<Vec<Cell>> = st
            .query_map(a, |r| {
                if bytes >= AIM {
                    return Ok(None);
                }
                let row: Vec<Cell> = (0..width).map(|i| r.get_ref(i).cloned()).collect::<Result<_, _>>()?;
                bytes += size(&row);
                Ok(Some(row))
            })
            .map_err(db)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db)?
            .into_iter()
            .flatten()
            .collect();
        let (got, cut) = (rows.len(), bytes >= AIM);
        #[cfg(test)]
        HELD.with(|h| h.set(h.get().max(bytes)));
        for mut row in rows {
            let cells = row.split_off(key.cols.len());
            each(&row, cells)?;
            last = Some(row);
        }
        if got < piece && !cut {
            return Ok(());
        }
        piece = (AIM.saturating_mul(got) / bytes.max(1)).clamp(1, MOST);
    }
}

/// About how many bytes `row` holds.
fn size(row: &[Cell]) -> usize {
    row.iter()
        .map(|v| match v {
            Cell::Text(s) => s.len(),
            Cell::Blob(b) => b.len(),
            _ => 8,
        })
        .sum()
}

#[cfg(test)]
thread_local! {
    /// The most bytes a piece of `each_row` held, in this thread.
    static HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The rows of table `name` in `from`, into the same table in `to`, by the columns `to` has (not the generated ones),
/// with their rowid where it is a value of its own (`Key::rowid`).
fn rows(from: &Connection, to: &Connection, name: &str) -> Result<(), String> {
    let cols = to.columns(name).map_err(db)?;
    let key = key(from, name)?;
    let list = cols.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ");
    let width = cols.len() + usize::from(key.rowid);
    let marks = (1..=width).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    let head = if key.rowid { format!("{}, ", key.cols[0]) } else { String::new() };
    let mut st = to.prepare(&format!("INSERT INTO {}({head}{list}) VALUES ({marks})", quote(name))).map_err(db)?;
    each_row(from, name, &list, "1", &[], &mut |k, row| {
        let cells: Vec<Cell> = if key.rowid { k.iter().cloned().chain(row).collect() } else { row };
        st.execute(cells).map(drop).map_err(|e| format!("后端的表 {name} 的行写不进要去的系统：{e}"))
    })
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
/// tables by name, the rows in the order of their key, read a piece at a time): taken of the source's back end when
/// the move copies it, kept in the move's mark, so a start after a stop can tell a copy nobody wrote to since.
pub fn fingerprint(c: &Connection, objects: &[Object]) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut names: Vec<&str> = objects.iter().filter(|o| o.kind == "table").map(|o| o.name.as_str()).collect();
    names.sort_unstable();
    let mut sum = Sha256::new();
    for name in names {
        sum.update(format!("{name}\n"));
        each_row(c, name, "*", "1", &[], &mut |_, row| {
            sum.update(format!("{row:?}\n"));
            Ok(())
        })?;
    }
    Ok(hex::encode(sum.finalize()))
}

/// After a stop: what `c` has of the back end that `other` has too, as it is there, taken out of `c` (`objects` of
/// each, `content` theirs), with the lines of `_hc_migrations` both have and the lines of `_hc_history` the move
/// copied (`history`, their numbers in `c`). The side the move is undone or finished on: a back end of `c`'s own
/// that is not the one that moved is left as it is. Its tables' rows not as the move copied them (`copied`, their
/// `fingerprint` then; none: not known), because another program wrote there after the stop: all of it kept in `c`,
/// nothing taken out, `Err` of its tables' names for the server's log.
pub fn drop_same(c: &Connection, c_content: &[String], other: &Connection, other_content: &[String], copied: Option<&str>, history: Option<std::ops::RangeInclusive<i64>>) -> Result<Result<Vec<String>, Vec<String>>, String> {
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
    if let Some(r) = history {
        c.execute("DELETE FROM _hc_history WHERE id BETWEEN ?1 AND ?2", [*r.start(), *r.end()]).map_err(db)?;
    }
    Ok(Ok(same.into_iter().map(|o| o.name).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tables(c: &Connection, sql: &str) -> Vec<Vec<Cell>> {
        lines(c, sql).unwrap()
    }

    /// Tables read in pieces across the boundaries of their pieces: a table without rowid keyed by two columns,
    /// the first the same for long runs of rows, and a table whose rowids have gaps; every row comes over, in order,
    /// rowids kept where no `INTEGER PRIMARY KEY` stands for them.
    #[test]
    fn tables_go_whole_across_the_pieces_they_are_read_in() {
        let (from, to) = (Connection::open_in_memory().unwrap(), Connection::open_in_memory().unwrap());
        for c in [&from, &to] {
            crate::appdata::sqlite_record_table(c).unwrap();
        }
        from.execute_batch(
            "CREATE TABLE pairs(shelf TEXT, slot INTEGER, what TEXT, PRIMARY KEY (shelf, slot)) WITHOUT ROWID;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 9000)
             INSERT INTO pairs SELECT 'shelf ' || (i / 1000), i % 1000, 'x' || i FROM n;
             CREATE TABLE notes(label TEXT PRIMARY KEY, body TEXT);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 9000)
             INSERT INTO notes(rowid, label, body) SELECT i * 3, 'l' || i, printf('%.*c', i % 50, 'y') FROM n;
             DELETE FROM notes WHERE rowid % 7 = 0;",
        )
        .unwrap();
        let objects = objects(&from, &[]).unwrap();
        copy(&to, &from, &objects).unwrap();
        for sql in ["SELECT * FROM pairs ORDER BY shelf, slot", "SELECT rowid, * FROM notes ORDER BY rowid"] {
            let (a, b) = (tables(&from, sql), tables(&to, sql));
            assert!(a.len() > 7000, "{sql}");
            assert!(a == b, "{sql}: {} rows here, {} there", a.len(), b.len());
        }
    }

    /// Rows that grow from a few bytes to a megabyte each: a piece holds about `AIM` bytes and one row more, not
    /// as many big rows as small ones came before them.
    #[test]
    fn a_piece_of_large_rows_after_small_ones_holds_about_its_bytes() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE files(id INTEGER PRIMARY KEY, body BLOB);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 300)
             INSERT INTO files SELECT i, CASE WHEN i <= 250 THEN x'00' ELSE zeroblob(1048576) END FROM n;",
        )
        .unwrap();
        HELD.with(|h| h.set(0));
        let mut ids = vec![];
        each_row(&c, "files", "body", "1", &[], &mut |k, _| {
            ids.push(k[0].clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(ids, (1..=300).map(Cell::Integer).collect::<Vec<_>>());
        let held = HELD.with(|h| h.get());
        assert!(held <= AIM + (1 << 20), "a piece held {held} bytes");
    }
}
