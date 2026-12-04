//! Hand edits: what a person changed on the drafts by hand, one entry per action, so the admin can show what
//! each change was and take it back.
//!
//! An entry says what was done (`what`, for people) and which objects it is about (`about`). When the action
//! rewrote whole drafts (a page's file), it also keeps what each of those drafts was before (`states`) and a
//! print of what it left behind. Taking an entry back puts those drafts back, which is only right while they
//! still are what the entry left: so the later entries on the same drafts are taken back with it, and an entry
//! whose draft was rewritten by something else (the assistant, a key) can only be read, not taken back.
//!
//! Taking an entry back keeps it, marked as taken back (`undone`, with the entry whose undo took it), and each of
//! its drafts keeps what the entry had left there: doing it again puts those back, which is only right while the
//! drafts are still what the undo left. An entry whose objects went live is kept marked as such (`published`), so
//! that whoever asks to take it back is told it is the releases that do that now.
//!
//! The module knows nothing about what the edits are. The canvas writes its entries and undoes its own style
//! edits; the assistant writes one for each of its writes (`chat::run_tool`); any other tool can do the same.

use crate::auth::Actor;
use crate::changes::{self, Target};
use crate::db::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS hand_edits(id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL DEFAULT (datetime('now')),
  actor TEXT NOT NULL, what TEXT NOT NULL, about TEXT NOT NULL DEFAULT '[]', states TEXT NOT NULL DEFAULT '[]');";

/// Entries kept: the oldest go first.
// ponytail: an entry keeps whole drafts, not differences, and 200 of them at most; keep differences if drafts
// get large enough for that to be felt.
const KEEP: i64 = 200;

/// One draft as an entry found it, and a print of what the entry left there.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct State {
    target: String,
    draft: Option<String>,
    deleting: bool,
    #[serde(default)]
    after: String,
    /// Once the entry is taken back: the draft it had left (and whether it waited to be deleted), to redo it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    left: Option<(Option<String>, bool)>,
}

/// The drafts of some objects before an action, to hand to `record` after it.
pub struct Before(Vec<State>);

impl Before {
    /// Adds objects that had no draft at all before the action: what an action that is the first to make them wait
    /// found there, known without reading it.
    pub fn and_clean(mut self, targets: impl IntoIterator<Item = Target>) -> Before {
        for t in targets {
            let target = t.to_string();
            if !self.0.iter().any(|s| s.target == target) {
                self.0.push(State { target, draft: None, deleting: false, after: String::new(), left: None });
            }
        }
        self
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: i64,
    pub at: String,
    pub actor: String,
    pub what: Value,
    pub about: Vec<String>,
    states: Vec<State>,
}

/// The keys of `what` that say what became of an entry.
const UNDONE: &str = "undone";
const PUBLISHED: &str = "published";

impl Entry {
    /// Taken back, and waiting to be done again.
    pub fn undone(&self) -> bool {
        self.what.get(UNDONE).is_some()
    }

    /// Its objects went live since: the releases take it back now.
    pub fn published(&self) -> bool {
        self.what.get(PUBLISHED).is_some()
    }

    fn standing(&self) -> bool {
        !self.undone() && !self.published()
    }

