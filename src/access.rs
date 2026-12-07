//! Who may read a collection's live records and who may add to it from the site. Records a visitor or member
//! adds go live at once (a form submission, a comment, an order), stamped with their owner.

use crate::changes;
use crate::members::Member;
use crate::schema::{fill_defaults, normalize, Access, CollectionDef, Create, FieldType, Read};
use crate::db::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Viewer {
    /// A valid API key: sees everything that is live.
    Key,
    /// A logged-in member, by id.
    Member(i64),
    Anon,
}

impl Viewer {
    /// Who a page's `member` is (as `members::member_json` gives them; none: a visitor). A member a page is
    /// tried as before they exist may have no id: still a member, who owns nothing.
    pub fn of(member: Option<&Value>) -> Viewer {
        member.filter(|m| m.is_object()).map_or(Viewer::Anon, |m| Viewer::Member(m["id"].as_i64().unwrap_or(0)))
    }
}

/// What `viewer` may read: None when nothing; Some(None) for every live record; Some(Some(id)) for the records
/// member `id` owns.
fn read_filter(access: &Access, viewer: Viewer) -> Option<Option<i64>> {
    match (access.read, viewer) {
        (_, Viewer::Key) | (Read::Public, _) | (Read::Members, Viewer::Member(_)) => Some(None),
        (Read::Owner, Viewer::Member(id)) => Some(Some(id)),
        _ => None,
    }
}

/// What a reader may see of a collection's live records.
#[derive(Clone)]
pub enum Scope {
    All,
    /// The records this member added.
    Owner(i64),
    /// The records a read rule lets them see.
    Rule(crate::rules::Compiled),
}

impl Scope {
    /// Narrows a query to what the reader may see.
    pub fn apply(self, q: &mut crate::query::Query) {
        match self {
            Scope::All => {}
            Scope::Owner(id) => q.owner = Some(id),
            Scope::Rule(rule) => q.rule = Some(rule),
        }
    }
}

/// What `viewer` may read of `def`: `None` when nothing. A read rule never says "nothing" up front: it is
/// asked of every record, a visitor included (a rule may open some records to everyone). `member` is the
/// viewer as the caller already has them (a page's `member`, who may be someone tried out and not stored);
/// without it a member is looked up.
pub fn read_scope(conn: &Connection, def: &CollectionDef, viewer: Viewer, member: Option<&Value>) -> Result<Option<Scope>, String> {
    if let (Some(rule), false) = (&def.access.read_rule, viewer == Viewer::Key) {
        let stored = match (member, viewer) {
            (None, Viewer::Member(id)) => crate::members::by_id(conn, id).map(|m| crate::members::member_json(&m)),
            _ => None,
        };
        return crate::rules::compile(conn, Some(def), rule, member.or(stored.as_ref()), None).map(|rule| Some(Scope::Rule(rule)));
    }
    Ok(read_filter(&def.access, viewer).map(|owner| owner.map_or(Scope::All, Scope::Owner)))
}

/// The records among `ids` of `def` that `scope` lets its reader see, as a list gives them: one record's page, a
/// search hit or a relation followed reads what the collection's lists would. `live` false reads drafts over live
/// copies, as a preview does.
pub fn visible_rows(conn: &Connection, def: &CollectionDef, scope: &Scope, ids: &[i64], live: bool) -> Result<Vec<crate::query::Row>, String> {
    use crate::query::{Query, Status};
    let status = if live { vec![] } else { vec![Status::Draft, Status::Changed, Status::Published] };
    let mut out = vec![];
    for some in ids.chunks(100) {
        let mut q = Query { status: status.clone(), limit: some.len() as i64, ids: Some(some.to_vec()), ..Default::default() };
        scope.clone().apply(&mut q);
        out.extend(crate::query::rows(conn, def, &q, live)?);
    }
    Ok(out)
}

/// The caller of a content request: a valid key wins (`keyed`: one was presented and the ledger knows it,
/// `auth::actor_from_key`), then a member session (only while member login is live), as the page it was sent
/// from (`at`) takes accounts: another surface's account is a visitor there.
pub fn viewer(conn: &Connection, keyed: bool, member_token: Option<&str>, at: &str) -> Viewer {
    if keyed {
        return Viewer::Key;
    }
    match member_token {
        Some(t) if crate::members::login_enabled(conn, false) => crate::members::at(conn, t, at).map_or(Viewer::Anon, |m| Viewer::Member(m.id)),
        _ => Viewer::Anon,
    }
}

