//! The whole site as one zip: `harness.db` (a SQLite database), every file under `uploads/`, and `backup.json`
//! saying when and from what. The same on both engines, so a backup made on one restores into the other: SQLite
//! writes a consistent copy of itself (`VACUUM INTO`), Postgres is copied into a new SQLite file (`convert`).
//! Restoring checks the archive first, keeps a backup of what it replaces under `<data>/backups/`, then puts the
//! database in: SQLite swaps the file, Postgres takes its rows in one transaction.

use crate::db::{Connection, Engine};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

/// The largest archive a restore reads, and the most it may unpack to.
pub const MAX_ARCHIVE: usize = 1 << 30;
const MAX_UNPACKED: u64 = 8 << 30;

/// Writes the backup of `conn` and `data_dir/uploads` to `out`.
pub fn export(conn: &Connection, data_dir: &Path, out: impl Write + Seek) -> Result<(), String> {
    let tmp = data_dir.join(format!(".backup-{}.db", rand_suffix()));
    let result = save_db(conn, &tmp).and_then(|()| write_zip(&tmp, &data_dir.join("uploads"), out));
    remove_db(&tmp);
    result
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

/// `export` for a running server, on a connection of its own as the command line has, so the writer is not held
/// while the database is copied and zipped: SQLite copies one state of the file while the writer goes on writing,
/// and on Postgres a reader's transaction sees one state of the database. A database in memory has the writer alone.
pub fn export_live(app: &crate::App, out: impl Write + Seek) -> Result<(), String> {
    let (path, more) = {
        let conn = app.read();
        (conn.path().map(String::from), conn.readers())
    };
    let own = match (path.as_deref(), more) {
        (Some(""), _) | (None, None) => return export(&app.conn(), &app.data_dir, out),
        // A reader cannot copy a SQLite file: `VACUUM INTO` counts as a write.
        (Some(path), _) => Connection::open(path),
        (None, Some(open)) => open(),
    };
    export(&own.map_err(|e| format!("复制数据库失败：{e}"))?, &app.data_dir, out)
}

fn write_zip(db: &Path, uploads: &Path, out: impl Write + Seek) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("写备份失败：{e}");
    let mut zip = zip::ZipWriter::new(out);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(true);
    let manifest = serde_json::json!({ "format": 1, "app": "cms-harness", "version": env!("CARGO_PKG_VERSION"),
        "created_at": chrono_now() });
    zip.start_file("backup.json", opts).map_err(|e| fail(&e))?;
    zip.write_all(serde_json::to_string_pretty(&manifest).unwrap_or_default().as_bytes()).map_err(|e| fail(&e))?;
    zip.start_file("harness.db", opts).map_err(|e| fail(&e))?;
    std::io::copy(&mut std::fs::File::open(db).map_err(|e| fail(&e))?, &mut zip).map_err(|e| fail(&e))?;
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

/// A checked archive, unpacked next to the database: the database to swap in, and the uploads it brings.
pub struct Unpacked {
    db: PathBuf,
}

/// Checks `bytes` and unpacks it: the database to a temporary file beside `db_path` (opened once, so it is a
/// working CMS Harness database with at least one builder), uploads into `data_dir/uploads` (they are named by
/// content, so existing files are never overwritten with something else).
pub fn unpack(bytes: &[u8], db_path: &Path, data_dir: &Path) -> Result<Unpacked, String> {
    let bad = |e: &dyn std::fmt::Display| format!("备份文件读不出来：{e}。请选择 CMS Harness 导出的 zip 备份。");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| bad(&e))?;
    let mut total = 0u64;
    let mut has_db = false;
    let mut upload_names: Vec<String> = vec![];
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(|e| bad(&e))?;
        total = total.saturating_add(f.size());
        let name = f.name().map_err(|e| bad(&e))?.to_string();
        let name = name.as_str();
        let ok = name == "harness.db" || name == "backup.json" || name == "uploads/" || name.strip_prefix("uploads/").is_some_and(kept_name);
        if !ok {
            return Err(format!("备份里有不认识的文件“{name}”：这不是 CMS Harness 导出的备份。"));
        }
        has_db |= name == "harness.db";
        if let Some(u) = name.strip_prefix("uploads/").filter(|u| kept_name(u)) {
            upload_names.push(u.to_string());
        }
    }
    if !has_db {
        return Err("备份里没有 harness.db：这不是 CMS Harness 导出的备份。".into());
    }
    if total > MAX_UNPACKED {
        return Err("备份解压后太大：最多 8 GB。".into());
    }
    let tmp = db_path.with_extension(format!("restore-{}.db", rand_suffix()));
    let write = |zip: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>, name: &str, to: &Path| -> Result<(), String> {
        let mut f = zip.by_name(name).map_err(|e| bad(&e))?;
        let mut out = crate::store::private_file(to).map_err(|e| format!("写入“{}”失败：{e}", to.display()))?;
        // `take` bounds what a lying header could unpack to.
        std::io::copy(&mut (&mut f).take(MAX_UNPACKED), &mut out).map_err(|e| bad(&e))?;
        Ok(())
    };
    write(&mut zip, "harness.db", &tmp)?;
    let checked = (|| -> Result<(), String> {
        let conn = crate::store::open(&tmp.to_string_lossy()).map_err(|e| format!("备份里的数据库打不开：{e}"))?;
        let builders: i64 = conn
            .query_row("SELECT count(*) FROM admins WHERE role = 'builder'", [], |r| r.get(0))
            .map_err(|e| format!("备份里的数据库不完整：{e}"))?;
        if builders == 0 {
            return Err("备份里没有管理员账号，恢复后就没人能管理后台了：没有恢复。".into());
        }
        conn.checkpoint().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = checked {
        remove_db(&tmp);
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
    Ok(Unpacked { db: tmp })
}

pub(crate) fn remove_db(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// Puts the unpacked database at `db_path`. The caller makes sure no connection to `db_path` is open.
/// The rename replaces the old file in one step, so a failure leaves the old database where it was.
pub fn swap_in(unpacked: Unpacked, db_path: &Path) -> Result<(), String> {
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db_path.display()));
    }
    let moved = std::fs::rename(&unpacked.db, db_path).map_err(|e| format!("换上备份的数据库失败：{e}"));
    remove_db(&unpacked.db);
    moved
}