    fn mark(&mut self, key: &str, value: Option<Value>) {
        if let Some(o) = self.what.as_object_mut() {
            match value {
                Some(v) => o.insert(key.into(), v),
                None => o.remove(key),
            };
        }
    }
}

fn db(e: crate::db::Error) -> String {
    format!("读取手动改动的记录失败：{e}")
}

fn print(draft: Option<&str>, deleting: bool) -> String {
    hex::encode(Sha256::digest(format!("{}\u{0}{deleting}", draft.unwrap_or("\u{1}")).as_bytes()))
}

fn print_now(conn: &Connection, target: &str) -> Result<String, String> {
    let (draft, deleting) = changes::draft_state(conn, &Target::parse(target)?)?;
    Ok(print(draft.as_deref(), deleting))
}

/// The drafts of `targets` as they are now.
pub fn before(conn: &Connection, targets: &[Target]) -> Result<Before, String> {
    targets
        .iter()
        .map(|t| changes::draft_state(conn, t).map(|(draft, deleting)| State { target: t.to_string(), draft, deleting, after: String::new(), left: None }))
        .collect::<Result<_, _>>()
        .map(Before)
}

/// Writes an entry for an action that is done: `what` it was, and the drafts among `before` it changed. An action
/// that changed none of them leaves no entry. Returns the entry's id.
pub fn record(conn: &Connection, actor: &Actor, before: Before, what: &Value) -> Result<Option<i64>, String> {
    let mut states = vec![];
    for mut s in before.0 {
        s.after = print_now(conn, &s.target)?;
        if s.after != print(s.draft.as_deref(), s.deleting) {
            states.push(s);
        }
    }
    if states.is_empty() {
        return Ok(None);
    }
    let about: Vec<String> = states.iter().map(|s| s.target.clone()).collect();
    insert(conn, actor, what, &about, &states).map(Some)
}

/// Writes an entry that keeps no drafts: whoever wrote it knows how to take it back (`remove` when it has).
pub fn note(conn: &Connection, actor: &Actor, what: &Value, about: &[Target]) -> Result<i64, String> {
    insert(conn, actor, what, &about.iter().map(ToString::to_string).collect::<Vec<_>>(), &[])
}

fn insert(conn: &Connection, actor: &Actor, what: &Value, about: &[String], states: &[State]) -> Result<i64, String> {
    let id: i64 = conn
        .query_row(
            "INSERT INTO hand_edits(actor, what, about, states) VALUES (?1, ?2, ?3, ?4) RETURNING id",
            params![actor.name, what.to_string(), serde_json::to_string(about).unwrap_or_default(), serde_json::to_string(states).unwrap_or_default()],
            |r| r.get(0),
        )
        .map_err(db)?;
    conn.execute("DELETE FROM hand_edits WHERE id <= ?1", [id - KEEP]).map_err(db)?;
    Ok(id)
}

fn read(r: &crate::db::Row) -> crate::db::Result<Entry> {
    fn parse<T: serde::de::DeserializeOwned + Default>(s: String) -> T {
        serde_json::from_str(&s).unwrap_or_default()
    }
    Ok(Entry { id: r.get(0)?, at: r.get(1)?, actor: r.get(2)?, what: parse(r.get(3)?), about: parse(r.get(4)?), states: parse(r.get(5)?) })
}

const COLUMNS: &str = "id, at, actor, what, about, states";

/// Every entry, newest first, whatever became of it.
fn every(conn: &Connection) -> Result<Vec<Entry>, String> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM hand_edits ORDER BY id DESC")).map_err(db)?;
    let rows = stmt.query_map([], read).map_err(db)?;
    rows.collect::<Result<_, _>>().map_err(db)
}

/// The entries that stand (neither taken back nor gone live), newest first.
fn all(conn: &Connection) -> Result<Vec<Entry>, String> {
    Ok(every(conn)?.into_iter().filter(Entry::standing).collect())
}

/// Writes down anew what became of an entry and what its drafts keep.
fn store(conn: &Connection, e: &Entry) -> Result<(), String> {
    conn.execute("UPDATE hand_edits SET what = ?1, states = ?2 WHERE id = ?3", params![e.what.to_string(), serde_json::to_string(&e.states).unwrap_or_default(), e.id])
        .map(drop)
        .map_err(db)
}

/// For an entry that keeps no drafts (`note`), whose writer took it back or did it again itself: marks it so.
pub fn set_undone(conn: &Connection, id: i64, undone: bool) -> Result<(), String> {
    let Some(mut e) = get(conn, id)? else { return Ok(()) };
    e.mark(UNDONE, undone.then(|| json!(id)));
    store(conn, &e)
}

/// What became of each of `ids` that is still written down: `undo` (it stands), `redo` (taken back) or
/// `published`. For a page that offers each in passing; what can really be done is decided when it is asked.
pub fn marks(conn: &Connection, ids: &[i64]) -> Result<HashMap<i64, &'static str>, String> {
    let Some(low) = ids.iter().min() else { return Ok(HashMap::new()) };
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM hand_edits WHERE id >= ?1")).map_err(db)?;
    let rows = stmt.query_map([low], read).map_err(db)?;
    let mut out = HashMap::new();
    for e in rows {
        let e = e.map_err(db)?;
        if ids.contains(&e.id) {
            out.insert(e.id, if e.published() { "published" } else if e.undone() { "redo" } else { "undo" });
        }
    }
    Ok(out)
}

