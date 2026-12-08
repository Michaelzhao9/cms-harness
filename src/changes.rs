//! Draft state: every object has a published copy and a draft copy; these functions move the draft.

use crate::auth::Actor;
use crate::schema::CollectionDef;
use crate::db::{params, Value as Sql, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    Collection(String),
    Record(i64),
    View(String),
    Notes,
    /// A site file, by path.
    File(String),
    /// A site option that goes live on publish, like `member_login`.
    Setting(String),
}

/// Site options that are drafted and published like everything else.
pub const SETTINGS: &[(&str, &str)] = &[("site_name", "站点名称"), ("languages", "网站语言"), ("strings", "站点文字翻译"), ("member_login", "会员登录"), ("member_signup", "访客自己注册"), ("import_map", "网站的 import map"), ("script_origins", "网站允许的脚本来源"), ("canvas", "网页上的手动调整"), ("ends", "端"), ("timers", "定时任务"), ("routines", "例行任务"), ("as_is", "原样包进来的前端"), ("held_back", "不对外提供的文件"), ("un_held", "放开给访客的文件")];

impl Target {
    pub fn parse(s: &str) -> Result<Target, String> {
        let bad = || format!("对象标识“{s}”不合法：请使用 collection:<名字>、record:<编号>、records:<集合名>（这个集合所有待发布的记录）、view:<名字>、file:<路径>、setting:<名字>（{}）或 notes。", SETTINGS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join("、"));
        if s == "notes" {
            return Ok(Target::Notes);
        }
        match s.split_once(':').ok_or_else(bad)? {
            ("collection", n) if crate::schema::valid_name(n) => Ok(Target::Collection(n.into())),
            ("view", n) if crate::schema::valid_name(n) => Ok(Target::View(n.into())),
            ("record", n) => n.parse().map(Target::Record).map_err(|_| bad()),
            ("file", p) if crate::site::check_path(p).is_ok() => Ok(Target::File(p.into())),
            ("setting", k) if SETTINGS.iter().any(|(n, _)| *n == k) => Ok(Target::Setting(k.into())),
            _ => Err(bad()),
        }
    }

    /// (table, key column, key value, has draft_deleted column)
    fn row(&self) -> (&'static str, &'static str, Sql, bool) {
        match self {
            Target::Collection(n) => ("collections", "name", Sql::Text(n.clone()), true),
            Target::Record(id) => ("records", "id", Sql::Integer(*id), true),
            Target::View(n) => ("views", "name", Sql::Text(n.clone()), true),
            Target::Notes => ("notes", "id", Sql::Integer(1), false),
            Target::File(p) => ("site_files", "path", Sql::Text(p.clone()), true),
            Target::Setting(k) => ("options", "key", Sql::Text(k.clone()), true),
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Target::Collection(n) => write!(f, "collection:{n}"),
            Target::Record(id) => write!(f, "record:{id}"),
            Target::View(n) => write!(f, "view:{n}"),
            Target::Notes => write!(f, "notes"),
            Target::File(p) => write!(f, "file:{p}"),
            Target::Setting(k) => write!(f, "setting:{k}"),
        }
    }
}

pub use crate::query::status;

fn db(target: &Target, e: crate::db::Error) -> String {
    format!("读写“{target}”失败：{e}")
}

fn missing(target: &Target) -> String {
    format!("“{target}”不存在，请检查名字或编号。")
}

/// Records carry `updated_at`, which a write refreshes. A draft, written or dropped, moves it only on a record
/// with no live copy: on a live one it is the live copy's time, what a visitor's answer says (`_updated_at`), and
/// a kept answer is made again only when the live copy changes (`cache::TRIGGERS`).
fn touch(target: &Target) -> &'static str {
    if matches!(target, Target::Record(_)) { ", updated_at = CASE WHEN published IS NULL THEN datetime('now') ELSE updated_at END" } else { "" }
}

pub fn save_draft(conn: &Connection, actor: &Actor, target: &Target, doc: &Value, note: &str) -> Result<(), String> {
    let (table, key, val, has_dd) = target.row();
    let doc = doc.to_string();
    let reset = if has_dd { ", draft_deleted = 0" } else { "" };
    // A record's draft remembers the live copy it was last written against: publishing then sees what the site
    // changed after that. Writing the draft again is deciding again, against what is live now.
    // A new address waits with the draft (`routes::rename`): written again, the draft keeps it. One with no draft
    // to wait with (left by a draft dropped before `clear_draft` took it along) is not picked up by a new draft.
    let slug = if matches!(target, Target::Record(_)) { ", draft_slug = CASE WHEN draft IS NULL THEN NULL ELSE draft_slug END, draft_base = published" } else { "" };
    let reset = format!("{reset}{slug}{}", touch(target));
    let n = conn
        .execute(
            &format!("UPDATE {table} SET draft = ?1, draft_actor = ?2, draft_note = ?3{reset} WHERE {key} = ?4"),
            params![doc, actor.name, note, val],
        )
        .map_err(|e| db(target, e))?;
    if n > 0 {
        return Ok(());
    }
    if matches!(target, Target::Record(_)) {
        return Err(missing(target));
    }
    conn.execute(
        &format!("INSERT INTO {table}({key}, draft, draft_actor, draft_note) VALUES(?1, ?2, ?3, ?4)"),
        params![val, doc, actor.name, note],
    )
    .map_err(|e| db(target, e))?;
    Ok(())
}

/// (has a published copy, has ever been published). A record deleted after being live has neither a published
/// copy nor a draft, but it has history: its row is a tombstone that keeps the id restorable.
fn liveness(conn: &Connection, target: &Target) -> Result<(bool, bool), String> {
    let (table, key, val, _) = target.row();
    let live: bool = conn
        .query_row(&format!("SELECT published IS NOT NULL FROM {table} WHERE {key} = ?1"), [val], |r| r.get(0))
        .map_err(|e| match e {
            crate::db::Error::QueryReturnedNoRows => missing(target),
            e => db(target, e),
        })?;
    let history: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM versions WHERE target = ?1)", [target.to_string()], |r| r.get(0))
        .map_err(|e| db(target, e))?;
    Ok((live, live || history))
}

/// Clears the draft and any pending deletion, leaving the published copy (or the tombstone) as it is.
fn clear_draft(conn: &Connection, target: &Target) -> Result<(), String> {
    let (table, key, val, has_dd) = target.row();
    let reset = if has_dd { ", draft_deleted = 0" } else { "" };
    let reset = if matches!(target, Target::Record(_)) { format!("{reset}, draft_slug = NULL, draft_base = NULL, draft_owner = NULL") } else { reset.to_string() };
    let reset = format!("{reset}{}", touch(target));
    conn.execute(&format!("UPDATE {table} SET draft = NULL, draft_actor = NULL, draft_note = NULL{reset} WHERE {key} = ?1"), [val])
        .map_err(|e| db(target, e))?;
    Ok(())
}

/// A record's draft taken away while its row stays, even one never published: what taking a new record back by
/// hand leaves (`hand`), so doing it again has the row, and its number, to put the draft back into. Without a
/// draft or a live copy the row is a tombstone, as a record deleted after being live is.
pub fn set_aside(conn: &Connection, target: &Target) -> Result<(), String> {
    clear_draft(conn, target)
}

/// Delete the row of a never-published object (and, for a collection, its records).
fn remove_row(conn: &Connection, target: &Target) -> Result<(), String> {
    let (table, key, val, _) = target.row();
    if let Target::Collection(n) = target {
        conn.execute("DELETE FROM records WHERE collection = ?1", [n]).map_err(|e| db(target, e))?;
    }
    conn.execute(&format!("DELETE FROM {table} WHERE {key} = ?1"), [val]).map_err(|e| db(target, e))?;
    Ok(())
}

pub fn mark_deleted(conn: &Connection, actor: &Actor, target: &Target, note: &str) -> Result<(), String> {
    let tx = conn.unchecked_transaction().map_err(|e| db(target, e))?;
    mark_deleted_in(&tx, actor, target, note)?;
    tx.commit().map_err(|e| db(target, e))
}

/// `mark_deleted` inside a transaction the caller holds.
pub fn mark_deleted_in(tx: &Connection, actor: &Actor, target: &Target, note: &str) -> Result<(), String> {
    if matches!(target, Target::Notes) {
        return Err("说明不能删除，请直接修改它的内容。".into());
    }
    let (live, ever) = liveness(tx, target)?;
    if !ever {
        remove_row(tx, target)?;
    } else if !live {
        // A tombstone whose restored draft is being dropped again: back to the tombstone.
        clear_draft(tx, target)?;
    } else {
        if let Target::Collection(name) = target {
            // The deletion replaces any pending definition: record drafts go back to the live definition first,
            // so restoring the collection later starts from a consistent state.
            back_to_live(tx, name, "删除集合")?;
        }
        let (table, key, val, _) = target.row();
        // For a collection the deletion replaces its pending definition, which was just undone above.
        let drop_def = if matches!(target, Target::Collection(_)) { ", draft = NULL" } else { "" };
        tx.execute(
            &format!("UPDATE {table} SET draft_deleted = 1{drop_def}, draft_actor = ?1, draft_note = ?2{} WHERE {key} = ?3", touch(target)),
            params![actor.name, note, val],
        )
        .map_err(|e| db(target, e))?;
    }
    Ok(())
}

pub fn discard(conn: &Connection, target: &Target) -> Result<(), String> {
    let tx = conn.unchecked_transaction().map_err(|e| db(target, e))?;
    discard_in(&tx, target)?;
    tx.commit().map_err(|e| db(target, e))
}

/// `discard` inside a transaction the caller holds.
pub fn discard_in(tx: &Connection, target: &Target) -> Result<(), String> {
    if !liveness(tx, target)?.1 && !matches!(target, Target::Notes) {
        if let Target::Collection(name) = target {
            // Discarding a collection that was never published would wipe its records without the count that
            // delete_collection asks for.
            let count = record_count(tx, name)?;
            if count > 0 {
                return Err(format!(
                    "集合“{name}”从未发布，放弃它会连同 {count} 条记录一起清除、无法恢复：确认要这样做，请改用 delete_collection 并加上 confirm: {count}。"
                ));
            }
        }
        remove_row(tx, target)
    } else {
        if let Target::Collection(name) = target {
            back_to_live(tx, name, "放弃集合的草稿")?;
        }
        clear_draft(tx, target)
    }
}

struct CollRow {
    published: Option<String>,
    draft: Option<String>,
    draft_deleted: bool,
    deleted: bool,
}

fn coll_row(conn: &Connection, name: &str) -> Result<Option<CollRow>, String> {
    conn.query_row("SELECT published, draft, draft_deleted, deleted FROM collections WHERE name = ?1", [name], |r| {
        Ok(CollRow { published: r.get(0)?, draft: r.get(1)?, draft_deleted: r.get(2)?, deleted: r.get(3)? })
    })
    .optional()
    .map_err(|e| format!("读取集合“{name}”失败：{e}"))
}

fn coll_row_required(conn: &Connection, name: &str) -> Result<CollRow, String> {
    coll_row(conn, name)?.ok_or_else(|| format!("集合“{name}”不存在，请检查名字。"))
}

fn parse_def(name: &str, json: &str) -> Result<CollectionDef, String> {
    let def: CollectionDef = serde_json::from_str(json)
        .map_err(|e| format!("集合“{name}”的定义这个版本读不懂（可能是更新的版本存下的，或者已损坏）；它没有被改动：{e}"))?;
    // A second lock against SQL injection. A collection's name, its fields' and what they point at are written
    // into SQL as they are (`query::field`, the rules, the indexes), which is safe because `schema::check_def`
    // lets only plain names be saved. This holds the same for a definition that reached the database some other
    // way (a restored backup, a file changed by hand, a mistake elsewhere): it is not read at all.
    let plain = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    let fields = def.fields.iter().all(|f| plain(&f.name) && f.target.as_deref().is_none_or(plain));
    if !plain(&def.name) || !fields || !def.indexes.iter().flatten().all(|f| plain(f)) {
        return Err(format!("集合“{name}”的定义里有不能用的名字（名字只能是小写字母、数字和下划线），没有读取。"));
    }
    Ok(def)
}

/// Draft definition if there is one, else the published one; errors if the collection is gone or pending deletion.
pub fn effective_def(conn: &Connection, name: &str) -> Result<CollectionDef, String> {
    if name == crate::members::MEMBERS {
        return Ok(crate::members::members_def());
    }
    let r = coll_row_required(conn, name)?;
    if r.deleted {
        return Err(format!("集合“{name}”已被删除。"));
    }
    if r.draft_deleted {
        return Err(format!("集合“{name}”正等待删除：请先放弃草稿再修改。"));
    }
    parse_def(name, r.draft.or(r.published).as_deref().ok_or_else(|| format!("集合“{name}”没有定义。"))?)
}

/// The published, non-deleted definition, or `None` when the collection is not live.
fn live_def_opt(conn: &Connection, name: &str) -> Result<Option<CollectionDef>, String> {
    match coll_row(conn, name)? {
        Some(r) if !r.deleted => r.published.map(|p| parse_def(name, &p)).transpose(),
        _ => Ok(None),
    }
}

fn drop_indexes(conn: &Connection, collection: &str, keep: &[String]) -> Result<(), String> {
    let prefix = format!("hc:{collection}:");
    let old = conn.indexes().map_err(|e| e.to_string())?;
    for (name, _) in old.into_iter().filter(|(n, _)| n.starts_with(&prefix) && !keep.contains(n)) {
        conn.execute(&format!("DROP INDEX \"{name}\""), []).map_err(|e| format!("删除索引“{name}”失败：{e}"))?;
    }
    Ok(())
}

