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
//! collections that stay are not touched. A back end that goes whole goes as its file when neither system keeps its
//! content in its own database; when either does, its tables are copied from the one file into the other
//! (`backend`). A system made for it keeps its content in its own database, as every system made new does
//! (`create_with`): a back end goes as its file only from a system an older version made into another one.
//!
//! Every move is marked in the ledger before anything changes (`mark`), and each data.db's transaction writes the
//! mark's token: the target's commit is the point it is made at. A stop before it is undone at the next start, a stop
//! after it finished (`settle_one`): the 端 and its back end are whole in one system.

mod backend;

use super::{create_with, take_out, System, Writer, SITE};
use crate::db::{Connection, OptionalExtension, Value as Cell};
use crate::ends::{self, End};
use crate::reach;
use crate::App;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};
use std::path::Path;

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
    // A mark left by a stop the last start could not put right is what that start needs: not written over.
    let marked: i64 = app.ledger().read().query_row("SELECT count(*) FROM site_settings WHERE key = ?1", [mark_key(end)], |r| r.get(0)).map_err(db)?;
    if marked > 0 {
        return Err(format!("端“{end}”上一次挪停在了一半，启动时还没能理好（服务器日志里说了为什么）：先把那里说的问题解决，重启一次，再挪。"));
    }
    let made = match new_title {
        Some(title) => {
            if app.system(to).is_some() {
                return Err(format!("已经有叫“{to}”的系统了：挪进它就不要写 new_title。"));
            }
            mark_made(app, end, &from.name, to)?;
            if let Err(e) = create_with(app, to, title, super::People::PerEnd) {
                unmark_made(app, end);
                return Err(e);
            }
            true
        }
        None => false,
    };
    let Some(target) = app.system(to) else {
        return Err(format!("没有叫“{to}”的系统：要挪进一个新系统，new_title 写它的标题；list_systems 列出现有的系统。"));
    };
    // A system made for it keeps its content in its own database from the start (`create_with`), unless that database
    // is on a server: a back end is refused one, before anything there is asked (`appdata::has_own_tables` says why).
    let whole = |s: &System| -> Result<bool, String> { Ok(crate::owncoll::moved::is_moved(&s.read())? && crate::appdata::has_own_tables(&s.home, &s.name, true)?) };
    let ready = (|| {
        let local = crate::appdata::file(&target.home, &target.name).is_some();
        if made && local && whole(&from)? && !crate::owncoll::moved::is_moved(&target.read())? {
            crate::owncoll::moved::move_in(&target)?;
        }
        Ok::<(), String>(())
    })();
    if made {
        stop("end_made");
    }
    let moved = ready.and_then(|()| carry_over(app, &from, &target, end, made));
    if moved.is_err() && made {
        // The move's own mark still there: what it left in the system made for it (the source's own database, the
        // two still changed places) is put right at the next start, which takes that system away after.
        if !move_marked(app, end) {
            let _ = take_out(app, to, target);
        }
        unmark_made(app, end);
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

fn carry_over(app: &App, from: &System, target: &System, end: &str, made: bool) -> Result<Value, String> {
    // Refused on what is there now, before a backup is taken for nothing.
    let early = plan(from, target, &from.read(), &target.read(), end)?;
    let backed_up = |s: &System| crate::backup::save_system(app, s).map_err(|e| format!("没有挪：挪之前要先备份系统“{}”，这份备份没有写成（{e}）。两个系统都和之前一样。", s.name));
    let mut backups = vec![backed_up(from)?];
    if !made {
        backups.push(backed_up(target)?);
    }
    // The bytes its files are stored by go into the target before either writer is taken: linking or copying and
    // flushing them holds no write of either system. What is named after this goes under the writers (`copy_uploads`).
    // Read on a connection of its own, as the pieces come: no reader of the system's (nor its writer, where it has
    // none) is held while they are flushed. Found through a reader, not the writer, which another may hold. A
    // database in memory has no other connection: its writer it is.
    let put_early = |s: &Connection| each_blob(from, target, s, &early).map_err(|e| format!("没有挪：{e}。两个系统都和之前一样。"));
    let opener = from.read().readers();
    match opener {
        Some(open) => put_early(&open().map_err(|e| format!("没有挪：读不了系统“{}”（{e}）。两个系统都和之前一样。", from.name))?)?,
        None => put_early(&from.read())?,
    }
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
    let mut plan = plan(from, target, &s, &t, end)?;
    // Everything of the source's own database goes into a system made for it: the two files change places (`swaps`).
    plan.swapped = made && swaps(from, target, &s, &plan)?;
    if plan.swapped {
        plan.fresh = own_settings(&t)?;
    }
    let token = format!("{:016x}", rand::random::<u64>());
    // Marked first, in the ledger (after the systems' writers, as everywhere): a stop anywhere after this is put
    // right at the next start (`settle_moves`).
    mark(app, &plan, from, target, &token, made).map_err(|e| format!("没有挪：挪之前要在总账里记一笔，没有记成（{e}）。两个系统都和之前一样。"))?;
    // The own data goes as a file, closed on both sides (after the writers, as everywhere), before the rows: back
    // where it was if they do not go. Its log written into it first: one file, moved by one rename.
    let (own, theirs) = (crate::appdata::path(&from.home, &from.name), crate::appdata::path(&target.home, &target.name));
    let closed = match plan.relocated() || plan.swapped {
        true => from.close_app().and_then(|f| Ok((f, target.close_app()?))).map(Some),
        false => Ok(None),
    };
    let placed = closed.and_then(|c| match (c.is_some(), plan.swapped) {
        (true, false) => flushed(&own).and_then(|()| crate::appdata::relocate(&own, &theirs)).map(|()| (c, true)),
        (true, true) => flushed(&own).and_then(|()| flushed(&theirs)).and_then(|()| exchange(&own, &theirs)).map(|done| (c, done)),
        (false, _) => Ok((c, true)),
    });
    let closed = match placed {
        Ok((c, true)) => c,
        // They cannot change places here (`exchange`): the back end's tables are copied, as where files never can, the
        // mark saying so.
        Ok((c, false)) => {
            drop(c);
            (plan.swapped, plan.fresh) = (false, Value::Null);
            if let Err(e) = mark(app, &plan, from, target, &token, made) {
                unmark(app, &plan.end);
                return Err(format!("没有挪：挪之前要在总账里记一笔，没有记成（{e}）。两个系统都和之前一样。"));
            }
            None
        }
        Err(e) => {
            unmark(app, &plan.end);
            return Err(format!("没有挪：{e}。两个系统都和之前一样。"));
        }
    };
    // The files copied, named in a list in the target's folder (the mark names the list, not the files: it stays
    // small whatever is copied). A move undone at the next start takes them out of the target again (`unmade`).
    let name = format!("moving-{token}.uploads");
    let list = target.dir.join(&name);
    let copied = remark(app, &plan.end, "uploads", json!(name)).and_then(|()| copy_uploads(from, target, &s, &plan, &list));
    // Whether a commit was made: refused before, nothing is left to put right.
    let begun = std::cell::Cell::new(false);
    let done = copied.as_ref().map_err(String::clone).and_then(|_| carry(app, &s, &t, from, target, &plan, &token, &begun));
    let Ok(counts) = done else {
        unmade(target, &list);
        let back = match (closed.is_some(), plan.swapped) {
            (true, false) => crate::appdata::relocate(&theirs, &own),
            (true, true) => swapped_back(&theirs, &own),
            (false, _) => Ok(()),
        };
        if let Err(e) = &back {
            eprintln!("系统“{}”自己的数据没能挪回去，在 {}（下次启动再挪回去）：{e}", from.name, theirs.display());
            // Held before the writers go: nothing waiting for them reaches a file that is not its own.
            hold(app);
        }
        drop(closed);
        drop((s, t));
        match begun.get() || back.is_err() {
            true => settle_one(app, &plan.end, false),
            false => unmark(app, &plan.end),
        }
        return Err(format!("没有挪：{}。两个系统都和之前一样。", done.err().unwrap_or_default()));
    };
    let copied = copied.unwrap_or_default();
    let _ = std::fs::remove_file(&list);
    drop(closed);
    drop((s, t));
    match counts.left {
        true => settle_one(app, &plan.end, false),
        false => unmark(app, &plan.end),
    }
    // A member's file is the member's: it went with them. (An upload of the back office may be shown elsewhere
    // too, and stays where it was as well.)
    // ponytail: the back office's uploads the moved records show are copied, not moved; sweep the old system's
    // uploads no record or page names any more if the space matters.
    members_gone(from, target, end);
    from.cache.clear();
    target.cache.clear();
    from.fns.clear();
    target.fns.clear();
    crate::site::forget_checks(&from.conn());
    crate::site::forget_checks(&target.conn());
    Ok(json!({
        "end": end, "from": from.name, "to": target.name, "files": plan.files, "collections": plan.collections,
        "records": counts.records, "members": counts.members, "uploads": copied, "owners_cleared": counts.owners_cleared, "app_data": plan.app,
        "backups": backups.iter().filter_map(|p| p.file_name()).map(|f| f.to_string_lossy().into_owned()).collect::<Vec<_>>(),
    }))
}

/// A system's own data at `file`, closed (`System::close_app`), with all its log written into it and the log emptied:
/// moved by one rename, nothing of it can be left behind.
fn flushed(file: &std::path::Path) -> Result<(), String> {
    if !file.exists() {
        return Ok(());
    }
    let conn = Connection::open(file).map_err(|e| format!("系统自己的数据打不开：{e}"))?;
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0)).map_err(db)?;
    drop(conn);
    let log = std::fs::metadata(format!("{}-wal", file.display())).map_or(0, |m| m.len());
    match busy == 0 && log == 0 {
        true => Ok(()),
        false => Err("系统自己的数据还有改动没写进文件（还有连接开着它）".into()),
    }
}