/// For each object with a standing entry, the newest one: the change to it that taking back starts with.
pub fn newest(conn: &Connection) -> Result<HashMap<String, i64>, String> {
    let mut out = HashMap::new();
    for e in all(conn)? {
        for t in e.about {
            out.entry(t).or_insert(e.id);
        }
    }
    Ok(out)
}

/// Whether entry `id` stands and `target` is as it left it: nothing changed it since.
pub fn left_as_is(conn: &Connection, id: i64, target: &Target) -> Result<bool, String> {
    let Some(e) = get(conn, id)? else { return Ok(false) };
    let target = target.to_string();
    let Some(s) = e.states.iter().find(|s| s.target == target) else { return Ok(false) };
    Ok(e.standing() && s.after == print_now(conn, &target)?)
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<Entry>, String> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM hand_edits WHERE id = ?1"), [id], read).optional().map_err(db)
}

/// The newest entry, when `actor` wrote it in the last `seconds`: the one a further step of the same action joins.
pub fn latest(conn: &Connection, actor: &Actor, seconds: u32) -> Result<Option<Entry>, String> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM hand_edits WHERE id = (SELECT max(id) FROM hand_edits) AND actor = ?1 AND at >= datetime('now', '-{seconds} seconds')"),
        [&actor.name],
        read,
    )
    .optional()
    .map(|e| e.filter(Entry::standing))
    .map_err(db)
}

/// Says anew what an entry was (a further step joined it).
pub fn rewrite(conn: &Connection, id: i64, what: &Value) -> Result<(), String> {
    conn.execute("UPDATE hand_edits SET what = ?1, at = datetime('now') WHERE id = ?2", params![what.to_string(), id]).map(drop).map_err(db)
}

/// A further step of the same action joined entry `id`, which keeps drafts: it says anew what it was, and what it
/// left behind is its drafts as they are now.
pub fn extend(conn: &Connection, id: i64, what: &Value) -> Result<(), String> {
    let Some(mut e) = get(conn, id)? else { return Ok(()) };
    e.what = what.clone();
    for s in &mut e.states {
        s.after = print_now(conn, &s.target)?;
    }
    store(conn, &e)?;
    conn.execute("UPDATE hand_edits SET at = datetime('now') WHERE id = ?1", [id]).map(drop).map_err(db)
}

pub fn remove(conn: &Connection, id: i64) -> Result<(), String> {
    conn.execute("DELETE FROM hand_edits WHERE id = ?1", [id]).map(drop).map_err(db)
}

/// For each entry of `entries` (newest first), whether the drafts it wrote can be put back: each is still what
/// the entry left, or what the newer entries leave once they are taken back first.
fn can_undo(conn: &Connection, entries: &[Entry]) -> Result<Vec<bool>, String> {
    // What each draft will be once the entries seen so far are taken back; `None` when that cannot be known.
    let mut then: HashMap<&str, Option<String>> = HashMap::new();
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        let mut ok = true;
        for s in &e.states {
            let now = match then.get(s.target.as_str()) {
                Some(p) => p.clone(),
                None => Some(print_now(conn, &s.target)?),
            };
            ok &= now.as_deref() == Some(s.after.as_str());
            // Bytes the draft it would put back names, gone: nothing to put back.
            ok &= s.deleting || !s.draft.as_deref().is_some_and(|d| Target::parse(&s.target).is_ok_and(|t| gone(conn, &t, d).is_some()));
        }
        for s in &e.states {
            then.insert(&s.target, ok.then(|| print(s.draft.as_deref(), s.deleting)));
        }
        out.push(ok);
    }
    Ok(out)
}