/// Makes the field indexes of `def` match its `index` / `unique` fields: one partial expression index per field,
/// on exactly the expression `query` filters by.
pub fn sync_indexes(conn: &Connection, def: &CollectionDef) -> Result<(), String> {
    let mut keep = vec![];
    for f in def.fields.iter().filter(|f| f.index || f.unique) {
        // (its name, what it is on, which records of the collection are in it)
        let mut wanted = vec![(crate::query::index_name(&def.name, &f.name), crate::query::indexed(&f.name), "")];
        if f.unique {
            // Drafts must not clash either (`check_unique`); only the records that have one are in this index.
            wanted.push((crate::query::index_name(&def.name, &format!("{}:draft", f.name)), crate::query::field("draft", &f.name), " AND draft IS NOT NULL"));
        }
        for (name, on, only) in wanted {
            conn.execute(&format!("CREATE INDEX IF NOT EXISTS \"{name}\" ON records({on}) WHERE collection = '{}'{only}", def.name), [])
                .map_err(|e| format!("创建索引“{name}”失败：{e}"))?;
            keep.push(name);
        }
    }
    for fields in &def.indexes {
        let name = crate::query::index_name(&def.name, &fields.join("+"));
        let on: Vec<String> = fields.iter().map(|f| crate::query::indexed(f)).collect();
        conn.execute(&format!("CREATE INDEX IF NOT EXISTS \"{name}\" ON records({}) WHERE collection = '{}'", on.join(", "), def.name), [])
            .map_err(|e| format!("创建索引“{name}”失败：{e}"))?;
        keep.push(name);
    }
    crate::search::follow(conn, def).map_err(|e| format!("更新集合“{}”的搜索索引失败：{e}", def.name))?;
    drop_indexes(conn, &def.name, &keep)
}

/// The published, non-deleted definition.
pub fn live_def(conn: &Connection, name: &str) -> Result<CollectionDef, String> {
    live_def_opt(conn, name)?.ok_or_else(|| format!("集合“{name}”尚未发布或已删除，线上没有它。"))
}

/// True when the collection is deleted or waiting to be deleted: its records cannot be published.
fn collection_gone(conn: &Connection, name: &str) -> Result<bool, String> {
    Ok(coll_row(conn, name)?.is_none_or(|r| r.deleted || r.draft_deleted))
}

fn row_status(r: &CollRow) -> &'static str {
    // A deleted collection whose definition was restored into the draft is on its way back.
    if r.deleted && r.draft.is_none() { "deleted" } else { status(r.published.is_some(), r.draft.is_some(), r.draft_deleted) }
}

/// Status of a collection; a row that is gone (a never-published collection was removed) reads as "deleted".
pub fn collection_status(conn: &Connection, name: &str) -> Result<&'static str, String> {
    Ok(coll_row(conn, name)?.map_or("deleted", |r| row_status(&r)))
}

/// Definition (draft if any, else published) and status of a collection; `None` if it is missing or deleted.
pub fn collection_view(conn: &Connection, name: &str) -> Result<Option<(CollectionDef, &'static str)>, String> {
    let Some(r) = coll_row(conn, name)?.filter(|r| !r.deleted || r.draft.is_some()) else { return Ok(None) };
    let st = row_status(&r);
    let json = r.draft.or(r.published).ok_or_else(|| format!("集合“{name}”没有定义。"))?;
    Ok(Some((parse_def(name, &json)?, st)))
}

