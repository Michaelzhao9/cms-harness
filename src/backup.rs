//! Backups. A whole one is the environment: the ledger (`ledger.db`), every system's database
//! (`systems/<name>/data.db`, a SQLite file) and uploads (system `site`'s under `uploads/`, another's under
//! `systems/<name>/uploads/`), and `backup.json` saying when and from what. One system's backup is its database and
//! its uploads alone, without the ledger. The same on both engines, so a backup made on one restores into the
//! other: SQLite writes a consistent copy of itself (`VACUUM INTO`), Postgres is copied into a new SQLite file
//! (`convert`). A backup from before systems (`harness.db`, everything in one database) restores too, as system
//! `site` and the ledger: its ledger is taken out as an environment's is at its first start of this version
//! (`store::convert_old`). Restoring checks the archive first, keeps a backup of what it replaces under
//! `<data>/backups/`, then puts the databases in: SQLite swaps the files, Postgres takes its rows in one
//! transaction.

use crate::db::{Connection, Engine};
use crate::systems::SITE;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where the ledger is in an archive, and the one database of an archive from before systems.
const LEDGER: &str = "ledger.db";
const OLD: &str = "harness.db";

/// Where system `name`'s database is in an archive.
fn db_entry(name: &str) -> String {
    format!("systems/{name}/data.db")
}

/// Where system `name`'s uploads are in an archive: `site`'s where they always were.
fn uploads_entry(name: &str) -> String {
    if name == SITE { "uploads/".into() } else { format!("systems/{name}/uploads/") }
}

/// The largest archive a restore reads, and the most it may unpack to.
pub const MAX_ARCHIVE: usize = 1 << 30;
const MAX_UNPACKED: u64 = 8 << 30;

/// One system as an archive holds it.
pub struct Part<'a> {
    pub name: &'a str,
    pub title: &'a str,
    pub conn: &'a Connection,
    pub uploads: PathBuf,
}

/// Writes an archive to `out`: the `ledger` when there is one (a whole backup), and each of `parts`.
pub fn write(ledger: Option<&Connection>, parts: &[Part], data_dir: &Path, out: impl Write + Seek) -> Result<(), String> {
    let mut dbs: Vec<(String, PathBuf)> = vec![];
    let result = (|| {
        if let Some(l) = ledger {
            dbs.push((LEDGER.into(), data_dir.join(format!(".backup-{}.db", rand_suffix()))));
            save_db(l, &dbs[0].1)?;
        }
        for p in parts {
            let tmp = data_dir.join(format!(".backup-{}.db", rand_suffix()));
            dbs.push((db_entry(p.name), tmp.clone()));
            save_db(p.conn, &tmp)?;
        }
        let uploads: Vec<(String, PathBuf)> = parts.iter().map(|p| (uploads_entry(p.name), p.uploads.clone())).collect();
        let systems: Vec<serde_json::Value> = parts.iter().map(|p| serde_json::json!({ "name": p.name, "title": p.title })).collect();
        write_zip(&dbs, 2, &uploads, systems, out)
    })();
    for (_, tmp) in &dbs {
        remove_db(tmp);
    }
    result
}

/// The whole backup of an environment that is its `ledger` and system `site` alone, its uploads under
/// `data_dir/uploads`.
pub fn export(ledger: &Connection, site: &Connection, data_dir: &Path, out: impl Write + Seek) -> Result<(), String> {
    write(Some(ledger), &[Part { name: SITE, title: SITE, conn: site, uploads: data_dir.join("uploads") }], data_dir, out)
}

