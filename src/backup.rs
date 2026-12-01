//! The whole environment as one zip: the ledger (`ledger.db`), system `site` (`systems/site/data.db`, a SQLite
//! database), every file under `uploads/`, and `backup.json` saying when and from what. The same on both engines,
//! so a backup made on one restores into the other: SQLite writes a consistent copy of itself (`VACUUM INTO`),
//! Postgres is copied into a new SQLite file (`convert`). A backup from before systems (`harness.db`, everything
//! in one database) restores too: its ledger is taken out as an environment's is at its first start of this
//! version (`store::convert_old`). Restoring checks the archive first, keeps a backup of what it replaces under
//! `<data>/backups/`, then puts the databases in: SQLite swaps the files, Postgres takes its rows in one
//! transaction.

use crate::db::{Connection, Engine};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

/// Where the ledger and system `site` are in an archive, and the one database of an archive from before systems.
const LEDGER: &str = "ledger.db";
const SITE: &str = "systems/site/data.db";
const OLD: &str = "harness.db";

/// The largest archive a restore reads, and the most it may unpack to.
pub const MAX_ARCHIVE: usize = 1 << 30;
const MAX_UNPACKED: u64 = 8 << 30;

/// Writes the backup of the environment (its `ledger`, system `site` and `data_dir/uploads`) to `out`.
pub fn export(ledger: &Connection, site: &Connection, data_dir: &Path, out: impl Write + Seek) -> Result<(), String> {
    let (l, t) = (data_dir.join(format!(".backup-{}.db", rand_suffix())), data_dir.join(format!(".backup-{}.db", rand_suffix())));
    let result = save_db(ledger, &l).and_then(|()| save_db(site, &t)).and_then(|()| write_zip(&[(LEDGER, &l), (SITE, &t)], 2, &data_dir.join("uploads"), out));
    remove_db(&l);
    remove_db(&t);
    result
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
        write_zip(&[(OLD, &tmp)], 1, &data_dir.join("uploads"), file)
    });
    remove_db(&tmp);
    if written.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    written.map(|()| path)
}

