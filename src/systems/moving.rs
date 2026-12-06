//! Moving an 端 into a system of its own (`move_end`): how an environment that holds two things in one system (the
//! company site: an official site and a staff app) is split in two. What goes with the 端: its site files, its
//! accounts (with their sessions, devices, files and chat-app connections, its assistant), the collections only
//! it uses with their records, history, search entries and the uploads they show, its timers and hand edits.
//! Its address stays the same: an 端's name is one across the environment.
//!
//! A system's own data (`app.db`, `appdata`) is the whole system's: its tables are not any one 端's, so it is never
//! split. When the system the 端 leaves has tables there, the move is refused, unless the 端 is that system's only
//! front end (another system than `site`, whose site at `/` is one too): then the system's back end goes whole with
//! it, `app.db` and the `_server/` files that make and answer it.
//!
//! The content a system keeps in that database (`owncoll::moved`) is not the system's own in this: the tables of
//! the collections that go with the 端 leave it and become tables of the other system's (`carry`), and those of the
//! collections that stay are not touched.

use super::{create_with, take_out, System, Writer, SITE};
use crate::db::{Connection, OptionalExtension, Value as Cell};
use crate::ends::{self, End};
use crate::reach;
use crate::App;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

fn db(e: crate::db::Error) -> String {
    format!("读写数据库失败：{e}")
}

/// Moves 端 `end` out of the system that has it into system `to`; `new_title` makes `to` first. A backup of both is
/// taken before anything changes; both databases change in one go or not at all.
pub fn move_end(app: &App, end: &str, to: &str, new_title: Option<&str>) -> Result<Value, String> {
    let (end, to) = (end.trim(), to.trim());
    if end.is_empty() {
        return Err("网站本身（名字空着的那个端）不能挪：它就是系统 site 在网址 / 上的样子。".into());
    }
    let from = app
        .systems()
        .into_iter()
        .find(|s| {
            let c = s.read();
            ends::load(&c, true).iter().chain(&ends::load(&c, false)).any(|e| e.name == end)
        })
        .ok_or_else(|| format!("没有叫“{end}”的端。"))?;
    if from.name == to {
        return Err(format!("端“{end}”已经在系统“{to}”里了。"));
    }
    let made = match new_title {
        Some(title) => {
            if app.system(to).is_some() {
                return Err(format!("已经有叫“{to}”的系统了：挪进它就不要写 new_title。"));
            }
            create_with(app, to, title, super::People::PerEnd)?;
            true
        }
        None => false,
    };
    let Some(target) = app.system(to) else {
        return Err(format!("没有叫“{to}”的系统：要挪进一个新系统，new_title 写它的标题；list_systems 列出现有的系统。"));
    };
    let moved = carry_over(app, &from, &target, end, !made);
    if moved.is_err() && made {
        let _ = take_out(app, to, target);
        return moved;
    }
    // A system made for it holds this 端 alone: its people are the system's one list, as in any system made new.
    let mut moved = moved?;
    if made {
        let shared = crate::ends::share_people(&target.conn(), end)?;
        // What is kept of its 端 is read again.
        target.cache.wrote();
        target.cache.clear();
        target.fns.clear();
        crate::site::forget_checks(&target.conn());
        moved["people"] = json!(if shared { "system" } else { "end" });
    }
    Ok(moved)
}

fn carry_over(app: &App, from: &System, target: &System, end: &str, back_up_target: bool) -> Result<Value, String> {
    // Refused on what is there now, before a backup is taken for nothing.
    let early = plan(from, target, &from.read(), &target.read(), end)?;
    let backed_up = |s: &System| crate::backup::save_system(app, s).map_err(|e| format!("没有挪：挪之前要先备份系统“{}”，这份备份没有写成（{e}）。两个系统都和之前一样。", s.name));
    let mut backups = vec![backed_up(from)?];
    if back_up_target {
        backups.push(backed_up(target)?);
    }
    // The bytes its files are stored by go into the target before either writer is taken: linking or copying and
    // flushing them holds no write of either system. What is named after this goes under the writers (`copy_uploads`).
    let early = blobs_of(&from.read(), &early)?;
    put_blobs(from, target, &early).map_err(|e| format!("没有挪：{e}。两个系统都和之前一样。"))?;
    // Both writers, always in the order everything takes them (`App::systems`: `site` first, then by name): two
    // moves the other way round, or a move and a whole restore, never wait for each other.
    let order = |s: &crate::System| (s.name != crate::systems::SITE, s.name.clone());
    let (s, t): (Writer<'_>, Writer<'_>) = if order(from) < order(target) {
        let s = from.conn();
        (s, target.conn())
    } else {
        let t = target.conn();
        (from.conn(), t)
    };
    // What a system's own database and its data.db have not taken from each other yet goes first, committed as every
    // write is (`owncoll::moved::catch_up_on`): the move's own transaction there then holds the move alone.
    for (sys, conn) in [(from, &*s), (target, &*t)] {
        crate::owncoll::moved::catch_up_on(conn).map_err(|e| format!("没有挪：系统“{}”自己数据库里的改动要先抄过来，没有抄成（{e}）。两个系统都和之前一样。", sys.name))?;
    }
    let plan = plan(from, target, &s, &t, end)?;
    // The own data goes as a file, closed on both sides (after the writers, as everywhere), before the rows: back
    // where it was if they do not go.
    let (own, theirs) = (crate::appdata::path(&from.home, &from.name), crate::appdata::path(&target.home, &target.name));
    let closed = match plan.app {
        true => Some((from.close_app()?, target.close_app()?)),
        false => None,
    };
    if closed.is_some() {
        crate::appdata::relocate(&own, &theirs).map_err(|e| format!("没有挪：{e}。两个系统都和之前一样。"))?;
    }
    let copied = copy_uploads(from, target, &s, &plan, &early);
    // A move that changes a system's own database commits there too: marked first, in the ledger (after the
    // systems' writers, as everywhere), so that a stop between its commits is put right (`settle_moves`).
    let marked = plan.own() && copied.is_ok();
    // Whether a commit was made: refused before, nothing is left to put right.
    let begun = std::cell::Cell::new(false);
    let done = copied.as_ref().map_err(String::clone).and_then(|_| if marked { mark(app, &plan, from, target) } else { Ok(()) }).and_then(|()| carry(&s, &t, from, target, &plan, &begun));
    let Ok(counts) = done else {
        for f in copied.iter().flatten() {
            let _ = std::fs::remove_file(f);
        }
        if closed.is_some() {
            if let Err(e) = crate::appdata::relocate(&theirs, &own) {
                eprintln!("系统“{}”自己的数据没能挪回去，在 {}：{e}", from.name, theirs.display());
            }
        }
        drop(closed);
        drop((s, t));
        match (marked, begun.get()) {
            (true, true) => settle_one(app, &plan.end),
            (true, false) => unmark(app, &plan.end),
            _ => {}
        }
        return Err(format!("没有挪：{}。两个系统都和之前一样。", done.err().unwrap_or_default()));
    };
    if marked && !counts.left {
        unmark(app, &plan.end);
    }
    let copied = copied.unwrap_or_default();
    drop(closed);
    drop((s, t));
    if counts.left {
        settle_one(app, &plan.end);
    }
    // A member's file is the member's: it went with them. (An upload of the back office may be shown elsewhere
    // too, and stays where it was as well.)
    // ponytail: the back office's uploads the moved records show are copied, not moved; sweep the old system's
    // uploads no record or page names any more if the space matters.
    for name in &plan.member_files {
        let _ = std::fs::remove_file(from.uploads().join(crate::media::MEMBER_DIR).join(name));
    }
    from.cache.clear();
    target.cache.clear();
    from.fns.clear();
    target.fns.clear();
    crate::site::forget_checks(&from.conn());
    crate::site::forget_checks(&target.conn());
    Ok(json!({
        "end": end, "from": from.name, "to": target.name, "files": plan.files, "collections": plan.collections,
        "records": counts.records, "members": counts.members, "uploads": copied.len(), "owners_cleared": counts.owners_cleared, "app_data": plan.app,
        "backups": backups.iter().filter_map(|p| p.file_name()).map(|f| f.to_string_lossy().into_owned()).collect::<Vec<_>>(),
    }))
}