/// The backup taken before an environment from before systems is converted (`store::convert_old`): its one
/// database whole, as `harness.db`, and the uploads, as the older version wrote and restores a backup. Kept as
/// `<data>/backups/before-systems-<time>.zip`; returns where.
pub fn save_old(conn: &Connection, data_dir: &Path) -> Result<PathBuf, String> {
    let dir = data_dir.join("backups");
    crate::store::private_dir(&dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
    let path = dir.join(format!("before-systems-{}.zip", chrono_now().replace(':', "-")));
    let tmp = data_dir.join(format!(".backup-{}.db", rand_suffix()));
    let copied = match conn.engine() {
        Engine::Sqlite => save_db(conn, &tmp),
        // Both kinds of tables in the one SQLite file, as the older version has them.
        Engine::Postgres => (|| {
            remove_db(&tmp);
            crate::store::private_file(&tmp).map_err(|e| e.to_string())?;
            let fail = |e: anyhow::Error| e.to_string();
            let copy = crate::store::setup(crate::store::setup_ledger(Connection::open(&tmp).map_err(|e| e.to_string())?).map_err(fail)?).map_err(fail)?;
            crate::convert::copy_all(conn, &copy, false)?;
            crate::convert::copy_tables(conn, &copy, &crate::convert::ledger_only().collect::<Vec<_>>())?;
            copy.checkpoint().map_err(|e| e.to_string())
        })()
        .map_err(|e| format!("复制数据库失败：{e}")),
    };
    let written = copied.and_then(|()| {
        let file = crate::store::private_file(&path).map_err(|e| format!("写备份失败：{e}"))?;
        write_zip(&[(OLD.into(), tmp.clone())], 1, &[("uploads/".into(), data_dir.join("uploads"))], vec![], file)
    });
    remove_db(&tmp);
    if written.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    written.map(|()| path)
}

/// An archive written to `<data>/backups/<name>-<time>.zip`; returns where. Nothing is left of one that failed.
fn kept(data_dir: &Path, name: &str, write: impl FnOnce(std::fs::File) -> Result<(), String>) -> Result<PathBuf, String> {
    let dir = data_dir.join("backups");
    crate::store::private_dir(&dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
    let path = dir.join(format!("{name}-{}.zip", chrono_now().replace(':', "-")));
    let file = crate::store::private_file(&path).map_err(|e| format!("写备份失败：{e}"))?;
    let written = write(file);
    if written.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    written.map(|()| path)
}

/// One system alone, kept as `<data>/backups/system-<name>-<time>.zip` before it is deleted or moved to another
/// engine (`systems::delete`, `systems::convert`); returns where. It restores alone (`restore_system_live`).
pub fn save_system(app: &crate::App, system: &crate::System) -> Result<PathBuf, String> {
    kept(&app.data_dir, &format!("system-{}", system.name), |file| write_live(app, &[system], false, file))
}

/// Writes everything `conn` holds to `to` as one SQLite file, replacing what is there: the database of a backup,
/// and the copy kept before a switch of version or rehearsed on (`rehearse`).
pub fn save_db(conn: &Connection, to: &Path) -> Result<(), String> {
    remove_db(to);
    // The copy is everything the database holds: the empty file made here, the owner's alone, is what gets filled.
    crate::store::private_file(to).map_err(|e| format!("复制数据库失败：{e}"))?;
    let copied = match conn.engine() {
        Engine::Sqlite => conn.execute("VACUUM INTO ?1", [&*to.to_string_lossy()]).map(drop).map_err(|e| e.to_string()),
        // No file to copy: every row goes into a new SQLite database, closed with its log folded in.
        Engine::Postgres => crate::store::open(&to.to_string_lossy()).map_err(|e| e.to_string()).and_then(|copy| {
            crate::convert::copy_all(conn, &copy, false)?;
            copy.checkpoint().map_err(|e| e.to_string())
        }),
    };
    copied.map_err(|e| format!("复制数据库失败：{e}"))
}

/// The whole backup of a running server, on connections of its own as the command line has, so no writer is held
/// while the databases are copied and zipped: SQLite copies one state of the file while the writer goes on
/// writing, and on Postgres a reader's transaction sees one state of the database. A database in memory has the
/// writer alone.
pub fn export_live(app: &crate::App, out: impl Write + Seek) -> Result<(), String> {
    let systems = app.systems();
    write_live(app, &systems.iter().map(|s| &**s).collect::<Vec<_>>(), true, out)
}

/// One system's backup, of a running server, as `export_live` makes the whole one.
pub fn export_system(app: &crate::App, system: &crate::System, out: impl Write + Seek) -> Result<(), String> {
    write_live(app, &[system], false, out)
}

fn write_live(app: &crate::App, systems: &[&crate::System], with_ledger: bool, out: impl Write + Seek) -> Result<(), String> {
    let fail = |e: crate::db::Error| format!("复制数据库失败：{e}");
    // Read before any writer is held: in memory, the ledger's reader is its writer.
    let titles = crate::systems::titles(&app.ledger().read());
    let owned: Vec<Option<Connection>> = systems.iter().map(|s| own(s)).collect::<crate::db::Result<_>>().map_err(fail)?;
    let held: Vec<Option<crate::Writer>> = systems.iter().zip(&owned).map(|(s, o)| o.is_none().then(|| s.conn())).collect();
    let ledger_own = if with_ledger { own(app.ledger()).map_err(fail)? } else { None };
    // The systems' writers first, then the ledger's (`App::ledger`).
    let ledger_held = (with_ledger && ledger_own.is_none()).then(|| app.ledger().conn());
    let parts: Vec<Part> = systems
        .iter()
        .zip(owned.iter().zip(&held))
        .map(|(s, (o, h))| Part {
            name: &s.name,
            title: titles.iter().find(|(n, _)| *n == s.name).map_or(s.name.as_str(), |(_, t)| t.as_str()),
            conn: o.as_ref().unwrap_or_else(|| h.as_deref().expect("held when not owned")),
            uploads: s.uploads(),
        })
        .collect();
    write(ledger_own.as_ref().or(ledger_held.as_deref()), &parts, &app.data_dir, out)
}

/// A connection of its own to `system`'s database; `None` where it has none to be had (in memory).
fn own(system: &crate::System) -> crate::db::Result<Option<Connection>> {
    let (path, more) = {
        let conn = system.read();
        (conn.path().map(String::from), conn.readers())
    };
    match (path.as_deref(), more) {
        (Some(""), _) | (None, None) => Ok(None),
        // A reader cannot copy a SQLite file: `VACUUM INTO` counts as a write.
        (Some(path), _) => Connection::open(path).map(Some),
        (None, Some(open)) => open().map(Some),
    }
}

/// The archive: `backup.json` (`format` 1 is one database as `harness.db`, 2 the ledger and the systems, with the
/// systems' names and titles), the databases under their names, then the uploads, each folder under its name.
fn write_zip(dbs: &[(String, PathBuf)], format: u32, uploads: &[(String, PathBuf)], systems: Vec<serde_json::Value>, out: impl Write + Seek) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("写备份失败：{e}");
    let mut zip = zip::ZipWriter::new(out);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(true);
    let manifest = serde_json::json!({ "format": format, "app": "cms-harness", "version": env!("CARGO_PKG_VERSION"),
        "created_at": chrono_now(), "whole": dbs.iter().any(|(n, _)| n == LEDGER || n == OLD), "systems": systems });
    zip.start_file("backup.json", opts).map_err(|e| fail(&e))?;
    zip.write_all(serde_json::to_string_pretty(&manifest).unwrap_or_default().as_bytes()).map_err(|e| fail(&e))?;
    for (name, db) in dbs {
        zip.start_file(name.as_str(), opts).map_err(|e| fail(&e))?;
        std::io::copy(&mut std::fs::File::open(db).map_err(|e| fail(&e))?, &mut zip).map_err(|e| fail(&e))?;
    }
    // Uploads are already compressed images and PDFs: stored as they are.
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
    for (at, uploads) in uploads {
        // The site's files, then members' own (`m/`).
        for (dir, under) in [(uploads.to_path_buf(), String::new()), (uploads.join(crate::media::MEMBER_DIR), format!("{}/", crate::media::MEMBER_DIR))] {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            let mut names: Vec<String> = entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| upload_name_ok(n)).collect();
            names.sort();
            for name in names {
                zip.start_file(format!("{at}{under}{name}"), stored).map_err(|e| fail(&e))?;
                std::io::copy(&mut std::fs::File::open(dir.join(&name)).map_err(|e| fail(&e))?, &mut zip).map_err(|e| fail(&e))?;
            }
        }
    }
    zip.finish().map_err(|e| fail(&e))?;
    Ok(())
}