/// Who adds a record from the site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Submitter {
    Member(i64),
    /// An anonymous visitor, by client address key (for rate limits and history).
    Public(String),
}

/// A visitor is anyone: a few writes an hour, by address.
pub(crate) const PUBLIC_PER_HOUR: i64 = 20;
/// A member signed up and can be shut out, so their writes are limited for real use, bursts and all (a teacher
/// grading a class at a sitting, a chat): this many a minute, and an hour. (The shield's per-member request count,
/// 240 a minute, sits above the minute's.)
pub(crate) const MEMBER_PER_MINUTE: i64 = 120;
pub(crate) const MEMBER_PER_HOUR: i64 = 2000;
pub const MAX_SUBMIT_BYTES: usize = 64 * 1024;

fn db(e: crate::db::Error) -> String {
    format!("读取数据库失败：{e}")
}

/// Adds a record to a live collection whose `create` rule lets `who` do it. It is live at once: no draft, a
/// version row with actor `member:<id>` or `public:<client>` and note visitor submission. Returns the new record's id.
pub fn submit(conn: &Connection, collection: &str, data: &Value, who: &Submitter) -> Result<i64, String> {
    let def = changes::live_def(conn, collection).map_err(|_| format!("没有可以提交的“{collection}”。"))?;
    let allowed = match (&def.access.create_rule, def.access.create, who) {
        // A condition: asked once the values are known, below.
        (Some(_), _, _) => true,
        (None, Create::Public, _) | (None, Create::Members, Submitter::Member(_)) => true,
        (None, Create::Members, Submitter::Public(_)) => return Err("请先登录再提交。".into()),
        (None, Create::None, _) => false,
    };
    if !allowed || def.single {
        return Err(format!("“{}”不接受提交。", def.title));
    }
    if data.to_string().len() > MAX_SUBMIT_BYTES {
        return Err("提交的内容太长了。".into());
    }
    // One commit from the first write on: the old attempts cleared, this one counted, the record and what is told
    // about it. Refused or failed, it keeps nothing.
    let whole = conn.savepoint("hc_submit").map_err(db)?;
    let (key, actor) = throttle(conn, who)?;
    let owner = match who {
        Submitter::Member(id) => Some(*id),
        Submitter::Public(_) => None,
    };
    let doc = clean(&def, fill_defaults(&def, normalize(&def, &json!({}), data)?)?);
    crate::media::own_files(conn, &doc.to_string(), None, owner)?;
    if let Some(rule) = &def.access.create_rule {
        let member = match who {
            Submitter::Member(id) => crate::members::by_id(conn, *id).map(|m| crate::members::member_json(&m)),
            Submitter::Public(_) => None,
        };
        if !crate::rules::create_allows(conn, &def, rule, member.as_ref(), &doc)? {
            return Err(if member.is_some() { format!("“{}”不接受提交。", def.title) } else { "请先登录再提交。".into() });
        }
    }
    unique(conn, &def, None, &doc)?;
    check_live_relations(conn, &def, &doc)?;
    conn.prepare("INSERT INTO member_attempts(key) VALUES (?1)").and_then(|mut s| s.execute([&key])).map_err(db)?;
    let id = insert_live(conn, &def, std::slice::from_ref(&doc), owner, true, &actor, "访客提交")?[0];
    crate::hooks::fire(conn, "submit", &crate::hooks::summary(&def, &doc), json!({ "collection": collection, "id": id, "record": doc }));
    // A system whose content lives in its own database: there first.
    pushed(conn, whole)?;
    Ok(id)
}