/// What a move takes, or why it cannot be made.
struct Plan {
    end: String,
    /// The `LIKE` patterns of the paths that go: its folder's, and `_server/`'s with the own data.
    folders: Vec<String>,
    /// The system's own data (`app.db`) and back end go with it.
    app: bool,
    files: usize,
    collections: Vec<String>,
    views: Vec<String>,
    /// Members' files (names) of its accounts.
    member_files: Vec<String>,
    /// Whether each system keeps its content in its own database (`owncoll::moved`): the one it leaves, the one it
    /// goes to.
    s_moved: bool,
    t_moved: bool,
}

impl Plan {
    /// Whether the move changes a system's own database: collections go, from or into one that keeps them there.
    fn own(&self) -> bool {
        !self.collections.is_empty() && (self.s_moved || self.t_moved)
    }
}

fn plan(from: &System, target: &System, s: &Connection, t: &Connection, end: &str) -> Result<Plan, String> {
    // A system with one list of people for all its 端 (`systems::People::Shared`) cannot give one 端 away without
    // splitting that list: refused, in words. (Such a system is a separate system already.)
    if ends::shared_people(s) {
        return Err(format!("系统“{}”里所有的端共用一份人员名单：挪走一个端会把名单拆开，没有挪。这个系统本来就是单独的；要另起一套，新建一个系统，在那里建端。", from.name));
    }
    let entries: Vec<End> = ends::load(s, true).into_iter().chain(ends::load(s, false)).collect();
    // Its accounts go with it, so they must be its own, and nobody else's.
    if let Some(e) = entries.iter().find(|e| e.name == end && e.accounts.is_some()) {
        let whose = match e.accounts.as_deref() {
            Some("") => "网站本身".to_string(),
            other => format!("端“{}”", other.unwrap_or_default()),
        };
        return Err(format!("端“{end}”用的是{whose}的账号：挪走它，那些人就进不来了。先让它用自己的账号（set_end 的 accounts 写 {end}），再挪。"));
    }
    if let Some(other) = entries.iter().find(|e| e.accounts.as_deref() == Some(end)) {
        return Err(format!("端“{}”用的是“{end}”的账号：挪走“{end}”，那边的人就进不来了。先让“{}”改用自己的账号，再挪。", other.name, other.name));
    }
    if ends::load(t, true).iter().chain(&ends::load(t, false)).any(|e| e.name == end) {
        return Err(format!("要去的系统里已经有叫“{end}”的端了。"));
    }
    // The own data is the whole system's: it goes whole with the system's only front end, or the move is refused.
    // Content kept there (`owncoll::moved`) is not the system's own: its collections go where they go.
    let (s_moved, t_moved) = (crate::owncoll::moved::is_moved(s)?, crate::owncoll::moved::is_moved(t)?);
    let app = crate::appdata::has_own_tables(&from.home, &from.name, s_moved)?;
    if app {
        let only = from.name != SITE && entries.iter().all(|e| e.name == end);
        if !only {
            return Err(format!("系统“{}”有自己的数据（app.db 里的表），那是整个系统的，拆不开：只有系统里唯一的端才能挪走，并且带着它和后端（_server/）一起走。", from.name));
        }
        if t_moved {
            return Err(format!("要去的系统“{}”的内容在它自己的数据库（app.db）里，系统“{}”的后端要带着它自己的 app.db 整个过去，两份合不到一起：挪进一个新系统（new_title 写它的标题）。", target.name, from.name));
        }
        if crate::appdata::has_tables(&target.home, &target.name)? {
            return Err(format!("要去的系统“{}”也有自己的数据（app.db 里的表），两份合不到一起：挪进一个新系统（new_title 写它的标题）。", target.name));
        }
        if s_moved {
            return Err(format!("系统“{}”的内容在它自己的数据库里，端“{end}”是它唯一的端，后端（app.db 和 _server/）要整个跟着走：这样挪还没有做。", from.name));
        }
    }
    let mut folders = vec![format!("{}/%", end.replace('_', "\\_"))];
    if app {
        folders.push(format!("{}/%", crate::appdata::SERVER.replace('_', "\\_")));
    }
    let count = |c: &Connection, sql: &str, args: Vec<Cell>| c.query_row(sql, args, |r| r.get::<_, i64>(0)).map_err(db);
    let mut args = vec![];
    let files = count(s, &format!("SELECT count(*) FROM site_files WHERE {}", in_folders(&folders, &mut args)), args)?;
    for (folder, name) in folders.iter().zip([end, crate::appdata::SERVER]) {
        if count(t, "SELECT count(*) FROM site_files WHERE path LIKE ?1 ESCAPE '\\'", vec![Cell::Text(folder.clone())])? > 0 {
            return Err(format!("要去的系统里已经有 {name}/ 下面的文件了，没有动它们：先删掉那些文件再挪。"));
        }
    }

    // The collections its files use. One also used by another 端 (or the site) would be split: refused, with who.
    let all = reach::surfaces(s);
    let mut texts: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (path, text) in reach::site_texts(s) {
        let surface = reach::surface_of(&all, &path);
        texts.entry(surface.to_string()).or_default().push((reach::inside(surface, &path).to_string(), text));
    }
    let names: Vec<String> = column(s, "SELECT name FROM collections WHERE deleted = 0 OR draft IS NOT NULL ORDER BY name", vec![])?;
    let mut collections = vec![];
    let mut shared = vec![];
    for name in names {
        let users: Vec<&String> = texts.iter().filter(|(_, t)| reach::site_uses(t, &name)).map(|(s, _)| s).collect();
        if !users.iter().any(|u| *u == end) {
            continue;
        }
        let others: Vec<String> = users.iter().filter(|u| **u != end).map(|u| if u.is_empty() { "网站本身".to_string() } else { format!("端 {u}") }).collect();
        if others.is_empty() {
            collections.push(name);
        } else {
            shared.push(format!("{name}（还有 {} 在用）", others.join("、")));
        }
    }
    if !shared.is_empty() {
        return Err(format!("这些集合不只“{end}”在用，挪走会把数据拆开：{}。一个集合只能整个跟着一个端走：先让别处不再用它，或者不挪。", shared.join("；")));
    }
    // A relation that would point across the two systems once they are apart.
    let mut across = vec![];
    for (name, def) in defs(s)? {
        for f in def.fields.iter().filter(|f| f.kind == crate::schema::FieldType::Relation) {
            let target = f.target.clone().unwrap_or_default();
            if collections.contains(&name) != collections.contains(&target) {
                across.push(format!("{name}.{} → {target}", f.name));
            }
        }
    }
    if !across.is_empty() {
        across.sort();
        across.dedup();
        return Err(format!("这些关联字段连着跟“{end}”走的集合和留下的集合，分开以后就断了：{}。先去掉这些关联，或者不挪。", across.join("、")));
    }
    let views: Vec<String> = rows(s, "SELECT name, coalesce(draft, published) FROM views", vec![], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?
        .into_iter()
        .filter(|(_, def)| def.as_deref().and_then(|d| serde_json::from_str::<Value>(d).ok()).is_some_and(|d| d["collection"].as_str().is_some_and(|c| collections.iter().any(|n| n == c))))
        .map(|(n, _)| n)
        .collect();
    // Names and numbers stay as they are: what is there already under them refuses the move.
    let mut args = vec![];
    let there: Vec<String> = column(t, &format!("SELECT name FROM collections WHERE name IN ({})", within(&collections, &mut args)), args)?;
    let mut args = vec![];
    let views_there: Vec<String> = column(t, &format!("SELECT name FROM views WHERE name IN ({})", within(&views, &mut args)), args)?;
    if !there.is_empty() || !views_there.is_empty() {
        return Err(format!("要去的系统里已经有同名的集合或界面：{}。先改掉一边的名字再挪。", there.iter().chain(&views_there).cloned().collect::<Vec<_>>().join("、")));
    }
    let mut args = vec![];
    let records: Vec<i64> = column(s, &format!("SELECT id FROM records WHERE collection IN ({})", within(&collections, &mut args)), args)?;
    let members: Vec<i64> = column(s, "SELECT id FROM members WHERE surface = ?1", vec![Cell::Text(end.into())])?;
    for (table, ids) in [("records", &records), ("members", &members)] {
        for some in ids.chunks(500) {
            let marks = (1..=some.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
            let taken = count(t, &format!("SELECT count(*) FROM {table} WHERE id IN ({marks})"), some.iter().map(|i| Cell::Integer(*i)).collect())?;
            if taken > 0 {
                let what = if table == "records" { "记录" } else { "账号" };
                return Err(format!("要去的系统里已经有和要挪的{what}编号相同的{what}（编号跟着走，不会改）：挪进一个新系统（new_title 写它的标题），或者挪进还没有{what}的系统。"));
            }
        }
    }
    // Its timers, by name.
    let timers = |c: &Connection| crate::timers::load(c, true).into_iter().chain(crate::timers::load(c, false)).map(|t| (t.name, t.path)).collect::<Vec<_>>();
    let mine: BTreeSet<String> = timers(s).into_iter().filter(|(_, p)| goes(end, app, p)).map(|(n, _)| n).collect();
    if let Some((n, _)) = timers(t).into_iter().find(|(n, _)| mine.contains(n)) {
        return Err(format!("要去的系统里已经有叫“{n}”的定时任务了：先改掉一边的名字再挪。"));
    }
    let member_files = column(s, "SELECT name FROM member_files WHERE member_id IN (SELECT id FROM members WHERE surface = ?1)", vec![Cell::Text(end.into())])?;
    Ok(Plan { end: end.to_string(), folders, app, files: files as usize, collections, views, member_files, s_moved, t_moved })
}

/// Whether a function's address goes with 端 `end`: in its folder, or in `_server/` when the back end goes too.
fn goes(end: &str, app: bool, path: &str) -> bool {
    in_folder(end, path) || (app && in_folder(crate::appdata::SERVER, path))
}

/// `path` in one of `folders` (`LIKE` patterns), numbered on from the `args` there are.
fn in_folders(folders: &[String], args: &mut Vec<Cell>) -> String {
    let each: Vec<String> = folders
        .iter()
        .map(|f| {
            args.push(Cell::Text(f.clone()));
            format!("path LIKE ?{} ESCAPE '\\'", args.len())
        })
        .collect();
    format!("({})", each.join(" OR "))
}

/// Whether a function's address (`/shop/_fn/x`) is in 端 `end`'s folder.
fn in_folder(end: &str, path: &str) -> bool {
    path.trim_start_matches('/').strip_prefix(end).is_some_and(|rest| rest.starts_with('/'))
}

/// Every collection's definitions, drafted and live.
fn defs(conn: &Connection) -> Result<Vec<(String, crate::schema::CollectionDef)>, String> {
    let found: Vec<(String, Option<String>, Option<String>)> = rows(conn, "SELECT name, published, draft FROM collections", vec![], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(found.into_iter().flat_map(|(n, p, d)| [p, d].into_iter().flatten().filter_map(move |j| serde_json::from_str(&j).ok().map(|def| (n.clone(), def)))).collect())
}

/// What `f` makes of every row a query gives.
fn rows<T>(conn: &Connection, sql: &str, args: Vec<Cell>, f: impl FnMut(&crate::db::Row) -> crate::db::Result<T>) -> Result<Vec<T>, String> {
    conn.prepare(sql).and_then(|mut q| q.query_map(args, f)?.collect()).map_err(db)
}

/// The first column of every row a query gives.
fn column<T: crate::db::FromSql>(conn: &Connection, sql: &str, args: Vec<Cell>) -> Result<Vec<T>, String> {
    rows(conn, sql, args, |r| r.get(0))
}

/// `items` as the inside of `IN (…)`, numbered on from the `args` there are (and `NULL` for none: nothing is in it).
fn within(items: &[String], args: &mut Vec<Cell>) -> String {
    if items.is_empty() {
        return "NULL".into();
    }
    items
        .iter()
        .map(|i| {
            args.push(Cell::Text(i.clone()));
            format!("?{}", args.len())
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// How much went.
struct Counts {
    records: usize,
    members: usize,
    owners_cleared: usize,
    /// The source's own database did not commit after both data.db did: the 端 has moved, and its tables there are
    /// to be taken away (`settle_one`).
    left: bool,
}

/// The rows of a move, written into `t` and taken out of `s`, each in one transaction: `t` is committed first,
/// then `s`. Any failure before leaves both as they were.
///
/// Where a system keeps its content in its own database (`owncoll::moved`), that database is held for writing too
/// (caught up before, `carry_over`): the collections that go become tables of the target's (`own::take_in`) and
/// leave the source's (`own::let_go`). Four commits then: the target's own database, its data.db, the source's
/// data.db, the source's own database. A stop between the first two leaves tables in the target's database whose
/// collections its data.db does not have, and one between the last two tables in the source's that its data.db no
/// longer has: never a collection without its table. The next start takes those tables away (`settle_moves`); the
/// last commit failing does not undo the move, and they are taken away at once.
// ponytail: `s` failing to commit after `t` did (a full disk at that instant) leaves the 端 in both; the backups
// taken first hold both as they were, and the next start says so (`settle_one`).
fn carry(s: &Connection, t: &Connection, from: &System, target: &System, plan: &Plan, begun: &std::cell::Cell<bool>) -> Result<Counts, String> {
    use crate::owncoll::moved::ends as own;
    let (old, new) = (from.upload_url(), target.upload_url());
    let ts = t.unchecked_transaction().map_err(db)?;
    let ss = s.unchecked_transaction().map_err(db)?;
    // Asked again with both write locks held: the command moves content holding data.db's from its first read to
    // the end (`owncoll::moved::fill`), so it cannot have moved either since this.
    if (crate::owncoll::moved::is_moved(&ss)?, crate::owncoll::moved::is_moved(&ts)?) != (plan.s_moved, plan.t_moved) {
        return Err("一个系统的内容刚刚搬进或者搬出了它自己的数据库，再挪一次".into());
    }
    // The systems' own databases, in the order the writers are taken (`carry_over`).
    let first = |sys: &System| (sys.name != SITE, sys.name.clone());
    let opened = |data: &Connection, moved: bool| if moved && plan.own() { own::opened(data) } else { Ok(None) };
    let (mut s_app, mut t_app) = match first(from) < first(target) {
        true => {
            let s_app = opened(&ss, plan.s_moved)?;
            (s_app, opened(&ts, plan.t_moved)?)
        }
        false => {
            let t_app = opened(&ts, plan.t_moved)?;
            (opened(&ss, plan.s_moved)?, t_app)
        }
    };
    let mut held = match s_app.as_mut() {
        Some(app) => own::going(&mut **app, &ss, &plan.collections)?,
        None => vec![],
    };
    if !held.is_empty() && t_app.is_none() {
        let some: Vec<String> = held.iter().take(3).map(|h| format!("集合 {} 的记录 {}：{}", h.tbl, h.id, h.why)).collect();
        return Err(format!(
            "系统“{}”自己的数据库里有 {} 条跟着走的记录没有放到网站上（{}）：要去的系统“{}”的内容在 harness 这里，那几行到那边没有地方放。先在那边改好或者删掉，再挪",
            from.name,
            held.len(),
            some.join("；"),
            target.name
        ));
    }
    let end = Cell::Text(plan.end.clone());
    // Each table and which of its rows go: (table, condition, its arguments, whether its `id` is kept).
    let mut args = vec![];
    let coll = within(&plan.collections, &mut args);
    let by_coll = (coll, args);
    let mut named: Vec<String> = plan.collections.iter().map(|c| format!("collection:{c}")).collect();
    named.extend(plan.views.iter().map(|v| format!("view:{v}")));
    let mut vargs = vec![];
    let in_files = in_folders(&plan.folders, &mut vargs);
    let vlist = within(&plan.collections, &mut vargs);
    let nlist = within(&named, &mut vargs);
    let versions = format!("target IN (SELECT 'record:' || id FROM records WHERE collection IN ({vlist})) OR target IN (SELECT 'file:' || path FROM site_files WHERE {in_files}) OR target IN ({nlist})");
    let mut fargs = vec![];
    let files = in_folders(&plan.folders, &mut fargs);
    let mut vw = vec![];
    let views = within(&plan.views, &mut vw);
    let mine = "SELECT id FROM members WHERE surface = ?1";
    let tables: Vec<(&str, String, Vec<Cell>, bool)> = vec![
        ("members", "surface = ?1".into(), vec![end.clone()], true),
        ("member_sessions", format!("member_id IN ({mine})"), vec![end.clone()], true),
        ("known_devices", "who IN (SELECT 'member:' || id FROM members WHERE surface = ?1)".into(), vec![end.clone()], false),
        ("member_files", format!("member_id IN ({mine})"), vec![end.clone()], true),
        ("member_connections", format!("member_id IN ({mine})"), vec![end.clone()], false),
        ("surface_assistants", "surface = ?1".into(), vec![end.clone()], true),
        ("assistant_notes", "surface = ?1".into(), vec![end.clone()], true),
        ("collections", format!("name IN ({})", by_coll.0), by_coll.1.clone(), true),
        ("views", format!("name IN ({views})"), vw, true),
        ("records", format!("collection IN ({})", by_coll.0), by_coll.1.clone(), true),
        ("file_uses", format!("record IN (SELECT id FROM records WHERE collection IN ({}))", by_coll.0), by_coll.1.clone(), true),
        ("url_history", format!("collection IN ({})", by_coll.0), by_coll.1.clone(), true),
        ("site_files", files, fargs, true),
    ];
    // Upload addresses are the system's own (`System::upload_url`): those in what moves are made the new one's.
    let rebased = |cols: &[String], row: &mut [Cell], which: &[&str]| {
        let binary = cols.iter().position(|c| c == "path").and_then(|i| match &row[i] {
            Cell::Text(p) => Some(crate::site::is_binary(p)),
            _ => None,
        });
        if binary == Some(true) {
            return;
        }
        for (i, c) in cols.iter().enumerate() {
            if let (true, Cell::Text(text)) = (which.contains(&c.as_str()), &row[i]) {
                row[i] = Cell::Text(rebase(text, &old, &new));
            }
        }
    };
    let mut counts = Counts { records: 0, members: 0, owners_cleared: 0, left: false };
    for (table, cond, args, keep_id) in &tables {
        let n = copy_rows(&ss, &ts, table, cond, args.clone(), *keep_id, &|cols, row| rebased(cols, row, &["published", "draft", "draft_base"]))?;
        match *table {
            "records" => counts.records = n,
            "members" => counts.members = n,
            _ => {}
        }
    }
    // The history: each release the moved versions were in is made again there, under a number of its own.
    let releases: Vec<i64> = column(&ss, &format!("SELECT DISTINCT release_id FROM versions WHERE {versions}"), vargs.clone())?;
    let mut renumbered: HashMap<i64, i64> = HashMap::new();
    for id in releases {
        let (actor, note, at): (String, String, String) = ss.query_row("SELECT actor, note, created_at FROM releases WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(db)?;
        let new_id: i64 = ts.query_row("INSERT INTO releases(actor, note, created_at) VALUES (?1, ?2, ?3) RETURNING id", crate::db::params![actor, note, at], |r| r.get(0)).map_err(db)?;
        renumbered.insert(id, new_id);
    }
    copy_rows(&ss, &ts, "versions", &versions, vargs.clone(), false, &|cols, row| {
        rebased(cols, row, &["doc", "prev"]);
        if let Some(i) = cols.iter().position(|c| c == "release_id") {
            if let Cell::Integer(id) = row[i] {
                row[i] = Cell::Integer(renumbered.get(&id).copied().unwrap_or(id));
            }
        }
    })?;
    // A record handed in by someone who is not one of the moved accounts is nobody's there: the same number may be
    // somebody else's in the system it goes to.
    let mut args = vec![end.clone()];
    let coll2 = within(&plan.collections, &mut args);
    for column in ["owner", "draft_owner"] {
        counts.owners_cleared += ts
            .execute(&format!("UPDATE records SET {column} = NULL WHERE collection IN ({coll2}) AND {column} IS NOT NULL AND {column} NOT IN ({mine})"), args.clone())
            .map_err(db)?;
    }
    for table in ["records", "members"] {
        let highest: Option<i64> = ts.query_row(&format!("SELECT max(id) FROM {table}"), [], |r| r.get(0)).map_err(db)?;
        if let Some(n) = ts.last_id(table).map_err(db)?.max(highest) {
            ts.set_last_id(table, n).map_err(db)?;
        }
    }
    // The drafted options: the 端 itself, its timers and its hand edits go; what makes its accounts and pages work
    // (member login, the scripts it may load) is brought where the other system has none of it.
    let end_name = plan.end.clone();
    move_option(&ss, &ts, ends::KEY, &|doc| part_list(doc, &|e| e["name"] == end_name.as_str()), put_list)?;
    move_option(&ss, &ts, crate::timers::KEY, &|doc| part_list(doc, &|t| t["path"].as_str().is_some_and(|p| goes(&end_name, plan.app, p))), put_list)?;
    let records: BTreeSet<i64> = column(&ts, &format!("SELECT id FROM records WHERE collection IN ({})", by_coll.0), by_coll.1.clone())?.into_iter().collect();
    let edited = |key: &str| {
        let path = key.rsplit_once('#').map_or(key, |(p, _)| p);
        crate::canvas::record_of(path).map_or_else(|| path.strip_prefix(end_name.as_str()).is_some_and(|r| r.starts_with('/')), |(id, _)| records.contains(&id))
    };
    move_option(&ss, &ts, crate::canvas::KEY, &|doc| part_els(doc, &edited), put_els)?;
    // What a wrap said of the 端's files goes with them: which it holds back from visitors, and that its pages are
    // sent as they came. Left behind, the other system would serve the one and draw the other as templates.
    move_option(&ss, &ts, crate::site::HELD_BACK, &|doc| part_list(doc, &|p| p.as_str().is_some_and(|p| goes(&end_name, plan.app, p))), put_list)?;
    // What the other system still says of an 端 of this name is of none it has, and goes first: left, templates
    // moved in would be sent there as they came.
    drop_keys(&ts, crate::site::AS_IS, &|k| k == end_name)?;
    move_option(&ss, &ts, crate::site::AS_IS, &|doc| part_keys(doc, &|k| k == end_name), put_keys)?;
    // And what keeps those files held back until an un-hold is published, with the un-holds. What the other system
    // still says of those paths names no file of its own (it has none there) and goes first: an un-hold of its own
    // could name the same number as a hold that comes in, and open it.
    for key in [crate::site::HOLDS, crate::site::UN_HELD] {
        drop_keys(&ts, key, &|p| goes(&end_name, plan.app, p))?;
        move_option(&ss, &ts, key, &|doc| part_keys(doc, &|p| goes(&end_name, plan.app, p)), put_keys)?;
    }
    for key in ["member_login", "import_map", "script_origins"] {
        let row: Option<(Option<String>, Option<String>)> = ss.query_row("SELECT published, draft FROM options WHERE key = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db)?;
        if let Some((p, d)) = row {
            ts.execute("INSERT INTO options(key, published, draft) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO NOTHING", crate::db::params![key, p, d]).map_err(db)?;
        }
    }
    crate::changes::sync_all_indexes(&ts)?;
    // Out of the old one, those pointing at others first.
    let mut gone = vec![("versions", versions.clone(), vargs)];
    gone.extend(tables.into_iter().rev().map(|(t, c, a, _)| (t, c, a)));
    for (table, cond, args) in gone {
        ss.execute(&format!("DELETE FROM {table} WHERE {cond}"), args).map_err(db)?;
    }
    if let Some(app) = t_app.as_mut() {
        // The rows held back come as the records do: at the new system's upload address, nobody's when their owner
        // is not one of the moved accounts.
        let movers: BTreeSet<i64> = column(&ts, mine, vec![end.clone()])?.into_iter().collect();
        for h in &mut held {
            for v in h.row.values_mut() {
                if let Value::String(text) = v {
                    *text = rebase(text, &old, &new);
                }
            }
            if h.row.get("_owner").and_then(Value::as_i64).is_some_and(|o| !movers.contains(&o)) {
                h.row.insert("_owner".into(), Value::Null);
            }
        }
        own::take_in(&mut **app, &ts, &plan.collections, &held)?;
    }
    if let Some(app) = s_app.as_mut() {
        own::let_go(&mut **app, &ss, &plan.collections)?;
    }
    let stop = |at: &str| {
        if cfg!(debug_assertions) && std::env::var("HC_TEST_OWNCOLL_CRASH").is_ok_and(|v| v == at) {
            std::process::abort();
        }
    };
    begun.set(true);
    if let Some(app) = t_app.as_mut() {
        app.commit().map_err(|e| e.said)?;
    }
    stop("end_target");
    ts.commit().map_err(db)?;
    ss.commit().map_err(db)?;
    stop("end_source");
    // Both data.db have committed: the 端 has moved, whatever happens here.
    if let Some(app) = s_app.as_mut() {
        // The test of that commit failing (a debug build): undone instead.
        let committed = match cfg!(debug_assertions) && std::env::var("HC_TEST_OWNCOLL_CRASH").is_ok_and(|v| v == "end_source_fails") {
            true => {
                app.rollback();
                Err(crate::owndb::Fail::run("测试里让它没有提交"))
            }
            false => app.commit(),
        };
        if let Err(e) = committed {
            eprintln!("{} 端“{}”已经挪进系统“{}”，系统“{}”自己数据库里它带走的集合的表没能拿掉（{}），马上再拿一次，不成就下次启动拿。", crate::appdata::utc_now(), plan.end, target.name, from.name, e.said);
            counts.left = true;
        }
    }
    Ok(counts)
}

/// The ledger's mark of a move that changes a system's own database (`Plan::own`), one an 端: what the next start
/// puts right should it stop between its commits (`settle_moves`).
fn mark_key(end: &str) -> String {
    format!("end_move:{end}")
}

fn mark(app: &App, plan: &Plan, from: &System, target: &System) -> Result<(), String> {
    let value = json!({ "from": from.name, "to": target.name, "collections": plan.collections }).to_string();
    app.ledger()
        .conn()
        .execute("INSERT INTO site_settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", crate::db::params![mark_key(&plan.end), value])
        .map(drop)
        .map_err(db)
}

fn unmark(app: &App, end: &str) {
    if let Err(e) = app.ledger().conn().execute("DELETE FROM site_settings WHERE key = ?1", [mark_key(end)]) {
        eprintln!("挪端“{end}”做完了，它在总账里的记号没能去掉（下次启动会再看一遍，什么都不会改）：{e}");
    }
}

/// At start, before any system catches up with its own database (`systems::starting`): each move that changed a
/// system's own database and stopped between its commits is put right on both sides, and its mark taken away.
pub(super) fn settle_moves(app: &App) {
    let marks: Vec<String> = column(&app.ledger().read(), "SELECT substr(key, 10) FROM site_settings WHERE key LIKE 'end\\_move:%' ESCAPE '\\'", vec![]).unwrap_or_default();
    for end in marks {
        settle_one(app, &end);
    }
}

/// The move of 端 `end` put right (`ends::settle`): tables in a system's own database whose collections its data.db
/// does not have taken away, in the system it went to (a stop before its data.db committed) and in the one it left
/// (a stop after). Said in the server's log; its mark taken away unless a side could not be looked at.
fn settle_one(app: &App, end: &str) {
    let value: Option<String> = app.ledger().read().query_row("SELECT value FROM site_settings WHERE key = ?1", [mark_key(end)], |r| r.get(0)).optional().unwrap_or_default();
    let Some(mark) = value.and_then(|v| serde_json::from_str::<Value>(&v).ok()) else { return };
    let names: Vec<String> = mark["collections"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(String::from)).collect();
    let mut done = true;
    let mut holding = vec![];
    for which in ["to", "from"] {
        let Some(sys) = app.system(mark[which].as_str().unwrap_or_default()) else { continue };
        match crate::owncoll::moved::ends::settle(&sys.conn(), &names) {
            Ok((gone, kept)) => {
                if !gone.is_empty() {
                    eprintln!("{} 挪端“{end}”停在了一半：系统“{}”自己数据库里的 {} 表已经拿掉，那边和它的数据又对上了。", crate::appdata::utc_now(), sys.name, gone.join("、"));
                }
                if !kept.is_empty() {
                    eprintln!("{} 挪端“{end}”停在了一半：系统“{}”这边已经没有 {} 这个集合，可它自己数据库里的那张表之后别的程序又写过，没有拿掉：留成了系统自己的一张表，harness 不再把它当内容。", crate::appdata::utc_now(), sys.name, kept.join("、"));
                }
            }
            Err(e) => {
                done = false;
                eprintln!("{} 挪端“{end}”停在了一半，系统“{}”这边没能理好：{e}", crate::appdata::utc_now(), sys.name);
            }
        }
        sys.cache.clear();
        let c = sys.read();
        if ends::load(&c, true).iter().chain(&ends::load(&c, false)).any(|e| e.name == end) {
            holding.push(sys.name.clone());
        }
    }
    if holding.len() > 1 {
        eprintln!("{} 挪端“{end}”停在了两个系统的提交之间：系统 {} 里都有它。用挪之前的备份把其中一个放回去。", crate::appdata::utc_now(), holding.join("、"));
    }
    if done {
        unmark(app, end);
    }
}

/// The rows of `table` in `from` that `cond` picks, written into `to` in the columns both have (without `id` but
/// for `keep_id`), each passed through `fix` first. Returns how many.
fn copy_rows(from: &Connection, to: &Connection, table: &str, cond: &str, args: Vec<Cell>, keep_id: bool, fix: &dyn Fn(&[String], &mut [Cell])) -> Result<usize, String> {
    let theirs = from.columns(table).map_err(db)?;
    let cols: Vec<String> = to.columns(table).map_err(db)?.into_iter().filter(|c| c != "rowid" && (keep_id || c != "id") && theirs.contains(c)).collect();
    let names = cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    let n = cols.len();
    // ponytail: an 端's rows of a table are read whole into memory; page them (as `convert::copy_table` does) if
    // one 端 ever holds more than memory comfortably takes.
    let rows: Vec<Vec<Cell>> = from
        .prepare(&format!("SELECT {names} FROM {table} WHERE {cond}"))
        .and_then(|mut q| q.query_map(args, |r| (0..n).map(|i| r.get_ref(i).cloned()).collect())?.collect())
        .map_err(|e| format!("读取 {table} 失败：{e}"))?;
    let marks = format!("({})", (1..=n).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", "));
    for mut row in rows.iter().cloned() {
        fix(&cols, &mut row);
        to.execute(&format!("INSERT INTO {table}({names}) VALUES {marks}"), row).map_err(|e| format!("写入 {table} 失败：{e}"))?;
    }
    Ok(rows.len())
}

/// `text` with system `old`'s upload addresses as system `new`'s. Site's `/uploads/` is not another's `/uploads/~x/`.
fn rebase(text: &str, old: &str, new: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(at) = rest.find(old) {
        let after = &rest[at + old.len()..];
        out.push_str(&rest[..at]);
        out.push_str(if old == "/uploads/" && after.starts_with('~') { old } else { new });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The bytes the site files that go are stored by, in any of their versions too: what names them (`blobs::namers`).
fn blobs_of(s: &Connection, plan: &Plan) -> Result<BTreeMap<crate::site::BlobHash, u64>, String> {
    let mut fargs = vec![];
    let moved: std::collections::HashSet<String> = rows(s, &format!("SELECT path FROM site_files WHERE {}", in_folders(&plan.folders, &mut fargs)), fargs, |r| r.get::<_, String>(0))?.into_iter().collect();
    Ok(crate::blobs::namers(s)?.into_iter().filter(|n| moved.contains(&n.path)).map(|n| (n.blob.blob, n.blob.size)).collect())
}

/// Puts `blobs` of system `from` into `target`, each a new name there (`blobs::adopt`). A move that then fails
/// leaves them to the target's sweep, which takes them a month on if no row names them: removed at once by name,
/// one a wrap in the target stored meanwhile would go from under the rows that name it.
///
/// Linked where the two folders are on one disk, copied where not: the bytes never change under their name. Put
/// as a new name even where the target has them already, so its sweep leaves them until its rows name them, and
/// flushed to the disk before they get their name and before those rows are written. Bytes that are not there
/// whole (missing, or not the length their row says) are not taken as theirs: the file is as broken there as it
/// was here.
fn put_blobs(from: &System, target: &System, blobs: &BTreeMap<crate::site::BlobHash, u64>) -> Result<(), String> {
    let mut adopted = vec![];
    for (hash, size) in blobs {
        if std::fs::metadata(crate::site::blob_path(&from.site_files(), hash)).map(|m| m.len()).ok() != Some(*size) {
            continue;
        }
        let there = crate::site::blob_path(&target.site_files(), hash);
        match std::fs::metadata(&there).map(|m| m.len()).ok() {
            // A whole copy there already stays: the one here is not hashed, and may be as long and not the same. It
            // is made new, as an adopted one is, so the target's sweep leaves it until the rows that name it are in.
            Some(n) if n == *size => {
                std::fs::File::options().append(true).open(&there).and_then(|f| f.set_modified(std::time::SystemTime::now())).map_err(|e| format!("站点文件的内容 {hash} 没能留下：{e}"))?;
                continue;
            }
            _ => {}
        }
        adopted.push(crate::blobs::adopt(&from.site_files(), &target.site_files(), hash).map_err(|e| format!("复制站点文件的内容 {hash} 失败：{e}"))?);
    }
    crate::blobs::place(&target.site_files(), adopted).map(drop)
}

/// The uploads the moved records and pages show and the moved accounts' own files, copied into the new system's
/// folder, and the bytes moved site files are stored by (`site-files`, `put_blobs`) that were not put in before.
/// Returns the uploads made (removed again if the move fails).
fn copy_uploads(from: &System, target: &System, s: &Connection, plan: &Plan, put: &BTreeMap<crate::site::BlobHash, u64>) -> Result<Vec<PathBuf>, String> {
    let mut args = vec![];
    let coll = within(&plan.collections, &mut args);
    let mut texts: Vec<Option<String>> = vec![];
    for (p, d) in rows(s, &format!("SELECT published, draft FROM records WHERE collection IN ({coll})"), args, |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)))? {
        texts.extend([p, d]);
    }
    let mut fargs = vec![];
    let files = rows(s, &format!("SELECT path, published, draft FROM site_files WHERE {}", in_folders(&plan.folders, &mut fargs)), fargs, |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))
    })?;
    // Named since they were put in before the writers (`carry_over`).
    let blobs: BTreeMap<crate::site::BlobHash, u64> = blobs_of(s, plan)?.into_iter().filter(|(h, size)| put.get(h) != Some(size)).collect();
    let mut vargs = vec![];
    let versions = rows(s, &format!("SELECT substr(target, 6), doc, prev FROM versions WHERE target IN (SELECT 'file:' || path FROM site_files WHERE {})", in_folders(&plan.folders, &mut vargs)), vargs, |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))
    })?;
    for (path, p, d) in files.iter().cloned().chain(versions) {
        if !crate::site::is_binary(&path) {
            texts.extend([p, d]);
        }
    }
    let old = from.upload_url();
    let mut names: BTreeSet<String> = BTreeSet::new();
    for text in texts.iter().flatten() {
        for (at, _) in text.match_indices(old.as_str()) {
            let rest = &text[at + old.len()..];
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '/')).unwrap_or(rest.len());
            let name = &rest[..end];
            if !name.starts_with('~') && !name.contains("..") && !name.is_empty() {
                names.insert(name.to_string());
            }
        }
    }
    names.extend(plan.member_files.iter().map(|n| format!("{}/{n}", crate::media::MEMBER_DIR)));
    let mut made = vec![];
    for name in names {
        let (src, dst) = (from.uploads().join(&name), target.uploads().join(&name));
        if !src.is_file() || dst.exists() {
            continue;
        }
        let copied = dst.parent().map_or(Ok(()), crate::store::private_dir).and_then(|_| std::fs::copy(&src, &dst).map(drop));
        if let Err(e) = copied {
            for f in &made {
                let _ = std::fs::remove_file(f);
            }
            return Err(format!("复制上传的文件 {name} 失败：{e}"));
        }
        made.push(dst);
    }
    if let Err(e) = put_blobs(from, target, &blobs) {
        for f in &made {
            let _ = std::fs::remove_file(f);
        }
        return Err(e);
    }
    Ok(made)
}

