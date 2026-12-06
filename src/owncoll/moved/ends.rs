//! An 端 moved from one system into another (`systems::moving`) when either keeps its content in its own database:
//! the collections that go with it leave the one's database (`let_go`) and become tables of the other's
//! (`take_in`), with their rows, the rows the harness holds back too. The tables of the collections that stay are
//! not touched, nor what the system's own back end put on them.

use super::{cells, columns, create, db, every, few, live, located, log_triggers, moved_defs, open, repeats, said, setting, top, upsert, Kind, DEFS_FIXED, LONG, SEEN};
use crate::db::{params, Connection, OptionalExtension};
use crate::owndb::{Begin, Driver, Sqlite, Want};
use crate::schema::CollectionDef;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

/// `DEFS_FIXED` taken away, for the move's own lines in `_collections`; made again after them.
const DEFS_OPEN: &str = "DROP TRIGGER IF EXISTS _hc_collections_in; DROP TRIGGER IF EXISTS _hc_collections_out; DROP TRIGGER IF EXISTS _hc_collections_up;";

/// A row of the system's database the harness holds back (`own_held`), with its cells by column, as it goes.
pub struct Held {
    pub tbl: String,
    pub id: i64,
    pub why: String,
    pub draft: bool,
    pub row: serde_json::Map<String, Value>,
}

/// The system's own database of data.db `data`, open for writing for the whole of a move (`LONG`). Caught up before
/// (`catch_up_on`, committed as every write is, the system's database first), so that the move's transaction there
/// holds the move alone: what it writes in the one that commits last (the source's, `systems::moving`) is only what
/// a start takes away again. Refused when another program wrote there since. Nothing for a system whose content is
/// in data.db.
pub fn opened(data: &Connection) -> Result<Option<Sqlite>, String> {
    let Some((home, name)) = located(data)? else { return Ok(None) };
    let mut app = writing(&home, &name)?;
    let seen: i64 = setting(data, SEEN)?.and_then(|s| s.parse().ok()).unwrap_or(0);
    let behind = (|| {
        let waiting = data.query_row("SELECT EXISTS (SELECT 1 FROM own_out)", [], |r| r.get::<_, bool>(0)).map_err(db)?;
        Ok::<_, String>(waiting || !few(&mut app, "SELECT n FROM _hc_changes WHERE n > ? LIMIT 1", &[json!(seen)])?.is_empty())
    })();
    match behind {
        Ok(false) => Ok(Some(app)),
        Ok(true) => {
            app.rollback();
            Err(format!("系统“{name}”自己的数据库刚刚又被别的程序写过，再挪一次"))
        }
        Err(e) => {
            app.rollback();
            Err(e)
        }
    }
}

/// System `name`'s own database (a SQLite file, in data folder `home`), open for writing for the whole of a move
/// (`LONG`), as a run's connection to it is (`owndb::Sqlite`): the move reads and writes it as a run does, and copies
/// a back end's tables from it row by row (`Sqlite::conn`).
pub fn writing(home: &std::path::Path, name: &str) -> Result<Sqlite, String> {
    let Some(file) = crate::appdata::file(home, name) else { return Err(crate::appdata::not_here(name, "它不能跟着搬到别的系统")) };
    let mut app = Sqlite::new(crate::appdata::open_file(&file, name)?);
    app.stop_at(Some(std::time::Instant::now() + LONG));
    app.begin(Begin::Write).map_err(said)?;
    Ok(app)
}

/// What leaves the system's database `app` with the collections `names` (`going`): the rows of theirs data.db holds
/// back, and the definitions their tables there follow (a deleted collection's too, whose table stays there until it
/// is live again).
pub struct Going {
    pub held: Vec<Held>,
    pub defs: BTreeMap<String, CollectionDef>,
}