/// Names the media store gives files: hex, a dot, a short extension. Anything else is not ours.
fn upload_name_ok(name: &str) -> bool {
    let Some((stem, ext)) = name.split_once('.') else { return false };
    !stem.is_empty() && stem.len() <= 64 && stem.bytes().all(|b| b.is_ascii_hexdigit()) && (1..=5).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// An upload's name in an archive, under `uploads/`: the site's own, or a member's under `m/`.
fn kept_name(name: &str) -> bool {
    upload_name_ok(name) || name.strip_prefix(&format!("{}/", crate::media::MEMBER_DIR)).is_some_and(upload_name_ok)
}

fn rand_suffix() -> String {
    format!("{:016x}", rand::random::<u64>())
}

/// Now as `YYYY-MM-DDTHH:MM:SSZ`, from SQLite so no date crate is needed.
fn chrono_now() -> String {
    Connection::open_in_memory()
        .and_then(|c| c.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now')", [], |r| r.get(0)))
        .unwrap_or_default()
}

/// A checked archive, unpacked next to the databases: the ledger (of a whole backup) and each system's database
/// to put in, by name, with the title the archive gives it.
pub struct Unpacked {
    ledger: Option<PathBuf>,
    systems: Vec<(String, String, PathBuf)>,
}

impl Unpacked {
    fn remove(&self) {
        self.ledger.iter().chain(self.systems.iter().map(|(_, _, f)| f)).for_each(|f| remove_db(f));
    }
}

/// A system's name as an archive has it: `site`, or one a system may have.
fn system_named(name: &str) -> bool {
    name == SITE || crate::systems::check_name(name).is_ok()
}

/// What an entry of an archive is: (a database, of which system: `None` the ledger), else (an upload, of which
/// system, its name under that system's uploads). `None`: nothing of ours.
#[allow(clippy::type_complexity)]
fn entry(name: &str) -> Option<(Option<Option<String>>, Option<(String, String)>)> {
    if name == LEDGER {
        return Some((Some(None), None));
    }
    if name == OLD {
        return Some((Some(Some(SITE.into())), None));
    }
    if ["backup.json", "uploads/", "systems/"].contains(&name) {
        return Some((None, None));
    }
    if let Some(u) = name.strip_prefix("uploads/") {
        return kept_name(u).then(|| (None, Some((SITE.into(), u.to_string()))));
    }
    let rest = name.strip_prefix("systems/")?;
    let (sys, rest) = rest.split_once('/')?;
    if !system_named(sys) {
        return None;
    }
    match rest {
        "" | "uploads/" => Some((None, None)),
        "data.db" => Some((Some(Some(sys.into())), None)),
        _ => rest.strip_prefix("uploads/").filter(|u| kept_name(u) && sys != SITE).map(|u| (None, Some((sys.into(), u.to_string())))),
    }
}

/// Where system `name`'s uploads go in `data_dir`.
fn uploads_of(data_dir: &Path, name: &str) -> PathBuf {
    if name == SITE { data_dir.join("uploads") } else { data_dir.join("systems").join(name).join("uploads") }
}

/// Checks `bytes` and unpacks it: the databases to temporary files beside where they go in `data_dir` (each opened
/// once, so each is a working one, and a ledger has at least one builder), uploads into each system's uploads
/// (they are named by content, so existing files are never overwritten with something else). `only`: of that
/// system alone, out of a backup of one system or of the whole; else the whole, which a backup of one system is
/// not.
pub fn unpack(bytes: &[u8], data_dir: &Path, only: Option<&str>) -> Result<Unpacked, String> {
    let bad = |e: &dyn std::fmt::Display| format!("备份文件读不出来：{e}。请选择 CMS Harness 导出的 zip 备份。");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| bad(&e))?;
    let mut total = 0u64;
    // (entry, of which system: `None` the ledger)
    let mut dbs: Vec<(String, Option<String>)> = vec![];
    let mut upload_names: Vec<(String, String, String)> = vec![];
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(|e| bad(&e))?;
        total = total.saturating_add(f.size());
        let name = f.name().map_err(|e| bad(&e))?.to_string();
        let Some((db, upload)) = entry(&name) else {
            return Err(format!("备份里有不认识的文件“{name}”：这不是 CMS Harness 导出的备份。"));
        };
        if let Some(of) = db {
            dbs.push((name.clone(), of));
        }
        if let Some((sys, u)) = upload {
            upload_names.push((name.clone(), sys, u));
        }
    }
    let old = dbs.iter().any(|(n, _)| n == OLD);
    let has = |sys: &str| dbs.iter().any(|(_, of)| of.as_deref() == Some(sys));
    match only {
        None if !old && !dbs.iter().any(|(_, of)| of.is_none()) && dbs.iter().any(|(_, of)| of.is_some()) => {
            return Err("这是一个系统的备份，不是整个环境的：要恢复它，到那个系统的设置里用「只恢复这个系统」。".into())
        }
        None if !old && !(dbs.iter().any(|(_, of)| of.is_none()) && has(SITE)) => {
            return Err("备份里没有数据库（ledger.db 和 systems/site/data.db，或者更早版本的 harness.db）：这不是 CMS Harness 导出的备份。".into())
        }
        Some(sys) if !has(sys) => return Err(format!("备份里没有系统“{sys}”的数据库。")),
        _ => {}
    }
    if total > MAX_UNPACKED {
        return Err("备份解压后太大：最多 8 GB。".into());
    }
    let titles: Vec<(String, String)> = zip
        .by_name("backup.json")
        .ok()
        .and_then(|mut f| {
            let mut text = String::new();
            f.read_to_string(&mut text).ok()?;
            serde_json::from_str::<serde_json::Value>(&text).ok()
        })
        .and_then(|m| m["systems"].as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s["name"].as_str()?.to_string(), s["title"].as_str()?.to_string())))
        .collect();
    let suffix = format!("restore-{}.db", rand_suffix());
    let wanted = |of: &Option<String>| match (only, of) {
        (None, _) => true,
        (Some(sys), Some(of)) => sys == of,
        (Some(_), None) => false,
    };
    let mut unpacked = Unpacked { ledger: None, systems: vec![] };
    for (_, of) in dbs.iter().filter(|(_, of)| wanted(of)) {
        match of {
            None => unpacked.ledger = Some(crate::store::ledger_file(data_dir).with_extension(&suffix)),
            Some(sys) => {
                let file = crate::store::system_file(data_dir, sys);
                if let Err(e) = crate::store::private_dir(file.parent().unwrap_or(data_dir)) {
                    unpacked.remove();
                    return Err(format!("创建数据目录失败：{e}"));
                }
                let title = titles.iter().find(|(n, _)| n == sys).map_or_else(|| sys.clone(), |(_, t)| t.clone());
                unpacked.systems.push((sys.clone(), title, file.with_extension(&suffix)));
            }
        }
    }
    // From before systems, the one database is the ledger too.
    if old && only.is_none() {
        unpacked.ledger = Some(crate::store::ledger_file(data_dir).with_extension(&suffix));
    }
    let write = |zip: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>, name: &str, to: &Path| -> Result<(), String> {
        let mut f = zip.by_name(name).map_err(|e| bad(&e))?;
        let mut out = crate::store::private_file(to).map_err(|e| format!("写入“{}”失败：{e}", to.display()))?;
        // `take` bounds what a lying header could unpack to.
        std::io::copy(&mut (&mut f).take(MAX_UNPACKED), &mut out).map_err(|e| bad(&e))?;
        Ok(())
    };
    let checked = (|| -> Result<(), String> {
        let unreadable = |e: &dyn std::fmt::Display| format!("备份里的数据库打不开：{e}");
        for (sys, _, to) in &unpacked.systems {
            if old {
                // One database from before systems: the ledger is made from it, then taken out of it.
                write(&mut zip, OLD, to)?;
                let conn = crate::store::setup(crate::store::setup_ledger(crate::store::connect(&to.to_string_lossy()).map_err(|e| unreadable(&e))?).map_err(|e| unreadable(&e))?).map_err(|e| unreadable(&e))?;
                if let Some(ledger) = &unpacked.ledger {
                    crate::store::write_ledger(&conn, ledger)?;
                }
                crate::store::take_ledger_out(&conn)?;
                conn.checkpoint().map_err(|e| e.to_string())?;
            } else {
                write(&mut zip, &db_entry(sys), to)?;
            }
        }
        if let Some(ledger) = &unpacked.ledger {
            if !old {
                write(&mut zip, LEDGER, ledger)?;
            }
            let ledger = crate::store::open_ledger(&ledger.to_string_lossy()).map_err(|e| unreadable(&e))?;
            let builders: i64 = ledger.query_row("SELECT count(*) FROM admins WHERE role = 'builder'", [], |r| r.get(0)).map_err(|e| format!("备份里的数据库不完整：{e}"))?;
            if builders == 0 {
                return Err("备份里没有管理员账号，恢复后就没人能管理后台了：没有恢复。".into());
            }
            ledger.checkpoint().map_err(|e| e.to_string())?;
        }
        for (_, _, to) in &unpacked.systems {
            crate::store::open(&to.to_string_lossy()).map_err(|e| unreadable(&e))?.checkpoint().map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if let Err(e) = checked {
        unpacked.remove();
        return Err(e);
    }
    for (entry, sys, name) in upload_names.iter().filter(|(_, sys, _)| unpacked.systems.iter().any(|(s, _, _)| s == sys)) {
        let uploads = uploads_of(data_dir, sys);
        crate::store::private_dir(&uploads.join(crate::media::MEMBER_DIR)).map_err(|e| format!("创建上传目录失败：{e}"))?;
        let to = uploads.join(name);
        if !to.exists() {
            write(&mut zip, entry, &to)?;
        }
    }
    Ok(unpacked)
}

pub(crate) fn remove_db(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Puts an unpacked database at `db_path`. The caller makes sure no connection to `db_path` is open.
/// The rename replaces the old file in one step, so a failure leaves the old database where it was.
fn swap_file(unpacked: &Path, db_path: &Path) -> Result<(), String> {
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db_path.display()));
    }
    let moved = std::fs::rename(unpacked, db_path).map_err(|e| format!("换上备份的数据库失败：{e}"));
    remove_db(unpacked);
    moved
}