/// Brings the entries up to date with the drafts, and says how many stand. An entry about objects that no longer
/// wait to be published is marked `published` when they went live since it was written, else forgotten (they were
/// dropped). A taken-back entry is forgotten once it cannot be done again.
pub fn count(conn: &Connection) -> Result<usize, String> {
    let mut waiting: HashMap<String, bool> = HashMap::new();
    let mut left = 0;
    let mut undone: Vec<Entry> = vec![];
    for mut e in every(conn)? {
        if e.published() {
            continue;
        }
        if e.undone() {
            undone.push(e);
            continue;
        }
        let mut any = false;
        for t in &e.about {
            any |= match waiting.get(t) {
                Some(w) => *w,
                None => {
                    let w = Target::parse(t).and_then(|t| changes::draft_state(conn, &t)).is_ok_and(|(d, del)| d.is_some() || del);
                    waiting.insert(t.clone(), w);
                    w
                }
            };
        }
        if any {
            left += 1;
        } else if went_live(conn, &e)? {
            e.mark(PUBLISHED, Some(json!(true)));
            store(conn, &e)?;
        } else {
            remove(conn, e.id)?;
        }
    }
    // Taken back one after another, they are done again the other way round: one is kept while the drafts are what it
    // found, or what doing again those taken back after it makes them. Any other cannot be done again.
    let groups: std::collections::BTreeSet<i64> = undone.iter().filter_map(|e| e.what[UNDONE].as_i64()).collect();
    let mut waiting: Vec<(Vec<&Entry>, Vec<Redo>)> = groups
        .into_iter()
        .map(|g| {
            let mut members: Vec<&Entry> = undone.iter().filter(|e| e.what[UNDONE].as_i64() == Some(g)).collect();
            members.reverse();
            let states = redo_states(&members);
            (members, states)
        })
        .collect();
    let mut then: HashMap<String, String> = HashMap::new();
    loop {
        let mut found_one = false;
        let mut i = 0;
        while i < waiting.len() {
            let mut fits = true;
            for (target, found, _, _) in &waiting[i].1 {
                let now = match then.get(target) {
                    Some(p) => p.clone(),
                    None => print_now(conn, target)?,
                };
                fits &= now == *found;
            }
            if fits {
                for (target, _, draft, deleting) in &waiting[i].1 {
                    then.insert(target.clone(), print(draft.as_deref(), *deleting));
                }
                waiting.swap_remove(i);
                found_one = true;
            } else {
                i += 1;
            }
        }
        if !found_one {
            break;
        }
    }
    for (members, _) in waiting {
        for e in members {
            remove(conn, e.id)?;
        }
    }
    Ok(left)
}