/// Whether the source's own database can change places with the one of the system made for it (`exchange`) instead
/// of its rows being copied: its only 端 takes the whole back end and every collection there, into a system made
/// new whose own database holds nothing yet, and nothing in it would be written otherwise than it is (no upload
/// address of the source's in a record, no record of somebody who stays, no row held back, nothing waiting to be
/// written either way). Where files cannot change places in one step, never.
fn swaps(from: &System, target: &System, s: &Connection, plan: &Plan) -> Result<bool, String> {
    if !(plan.app && plan.s_moved && plan.t_moved && !plan.collections.is_empty() && cfg!(any(target_os = "macos", target_os = "linux"))) {
        return Ok(false);
    }
    let (own, theirs) = (crate::appdata::path(&from.home, &from.name), crate::appdata::path(&target.home, &target.name));
    let opened = |file: &std::path::Path| Connection::open(file).map_err(|e| format!("系统自己的数据打不开：{e}"));
    let mine: Vec<String> = column(&opened(&own)?, "SELECT name FROM _collections", vec![])?;
    if mine.iter().any(|n| !plan.collections.contains(n)) {
        return Ok(false);
    }
    let t = opened(&theirs)?;
    if !column::<String>(&t, "SELECT name FROM _collections", vec![])?.is_empty() || !backend::objects(&t, &["_collections".to_string()])?.is_empty() {
        return Ok(false);
    }
    let mut args = vec![Cell::Text(plan.end.clone()), Cell::Text(from.upload_url())];
    let names = within(&plan.collections, &mut args);
    let rewritten: bool = s
        .query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM records WHERE collection IN ({names}) AND published IS NOT NULL
                   AND ((owner IS NOT NULL AND owner NOT IN (SELECT id FROM members WHERE surface = ?1)) OR instr(published, ?2) > 0))
                 OR EXISTS (SELECT 1 FROM own_held) OR EXISTS (SELECT 1 FROM own_out) OR EXISTS (SELECT 1 FROM own_sent)"
            ),
            args,
            |r| r.get(0),
        )
        .map_err(db)?;
    Ok(!rewritten)
}

/// What data.db `c` keeps of its system's own database (`owncoll::moved`: its `own_` settings), by key.
fn own_settings(c: &Connection) -> Result<Value, String> {
    let lines: Vec<(String, String)> = rows(c, "SELECT key, value FROM site_settings WHERE key LIKE 'own\\_%' ESCAPE '\\'", vec![], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(Value::Object(lines.into_iter().map(|(k, v)| (k, Value::String(v))).collect()))
}

/// `settings` (`own_settings`) made data.db `c`'s, in place of its own.
fn put_settings(c: &Connection, settings: &Value) -> Result<(), String> {
    c.execute("DELETE FROM site_settings WHERE key LIKE 'own\\_%' ESCAPE '\\'", []).map_err(db)?;
    for (k, v) in settings.as_object().into_iter().flatten() {
        c.execute("INSERT INTO site_settings(key, value) VALUES (?1, ?2)", crate::db::params![k, v.as_str().unwrap_or_default()]).map_err(db)?;
    }
    Ok(())
}

/// The two closed databases `a` and `b` (`flushed`: their logs empty) change places, in one step of the file system:
/// either both have, or neither. `false`, and nothing done, where they cannot here: another program has one of them
/// open (it would go on with its own index of the file's log, `-shm`, beside the one the harness makes new: two of
/// one database, which corrupt it once both write), or the file system cannot change two files' places in one step
/// (`swap_files`).
fn exchange(a: &std::path::Path, b: &std::path::Path) -> Result<bool, String> {
    for p in [a, b] {
        if std::fs::metadata(format!("{}-wal", p.display())).is_ok_and(|m| m.len() > 0) {
            return Err(format!("{} 还有改动没写进文件（还有连接开着它）", p.display()));
        }
    }
    // ponytail: another program may still open one between this look and the rename (milliseconds); a lock the
    // other program honours would close that, and SQLite offers none across processes but its own.
    for p in [a, b] {
        if !crate::appdata::alone(p)? {
            return Ok(false);
        }
    }
    for p in [a, b] {
        for side in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{side}", p.display()));
        }
    }
    swap_files(a, b).map_err(|e| format!("{} 和 {} 换不了位置：{e}", a.display(), b.display()))
}

/// The two databases a move made change places (`exchange`) back where they were.
fn swapped_back(theirs: &std::path::Path, own: &std::path::Path) -> Result<(), String> {
    flushed(theirs)?;
    flushed(own)?;
    match exchange(theirs, own)? {
        true => Ok(()),
        false => Err(format!("{} 和 {} 现在换不回去：另一个程序开着其中一个（或这里的文件系统换不了）", theirs.display(), own.display())),
    }
}

/// The file system's number of the file at `p` (its inode), which it keeps whatever is written into the file and
/// wherever a rename puts it: what tells the next start whether a move's two databases changed places (`mark`).
#[cfg(unix)]
fn file_id(p: &std::path::Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| m.ino())
}

/// Elsewhere none: files change places only on macOS and Linux (`swaps`).
#[cfg(not(unix))]
fn file_id(_: &std::path::Path) -> Option<u64> {
    None
}

/// Files `a` and `b` change places in one step of the file system: `renamex_np` with `RENAME_SWAP` on macOS,
/// `renameat2` with `RENAME_EXCHANGE` on Linux. `false`, nothing done, where this file system cannot (NFS and older
/// ZFS answer EINVAL; others ENOTSUP or ENOSYS; two file systems EXDEV).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn swap_files(a: &std::path::Path, b: &std::path::Path) -> std::io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let answer = |e: std::io::Error| match e.raw_os_error().is_some_and(|n| [libc::EINVAL, libc::ENOTSUP, libc::EOPNOTSUPP, libc::ENOSYS, libc::EXDEV].contains(&n)) {
        true => Ok(false),
        false => Err(e),
    };
    // The test of a file system that cannot (a debug build): `HC_TEST_SWAP=einval`.
    if cfg!(debug_assertions) && std::env::var("HC_TEST_SWAP").is_ok_and(|v| v == "einval") {
        return answer(std::io::Error::from_raw_os_error(libc::EINVAL));
    }
    let c = |p: &std::path::Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other);
    let (ca, cb) = (c(a)?, c(b)?);
    // SAFETY: both are C strings that live past the call.
    #[cfg(target_os = "macos")]
    let done = unsafe { libc::renamex_np(ca.as_ptr(), cb.as_ptr(), libc::RENAME_SWAP) };
    // SAFETY: as above; 2 is RENAME_EXCHANGE.
    #[cfg(target_os = "linux")]
    let done = unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, ca.as_ptr(), libc::AT_FDCWD, cb.as_ptr(), 2) } as i32;
    match done {
        0 => Ok(true),
        _ => answer(std::io::Error::last_os_error()),
    }
}

/// Elsewhere (Windows) never: `swaps` asks for macOS or Linux first, so a move there copies the tables.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn swap_files(_: &std::path::Path, _: &std::path::Path) -> std::io::Result<bool> {
    Ok(false)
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
    /// Whether each system keeps its content in its own database (`owncoll::moved`): the one it leaves, the one it
    /// goes to.
    s_moved: bool,
    t_moved: bool,
    /// The source's own database and the one of the system made for it change places (`swaps`), and what each
    /// data.db keeps of its own database (`own_settings`) with them: the target's as it was made, `fresh`, the
    /// source's from then on.
    swapped: bool,
    fresh: Value,
}

impl Plan {
    /// Whether the move changes a system's own database: collections go, from or into one that keeps them there.
    fn own(&self) -> bool {
        !self.collections.is_empty() && (self.s_moved || self.t_moved)
    }

    /// Whether the back end goes as its file (`appdata::relocate`): neither system keeps its content in its own
    /// database.
    fn relocated(&self) -> bool {
        self.app && !self.s_moved && !self.t_moved
    }

    /// Whether the back end's tables are copied from the one database into the other (`backend`): either keeps its
    /// content there.
    fn copies(&self) -> bool {
        self.app && (self.s_moved || self.t_moved) && !self.swapped
    }