/// Postgres has no file to swap: the unpacked database's rows take the place of what `conn` holds, all of them or
/// none.
fn copy_in(unpacked: &Path, conn: &Connection) -> Result<(), String> {
    let copied = crate::store::open(&unpacked.to_string_lossy()).map_err(|e| e.to_string()).and_then(|from| crate::convert::copy_all(&from, conn, true));
    remove_db(unpacked);
    copied.map(drop).map_err(|e| format!("换上备份的数据库失败：{e}"))
}

/// Puts an unpacked database in for `conn`, whose writer the caller holds: a SQLite file swapped (the connection
/// closed first and opened again on the one put in), or the rows put into Postgres. `saved` is said when it fails.
fn put(conn: &mut Connection, from: &Path, sqlite: bool, saved: &Path, ledger: bool) -> Result<(), String> {
    if !sqlite {
        return copy_in(from, conn);
    }
    let path = PathBuf::from(conn.path().unwrap_or_default());
    // Close the old connection before its files are replaced.
    *conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
    let swapped = swap_file(from, &path);
    // Whatever happened, a database is open again: the backup's, or the old one if the swap failed.
    let p = path.to_string_lossy();
    *conn = if ledger { crate::store::open_ledger(&p) } else { crate::store::open(&p) }.map_err(|e| format!("打开恢复后的数据库失败：{e}。恢复前的备份在 {}。", saved.display()))?;
    swapped
}