/// Postgres has no file to swap: the unpacked database's rows take the place of what `conn` holds, all of them or
/// none.
pub fn copy_in(unpacked: Unpacked, conn: &Connection) -> Result<(), String> {
    let copied = crate::store::open(&unpacked.db.to_string_lossy()).map_err(|e| e.to_string()).and_then(|from| crate::convert::copy_all(&from, conn, true));
    remove_db(&unpacked.db);
    copied.map(drop).map_err(|e| format!("换上备份的数据库失败：{e}"))
}

/// Where the automatic backup before a restore goes: `<data>/backups/before-restore-<time>.zip`.
pub fn safety_copy(conn: &Connection, data_dir: &Path) -> Result<PathBuf, String> {
    let dir = data_dir.join("backups");
    crate::store::private_dir(&dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
    let path = dir.join(format!("before-restore-{}.zip", chrono_now().replace(':', "-")));
    let file = crate::store::private_file(&path).map_err(|e| format!("写备份失败：{e}"))?;
    export(conn, data_dir, file)?;
    Ok(path)
}

/// Restores a running server: unpacks and checks the archive, saves a backup of the current site, then puts the
/// backup's database in while holding the writer (SQLite: closes the readers, swaps the file and reopens it;
/// Postgres: one transaction, which readers see all of or none of). Returns where the backup of the old site went.
pub fn restore_live(app: &crate::App, bytes: &[u8]) -> Result<PathBuf, String> {
    // The unpacked database waits beside the SQLite file; on Postgres, where that file would be.
    let db_path = match app.conn().path() {
        Some("") => return Err("这个数据库在内存里，不能恢复。".into()),
        Some(path) => PathBuf::from(path),
        None => app.data_dir.join("harness.db"),
    };
    let unpacked = unpack(bytes, &db_path, &app.data_dir)?;
    // On SQLite no reader stays on the file that is about to go: they are closed, and open again on the one put in.
    // Before the writer is taken: a run on a reader that goes on to write waits for the writer, and is waited for.
    // (Asked in a statement of its own: the writer asked which engine this is would be held to the end of the next.)
    let sqlite = app.conn().engine() == Engine::Sqlite;
    let _closed = sqlite.then(|| app.pause_readers());
    let mut conn = app.conn();
    let went_to = crate::services::hosts(&conn);
    let saved = match safety_copy(&conn, &app.data_dir) {
        Ok(p) => p,
        Err(e) => {
            remove_db(&unpacked.db);
            return Err(e);
        }
    };
    if conn.engine() == Engine::Postgres {
        copy_in(unpacked, &conn)?;
    } else {
        // Close the old connection before its files are replaced.
        *conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        // Whatever happened, a database is open again: the backup's, or the old one if the swap failed.
        let swapped = swap_in(unpacked, &db_path);
        match crate::store::open(&db_path.to_string_lossy()) {
            Ok(c) => *conn = c,
            Err(e) => return Err(format!("打开恢复后的数据库失败：{e}。恢复前的整站备份在 {}。", saved.display())),
        }
        swapped?;
    }
    // A backup is the whole database, logins included. None comes back: a session that was ended since, a browser
    // an account was known by, a preview link, a chat app that was paired with an account (one disconnected since
    // would speak as its admin again; each worker stops when it finds its connection gone), nor one a member
    // paired with their surface's assistant. Whoever restored logs
    // in again, like everyone else.
    conn.execute_batch("DELETE FROM admin_sessions; DELETE FROM member_sessions; DELETE FROM known_devices; DELETE FROM preview_tokens; DELETE FROM login_attempts; DELETE FROM connections; DELETE FROM member_connections;")
        .map_err(|e| format!("恢复后清理登录失败：{e}"))?;
    // Nor does a key go anywhere it did not go before (`services::bind_keys`).
    crate::services::bind_keys(&conn, &app.data_dir, Some(&went_to))?;
    app.cache.clear();
    // The block list is the restored database's now: what requests are checked against follows it.
    app.shield.load(&conn);
    crate::changes::sync_all_indexes(&conn)?;
    if let Some(settings) = crate::llm::effective(&conn) {
        app.set_model(settings.client(&app.data_dir));
    }
    Ok(saved)
}