/// Whether one of the objects of an entry went live after the entry was written.
fn went_live(conn: &Connection, e: &Entry) -> Result<bool, String> {
    let sql = "SELECT EXISTS(SELECT 1 FROM versions v JOIN releases r ON r.id = v.release_id WHERE v.target = ?1 AND r.created_at >= ?2)";
    for t in &e.about {
        if conn.query_row(sql, params![t, e.at], |r| r.get::<_, bool>(0)).map_err(db)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A draft as entries taken back together found it and as they left it: (target, print found, draft left, deleting).
type Redo = (String, String, Option<String>, bool);

/// For entries taken back together (oldest first), each draft as the oldest of them found it (what the undo put
/// back) and as the newest of them left it (what doing them again puts there).
fn redo_states(members: &[&Entry]) -> Vec<Redo> {
    let mut out: Vec<Redo> = vec![];
    for e in members {
        for s in &e.states {
            let (draft, deleting) = s.left.clone().unwrap_or((None, false));
            match out.iter_mut().find(|o| o.0 == s.target) {
                Some(o) => (o.2, o.3) = (draft, deleting),
                None => out.push((s.target.clone(), print(s.draft.as_deref(), s.deleting), draft, deleting)),
            }
        }
    }
    out
}

/// The entries taken back together with entry `id`, oldest first.
fn group(conn: &Connection, id: i64) -> Result<Vec<Entry>, String> {
    let e = get(conn, id)?.ok_or(GONE)?;
    let g = e.what[UNDONE].as_i64().ok_or("这处改动没有撤销，不用重做。")?;
    let mut members: Vec<Entry> = every(conn)?.into_iter().filter(|e| e.what[UNDONE].as_i64() == Some(g)).collect();
    members.reverse();
    Ok(members)
}

pub const GONE: &str = "这处改动已经不在记录里了：可能已经撤销或发布。";

/// One entry as the admin lists it.
pub struct Shown {
    pub entry: Entry,
    /// Whether it can be taken back.
    pub undo: bool,
    /// How many later entries go with it when it is taken back.
    pub along: usize,
}

/// The entries the admin shows, newest first.
pub fn list(conn: &Connection) -> Result<Vec<Shown>, String> {
    count(conn)?;
    let entries = all(conn)?;
    let flags = can_undo(conn, &entries)?;
    let along: Vec<usize> = (0..entries.len()).map(|at| going(&entries, at).len() - 1).collect();
    Ok(entries.into_iter().zip(flags).zip(along).map(|((entry, undo), along)| Shown { entry, undo, along }).collect())
}

/// The entries (positions in `entries`, newest first) that go when the one at `at` is taken back: itself, and the
/// later ones on the same drafts, each bringing its own drafts.
fn going(entries: &[Entry], at: usize) -> Vec<usize> {
    let mut going = vec![at];
    let mut drafts: Vec<&str> = entries[at].states.iter().map(|s| s.target.as_str()).collect();
    for i in (0..at).rev() {
        if entries[i].states.iter().any(|s| drafts.contains(&s.target.as_str())) {
            going.push(i);
            drafts.extend(entries[i].states.iter().map(|s| s.target.as_str()));
        }
    }
    going
}

/// What taking entry `id` back involves: the entries that go, oldest first, and for each draft the state to put
/// back.
fn plan(conn: &Connection, id: i64) -> Result<(Vec<Entry>, Vec<State>), String> {
    let entries = all(conn)?;
    let flags = can_undo(conn, &entries)?;
    let at = entries.iter().position(|e| e.id == id).ok_or(GONE)?;
    // Oldest first: the positions go from `at` towards the newest.
    let going = going(&entries, at);
    // Each draft goes back to what the oldest entry involved found.
    let mut back: Vec<State> = vec![];
    for i in &going {
        for s in &entries[*i].states {
            if !back.iter().any(|b| b.target == s.target) {
                back.push(s.clone());
            }
        }
    }
    if let Some(path) = back.iter().filter(|s| !s.deleting).find_map(|s| gone(conn, &Target::parse(&s.target).ok()?, s.draft.as_deref()?)) {
        return Err(gone_said(&path));
    }
    if going.iter().any(|i| !flags[*i]) {
        return Err("这处改动之后，同一个文件又被别的方式改过（比如对话），不能单独撤销了：可以在「发布」里放弃这个文件的草稿，或者在对话里说要改回什么。".into());
    }
    Ok((going.into_iter().map(|i| entries[i].clone()).collect(), back))
}

/// The entries that go with entry `id` when it is taken back (`redo`: done again), itself among them, oldest first.
/// What they are about is what that rewrites; how many there are besides it is what to ask about first.
pub fn involved(conn: &Connection, id: i64, redo: bool) -> Result<Vec<Entry>, String> {
    let e = get(conn, id)?.ok_or(GONE)?;
    match (redo, e.states.is_empty()) {
        (true, _) => group(conn, id),
        // An entry that keeps no drafts is taken back by its writer, alone.
        (false, true) => Ok(vec![e]),
        (false, false) => Ok(plan(conn, id)?.0),
    }
}

/// The file whose draft `doc` names bytes that are not there whole (`changes::bytes_gone`): putting it back would
/// name nothing.
fn gone(conn: &Connection, target: &Target, doc: &str) -> Option<String> {
    match target {
        Target::File(path) if changes::bytes_gone(conn, path, doc) => Some(path.clone()),
        _ => None,
    }
}

fn gone_said(path: &str) -> String {
    format!("“{path}”这一版的内容已经不在了（{}），撤销不了：重新上传这个文件。", crate::site::FILES_DIR)
}

/// Puts one draft as it was.
fn put(tx: &Connection, actor: &Actor, target: &str, draft: Option<&str>, deleting: bool, note: &str) -> Result<(), String> {
    let target = Target::parse(target)?;
    match (draft, deleting) {
        (_, true) => changes::mark_deleted_in(tx, actor, &target, note),
        (Some(doc), false) => {
            if let Some(path) = gone(tx, &target, doc) {
                return Err(gone_said(&path));
            }
            let doc = serde_json::from_str(doc).map_err(|e| format!("这处改动存下的旧内容已损坏，没有撤销：{e}"))?;
            changes::save_draft(tx, actor, &target, &doc, note)
        }
        // A new record taken back keeps its row: done again, its draft goes back into it.
        (None, false) if matches!(target, Target::Record(_)) => changes::set_aside(tx, &target),
        (None, false) => changes::discard_in(tx, &target),
    }
}

/// Takes entry `id` back: the drafts it wrote, and those of the later entries on the same drafts, are what they
/// were before it. Each entry that went is kept, marked as taken back with `id`, its drafts keeping what it had
/// left there (what the next entry on the same draft found, or the draft as it is now). Returns the entries that
/// went, the newest first.
pub fn undo(conn: &Connection, actor: &Actor, id: i64, note: &str) -> Result<Vec<Entry>, String> {
    let (mut going, back) = plan(conn, id)?;
    let mut then: HashMap<String, (Option<String>, bool)> = HashMap::new();
    for s in &back {
        then.insert(s.target.clone(), changes::draft_state(conn, &Target::parse(&s.target)?)?);
    }
    for e in going.iter_mut().rev() {
        for s in &mut e.states {
            s.left = then.insert(s.target.clone(), (s.draft.clone(), s.deleting));
        }
        e.mark(UNDONE, Some(json!(id)));
    }
    let tx = conn.unchecked_transaction().map_err(db)?;
    for s in &back {
        put(&tx, actor, &s.target, s.draft.as_deref(), s.deleting, note)?;
    }
    for e in &going {
        store(&tx, e)?;
    }
    tx.commit().map_err(db)?;
    going.reverse();
    Ok(going)
}

/// Does entry `id` again, with the entries taken back together with it: each draft is what the newest of them had
/// left. Only while the drafts are still what the undo left. Returns the entries done again, oldest first.
pub fn redo(conn: &Connection, actor: &Actor, id: i64, note: &str) -> Result<Vec<Entry>, String> {
    let mut members = group(conn, id)?;
    let states = redo_states(&members.iter().collect::<Vec<_>>());
    for (target, found, _, _) in &states {
        if print_now(conn, target)? != *found {
            return Err("撤销以后，这里又被改过了，不能重做了：可以在对话里说要改成什么。".into());
        }
    }
    let tx = conn.unchecked_transaction().map_err(db)?;
    for (target, _, draft, deleting) in &states {
        put(&tx, actor, target, draft.as_deref(), *deleting, note)?;
    }
    for e in &mut members {
        e.mark(UNDONE, None);
        for s in &mut e.states {
            s.left = None;
        }
        store(&tx, e)?;
    }
    tx.commit().map_err(db)?;
    Ok(members)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn setup() -> (Connection, Actor) {
        let conn = crate::store::setup(Connection::open_in_memory().unwrap()).unwrap();
        (conn, Actor { name: "a@b.c".into(), scopes: crate::auth::role_scopes("builder"), admin: true, ends: None })
    }

    fn write(conn: &Connection, actor: &Actor, path: &str, content: &str, what: &str) -> Option<i64> {
        let target = Target::File(path.into());
        let b = before(conn, std::slice::from_ref(&target)).unwrap();
        changes::stage_file(conn, actor, path, content, "by hand").unwrap();
        record(conn, actor, b, &json!({ "kind": what })).unwrap()
    }

    fn draft(conn: &Connection, path: &str) -> Option<String> {
        changes::draft_state(conn, &Target::File(path.into())).unwrap().0.map(|j| serde_json::from_str::<String>(&j).unwrap())
    }

    #[test]
    fn an_entry_is_taken_back_with_the_later_ones_on_the_same_draft() {
        let (conn, actor) = setup();
        let first = write(&conn, &actor, "a.html", "<p>one</p>", "text").unwrap();
        write(&conn, &actor, "b.html", "<p>other</p>", "text").unwrap();
        write(&conn, &actor, "a.html", "<p>two</p>", "text").unwrap();
        assert_eq!(write(&conn, &actor, "a.html", "<p>two</p>", "text"), None, "nothing changed, nothing recorded");
        let shown = list(&conn).unwrap();
        assert_eq!(shown.len(), 3);
        assert!(shown.iter().all(|s| s.undo));
        assert_eq!(shown.iter().map(|s| s.along).collect::<Vec<_>>(), [0, 0, 1], "newest first: the first entry takes the third with it");

        let gone = undo(&conn, &actor, first, "undo").unwrap();
        assert_eq!(gone.len(), 2, "the later edit of a.html goes with it");
        assert_eq!(draft(&conn, "a.html"), None, "a.html never existed before the first entry");
        assert_eq!(draft(&conn, "b.html").as_deref(), Some("<p>other</p>"));
        assert_eq!(list(&conn).unwrap().len(), 1);
    }

    #[test]
    fn a_draft_rewritten_by_something_else_can_be_read_but_not_taken_back() {
        let (conn, actor) = setup();
        let id = write(&conn, &actor, "a.html", "<p>mine</p>", "text").unwrap();
        // Something that keeps no entry (the assistant) writes the same file.
        changes::stage_file(&conn, &actor, "a.html", "<p>the assistant's</p>", "chat").unwrap();
        let shown = list(&conn).unwrap();
        assert_eq!(shown.len(), 1);
        assert!(!shown[0].undo);
        assert!(undo(&conn, &actor, id, "undo").is_err());
        assert_eq!(draft(&conn, "a.html").as_deref(), Some("<p>the assistant's</p>"));
    }

    #[test]
    fn entries_about_drafts_that_no_longer_wait_are_forgotten() {
        let (conn, actor) = setup();
        let live = write(&conn, &actor, "a.html", "<p>one</p>", "text").unwrap();
        let dropped = write(&conn, &actor, "b.html", "<p>two</p>", "text").unwrap();
        changes::discard(&conn, &Target::File("b.html".into())).unwrap();
        let ledger = crate::store::setup_ledger(Connection::open_in_memory().unwrap()).unwrap();
        changes::publish(&conn, &ledger, &actor, None, "go").unwrap();
        assert!(list(&conn).unwrap().is_empty());
        assert!(get(&conn, live).unwrap().unwrap().published(), "what went live is kept, to say so");
        assert!(get(&conn, dropped).unwrap().is_none(), "what was dropped is forgotten");
    }

    #[test]
    fn what_is_taken_back_together_is_done_again_together_while_nothing_else_wrote_there() {
        let (conn, actor) = setup();
        let first = write(&conn, &actor, "a.html", "<p>one</p>", "text").unwrap();
        let second = write(&conn, &actor, "a.html", "<p>two</p>", "text").unwrap();
        assert_eq!(involved(&conn, first, false).unwrap().len(), 2, "the later edit of a.html goes with it");
        undo(&conn, &actor, first, "undo").unwrap();
        assert_eq!(draft(&conn, "a.html"), None);
        assert!(get(&conn, second).unwrap().unwrap().undone());
        assert_eq!(count(&conn).unwrap(), 0, "taken back: kept, but nothing stands");

        let again = redo(&conn, &actor, second, "redo").unwrap();
        assert_eq!(again.len(), 2);
        assert_eq!(draft(&conn, "a.html").as_deref(), Some("<p>two</p>"), "the newest of them is what is left");
        assert!(list(&conn).unwrap().iter().all(|s| s.undo), "both stand, and can be taken back again");

        // The newest alone, then a.html is written by something else: it cannot be done again, and is forgotten.
        undo(&conn, &actor, second, "undo").unwrap();
        assert_eq!(draft(&conn, "a.html").as_deref(), Some("<p>one</p>"));
        changes::stage_file(&conn, &actor, "a.html", "<p>other</p>", "chat").unwrap();
        assert!(redo(&conn, &actor, second, "redo").is_err());
        count(&conn).unwrap();
        assert!(get(&conn, second).unwrap().is_none());
    }

    #[test]
    fn taken_back_one_by_one_they_are_done_again_one_by_one_the_other_way_round() {
        let (conn, actor) = setup();
        let ids: Vec<i64> = ["<p>one</p>", "<p>two</p>", "<p>three</p>"].iter().map(|c| write(&conn, &actor, "a.html", c, "text").unwrap()).collect();
        for id in ids.iter().rev() {
            undo(&conn, &actor, *id, "undo").unwrap();
            count(&conn).unwrap();
        }
        assert_eq!(draft(&conn, "a.html"), None);
        // Each waits to be done again while the ones taken back after it may be done first.
        for (i, id) in ids.iter().enumerate() {
            count(&conn).unwrap();
            redo(&conn, &actor, *id, "redo").unwrap();
            assert_eq!(draft(&conn, "a.html").as_deref(), Some(["<p>one</p>", "<p>two</p>", "<p>three</p>"][i]));
        }
        // Taken back again, then something else is written there: none of them can be done again.
        undo(&conn, &actor, ids[2], "undo").unwrap();
        undo(&conn, &actor, ids[1], "undo").unwrap();
        changes::stage_file(&conn, &actor, "a.html", "<p>other</p>", "chat").unwrap();
        count(&conn).unwrap();
        assert!(get(&conn, ids[1]).unwrap().is_none() && get(&conn, ids[2]).unwrap().is_none());
    }
}