/// A backup of the ledger and these systems as they are now, before a restore replaces them:
/// `<data>/backups/<name>-<time>.zip`.
fn before_restore(app: &crate::App, name: &str, titles: &[(String, String)], ledger: Option<&Connection>, held: &[(&crate::System, &Connection)]) -> Result<PathBuf, String> {
    let parts: Vec<Part> = held
        .iter()
        .map(|(s, c)| Part { name: &s.name, title: titles.iter().find(|(n, _)| *n == s.name).map_or(s.name.as_str(), |(_, t)| t.as_str()), conn: c, uploads: s.uploads() })
        .collect();
    kept(&app.data_dir, name, |file| write(ledger, &parts, &app.data_dir, file))
}

/// Where the automatic backup before a restore or a `convert --replace` goes: `<data>/backups/before-restore-<time>.zip`,
/// of an environment that is its `ledger` and system `site` alone.
pub fn safety_copy(ledger: &Connection, site: &Connection, data_dir: &Path) -> Result<PathBuf, String> {
    kept(data_dir, "before-restore", |file| export(ledger, site, data_dir, file))
}

/// What a restore leaves behind of the logins: none comes back, a session that was ended since, a browser an
/// account was known by, a preview link, a chat app that was paired with an account (one disconnected since would
/// speak as its admin again; each worker stops when it finds its connection gone), nor one a member paired with
/// their surface's assistant. Whoever restored logs in again, like everyone else.
const LOGINS: &str = "DELETE FROM admin_sessions; DELETE FROM known_devices; DELETE FROM preview_tokens; DELETE FROM login_attempts; DELETE FROM connections;";
const MEMBER_LOGINS: &str = "DELETE FROM member_sessions; DELETE FROM known_devices; DELETE FROM member_connections;";