/// One system alone: its database (as `systems/<name>/data.db`, a SQLite file) and its uploads, kept as
/// `<data>/backups/system-<name>-<time>.zip` before it is deleted (`systems::delete`); returns where.
// ponytail: format 2 without a ledger, which a restore of the whole refuses; restoring one system alone comes with
// task 6 of the systems plan.
pub fn save_system(system: &crate::System, data_dir: &Path) -> Result<PathBuf, String> {
    let dir = data_dir.join("backups");
    crate::store::private_dir(&dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
    let path = dir.join(format!("system-{}-{}.zip", system.name, chrono_now().replace(':', "-")));
    let tmp = data_dir.join(format!(".backup-{}.db", rand_suffix()));
    let written = save_db(&system.conn(), &tmp).and_then(|()| {
        let file = crate::store::private_file(&path).map_err(|e| format!("写备份失败：{e}"))?;
        write_zip(&[(&format!("systems/{}/data.db", system.name), &tmp)], 2, &system.uploads(), file)
    });
    remove_db(&tmp);
    if written.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    written.map(|()| path)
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

/// `export` for a running server, on connections of its own as the command line has, so no writer is held while
/// the databases are copied and zipped: SQLite copies one state of the file while the writer goes on writing, and
/// on Postgres a reader's transaction sees one state of the database. A database in memory has the writer alone.
pub fn export_live(app: &crate::App, out: impl Write + Seek) -> Result<(), String> {
    let ledger = own(app.ledger()).map_err(|e| format!("复制数据库失败：{e}"))?;
    let site = own(app).map_err(|e| format!("复制数据库失败：{e}"))?;
    let ledger = match &ledger {
        Some(c) => c,
        None => &*app.ledger().conn(),
    };
    match site {
        Some(site) => export(ledger, &site, &app.data_dir, out),
        None => export(ledger, &app.conn(), &app.data_dir, out),
    }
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

/// The archive: `backup.json` (`format` 1 is one database as `harness.db`, 2 the ledger and the systems), the
/// databases under their names, then the uploads.
fn write_zip(dbs: &[(&str, &Path)], format: u32, uploads: &Path, out: impl Write + Seek) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("写备份失败：{e}");
    let mut zip = zip::ZipWriter::new(out);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(true);
    let manifest = serde_json::json!({ "format": format, "app": "cms-harness", "version": env!("CARGO_PKG_VERSION"),
        "created_at": chrono_now() });
    zip.start_file("backup.json", opts).map_err(|e| fail(&e))?;
    zip.write_all(serde_json::to_string_pretty(&manifest).unwrap_or_default().as_bytes()).map_err(|e| fail(&e))?;
    for (name, db) in dbs {
        zip.start_file(*name, opts).map_err(|e| fail(&e))?;
        std::io::copy(&mut std::fs::File::open(db).map_err(|e| fail(&e))?, &mut zip).map_err(|e| fail(&e))?;
    }
    // Uploads are already compressed images and PDFs: stored as they are.
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
    // The site's files, then members' own (`uploads/m/`).
    for (dir, under) in [(uploads.to_path_buf(), String::new()), (uploads.join(crate::media::MEMBER_DIR), format!("{}/", crate::media::MEMBER_DIR))] {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut names: Vec<String> = entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| upload_name_ok(n)).collect();
        names.sort();
        for name in names {
            zip.start_file(format!("uploads/{under}{name}"), stored).map_err(|e| fail(&e))?;
            std::io::copy(&mut std::fs::File::open(dir.join(&name)).map_err(|e| fail(&e))?, &mut zip).map_err(|e| fail(&e))?;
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

/// A checked archive, unpacked next to the databases: the ledger and system `site` to swap in, and the uploads it
/// brings.
pub struct Unpacked {
    ledger: PathBuf,
    site: PathBuf,
}

impl Unpacked {
    fn remove(&self) {
        remove_db(&self.ledger);
        remove_db(&self.site);
    }
}

/// Checks `bytes` and unpacks it: the databases to temporary files beside where they go in `data_dir` (each opened
/// once, so each is a working one, and the ledger has at least one builder), uploads into `data_dir/uploads`
/// (they are named by content, so existing files are never overwritten with something else).
pub fn unpack(bytes: &[u8], data_dir: &Path) -> Result<Unpacked, String> {
    let bad = |e: &dyn std::fmt::Display| format!("备份文件读不出来：{e}。请选择 CMS Harness 导出的 zip 备份。");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| bad(&e))?;
    let mut total = 0u64;
    let mut dbs: Vec<String> = vec![];
    let mut upload_names: Vec<String> = vec![];
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(|e| bad(&e))?;
        total = total.saturating_add(f.size());
        let name = f.name().map_err(|e| bad(&e))?.to_string();
        let name = name.as_str();
        let db = [LEDGER, SITE, OLD].contains(&name);
        let ok = db || name == "backup.json" || name == "uploads/" || name.strip_prefix("uploads/").is_some_and(kept_name) || ["systems/", "systems/site/"].contains(&name);
        if !ok {
            return Err(format!("备份里有不认识的文件“{name}”：这不是 CMS Harness 导出的备份。"));
        }
        if db {
            dbs.push(name.to_string());
        }
        if let Some(u) = name.strip_prefix("uploads/").filter(|u| kept_name(u)) {
            upload_names.push(u.to_string());
        }
    }
    let old = dbs.iter().any(|n| n == OLD);
    if !old && !(dbs.iter().any(|n| n == LEDGER) && dbs.iter().any(|n| n == SITE)) {
        return Err("备份里没有数据库（ledger.db 和 systems/site/data.db，或者更早版本的 harness.db）：这不是 CMS Harness 导出的备份。".into());
    }
    if total > MAX_UNPACKED {
        return Err("备份解压后太大：最多 8 GB。".into());
    }
    let site_file = crate::store::system_file(data_dir, "site");
    crate::store::private_dir(site_file.parent().unwrap_or(data_dir)).map_err(|e| format!("创建数据目录失败：{e}"))?;
    let suffix = format!("restore-{}.db", rand_suffix());
    let unpacked = Unpacked { ledger: crate::store::ledger_file(data_dir).with_extension(&suffix), site: site_file.with_extension(&suffix) };
    let write = |zip: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>, name: &str, to: &Path| -> Result<(), String> {
        let mut f = zip.by_name(name).map_err(|e| bad(&e))?;
        let mut out = crate::store::private_file(to).map_err(|e| format!("写入“{}”失败：{e}", to.display()))?;
        // `take` bounds what a lying header could unpack to.
        std::io::copy(&mut (&mut f).take(MAX_UNPACKED), &mut out).map_err(|e| bad(&e))?;
        Ok(())
    };
    let checked = (|| -> Result<(), String> {
        let unreadable = |e: &dyn std::fmt::Display| format!("备份里的数据库打不开：{e}");
        if old {
            // One database from before systems: the ledger is made from it, then taken out of it.
            write(&mut zip, OLD, &unpacked.site)?;
            let conn = crate::store::setup(crate::store::setup_ledger(crate::store::connect(&unpacked.site.to_string_lossy()).map_err(|e| unreadable(&e))?).map_err(|e| unreadable(&e))?).map_err(|e| unreadable(&e))?;
            crate::store::write_ledger(&conn, &unpacked.ledger)?;
            crate::store::take_ledger_out(&conn)?;
            conn.checkpoint().map_err(|e| e.to_string())?;
        } else {
            write(&mut zip, LEDGER, &unpacked.ledger)?;
            write(&mut zip, SITE, &unpacked.site)?;
        }
        let ledger = crate::store::open_ledger(&unpacked.ledger.to_string_lossy()).map_err(|e| unreadable(&e))?;
        let builders: i64 = ledger.query_row("SELECT count(*) FROM admins WHERE role = 'builder'", [], |r| r.get(0)).map_err(|e| format!("备份里的数据库不完整：{e}"))?;
        if builders == 0 {
            return Err("备份里没有管理员账号，恢复后就没人能管理后台了：没有恢复。".into());
        }
        ledger.checkpoint().map_err(|e| e.to_string())?;
        crate::store::open(&unpacked.site.to_string_lossy()).map_err(|e| unreadable(&e))?.checkpoint().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = checked {
        unpacked.remove();
        return Err(e);
    }
    let uploads = data_dir.join("uploads");
    crate::store::private_dir(&uploads.join(crate::media::MEMBER_DIR)).map_err(|e| format!("创建上传目录失败：{e}"))?;
    for name in upload_names {
        let to = uploads.join(&name);
        if !to.exists() {
            write(&mut zip, &format!("uploads/{name}"), &to)?;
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

/// Puts the unpacked databases in for the command line, with no connection to them open: the ledger's file and
/// system `site`'s (its file, or its rows into `site` on Postgres).
pub fn put_in(unpacked: Unpacked, data_dir: &Path, site: Connection) -> Result<(), String> {
    let done = match site.engine() {
        Engine::Postgres => copy_in(&unpacked.site, &site),
        Engine::Sqlite => {
            drop(site);
            swap_file(&unpacked.site, &crate::store::system_file(data_dir, "site"))
        }
    };
    let done = done.and_then(|()| swap_file(&unpacked.ledger, &crate::store::ledger_file(data_dir)));
    unpacked.remove();
    done
}

/// Where the automatic backup before a restore goes: `<data>/backups/before-restore-<time>.zip`.
pub fn safety_copy(ledger: &Connection, site: &Connection, data_dir: &Path) -> Result<PathBuf, String> {
    let dir = data_dir.join("backups");
    crate::store::private_dir(&dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
    let path = dir.join(format!("before-restore-{}.zip", chrono_now().replace(':', "-")));
    let file = crate::store::private_file(&path).map_err(|e| format!("写备份失败：{e}"))?;
    export(ledger, site, data_dir, file)?;
    Ok(path)
}

/// Restores a running server: unpacks and checks the archive, saves a backup of the current environment, then
/// puts the backup's databases in while holding the writers (SQLite: closes the readers, swaps the file and
/// reopens it; Postgres: one transaction, which readers see all of or none of). Returns where the backup of the
/// old environment went.
pub fn restore_live(app: &crate::App, bytes: &[u8]) -> Result<PathBuf, String> {
    let in_memory = |conn: &Connection| conn.path() == Some("");
    if in_memory(&app.ledger().conn()) || in_memory(&app.conn()) {
        return Err("这个数据库在内存里，不能恢复。".into());
    }
    let unpacked = unpack(bytes, &app.data_dir)?;
    // On SQLite no reader stays on a file that is about to go: they are closed, and open again on the one put in.
    // Before the writers are taken: a run on a reader that goes on to write waits for the writer, and is waited
    // for. (Asked in a statement of its own: the writer asked which engine this is would be held to the end of
    // the next.) A system's writer is taken before the ledger's, as everywhere (`App::ledger`).
    let sqlite = app.conn().engine() == Engine::Sqlite;
    let _closed = sqlite.then(|| app.pause_readers());
    let _closed_ledger = app.ledger().pause_readers();
    let mut conn = app.conn();
    let mut ledger = app.ledger().conn();
    let went_to = crate::services::hosts(&conn);
    let saved = match safety_copy(&ledger, &conn, &app.data_dir) {
        Ok(p) => p,
        Err(e) => {
            unpacked.remove();
            return Err(e);
        }
    };
    let reopen = |path: &Path, ledger: bool| {
        let path = path.to_string_lossy();
        if ledger { crate::store::open_ledger(&path) } else { crate::store::open(&path) }.map_err(|e| format!("打开恢复后的数据库失败：{e}。恢复前的整站备份在 {}。", saved.display()))
    };
    // Whatever happened, a database is open again: the backup's, or the old one if the swap failed.
    let swap = |conn: &mut Connection, from: &Path, ledger: bool| -> Result<(), String> {
        let path = PathBuf::from(conn.path().unwrap_or_default());
        // Close the old connection before its files are replaced.
        *conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        let swapped = swap_file(from, &path);
        *conn = reopen(&path, ledger)?;
        swapped
    };
    let site_in = if sqlite { swap(&mut conn, &unpacked.site, false) } else { copy_in(&unpacked.site, &conn) };
    let ledger_in = site_in.and_then(|()| swap(&mut ledger, &unpacked.ledger, true));
    unpacked.remove();
    ledger_in?;
    // A backup is the whole environment, logins included. None comes back: a session that was ended since, a
    // browser an account was known by, a preview link, a chat app that was paired with an account (one disconnected
    // since would speak as its admin again; each worker stops when it finds its connection gone), nor one a member
    // paired with their surface's assistant. Whoever restored logs in again, like everyone else.
    ledger
        .execute_batch("DELETE FROM admin_sessions; DELETE FROM known_devices; DELETE FROM preview_tokens; DELETE FROM login_attempts; DELETE FROM connections;")
        .and_then(|()| conn.execute_batch("DELETE FROM member_sessions; DELETE FROM known_devices; DELETE FROM member_connections;"))
        .map_err(|e| format!("恢复后清理登录失败：{e}"))?;
    // Nor does a key go anywhere it did not go before (`services::bind_keys`).
    crate::services::bind_keys(&conn, &app.data_dir, Some(&went_to))?;
    app.cache.clear();
    // The block list is the restored ledger's now: what requests are checked against follows it.
    app.shield.load(&ledger);
    crate::changes::sync_all_indexes(&conn)?;
    if let Some(settings) = crate::llm::effective(&ledger) {
        app.set_model(settings.client(&app.data_dir));
    }
    Ok(saved)
}