/// Before the collections `names` leave the system's database `app`: why they cannot (`Err`), or what goes with them.
/// They cannot while anything there that is not the harness's is on one of their tables or names one (an index, a
/// trigger, a view, another table's reference): the system's own back end made it, and it stays with that system;
/// unless the back end goes too (`back_end`), when it is a collection that stays that nothing of the back end's may be
/// on or name. Nor while a live collection's table there follows another definition than the live one (a release
/// stopped between its two commits, which the next start publishes again).
pub fn going(app: &mut dyn Driver, data: &Connection, names: &[String], back_end: bool) -> Result<Going, String> {
    let there = moved_defs(app)?;
    let defs = crate::changes::live_defs(data)?;
    if let Some(n) = names.iter().find(|n| defs.iter().find(|(d, _)| d == *n).is_some_and(|(_, d)| there.get(*n) != Some(d))) {
        return Err(format!("系统自己数据库里集合 {n} 的表和网站上的定义不一样（上一次发布停在了一半，下次启动会重新发布）：重启一次再挪"));
    }
    let staying: Vec<String> = there.keys().filter(|n| !names.contains(n)).cloned().collect();
    let watched = if back_end { &staying } else { names };
    let objects = every(app, "SELECT rowid AS k, type, name, tbl_name, coalesce(sql, '') AS sql FROM sqlite_master WHERE rowid >= ? ORDER BY rowid", "k", i64::MIN)?;
    let mut theirs = vec![];
    for o in &objects {
        let s = |k: &str| o[k].as_str().unwrap_or_default().to_string();
        let (kind, name, on, sql) = (s("type"), s("name"), s("tbl_name"), s("sql"));
        // The harness's: its log, its triggers and indexes, `_collections`, and the collections' tables (made from
        // their definitions, whose fields may have any name).
        let harness = ["_hc_", "hc:", "sqlite_"].iter().any(|p| name.starts_with(p)) || name == "_collections" || (kind == "table" && there.contains_key(&name));
        if harness {
            continue;
        }
        if let Some(n) = watched.iter().find(|n| on.eq_ignore_ascii_case(n) || mentions(&sql, n)) {
            theirs.push(format!("{kind} {name}（{n}）"));
        }
    }
    if !theirs.is_empty() && back_end {
        return Err(format!(
            "后端要整个跟着走，可它在系统自己的数据库里建的东西用到留下的集合：{}。到了那边找不到那些表：先写一个迁移在这边去掉它们，或者让那些集合也跟着这个端走，再挪",
            theirs.join("、")
        ));
    }
    if !theirs.is_empty() {
        return Err(format!(
            "系统自己的数据库里，跟着走的集合的表上有系统自己的后端建的东西：{}。它们是那个系统的迁移建的，跟着系统留下：先写一个迁移在那边去掉它们，再挪",
            theirs.join("、")
        ));
    }
    let mut out = vec![];
    for n in names {
        let mut st = data.prepare("SELECT id, why, draft FROM own_held WHERE tbl = ?1 ORDER BY id").map_err(db)?;
        let lines: Vec<(i64, String, bool)> = st.query_map([n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(db)?.collect::<Result<_, _>>().map_err(db)?;
        for (id, why, draft) in lines {
            let rows = few(app, &format!("SELECT * FROM {} WHERE id = ?", Kind::Sqlite.quote(n)), &[json!(id)])?;
            if let Some(Value::Object(row)) = rows.into_iter().next() {
                out.push(Held { tbl: n.clone(), id, why, draft, row });
            }
        }
    }
    Ok(Going { held: out, defs: there.into_iter().filter(|(n, _)| names.contains(n)).collect() })
}

/// Whether SQL text `sql` names `word` (a table's name, ASCII) as a whole name, in any case.
pub fn mentions(sql: &str, word: &str) -> bool {
    let (sql, word) = (sql.to_ascii_lowercase(), word.to_ascii_lowercase());
    let part = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii());
    sql.match_indices(&word).any(|(at, _)| !part(sql[..at].chars().next_back()) && !part(sql[at + word.len()..].chars().next()))
}

/// The collections `names` out of the system's database: their tables (with what is on them, the harness's alone,
/// `going`), their lines in `_collections` and in the log.
pub fn drop_tables(app: &mut dyn Driver, names: &[String]) -> Result<(), String> {
    app.batch(DEFS_OPEN).map_err(said)?;
    for n in names {
        app.batch(&format!("DROP TABLE IF EXISTS {}", Kind::Sqlite.quote(n))).map_err(said)?;
        app.run("DELETE FROM _collections WHERE name = ?", &[json!(n)], Want::Run).map_err(said)?;
        app.run("DELETE FROM _hc_changes WHERE tbl = ?", &[json!(n)], Want::Run).map_err(said)?;
    }
    app.batch(DEFS_FIXED).map_err(said)
}

/// The collections `names` made tables of the system's database, as a release makes a new one (`follow`): each with
/// every record data.db's transaction `data` has live in it (the move has just written them there), and the rows held
/// back that come with them (`held`: written over a record's, and held here as they were there); then its indexes,
/// the log's triggers, its next id past every id data.db has given, and its line in `_collections`. Nothing goes in
/// the log. Each live one follows its live definition; one that is not live follows the definition its table followed
/// where it comes from (`theirs`, a deleted collection's), and has no table without one. Refused when a name or an
/// id there is taken: a collection's that is not live too, which a release would make a table of.
pub fn take_in(app: &mut dyn Driver, data: &Connection, names: &[String], held: &[Held], theirs: &BTreeMap<String, CollectionDef>) -> Result<(), String> {
    let current: BTreeMap<String, CollectionDef> = crate::changes::live_defs(data)?.into_iter().filter(|(n, _)| names.contains(n)).collect();
    let defs: Vec<CollectionDef> = names.iter().filter_map(|n| current.get(n).or_else(|| theirs.get(n)).cloned()).collect();
    for n in names {
        if !few(app, "SELECT name FROM sqlite_master WHERE lower(name) = lower(?)", &[json!(n)])?.is_empty() {
            return Err(format!("要去的系统自己的数据库里已经有一张叫 {n} 的表，和跟着走的集合同名：先在那边给那张表换个名字，或者给集合换个名字"));
        }
    }
    // An id a row there holds already (another program's, held back) is no record's that comes; nor the other way.
    let all = json!(names).to_string();
    let taken: Option<(String, i64)> = data
        .query_row(
            "SELECT tbl, id FROM own_held WHERE id IN (SELECT id FROM records WHERE collection IN (SELECT value FROM json_each(?1))) LIMIT 1",
            [&all],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db)?;
    let mut clash = taken;
    let mine = "SELECT EXISTS (SELECT 1 FROM own_held WHERE id = ?1) OR EXISTS (SELECT 1 FROM records WHERE id = ?1 AND collection NOT IN (SELECT value FROM json_each(?2)))";
    for h in held {
        if clash.is_none() && data.query_row(mine, params![h.id, all], |r| r.get::<_, bool>(0)).map_err(db)? {
            clash = Some((h.tbl.clone(), h.id));
        }
    }
    if let Some((tbl, id)) = clash {
        return Err(format!("编号 {id} 在两个系统里都有（集合 {tbl}，有一边那一行没有放到网站上）：先在系统自己的数据库里改掉那一行的编号或者删掉它，再挪"));
    }
    let top = top(data)?;
    app.batch(DEFS_OPEN).map_err(said)?;
    for def in &defs {
        let name = &def.name;
        let made = create(Kind::Sqlite, def);
        app.batch(&made[0]).map_err(said)?;
        let sql = upsert(def);
        let theirs: HashSet<i64> = held.iter().filter(|h| h.tbl == *name).map(|h| h.id).collect();
        for (_, rec) in live(data, "collection = ?1", crate::db::Value::Text(name.clone()))? {
            if !rec["id"].as_i64().is_some_and(|id| theirs.contains(&id)) {
                app.run(&sql, &cells(def, &rec), Want::Run).map_err(|e| format!("集合 {name} 的记录 {} 写不进要去的系统自己的数据库：{}", rec["id"], e.said))?;
            }
        }
        for h in held.iter().filter(|h| h.tbl == *name) {
            let row: Vec<Value> = columns(def).iter().map(|c| h.row.get(*c).cloned().unwrap_or(Value::Null)).collect();
            app.run(&sql, &row, Want::Run).map_err(|e| format!("集合 {name} 没有放到网站上的那一行 {} 写不进要去的系统自己的数据库：{}", h.id, e.said))?;
        }
        let repeats = repeats(app, def)?;
        if !repeats.is_empty() {
            return Err(format!("唯一的字段有重复的值（算上没放到网站上的行），在要去的系统自己的数据库里建不了唯一的索引：{}", repeats.join("；")));
        }
        app.batch(&made[1..].join(";\n")).map_err(said)?;
        app.batch(&log_triggers(def)).map_err(said)?;
        app.run("INSERT INTO sqlite_sequence(name, seq) SELECT ?1, ?2 WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = ?1)", &[json!(name), json!(top)], Want::Run).map_err(said)?;
        app.run("INSERT INTO _collections(name, definition) VALUES (?, ?)", &[json!(name), json!(json!(def).to_string())], Want::Run).map_err(said)?;
    }
    app.batch(DEFS_FIXED).map_err(said)?;
    // Every collection table's next id past the ids that came, the ones there before included.
    app.run("UPDATE sqlite_sequence SET seq = ? WHERE seq < ? AND name IN (SELECT name FROM _collections)", &[json!(top), json!(top)], Want::Run).map_err(said)?;
    for h in held {
        data.execute("INSERT INTO own_held(tbl, id, why, draft) VALUES (?1, ?2, ?3, ?4)", params![h.tbl, h.id, h.why, h.draft]).map_err(db)?;
    }
    // The move's inserts into data.db put the records in its outbox; they are there now. `opened` emptied it in
    // this transaction before.
    data.execute("DELETE FROM own_out", []).map(drop).map_err(db)
}

/// After a move that stopped between its commits (`systems::moving`): of the collections `names`, those whose table
/// system `data`'s own database has and data.db does not (not even deleted: the move took it away, or never brought
/// it) are taken out of that database, so it agrees with data.db again. One another program wrote to since data.db
/// last looked (a line of its log past `own_seen`) stays, with its rows, as a table of the system's own: the harness
/// takes it for content no longer (its line in `_collections`, its triggers and its log lines go). Which went, and
/// which stayed.
pub fn settle(data: &Connection, names: &[String]) -> Result<(Vec<String>, Vec<String>), String> {
    let Some((home, name)) = located(data)? else { return Ok((vec![], vec![])) };
    // data.db's write lock first, as everywhere.
    let tx = data.savepoint("hc_end_settle").map_err(db)?;
    let mut app = open(&home, &name, LONG)?;
    app.begin(Begin::Write).map_err(said)?;
    let done = (|| {
        let seen: i64 = setting(data, SEEN)?.and_then(|s| s.parse().ok()).unwrap_or(0);
        let there = moved_defs(&mut *app)?;
        let (mut gone, mut kept) = (vec![], vec![]);
        for n in names.iter().filter(|n| there.contains_key(*n)) {
            if data.query_row("SELECT EXISTS (SELECT 1 FROM collections WHERE name = ?1)", [n], |r| r.get::<_, bool>(0)).map_err(db)? {
                continue;
            }
            match few(&mut *app, "SELECT n FROM _hc_changes WHERE tbl = ? AND n > ? LIMIT 1", &[json!(n), json!(seen)])?.is_empty() {
                true => gone.push(n.clone()),
                false => kept.push(n.clone()),
            }
        }
        drop_tables(&mut *app, &gone)?;
        for n in &kept {
            app.batch(DEFS_OPEN).map_err(said)?;
            app.run("DELETE FROM _collections WHERE name = ?", &[json!(n)], Want::Run).map_err(said)?;
            app.batch(DEFS_FIXED).map_err(said)?;
            for t in few(&mut *app, "SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ? AND substr(name, 1, 4) = '_hc_'", &[json!(n)])? {
                app.batch(&format!("DROP TRIGGER {}", Kind::Sqlite.quote(t["name"].as_str().unwrap_or_default()))).map_err(said)?;
            }
            app.run("DELETE FROM _hc_changes WHERE tbl = ?", &[json!(n)], Want::Run).map_err(said)?;
        }
        Ok((gone, kept))
    })();
    match done {
        Ok(out) => {
            app.commit().map_err(said)?;
            tx.release().map_err(db)?;
            Ok(out)
        }
        Err(e) => {
            app.rollback();
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_name_is_found_whole_in_sql_text() {
        assert!(super::mentions("CREATE VIEW v AS SELECT * FROM \"Tasks\"", "tasks"));
        assert!(super::mentions("create trigger t after insert on posts begin insert into tasks(title) values (1); end", "tasks"));
        assert!(!super::mentions("CREATE VIEW v AS SELECT * FROM my_tasks, tasks2", "tasks"));
    }
}