/// A system's database put in: its logins gone, its keys going nowhere they did not go (`services::bind_keys`), its
/// pages drawn again, its search made again.
fn settle(sys: Option<&crate::System>, conn: &Connection, data_dir: &Path, went_to: &[(String, String)]) -> Result<(), String> {
    conn.execute_batch(MEMBER_LOGINS).map_err(|e| format!("恢复后清理登录失败：{e}"))?;
    crate::services::bind_keys(conn, data_dir, Some(went_to))?;
    if let Some(sys) = sys {
        sys.cache.clear();
    }
    crate::changes::sync_all_indexes(conn)
}

/// Restores a running server's whole environment: unpacks and checks the archive, saves a backup of the current
/// environment, then puts the backup's databases in while holding the writers (SQLite: closes the readers, swaps
/// the files and reopens them; Postgres: one transaction each, which readers see all of or none of). Each system
/// of the archive goes into the system of its name, kept where it is now; one the harness does not hold is made,
/// a SQLite file of its own; one the harness holds and the archive does not is taken out of it (its data stays
/// where it was, and in the backup taken before). Returns where the backup of the old environment went.
pub fn restore_live(app: &crate::App, bytes: &[u8]) -> Result<PathBuf, String> {
    let systems = app.systems();
    let in_memory = |conn: &Connection| conn.path() == Some("");
    if in_memory(&app.ledger().conn()) || systems.iter().any(|s| in_memory(&s.conn())) {
        return Err("这个数据库在内存里，不能恢复。".into());
    }
    let unpacked = unpack(bytes, &app.data_dir, None)?;
    let Some(ledger_file) = unpacked.ledger.clone() else {
        unpacked.remove();
        return Err("这是一个系统的备份，不是整个环境的。".into());
    };
    // Where each held system is kept and what it is called, as the ledger has it before it is replaced (and before
    // its readers are paused: a read would wait for the writer held below).
    let listed = crate::systems::locations(&app.ledger().read());
    let titles = crate::systems::titles(&app.ledger().read());
    // On SQLite no reader stays on a file that is about to go: they are closed, and open again on the one put in.
    // Before the writers are taken: a run on a reader that goes on to write waits for the writer, and is waited
    // for. (Asked in a statement of its own: the writer asked which engine this is would be held to the end of
    // the next.) The systems' writers are taken before the ledger's, as everywhere (`App::ledger`).
    let sqlite: Vec<bool> = systems.iter().map(|s| s.conn().engine() == Engine::Sqlite).collect();
    let _closed: Vec<Option<crate::Paused>> = systems.iter().zip(&sqlite).map(|(s, sqlite)| sqlite.then(|| s.pause_readers())).collect();
    let _closed_ledger = app.ledger().pause_readers();
    let mut held: Vec<crate::Writer> = systems.iter().map(|s| s.conn()).collect();
    let mut ledger = app.ledger().conn();
    let went_to: Vec<Vec<(String, String)>> = held.iter().map(|c| crate::services::hosts(c)).collect();
    let pairs: Vec<(&crate::System, &Connection)> = systems.iter().zip(&held).map(|(s, c)| (&**s, &**c)).collect();
    let saved = match before_restore(app, "before-restore", &titles, Some(&ledger), &pairs) {
        Ok(p) => p,
        Err(e) => {
            unpacked.remove();
            return Err(e);
        }
    };
    // Each of the archive's systems, then the ledger.
    let mut made: Vec<(String, String, Connection)> = vec![];
    let mut done = Ok(());
    for (name, title, file) in &unpacked.systems {
        done = match systems.iter().position(|s| s.name == *name) {
            Some(i) => put(&mut held[i], file, sqlite[i], &saved, false),
            None => {
                let at = crate::store::system_file(&app.data_dir, name);
                swap_file(file, &at).and_then(|()| crate::store::open(&at.to_string_lossy()).map_err(|e| format!("打开恢复后的数据库失败：{e}")).map(|c| made.push((name.clone(), title.clone(), c))))
            }
        };
        if done.is_err() {
            break;
        }
    }
    let ledger_in = done.and_then(|()| put(&mut ledger, &ledger_file, true, &saved, true));
    unpacked.remove();
    ledger_in?;
    // The ledger lists the systems there are now, each where it is kept: a held one where it was, a new one in its file.
    let fail = |e: crate::db::Error| format!("恢复后记下系统失败：{e}");
    let names: Vec<&String> = unpacked.systems.iter().map(|(n, _, _)| n).collect();
    for (name, title, _) in &unpacked.systems {
        let (engine, location) = listed.iter().find(|(n, _, _)| n == name).map_or(("sqlite".to_string(), format!("systems/{name}/data.db")), |(_, e, l)| (e.clone(), l.clone()));
        // An archive that names no title for it (one from before systems) keeps the one it has here.
        let title = if title == name { titles.iter().find(|(n, _)| n == name).map_or(title, |(_, t)| t) } else { title };
        ledger
            .execute(
                "INSERT INTO systems(name, title, engine, location) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(name) DO UPDATE SET engine = excluded.engine, location = excluded.location",
                crate::db::params![name, title, engine, location],
            )
            .map_err(fail)?;
    }
    for (name, _, _) in crate::systems::locations(&ledger).into_iter().filter(|(n, _, _)| !names.contains(&n)) {
        ledger.execute("DELETE FROM systems WHERE name = ?1", [&name]).map_err(fail)?;
    }
    ledger.execute_batch(LOGINS).map_err(|e| format!("恢复后清理登录失败：{e}"))?;
    for (i, sys) in systems.iter().enumerate() {
        if names.contains(&&sys.name) {
            settle(Some(sys), &held[i], &app.data_dir, &went_to[i])?;
        } else {
            app.remove_system(&sys.name);
        }
    }
    for (_, _, conn) in &made {
        settle(None, conn, &app.data_dir, &[])?;
    }
    // The block list is the restored ledger's now: what requests are checked against follows it.
    app.shield.load(&ledger);
    if let Some(settings) = crate::llm::effective(&ledger) {
        app.set_model(settings.client(&app.data_dir));
    }
    drop(held);
    drop(ledger);
    for (name, _, conn) in made {
        app.add_system(Arc::new(crate::System::new(&name, app.data_dir.clone(), app.data_dir.join("systems").join(&name), conn)));
    }
    Ok(saved)
}