    /// The part of the plan the next start needs to finish a move from the source's side (`leave`), from its mark.
    fn from_mark(end: &str, mark: &Value) -> Plan {
        let names = |k: &str| -> Vec<String> { mark[k].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(String::from)).collect() };
        let app = mark["app"].as_bool().unwrap_or(false);
        Plan {
            end: end.into(),
            folders: folders(end, app),
            app,
            files: 0,
            collections: names("collections"),
            views: names("views"),
            s_moved: false,
            t_moved: false,
            swapped: mark["swapped"].as_bool().unwrap_or(false),
            fresh: mark["fresh"].clone(),
        }
    }
}

/// The `LIKE` patterns of the paths that go with 端 `end`: its folder's, and `_server/`'s with the own data (`app`),
/// else of `_server/` only its project's own server (`node::bundle_path`).
fn folders(end: &str, app: bool) -> Vec<String> {
    let mut folders = vec![format!("{}/%", end.replace('_', "\\_"))];
    match app {
        true => folders.push(format!("{}/%", crate::appdata::SERVER.replace('_', "\\_"))),
        false => folders.push(crate::node::bundle_path(end).replace('_', "\\_")),
    }
    folders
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
    // Content in its own database on a server: moved back first (`move-content <system> --back`).
    crate::owncoll::moved::ends_move(s)?;
    crate::owncoll::moved::ends_move(t)?;
    if app {
        let only = from.name != SITE && entries.iter().all(|e| e.name == end);
        if !only {
            return Err(format!("系统“{}”有自己的数据（app.db 里的表），那是整个系统的，拆不开：只有系统里唯一的端才能挪走，并且带着它和后端（_server/）一起走。", from.name));
        }
        if crate::appdata::has_own_tables(&target.home, &target.name, t_moved)? {
            return Err(format!("要去的系统“{}”也有自己的数据（app.db 里的表），两份合不到一起：挪进一个新系统（new_title 写它的标题）。", target.name));
        }
        // The back end finds its content in its own database (its functions read the collections' tables there):
        // where it goes, it must find it there too.
        if s_moved && !t_moved {
            return Err(format!(
                "系统“{}”的内容在它自己的数据库里，后端（app.db 和 _server/）要整个跟着端“{end}”走，到了那边还是在自己的数据库里找内容；要去的系统“{}”的内容在 harness 这里。先把那边的内容搬进它自己的数据库（cms-harness move-content {}），再挪；或者挪进一个新系统（new_title 写它的标题）。",
                from.name, target.name, target.name
            ));
        }
    }
    let folders = folders(end, app);
    let count = |c: &Connection, sql: &str, args: Vec<Cell>| c.query_row(sql, args, |r| r.get::<_, i64>(0)).map_err(db);
    let mut args = vec![];
    let files = count(s, &format!("SELECT count(*) FROM site_files WHERE {}", in_folders(&folders, &mut args)), args)?;
    for (folder, name) in folders.iter().zip([end, crate::appdata::SERVER]) {
        if count(t, "SELECT count(*) FROM site_files WHERE path LIKE ?1 ESCAPE '\\'", vec![Cell::Text(folder.clone())])? > 0 {
            return Err(format!("要去的系统里已经有 {name}/ 下面的文件了，没有动它们：先删掉那些文件再挪。"));
        }
    }

    // The collections its files use. One also used by another 端 (or the site) would be split: refused, with who.
    // The site's texts a piece at a time (`backend::each_row`), each looked at as it comes (`reach::site_uses`): which
    // surfaces use which collection is all that is kept, never the texts.
    let all = reach::surfaces(s);
    let names: Vec<String> = column(s, "SELECT name FROM collections WHERE deleted = 0 OR draft IS NOT NULL ORDER BY name", vec![])?;
    let mut used: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    backend::each_row(s, "site_files", "path, coalesce(draft, published)", "draft_deleted = 0", &[], &mut |_, row| {
        if let [Cell::Text(path), text] = row.as_slice() {
            if !crate::site::is_binary(path) {
                let text = match text {
                    Cell::Text(j) => serde_json::from_str::<String>(j).unwrap_or_default(),
                    _ => String::new(),
                };
                let surface = reach::surface_of(&all, path);
                let one = [(reach::inside(surface, path).to_string(), text)];
                for name in names.iter().filter(|n| reach::site_uses(&one, n)) {
                    used.entry(name).or_default().insert(surface.to_string());
                }
            }
        }
        Ok(())
    })?;
    let mut collections = vec![];
    let mut shared = vec![];
    for name in &names {
        let Some(users) = used.get(name.as_str()).filter(|u| u.contains(end)) else { continue };
        let others: Vec<String> = users.iter().filter(|u| **u != end).map(|u| if u.is_empty() { "网站本身".to_string() } else { format!("端 {u}") }).collect();
        if others.is_empty() {
            collections.push(name.clone());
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
    let records = format!("collection IN ({})", within(&collections, &mut args));
    for (table, cond, args) in [("records", records, args), ("members", "surface = ?1".into(), vec![Cell::Text(end.into())])] {
        each_piece(s, table, &cond, &args, &mut |ids| {
            let taken = count(t, &format!("SELECT count(*) FROM {table} WHERE id IN (SELECT value FROM json_each(?1))"), vec![Cell::Text(json!(ids).to_string())])?;
            if taken > 0 {
                let what = if table == "records" { "记录" } else { "账号" };
                return Err(format!("要去的系统里已经有和要挪的{what}编号相同的{what}（编号跟着走，不会改）：挪进一个新系统（new_title 写它的标题），或者挪进还没有{what}的系统。"));
            }
            Ok(())
        })?;
    }
    // Its timers, by name.
    let timers = |c: &Connection| crate::timers::load(c, true).into_iter().chain(crate::timers::load(c, false)).map(|t| (t.name, t.path)).collect::<Vec<_>>();
    let mine: BTreeSet<String> = timers(s).into_iter().filter(|(_, p)| goes(end, app, p)).map(|(n, _)| n).collect();
    if let Some((n, _)) = timers(t).into_iter().find(|(n, _)| mine.contains(n)) {
        return Err(format!("要去的系统里已经有叫“{n}”的定时任务了：先改掉一边的名字再挪。"));
    }
    Ok(Plan { end: end.to_string(), folders, app, files: files as usize, collections, views, s_moved, t_moved, swapped: false, fresh: Value::Null })
}

/// Whether a function's address goes with 端 `end`: in its folder, or in `_server/` when the back end goes too.
fn goes(end: &str, app: bool, path: &str) -> bool {
    in_folder(end, path) || (app && in_folder(crate::appdata::SERVER, path))
}

/// A version's or a hand edit's: of a site file `files` (`in_folders`) picks, found by its path for each one (a
/// lookup on the files' key, not every file read again for each piece of them).
fn of_files(files: &str) -> String {
    format!("target LIKE 'file:%' AND EXISTS (SELECT 1 FROM site_files f WHERE f.path = substr(target, 6) AND {files})")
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

/// `act` (`DELETE FROM t`, `UPDATE t SET …`) done to the rows of `table` meeting `cond`, a piece at a time
/// (`each_piece`), and `then` with the same piece's rowids (`?1`, a JSON list) after each; how many rows it changed.
/// One statement over them all would keep every page it changes in memory until it ends (SQLite's statement journal,
/// with `temp_store = MEMORY`): an 端's million records, the whole table.
fn in_pieces(c: &Connection, act: &str, table: &str, cond: &str, args: Vec<Cell>, then: Option<&str>) -> Result<usize, String> {
    let mut changed = 0;
    each_piece(c, table, cond, &args, &mut |ids| {
        let piece = vec![Cell::Text(json!(ids).to_string())];
        changed += c.execute(&format!("{act} WHERE rowid IN (SELECT value FROM json_each(?1))"), piece.clone()).map_err(db)?;
        then.map_or(Ok(0), |then| c.execute(then, piece)).map_err(db)?;
        Ok(())
    })?;
    Ok(changed)
}

/// The rowids of the rows of `table` meeting `cond` (its arguments `args`, `?1` on) to `each`, 4,096 at a time in
/// their order, each piece found after the last by key: never all of them in memory at once, as an 端's million
/// records' would be. A subquery `cond` has over many rows is made again for each piece: it asks row by row instead
/// (`EXISTS`, `versions_of`).
fn each_piece(c: &Connection, table: &str, cond: &str, args: &[Cell], each: &mut dyn FnMut(&[i64]) -> Result<(), String>) -> Result<(), String> {
    let next = format!("SELECT rowid FROM {table} WHERE rowid > ?{} AND ({cond}) ORDER BY rowid LIMIT 4096", args.len() + 1);
    let mut last = i64::MIN;
    loop {
        let ids: Vec<i64> = column(c, &next, args.iter().cloned().chain([Cell::Integer(last)]).collect())?;
        let Some(&end) = ids.last() else { return Ok(()) };
        each(&ids)?;
        last = end;
    }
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
/// then `s`. Any failure before `t`'s commit leaves both as they were; after it, the move is made, and what is left of
/// it is finished (`counts.left`, `settle_one`). Each transaction writes the move's `token` (`witness`).
///
/// Where a system keeps its content in its own database (`owncoll::moved`), that database is held for writing too
/// (caught up before, `carry_over`): the collections that go become tables of the target's (`own::take_in`) and
/// leave the source's (`own::drop_tables`), and a back end that goes whole has its tables copied (`backend`). Four
/// commits then: the target's own database, its data.db, the source's data.db, the source's own database. A stop
/// between the first two leaves tables in the target's database whose collections its data.db does not have, and one
/// after the second what the source has of the move: the next start takes them away (`settle_moves`).
#[allow(clippy::too_many_arguments)]
fn carry(env: &App, s: &Connection, t: &Connection, from: &System, target: &System, plan: &Plan, token: &str, begun: &std::cell::Cell<bool>) -> Result<Counts, String> {
    use crate::owncoll::moved::ends as own;
    use crate::owndb::Driver;
    let (old, new) = (from.upload_url(), target.upload_url());
    let ts = t.unchecked_transaction().map_err(db)?;
    let ss = s.unchecked_transaction().map_err(db)?;
    // Asked again with both write locks held: the command moves content holding data.db's from its first read to
    // the end (`owncoll::moved::fill`), so it cannot have moved either since this.
    if (crate::owncoll::moved::is_moved(&ss)?, crate::owncoll::moved::is_moved(&ts)?) != (plan.s_moved, plan.t_moved) {
        return Err("一个系统的内容刚刚搬进或者搬出了它自己的数据库，再挪一次".into());
    }
    // The systems' own databases, in the order the writers are taken (`carry_over`): the content's side of each that
    // keeps it there when collections go, and both when the back end's tables are copied.
    let first = |sys: &System| (sys.name != SITE, sys.name.clone());
    let s_open = |data: &Connection| match !plan.swapped && ((plan.s_moved && plan.own()) || plan.copies()) {
        true if plan.s_moved => own::opened(data),
        true => own::writing(&from.home, &from.name).map(Some),
        false => Ok(None),
    };
    let t_open = |data: &Connection| if !plan.swapped && ((plan.t_moved && plan.own()) || plan.copies()) { own::opened(data) } else { Ok(None) };
    let (mut s_app, mut t_app) = match first(from) < first(target) {
        true => {
            let s_app = s_open(&ss)?;
            (s_app, t_open(&ts)?)
        }
        false => {
            let t_app = t_open(&ts)?;
            (s_open(&ss)?, t_app)
        }
    };
    let going = match s_app.as_mut().filter(|_| plan.s_moved) {
        Some(app) => own::going(app, &ss, &plan.collections, plan.copies())?,
        None => own::Going { defs: BTreeMap::new() },
    };
    if let (Some(app), None) = (s_app.as_mut().filter(|_| plan.s_moved), t_app.as_ref()) {
        let (mut held, mut some) = (0, vec![]);
        for name in &plan.collections {
            own::each_held(app, &ss, name, &mut |h| {
                held += 1;
                if some.len() < 3 {
                    some.push(format!("集合 {} 的记录 {}：{}", h.tbl, h.id, h.why));
                }
                Ok(())
            })?;
        }
        if held > 0 {
            return Err(format!(
                "系统“{}”自己的数据库里有 {held} 条跟着走的记录没有放到网站上（{}）：要去的系统“{}”的内容在 harness 这里，那几行到那边没有地方放。先在那边改好或者删掉，再挪",
                from.name,
                some.join("；"),
                target.name
            ));
        }
    }
    // What the back end made in the source's own database, its content's tables apart.
    let back_end = match (plan.copies(), s_app.as_mut()) {
        (true, Some(app)) => {
            let tables: Vec<String> = app.tables().map_err(|e| e.said)?.into_iter().map(|(n, _)| n).collect();
            let content = crate::owncoll::moved::collection_tables(app, &tables, plan.s_moved)?;
            let content: Vec<String> = content.into_iter().chain(plan.s_moved.then(|| "_collections".to_string())).collect();
            backend::objects(app.conn(), &content)?
        }
        _ => vec![],
    };
    // Its rows as they go, in the mark: a start after a stop takes a copy out only as nobody wrote to it since.
    if let Some(own) = s_app.as_ref().filter(|_| plan.copies()) {
        backend::no_virtual(&back_end)?;
        remark(env, &plan.end, "backend", json!(backend::fingerprint(own.conn(), &back_end)?))?;
    }
    let end = Cell::Text(plan.end.clone());
    let mine = "SELECT id FROM members WHERE surface = ?1";
    let (tables, (versions, vargs)) = (picks(plan), versions_of(plan));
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
        let n = copy_rows(&ss, &ts, table, cond, args.clone(), *keep_id, &mut |cols, row| {
            rebased(cols, row, &["published", "draft", "draft_base"]);
            Ok(())
        })?;
        match *table {
            "records" => counts.records = n,
            "members" => counts.members = n,
            _ => {}
        }
    }
    // The history: each release the moved versions were in is made again there, under a number of its own, when a
    // version first names it. Which number each got is kept in a database of the move's own on the disk (SQLite's
    // private temporary one, gone when it is closed): never all in memory.
    let renumbered = Connection::open("").and_then(|m| m.execute_batch("CREATE TABLE m(old INTEGER PRIMARY KEY, new INTEGER NOT NULL)").map(|()| m)).map_err(db)?;
    copy_rows(&ss, &ts, "versions", &versions, vargs.clone(), false, &mut |cols, row| {
        rebased(cols, row, &["doc", "prev"]);
        if let Some(i) = cols.iter().position(|c| c == "release_id") {
            if let Cell::Integer(id) = row[i] {
                row[i] = Cell::Integer(renumber(&ss, &ts, &renumbered, id)?);
            }
        }
        Ok(())
    })?;
    // A record handed in by someone who is not one of the moved accounts is nobody's there: the same number may be
    // somebody else's in the system it goes to.
    let mut args = vec![end.clone()];
    let coll2 = within(&plan.collections, &mut args);
    for column in ["owner", "draft_owner"] {
        let cond = format!("collection IN ({coll2}) AND {column} IS NOT NULL AND {column} NOT IN ({mine})");
        counts.owners_cleared += in_pieces(&ts, &format!("UPDATE records SET {column} = NULL"), "records", &cond, args.clone(), None)?;
    }
    for table in ["records", "members"] {
        let highest: Option<i64> = ts.query_row(&format!("SELECT max(id) FROM {table}"), [], |r| r.get(0)).map_err(db)?;
        if let Some(n) = ts.last_id(table).map_err(db)?.max(highest) {
            ts.set_last_id(table, n).map_err(db)?;
        }
    }
    // The two own databases changed places: what each data.db keeps of its own goes with it, and the records just
    // written into the target's are there already (its outbox emptied, as `take_in` empties it).
    if plan.swapped {
        put_settings(&ts, &own_settings(&ss)?)?;
        put_settings(&ss, &plan.fresh)?;
        ts.execute("DELETE FROM own_out", []).map_err(db)?;
    }
    if let Some(app) = t_app.as_mut() {
        // The rows held back come as the records do, one at a time (their lines leave the source's data.db with
        // `leave`, after): at the new system's upload address, nobody's when their owner is not one of the moved
        // accounts (counted with the records').
        let movers: BTreeSet<i64> = column(&ts, mine, vec![end.clone()])?.into_iter().collect();
        let mut src = s_app.as_mut().filter(|_| plan.s_moved);
        let cleared = &mut counts.owners_cleared;
        own::take_in(
            app,
            &ts,
            &plan.collections,
            &mut |name: &str, each: &mut dyn FnMut(own::Held) -> Result<(), String>| {
                let Some(src) = src.as_mut() else { return Ok(()) };
                own::each_held(&mut **src, &ss, name, &mut |mut h| {
                    for v in h.row.values_mut() {
                        if let Value::String(text) = v {
                            *text = rebase(text, &old, &new);
                        }
                    }
                    if h.row.get("_owner").and_then(Value::as_i64).is_some_and(|o| !movers.contains(&o)) {
                        h.row.insert("_owner".into(), Value::Null);
                        *cleared += 1;
                    }
                    each(h)
                })
            },
            &going.defs,
        )?;
        if let Some(src) = s_app.as_ref().filter(|_| plan.copies()) {
            // The lines of its history it added there, in the mark: a start after a stop takes them out of one side.
            let copied = backend::copy(app.conn(), src.conn(), &back_end)?;
            remark(env, &plan.end, "history", json!({ "past": copied.past, "last": copied.last }))?;
        }
    }
    // The drafted options split, and the rows that went taken out of the old one.
    leave(&ss, Some(&ts), plan)?;
    crate::changes::sync_all_indexes(&ts)?;
    if let Some(app) = s_app.as_mut() {
        if plan.s_moved {
            own::drop_tables(app, &plan.collections)?;
        }
        if plan.copies() {
            backend::drop_all(app.conn(), &back_end)?;
        }
    }
    witness(&ts, &plan.end, token)?;
    witness(&ss, &plan.end, token)?;
    begun.set(true);
    if let Some(app) = t_app.as_mut() {
        app.commit().map_err(|e| e.said)?;
    }
    stop("end_target");
    ts.commit().map_err(db)?;
    // The target has it: the 端 has moved, whatever happens from here. What the source has of it still is taken
    // away at once, or at the next start (`settle_one`).
    stop("end_between");
    let left = |what: &str, e: String| {
        eprintln!("{} 端“{}”已经挪进系统“{}”，系统“{}”的{what}没能拿掉（{e}），马上再拿一次，不成就下次启动拿。", crate::appdata::utc_now(), plan.end, target.name, from.name);
    };
    if let Err(e) = ss.commit() {
        left("数据", e.to_string());
        if let Some(app) = s_app.as_mut() {
            app.rollback();
        }
        counts.left = true;
        return Ok(counts);
    }
    stop("end_source");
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
            left("自己数据库里它带走的表", e.said);
            counts.left = true;
        }
    }
    Ok(counts)
}

/// The source's half of a move, in its data.db's transaction `ss`: the drafted options split (what goes written into
/// the target's `ts`, when there is one), and the rows that went taken out, those pointing at others first, with the
/// lines a system that keeps its content in its own database has of them (its outbox, the rows it holds back).
fn leave(ss: &Connection, ts: Option<&Connection>, plan: &Plan) -> Result<(), String> {
    let end_name = plan.end.clone();
    // A hand edit of a record goes with it: asked record by record, as the edits are few and the records may be a
    // million. What fails is said after (`part_els` asks yes or no).
    let mut a = vec![Cell::Null];
    let one = format!("SELECT EXISTS (SELECT 1 FROM records WHERE id = ?1 AND collection IN ({}))", within(&plan.collections, &mut a));
    let failed = std::cell::Cell::new(None);
    let gone_with = |id: i64| {
        let mut a = a.clone();
        a[0] = Cell::Integer(id);
        ss.query_row(&one, a, |r| r.get(0)).unwrap_or_else(|e| {
            failed.set(Some(db(e)));
            false
        })
    };
    let moving = |key: &str, part: Part<'_>, put: fn(Value, &Value) -> Value| move_option(ss, ts, key, part, put);
    // The drafted options: the 端 itself, its timers and its hand edits go; what makes its accounts and pages work
    // (member login, the scripts it may load) is brought where the other system has none of it.
    moving(ends::KEY, &|doc| part_list(doc, &|e| e["name"] == end_name.as_str()), put_list)?;
    moving(crate::timers::KEY, &|doc| part_list(doc, &|t| t["path"].as_str().is_some_and(|p| goes(&end_name, plan.app, p))), put_list)?;
    let edited = |key: &str| {
        let path = key.rsplit_once('#').map_or(key, |(p, _)| p);
        crate::canvas::record_of(path).map_or_else(|| path.strip_prefix(end_name.as_str()).is_some_and(|r| r.starts_with('/')), |(id, _)| gone_with(id))
    };
    moving(crate::canvas::KEY, &|doc| part_els(doc, &edited), put_els)?;
    if let Some(e) = failed.take() {
        return Err(e);
    }
    // What a wrap said of the 端's files goes with them: which it holds back from visitors, and that its pages are
    // sent as they came. Left behind, the other system would serve the one and draw the other as templates.
    moving(crate::site::HELD_BACK, &|doc| part_list(doc, &|p| p.as_str().is_some_and(|p| goes(&end_name, plan.app, p))), put_list)?;
    // What the other system still says of an 端 of this name is of none it has, and goes first: left, templates
    // moved in would be sent there as they came.
    if let Some(ts) = ts {
        drop_keys(ts, crate::site::AS_IS, &|k| k == end_name)?;
    }
    moving(crate::site::AS_IS, &|doc| part_keys(doc, &|k| k == end_name), put_keys)?;
    // And what keeps those files held back until an un-hold is published, with the un-holds. What the other system
    // still says of those paths names no file of its own (it has none there) and goes first: an un-hold of its own
    // could name the same number as a hold that comes in, and open it.
    for key in [crate::site::HOLDS, crate::site::UN_HELD] {
        if let Some(ts) = ts {
            drop_keys(ts, key, &|p| goes(&end_name, plan.app, p))?;
        }
        moving(key, &|doc| part_keys(doc, &|p| goes(&end_name, plan.app, p)), put_keys)?;
    }
    if let Some(ts) = ts {
        for key in ["member_login", "import_map", "script_origins"] {
            let row: Option<(Option<String>, Option<String>)> = ss.query_row("SELECT published, draft FROM options WHERE key = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db)?;
            if let Some((p, d)) = row {
                ts.execute("INSERT INTO options(key, published, draft) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO NOTHING", crate::db::params![key, p, d]).map_err(db)?;
            }
        }
    }
    let (versions, vargs) = versions_of(plan);
    let mut gone = vec![("versions", versions, vargs)];
    gone.extend(picks(plan).into_iter().rev().map(|(t, c, a, _)| (t, c, a)));
    // Its outbox's lines of the records that went, each piece's after it (its deletes put them there), and the rows
    // held back.
    let moved = crate::owncoll::moved::is_moved(ss)?;
    for (table, cond, args) in gone {
        let then = (moved && table == "records").then_some("DELETE FROM own_out WHERE id IN (SELECT value FROM json_each(?1))");
        in_pieces(ss, &format!("DELETE FROM {table}"), table, &cond, args, then)?;
    }
    if moved {
        let mut a = vec![];
        let names = within(&plan.collections, &mut a);
        ss.execute(&format!("DELETE FROM own_held WHERE tbl IN ({names})"), a).map_err(db)?;
    }
    Ok(())
}

/// Each table and which of its rows go with `plan`'s 端: (table, condition, its arguments, whether its `id` is kept).
fn picks(plan: &Plan) -> Vec<(&'static str, String, Vec<Cell>, bool)> {
    let end = Cell::Text(plan.end.clone());
    let mut args = vec![];
    let coll = within(&plan.collections, &mut args);
    let by_coll = (coll, args);
    let mut fargs = vec![];
    let files = in_folders(&plan.folders, &mut fargs);
    let mut vw = vec![];
    let views = within(&plan.views, &mut vw);
    let mine = "SELECT id FROM members WHERE surface = ?1";
    vec![
        ("members", "surface = ?1".into(), vec![end.clone()], true),
        ("member_sessions", format!("member_id IN ({mine})"), vec![end.clone()], true),
        ("known_devices", "who IN (SELECT 'member:' || id FROM members WHERE surface = ?1)".into(), vec![end.clone()], false),
        ("member_files", format!("member_id IN ({mine})"), vec![end.clone()], true),
        ("member_connections", format!("member_id IN ({mine})"), vec![end.clone()], false),
        ("surface_assistants", "surface = ?1".into(), vec![end.clone()], true),
        ("assistant_notes", "surface = ?1".into(), vec![end], true),
        ("collections", format!("name IN ({})", by_coll.0), by_coll.1.clone(), true),
        ("views", format!("name IN ({views})"), vw, true),
        ("records", format!("collection IN ({})", by_coll.0), by_coll.1.clone(), true),
        ("file_uses", format!("EXISTS (SELECT 1 FROM records r WHERE r.id = file_uses.record AND r.collection IN ({}))", by_coll.0), by_coll.1.clone(), true),
        ("url_history", format!("collection IN ({})", by_coll.0), by_coll.1, true),
        ("site_files", files, fargs, true),
    ]
}

/// Which versions go with `plan`'s 端: its records', its files', its collections' and views'.
fn versions_of(plan: &Plan) -> (String, Vec<Cell>) {
    let mut named: Vec<String> = plan.collections.iter().map(|c| format!("collection:{c}")).collect();
    named.extend(plan.views.iter().map(|v| format!("view:{v}")));
    let mut vargs = vec![];
    let in_files = in_folders(&plan.folders, &mut vargs);
    let vlist = within(&plan.collections, &mut vargs);
    let nlist = within(&named, &mut vargs);
    // A record's asked row by row (`each_piece`): `IN (SELECT …)` would make the list of an 端's million records again
    // for each piece of them.
    let record = format!("EXISTS (SELECT 1 FROM records r WHERE r.id = CAST(substr(versions.target, 8) AS INTEGER) AND 'record:' || r.id = versions.target AND r.collection IN ({vlist}))");
    (format!("{record} OR target IN (SELECT 'file:' || path FROM site_files WHERE {in_files}) OR target IN ({nlist})"), vargs)
}

/// The ledger's mark of a move, one an 端: what the next start puts right should it stop between its commits
/// (`settle_moves`).
/// The tests of a stop (a debug build, `HC_TEST_OWNCOLL_CRASH`): the process stopped here.
fn stop(at: &str) {
    if cfg!(debug_assertions) && std::env::var("HC_TEST_OWNCOLL_CRASH").is_ok_and(|v| v == at) {
        std::process::abort();
    }
}

fn mark_key(end: &str) -> String {
    format!("end_move:{end}")
}

/// What each data.db's transaction of a move writes (`witness`): the move's token, which says at the next start
/// whether that transaction committed.
fn witness_key(end: &str) -> String {
    format!("end_moved:{end}")
}

fn mark(app: &App, plan: &Plan, from: &System, target: &System, token: &str, made: bool) -> Result<(), String> {
    // Where their own databases are to change places, which file is at each place before they do (`file_id`).
    let files = plan.swapped.then(|| [from, target].map(|s| file_id(&crate::appdata::path(&s.home, &s.name))));
    let value = json!({
        "token": token, "from": from.name, "to": target.name, "collections": plan.collections, "views": plan.views,
        "app": plan.app, "relocated": plan.relocated(), "copies": plan.copies(), "made": made,
        "swapped": plan.swapped, "fresh": plan.fresh, "files": files,
    })
    .to_string();
    app.ledger()
        .conn()
        .execute("INSERT INTO site_settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", crate::db::params![mark_key(&plan.end), value])
        .map(drop)
        .map_err(db)
}

/// `key` of 端 `end`'s mark set to `value`.
fn remark(app: &App, end: &str, key: &str, value: Value) -> Result<(), String> {
    // The test of that write failing (a debug build): `HC_TEST_OWNCOLL_CRASH=remark_<key>`.
    if cfg!(debug_assertions) && std::env::var("HC_TEST_OWNCOLL_CRASH").is_ok_and(|v| v == format!("remark_{key}")) {
        return Err("挪端在总账里的那一笔没能补上（测试里让它没有写成）".into());
    }
    app.ledger()
        .conn()
        .execute("UPDATE site_settings SET value = json_set(value, '$.' || ?2, json(?3)) WHERE key = ?1", crate::db::params![mark_key(end), key, value.to_string()])
        .map(drop)
        .map_err(|e| format!("挪端在总账里的那一笔没能补上（{e}）"))
}

/// The mark of a move into a system made for it, before that system is made (no token: no transaction of the move
/// has it): a stop before the move's own mark takes the system out again at the next start (`settle_one`).
fn mark_made(app: &App, end: &str, from: &str, to: &str) -> Result<(), String> {
    let value = json!({ "token": "", "from": from, "to": to, "made": true }).to_string();
    app.ledger()
        .conn()
        .execute("INSERT INTO site_settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", crate::db::params![mark_key(end), value])
        .map(drop)
        .map_err(|e| format!("没有挪：挪之前要在总账里记一笔，没有记成（{e}）。两个系统都和之前一样。"))
}

/// Whether the move of `end`'s own mark (with its token) is in the ledger.
fn move_marked(app: &App, end: &str) -> bool {
    app.ledger()
        .read()
        .query_row("SELECT count(*) FROM site_settings WHERE key = ?1 AND json_extract(value, '$.token') <> ''", [mark_key(end)], |r| r.get::<_, i64>(0))
        .is_ok_and(|n| n > 0)
}

/// `mark_made`'s mark taken away, the move's own (with its token) left for `settle_one`.
fn unmark_made(app: &App, end: &str) {
    let _ = app.ledger().conn().execute("DELETE FROM site_settings WHERE key = ?1 AND json_extract(value, '$.token') = ''", [mark_key(end)]);
}

fn unmark(app: &App, end: &str) {
    if let Err(e) = app.ledger().conn().execute("DELETE FROM site_settings WHERE key = ?1", [mark_key(end)]) {
        eprintln!("挪端“{end}”做完了，它在总账里的记号没能去掉（下次启动会再看一遍，什么都不会改）：{e}");
    }
    hold(app);
}

/// The systems of a move whose mark says their own databases left their places, and which are not back (`apart`, or
/// a back end moved as a file whose source has none at its place), held (`appdata::hold`): neither takes anything
/// from the database at its path, nor writes there (nor makes a new, empty one where the moved file is to come
/// back), until the move is put right and its mark gone. Looked at as the systems open (`open_all`), when a way back
/// was tried, and when a mark goes.
pub(super) fn hold(app: &App) {
    // The marks read and the set made as one: two moves ending at once could otherwise leave the set of the one that
    // read first, a mark the other took away since still in it.
    static HOLDING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = HOLDING.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(marks) = column::<String>(&app.ledger().read(), "SELECT value FROM site_settings WHERE key LIKE 'end\\_move:%' ESCAPE '\\'", vec![]) else { return };
    let away = |m: &Value| {
        let own = crate::appdata::path(&app.data_dir, m["from"].as_str().unwrap_or_default());
        match (m["swapped"].as_bool() == Some(true), m["relocated"].as_bool() == Some(true)) {
            (true, _) => apart(m, &own),
            (false, true) => !own.exists(),
            (false, false) => false,
        }
    };
    let names = marks
        .iter()
        .filter_map(|v| serde_json::from_str::<Value>(v).ok())
        .filter(away)
        .flat_map(|m| ["from", "to"].map(|k| m[k].as_str().unwrap_or_default().to_string()))
        .collect();
    crate::appdata::hold(&app.data_dir, names);
}

/// Whether the file at the source's place `own` is not the one that was there as move `mark` began (`file_id`): the
/// two changed places, or which is which is not known.
fn apart(mark: &Value, own: &std::path::Path) -> bool {
    let now = file_id(own);
    now.is_none() || now != mark["files"][0].as_u64()
}

/// The 端 of a move whose mark names system `name`, on either side: not put right yet (`settle_one`).
pub(super) fn marked_with(app: &App, name: &str) -> Option<String> {
    app.ledger()
        .read()
        .query_row(
            "SELECT substr(key, 10) FROM site_settings WHERE key LIKE 'end\\_move:%' ESCAPE '\\' AND ?1 IN (json_extract(value, '$.from'), json_extract(value, '$.to'))",
            [name],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
}

fn witness(data: &Connection, end: &str, token: &str) -> Result<(), String> {
    data.execute("INSERT INTO site_settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", crate::db::params![witness_key(end), token]).map(drop).map_err(db)
}

/// Whether data.db `data` committed the move whose token is `token`.
fn witnessed(data: &Connection, end: &str, token: &str) -> bool {
    data.query_row("SELECT value FROM site_settings WHERE key = ?1", [witness_key(end)], |r| r.get::<_, String>(0)).optional().ok().flatten().as_deref() == Some(token)
}

/// At start, before any system catches up with its own database (`systems::starting`): each move that stopped
/// between its commits is put right, and its mark taken away.
pub(super) fn settle_moves(app: &App) {
    let marks: Vec<String> = column(&app.ledger().read(), "SELECT substr(key, 10) FROM site_settings WHERE key LIKE 'end\\_move:%' ESCAPE '\\'", vec![]).unwrap_or_default();
    for end in marks {
        settle_one(app, &end, true);
    }
}

/// The move of 端 `end` put right, from its mark. The target's data.db committed it (`witnessed`, read on the writer:
/// a reader has a system whose content is in its own database caught up first, `System::read`, before `ends::settle`
/// could look): it is finished, the source's data.db taken out of what went (`leave`) unless it committed it too, and
/// its own database of the back end's tables that went (`backend::drop_same`). It did not: it is undone, the target's
/// own database of what came (the back end's tables, its file put back where it was), and at the start a system made
/// for it taken out again. Then each side's own database of the tables of collections its data.db does not have
/// (`ends::settle`). Said in the server's log; the mark taken away unless a side could not be put right (`start`: at
/// the next start).
fn settle_one(app: &App, end: &str, start: bool) {
    let value: Option<String> = app.ledger().read().query_row("SELECT value FROM site_settings WHERE key = ?1", [mark_key(end)], |r| r.get(0)).optional().unwrap_or_default();
    let Some(mark) = value.and_then(|v| serde_json::from_str::<Value>(&v).ok()) else { return };
    let token = mark["token"].as_str().unwrap_or_default().to_string();
    let (from, to) = (app.system(mark["from"].as_str().unwrap_or_default()), app.system(mark["to"].as_str().unwrap_or_default()));
    let plan = Plan::from_mark(end, &mark);
    let made_it = to.as_ref().is_some_and(|t| witnessed(&t.conn(), end, &token));
    let mut done = true;
    let mut failed = |sys: &str, e: String| {
        done = false;
        eprintln!("{} 挪端“{end}”停在了一半，系统“{sys}”这边没能理好：{e}", crate::appdata::utc_now());
    };
    let (Some(from), Some(to)) = (from, to) else {
        unmark(app, end);
        return;
    };
    if made_it {
        if let Some(list) = listed(&to, &mark) {
            let _ = std::fs::remove_file(list);
        }
        if !witnessed(&from.conn(), end, &token) {
            match finish(&from, &to, &plan, &token) {
                Ok(()) => eprintln!("{} 挪端“{end}”停在了两个系统的提交之间：系统“{}”那边已经有了，这边（系统“{}”）现在也拿掉了。", crate::appdata::utc_now(), to.name, from.name),
                Err(e) => failed(&from.name, e),
            }
        }
        if mark["copies"].as_bool() == Some(true) {
            let lines = mark["history"]["last"].as_i64().map(|last| i64::MIN..=last);
            if let Err(e) = same_dropped(&from, &to, mark["backend"].as_str(), lines) {
                failed(&from.name, e);
            }
        }
    } else {
        if mark["copies"].as_bool() == Some(true) {
            let h = &mark["history"];
            let lines = h["past"].as_i64().zip(h["last"].as_i64()).map(|(past, last)| past + 1..=past + last);
            if let Err(e) = same_dropped(&to, &from, mark["backend"].as_str(), lines) {
                failed(&to.name, e);
            }
        }
        // The files it copied, named in a list (`copy_uploads`); a mark of an earlier version names each one.
        match listed(&to, &mark) {
            Some(list) => unmade(&to, &list),
            None => mark["uploads"].as_array().into_iter().flatten().filter_map(Value::as_str).for_each(|f| drop(std::fs::remove_file(f))),
        }
        // Their own databases changed places: back, unless they are where they were. Which file is where is known
        // from the file system's numbers the mark kept (`file_id`), not from what either holds: another program may
        // have written to either since the stop, at its path, whatever is there now. Their logs written into them
        // first. At a start only (the move's own way back is `carry_over`'s); until they are back, nothing more is
        // done to either. Where the source's place holds neither of the two, which is which is not known: both stay
        // as they are, the mark too, and nothing of either is taken away.
        if plan.swapped {
            let (own, theirs) = (crate::appdata::path(&from.home, &from.name), crate::appdata::path(&to.home, &to.name));
            let was = |i: usize| mark["files"][i].as_u64();
            let now = (file_id(&own), file_id(&theirs));
            if apart(&mark, &own) {
                let back = match (start, now.0.is_some() && now == (was(1), was(0))) {
                    (true, true) => swapped_back(&theirs, &own),
                    (false, true) => Err("两个系统自己的数据库还换着位置，下次启动换回来".to_string()),
                    (_, false) => Err(format!(
                        "说不准两个系统自己的数据库换没换位置：{} 已经不是挪的时候留在那里的文件（别的程序换过它）。两边都原样留着，什么都没有拿掉：看清系统“{}”自己的数据库是哪个文件，放回 {}，再重启",
                        own.display(),
                        from.name,
                        own.display()
                    )),
                };
                // Back: what is left of putting it right takes nothing from either. Not: both held.
                hold(app);
                if let Err(e) = back {
                    failed(&from.name, e);
                    return;
                }
            }
        }
        if start && mark["relocated"].as_bool() == Some(true) {
            let (own, theirs) = (crate::appdata::path(&from.home, &from.name), crate::appdata::path(&to.home, &to.name));
            if theirs.exists() && !own.exists() {
                if let Err(e) = crate::appdata::relocate(&theirs, &own) {
                    failed(&from.name, e);
                }
                hold(app);
            }
        }
    }
    let names = plan.collections.clone();
    for sys in [&to, &from] {
        match crate::owncoll::moved::ends::settle(&sys.conn(), &names) {
            Ok((gone, kept)) => {
                if !gone.is_empty() {
                    eprintln!("{} 挪端“{end}”停在了一半：系统“{}”自己数据库里的 {} 表已经拿掉，那边和它的数据又对上了。", crate::appdata::utc_now(), sys.name, gone.join("、"));
                }
                if !kept.is_empty() {
                    eprintln!("{} 挪端“{end}”停在了一半：系统“{}”这边已经没有 {} 这个集合，可它自己数据库里的那张表之后别的程序又写过，没有拿掉：留成了系统自己的一张表，harness 不再把它当内容。", crate::appdata::utc_now(), sys.name, kept.join("、"));
                }
            }
            Err(e) => failed(&sys.name, e),
        }
        sys.cache.clear();
        sys.fns.clear();
    }
    if !done {
        return;
    }
    unmark(app, end);
    if !made_it && start && mark["made"].as_bool() == Some(true) {
        if let Err(e) = take_out(app, &to.name, to.clone()) {
            eprintln!("{} 挪端“{end}”撤回了，为它新建的系统“{}”没能去掉：{e}", crate::appdata::utc_now(), to.name);
        }
    }
}

/// The source's half of a move the target's data.db committed, on system `from`'s data.db: what `leave` takes out,
/// witnessed; its accounts' files after, as `to` lists them (`members_gone`).
fn finish(from: &System, to: &System, plan: &Plan, token: &str) -> Result<(), String> {
    {
        let conn = from.conn();
        let tx = conn.unchecked_transaction().map_err(db)?;
        leave(&tx, None, plan)?;
        if plan.swapped {
            put_settings(&tx, &plan.fresh)?;
        }
        witness(&tx, &plan.end, token)?;
        tx.commit().map_err(db)?;
        crate::site::forget_checks(&conn);
    }
    // Its writer let go first: reading `to` may take `to`'s (`System::read`), and writers are taken in one order.
    members_gone(from, to, &plan.end);
    Ok(())
}

/// What system `sys`'s own database has of the back end that went that `other`'s has too, as it is there, taken out
/// of `sys`'s (`backend::drop_same`); all of it kept, said in the server's log, when its tables' rows are not as the
/// move copied them (`copied`, the mark's `backend::fingerprint`): another program wrote there after the stop.
fn same_dropped(sys: &System, other: &System, copied: Option<&str>, history: Option<std::ops::RangeInclusive<i64>>) -> Result<(), String> {
    let opened = |s: &System| -> Result<Option<(Connection, Vec<String>)>, String> {
        let Some(file) = crate::appdata::file(&s.home, &s.name).filter(|f| f.exists()) else { return Ok(None) };
        let c = Connection::open(&file).map_err(db)?;
        // On the writer: a reader would have the system caught up first (`System::read`).
        let content = match crate::owncoll::moved::is_moved(&s.conn())? && c.tables().map_err(db)?.iter().any(|t| t == "_collections") {
            true => column::<String>(&c, "SELECT name FROM _collections", vec![])?.into_iter().chain(["_collections".to_string()]).collect(),
            false => vec![],
        };
        Ok(Some((c, content)))
    };
    let (Some((c, mine)), Some((o, theirs))) = (opened(sys)?, opened(other)?) else { return Ok(()) };
    let tx = c.unchecked_transaction().map_err(db)?;
    match backend::drop_same(&tx, &mine, &o, &theirs, copied, history)? {
        Ok(gone) if !gone.is_empty() => eprintln!("{} 系统“{}”自己数据库里后端的 {} 已经拿掉，它们在系统“{}”那边。", crate::appdata::utc_now(), sys.name, gone.join("、"), other.name),
        Ok(_) => {}
        Err(changed) => eprintln!(
            "{} 系统“{}”自己数据库里后端的表 {} 停下以后别的程序又写过，和挪端复制时不一样了：后端在这边的一份整个留着，没有拿掉（系统“{}”那边也有一份）；要哪一份，看过再在不要的那边写迁移去掉。",
            crate::appdata::utc_now(),
            sys.name,
            changed.join("、"),
            other.name
        ),
    }
    tx.commit().map_err(db)
}

/// What `copy_rows` passes each row through: the columns, and the row's cells to change.
type Fix<'a> = dyn FnMut(&[String], &mut [Cell]) -> Result<(), String> + 'a;

/// The rows of `table` in `from` that `cond` picks, written into `to` in the columns both have (without `id` but
/// for `keep_id`), each passed through `fix` first (its failure, the copy's). Returns how many.
fn copy_rows(from: &Connection, to: &Connection, table: &str, cond: &str, args: Vec<Cell>, keep_id: bool, fix: &mut Fix) -> Result<usize, String> {
    let theirs = from.columns(table).map_err(db)?;
    let cols: Vec<String> = to.columns(table).map_err(db)?.into_iter().filter(|c| c != "rowid" && (keep_id || c != "id") && theirs.contains(c)).collect();
    let names = cols.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    let marks = format!("({})", (1..=cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", "));
    let mut insert = to.prepare(&format!("INSERT INTO {table}({names}) VALUES {marks}")).map_err(|e| format!("写入 {table} 失败：{e}"))?;
    // A piece at a time (`backend::each_row`): an 端's rows are never in memory whole.
    let mut n = 0;
    backend::each_row(from, table, &names, cond, &args, &mut |_, mut row| {
        fix(&cols, &mut row)?;
        n += 1;
        insert.execute(row).map(drop).map_err(|e| format!("写入 {table} 失败：{e}"))
    })
    .map_err(|e| match e.starts_with("写入") {
        true => e,
        false => format!("读取 {table} 失败：{e}"),
    })?;
    Ok(n)
}

/// The number release `id` of `from` has in `to`: made there as it was (who, why, when) the first time a moved version
/// names it, and kept in `renumbered` (its table `m`: the number there of each one made).
fn renumber(from: &Connection, to: &Connection, renumbered: &Connection, id: i64) -> Result<i64, String> {
    if let Some(n) = renumbered.query_row("SELECT new FROM m WHERE old = ?1", [id], |r| r.get(0)).optional().map_err(db)? {
        return Ok(n);
    }
    let (actor, note, at): (String, String, String) = from.query_row("SELECT actor, note, created_at FROM releases WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(db)?;
    let n: i64 = to.query_row("INSERT INTO releases(actor, note, created_at) VALUES (?1, ?2, ?3) RETURNING id", crate::db::params![actor, note, at], |r| r.get(0)).map_err(db)?;
    renumbered.execute("INSERT INTO m(old, new) VALUES (?1, ?2)", [id, n]).map_err(db)?;
    Ok(n)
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

/// The bytes the site files that go are stored by, in any of their versions and hand edits too (what names them,
/// as `blobs::NAMERS` reads it), put into `target` (`put_blobs`): read a piece at a time (`backend::each_row`) and
/// put `MOST` at a time, never all named at once. One named twice is put twice; the second finds it there whole.
fn each_blob(from: &System, target: &System, s: &Connection, plan: &Plan) -> Result<(), String> {
    const MOST: usize = 4096;
    let mut batch: BTreeMap<crate::site::BlobHash, u64> = BTreeMap::new();
    let mut take = |_: &[Cell], row: Vec<Cell>| -> Result<(), String> {
        for cell in row {
            if let Cell::Text(t) = cell {
                let found: Vec<String> = if t.starts_with('[') { serde_json::from_str(&t).unwrap_or_default() } else { vec![t] };
                for b in found.iter().filter_map(|j| serde_json::from_str::<crate::site::Blob>(j).ok()) {
                    batch.insert(b.blob, b.size);
                }
            }
        }
        if batch.len() >= MOST {
            put_blobs(from, target, &std::mem::take(&mut batch))?;
        }
        Ok(())
    };
    let named = |c: &str| format!("CASE WHEN octet_length({c}) < 4096 AND {c} LIKE '{{%' THEN {c} END");
    let mut fargs = vec![];
    let files = in_folders(&plan.folders, &mut fargs);
    backend::each_row(s, "site_files", &format!("{}, {}", named("published"), named("draft")), &files, &fargs, &mut take)?;
    backend::each_row(s, "versions", &format!("{}, {}", named("doc"), named("prev")), &of_files(&files), &fargs, &mut take)?;
    let edits = format!(
        "(SELECT json_group_array(d.value) FROM json_each(CASE WHEN json_valid(states) THEN states ELSE '[]' END) s,
           json_each(json_array(s.value ->> '$.draft', s.value ->> '$.left[0]')) d
         WHERE s.value ->> '$.target' LIKE 'file:%' AND octet_length(d.value) < 4096 AND d.value LIKE '{{%'
           AND EXISTS (SELECT 1 FROM site_files f WHERE f.path = substr(s.value ->> '$.target', 6) AND {files}))"
    );
    backend::each_row(s, "hand_edits", &edits, "1", &fargs, &mut take)?;
    put_blobs(from, target, &batch)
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
/// folder, and the bytes moved site files are stored by (`site-files`, `each_blob`) again: those named since they
/// were put in before the writers, and the rest found there whole (only made new).
/// Returns how many uploads it copied, each named in `list` first (taken out again by `unmade` if the move fails).
fn copy_uploads(from: &System, target: &System, s: &Connection, plan: &Plan, list: &Path) -> Result<usize, String> {
    let old = from.upload_url();
    let mut out = std::fs::File::create(list).map_err(|e| format!("复制的文件的清单写不了：{e}"))?;
    let mut copied = 0;
    // Each file copied when it is found, not gathered first: one found again is there already and is left. Named in
    // the list before it is there, so a stop in the middle of a copy leaves nothing the list does not name.
    let mut copy = |name: &str| -> Result<(), String> {
        let (src, dst) = (from.uploads().join(name), target.uploads().join(name));
        if !src.is_file() || dst.exists() {
            return Ok(());
        }
        writeln!(out, "{name}").map_err(|e| format!("复制的文件的清单写不了：{e}"))?;
        dst.parent().map_or(Ok(()), crate::store::private_dir).and_then(|_| std::fs::copy(&src, &dst).map(drop)).map_err(|e| format!("复制上传的文件 {name} 失败：{e}"))?;
        copied += 1;
        Ok(())
    };
    let mut named = |text: &str| -> Result<(), String> {
        for (at, _) in text.match_indices(old.as_str()) {
            let rest = &text[at + old.len()..];
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '/')).unwrap_or(rest.len());
            let name = &rest[..end];
            if !name.starts_with('~') && !name.contains("..") && !name.is_empty() {
                copy(name)?;
            }
        }
        Ok(())
    };
    // The records a piece at a time (`backend::each_row`): never all their text at once.
    let mut args = vec![];
    let coll = within(&plan.collections, &mut args);
    backend::each_row(s, "records", "published, draft", &format!("collection IN ({coll})"), &args, &mut |_, texts| {
        for t in &texts {
            if let Cell::Text(t) = t {
                named(t)?;
            }
        }
        Ok(())
    })?;
    // The site files' texts and their history's the same way. A binary file's bytes are not text (`each_blob`).
    let mut text_of = |_: &[Cell], row: Vec<Cell>| {
        if let [Cell::Text(path), texts @ ..] = row.as_slice() {
            for t in texts.iter().filter(|_| !crate::site::is_binary(path)) {
                if let Cell::Text(t) = t {
                    named(t)?;
                }
            }
        }
        Ok(())
    };
    let mut fargs = vec![];
    let files = in_folders(&plan.folders, &mut fargs);
    backend::each_row(s, "site_files", "path, published, draft", &files, &fargs, &mut text_of)?;
    backend::each_row(s, "versions", "substr(target, 6), doc, prev", &of_files(&files), &fargs, &mut text_of)?;
    // Its accounts' files (`media::MEMBER_DIR`) the same way.
    backend::each_row(s, "member_files", "name", MEMBERS, &[Cell::Text(plan.end.clone())], &mut |_, row| match row.as_slice() {
        [Cell::Text(n)] => copy(&format!("{}/{n}", crate::media::MEMBER_DIR)),
        _ => Ok(()),
    })?;
    // Named since they were put in before the writers (`carry_over`).
    each_blob(from, target, s, plan)?;
    Ok(copied)
}

/// The files a move copied into system `to`, named in `list` (`copy_uploads`), taken out of it again; the list too.
fn unmade(to: &System, list: &Path) {
    if let Ok(f) = std::fs::File::open(list) {
        for name in std::io::BufReader::new(f).lines().map_while(Result::ok) {
            if !name.is_empty() && !name.contains("..") {
                let _ = std::fs::remove_file(to.uploads().join(name));
            }
        }
    }
    let _ = std::fs::remove_file(list);
}

/// The files of `member_files` that are 端 `?1`'s accounts'.
const MEMBERS: &str = "member_id IN (SELECT id FROM members WHERE surface = ?1)";

/// The files of 端 `end`'s accounts (`media::MEMBER_DIR`) system `to` has, taken out of system `from`'s: they went
/// with them. A piece at a time, as they are listed there; with no writer held. Not done: said in the server's log,
/// the files left in `from`.
fn members_gone(from: &System, to: &System, end: &str) {
    let gone = backend::each_row(&to.read(), "member_files", "name", MEMBERS, &[Cell::Text(end.into())], &mut |_, row| {
        if let [Cell::Text(n)] = row.as_slice() {
            let _ = std::fs::remove_file(from.uploads().join(crate::media::MEMBER_DIR).join(n));
        }
        Ok(())
    });
    if let Err(e) = gone {
        eprintln!("{} 端“{end}”挪进了系统“{}”，它的会员的文件在系统“{}”那边还留着一份：{e}", crate::appdata::utc_now(), to.name, from.name);
    }
}

/// The list of files a move copied into system `to` (`copy_uploads`), as its mark names it: a file of `to`'s folder.
/// None for a mark of an earlier version, which names each file.
fn listed(to: &System, mark: &Value) -> Option<std::path::PathBuf> {
    Path::new(mark["uploads"].as_str()?).file_name().map(|n| to.dir.join(n))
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

/// Moves what `part` takes of the drafted option `key` from `s` to `t` (none: only taken out of `s`), live and
/// drafted alike.
fn move_option(s: &Connection, t: Option<&Connection>, key: &str, part: Part<'_>, put: fn(Value, &Value) -> Value) -> Result<(), String> {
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
    if let Some(t) = t {
        put_option(t, key, &row(t)?, &live_out, &now_out, put)?;
    }
    let (new_p, new_d) = (live.map(|(k, _)| k), drafted.map(|(k, _)| k));
    s.execute("UPDATE options SET published = ?2, draft = ?3 WHERE key = ?1", crate::db::params![key, text(&new_p), text(&new_d)]).map_err(db)?;
    Ok(())
}

/// What goes of option `key` (`live_out`, `now_out`: its live and drafted part) put into `t`'s, whose row is `there`.
fn put_option(t: &Connection, key: &str, there: &Option<OptionRow>, live_out: &Option<Value>, now_out: &Option<Value>, put: fn(Value, &Value) -> Value) -> Result<(), String> {
    let text = |v: &Option<Value>| v.as_ref().map(Value::to_string);
    let (tp, td, _) = there.clone().unwrap_or((None, None, false));
    let new_tp = match &live_out {
        Some(o) => Some(put(tp.clone().unwrap_or(Value::Null), o)),
        None => tp.clone(),
    };
    let new_td = if td.is_some() || now_out != live_out { now_out.as_ref().map(|o| put(td.clone().or(tp.clone()).unwrap_or(Value::Null), o)).or(td.clone()) } else { None };
    t.execute(
        "INSERT INTO options(key, published, draft) VALUES (?1, ?2, ?3) ON CONFLICT(key) DO UPDATE SET published = excluded.published, draft = excluded.draft",
        crate::db::params![key, text(&new_tp), text(&new_td)],
    )
    .map(drop)
    .map_err(db)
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
