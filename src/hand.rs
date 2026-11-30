//! Hand edits: what a person changed on the drafts by hand, one entry per action, so the admin can show what
//! each change was and take it back.
//!
//! An entry says what was done (`what`, for people) and which objects it is about (`about`). When the action
//! rewrote whole drafts (a page's file), it also keeps what each of those drafts was before (`states`) and a
//! print of what it left behind. Taking an entry back puts those drafts back, which is only right while they
//! still are what the entry left: so the later entries on the same drafts are taken back with it, and an entry
//! whose draft was rewritten by something else (the assistant, a key) can only be read, not taken back.
//!
//! The module knows nothing about what the edits are. The canvas writes its entries and undoes its own style
//! edits; any other hand tool can do the same.

use crate::auth::Actor;
use crate::changes::{self, Target};
use crate::db::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
}

/// The drafts of some objects before an action, to hand to `record` after it.
pub struct Before(Vec<State>);

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: i64,
    pub at: String,
    pub actor: String,
    pub what: Value,
    pub about: Vec<String>,
    states: Vec<State>,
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
        .map(|t| changes::draft_state(conn, t).map(|(draft, deleting)| State { target: t.to_string(), draft, deleting, after: String::new() }))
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

/// Every entry, newest first.
fn all(conn: &Connection) -> Result<Vec<Entry>, String> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM hand_edits ORDER BY id DESC")).map_err(db)?;
    let rows = stmt.query_map([], read).map_err(db)?;
    rows.collect::<Result<_, _>>().map_err(db)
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
    .map_err(db)
}

/// Says anew what an entry was (a further step joined it).
pub fn rewrite(conn: &Connection, id: i64, what: &Value) -> Result<(), String> {
    conn.execute("UPDATE hand_edits SET what = ?1, at = datetime('now') WHERE id = ?2", params![what.to_string(), id]).map(drop).map_err(db)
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
        }
        for s in &e.states {
            then.insert(&s.target, ok.then(|| print(s.draft.as_deref(), s.deleting)));
        }
        out.push(ok);
    }
    Ok(out)
}

/// Forgets the entries about objects that no longer wait to be published (their changes went live, or were
/// dropped), and says how many entries are left to show.
pub fn count(conn: &Connection) -> Result<usize, String> {
    let rows: Vec<(i64, String)> = {
        let mut stmt = conn.prepare("SELECT id, about FROM hand_edits").map_err(db)?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(db)?;
        rows.collect::<Result<_, _>>().map_err(db)?
    };
    let mut waiting: HashMap<String, bool> = HashMap::new();
    let mut left = 0;
    for (id, about) in rows {
        let about: Vec<String> = serde_json::from_str(&about).unwrap_or_default();
        let mut any = false;
        for t in about {
            any |= match waiting.get(&t) {
                Some(w) => *w,
                None => {
                    let w = Target::parse(&t).and_then(|t| changes::draft_state(conn, &t)).is_ok_and(|(d, del)| d.is_some() || del);
                    waiting.insert(t, w);
                    w
                }
            };
        }
        if any {
            left += 1;
        } else {
            remove(conn, id)?;
        }
    }
    Ok(left)
}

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
    let at = entries.iter().position(|e| e.id == id).ok_or("这处改动已经不在记录里了：可能已经撤销或发布。")?;
    let mut going = going(&entries, at);
    if going.iter().any(|i| !flags[*i]) {
        return Err("这处改动之后，同一个文件又被别的方式改过（比如对话），不能单独撤销了：可以在「发布」里放弃这个文件的草稿，或者在对话里说要改回什么。".into());
    }
    // Each draft goes back to what the oldest entry involved found.
    let mut back: Vec<State> = vec![];
    for i in &going {
        for s in &entries[*i].states {
            if !back.iter().any(|b| b.target == s.target) {
                back.push(s.clone());
            }
        }
    }
    going.reverse();
    Ok((going.into_iter().map(|i| entries[i].clone()).collect(), back))
}

/// The objects whose drafts taking entry `id` back would rewrite.
pub fn touches(conn: &Connection, id: i64) -> Result<Vec<Target>, String> {
    plan(conn, id)?.1.iter().map(|s| Target::parse(&s.target)).collect()
}

/// Takes entry `id` back: the drafts it wrote, and those of the later entries on the same drafts, are what they
/// were before it. Returns the entries that went, the newest first.
pub fn undo(conn: &Connection, actor: &Actor, id: i64, note: &str) -> Result<Vec<Entry>, String> {
    let (mut going, back) = plan(conn, id)?;
    let tx = conn.unchecked_transaction().map_err(db)?;
    for s in &back {
        let target = Target::parse(&s.target)?;
        match (&s.draft, s.deleting) {
            (_, true) => changes::mark_deleted_in(&tx, actor, &target, note)?,
            (Some(doc), false) => {
                let doc = serde_json::from_str(doc).map_err(|e| format!("这处改动存下的旧内容已损坏，没有撤销：{e}"))?;
                changes::save_draft(&tx, actor, &target, &doc, note)?
            }
            (None, false) => changes::discard_in(&tx, &target)?,
        }
    }
    for e in &going {
        remove(&tx, e.id)?;
    }
    tx.commit().map_err(db)?;
    going.reverse();
    Ok(going)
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
        write(&conn, &actor, "a.html", "<p>one</p>", "text").unwrap();
        changes::publish(&conn, &actor, None, "go").unwrap();
        assert!(list(&conn).unwrap().is_empty());
    }
}