/// Inserts a new record whose draft is `doc` (already normalized) and returns its id.
/// On a system whose content is in its own database, the id is kept there too (`owncoll::moved::new_id`).
pub fn insert_record(conn: &Connection, actor: &Actor, collection: &str, doc: &Value, note: &str) -> Result<i64, String> {
    crate::owncoll::moved::new_id(conn, || {
        conn.query_row(
            "INSERT INTO records(collection, draft, draft_actor, draft_note) VALUES(?1, ?2, ?3, ?4) RETURNING id",
            params![collection, doc.to_string(), actor.name, note],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    })
    .map_err(|e| format!("新建集合“{collection}”的记录失败：{e}"))
}

/// The lookups that find another record (not `?2`) of `collection` holding `?1` in field `f`: among live values,
/// and unless `live_only` among drafts. One statement for each, on exactly the expressions `sync_indexes` indexes:
/// an OR over both walks the whole collection for every record written. Both names must be `valid_name`s.
pub fn unique_sql(collection: &str, f: &crate::schema::FieldDef, live_only: bool) -> Vec<String> {
    let on = |col: &str| crate::query::field(col, &f.name);
    let live = format!("SELECT id FROM records WHERE collection = '{collection}' AND id IS DISTINCT FROM ?2 AND {} = ?1 LIMIT 1", on("published"));
    let drafts = format!("SELECT id FROM records WHERE collection = '{collection}' AND id IS DISTINCT FROM ?2 AND draft IS NOT NULL AND {} = ?1 LIMIT 1", on("draft"));
    if live_only { vec![live] } else { vec![live, drafts] }
}

/// Every `unique` field of `doc` must differ from the same field of all other records of the collection
/// (tombstones skipped). `live_only` compares against published values only, else against drafts too.
pub fn check_unique(conn: &Connection, def: &CollectionDef, id: Option<i64>, doc: &Value, live_only: bool) -> Result<(), String> {
    if !crate::schema::valid_name(&def.name) {
        return Err(format!("集合名“{}”不合法，无法检查唯一性。", def.name));
    }
    for f in def.fields.iter().filter(|f| f.unique) {
        if !crate::schema::valid_name(&f.name) {
            return Err(format!("字段名“{}”不合法，无法检查唯一性。", f.name));
        }
        let Some(p) = doc.get(&f.name).and_then(crate::query::to_sql) else { continue };
        let mut other: Option<i64> = None;
        for sql in unique_sql(&def.name, f, live_only) {
            other = other.or(conn.query_row(&sql, params![p, id], |r| r.get(0)).optional().map_err(|e| format!("检查字段“{}”是否唯一失败：{e}", f.name))?);
        }
        if let Some(other) = other {
            return Err(taken(f, doc, other));
        }
    }
    Ok(())
}

fn taken(f: &crate::schema::FieldDef, doc: &Value, other: i64) -> String {
    let shown = doc[&f.name].to_string();
    let shown = if shown.chars().count() > 50 { format!("{}…", shown.chars().take(50).collect::<String>()) } else { shown };
    format!("字段“{}”必须唯一：值 {shown} 已被记录 {other} 使用，请换一个值。", f.name)
}

/// For each of `ids` that a query over `records` (`select`, then `WHERE id IN (…)` and `extra`) answers, what it
/// answered: a trip to the database for each thousand ids.
fn by_ids<T>(conn: &Connection, ids: &[i64], select: &str, extra: &str, mut read: impl FnMut(&crate::db::Row) -> crate::db::Result<(i64, T)>) -> crate::db::Result<HashMap<i64, T>> {
    let mut out = HashMap::new();
    for some in ids.chunks(1000) {
        let list = some.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        let mut stmt = conn.prepare(&format!("{select} WHERE id IN ({list}){extra}"))?;
        for row in stmt.query_map([], &mut read)? {
            let (id, v) = row?;
            out.insert(id, v);
        }
    }
    Ok(out)
}

/// Live records among `ids`, with their collection.
fn live_among(conn: &Connection, ids: &[i64]) -> crate::db::Result<HashMap<i64, String>> {
    by_ids(conn, ids, "SELECT id, collection FROM records", " AND published IS NOT NULL", |r| Ok((r.get(0)?, r.get(1)?)))
}

/// For each of `values` (`None`: a record without one), whether a live record of `def` holds it in the unique field
/// `f`: the lookup `check_unique` makes among live values, made for many values in one statement.
pub fn held_live(conn: &Connection, def: &CollectionDef, f: &crate::schema::FieldDef, values: &[Option<crate::db::Value>]) -> Result<Vec<bool>, String> {
    for (what, name) in [("集合名", &def.name), ("字段名", &f.name)] {
        if !crate::schema::valid_name(name) {
            return Err(format!("{what}“{name}”不合法，无法检查唯一性。"));
        }
    }
    let on = crate::query::field("published", &f.name);
    let mut out = Vec::with_capacity(values.len());
    // A result has at most 2,000 columns.
    for values in values.chunks(1000) {
        let given: Vec<crate::db::Value> = values.iter().flatten().cloned().collect();
        if given.is_empty() {
            out.extend(vec![false; values.len()]);
            continue;
        }
        let mut k = 0;
        let mut column = |v: &Option<_>| match v {
            None => "0".to_string(),
            Some(_) => {
                k += 1;
                format!("EXISTS(SELECT 1 FROM records WHERE collection = '{}' AND {on} = ?{k})", def.name)
            }
        };
        let sql = format!("SELECT {}", values.iter().map(&mut column).collect::<Vec<_>>().join(", "));
        let held: Vec<bool> = conn.query_row(&sql, given, |r| (0..values.len()).map(|i| r.get(i)).collect()).map_err(|e| format!("检查字段“{}”是否唯一失败：{e}", f.name))?;
        out.extend(held);
    }
    Ok(out)
}

/// Rewrites a collection's record drafts from its draft definition back to its live one, so the draft
/// definition can be dropped. Refuses, naming the records, when one cannot go back.
fn back_to_live(conn: &Connection, name: &str, doing: &str) -> Result<(), String> {
    let row = coll_row_required(conn, name)?;
    let (Some(live), Some(draft)) = (&row.published, &row.draft) else { return Ok(()) };
    let stuck = rewrite_drafts(conn, name, &parse_def(name, draft)?, &parse_def(name, live)?)?;
    if stuck.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = stuck.iter().take(5).map(|id| format!("record:{id}")).collect();
    Err(format!(
        "无法{doing}：有 {} 条记录的草稿是按尚未发布的定义写的，退不回线上的定义（例如 {}）。请先把这些记录改成线上定义也接受的值（例如把新定义去掉的必填字段加回来、填好），或者先把集合的定义和这些记录一起发布；实在不要这些改动，再用 discard_draft 放弃这些记录的草稿。",
        stuck.len(),
        ids.join("、")
    ))
}

// ---- structural change rules ----
//
// Invariant: a record's published copy follows the collection's live definition, and its draft copy follows the
// definition in force for drafts (the draft definition when there is one, else the live one). Saving or dropping a
// draft definition therefore rewrites the record drafts in the same transaction.

/// The definition drafts are written against: the draft definition if any, else the published one.
fn current_def(conn: &Connection, name: &str) -> Result<Option<CollectionDef>, String> {
    let Some(row) = coll_row(conn, name)? else { return Ok(None) };
    row.draft.or(row.published).map(|j| parse_def(name, &j)).transpose()
}

/// Rewrites every record draft of a collection from one definition to another. Returns the ids that cannot
/// follow; drafts of records that are being deleted are left alone.
fn rewrite_drafts(conn: &Connection, name: &str, from: &CollectionDef, to: &CollectionDef) -> Result<Vec<i64>, String> {
    let fail = |e: crate::db::Error| format!("改写集合“{name}”的记录草稿失败：{e}");
    let mut stmt = conn.prepare("SELECT id, draft, draft_deleted FROM records WHERE collection = ?1 AND draft IS NOT NULL ORDER BY id").map_err(fail)?;
    let rows: Vec<(i64, String, bool)> =
        stmt.query_map([name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    let mut stuck = vec![];
    for (id, json, deleting) in rows {
        let doc: Value = serde_json::from_str(&json).map_err(|e| format!("记录 {id} 的内容已损坏：{e}"))?;
        match crate::schema::migrate(from, to, &doc) {
            Ok(next) if next != doc => {
                conn.execute(&format!("UPDATE records SET draft = ?1{} WHERE id = ?2", touch(&Target::Record(id))), params![next.to_string(), id]).map_err(fail)?;
            }
            Ok(_) => {}
            Err(_) if deleting => {}
            Err(_) => stuck.push(id),
        }
    }
    Ok(stuck)
}

/// Saves a draft definition for a collection. For an existing collection it first refuses anything the stored
/// records cannot follow, then brings every record draft into the new shape, all in one transaction.
pub fn save_definition(conn: &Connection, actor: &Actor, new: &CollectionDef, note: &str) -> Result<(), String> {
    let target = Target::Collection(new.name.clone());
    check_structure(conn, &new.name, new)?;
    // A savepoint, which is a transaction of its own when none is open: taking a release back (`undo`) puts a
    // definition back inside its transaction.
    let work = conn.savepoint("hc_definition").map_err(|e| db(&target, e))?;
    if let Some(current) = current_def(conn, &new.name)? {
        let stuck = rewrite_drafts(conn, &new.name, &current, new)?;
        if let Some(id) = stuck.first() {
            return Err(format!("记录 {id} 的草稿跟不上新的定义，改动没有保存：请先修改这条记录。"));
        }
    }
    save_draft(conn, actor, &target, &serde_json::json!(new), note)?;
    work.release().map_err(|e| db(&target, e))
}

/// Rejects a new definition that existing records cannot follow: values that do not convert, required fields
/// left empty, unique fields holding duplicates. Looks at both copies of every record of the collection.
pub fn check_structure(conn: &Connection, name: &str, new: &CollectionDef) -> Result<(), String> {
    let Some(row) = coll_row(conn, name)? else { return Ok(()) };
    let live = row.published.as_deref().map(|j| parse_def(name, j)).transpose()?;
    let current = match row.draft.as_deref() {
        Some(j) => Some(parse_def(name, j)?),
        None => live.clone(),
    };
    let fail = |e: crate::db::Error| format!("检查集合“{name}”的记录失败：{e}");
    let mut stmt = conn
        .prepare("SELECT id, published, CASE WHEN draft_deleted <> 0 THEN NULL ELSE draft END FROM records WHERE collection = ?1 AND (published IS NOT NULL OR draft IS NOT NULL) ORDER BY id")
        .map_err(fail)?;
    // The leftover draft of a record that is being deleted is never published, so it is not checked.
    let rows: Vec<(i64, Option<String>, Option<String>)> =
        stmt.query_map([name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;

    let mut failing: Vec<i64> = vec![];
    let mut samples: Vec<String> = vec![];
    let mut seen: std::collections::HashMap<(String, String), i64> = std::collections::HashMap::new();
    let mut note = |id: i64, why: String, failing: &mut Vec<i64>| {
        if !failing.contains(&id) {
            failing.push(id);
        }
        let why = why.trim_end_matches('。').to_string();
        if !why.is_empty() && samples.len() < 3 && !samples.contains(&why) {
            samples.push(why);
        }
    };
    for (id, published, draft) in rows {
        // Published copies follow the live definition; drafts follow the current draft definition.
        for (json, old) in [(published, live.as_ref().or(current.as_ref())), (draft, current.as_ref())] {
            let (Some(json), Some(old)) = (json, old) else { continue };
            let doc: Value = serde_json::from_str(&json).map_err(|e| format!("记录 {id} 的内容已损坏：{e}"))?;
            let next = match crate::schema::migrate(old, new, &doc) {
                Ok(next) => next,
                Err(e) => {
                    note(id, format!("记录 {id}：{e}"), &mut failing);
                    continue;
                }
            };
            for f in new.fields.iter().filter(|f| f.unique) {
                let Some(v) = next.get(&f.name).filter(|v| !v.is_null()) else { continue };
                match seen.get(&(f.name.clone(), v.to_string())) {
                    Some(other) if *other != id => {
                        let full = v.to_string();
                        let shown = if full.chars().count() > 50 { format!("{}…", full.chars().take(50).collect::<String>()) } else { full };
                        note(id, format!("字段“{}”的值 {shown} 在记录 {other} 和记录 {id} 里重复", f.name), &mut failing);
                        note(*other, String::new(), &mut failing);
                    }
                    Some(_) => {}
                    None => {
                        seen.insert((f.name.clone(), v.to_string()), id);
                    }
                }
            }
        }
    }
    if failing.is_empty() {
        return Ok(());
    }
    let hint = if samples.iter().any(|s| s.contains("必填")) { "；如果是新增的必填字段，可以给它一个默认值，或者先不设为必填" } else { "" };
    Err(format!(
        "有 {} 条记录不符合新的定义，改动没有保存。例如：{}。请先修改这些记录，或调整这次改动{hint}。",
        failing.len(),
        samples.join("；")
    ))
}

/// How many records hold a value (in either copy) for any of these fields.
pub fn affected_by_removal(conn: &Connection, name: &str, fields: &[String]) -> Result<i64, String> {
    if fields.is_empty() {
        return Ok(0);
    }
    let mut holds = vec![];
    for f in fields {
        if !crate::schema::valid_name(f) {
            return Err(format!("字段名“{f}”不合法。"));
        }
        holds.push(format!("json_extract(published,'$.{f}') IS NOT NULL OR json_extract(draft,'$.{f}') IS NOT NULL"));
    }
    conn.query_row(
        &format!(
            "SELECT count(*) FROM records WHERE collection = ?1 AND (published IS NOT NULL OR draft IS NOT NULL) AND ({})",
            holds.join(" OR ")
        ),
        [name],
        |r| r.get(0),
    )
    .map_err(|e| format!("统计集合“{name}”受影响的记录失败：{e}"))
}

// ---- pending list, publish, history ----

/// One object's two copies and who last drafted it.
struct Slot {
    published: Option<String>,
    draft: Option<String>,
    draft_deleted: bool,
    actor: Option<String>,
    note: Option<String>,
}

fn slot(conn: &Connection, target: &Target) -> Result<Option<Slot>, String> {
    let (table, key, val, has_dd) = target.row();
    let dd = if has_dd { "draft_deleted" } else { "0" };
    conn.query_row(
        &format!("SELECT published, draft, {dd}, draft_actor, draft_note FROM {table} WHERE {key} = ?1"),
        [val],
        |r| Ok(Slot { published: r.get(0)?, draft: r.get(1)?, draft_deleted: r.get(2)?, actor: r.get(3)?, note: r.get(4)? }),
    )
    .optional()
    .map_err(|e| db(target, e))
}

/// An object's draft as it stands: the draft document as stored (`None`: no draft) and whether it waits to be
/// deleted. What `hand` keeps of a draft before a person changes it by hand.
pub fn draft_state(conn: &Connection, target: &Target) -> Result<(Option<String>, bool), String> {
    Ok(slot(conn, target)?.map_or((None, false), |s| (s.draft, s.draft_deleted)))
}

/// Status of any object; a missing row reads as "deleted".
pub fn target_status(conn: &Connection, target: &Target) -> Result<&'static str, String> {
    if let Target::Collection(name) = target {
        return collection_status(conn, name);
    }
    Ok(slot(conn, target)?.map_or("deleted", |s| status(s.published.is_some(), s.draft.is_some(), s.draft_deleted)))
}

/// Whether a setting of this name was ever written, as a draft or published.
pub fn has_setting(conn: &Connection, key: &str) -> Result<bool, String> {
    Ok(slot(conn, &Target::Setting(key.into()))?.is_some())
}

fn names(conn: &Connection, sql: &str) -> Result<Vec<String>, String> {
    let mut stmt = conn.prepare(sql).map_err(|e| format!("读取待发布清单失败：{e}"))?;
    let rows = stmt.query_map([], |r| r.get(0)).map_err(|e| format!("读取待发布清单失败：{e}"))?;
    rows.collect::<Result<_, _>>().map_err(|e| format!("读取待发布清单失败：{e}"))
}

/// A record that waits to be published. Written the same way everywhere, word for word: the index of what waits
/// (`records_pending`) is used only where the question is put in the words it was made with.
const WAITS: &str = "(draft IS NOT NULL OR draft_deleted = 1)";

/// SQL for the records that wait to be published, oldest first.
pub fn pending_records_sql() -> String {
    // SQLite keeps no count of what an index of part of a table holds and takes it for half the table, so it
    // would read every record instead: it is told.
    format!("SELECT id FROM records INDEXED BY records_pending WHERE {WAITS} ORDER BY id")
}

/// SQL for how many records the collection `name` (an SQL expression) holds, tombstones not counted. Two counts,
/// each from an index, where one count would read every record: the live ones, and the drafts not live yet.
// ponytail: the live count walks that collection's entries in `records_live`, about 10 ms a million; keep a
// counter per collection if that is ever felt.
pub fn count_sql(name: &str) -> String {
    format!(
        "((SELECT count(*) FROM records WHERE collection = {name} AND published IS NOT NULL) \
          + (SELECT count(*) FROM records WHERE collection = {name} AND {WAITS} AND published IS NULL AND draft IS NOT NULL))"
    )
}

/// SQL for whether any record of the collection `name` (an SQL expression) waits to be published.
pub fn waiting_sql(name: &str) -> String {
    format!("EXISTS (SELECT 1 FROM records WHERE collection = {name} AND {WAITS})")
}

/// Every object with a draft or a pending deletion, in release order: collections, views, site files, notes, records.
pub fn pending_targets(conn: &Connection) -> Result<Vec<Target>, String> {
    let mut out: Vec<Target> = vec![];
    let waiting = "draft IS NOT NULL OR draft_deleted = 1";
    out.extend(names(conn, &format!("SELECT name FROM collections WHERE {waiting} ORDER BY name"))?.into_iter().map(Target::Collection));
    out.extend(names(conn, &format!("SELECT name FROM views WHERE {waiting} ORDER BY name"))?.into_iter().map(Target::View));
    out.extend(names(conn, &format!("SELECT path FROM site_files WHERE {waiting} ORDER BY path"))?.into_iter().map(Target::File));
    out.extend(names(conn, &format!("SELECT key FROM options WHERE {waiting} ORDER BY key"))?.into_iter().map(Target::Setting));
    if !names(conn, "SELECT 'notes' FROM notes WHERE draft IS NOT NULL")?.is_empty() {
        out.push(Target::Notes);
    }
    let mut stmt = conn.prepare(&pending_records_sql()).map_err(|e| format!("读取待发布清单失败：{e}"))?;
    let ids = stmt.query_map([], |r| r.get(0)).map_err(|e| format!("读取待发布清单失败：{e}"))?;
    for id in ids {
        out.push(Target::Record(id.map_err(|e| format!("读取待发布清单失败：{e}"))?));
    }
    Ok(out)
}

/// How many changes wait to be published: as many as `pending` lists (each target `pending_targets` names has its
/// row), counted where they are, none read.
pub fn pending_count(conn: &Connection) -> Result<usize, String> {
    let waiting = "draft IS NOT NULL OR draft_deleted = 1";
    let sql = format!(
        "SELECT (SELECT count(*) FROM collections WHERE {waiting}) + (SELECT count(*) FROM views WHERE {waiting}) + (SELECT count(*) FROM site_files WHERE {waiting})
         + (SELECT count(*) FROM options WHERE {waiting}) + EXISTS (SELECT 1 FROM notes WHERE draft IS NOT NULL) + (SELECT count(*) FROM records INDEXED BY records_pending WHERE {WAITS})"
    );
    conn.query_row(&sql, [], |r| r.get::<_, i64>(0)).map(|n| n as usize).map_err(|e| format!("读取待发布清单失败：{e}"))
}

/// Pending targets as `list_pending` lists them: the preview numbers its change marks by this order.
pub fn pending_order(conn: &Connection) -> Result<Vec<String>, String> {
    Ok(pending_targets(conn)?.iter().map(ToString::to_string).collect())
}

/// What the targets hold as drafts now, as one word: it changes whenever any of them is drafted again, discarded or
/// marked for deletion. A publish request is approved only for the drafts it was made of.
pub fn fingerprint(conn: &Connection, targets: &[Target]) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut names: Vec<String> = targets.iter().map(Target::to_string).collect();
    names.sort();
    names.dedup();
    let mut h = Sha256::new();
    for name in &names {
        let target = Target::parse(name)?;
        let (draft, deleting) = slot(conn, &target)?.map_or((None, false), |s| (s.draft, s.draft_deleted));
        let to = match target {
            Target::Record(id) => draft_owner(conn, id)?,
            _ => None,
        };
        h.update(format!("{name}\u{0}{}\u{0}{deleting}\u{0}{to:?}\u{0}", draft.unwrap_or_default()));
    }
    Ok(hex::encode(h.finalize()))
}

/// The member record `id` is to be handed to when its draft is published, if any.
pub fn draft_owner(conn: &Connection, id: i64) -> Result<Option<i64>, String> {
    conn.query_row("SELECT draft_owner FROM records WHERE id = ?1", [id], |r| r.get(0)).optional().map(Option::flatten).map_err(|e| format!("读取记录 {id} 失败：{e}"))
}

fn parse_doc(json: &Option<String>) -> Value {
    json.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or(Value::Null)
}

/// Top-level keys whose values differ between the two documents.
fn changed_keys(a: &Value, b: &Value) -> Vec<String> {
    let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else { return vec![] };
    let mut keys: Vec<String> = a.keys().chain(b.keys()).filter(|k| a.get(*k) != b.get(*k)).cloned().collect();
    keys.sort();
    keys.dedup();
    keys
}

/// How many records a collection holds, tombstones not counted.
pub fn record_count(conn: &Connection, name: &str) -> Result<i64, String> {
    conn.query_row(&format!("SELECT {}", count_sql("?1")), [name], |r| r.get(0)).map_err(|e| format!("统计集合“{name}”的记录数失败：{e}"))
}

#[derive(Debug, serde::Serialize)]
pub struct Pending {
    pub target: String,
    /// created | changed | deleted
    pub kind: &'static str,
    pub title: String,
    /// Top-level keys that differ from the published copy; empty for created and deleted.
    pub fields: Vec<String>,
    pub actor: String,
    pub note: String,
    /// For a collection: how many records it holds. Otherwise 1.
    pub affected: i64,
    /// For a text site file: line counts of the live copy and the draft (0 when there is none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<[usize; 2]>,
}

pub fn pending(conn: &Connection) -> Result<Vec<Pending>, String> {
    let mut out = vec![];
    for target in pending_targets(conn)? {
        out.extend(pending_one(conn, target)?);
    }
    Ok(out)
}

/// What waits of one pending target (`pending_targets`), as `pending` lists it; none once it no longer waits.
pub fn pending_one(conn: &Connection, target: Target) -> Result<Option<Pending>, String> {
    let Some(s) = slot(conn, &target)? else { return Ok(None) };
    let (old, new) = (parse_doc(&s.published), parse_doc(&s.draft));
    let shown = if new.is_null() { &old } else { &new };
    let title = match &target {
        Target::Notes => "站点说明".to_string(),
        Target::Record(id) => ["title", "name"]
            .iter()
            .find_map(|k| shown.get(*k).and_then(Value::as_str))
            .map_or_else(|| format!("记录 {id}"), String::from),
        Target::Collection(n) | Target::View(n) => shown.get("title").and_then(Value::as_str).unwrap_or(n).to_string(),
        Target::File(p) => p.clone(),
        Target::Setting(k) => setting_title(k).to_string(),
    };
    let kind = if s.draft_deleted { "deleted" } else if s.published.is_none() { "created" } else { "changed" };
    Ok(Some(Pending {
        target: target.to_string(),
        kind,
        title,
        fields: {
            let mut fields = if kind == "changed" && !matches!(target, Target::File(_)) { changed_keys(&old, &new) } else { vec![] };
            if let Target::Record(id) = &target {
                if draft_owner(conn, *id)?.is_some() {
                    fields.push("提交人".to_string());
                }
            }
            fields
        },
        actor: s.actor.unwrap_or_default(),
        note: s.note.unwrap_or_default(),
        affected: if let Target::Collection(n) = &target { record_count(conn, n)? } else { 1 },
        lines: matches!(&target, Target::File(p) if !crate::site::is_binary(p)).then(|| {
            let count = |v: &Value| v.as_str().map_or(0, |s| s.lines().count());
            [count(&old), if s.draft_deleted { 0 } else { count(&new) }]
        }),
    }))
}

#[derive(Debug, serde::Serialize)]
pub struct Release {
    pub id: i64,
    pub published: Vec<String>,
    /// Pending objects left alone because the actor may not publish them.
    pub skipped: Vec<String>,
    /// The migrations it applied to the system's own data, each with what it did to the tables.
    pub migrations: Vec<crate::appdata::Change>,
    /// Files it put live, or took off the list of files held back, that stay held back: only a published un-hold
    /// opens one (`site::holds_land`).
    pub held_back: Vec<String>,
}

/// The scope that covers changes to this object: content needs write, everything else is structure.
pub fn own_scope(target: &Target) -> crate::auth::Scope {
    use crate::auth::Scope;
    if matches!(target, Target::Record(_)) { Scope::Write } else { Scope::Structure }
}

pub fn may_publish(actor: &Actor, target: &Target) -> bool {
    actor.can(crate::auth::Scope::Publish) && actor.can(own_scope(target))
}

/// Order inside one release: structure first, then content, deletions last.
fn rank(target: &Target, deleting: bool) -> u8 {
    match (target, deleting) {
        (Target::Collection(_), false) => 0,
        (Target::View(_) | Target::File(_) | Target::Setting(_), false) => 1,
        (Target::Notes, _) => 2,
        (Target::Record(_), false) => 3,
        (Target::Record(_), true) => 4,
        (Target::View(_) | Target::File(_) | Target::Setting(_), true) => 5,
        (Target::Collection(_), true) => 6,
    }
}

/// Rewrites every record of a collection (both copies) from the old definition to the new one.
/// Returns the records whose live copy changed, with the copy they had before.
fn migrate_records(conn: &Connection, name: &str, old: &CollectionDef, new: &CollectionDef, doomed: &[i64], problems: &mut Vec<String>) -> Result<Vec<(i64, String)>, String> {
    let fail = |e: crate::db::Error| format!("改写集合“{name}”的记录失败：{e}");
    let mut stmt = conn
        .prepare("SELECT id, published, draft, draft_deleted FROM records WHERE collection = ?1 AND (published IS NOT NULL OR draft IS NOT NULL)")
        .map_err(fail)?;
    let rows: Vec<(i64, Option<String>, Option<String>, bool)> =
        stmt.query_map([name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    let mut rewritten = vec![];
    for (id, published, _draft, _deleting) in rows {
        // Drafts already follow the definition being published (it was in force when they were written), so
        // converting them again would apply a conversion twice. Only live copies move here.
        for (column, json) in [("published", published)] {
            let Some(json) = json else { continue };
            let doc: Value = serde_json::from_str(&json).map_err(|e| format!("记录 {id} 的内容已损坏：{e}"))?;
            match crate::schema::migrate(old, new, &doc) {
                Ok(next) if next != doc => {
                    conn.execute(&format!("UPDATE records SET {column} = ?1, updated_at = datetime('now') WHERE id = ?2"), params![next.to_string(), id])
                        .map_err(fail)?;
                    if column == "published" {
                        rewritten.push((id, json));
                    }
                }
                Ok(_) => {}
                // The live copy of a record this release deletes must not hold up the release.
                Err(_) if doomed.contains(&id) => {}
                Err(e) => problems.push(format!("record:{id}：{e}")),
            }
        }
    }
    Ok(rewritten)
}

/// The live copies a release has to read in a collection: all of them (`all`), or only the ones it put live.
fn live_copies(conn: &Connection, name: &str, all: bool, released: &[(i64, String)]) -> Result<Vec<(i64, String)>, String> {
    let fail = |e: crate::db::Error| format!("检查集合“{name}”的记录失败：{e}");
    if all {
        let mut stmt = conn.prepare("SELECT id, published FROM records WHERE collection = ?1 AND published IS NOT NULL").map_err(fail)?;
        return stmt.query_map([name], |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail);
    }
    let ids: Vec<i64> = released.iter().filter(|(_, c)| c == name).map(|(id, _)| *id).collect();
    let mut live = by_ids(conn, &ids, "SELECT id, published FROM records", " AND published IS NOT NULL", |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?;
    Ok(ids.iter().filter_map(|id| live.remove(id).map(|json| (*id, json))).collect())
}

/// Checks what a release changed against the live definitions: each record it put live (`released`), and every
/// live record of a collection whose definition it put live (`renewed`). What was live before and was not
/// touched passed this same check when it went live, under the definition that is still in force; a value that
/// must be unique is looked for among all the others either way.
fn verify(conn: &Connection, renewed: &[String], released: &[(i64, String)], problems: &mut Vec<String>) -> Result<(), String> {
    // A record draft follows its collection's pending definition; if that definition is not in the release,
    // say so, since the record itself may not have been edited by anyone.
    let pending_def = |name: &str| -> Result<bool, String> { Ok(coll_row(conn, name)?.is_some_and(|r| r.draft.is_some())) };
    let mut live_def: HashMap<&str, bool> = HashMap::new();
    for (id, collection) in released {
        if !live_def.contains_key(collection.as_str()) {
            live_def.insert(collection, live_def_opt(conn, collection)?.is_some());
        }
        if live_def[collection.as_str()] {
            continue;
        }
        problems.push(if collection_gone(conn, collection)? {
            format!("record:{id} 所属的 collection:{collection} 已删除，这条记录的草稿上不了线：请用 discard_draft 放弃它，或先把集合恢复。")
        } else {
            format!("record:{id} 所属的集合还没有上线：请把 collection:{collection} 一起发布。")
        });
    }
    let mut names: Vec<&String> = renewed.iter().chain(released.iter().map(|(_, c)| c)).collect();
    names.sort();
    names.dedup();
    for name in names {
        let Some(def) = live_def_opt(conn, name)? else { continue };
        let mut docs = vec![];
        for (id, json) in live_copies(conn, name, renewed.contains(name), released)? {
            let doc: Value = serde_json::from_str(&json).map_err(|e| format!("记录 {id} 的内容已损坏：{e}"))?;
            if let Err(e) = crate::schema::normalize(&def, &doc, &serde_json::json!({})) {
                let hint = if pending_def(name)? {
                    format!("（这条记录的草稿是按 collection:{name} 尚未发布的定义写的，请把 collection:{name} 一起发布）")
                } else {
                    String::new()
                };
                problems.push(format!("record:{id}：{e}{hint}"));
            }
            docs.push((id, doc));
        }
        unique_among(conn, &def, &docs, problems)?;
    }
    Ok(())
}

/// `check_unique` for live records at once, `docs` being their live copies: for each unique field and each five
/// hundred records, the live records holding any of their values, looked up by those values. (A join of the table
/// to itself would say the same, but in a release that has just put thousands of records live Postgres takes the
/// table for nearly empty and compares every record with every other.)
fn unique_among(conn: &Connection, def: &CollectionDef, docs: &[(i64, Value)], problems: &mut Vec<String>) -> Result<(), String> {
    use crate::query::Kind;
    let fields: Vec<_> = def.fields.iter().filter(|f| f.unique).collect();
    if fields.is_empty() || docs.is_empty() {
        return Ok(());
    }
    if !crate::schema::valid_name(&def.name) || fields.iter().any(|f| !crate::schema::valid_name(&f.name)) {
        return Err(format!("集合“{}”的名字或字段名不合法，无法检查唯一性。", def.name));
    }
    // A value as SQLite compares it: a number by what it is worth, so 5 and 5.0 are the same.
    let key = |v: &Value| match v {
        Value::String(s) => Some(format!("s{s}")),
        Value::Number(n) => n.as_f64().map(|f| format!("n{f}")),
        Value::Bool(b) => Some(format!("b{b}")),
        _ => None,
    };
    let c = &def.name;
    let mut failed = std::collections::HashSet::new();
    for f in fields {
        let kind = Kind::of(f);
        let on = crate::query::field("published", &f.name);
        // Only values of the field's own kind: anything else the field checks have already reported.
        let held: Vec<(i64, &Value, Sql)> = docs
            .iter()
            .filter(|(id, _)| !failed.contains(id))
            .filter_map(|(id, doc)| {
                let v = doc.get(&f.name)?;
                let fits = matches!((kind, v), (Kind::Text, Value::String(_)) | (Kind::Number, Value::Number(_)) | (Kind::Truth, Value::Bool(_)));
                fits.then(|| crate::query::to_sql(v)).flatten().map(|sql| (*id, doc, sql))
            })
            .collect();
        let fail = |e: crate::db::Error| format!("检查字段“{}”是否唯一失败：{e}", f.name);
        for some in held.chunks(500) {
            let marks = (1..=some.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
            let sql = format!("SELECT id, published FROM records WHERE collection = '{c}' AND published IS NOT NULL AND {on} IN ({marks})");
            let mut stmt = conn.prepare(&sql).map_err(fail)?;
            let values: Vec<Sql> = some.iter().map(|(_, _, v)| v.clone()).collect();
            let rows: Vec<(i64, String)> = stmt.query_map(values, |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
            let mut holders: HashMap<String, Vec<i64>> = HashMap::new();
            for (id, json) in rows {
                let doc: Value = serde_json::from_str(&json).unwrap_or(Value::Null);
                if let Some(k) = doc.get(&f.name).and_then(key) {
                    holders.entry(k).or_default().push(id);
                }
            }
            for (id, doc, _) in some {
                let other = doc.get(&f.name).and_then(key).and_then(|k| holders.get(&k)).and_then(|ids| ids.iter().filter(|o| *o != id).min().copied());
                if let Some(other) = other {
                    failed.insert(*id);
                    problems.push(format!("record:{id}：{}", taken(f, doc, other)));
                }
            }
        }
    }
    Ok(())
}

/// Rebuilds the field indexes of every live collection. Run at startup, so live reads never depend on an
/// index that is missing (for example in a database written by an older version).
pub fn sync_all_indexes(conn: &Connection) -> Result<(), String> {
    for (_, def) in live_defs(conn)? {
        sync_indexes(conn, &def)?;
    }
    Ok(())
}

/// A stored definition, read or not: its collection's name, and what `parse_def` made of it.
type Stored = (String, Result<CollectionDef, String>);

/// Every live collection's stored definition.
fn stored_defs(conn: &Connection, naming: Option<&str>) -> Result<Vec<Stored>, String> {
    let fail = |e: crate::db::Error| format!("读取线上的集合失败：{e}");
    let mut stmt = conn
        .prepare("SELECT name, published FROM collections WHERE deleted = 0 AND published IS NOT NULL AND (?1 IS NULL OR instr(published, ?1) > 0) ORDER BY name")
        .map_err(fail)?;
    let word = naming.map(|w| format!("\"{w}\""));
    let rows: Vec<(String, String)> = stmt.query_map([word], |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    Ok(rows
        .into_iter()
        .map(|(name, json)| {
            let def = parse_def(&name, &json);
            (name, def)
        })
        .collect())
}

/// (name, definition) of every collection that is live (published and not deleted) and that this version can
/// read. One it cannot read (a later version stored it, and this program came back) is left out, not an error:
/// whatever looks at every collection at once goes on with the rest, and `unread_defs` names what was left out.
pub fn live_defs(conn: &Connection) -> Result<Vec<(String, CollectionDef)>, String> {
    Ok(stored_defs(conn, None)?.into_iter().filter_map(|(name, def)| Some((name, def.ok()?))).collect())
}

/// `live_defs` of the collections whose definition names `word` (in quotes) anywhere: whatever points at the
/// collection `word` is among them, and the rest are not read.
pub fn live_defs_naming(conn: &Connection, word: &str) -> Result<Vec<(String, CollectionDef)>, String> {
    Ok(stored_defs(conn, Some(word))?.into_iter().filter_map(|(name, def)| Some((name, def.ok()?))).collect())
}

/// The live collections `live_defs` leaves out, each with the reason. Their rows are never rewritten.
pub fn unread_defs(conn: &Connection) -> Result<Vec<(String, String)>, String> {
    Ok(stored_defs(conn, None)?.into_iter().filter_map(|(name, def)| Some((name, def.err()?))).collect())
}

/// After a release, a live record may only point at live records, and a live collection only at live collections.
/// Read again: the records the release put live (`released`); every live record of a collection whose definition
/// it put live (`renewed`: a relation may be new, or point elsewhere); and every live record of a collection that
/// points into one the release took a record out of (`emptied`). Nothing else can have been broken by it.
// ponytail: one lookup per relation value, and taking one record away reads every record of the collections that
// point into its collection; keep an index of who points at whom if deletions on a large site are ever slow.
pub fn check_relations(conn: &Connection, renewed: &[String], released: &[(i64, String)], emptied: &[String], problems: &mut Vec<String>) -> Result<(), String> {
    use crate::schema::FieldType;
    let defs = live_defs(conn)?;
    let is_live = |name: &str| defs.iter().any(|(n, _)| n == name);
    for (name, def) in &defs {
        let relations: Vec<_> = def.fields.iter().filter(|f| f.kind == FieldType::Relation).collect();
        for f in &relations {
            let target = f.target.as_deref().unwrap_or_default();
            if !is_live(target) {
                problems.push(format!("collection:{name} 的关联字段“{}”指向 collection:{target}，它不在线上：请把它一起发布，或先去掉这个字段。", f.name));
            }
        }
        if relations.is_empty() {
            continue;
        }
        let all = renewed.contains(name) || relations.iter().any(|f| emptied.iter().any(|t| Some(t.as_str()) == f.target.as_deref()));
        let fail = |e: crate::db::Error| format!("检查集合“{name}”的关联失败：{e}");
        // (record, field, the record it points at), then which of those are live, read together.
        let mut pointing: Vec<(i64, &crate::schema::FieldDef, i64)> = vec![];
        for (id, json) in live_copies(conn, name, all, released)? {
            let doc: Value = serde_json::from_str(&json).map_err(|e| format!("记录 {id} 的内容已损坏：{e}"))?;
            for f in &relations {
                let ids: Vec<i64> = match doc.get(&f.name) {
                    Some(Value::Array(a)) => a.iter().filter_map(Value::as_i64).collect(),
                    Some(v) => v.as_i64().into_iter().collect(),
                    None => vec![],
                };
                pointing.extend(ids.into_iter().map(|rid| (id, *f, rid)));
            }
        }
        let mut wanted: Vec<i64> = pointing.iter().map(|(_, _, rid)| *rid).collect();
        wanted.sort_unstable();
        wanted.dedup();
        let live = live_among(conn, &wanted).map_err(fail)?;
        for (id, f, rid) in pointing {
            let target = f.target.as_deref().unwrap_or_default();
            if live.get(&rid).map(String::as_str) != Some(target) {
                problems.push(format!(
                    "record:{id} 的字段“{}”指向 record:{rid}，而它不是集合“{target}”里一条线上的记录（还没发布、正在被删除，或属于别的集合）：请把两者一起发布，或先改掉这个引用。",
                    f.name
                ));
            }
        }
    }
    Ok(())
}

/// After a release, every live view in scope must point at a live collection and fit its live definition.
/// In scope: views released here, and views over a collection touched, published or deleted here.
pub fn check_views(conn: &Connection, released: &[String], collections: &[String], problems: &mut Vec<String>) -> Result<(), String> {
    let fail = |e: crate::db::Error| format!("检查界面失败：{e}");
    let mut stmt = conn.prepare("SELECT name, published FROM views WHERE published IS NOT NULL ORDER BY name").map_err(fail)?;
    let rows: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    for (name, json) in rows {
        // A view this version cannot read (a later version stored it) is no reason to refuse a release that
        // does not name it; one that does name it is told why.
        let view: crate::schema::ViewDef = match serde_json::from_str(&json) {
            Ok(v) => v,
            Err(e) if released.contains(&name) => return Err(format!("界面“{name}”的定义这个版本读不懂；它没有被改动：{e}")),
            Err(_) => continue,
        };
        if !released.contains(&name) && !collections.contains(&view.collection) {
            continue;
        }
        let def = if view.collection == crate::members::MEMBERS { Some(crate::members::members_def()) } else { live_def_opt(conn, &view.collection)? };
        match def {
            None => problems.push(format!("view:{name} 引用的 collection:{} 不在线上：请把集合一起发布，或先删除这个界面。", view.collection)),
            Some(def) => {
                if let Err(e) = crate::schema::check_view(&view, &def) {
                    problems.push(format!("view:{name}：{e}"));
                }
            }
        }
    }
    Ok(())
}

/// What a record draft becomes when it goes live. The draft follows the definition in force for drafts; when that is
/// a pending definition outside this release, the draft is brought back to the live definition first. Either way
/// the result is validated and cleaned against the live definition, so what goes live is exactly what the rules allow.
#[allow(clippy::type_complexity)]
fn live_copy_of(
    conn: &Connection, id: i64, collection: &str, draft: Option<&str>, defs: &mut HashMap<String, (Option<CollectionDef>, Option<String>)>, problems: &mut Vec<String>,
) -> Result<Option<String>, String> {
    let Some(draft) = draft else { return Ok(None) };
    if !defs.contains_key(collection) {
        let read = (live_def_opt(conn, collection)?, coll_row(conn, collection)?.and_then(|r| r.draft));
        defs.insert(collection.to_string(), read);
    }
    let (def, pending) = defs.get(collection).cloned().expect("just read");
    let Some(def) = def else {
        // Not live: verification reports it; keep the draft as it is.
        return Ok(Some(draft.to_string()));
    };
    let doc: Value = serde_json::from_str(draft).map_err(|e| format!("记录 {id} 的内容已损坏：{e}"))?;
    let hint = |e: String| match &pending {
        Some(_) => format!("record:{id}：{e}（这条记录的草稿是按 collection:{collection} 尚未发布的定义写的，请把 collection:{collection} 一起发布）"),
        None => format!("record:{id}：{e}"),
    };
    let fitted = match &pending {
        Some(p) => crate::schema::migrate(&parse_def(collection, p)?, &def, &doc),
        None => crate::schema::normalize(&def, &doc, &serde_json::json!({})),
    };
    match fitted {
        Ok(v) => Ok(Some(v.to_string())),
        Err(e) => {
            problems.push(hint(e));
            Ok(Some(draft.to_string()))
        }
    }
}

/// Writes the hand edits waiting in `setting:canvas` into the drafts of the files they are on (`canvas::bake`),
/// takes them out of it, and adds those files to the release (`chosen`). A file that has a draft of its own which
/// is not being published stops the release: what goes live would not be what was looked at. One outside the
/// actor's reach keeps its edits waiting.
fn bake_canvas(tx: &Connection, actor: &Actor, chosen: &mut Vec<Target>) -> Result<(), String> {
    let doc = setting(tx, crate::canvas::KEY, true);
    let mut rest = doc.clone();
    let reach = crate::reach::Reach::of(tx, actor);
    for path in crate::canvas::edited_files(&doc) {
        let target = Target::File(path.clone());
        if reach.as_ref().is_some_and(|r| !r.target(tx, &target)) {
            continue;
        }
        rest = crate::canvas::without_file(&rest, &path);
        // A file that is gone, or going: its edits go with it.
        let Some(src) = crate::site::file(tx, crate::site::Mode::Preview, &path)? else { continue };
        // A page of a front end wrapped as it came is no template: it takes no edit for one page alone.
        let template = crate::site::as_is(tx, crate::site::Mode::Preview, &path).is_none();
        let Some(new) = crate::canvas::bake(&doc, &path, &src, template).filter(|new| *new != src) else { continue };
        if !chosen.contains(&target) {
            if target_status(tx, &target)? != "published" {
                return Err(format!("手动调整要写进 {path}，可它自己还有没发布的改动：请把 file:{path} 和 setting:canvas 一起发布。"));
            }
            chosen.push(target);
        }
        stage_file(tx, actor, &path, &new, "把手动调整写进网页文件")?;
    }
    save_draft(tx, actor, &Target::Setting(crate::canvas::KEY.into()), &rest, "手动调整已写进网页文件")
}

/// Publishes pending changes in one transaction: all of the actor's, or only the listed ones.
/// Nothing goes live unless the whole release passes verification.
pub fn publish(conn: &Connection, ledger: &Connection, actor: &Actor, only: Option<&[Target]>, note: &str) -> Result<Release, String> {
    run_publish(conn, ledger, actor, only, note, true)
}

/// Runs `publish` with all its checks inside a transaction that is always rolled back: what would go live,
/// or the problems that would stop it. Nothing is written.
pub fn dry_run_publish(conn: &Connection, ledger: &Connection, actor: &Actor, only: Option<&[Target]>) -> Result<Release, String> {
    run_publish(conn, ledger, actor, only, "试运行", false)
}

fn run_publish(conn: &Connection, ledger: &Connection, actor: &Actor, only: Option<&[Target]>, note: &str, commit: bool) -> Result<Release, String> {
    // The counters before anything is written: what a dry run's check found of a file that read nothing it changed
    // is kept (`site::Checked::keep_unmoved`).
    let before = if commit { None } else { crate::site::counters(conn).ok() };
    let mut all = pending_targets(conn)?;
    // An actor with surfaces of their own publishes what is within them: the rest is not waiting, as far as they
    // can tell. Here, and not only at the tool, because a request and a schedule publish through this too.
    if let Some(reach) = crate::reach::Reach::of(conn, actor) {
        all.retain(|t| reach.target(conn, t));
    }
    if all.is_empty() {
        return Err("没有待发布的改动：先修改内容或结构，再来发布。".into());
    }
    // Candidates: the listed targets, or everything the actor may publish.
    let mut no_right: Vec<String> = vec![];
    let mut chosen: Vec<Target> = match only {
        Some([]) => return Err("targets 是空的：请列出要发布的对象，或去掉 targets 来发布全部。".into()),
        Some(list) => {
            let waiting: std::collections::HashSet<&Target> = all.iter().collect();
            for t in list {
                if !waiting.contains(t) {
                    return Err(format!("“{t}”没有待发布的改动：请先用 list_pending 查看有哪些。"));
                }
                if !may_publish(actor, t) {
                    let own = serde_json::to_value(own_scope(t)).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                    return Err(format!("“{}”没有权限发布“{t}”：需要 {own} 和 publish 权限。", actor.name));
                }
            }
            let listed: std::collections::HashSet<&Target> = list.iter().collect();
            all.iter().filter(|t| listed.contains(t)).cloned().collect()
        }
        None => {
            let (mine, rest): (Vec<Target>, Vec<Target>) = all.into_iter().partition(|t| may_publish(actor, t));
            no_right = rest.iter().map(Target::to_string).collect();
            mine
        }
    };
    // A record draft cannot go live into a collection that will not be live once this release is applied:
    // one that is deleted and not being restored here, or one whose deletion is part of this release.
    // Record deletions are never held back.
    let mut stranded: Vec<(Target, String)> = vec![];
    // Every record's collection and draft read together, and each collection once.
    let ids: Vec<i64> = chosen.iter().filter_map(|t| if let Target::Record(id) = t { Some(*id) } else { None }).collect();
    let rows = by_ids(conn, &ids, "SELECT id, collection, draft_deleted, draft FROM records", "", |r| {
        Ok((r.get(0)?, (r.get::<_, String>(1)?, r.get::<_, bool>(2)?, r.get::<_, Option<String>>(3)?)))
    })
    .map_err(|e| format!("读取待发布的记录失败：{e}"))?;
    let releasing: std::collections::HashSet<&str> = chosen.iter().filter_map(|t| if let Target::Collection(n) = t { Some(n.as_str()) } else { None }).collect();
    let mut colls: HashMap<String, Option<CollRow>> = HashMap::new();
    for t in &chosen {
        let Target::Record(id) = t else { continue };
        let Some((collection, deleting, draft)) = rows.get(id).cloned() else { continue };
        if !colls.contains_key(&collection) {
            colls.insert(collection.clone(), coll_row(conn, &collection)?);
        }
        let Some(Some(c)) = colls.get(&collection) else { continue };
        let in_release = releasing.contains(collection.as_str());
        let gone_after = if in_release { c.draft_deleted } else { c.deleted };
        let unborn = !in_release && c.published.is_none();
        // On "publish everything", a draft written for a pending definition that is not part of this release
        // waits for it instead of blocking everyone else's changes.
        let lagging = only.is_none()
            && !in_release
            && c.draft.is_some()
            && match (&c.published, &draft) {
                (Some(live), Some(d)) => {
                    let doc: Value = serde_json::from_str(d).unwrap_or(Value::Null);
                    let pending = parse_def(&collection, c.draft.as_deref().unwrap_or_default())?;
                    crate::schema::migrate(&pending, &parse_def(&collection, live)?, &doc).is_err()
                }
                _ => false,
            };
        if !deleting && (gone_after || unborn || lagging) {
            stranded.push((t.clone(), collection));
        }
    }
    if only.is_some() {
        if let Some((t, c)) = stranded.first() {
            let unborn = coll_row(conn, c)?.is_some_and(|r| r.published.is_none() && !r.deleted);
            return Err(if unborn {
                format!("“{t}”所属的集合还没有上线：请把 collection:{c} 一起发布。")
            } else {
                format!("“{t}”所属的 collection:{c} 已删除，或正在这次发布里被删除，它的草稿上不了线：请用 discard_draft 放弃它，或先把集合恢复。")
            });
        }
    }
    let held_back: std::collections::HashSet<&Target> = stranded.iter().map(|(t, _)| t).collect();
    chosen.retain(|t| !held_back.contains(t));
    let held: Vec<String> = stranded.iter().map(|(t, _)| t.to_string()).collect();
    if chosen.is_empty() {
        let mut why = vec![];
        if !no_right.is_empty() {
            why.push(format!("“{}”没有权限发布 {}（发布内容需要 write 和 publish，发布结构需要 structure 和 publish）", actor.name, no_right.join("、")));
        }
        if !held.is_empty() {
            why.push(format!("{} 要等所属集合的定义上线后才能发布（集合已删除、还没发布，或它们按尚未发布的新定义写成）", held.join("、")));
        }
        return Err(format!("没有可以发布的改动：{}。", why.join("；")));
    }
    let skipped: Vec<String> = no_right.into_iter().chain(held).collect();
    // Whoever starts it (the publish page, a schedule, an approved request, a publish with no list), a front end's
    // page that came in as it was goes live with the setting that says so, or the release is refused whole.
    crate::site::as_is_along(conn, &chosen)?;
    crate::node::along(conn, &chosen)?;
    // A definition that goes live on a system whose content lives in its own database converts the records as that
    // database has them (`owncoll::moved`): what another program wrote there is copied in first.
    let structure = chosen.iter().any(|t| matches!(t, Target::Collection(_)));
    if commit && structure {
        crate::owncoll::moved::before_release(conn)?;
    }
    let fail = |e: crate::db::Error| format!("发布失败：{e}");
    let tx = conn.unchecked_transaction().map_err(fail)?;
    // Asked inside the transaction, which holds the write lock: the command cannot move the content between the
    // answer and the commit (`owncoll::moved::fill` takes the same lock first).
    let moved = crate::owncoll::moved::is_moved(&tx)?;
    // There, each collection's records are converted from the definition its table there follows.
    let followed = match moved && structure {
        true => crate::owncoll::moved::followed(&tx)?,
        false => Default::default(),
    };
    // A system whose content lives in its own database: what a start needs to publish this again if that database
    // keeps its records and this file does not (`owncoll::moved::replay`), with the drafts as they are before it.
    let mut again = match commit && moved {
        true => Some(crate::owncoll::moved::Release {
            harness: ledger.query_row("SELECT value FROM site_settings WHERE key = 'harness_id'", [], |r| r.get(0)).optional().map_err(|e| e.to_string())?.unwrap_or_default(),
            actor: actor.name.clone(),
            note: note.to_string(),
            targets: chosen.iter().map(Target::to_string).collect(),
            fingerprint: fingerprint(&tx, &chosen)?,
            defs: vec![],
        }),
        false => None,
    };
    // Hand edits go live written into the files they are on: the live site needs nothing kept apart for them.
    if chosen.contains(&Target::Setting(crate::canvas::KEY.into())) {
        bake_canvas(&tx, actor, &mut chosen)?;
    }
    // The collection and the draft's starting point of every record in the release, read together: a trip to the
    // database for each thousand records rather than several for each one.
    let record_ids: Vec<i64> = chosen.iter().filter_map(|t| if let Target::Record(id) = t { Some(*id) } else { None }).collect();
    let mut facts: HashMap<i64, (String, Option<String>)> = HashMap::new();
    let mut slots: HashMap<i64, Slot> = HashMap::new();
    for some in record_ids.chunks(1000) {
        let list = some.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        let sql = format!("SELECT id, collection, draft_base, published, draft, draft_deleted, draft_actor, draft_note FROM records WHERE id IN ({list})");
        let mut stmt = tx.prepare(&sql).map_err(fail)?;
        let rows = stmt
            .query_map([], |r| {
                let s = Slot { published: r.get(3)?, draft: r.get(4)?, draft_deleted: r.get(5)?, actor: r.get(6)?, note: r.get(7)? };
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, s))
            })
            .map_err(fail)?;
        for row in rows {
            let (id, collection, base, s) = row.map_err(fail)?;
            facts.insert(id, (collection, base));
            slots.insert(id, s);
        }
    }
    let mut items = vec![];
    for target in chosen {
        let s = match &target {
            Target::Record(id) => slots.remove(id),
            _ => slot(&tx, &target)?,
        };
        let s = s.ok_or_else(|| missing(&target))?;
        // Nothing waits on it any more: writing hand edits into a file's draft made it what is live already, and
        // `stage_file` took the draft away. Released, it would put nothing live in the place of its live copy.
        if s.draft.is_none() && !s.draft_deleted {
            continue;
        }
        items.push((target, s));
    }
    items.sort_by_key(|(t, s)| rank(t, s.draft_deleted));
    let doomed: Vec<i64> = items
        .iter()
        .filter_map(|(t, s)| match t {
            Target::Record(id) if s.draft_deleted => Some(*id),
            _ => None,
        })
        .collect();

    let mut problems: Vec<String> = vec![];
    // Each collection's live definition and pending one, read once for all its records.
    let mut defs_of: HashMap<String, (Option<CollectionDef>, Option<String>)> = HashMap::new();
    // What each record's live copy became here, for its history when no definition changes with it.
    let mut wrote: HashMap<i64, Option<String>> = HashMap::new();
    // The same, in release order, written five hundred to a statement once every record is read. Records come after
    // the definitions that go live and before anything is deleted (`rank`), so nothing in between reads them.
    let mut queued: Vec<(i64, Option<String>)> = vec![];
    // Fields the site changed after the drafts were written: told together, every record, ahead of the rest.
    let mut overtaken_by: Vec<(i64, String)> = vec![];
    // For the dead-link check: records this release takes offline, and site files it puts live.
    let mut gone_ids: Vec<i64> = vec![];
    // collections this release takes a record out of
    let mut emptied: Vec<String> = vec![];
    let mut live_files: Vec<String> = vec![];
    let mut touched: Vec<String> = vec![];
    let mut released: Vec<(i64, String)> = vec![];
    // collections whose definition went live or was deleted in this release
    let mut defs: Vec<(String, bool)> = vec![];
    let mut views: Vec<String> = vec![];
    // (record id, live copy before the rewrite, collection whose definition change caused it)
    let mut rewritten: Vec<(i64, String, String)> = vec![];
    for (target, s) in &items {
        let (table, key, val, has_dd) = target.row();
        let clear = if has_dd { ", draft_deleted = 0" } else { "" };
        let clear = format!("draft = NULL, draft_actor = NULL, draft_note = NULL{clear}");
        match target {
            Target::Collection(name) if !s.draft_deleted => {
                let new = parse_def(name, s.draft.as_deref().unwrap_or_default())?;
                let old = match (followed.get(name), &s.published) {
                    (Some(there), _) => Some(there.clone()),
                    (None, Some(live)) => Some(parse_def(name, live)?),
                    (None, None) => None,
                };
                if let Some(old) = &old {
                    let changed = migrate_records(&tx, name, old, &new, &doomed, &mut problems)?;
                    rewritten.extend(changed.into_iter().map(|(id, before)| (id, before, name.clone())));
                }
                if let Some(again) = again.as_mut() {
                    again.defs.push(new);
                }
                tx.execute(&format!("UPDATE collections SET published = draft, deleted = 0, {clear} WHERE name = ?1"), [name]).map_err(fail)?;
                touched.push(name.clone());
                defs.push((name.clone(), true));
            }
            Target::Collection(name) => {
                defs.push((name.clone(), false));
                tx.execute(&format!("UPDATE collections SET deleted = 1, {clear} WHERE name = ?1"), [name]).map_err(fail)?;
            }
            Target::Record(id) => {
                let (collection, base) = facts.get(id).cloned().ok_or_else(|| missing(target))?;
                if !s.draft_deleted {
                    overtaken(&tx, *id, &collection, base.as_deref(), s.published.as_deref(), s.draft.as_deref(), &mut overtaken_by)?;
                }
                let live = if s.draft_deleted { None } else { Some(live_copy_of(&tx, *id, &collection, s.draft.as_deref(), &mut defs_of, &mut problems)?) };
                wrote.insert(*id, live.clone().flatten());
                queued.push((*id, live.flatten()));
                if !s.draft_deleted {
                    released.push((*id, collection.clone()));
                } else {
                    gone_ids.push(*id);
                    emptied.push(collection.clone());
                }
                touched.push(collection);
            }
            Target::View(_) | Target::Notes | Target::File(_) | Target::Setting(_) => {
                if let Target::View(n) = target {
                    views.push(n.clone());
                }
                if let (Target::File(path), false) = (target, s.draft_deleted) {
                    live_files.push(path.clone());
                }
                let copy = if s.draft_deleted { "published = NULL" } else { "published = draft" };
                tx.execute(&format!("UPDATE {table} SET {copy}, {clear} WHERE {key} = ?1"), [val]).map_err(fail)?;
            }
        }
    }
    // A file held back stays so, whatever this release put live or took back: only an un-hold opens it.
    let list_before = items.iter().find(|(t, _)| matches!(t, Target::Setting(k) if k == crate::site::HELD_BACK)).map(|(_, s)| s.published.as_deref());
    let held_back = crate::site::holds_land(&tx, &live_files, list_before)?;
    let clear = "draft = NULL, draft_actor = NULL, draft_note = NULL, draft_deleted = 0";
    // By id, not by a join to the values: in a release that puts thousands live Postgres takes the table for nearly
    // empty, and a join would read the whole of it for each record.
    for some in queued.chunks(500) {
        let cases = some.iter().enumerate().map(|(i, (id, _))| format!("WHEN {id} THEN ?{}", i + 1)).collect::<Vec<_>>().join(" ");
        let ids = some.iter().map(|(id, _)| id.to_string()).collect::<Vec<_>>().join(", ");
        let values: Vec<Sql> = some.iter().map(|(_, doc)| doc.clone().map_or(Sql::Null, Sql::Text)).collect();
        tx.execute(
            &format!(
                "UPDATE records SET published = CASE id {cases} END, slug = coalesce(draft_slug, slug), draft_slug = NULL, draft_base = NULL, \
                 owner = coalesce(draft_owner, owner), draft_owner = NULL, {clear}, updated_at = datetime('now') WHERE id IN ({ids})"
            ),
            values,
        )
        .map_err(fail)?;
    }
    // Which members' files the records now hold, for every record of the release at once.
    let ids: Vec<i64> = wrote.keys().copied().collect();
    for some in ids.chunks(1000) {
        let list = some.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        tx.execute(&format!("DELETE FROM file_uses WHERE record IN ({list})"), []).map_err(fail)?;
    }
    let held: Vec<(i64, String)> = wrote.iter().filter_map(|(id, doc)| Some((*id, doc.clone()?))).collect();
    let (ids, docs): (Vec<i64>, Vec<String>) = held.into_iter().unzip();
    crate::media::note_new_uses(&tx, &ids, &docs)?;
    for (name, live) in &defs {
        match live {
            true => sync_indexes(&tx, &live_def(&tx, name)?)?,
            false => drop_indexes(&tx, name, &[])?,
        }
    }
    touched.sort();
    touched.dedup();
    let renewed: Vec<String> = defs.iter().filter(|(_, live)| *live).map(|(n, _)| n.clone()).collect();
    verify(&tx, &renewed, &released, &mut problems)?;
    check_relations(&tx, &renewed, &released, &emptied, &mut problems)?;
    let scope: Vec<String> = touched.iter().cloned().chain(defs.iter().map(|(n, _)| n.clone())).collect();
    check_views(&tx, &views, &scope, &mut problems)?;
    let checked = crate::site::check_live(&tx, &mut problems)?;
    crate::timers::check_live(&tx, &mut problems);
    // Who sets routines is the ledger's to say: one whose admin is gone would never run.
    crate::routines::check_live(&tx, ledger, &mut problems);
    let reach = crate::reach::Reach::of(&tx, actor);
    check_links(&tx, reach.as_ref(), &released, &live_files, &gone_ids, &mut problems)?;
    // The checks above look at the whole site as it would be: for an actor with surfaces of their own, a problem
    // that names anything outside them is said without the name.
    if let Some(reach) = &reach {
        let outside = |problem: &String| {
            problem.split(|c: char| !(c.is_ascii_alphanumeric() || "_:-./".contains(c))).filter(|word| word.contains(':')).any(|word| {
                let word = word.trim_end_matches(['.', '/', ':']);
                matches!(word.split_once(':'), Some(("record" | "collection" | "records" | "file" | "view", _))) && !reach.named(&tx, word)
            })
        };
        let before = problems.len();
        problems.retain(|p| !outside(p));
        if problems.len() < before {
            problems.push(ELSEWHERE.to_string());
        }
    }
    if !overtaken_by.is_empty() {
        let mut ids: Vec<i64> = overtaken_by.iter().map(|(id, _)| *id).collect();
        ids.dedup();
        let named: Vec<String> = ids.iter().map(|id| format!("record:{id}")).collect();
        let shown: Vec<&str> = overtaken_by.iter().take(3).map(|(_, why)| why.as_str()).collect();
        problems.insert(
            0,
            format!(
                "{} 条记录的草稿写好以后，网站上又改了草稿也改的字段，发布会把网站上的值盖掉：{}。比如 {}。看线上的值用 get_record 或 query_records 加 live: true；要留网站上的，用 discard_draft（targets 写上面这些）放弃它们的草稿；要用草稿的，用 update_record 或 change_records 对着线上的值重新写一遍，再发布",
                ids.len(),
                named.join("、"),
                shown.join(" / ")
            ),
        );
    }
    // A back end that changes goes live whole: no address left pointing at a function that is not there.
    if items.iter().any(|(t, _)| matches!(t, Target::File(path) if path.starts_with(&format!("{}/", crate::appdata::SERVER)))) {
        // The routes as they were live, when this release changes them: what it adds must be described.
        let routes_before = items.iter().find(|(t, _)| matches!(t, Target::File(path) if path == crate::appdata::ROUTES)).map(|(_, s)| {
            s.published.as_deref().and_then(|doc| serde_json::from_str::<String>(doc).ok()).unwrap_or_else(|| "[]".into())
        });
        crate::appdata::check_live(&tx, routes_before.as_deref(), &mut problems);
    }
    // The migrations this release puts live are applied to the system's own data now, as it is, in a transaction
    // of its own that is kept only with the release: one the data cannot take stops the release, where it would
    // otherwise go live with code that asks for tables that are not there.
    let own = match conn.system() {
        Some((home, name)) => crate::appdata::stage(&tx, &home, &name, crate::site::Mode::Live, commit, &mut problems)?,
        None => None,
    };
    if !problems.is_empty() {
        let mut seen = std::collections::HashSet::new();
        problems.retain(|p| seen.insert(p.clone()));
        let more = if problems.len() > 10 { format!("（另有 {} 个问题未列出）", problems.len() - 10) } else { String::new() };
        problems.truncate(10);
        // Dropping the transaction rolls everything back.
        return Err(format!("发布被拦下，什么都没有上线。{}{more}", problems.join("；")));
    }

    let release: i64 = tx.query_row("INSERT INTO releases(actor, note) VALUES(?1, ?2) RETURNING id", params![actor.name, note], |r| r.get(0)).map_err(fail)?;
    let version = "INSERT INTO versions(release_id, target, doc, prev, actor, note) VALUES(?1, ?2, ?3, ?4, ?5, ?6)";
    // History stores what actually went live: read it back, since a definition change in the same release
    // may have rewritten a document after its draft was read.
    let live_copy = |target: &Target| -> Result<Option<String>, String> {
        let (table, key, val, _) = target.row();
        tx.query_row(&format!("SELECT published FROM {table} WHERE {key} = ?1"), [val], |r| r.get(0)).map_err(fail)
    };
    // Records of a collection that keeps no history (`history: false`) get no version. Looked up only when there
    // is such a collection.
    let quiet: Vec<String> = live_defs(&tx)?.into_iter().filter(|(_, d)| !d.keeps_history()).map(|(n, _)| n).collect();
    let unrecorded = |target: &Target| -> Result<bool, String> {
        let Target::Record(id) = target else { return Ok(false) };
        if quiet.is_empty() {
            return Ok(false);
        }
        Ok(facts.get(id).is_some_and(|(c, _)| quiet.contains(c)))
    };
    let mut published = vec![];
    // (target, what went live, what was live, who, why), written a hundred rows to a statement.
    let mut rows: Vec<[Sql; 5]> = vec![];
    for (target, s) in items {
        published.push(target.to_string());
        if unrecorded(&target)? {
            continue;
        }
        // What the loop above wrote, unless a definition changed here and may have rewritten it since.
        let doc = match (&target, s.draft_deleted) {
            (_, true) => None,
            (Target::Record(id), false) if defs.is_empty() => wrote.get(id).cloned().flatten(),
            _ => live_copy(&target)?,
        };
        let text = |v: Option<String>| v.map_or(Sql::Null, Sql::Text);
        rows.push([Sql::Text(target.to_string()), text(doc), text(s.published), Sql::Text(s.actor.unwrap_or_else(|| actor.name.clone())), Sql::Text(s.note.unwrap_or_else(|| note.to_string()))]);
    }
    for some in rows.chunks(100) {
        let marks = (0..some.len()).map(|i| format!("(?1, ?{}, ?{}, ?{}, ?{}, ?{})", 5 * i + 2, 5 * i + 3, 5 * i + 4, 5 * i + 5, 5 * i + 6)).collect::<Vec<_>>().join(", ");
        let mut values = params![release];
        values.extend(some.iter().flatten().cloned());
        tx.execute(&format!("INSERT INTO versions(release_id, target, doc, prev, actor, note) VALUES {marks}"), values).map_err(fail)?;
    }
    // Records rewritten by a definition change, but not themselves part of the release, get a version too.
    for (id, before, collection) in rewritten {
        let target = Target::Record(id);
        if published.contains(&target.to_string()) || quiet.contains(&collection) {
            continue;
        }
        let why = format!("随集合“{collection}”的结构改动自动转换");
        tx.execute(version, params![release, target.to_string(), live_copy(&target)?, before, actor.name, why]).map_err(fail)?;
    }
    let mut migrations = own.as_ref().map(|o| o.did.clone()).unwrap_or_default();
    if commit {
        let text = format!("{} 发布了 {} 处修改：{note}", actor.name, published.len());
        crate::hooks::fire(&tx, "publish", &text, serde_json::json!({ "release_id": release, "published": published, "note": note, "by": actor.name }));
        // A system whose content lives in its own database: the release's records go there, committed before this
        // file is, with the migrations when there are any (`owncoll::moved`). Nothing that can refuse comes between
        // that commit and this file's.
        // The tables first: until the files follow, the code that is live has tables and columns it does not use.
        // The other way round it would ask for ones that are not there.
        let pushed = match own {
            Some(mut own) => own.push(conn, again.as_ref()).map(|()| Some(own)),
            None => crate::owncoll::moved::push(conn, again.as_ref(), None).map(|()| None),
        };
        let own = match pushed {
            Ok(own) => own,
            Err(e) => {
                drop(tx);
                if e.settle {
                    crate::owncoll::moved::settle(conn);
                }
                return Err(match e.unknown {
                    true => format!("发布不知道成没成：{}", e.said),
                    false => format!("发布被拦下，什么都没有上线：{}", e.said),
                });
            }
        };
        // Its commit there asked after as the push's (`moved::commit_asked`).
        if let Some(own) = own {
            migrations = match own.keep(conn) {
                Ok(m) => m,
                Err(e) => {
                    drop(tx);
                    if e.settle {
                        crate::owncoll::moved::settle(conn);
                    }
                    return Err(match e.unknown {
                        true => format!("发布不知道成没成：{}", e.said),
                        false => e.said,
                    });
                }
            };
        }
        tx.commit().map_err(|e| match migrations.is_empty() {
            true => fail(e),
            false => format!("发布失败：{e}。系统自己的数据已经按这次的迁移改好了（多出来的表和列不影响线上），再发布一次就行。"),
        })?;
        checked.keep();
    } else if let Some(before) = &before {
        checked.keep_unmoved(before);
    }
    // Without a commit, dropping the transaction rolls everything back, and the migrations with it.
    Ok(Release { id: release, published, skipped, migrations, held_back })
}

#[derive(Debug, serde::Serialize)]
pub struct Version {
    pub id: i64,
    pub release_id: i64,
    pub actor: String,
    pub note: String,
    pub created_at: String,
    /// True when this version is the object's deletion; it has no content to restore.
    pub deleted: bool,
}

/// An object's publish history, newest first, at most 30.
pub fn versions(conn: &Connection, target: &Target) -> Result<Vec<Version>, String> {
    let fail = |e: crate::db::Error| db(target, e);
    let mut stmt = conn
        .prepare(
            "SELECT v.id, v.release_id, v.actor, v.note, r.created_at, v.doc IS NULL FROM versions v \
             JOIN releases r ON r.id = v.release_id WHERE v.target = ?1 ORDER BY v.id DESC LIMIT 30",
        )
        .map_err(fail)?;
    let rows = stmt
        .query_map([target.to_string()], |r| {
            Ok(Version { id: r.get(0)?, release_id: r.get(1)?, actor: r.get(2)?, note: r.get(3)?, created_at: r.get(4)?, deleted: r.get(5)? })
        })
        .map_err(fail)?;
    rows.collect::<Result<_, _>>().map_err(fail)
}

/// Puts a past version's content back into the draft; it goes live only when published.
pub fn restore(conn: &Connection, actor: &Actor, target: &Target, version_id: i64, note: &str) -> Result<(), String> {
    let doc: Option<Option<String>> = conn
        .query_row("SELECT doc FROM versions WHERE id = ?1 AND target = ?2", params![version_id, target.to_string()], |r| r.get(0))
        .optional()
        .map_err(|e| db(target, e))?;
    let Some(doc) = doc else {
        return Err(format!("“{target}”没有编号为 {version_id} 的历史版本：请先用 list_versions 查看。"));
    };
    let Some(doc) = doc else {
        return Err(format!("版本 {version_id} 是一次删除，没有内容可以恢复：请选更早的版本。"));
    };
    let doc: Value = serde_json::from_str(&doc).map_err(|e| format!("版本 {version_id} 的内容已损坏：{e}"))?;
    put_back(conn, actor, target, doc, &format!("版本 {version_id} "), note)
}

/// What an object was, `doc`, back in its draft, checked as any write of it is now. `what` names it in errors.
fn put_back(conn: &Connection, actor: &Actor, target: &Target, doc: Value, what: &str, note: &str) -> Result<(), String> {
    if let Target::Collection(name) = target {
        // An old definition is a structure change like any other: it must suit the records that exist now.
        let def = parse_def(name, &doc.to_string())?;
        crate::schema::check_def_in(conn, &def)?;
        return save_definition(conn, actor, &def, note);
    }
    let doc = match target {
        Target::Record(id) => {
            // An old record must fit the definition drafts follow now, and its HTML is cleaned again.
            let collection: String =
                conn.query_row("SELECT collection FROM records WHERE id = ?1", [id], |r| r.get(0)).map_err(|e| db(target, e))?;
            let def = current_def(conn, &collection)?.ok_or_else(|| format!("记录 {id} 所属的集合“{collection}”没有定义，无法恢复。"))?;
            crate::schema::fit(&def, &doc).map_err(|e| format!("{what}不符合集合“{collection}”现在的定义，没有恢复：{e}"))?
        }
        // What was stored once goes back whatever its size or extension (a later release stores any), checked as a
        // write of it is now: a page of a front end wrapped as it came is never read as a template. A binary must
        // still be bytes: its base64, or a reference to bytes that are still there.
        Target::File(path) if !crate::site::is_binary(path) => {
            crate::site::check_written_within(conn, path, doc.as_str().unwrap_or_default(), usize::MAX)?;
            doc
        }
        Target::File(path) => {
            crate::site::check_path(path)?;
            match crate::site::Stored::parse(path, &doc.to_string())? {
                crate::site::Stored::Text(text) if crate::site::decode_binary(&text).is_some_and(|b| !b.is_empty()) => {}
                crate::site::Stored::Text(_) => return Err(format!("{what}已损坏：不是有效的 base64，没有恢复。")),
                crate::site::Stored::Blob(b) => {
                    if bytes_gone(conn, path, &doc.to_string()) {
                        return Err(format!("{what}的内容已经不在了或不完整（{}/{}），没有恢复。", crate::site::FILES_DIR, b.blob));
                    }
                }
            }
            doc
        }
        _ => doc,
    };
    save_draft(conn, actor, target, &doc, note)
}

/// Whether a file's stored form `json` names bytes that are not in its system's folder whole.
pub(crate) fn bytes_gone(conn: &Connection, path: &str, json: &str) -> bool {
    let Ok(crate::site::Stored::Blob(b)) = crate::site::Stored::parse(path, json) else { return false };
    conn.system().is_some_and(|(home, name)| std::fs::metadata(crate::site::blob_path(&crate::site::files_dir(&home, &name), &b.blob)).map(|m| m.len()).ok() != Some(b.size))
}

/// Undoing a release: what each object it changed was before it, back in the draft, so that publishing undoes the
/// release. An object it created is marked for deletion; one it deleted comes back. An object changed again since
/// (its live copy is no longer what the release put live), or with a change of its own waiting, is left as it is.
/// (What was put back, what was left.)
pub fn undo(conn: &Connection, actor: &Actor, release: i64, note: &str) -> Result<(Vec<String>, Vec<String>), String> {
    let fail = |e: crate::db::Error| format!("读取第 {release} 次发布失败：{e}");
    let mut stmt = conn.prepare("SELECT target, doc, prev FROM versions WHERE release_id = ?1 ORDER BY id").map_err(fail)?;
    let rows: Vec<(String, Option<String>, Option<String>)> =
        stmt.query_map([release], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    // A release that changed anything outside an actor's surfaces is not theirs to take back, and is answered as
    // one that is not there. Here too: the chat and a chat app take a publish back without going through a tool.
    let theirs = crate::reach::Reach::of(conn, actor).is_none_or(|reach| rows.iter().all(|(t, _, _)| reach.kept(conn, t)));
    if rows.is_empty() || !theirs {
        return Err(format!("第 {release} 次发布没有可以撤回的改动：编号不对，或者它改的内容不留历史。用 list_releases 看最近的发布。"));
    }
    let tx = conn.unchecked_transaction().map_err(fail)?;
    let (mut back, mut left) = (vec![], vec![]);
    for (name, doc, prev) in rows {
        let target = Target::parse(&name)?;
        let now = slot(&tx, &target)?;
        let waiting = now.as_ref().is_some_and(|s| s.draft.is_some() || s.draft_deleted);
        // A deleted collection keeps its last definition in its row: nothing of it is live.
        let deleted = match &target {
            Target::Collection(n) => coll_row(&tx, n)?.is_some_and(|r| r.deleted),
            _ => false,
        };
        // The notes cannot be deleted: the release that first wrote them leaves them as they are.
        let stays = prev.is_none() && target == Target::Notes;
        let live = now.and_then(|s| s.published).filter(|_| !deleted);
        // A binary file's base64 and a reference to the same bytes are the same file.
        let same = match (&target, &live, &doc) {
            (Target::File(path), Some(live), Some(doc)) => crate::site::same_content(path, live, doc),
            _ => live == doc,
        };
        // A file whose bytes from before are no longer there whole is left as it is, like one changed since: the
        // rest of the release still goes back.
        let gone = match (&target, &prev) {
            (Target::File(path), Some(prev)) => bytes_gone(&tx, path, prev),
            _ => false,
        };
        if waiting || stays || !same || gone {
            left.push(name);
            continue;
        }
        match prev {
            Some(prev) => {
                let prev: Value = serde_json::from_str(&prev).map_err(|e| format!("“{name}”在第 {release} 次发布之前的内容已损坏：{e}"))?;
                put_back(&tx, actor, &target, prev, &format!("“{name}”在第 {release} 次发布之前的样子"), note)?;
            }
            None => mark_deleted_in(&tx, actor, &target, note)?,
        }
        back.push(name);
    }
    tx.commit().map_err(fail)?;
    Ok((back, left))
}

/// The newest releases, the site's own live writes (a visitor's, a member's, a function's) left out unless `all`:
/// id, who, the note, when, and how many objects each changed.
pub fn releases(conn: &Connection, limit: i64, all: bool) -> Result<Value, String> {
    let fail = |e: crate::db::Error| format!("读取发布记录失败：{e}");
    let mine = if all { "" } else { "WHERE r.actor <> '访客' AND r.actor NOT LIKE 'member:%' AND r.actor NOT LIKE 'fn:%'" };
    let mut stmt = conn
        .prepare(&format!(
            "SELECT r.id, r.actor, r.note, r.created_at, (SELECT count(*) FROM versions v WHERE v.release_id = r.id) FROM releases r {mine} ORDER BY r.id DESC LIMIT ?1"
        ))
        .map_err(fail)?;
    let rows = stmt
        .query_map([limit.clamp(1, 100)], |r| {
            Ok(serde_json::json!({ "id": r.get::<_, i64>(0)?, "actor": r.get::<_, String>(1)?, "note": r.get::<_, String>(2)?, "created_at": r.get::<_, String>(3)?, "changed": r.get::<_, i64>(4)? }))
        })
        .map_err(fail)?;
    Ok(Value::Array(rows.collect::<Result<_, _>>().map_err(fail)?))
}

/// A list of targets as short as publish takes it: a collection's records, when more than a few, as
/// `records:<collection>`.
pub fn compact(conn: &Connection, targets: &[String]) -> Vec<String> {
    grouped(conn, targets, |c, _| format!("records:{c}"))
}

/// A record's published copy brought to the definition drafts follow, for use as the base of a new draft.
pub fn to_current(conn: &Connection, collection: &str, doc: &Value) -> Result<Value, String> {
    let Some(row) = coll_row(conn, collection)? else { return Ok(doc.clone()) };
    match (&row.published, &row.draft) {
        (Some(live), Some(draft)) => crate::schema::migrate(&parse_def(collection, live)?, &parse_def(collection, draft)?, doc),
        _ => Ok(doc.clone()),
    }
}

// ---- site files ----

/// Puts `content` into the draft of a site file, already checked. Content equal to the live copy drops any draft
/// or pending deletion instead, so nothing waits to be published. Returns false when nothing changed. Equal is the
/// same bytes: a binary's base64 is equal to a reference to them (`site::same_content`).
pub fn stage_file<'a>(conn: &Connection, actor: &Actor, path: &str, content: impl Into<crate::site::Put<'a>>, note: &str) -> Result<bool, String> {
    let target = Target::File(path.to_string());
    let doc = file_doc(conn, path, content.into())?;
    let json = doc.to_string();
    let s = slot(conn, &target)?;
    let (published, draft, deleting) = s.map_or((None, None, false), |s| (s.published, s.draft, s.draft_deleted));
    if published.as_deref().is_some_and(|p| crate::site::same_content(path, p, &json)) {
        let pending = draft.is_some() || deleting;
        if pending {
            clear_draft(conn, &target)?;
        }
        return Ok(pending);
    }
    if !deleting && draft.as_deref().is_some_and(|d| crate::site::same_content(path, d, &json)) {
        return Ok(false);
    }
    save_draft(conn, actor, &target, &doc, note)?;
    Ok(true)
}

/// `stage_file` for the bytes of a binary file, in the form this release stores them in, checked as any file
/// written is (`site::check_file`). What writes a binary from bytes goes through here, so it never needs to know
/// how they are kept.
pub fn stage_bytes(conn: &Connection, actor: &Actor, path: &str, bytes: &[u8], note: &str) -> Result<bool, String> {
    use base64::Engine;
    let content = base64::engine::general_purpose::STANDARD.encode(bytes);
    crate::site::check_file(path, &content)?;
    stage_file(conn, actor, path, crate::site::Put::Bytes(bytes), note)
}

/// A site file's content as its row holds it. A binary's bytes go beside the database (`blobs::put`), flushed to
/// the disk before the row that names them is written, where this environment writes them there
/// (`blobs::on_disk`); else into the row as base64, as every release reads it. Text, and bytes put already, as they
/// are.
fn file_doc(conn: &Connection, path: &str, put: crate::site::Put) -> Result<Value, String> {
    use crate::site::Put;
    use base64::Engine;
    let b64 = &base64::engine::general_purpose::STANDARD;
    let place = conn.system().map(|(home, name)| (crate::blobs::on_disk(&home), crate::site::files_dir(&home, &name)));
    let disk = place.as_ref().filter(|(on, _)| *on).map(|(_, files)| files);
    let reference = |b: &crate::site::Blob| serde_json::to_value(b).map_err(|e| e.to_string());
    let bytes: Vec<u8> = match put {
        Put::Text(t) if !crate::site::is_binary(path) => return Ok(Value::String(t.to_string())),
        Put::Text(t) if disk.is_none() => return Ok(Value::String(t.to_string())),
        Put::Text(t) => crate::site::decode_binary(t).ok_or_else(|| format!("站点文件“{path}”不是有效的 base64。"))?,
        Put::Bytes(b) if disk.is_none() => return Ok(Value::String(b64.encode(b))),
        Put::Bytes(b) => b.to_vec(),
        Put::Blob(b) if disk.is_some() => return reference(b),
        // Put while this environment wrote bytes beside the database, staged once it no longer does: into the row.
        Put::Blob(b) => {
            let files = place.map(|(_, f)| f).ok_or_else(|| format!("站点文件“{path}”的内容不在这个系统里。"))?;
            return Ok(Value::String(b64.encode(crate::site::Stored::Blob(b.clone()).bytes(path, &files)?)));
        }
    };
    reference(&crate::blobs::put(disk.expect("on disk"), &bytes)?)
}

pub fn setting_title(key: &str) -> &'static str {
    SETTINGS.iter().find(|(n, _)| *n == key).map_or("设置", |(_, t)| *t)
}

/// `records:<collection>` in a list of targets: every record of that collection with a change waiting, as
/// `record:<id>`; the rest as they are. A batch of records goes to publish as one line.
pub fn expand(conn: &Connection, actor: &Actor, list: &[String]) -> Result<Vec<String>, String> {
    let reach = crate::reach::Reach::of(conn, actor);
    let mut out = vec![];
    for t in list {
        let Some(name) = t.strip_prefix("records:") else {
            out.push(t.clone());
            continue;
        };
        // A collection outside an actor's surfaces has nothing waiting, as far as they can tell: the same words
        // as for one that is not there, and no record of it is named.
        if reach.as_ref().is_some_and(|r| !r.collection(name)) {
            return Err(format!("“{t}”：集合“{name}”没有等待发布的记录改动。"));
        }
        let fail = |e: crate::db::Error| format!("读取集合“{name}”的待发布记录失败：{e}");
        let mut stmt = conn.prepare(&format!("SELECT id FROM records WHERE collection = ?1 AND {WAITS} ORDER BY id")).map_err(fail)?;
        let ids: Vec<i64> = stmt.query_map([name], |r| r.get(0)).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
        if ids.is_empty() {
            return Err(format!("“{t}”：集合“{name}”没有等待发布的记录改动。"));
        }
        out.extend(ids.into_iter().map(|id| format!("record:{id}")));
    }
    Ok(out)
}

/// What the migrations among `targets` would take away from the system's own data as it is now, a sentence each
/// (`appdata::Change::lost`): what a person is told before saying yes to them, and why a publish agreed to
/// beforehand asks all the same. One that could not be tried is among them, in the words that say so: what it
/// takes cannot be seen, which is not "nothing"; and so is a look that could not be made at all (the data busy, its
/// server not answering, a migration that cannot be applied: the request then made says a problem that stays,
/// `requests::create`). Last, when there is any, whether the data is copied aside first (`appdata::aside`). Empty
/// when they take nothing.
pub fn would_lose(conn: &Connection, targets: &[String]) -> Vec<String> {
    let prefix = format!("file:{}", crate::appdata::MIGRATIONS);
    let Some((home, name)) = conn.system().filter(|_| targets.iter().any(|t| t.starts_with(&prefix))) else { return vec![] };
    let mut out: Vec<String> = match crate::appdata::foreseen(conn, &home, &name) {
        Ok(all) => all.into_iter().filter(|c| targets.contains(&format!("{prefix}{}", c.name))).flat_map(|c| if c.untried { c.did } else { c.lost }).collect(),
        Err(e) => vec![format!("这会儿没能先看迁移会改掉什么（{}）", e.trim_end_matches('。'))],
    };
    if !out.is_empty() {
        out.push(crate::appdata::aside(&home, &name).to_string());
    }
    out
}

/// Targets as a person reads them: a collection's records, when there are more than a few, as one line with
/// their number; the rest as they are.
pub fn describe(conn: &Connection, targets: &[String]) -> Vec<String> {
    grouped(conn, targets, |c, n| format!("records:{c}（{n} 条记录）"))
}

/// `targets` with each collection's records, when more than a few, as one line that `line(collection, count)`
/// writes.
fn grouped(conn: &Connection, targets: &[String], line: impl Fn(&str, usize) -> String) -> Vec<String> {
    const FEW: usize = 3;
    let ids: Vec<i64> = targets.iter().filter_map(|t| t.strip_prefix("record:")?.parse().ok()).collect();
    if ids.len() <= FEW {
        return targets.to_vec();
    }
    // Whole numbers, written in, a thousand at a time.
    let mut of = std::collections::HashMap::new();
    for some in ids.chunks(1000) {
        let list = some.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        if let Ok(mut stmt) = conn.prepare(&format!("SELECT id, collection FROM records WHERE id IN ({list})")) {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                of.extend(rows.flatten());
            }
        }
    }
    let mut by: Vec<(String, Vec<&String>)> = vec![];
    let mut out = vec![];
    for t in targets {
        match t.strip_prefix("record:").and_then(|id| id.parse::<i64>().ok()).and_then(|id| of.get(&id)) {
            Some(c) => match by.iter_mut().find(|(n, _)| n == c) {
                Some((_, list)) => list.push(t),
                None => by.push((c.clone(), vec![t])),
            },
            None => out.push(t.clone()),
        }
    }
    for (c, list) in by {
        if list.len() > FEW {
            out.push(line(&c, list.len()));
        } else {
            out.extend(list.into_iter().cloned());
        }
    }
    out
}

/// Each field a record's draft changes that the site changed too since the draft was last written (a member, a
/// function, the content API), to another value again: publishing would put the draft's value over theirs unseen. `live` is the
/// live copy as this release found it. A field either side does not have (a definition renamed it) is left alone.
#[allow(clippy::too_many_arguments)]
fn overtaken(conn: &Connection, id: i64, collection: &str, base: Option<&str>, live: Option<&str>, draft: Option<&str>, problems: &mut Vec<(i64, String)>) -> Result<(), String> {
    let (Some(base), Some(live), Some(draft)) = (base, live, draft) else { return Ok(()) };
    if base == live {
        return Ok(());
    }
    let parse = |t: &str| serde_json::from_str::<Value>(t).unwrap_or(Value::Null);
    let (base, live, draft) = (parse(base), parse(live), parse(draft));
    let def = current_def(conn, collection).ok().flatten();
    let title = |k: &str| def.as_ref().and_then(|d| d.field(k)).map_or_else(|| k.to_string(), |f| f.title.clone());
    for (k, mine) in draft.as_object().into_iter().flatten() {
        let (Some(was), Some(now)) = (base.get(k), live.get(k)) else { continue };
        if mine != was && now != was && mine != now {
            problems.push((id, format!("record:{id} 的“{}”网站上现在是 {now}（草稿里是 {mine}，原来是 {was}）", title(k))));
        }
    }
    Ok(())
}

/// Record ids named by `/_r/<id>` links in `text`.
pub(crate) fn refs_in(text: &str) -> Vec<i64> {
    text.match_indices("/_r/")
        .filter_map(|(i, _)| text[i + 4..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok())
        .collect()
}

/// No dead links: what this release puts live may only link (`/_r/<id>`) to records that are live after it, and
/// a record it takes offline may not be linked from anything that stays live.
/// What an actor with surfaces of their own is told when something outside them stands in the way of a publish.
const ELSEWHERE: &str = "你管理的范围之外还有东西拦着这次发布（比如别处的内容还链接着要删的记录）：请找最高管理员。";

/// `reach`: the actor has surfaces of their own. Whether a record outside them is live is not theirs to learn, so a
/// link of theirs to one is let through unchecked; and what holds a link to a record they take away is named only
/// when it is theirs.
fn check_links(conn: &Connection, reach: Option<&crate::reach::Reach>, released: &[(i64, String)], files: &[String], gone: &[i64], problems: &mut Vec<String>) -> Result<(), String> {
    let fail = |e: crate::db::Error| format!("检查链接失败：{e}");
    let mut sources: Vec<(String, String)> = vec![];
    let ids: Vec<i64> = released.iter().map(|(id, _)| *id).collect();
    let mut docs = by_ids(conn, &ids, "SELECT id, published FROM records", " AND published LIKE '%/\\_r/%' ESCAPE '\\'", |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?;
    for id in ids {
        if let Some(doc) = docs.remove(&id) {
            sources.push((format!("record:{id}"), doc));
        }
    }
    for path in files {
        let doc: Option<String> = conn.query_row("SELECT published FROM site_files WHERE path = ?1", [path], |r| r.get(0)).map_err(fail)?;
        sources.push((format!("file:{path}"), doc.unwrap_or_default()));
    }
    let mut linked: Vec<i64> = sources.iter().flat_map(|(_, text)| refs_in(text)).collect();
    linked.sort_unstable();
    linked.dedup();
    let live = live_among(conn, &linked).map_err(fail)?;
    for (from, text) in &sources {
        for id in refs_in(text) {
            if !live.contains_key(&id) && reach.is_none_or(|r| r.record(conn, id)) {
                problems.push(format!("{from} 链接到 record:{id}，它不在线上：请把它一起发布，或先去掉这个链接。"));
            }
        }
    }
    if !gone.is_empty() {
        // Whatever stays live and holds a link at all is read once, however many records go: along the indexes of
        // what links (`routes::LINKING`).
        // ponytail: every live copy that holds a link, one pass; keep a table of who links to whom if taking
        // records off a site where most records link is ever slow.
        let l = crate::routes::LINKING;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT 'record:' || id, published FROM records WHERE {l} AND published LIKE '%/\\_r/%' ESCAPE '\\' \
                 UNION ALL SELECT 'file:' || path, published FROM site_files WHERE {l} AND published LIKE '%/\\_r/%' ESCAPE '\\'",
            ))
            .map_err(fail)?;
        let holders: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
        for (from, text) in holders {
            for id in refs_in(&text) {
                if gone.contains(&id) {
                    problems.push(format!("record:{id} 还被 {from} 链接着，删掉会留下死链：请先改掉那个链接，或一起发布。"));
                }
            }
        }
    }
    Ok(())
}

/// A site option: the live value, or with `effective` the draft if there is one (a pending deletion reads as unset).
pub fn setting(conn: &Connection, key: &str, effective: bool) -> Value {
    let row: Option<(Option<String>, Option<String>, bool)> = conn
        .query_row("SELECT published, draft, draft_deleted FROM options WHERE key = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .ok()
        .flatten();
    let Some((published, draft, deleting)) = row else { return Value::Null };
    let json = if !effective { published } else if deleting { None } else { draft.or(published) };
    parse_doc(&json)
}