/// The rate-limit key and the history name of `who`; an error, saying which limit, when they wrote too much within
/// the minute or the hour.
fn throttle(conn: &Connection, who: &Submitter) -> Result<(String, String), String> {
    let (key, per_minute, per_hour, actor) = match who {
        Submitter::Member(id) => (format!("submit:m:{id}"), MEMBER_PER_MINUTE, MEMBER_PER_HOUR, format!("member:{id}")),
        // The client address is only a rate-limit key, deleted within the hour; history just says visitor.
        Submitter::Public(client) => (format!("submit:ip:{client}"), PUBLIC_PER_HOUR, PUBLIC_PER_HOUR, "访客".to_string()),
    };
    conn.prepare("DELETE FROM member_attempts WHERE at <= datetime('now', '-1 hour')").and_then(|mut s| s.execute([])).map_err(db)?;
    let (minute, hour): (i64, i64) = conn
        .query_row("SELECT count(CASE WHEN at > datetime('now', '-1 minute') THEN 1 END), count(*) FROM member_attempts WHERE key = ?1", [&key], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(db)?;
    if minute >= per_minute && per_minute < per_hour {
        return Err(format!("提交太频繁：每分钟最多 {per_minute} 次，请过一会儿再试。"));
    }
    if hour >= per_hour {
        return Err(format!("提交太频繁：每小时最多 {per_hour} 次，请过一会儿再试。"));
    }
    Ok((key, actor))
}

/// Rich text from the site is cleaned, and keeps no images.
pub fn clean(def: &CollectionDef, mut doc: Value) -> Value {
    // Made once: its lists of tags and attributes are a few dozen sets to build, for every record written.
    static CLEANER: std::sync::LazyLock<ammonia::Builder> = std::sync::LazyLock::new(|| {
        let mut b = ammonia::Builder::default();
        b.rm_tags(["img"]);
        b
    });
    for f in def.fields.iter().filter(|f| f.kind == FieldType::Richtext) {
        if let Some(html) = doc.get(&f.name).and_then(Value::as_str) {
            let clean = CLEANER.clean(html).to_string();
            doc[&f.name] = json!(clean);
        }
    }
    doc
}

/// `check_unique` with a generic message: the real one names the other record's id and value, which a visitor
/// must not learn.
pub(crate) fn unique(conn: &Connection, def: &CollectionDef, id: Option<i64>, doc: &Value) -> Result<(), String> {
    changes::check_unique(conn, def, id, doc, true).map_err(|e| {
        let field = def.fields.iter().find(|f| e.contains(&format!("“{}”", f.name))).map_or("填写的内容", |f| f.title.as_str());
        format!("“{field}”这个值已经有人用过了。")
    })
}

/// One line of history for a record a visitor or member wrote: what it is now (none: removed) and what it was.
/// Nothing for a collection that keeps no history (`history: false`).
pub(crate) fn history(conn: &Connection, def: &CollectionDef, actor: &str, id: i64, doc: Option<&str>, prev: Option<&str>, note: &str) -> Result<(), String> {
    if !def.keeps_history() {
        return Ok(());
    }
    let release: i64 = conn.query_row("INSERT INTO releases(actor, note) VALUES (?1, ?2) RETURNING id", params![actor, note], |r| r.get(0)).map_err(db)?;
    conn.prepare("INSERT INTO versions(release_id, target, doc, prev, actor, note) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")
        .and_then(|mut s| s.execute(params![release, format!("record:{id}"), doc, prev, actor, note]))
        .map_err(db)?;
    Ok(())
}

/// `unique` and `check_live_relations` for new records about to be written together, each checked as if the ones
/// before it were already written (its unique values differ from theirs too): one statement for each unique field
/// and each relation field, whatever the number of records. The first record refused, by its place in `docs`, and
/// why; the error is a failure to look.
pub fn check_new(conn: &Connection, def: &CollectionDef, docs: &[Value]) -> Result<Option<(usize, String)>, String> {
    let mut why: Vec<Option<String>> = vec![None; docs.len()];
    for f in def.fields.iter().filter(|f| f.unique) {
        let values: Vec<_> = docs.iter().map(|d| d.get(&f.name).and_then(crate::query::to_sql)).collect();
        for (i, held) in changes::held_live(conn, def, f, &values)?.into_iter().enumerate() {
            // A script sends one number as one kind (integer or not), so equal values are equal here as in SQL.
            if held || (values[i].is_some() && values[..i].contains(&values[i])) {
                why[i].get_or_insert_with(|| format!("“{}”这个值已经有人用过了。", f.title));
            }
        }
    }
    for f in def.fields.iter().filter(|f| f.kind == FieldType::Relation) {
        let ids = |d: &Value| -> Vec<i64> {
            match d.get(&f.name) {
                Some(Value::Array(a)) => a.iter().filter_map(Value::as_i64).collect(),
                v => v.and_then(Value::as_i64).into_iter().collect(),
            }
        };
        let mut all: Vec<i64> = docs.iter().flat_map(ids).collect();
        all.sort_unstable();
        all.dedup();
        let mut live = std::collections::HashSet::new();
        for some in all.chunks(1000) {
            let list = (0..some.len()).map(|i| format!("?{}", i + 2)).collect::<Vec<_>>().join(", ");
            let sql = format!("SELECT id FROM records WHERE collection = ?1 AND published IS NOT NULL AND id IN ({list})");
            let values = std::iter::once(crate::db::Value::Text(f.target.clone().unwrap_or_default())).chain(some.iter().map(|id| crate::db::Value::Integer(*id)));
            let found: Vec<i64> = conn.prepare(&sql).and_then(|mut s| s.query_map(crate::db::params_from_iter(values), |r| r.get(0))?.collect()).map_err(db)?;
            live.extend(found);
        }
        for (i, d) in docs.iter().enumerate() {
            if ids(d).iter().any(|id| !live.contains(id)) {
                why[i].get_or_insert_with(|| format!("“{}”选的内容不存在。", f.title));
            }
        }
    }
    Ok(why.iter_mut().enumerate().find_map(|(i, w)| w.take().map(|w| (i, w))))
}

/// New live records of `def`, checked (`check_new`) and as they will be stored (`docs`), owned by `owner`, written
/// together: a few statements the connection keeps for the records, slugs and all, one for the members' files they
/// hold and, unless the collection keeps no history, a few for a line of history each under `actor`. Their ids, in
/// the order of `docs`.
/// `submitted`: someone on the site added them (the admin's "N new" counts these), not the environment's own work.
#[allow(clippy::too_many_arguments)]
pub fn insert_live(conn: &Connection, def: &CollectionDef, docs: &[Value], owner: Option<i64>, submitted: bool, actor: &str, note: &str) -> Result<Vec<i64>, String> {
    use crate::db::Value as Sql;
    if docs.is_empty() {
        return Ok(vec![]);
    }
    // The numbers they and their history will get, known before they are written so that the slugs (which may be
    // made from them) go in with the records and the history needs nothing handed back: the next ones each table
    // gives, as nothing else writes in between (a write holds the database's one write lock).
    let (first, release): (i64, i64) = conn
        .query_row(
            "SELECT max(coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'records'), 0), coalesce((SELECT max(id) FROM records), 0)) + 1, \
             coalesce((SELECT max(id) FROM releases), 0) + 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(db)?;
    // On a system whose content is on a server, from the counter there (`owncoll::moved::new_ids`).
    let ids: Vec<i64> = match crate::owncoll::moved::new_ids(conn, docs.len())? {
        Some(ids) => ids,
        None => (first..).take(docs.len()).collect(),
    };
    let slugs = crate::routes::slugs_for_new(conn, def, &ids, docs)?;
    let texts: Vec<String> = docs.iter().map(Value::to_string).collect();
    let at = if submitted { "datetime('now')" } else { "NULL" };
    let rows = ids.iter().zip(&texts).zip(slugs).flat_map(|((id, text), slug)| [Sql::Integer(*id), Sql::Text(text.clone()), Sql::Text(slug)]);
    let head = "INSERT INTO records(id, published, slug, collection, owner, submitted_at)";
    insert_rows(conn, head, &format!("(#, #, #, ?1, ?2, {at})"), params![def.name, owner], 3, rows.collect()).map_err(db)?;
    crate::media::note_new_uses(conn, &ids, &texts)?;
    if def.keeps_history() {
        let releases: Vec<Sql> = (release..).take(docs.len()).map(Sql::Integer).collect();
        insert_rows(conn, "INSERT INTO releases(id, actor, note)", "(#, ?1, ?2)", params![actor, note], 1, releases).map_err(db)?;
        let versions = ids.iter().zip(texts).enumerate().flat_map(|(i, (id, text))| [Sql::Integer(release + i as i64), Sql::Text(format!("record:{id}")), Sql::Text(text)]);
        insert_rows(conn, "INSERT INTO versions(release_id, target, doc, prev, actor, note)", "(#, #, #, NULL, ?1, ?2)", params![actor, note], 3, versions.collect()).map_err(db)?;
    }
    Ok(ids)
}

/// `head VALUES row, row, …` for many rows, in a few statements the connection keeps: pieces of 256 rows, then
/// 128, 64, … 1, so however many rows come there are few texts to read. In `row`, `?1`… are `shared`, and each `#`
/// is the row's next one of `values`, `width` a row. One statement each, not one a row: a statement that changes
/// the search index makes it write out what it holds first.
fn insert_rows(conn: &Connection, head: &str, row: &str, shared: Vec<crate::db::Value>, width: usize, values: Vec<crate::db::Value>) -> crate::db::Result<()> {
    let mut values = values.into_iter();
    let mut left = values.len() / width;
    while left > 0 {
        let n = if left >= 256 { 256 } else { 1 << left.ilog2() };
        let mut k = shared.len();
        let mut one = || {
            let mut out = String::new();
            for (i, part) in row.split('#').enumerate() {
                if i > 0 {
                    k += 1;
                    out.push_str(&format!("?{k}"));
                }
                out.push_str(part);
            }
            out
        };
        let sql = format!("{head} VALUES {}", (0..n).map(|_| one()).collect::<Vec<_>>().join(", "));
        conn.prepare(&sql)?.execute(shared.iter().cloned().chain(values.by_ref().take(n * width)).collect::<Vec<_>>())?;
        left -= n;
    }
    Ok(())
}

/// Why a change from the site was turned away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not logged in.
    Login,
    /// Not allowed, or no such record: the two get one answer, so nobody learns which records exist.
    Forbidden,
    /// The values sent do not fit the collection.
    Invalid,
    /// Something else still needs this record.
    Conflict,
    /// Too many writes within the hour.
    Busy,
    Broken,
}

pub type Refused = (Refusal, String);

fn broken(e: String) -> Refused {
    (Refusal::Broken, e)
}

/// The write's transaction `whole` committed, after its records went to the system's own database, when its
/// content lives there (`owncoll::moved::push`). Refused for a conflict, it is undone and what the system's
/// database changed is copied in (`settle`), so that a try again is not refused for the same change. Kept there and
/// not here, it is copied in from there the same way, and the visitor is not told to do it again.
fn pushed(conn: &Connection, whole: crate::db::Savepoint<'_>) -> Result<(), crate::owncoll::moved::NotPushed> {
    // Whether the push commits there: it has records to write.
    let sends = crate::owncoll::moved::is_moved(conn).unwrap_or(false) && crate::owncoll::moved::outbox(conn).unwrap_or(true);
    if let Err(e) = crate::owncoll::moved::push(conn, None, None) {
        whole.rollback();
        if e.settle {
            crate::owncoll::moved::settle(conn);
        }
        return Err(e);
    }
    whole.release().map_err(|e| {
        if sends {
            crate::owncoll::moved::settle(conn);
        }
        let said = match sends {
            true => format!("这次的改动存进了系统自己的数据库，这里没能存下（{}）：harness 跟上那边以后这里就有，不用再做一次。", db(e)),
            false => db(e),
        };
        crate::owncoll::moved::NotPushed { changed: false, settle: false, unknown: sends, said }
    })
}

/// A write the system's own database did not take (`owncoll::moved::push`): a conflict when it changed the same
/// record meanwhile.
fn unpushed(e: crate::owncoll::moved::NotPushed) -> Refused {
    (if e.changed { Refusal::Conflict } else { Refusal::Broken }, e.said)
}

/// A live record of `collection` that the collection's rule (`update` or `delete`) lets `who` act on, with the
/// definition, the stored document as text, any pending draft, and who they are in history. `data` is what the
/// request sends, for rules that look at it.
#[allow(clippy::type_complexity)]
fn permitted(
    conn: &Connection, collection: &str, id: i64, who: &Submitter, verb: &str, rule: fn(&Access) -> Option<&str>, data: Option<&Value>,
) -> Result<(CollectionDef, String, Value, Option<String>, Option<Member>, String, String), Refused> {
    let refuse = |title: &str| (Refusal::Forbidden, format!("“{title}”不接受{verb}。"));
    let def = changes::live_def(conn, collection).map_err(|_| refuse(collection))?;
    let Some(rule) = rule(&def.access).map(str::to_string) else { return Err(refuse(&def.title)) };
    let (key, actor) = throttle(conn, who).map_err(|e| (Refusal::Busy, e))?;
    let member = match who {
        Submitter::Member(id) => crate::members::by_id(conn, *id),
        Submitter::Public(_) => None,
    };
    let no = || match member {
        Some(_) => (Refusal::Forbidden, format!("没有权限{verb}这条内容，或者它不存在。")),
        None => (Refusal::Login, format!("请先登录再{verb}。")),
    };
    let row: Option<(String, Option<String>)> = conn
        .query_row("SELECT published, draft FROM records WHERE id = ?1 AND collection = ?2 AND published IS NOT NULL", params![id, collection], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(|e| broken(db(e)))?;
    let Some((text, draft)) = row else { return Err(no()) };
    let old: Value = serde_json::from_str(&text).map_err(|e| broken(format!("记录 {id} 的内容已损坏：{e}")))?;
    // Before the values are looked at closely: someone who may not write learns nothing about what would fit.
    let wanted = data.map(|d| merged(&old, d));
    if !crate::rules::allows(conn, &def, &rule, member.as_ref(), id, wanted.as_ref()).map_err(broken)? {
        return Err(no());
    }
    Ok((def, text, old, draft, member, key, actor))
}

/// `base` with the keys of `over` written on top.
pub(crate) fn merged(base: &Value, over: &Value) -> Value {
    let mut out = base.clone();
    if let (Some(out), Some(over)) = (out.as_object_mut(), over.as_object()) {
        out.extend(over.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    out
}

/// Changes the fields in `data` of a live record, when the collection's `update` rule lets `who`. Live at once,
/// like a submission (see `write_live`).
pub fn update(conn: &Connection, collection: &str, id: i64, data: &Value, who: &Submitter, expect: Option<i64>) -> Result<(), Refused> {
    if data.to_string().len() > MAX_SUBMIT_BYTES {
        return Err((Refusal::Invalid, "提交的内容太长了。".into()));
    }
    // One commit from the first write on (the old attempts cleared): refused or failed, it keeps nothing.
    let whole = conn.savepoint("hc_change").map_err(|e| broken(db(e)))?;
    let (def, text, old, draft, member, key, actor) = permitted(conn, collection, id, who, "修改", |a| a.update.as_deref(), Some(data))?;
    let doc = clean(&def, normalize(&def, &old, data).map_err(|e| (Refusal::Invalid, e))?);
    let by = match who {
        Submitter::Member(id) => Some(*id),
        Submitter::Public(_) => None,
    };
    crate::media::own_files(conn, &doc.to_string(), Some(&text), by).map_err(|e| (Refusal::Invalid, e))?;
    // Again on what will really be stored: cleaning may have changed a value the rule looks at.
    let rule = def.access.update.as_deref().unwrap_or("none");
    if !crate::rules::allows(conn, &def, rule, member.as_ref(), id, Some(&doc)).map_err(broken)? {
        return Err((Refusal::Forbidden, "没有权限修改这条内容，或者它不存在。".into()));
    }
    write_live(conn, &def, id, &text, draft.as_deref(), data, &doc, expect, &actor, "访客修改")?;
    conn.prepare("INSERT INTO member_attempts(key) VALUES (?1)").and_then(|mut s| s.execute([&key])).map_err(|e| broken(db(e)))?;
    pushed(conn, whole).map_err(unpushed)
}

/// What every change of a live record does, whoever makes it (a visitor or member through `update`, a function):
/// `doc`, the live copy `text` with what `sent` asks for on top, normalized and cleaned, is checked (unique values,
/// relations) and written, on version `expect` when one is given. A pending draft follows in the fields it left
/// alone, so publishing it does not undo this; a field the draft itself changed keeps the admin's value: it is
/// theirs to publish, and the review shows it against what is live now.
#[allow(clippy::too_many_arguments)]
pub fn write_live(
    conn: &Connection, def: &CollectionDef, id: i64, text: &str, draft: Option<&str>, sent: &Value, doc: &Value, expect: Option<i64>, actor: &str, note: &str,
) -> Result<(), Refused> {
    let invalid = |e: String| (Refusal::Invalid, e);
    unique(conn, def, Some(id), doc).map_err(invalid)?;
    check_live_relations(conn, def, doc).map_err(invalid)?;
    let old: Value = serde_json::from_str(text).map_err(|e| broken(format!("记录 {id} 的内容已损坏：{e}")))?;
    let pending = match draft {
        Some(d) => {
            let mut d: Value = serde_json::from_str(d).map_err(|e| broken(format!("记录 {id} 的草稿已损坏：{e}")))?;
            if let (Some(d), Some(sent)) = (d.as_object_mut(), sent.as_object()) {
                for k in sent.keys().filter(|k| d.get(*k) == old.get(*k)).cloned().collect::<Vec<_>>() {
                    d.insert(k.clone(), doc[&k].clone());
                }
            }
            Some(d.to_string())
        }
        None => None,
    };
    let now = doc.to_string();
    // On the version read, in the write itself: another writer or server may have written in between.
    let changed = conn
        .prepare("UPDATE records SET published = ?2, draft = coalesce(?3, draft), updated_at = datetime('now') WHERE id = ?1 AND published IS NOT NULL AND (?4 IS NULL OR version = ?4)")
        .and_then(|mut s| s.execute(params![id, now, pending, expect]))
        .map_err(|e| broken(db(e)))?;
    if changed == 0 {
        let version: i64 = conn.query_row("SELECT version FROM records WHERE id = ?1", [id], |r| r.get(0)).map_err(|e| broken(db(e)))?;
        return Err((Refusal::Conflict, stale(id, version)));
    }
    crate::media::note_uses(conn, id, Some(&now)).map_err(broken)?;
    history(conn, def, actor, id, Some(&now), Some(text), note).map_err(broken)
}

/// Said to a writer whose version of the record is old.
pub(crate) fn stale(id: i64, now: i64) -> String {
    format!("记录 {id} 在你读出来以后被改过了（现在是第 {now} 版）：请重新读一遍再改，免得盖掉别人改的。")
}

/// Removes a live record, when the collection's `delete` rule lets `who` (see `remove_live`).
pub fn delete(conn: &Connection, collection: &str, id: i64, who: &Submitter) -> Result<(), Refused> {
    // One commit from the first write on (the old attempts cleared): refused or failed, it keeps nothing.
    let whole = conn.savepoint("hc_remove").map_err(|e| broken(db(e)))?;
    let (def, text, _, _, _, key, actor) = permitted(conn, collection, id, who, "删除", |a| a.delete.as_deref(), None)?;
    remove_live(conn, &def, id, &text, &actor, "访客删除")?;
    conn.prepare("INSERT INTO member_attempts(key) VALUES (?1)").and_then(|mut s| s.execute([&key])).map_err(|e| broken(db(e)))?;
    pushed(conn, whole).map_err(unpushed)
}

/// What every removal of a live record does, whoever makes it: refused while another live record points at it or
/// something live links to it (either would be left pointing at nothing, and publishing checks both). What the
/// admin had waiting for it goes too, so publishing does not bring it back; history keeps what it was, so the admin
/// can.
pub fn remove_live(conn: &Connection, def: &CollectionDef, id: i64, text: &str, actor: &str, note: &str) -> Result<(), Refused> {
    if pointed_at(conn, &def.name, id).map_err(broken)? {
        return Err((Refusal::Conflict, "还有别的内容用到这一条，不能删除。".into()));
    }
    if linked(conn, id).map_err(broken)? {
        return Err((Refusal::Conflict, "网站上还有链接指向这一条，不能删除：先去掉那个链接。".into()));
    }
    conn.prepare(
        "UPDATE records SET published = NULL, draft = NULL, draft_actor = NULL, draft_note = NULL, draft_slug = NULL, draft_base = NULL, draft_owner = NULL, draft_deleted = 0, \
         updated_at = datetime('now') WHERE id = ?1",
    )
    .and_then(|mut s| s.execute([id]))
    .map_err(|e| broken(db(e)))?;
    history(conn, def, actor, id, None, Some(text), note).map_err(broken)
}

/// Whether a live site file or another live record links to record `id` (`/_r/<id>`).
// ponytail: reads every live copy that links to some record (`routes::LINKING`), however few link to this one;
// keep a table of who links to whom if a site where most records hold links ever removes them often.
fn linked(conn: &Connection, id: i64) -> Result<bool, String> {
    let l = crate::routes::LINKING;
    let sql = format!(
        "SELECT published FROM records WHERE {l} AND published LIKE ?1 ESCAPE '\\' AND id <> ?2 \
         UNION ALL SELECT published FROM site_files WHERE {l} AND published LIKE ?1 ESCAPE '\\'"
    );
    let mut stmt = conn.prepare(&sql).map_err(db)?;
    let texts: Vec<String> = stmt.query_map(params![format!("%/\\_r/{id}%"), id], |r| r.get(0)).map_err(db)?.collect::<Result<_, _>>().map_err(db)?;
    Ok(texts.iter().any(|t| changes::refs_in(t).contains(&id)))
}

/// Whether a live record of any collection has a relation to record `id` of `collection`. Publishing checks
/// every live relation, so a removal that left one dangling would block all later publishes.
// ponytail: a relation field with no index of its own, or of many values, is read record by record over the
// collection that holds it; index the field if removals from large collections pointed at get slow.
pub(crate) fn pointed_at(conn: &Connection, collection: &str, id: i64) -> Result<bool, String> {
    for (name, def) in changes::live_defs_naming(conn, collection)? {
        for f in def.fields.iter().filter(|f| f.kind == FieldType::Relation && f.target.as_deref() == Some(collection) && crate::schema::valid_name(&f.name)) {
            // Names are plain (`changes::parse_def`), and written as they are so the field's own index answers.
            let sql = if f.multiple {
                format!(
                    "SELECT 1 FROM records, json_each(CASE json_type(published,'$.{0}') WHEN 'array' THEN json_extract(published,'$.{0}') \
                     ELSE json_array(json_extract(published,'$.{0}')) END) AS v WHERE collection = '{name}' AND published IS NOT NULL AND v.value = ?1 LIMIT 1",
                    f.name
                )
            } else {
                // One id: a live copy follows the live definition, so it holds a number here.
                format!("SELECT 1 FROM records WHERE collection = '{name}' AND {} = ?1 AND published IS NOT NULL LIMIT 1", crate::query::indexed(&f.name))
            };
            if conn.query_row(&sql, [id], |_| Ok(())).optional().map_err(db)?.is_some() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Relation values must point at live records of the target collection.
pub(crate) fn check_live_relations(conn: &Connection, def: &CollectionDef, doc: &Value) -> Result<(), String> {
    for f in def.fields.iter().filter(|f| f.kind == FieldType::Relation) {
        let ids = match doc.get(&f.name) {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::Null) | None => continue,
            Some(v) => vec![v.clone()],
        };
        let target = f.target.as_deref().unwrap_or_default();
        for id in ids.iter().filter_map(Value::as_i64) {
            let live: Option<i64> = conn
                .query_row("SELECT id FROM records WHERE id = ?1 AND collection = ?2 AND published IS NOT NULL", params![id, target], |r| r.get(0))
                .optional()
                .map_err(db)?;
            if live.is_none() {
                return Err(format!("“{}”选的内容不存在。", f.title));
            }
        }
    }
    Ok(())
}

/// Visitor and member submissions to a collection since `since` (an SQLite datetime), for the nav's "N new".
pub fn new_submissions(conn: &Connection, collection: &str, since: Option<&str>) -> i64 {
    conn.query_row(
        "SELECT count(*) FROM records WHERE collection = ?1 AND submitted_at IS NOT NULL AND published IS NOT NULL AND submitted_at > coalesce(?2, '')",
        params![collection, since],
        |r| r.get(0),
    )
    .unwrap_or(0)
}