/// Restores system `name` alone, out of a backup of it or of the whole environment, leaving the ledger and every
/// other system as they are. A system the harness no longer holds (deleted) is made again from it, a SQLite file of
/// its own. Returns where the backup of what it replaced went, or, for one made again, where it is.
pub fn restore_system_live(app: &crate::App, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    if !system_named(name) {
        return Err(format!("没有叫“{name}”的系统。"));
    }
    let Some(sys) = app.system(name) else {
        let at = crate::store::system_file(&app.data_dir, name);
        if at.exists() {
            return Err(format!("“{name}”的位置（{}）上已经有数据了，没有动它。", at.display()));
        }
        let unpacked = unpack(bytes, &app.data_dir, Some(name))?;
        let (_, title, file) = &unpacked.systems[0];
        let opened = swap_file(file, &at).and_then(|()| crate::store::open(&at.to_string_lossy()).map_err(|e| format!("打开恢复后的数据库失败：{e}")));
        unpacked.remove();
        let conn = opened?;
        settle(None, &conn, &app.data_dir, &[])?;
        app.ledger()
            .conn()
            .execute("INSERT INTO systems(name, title, engine, location) VALUES (?1, ?2, 'sqlite', ?3)", crate::db::params![name, title, format!("systems/{name}/data.db")])
            .map_err(|e| format!("记下系统失败：{e}"))?;
        app.add_system(Arc::new(crate::System::new(name, app.data_dir.clone(), app.data_dir.join("systems").join(name), conn)));
        return Ok(at);
    };
    if sys.conn().path() == Some("") {
        return Err("这个数据库在内存里，不能恢复。".into());
    }
    let unpacked = unpack(bytes, &app.data_dir, Some(name))?;
    let titles = crate::systems::titles(&app.ledger().read());
    let sqlite = sys.conn().engine() == Engine::Sqlite;
    let _closed = sqlite.then(|| sys.pause_readers());
    let mut conn = sys.conn();
    let went_to = crate::services::hosts(&conn);
    let saved = match before_restore(app, &format!("before-restore-{name}"), &titles, None, &[(&sys, &conn)]) {
        Ok(p) => p,
        Err(e) => {
            unpacked.remove();
            return Err(e);
        }
    };
    let put_in = put(&mut conn, &unpacked.systems[0].2, sqlite, &saved, false);
    unpacked.remove();
    put_in?;
    settle(Some(&sys), &conn, &app.data_dir, &went_to)?;
    Ok(saved)
}