/// What an option's document splits into: (what stays, what goes).
type Part<'a> = &'a dyn Fn(&Value) -> (Value, Value);

/// A list's items that `goes`, apart.
fn part_list(doc: &Value, goes: &dyn Fn(&Value) -> bool) -> (Value, Value) {
    let (out, kept): (Vec<Value>, Vec<Value>) = doc.as_array().cloned().unwrap_or_default().into_iter().partition(|v| goes(v));
    (json!(kept), json!(out))
}

fn put_list(doc: Value, more: &Value) -> Value {
    let mut list = doc.as_array().cloned().unwrap_or_default();
    list.extend(more.as_array().cloned().unwrap_or_default());
    json!(list)
}

/// An object's entries whose key `goes`, apart.
fn part_keys(doc: &Value, goes: &dyn Fn(&str) -> bool) -> (Value, Value) {
    let (out, kept): (serde_json::Map<String, Value>, serde_json::Map<String, Value>) = doc.as_object().cloned().unwrap_or_default().into_iter().partition(|(k, _)| goes(k));
    (Value::Object(kept), if out.is_empty() { json!([]) } else { Value::Object(out) })
}

/// Takes out of the option `key`, live and drafted, the entries whose key `goes`; a document that is no object stays.
fn drop_keys(c: &Connection, key: &str, goes: &dyn Fn(&str) -> bool) -> Result<(), String> {
    let row: Option<(Option<String>, Option<String>)> = c.query_row("SELECT published, draft FROM options WHERE key = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db)?;
    let Some((p, d)) = row else { return Ok(()) };
    let keep = |j: Option<String>| j.map(|j| serde_json::from_str::<Value>(&j).ok().filter(Value::is_object).map_or(j, |v| part_keys(&v, goes).0.to_string()));
    c.execute("UPDATE options SET published = ?2, draft = ?3 WHERE key = ?1", crate::db::params![key, keep(p), keep(d)]).map_err(db)?;
    Ok(())
}

fn put_keys(mut doc: Value, more: &Value) -> Value {
    if !doc.is_object() {
        doc = json!({});
    }
    for (k, v) in more.as_object().into_iter().flatten() {
        doc[k] = v.clone();
    }
    doc
}

/// The hand edits (`els`) whose key `goes`, apart.
fn part_els(doc: &Value, goes: &dyn Fn(&str) -> bool) -> (Value, Value) {
    let mut kept = doc.clone();
    let mut out = serde_json::Map::new();
    if let Some(els) = kept["els"].as_object_mut() {
        let keys: Vec<String> = els.keys().filter(|k| goes(k)).cloned().collect();
        for k in keys {
            out.insert(k.clone(), els.remove(&k).unwrap_or_default());
        }
    }
    (kept, if out.is_empty() { json!([]) } else { json!({ "els": out }) })
}

fn put_els(mut doc: Value, more: &Value) -> Value {
    if !doc.is_object() {
        doc = json!({});
    }
    if !doc["els"].is_object() {
        doc["els"] = json!({});
    }
    for (k, v) in more["els"].as_object().into_iter().flatten() {
        doc["els"][k] = v.clone();
    }
    doc
}

/// An option's row: its live document, its draft, and whether its removal waits for a publish.
type OptionRow = (Option<Value>, Option<Value>, bool);

/// Moves what `part` takes of the drafted option `key` from `s` to `t`, live and drafted alike.
fn move_option(s: &Connection, t: &Connection, key: &str, part: Part<'_>, put: fn(Value, &Value) -> Value) -> Result<(), String> {
    let row = |c: &Connection| -> Result<Option<OptionRow>, String> {
        let raw: Option<(Option<String>, Option<String>, bool)> = c.query_row("SELECT published, draft, draft_deleted FROM options WHERE key = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().map_err(db)?;
        let parse = |j: Option<String>| j.and_then(|j| serde_json::from_str::<Value>(&j).ok());
        Ok(raw.map(|(p, d, x)| (parse(p), parse(d), x)))
    };
    let Some((p, d, deleting)) = row(s)? else { return Ok(()) };
    let empty = |v: &Value| v.as_array().is_some_and(Vec::is_empty) || v.is_null();
    let split = |v: &Option<Value>| v.as_ref().map(part);
    let (live, drafted) = (split(&p), split(&d));
    let live_out = live.as_ref().map(|(_, o)| o.clone()).filter(|o| !empty(o));
    // What the drafts hold of it: the draft's own, else the live one's; nothing when the option's removal waits.
    let now_out = if deleting { None } else { drafted.as_ref().map_or(live_out.clone(), |(_, o)| Some(o.clone()).filter(|o| !empty(o))) };
    if live_out.is_none() && now_out.is_none() {
        return Ok(());
    }
    let text = |v: &Option<Value>| v.as_ref().map(Value::to_string);
    let (tp, td, _) = row(t)?.unwrap_or((None, None, false));
    let new_tp = match &live_out {
        Some(o) => Some(put(tp.clone().unwrap_or(Value::Null), o)),
        None => tp.clone(),
    };
    let new_td = if td.is_some() || now_out != live_out { now_out.as_ref().map(|o| put(td.clone().or(tp.clone()).unwrap_or(Value::Null), o)).or(td.clone()) } else { None };
    t.execute(
        "INSERT INTO options(key, published, draft) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET published = excluded.published, draft = excluded.draft",
        crate::db::params![key, text(&new_tp), text(&new_td)],
    )
    .map_err(db)?;
    let (new_p, new_d) = (live.map(|(k, _)| k), drafted.map(|(k, _)| k));
    s.execute("UPDATE options SET published = ?2, draft = ?3 WHERE key = ?1", crate::db::params![key, text(&new_p), text(&new_d)]).map_err(db)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_addresses_follow_the_system() {
        assert_eq!(rebase("a /uploads/x.png b /uploads/~c/y.png", "/uploads/", "/uploads/~b/"), "a /uploads/~b/x.png b /uploads/~c/y.png");
        assert_eq!(rebase("/uploads/~b/m/x.png", "/uploads/~b/", "/uploads/"), "/uploads/m/x.png");
        assert!(in_folder("shop", "/shop/_fn/x") && !in_folder("shop", "/shopping/_fn/x") && !in_folder("shop", "/_fn/shop"));
    }

    #[test]
    fn an_option_is_split_and_put_together_again() {
        let (kept, out) = part_list(&json!([{"name": "a"}, {"name": "b"}]), &|e| e["name"] == "b");
        assert_eq!((kept, put_list(json!([{"name": "c"}]), &out)), (json!([{"name": "a"}]), json!([{"name": "c"}, {"name": "b"}])));
        let (kept, out) = part_els(&json!({"els": {"b/x.html#1": 1, "y.html#2": 2}}), &|k| k.starts_with("b/"));
        assert_eq!((kept, put_els(Value::Null, &out)), (json!({"els": {"y.html#2": 2}}), json!({"els": {"b/x.html#1": 1}})));
        let (kept, out) = part_keys(&json!({"": {"a": 1}, "shop": {"b": 2}}), &|k| k == "shop");
        assert_eq!((kept, put_keys(json!({"c": 3}), &out)), (json!({"": {"a": 1}}), json!({"c": 3, "shop": {"b": 2}})));
        assert_eq!(part_keys(&json!({"": 1}), &|k| k == "shop").1, json!([]), "nothing to move reads as nothing");
    }
}
