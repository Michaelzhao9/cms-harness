//! Backups. A whole one is the environment: the ledger (`ledger.db`), every system's database
//! (`systems/<name>/data.db`, a SQLite file) and uploads (system `site`'s under `uploads/`, another's under
//! `systems/<name>/uploads/`), and `backup.json` saying when and from what. One system's backup is its database and
//! its uploads alone, without the ledger. SQLite writes a consistent copy of itself (`VACUUM INTO`). A backup from
//! before systems (`harness.db`, everything in one database) restores too, as system
//! `site` and the ledger: its ledger is taken out as an environment's is at its first start of this version
//! (`store::convert_old`). Each system's own data (`systems/<name>/app.db`, `appdata`) goes with it when it has some,
//! copied as SQLite copies itself; an archive without it (an older one) restores as well. Restoring checks the archive first, keeps a backup of what it replaces under
//! `<data>/backups/`, then puts the databases in: it swaps the files.

use crate::db::Connection;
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

/// Where system `name`'s own data (`appdata`) is in an archive.
fn app_entry(name: &str) -> String {
    format!("systems/{name}/app.db")
}

/// Where system `name`'s uploads are in an archive: `site`'s where they always were.
fn uploads_entry(name: &str) -> String {
    if name == SITE { "uploads/".into() } else { format!("systems/{name}/uploads/") }
}

/// Where the bytes of system `name`'s site files stored by reference are in an archive (`site::FILES_DIR`), as
/// `<first two characters>/<sha256>` under it: `site`'s at the top, like its uploads.
fn files_entry(name: &str) -> String {
    if name == SITE { format!("{}/", crate::site::FILES_DIR) } else { format!("systems/{name}/{}/", crate::site::FILES_DIR) }
}

/// One system as an archive holds it.
pub struct Part<'a> {
    pub name: &'a str,
    pub title: &'a str,
    pub conn: &'a Connection,
    pub uploads: PathBuf,
    /// Its `site-files` folder (`System::site_files`).
    pub files: PathBuf,
}

/// Writes an archive to `out`: the `ledger` when there is one (a whole backup), and each of `parts` with its own
/// data (`appdata`, in the environment whose data folder is `data_dir`) when it has some.
pub fn write(ledger: Option<&Connection>, parts: &[Part], data_dir: &Path, out: impl Write + Seek) -> Result<(), String> {
    write_with(ledger, parts, data_dir, Archive::new(out)?, false)
}

/// `write`. `as_is`: the copy a restore takes of what is there before it, which bytes already broken do not stop
/// (the restore is how they come back); they are left out of it and said in the log.
fn write_with<W: Write + Seek>(ledger: Option<&Connection>, parts: &[Part], data_dir: &Path, archive: Archive<W>, as_is: bool) -> Result<(), String> {
    let mut dbs: Vec<(String, PathBuf)> = vec![];
    let result = (|| {
        if let Some(l) = ledger {
            dbs.push((LEDGER.into(), data_dir.join(format!(".backup-{}.db", rand_suffix()))));
            save_db(l, &dbs[0].1)?;
        }
        for p in parts {
            let tmp = data_dir.join(format!(".backup-{}.db", rand_suffix()));
            dbs.push((db_entry(p.name), tmp.clone()));
            // data.db first, then the system's own database: of a system whose content is there (`owncoll::moved`)
            // the archive's own database is then as new as its data.db or newer, which the catch-up after a restore
            // and at start puts right. The other way round, a row data.db has might never reach it.
            save_db(p.conn, &tmp)?;
            // A system's own database on a server is not a file to copy: its owner backs it up.
            if crate::appdata::file(data_dir, p.name).is_none() {
                continue;
            }
            let app = data_dir.join(format!(".backup-{}.db", rand_suffix()));
            dbs.push((app_entry(p.name), app.clone()));
            if !crate::appdata::copy(data_dir, p.name, &app)? {
                dbs.pop();
            }
        }
        let uploads: Vec<(String, PathBuf)> = parts.iter().map(|p| (uploads_entry(p.name), p.uploads.clone())).collect();
        // The bytes of site files the copied databases name, and only those: what nothing names is no part of it.
        let mut files = vec![];
        for p in parts {
            let db = dbs.iter().find(|(n, _)| *n == db_entry(p.name)).map(|(_, db)| db).ok_or_else(|| format!("写备份失败：系统“{}”的数据库没有复制下来。", p.name))?;
            let copied = Connection::open(db.to_str().unwrap_or_default()).map_err(|e| format!("读取复制的数据库失败：{e}"))?;
            files.push(named_in(&copied, p.name, &p.files)?);
        }
        let systems: Vec<serde_json::Value> = parts.iter().map(|p| serde_json::json!({ "name": p.name, "title": p.title })).collect();
        archive.finish(&dbs, 2, &uploads, &files, systems, as_is)
    })();
    for (_, tmp) in &dbs {
        remove_db(tmp);
    }
    result
}

/// The whole backup of an environment that is its `ledger` and system `site` alone, its uploads under
/// `data_dir/uploads`.
pub fn export(ledger: &Connection, site: &Connection, data_dir: &Path, out: impl Write + Seek) -> Result<(), String> {
    write(Some(ledger), &[site_part(site, data_dir)], data_dir, out)
}

fn site_part<'a>(site: &'a Connection, data_dir: &Path) -> Part<'a> {
    Part { name: SITE, title: SITE, conn: site, uploads: data_dir.join("uploads"), files: crate::site::files_dir(data_dir, SITE) }
}

/// The backup taken before an environment from before systems is converted (`store::convert_old`): its one
/// database whole, as `harness.db`, and the uploads, as the older version wrote and restores a backup. Kept as
/// `<data>/backups/before-systems-<time>.zip`; returns where.
pub fn save_old(conn: &Connection, data_dir: &Path) -> Result<PathBuf, String> {
    let dir = data_dir.join("backups");
    crate::store::private_dir(&dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
    let path = dir.join(format!("before-systems-{}.zip", chrono_now().replace(':', "-")));
    let tmp = data_dir.join(format!(".backup-{}.db", rand_suffix()));
    let written = save_db(conn, &tmp).and_then(|()| {
        let file = crate::store::private_file(&path).map_err(|e| format!("写备份失败：{e}"))?;
        Archive::new(file)?.finish(&[(OLD.into(), tmp.clone())], 1, &[("uploads/".into(), data_dir.join("uploads"))], &[], vec![], false)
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

/// One system alone, kept as `<data>/backups/system-<name>-<time>.zip` before it is deleted (`systems::delete`);
/// returns where. It restores alone (`restore_system_live`).
pub fn save_system(app: &crate::App, system: &crate::System) -> Result<PathBuf, String> {
    kept(&app.data_dir, &format!("system-{}", system.name), |file| write_live(app, &[system], false, file))
}

/// Writes everything `conn` holds to `to` as one SQLite file, replacing what is there: the database of a backup,
/// and the copy kept before a switch of version or rehearsed on (`rehearse`).
pub fn save_db(conn: &Connection, to: &Path) -> Result<(), String> {
    remove_db(to);
    // The copy is everything the database holds: the empty file made here, the owner's alone, is what gets filled.
    crate::store::private_file(to).map_err(|e| format!("复制数据库失败：{e}"))?;
    conn.execute("VACUUM INTO ?1", [&*to.to_string_lossy()]).map(drop).map_err(|e| format!("复制数据库失败：{e}"))
}

/// The whole backup of a running server, on connections of its own as the command line has, so no writer is held
/// while the databases are copied and zipped: SQLite copies one state of the file while the writer goes on
/// writing. A database in memory has the writer alone.
pub fn export_live(app: &crate::App, out: impl Write + Seek) -> Result<(), String> {
    let systems = app.systems();
    // A system listed but not held (it did not open at start) is not in this backup: said, not hidden.
    for (name, _) in crate::systems::locations(&app.ledger().read()).into_iter().filter(|(n, _)| !systems.iter().any(|s| s.name == *n)) {
        eprintln!("整个环境的备份里没有系统“{name}”：它启动时没能打开。");
    }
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
            files: s.site_files(),
        })
        .collect();
    write(ledger_own.as_ref().or(ledger_held.as_deref()), &parts, &app.data_dir, out)
}

/// A connection of its own to `system`'s database; `None` where it has none to be had (in memory).
fn own(system: &crate::System) -> crate::db::Result<Option<Connection>> {
    let path = system.read().path().map(String::from);
    match path.as_deref() {
        Some("") | None => Ok(None),
        // A reader cannot copy a SQLite file: `VACUUM INTO` counts as a write.
        Some(path) => Connection::open(path).map(Some),
    }
}

/// The archive: `backup.json` (`format` 1 is one database as `harness.db`, 2 the ledger and the systems, with the
/// systems' names and titles), the databases under their names, then the uploads, each folder under its name, then
/// the bytes of site files stored by reference (`files`), each folder under its name.
/// One system's bytes of site files an archive holds: those its copied database names (`blobs::each_namer`), each with
/// a site file that names it and whether that file's live copy or draft does.
struct Named<'a> {
    at: String,
    system: &'a str,
    dir: PathBuf,
    /// `hashes(hash, path, current)`, each hash once, in a database of its own on the disk (SQLite's private
    /// temporary one, gone when it is closed): never all in memory.
    hashes: Connection,
}

/// A writer that takes the SHA-256 of what goes through it.
struct Hashing<W>(W, sha2::Sha256);

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        let n = self.0.write(buf)?;
        self.1.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// What of system `name`'s site files' bytes (in `dir`) the rows of `conn` name (`blobs::each_namer`): each once, with a
/// file that names it, a live copy or draft first.
fn named_in<'a>(conn: &Connection, name: &'a str, dir: &Path) -> Result<Named<'a>, String> {
    let hashes = Connection::open("")
        .and_then(|h| h.execute_batch("CREATE TABLE hashes(hash TEXT PRIMARY KEY, path TEXT NOT NULL, current INTEGER NOT NULL) WITHOUT ROWID").map(|()| h))
        .map_err(|e| fail(&e))?;
    // The first file that names it, unless a later one is a live copy or draft and the first is not.
    let mut put = hashes
        .prepare("INSERT INTO hashes(hash, path, current) VALUES (?1, ?2, ?3) ON CONFLICT(hash) DO UPDATE SET path = excluded.path, current = 1 WHERE excluded.current = 1 AND current = 0")
        .map_err(|e| fail(&e))?;
    hashes.execute_batch("BEGIN").map_err(|e| fail(&e))?;
    crate::blobs::each_namer(conn, &mut |n| put.execute(crate::db::params![n.blob.blob.as_str(), n.path, n.current]).map(|_| true).map_err(|e| fail(&e)))?;
    drop(put);
    hashes.execute_batch("COMMIT").map_err(|e| fail(&e))?;
    Ok(Named { at: files_entry(name), system: name, dir: dir.to_path_buf(), hashes })
}

fn fail(e: &dyn std::fmt::Display) -> String {
    format!("写备份失败：{e}")
}

/// A backup being written. Uploads and the bytes of site files may go in first (`pack`), and each goes in once: a
/// restore packs them before it takes the writers, and once it holds them only its databases and what came since.
/// They never change under their names, and one that went since stays in the backup taken before, as a file
/// nobody named.
struct Archive<W: Write + Seek> {
    zip: zip::ZipWriter<W>,
    /// `packed(name)`: what is in, by its name in the archive, in a database of its own on the disk (SQLite's private
    /// temporary one, gone when it is closed): never all in memory.
    packed: Connection,
}

impl<W: Write + Seek> Archive<W> {
    fn new(out: W) -> Result<Self, String> {
        let packed = Connection::open("")
            .and_then(|p| p.execute_batch("CREATE TABLE packed(name TEXT PRIMARY KEY) WITHOUT ROWID").map(|()| p))
            .map_err(|e| fail(&e))?;
        Ok(Archive { zip: zip::ZipWriter::new(out), packed })
    }

    /// Whether `entry` is not in yet: it is from now on.
    fn first(&self, entry: &str) -> Result<bool, String> {
        self.packed.execute("INSERT OR IGNORE INTO packed(name) VALUES (?1)", [entry]).map(|n| n == 1).map_err(|e| fail(&e))
    }

    /// The manifest and the databases, then the uploads and bytes not packed yet; the archive is then whole.
    fn finish(mut self, dbs: &[(String, PathBuf)], format: u32, uploads: &[(String, PathBuf)], files: &[Named], systems: Vec<serde_json::Value>, as_is: bool) -> Result<(), String> {
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(true);
        let manifest = serde_json::json!({ "format": format, "app": "cms-harness", "version": env!("CARGO_PKG_VERSION"),
            "created_at": chrono_now(), "whole": dbs.iter().any(|(n, _)| n == LEDGER || n == OLD), "systems": systems });
        self.zip.start_file("backup.json", opts).map_err(|e| fail(&e))?;
        self.zip.write_all(serde_json::to_string_pretty(&manifest).unwrap_or_default().as_bytes()).map_err(|e| fail(&e))?;
        for (name, db) in dbs {
            self.zip.start_file(name.as_str(), opts).map_err(|e| fail(&e))?;
            std::io::copy(&mut std::fs::File::open(db).map_err(|e| fail(&e))?, &mut self.zip).map_err(|e| fail(&e))?;
        }
        self.pack(uploads, files, as_is)?;
        self.zip.finish().map_err(|e| fail(&e))?;
        Ok(())
    }

    /// The uploads of each folder of `uploads` and the bytes `files` name, those not in yet.
    fn pack(&mut self, uploads: &[(String, PathBuf)], files: &[Named], as_is: bool) -> Result<(), String> {
        // Uploads are already compressed images and PDFs: stored as they are.
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
        for (at, uploads) in uploads {
        // The site's files, then members' own (`m/`): each folder's names in order, a piece at a time.
        for (dir, under) in [(uploads.to_path_buf(), String::new()), (uploads.join(crate::media::MEMBER_DIR), format!("{}/", crate::media::MEMBER_DIR))] {
            crate::db::each_name_in(&dir, &upload_name_ok, &mut |name| {
                let entry = format!("{at}{under}{name}");
                if !self.first(&entry)? {
                    return Ok(());
                }
                self.zip.start_file(entry, stored).map_err(|e| fail(&e))?;
                std::io::copy(&mut std::fs::File::open(dir.join(&name)).map_err(|e| fail(&e))?, &mut self.zip).map_err(|e| fail(&e))?;
                Ok(())
            })?;
        }
    }
    // Each is read whole into the archive and its hash checked as it goes: bytes that a file's live copy or draft
    // names and that are missing, or are not what their name says, stop the backup and are named, rather than
    // giving an archive that restores a file with nothing behind it, or one no clean machine accepts. Bytes only an
    // earlier version or a hand edit names are left out and said in the log: nobody can put them back, and they
    // must not stop every backup after. So are any in the copy a restore takes first (`as_is`).
    for f in files {
        // By hash, a piece at a time; a path (of any length) is read only to say which file's bytes failed.
        let mut after = String::new();
        loop {
            let piece: Vec<(String, bool)> = f
                .hashes
                .prepare("SELECT hash, current FROM hashes WHERE hash > ?1 ORDER BY hash LIMIT 4096")
                .and_then(|mut s| s.query_map([&after], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
                .map_err(|e| fail(&e))?;
            let Some((last, _)) = piece.last() else { break };
            after = last.clone();
            for (hash, current) in &piece {
                use sha2::Digest;
                let Some(hash) = crate::site::BlobHash::parse(hash) else { continue };
                let name = format!("{}{}/{hash}", f.at, &hash.as_str()[..2]);
                if !self.first(&name)? {
                    continue;
                }
                let zip = &mut self.zip;
                // (why, whether its entry was begun)
                let packed: Result<(), (String, bool)> = match std::fs::File::open(crate::site::blob_path(&f.dir, &hash)) {
                    Err(e) => Err((format!("读不出来：{e}"), false)),
                    Ok(mut file) => {
                        zip.start_file(name, stored).map_err(|e| fail(&e))?;
                        let mut into = Hashing(&mut *zip, Default::default());
                        match std::io::copy(&mut file, &mut into) {
                            Err(e) => Err((format!("读不出来：{e}"), true)),
                            Ok(_) if hex::encode(into.1.finalize()) != hash.as_str() => Err(("和它的名字对不上，已经坏了".into(), true)),
                            Ok(_) => Ok(()),
                        }
                    }
                };
                let Err((why, begun)) = packed else { continue };
                let by: String = f.hashes.query_row("SELECT path FROM hashes WHERE hash = ?1", [hash.as_str()], |r| r.get(0)).map_err(|e| fail(&e))?;
                let said = format!("系统“{}”的站点文件“{by}”的内容（{}/{}/{hash}）{why}", f.system, crate::site::FILES_DIR, &hash.as_str()[..2]);
                if *current && !as_is {
                    return Err(format!("备份没有写成：{said}。重新上传这个文件，或者删掉它并发布，再备份。"));
                }
                if begun {
                    zip.abort_file().map_err(|e| fail(&e))?;
                }
                eprintln!("备份里没有带上{said}。");
            }
        }
    }
    Ok(())
    }
}

/// `<first two characters>/<sha256>`: where `site::blob_path` keeps bytes. The hash of a file is checked when it
/// is restored.
fn blob_name_ok(name: &str) -> Option<crate::site::BlobHash> {
    let (folder, hash) = name.split_once('/')?;
    crate::site::BlobHash::parse(hash).filter(|_| hash.starts_with(folder) && folder.len() == 2)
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
    /// The own data (`appdata`) of those systems of it that have some, by name.
    apps: Vec<(String, PathBuf)>,
    /// A system of it whose rows name bytes beside the database, where binaries go into rows now.
    needs_reader: Option<String>,
}

impl Unpacked {
    fn remove(&self) {
        self.ledger.iter().chain(self.systems.iter().map(|(_, _, f)| f)).chain(self.apps.iter().map(|(_, f)| f)).for_each(|f| remove_db(f));
    }

    /// Called just before the first database of it is put in, once nothing else can refuse the restore: when its
    /// rows name bytes beside the database (`needs_reader`), no release before the first that reads them
    /// (`blobs::FIRST_READER`) may run here from now on. A restore that is refused leaves the floor as it was.
    fn keep_out_older(&self, data_dir: &Path) -> Result<(), String> {
        let Some(sys) = &self.needs_reader else { return Ok(()) };
        crate::upgrade::raise_floor(data_dir, crate::blobs::FIRST_READER).map_err(|e| format!("{e}没有恢复。"))?;
        eprintln!("restore: system {sys}'s files are kept beside its database; this environment can no longer go back below {}", crate::blobs::FIRST_READER);
        Ok(())
    }

    /// The archive's own data of system `name`, if it has some.
    fn app(&self, name: &str) -> Option<&Path> {
        self.apps.iter().find(|(n, _)| n == name).map(|(_, f)| f.as_path())
    }
}

/// A system's name as an archive has it: `site`, or one a system may have.
fn system_named(name: &str) -> bool {
    name == SITE || crate::systems::check_name(name).is_ok()
}

/// What an entry of an archive is.
#[derive(Debug, PartialEq)]
enum Entry {
    /// The manifest, a folder.
    Other,
    /// A database, of which system: `None` the ledger.
    Db(Option<String>),
    /// A system's own data (`appdata`).
    App(String),
    /// An upload: of which system, its name under that system's uploads.
    Upload(String, String),
    /// The bytes of a site file stored by reference: of which system, their SHA-256.
    Blob(String, crate::site::BlobHash),
}

/// What an entry of an archive is; `None`: nothing of ours.
fn entry(name: &str) -> Option<Entry> {
    if name == LEDGER {
        return Some(Entry::Db(None));
    }
    if name == OLD {
        return Some(Entry::Db(Some(SITE.into())));
    }
    if ["backup.json", "uploads/", "systems/"].contains(&name) {
        return Some(Entry::Other);
    }
    if let Some(u) = name.strip_prefix("uploads/") {
        return kept_name(u).then(|| Entry::Upload(SITE.into(), u.to_string()));
    }
    let files = |rest: &str| rest.strip_prefix(crate::site::FILES_DIR)?.strip_prefix('/').map(String::from);
    let blob = |sys: &str, at: String| match at.is_empty() || (at.len() == 3 && at.ends_with('/')) {
        true => Some(Entry::Other),
        false => blob_name_ok(&at).map(|hash| Entry::Blob(sys.into(), hash)),
    };
    if let Some(at) = files(name) {
        return blob(SITE, at);
    }
    let rest = name.strip_prefix("systems/")?;
    let (sys, rest) = rest.split_once('/')?;
    if !system_named(sys) {
        return None;
    }
    if let Some(at) = files(rest).filter(|_| sys != SITE) {
        return blob(sys, at);
    }
    match rest {
        "" | "uploads/" => Some(Entry::Other),
        "data.db" => Some(Entry::Db(Some(sys.into()))),
        "app.db" => Some(Entry::App(sys.into())),
        _ => rest.strip_prefix("uploads/").filter(|u| kept_name(u) && sys != SITE).map(|u| Entry::Upload(sys.into(), u.to_string())),
    }
}

/// Where system `name`'s uploads go in `data_dir`.
fn uploads_of(data_dir: &Path, name: &str) -> PathBuf {
    if name == SITE { data_dir.join("uploads") } else { data_dir.join("systems").join(name).join("uploads") }
}

/// Checks `archive` and unpacks it, an entry at a time (an archive is never in memory, whatever its size; what it
/// may unpack to is what the disk has room for): the databases to temporary files beside where they go in `data_dir` (each opened
/// once, so each is a working one, and a ledger has at least one builder), uploads into each system's uploads
/// (they are named by content, so existing files are never overwritten with something else). `only`: of that
/// system alone, out of a backup of one system or of the whole; else the whole, which a backup of one system is
/// not.
pub fn unpack<R: Read + Seek>(archive: R, data_dir: &Path, only: Option<&str>) -> Result<Unpacked, String> {
    let mut zip = zip::ZipArchive::new(archive).map_err(|e| unreadable(&e))?;
    let mut total = 0u64;
    // (entry, of which system: `None` the ledger)
    let mut dbs: Vec<(String, Option<String>)> = vec![];
    let mut upload_names: Vec<(String, String, String)> = vec![];
    let mut blobs: Vec<(String, String, crate::site::BlobHash)> = vec![];
    let mut apps: Vec<String> = vec![];
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i).map_err(|e| unreadable(&e))?;
        total = total.saturating_add(f.size());
        let name = f.name().map_err(|e| unreadable(&e))?.to_string();
        match entry(&name) {
            None => return Err(format!("备份里有不认识的文件“{name}”：这不是 CMS Harness 导出的备份。")),
            Some(Entry::Other) => {}
            Some(Entry::Db(of)) => dbs.push((name.clone(), of)),
            Some(Entry::App(sys)) => apps.push(sys),
            Some(Entry::Upload(sys, u)) => upload_names.push((name.clone(), sys, u)),
            Some(Entry::Blob(sys, hash)) => blobs.push((name.clone(), sys, hash)),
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
    // What each entry says it holds is all it is read for (the zip reader stops at it), so the sum is what it costs.
    let room = crate::blobs::room(data_dir)?;
    if total > room {
        let mb = |n: u64| n.div_ceil(1 << 20);
        return Err(format!("备份解压后有 {} MB，这台服务器的磁盘上还能放 {} MB（要留出 2 GB）：没有恢复。", mb(total), mb(room)));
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
    let mut unpacked = Unpacked { ledger: None, systems: vec![], apps: vec![], needs_reader: None };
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
                if apps.contains(sys) {
                    unpacked.apps.push((sys.clone(), crate::appdata::path(data_dir, sys).with_extension(&suffix)));
                }
            }
        }
    }
    // From before systems, the one database is the ledger too.
    if old && only.is_none() {
        unpacked.ledger = Some(crate::store::ledger_file(data_dir).with_extension(&suffix));
    }
    let checked = (|| -> Result<(), String> {
        let unreadable = |e: &dyn std::fmt::Display| format!("备份里的数据库打不开：{e}");
        for (sys, _, to) in &unpacked.systems {
            if old {
                // One database from before systems: the ledger is made from it, then taken out of it.
                put_entry(&mut zip, OLD, to)?;
                let conn = crate::store::setup(crate::store::setup_ledger(crate::store::connect(&to.to_string_lossy()).map_err(|e| unreadable(&e))?).map_err(|e| unreadable(&e))?).map_err(|e| unreadable(&e))?;
                if let Some(ledger) = &unpacked.ledger {
                    crate::store::write_ledger(&conn, ledger)?;
                }
                crate::store::take_ledger_out(&conn)?;
                conn.checkpoint().map_err(|e| e.to_string())?;
            } else {
                put_entry(&mut zip, &db_entry(sys), to)?;
            }
        }
        if let Some(ledger) = &unpacked.ledger {
            if !old {
                put_entry(&mut zip, LEDGER, ledger)?;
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
        for (sys, to) in &unpacked.apps {
            put_entry(&mut zip, &app_entry(sys), to)?;
            Connection::open(to).and_then(|c| c.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))).map_err(|e| unreadable(&e))?;
        }
        Ok(())
    })();
    // Rows that name bytes beside the database, restored where binaries go into rows: no release before the first
    // that reads them may run here from now on (`keep_out_older`, once nothing else can refuse). A program older
    // than that cannot keep them out (a floor above itself would keep it out too), so it restores none of it.
    let checked = checked.and_then(|()| {
        if crate::blobs::on_disk(data_dir) {
            return Ok(());
        }
        for (sys, _, db) in &unpacked.systems {
            let conn = Connection::open(db).map_err(|e| format!("备份里的数据库打不开：{e}"))?;
            let mut any = false;
            crate::blobs::each_namer(&conn, &mut |_| {
                any = true;
                Ok(false)
            })?;
            if any {
                unpacked.needs_reader = Some(sys.clone());
                break;
            }
        }
        let (me, first) = (crate::upgrade::me(), crate::blobs::FIRST_READER);
        match unpacked.needs_reader.is_some() && crate::upgrade::older(&me, first) {
            true => Err(format!("这个备份里有存在数据库旁边的文件，要 {first} 或更新的版本才能恢复；这个程序是 {me}：没有恢复，数据和之前一样。")),
            false => Ok(()),
        }
    });
    if let Err(e) = checked {
        unpacked.remove();
        return Err(e);
    }
    // An upload is named by what it holds, so one there already is left; one cut short (the disk filled) never
    // takes its name, nor do the databases stay behind.
    let uploaded = upload_names.iter().filter(|(_, sys, _)| unpacked.systems.iter().any(|(s, _, _)| s == sys)).try_for_each(|(entry, sys, name)| {
        let uploads = uploads_of(data_dir, sys);
        crate::store::private_dir(&uploads.join(crate::media::MEMBER_DIR)).map_err(|e| format!("创建上传目录失败：{e}"))?;
        let to = uploads.join(name);
        if to.exists() {
            return Ok(());
        }
        let part = data_dir.join(format!(".restore-{}.part", rand_suffix()));
        let put = put_entry(&mut zip, entry, &part).and_then(|()| std::fs::rename(&part, &to).map_err(|e| format!("写入“{}”失败：{e}", to.display())));
        if put.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        put
    });
    if let Err(e) = uploaded {
        unpacked.remove();
        return Err(e);
    }
    // Each is checked against its name before it is put where a site file reads it, and put as a new file even
    // where the same bytes are there already: a running server's sweep then leaves it until the restored rows name
    // it (`blobs::sweep_now`). All of them are on the disk before the restored databases take their place.
    let mut put: std::collections::BTreeMap<PathBuf, Vec<crate::blobs::Written>> = Default::default();
    for (entry, sys, hash) in blobs.iter().filter(|(_, sys, _)| unpacked.systems.iter().any(|(s, _, _)| s == sys)) {
        let files = crate::site::files_dir(data_dir, sys);
        let written = crate::blobs::Writer::new(&files).and_then(|mut w| {
            let mut f = zip.by_name(entry).map_err(|e| unreadable(&e))?;
            std::io::copy(&mut f, &mut w).map_err(|e| unreadable(&e))?;
            w.finish_checked(hash).map_err(|_| format!("备份里的“{entry}”和它的名字对不上：备份已损坏，没有恢复。"))
        });
        match written {
            Ok(w) => put.entry(files).or_default().push(w),
            Err(e) => {
                unpacked.remove();
                return Err(e);
            }
        }
    }
    for (files, written) in put {
        if let Err(e) = crate::blobs::place(&files, written) {
            unpacked.remove();
            return Err(e);
        }
    }
    Ok(unpacked)
}

fn unreadable(e: &dyn std::fmt::Display) -> String {
    format!("备份文件读不出来：{e}。请选择 CMS Harness 导出的 zip 备份。")
}

/// Entry `name` of `zip` into a new file `to`, a buffer at a time. No more than the entry says it holds is read: the
/// zip reader refuses one that inflates past it.
fn put_entry<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, name: &str, to: &Path) -> Result<(), String> {
    let mut f = zip.by_name(name).map_err(|e| unreadable(&e))?;
    let mut out = crate::store::private_file(to).map_err(|e| format!("写入“{}”失败：{e}", to.display()))?;
    std::io::copy(&mut f, &mut out).map_err(|e| unreadable(&e))?;
    Ok(())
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

/// Puts an unpacked database in for `conn`, whose writer the caller holds: the file swapped (the connection closed
/// first and opened again on the one put in). `saved` is said when it fails.
fn put(conn: &mut Connection, from: &Path, saved: &Path, ledger: bool) -> Result<(), String> {
    let path = PathBuf::from(conn.path().unwrap_or_default());
    // Close the old connection before its files are replaced.
    *conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
    let swapped = swap_file(from, &path);
    // Whatever happened, a database is open again: the backup's, or the old one if the swap failed.
    let p = path.to_string_lossy();
    *conn = if ledger { crate::store::open_ledger(&p) } else { crate::store::open(&p) }.map_err(|e| format!("打开恢复后的数据库失败：{e}。恢复前的备份在 {}。", saved.display()))?;
    swapped
}

/// System `name`'s own data file with no other program on it (`appdata::unheld`), the harness's own connections
/// closed: asked before a restore changes anything, as `put_app` moves the file from under whoever has it open.
fn own_unheld(home: &Path, name: &str) -> Result<(), String> {
    crate::appdata::file(home, name).map_or(Ok(()), |f| crate::appdata::unheld(&f)).map_err(|e| format!("没有恢复，什么都没有改：{e}。"))
}

/// System `name`'s own data as the archive has it (`from`), with no connection open on it: what is there now is set
/// aside as `app.db.before-restore-<time>` beside it (never deleted), then the archive's is moved in. An archive
/// without one (an older one, or of a system that had none) leaves none there: the data and the back end restored
/// are of one moment, and the published migrations make its tables again, empty, when it is next used.
fn put_app(home: &Path, name: &str, from: Option<&Path>) -> Result<(), String> {
    // Where the system's own data is now: a file the environment names, or nowhere here (a server's database is
    // left as it is).
    let Some(at) = crate::appdata::file(home, name) else {
        if from.is_some() {
            eprintln!("restore: system {name}'s own tables are in a database on a server, left as it is; the copy of them in the backup was not put in");
        }
        return Ok(());
    };
    if at.exists() {
        let stamp = chrono_now().replace(':', "-");
        let mut aside = at.with_file_name(format!("app.db.before-restore-{stamp}"));
        if aside.exists() {
            aside = at.with_file_name(format!("app.db.before-restore-{stamp}-{}", rand_suffix()));
        }
        crate::appdata::relocate(&at, &aside).map_err(|e| format!("系统“{name}”自己的数据没能放到一边：{e}"))?;
    }
    from.map_or(Ok(()), |f| crate::appdata::relocate(f, &at).map_err(|e| format!("换上系统“{name}”备份里自己的数据失败：{e}")))
}

/// A backup of the ledger and these systems as they are now, before a restore replaces them:
/// `<data>/backups/<name>-<time>.zip`.
/// The backup a restore takes of what it replaces, begun before the writers are taken: the uploads of `systems`
/// and the bytes their rows name now go in on readers (`Archive::pack`), so that reading and hashing them holds
/// no write. Kept as `<data>/backups/<name>-<time>.zip`.
struct Before {
    path: PathBuf,
    archive: Option<Archive<std::fs::File>>,
    kept: bool,
}

/// Not finished: not kept.
impl Drop for Before {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Before {
    fn begin(data_dir: &Path, name: &str, systems: &[&crate::System]) -> Result<Before, String> {
        let dir = data_dir.join("backups");
        crate::store::private_dir(&dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
        let path = dir.join(format!("{name}-{}.zip", chrono_now().replace(':', "-")));
        let file = crate::store::private_file(&path).map_err(|e| fail(&e))?;
        let mut before = Before { path, archive: Some(Archive::new(file)?), kept: false };
        for s in systems {
            let named = named_in(&s.read(), &s.name, &s.site_files())?;
            if let Some(a) = before.archive.as_mut() {
                a.pack(&[(uploads_entry(&s.name), s.uploads())], &[named], true)?;
            }
        }
        Ok(before)
    }

    /// The rest, with the writers held (`held`): their databases, and what came since `begin`.
    fn finish(mut self, app: &crate::App, titles: &[(String, String)], ledger: Option<&Connection>, held: &[(&crate::System, &Connection)]) -> Result<PathBuf, String> {
        let parts: Vec<Part> = held
            .iter()
            .map(|(s, c)| Part { name: &s.name, title: titles.iter().find(|(n, _)| *n == s.name).map_or(s.name.as_str(), |(_, t)| t.as_str()), conn: c, uploads: s.uploads(), files: s.site_files() })
            .collect();
        let archive = self.archive.take().ok_or("备份已经写过了")?;
        write_with(ledger, &parts, &app.data_dir, archive, true)?;
        self.kept = true;
        Ok(self.path.clone())
    }
}

/// Where the automatic backup before a restore goes: `<data>/backups/before-restore-<time>.zip`,
/// of an environment that is its `ledger` and system `site` alone.
pub fn safety_copy(ledger: &Connection, site: &Connection, data_dir: &Path) -> Result<PathBuf, String> {
    kept(data_dir, "before-restore", |file| write_with(Some(ledger), &[site_part(site, data_dir)], data_dir, Archive::new(file)?, true))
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
        sys.fns.clear();
    }
    crate::site::forget_checks(conn);
    crate::changes::sync_all_indexes(conn)
}

/// Restores a running server's whole environment: unpacks and checks the archive, saves a backup of the current
/// environment, then puts the backup's databases in while holding the writers (it closes the readers, swaps the
/// files and reopens them). Each system
/// of the archive goes into the system of its name, kept where it is now; one the harness does not hold is made,
/// a SQLite file of its own; one the harness holds and the archive does not is taken out of it (its data stays
/// where it was, and in the backup taken before). Each restored system's own data is put back as the archive has
/// it (`put_app`). Returns where the backup of the old environment went.
pub fn restore_live<R: Read + Seek>(app: &crate::App, archive: R) -> Result<PathBuf, String> {
    let systems = app.systems();
    let in_memory = |conn: &Connection| conn.path() == Some("");
    // Asked of a reader: a writer may be busy for a while yet, and nothing below waits for one before it must.
    if in_memory(&app.ledger().read()) || systems.iter().any(|s| in_memory(&s.read())) {
        return Err("这个数据库在内存里，不能恢复。".into());
    }
    let unpacked = unpack(archive, &app.data_dir, None)?;
    let Some(ledger_file) = unpacked.ledger.clone() else {
        unpacked.remove();
        return Err("这是一个系统的备份，不是整个环境的。".into());
    };
    // Where each held system is kept and what it is called, as the ledger has it before it is replaced (and before
    // its readers are paused: a read would wait for the writer held below).
    let listed = crate::systems::locations(&app.ledger().read());
    let titles = crate::systems::titles(&app.ledger().read());
    // A system listed but not held (it did not open at start) would be in no backup taken now, and gone from the
    // list afterwards with its data left behind: nothing is done until it opens again.
    if let Some((name, _)) = listed.iter().find(|(n, _)| !systems.iter().any(|s| s.name == *n)) {
        unpacked.remove();
        return Err(format!("系统“{name}”启动时没能打开，现在恢复整个环境会把它的数据丢在一边：先让它能打开（看服务器日志），再恢复。"));
    }
    // The uploads and the bytes the rows name go into the backup of what is replaced while nothing is held.
    let before = match Before::begin(&app.data_dir, "before-restore", &systems.iter().map(|s| &**s).collect::<Vec<_>>()) {
        Ok(b) => b,
        Err(e) => {
            unpacked.remove();
            return Err(e);
        }
    };
    // No reader stays on a file that is about to go: they are closed, and open again on the one put in. Before the
    // writers are taken: a run on a reader that goes on to write waits for the writer, and is waited for. The
    // systems' writers are taken before the ledger's, as everywhere (`App::ledger`).
    let _closed: Vec<crate::Paused> = systems.iter().map(|s| s.pause_readers()).collect();
    let _closed_ledger = app.ledger().pause_readers();
    let mut held: Vec<crate::Writer> = systems.iter().map(|s| s.conn()).collect();
    // Their own data closed too, each after its writer and before the ledger's, before anything changes: it is
    // moved from under them.
    let restored = |s: &crate::System| unpacked.systems.iter().any(|(n, _, _)| *n == s.name);
    let closed_apps: Result<Vec<_>, String> = systems.iter().filter(|s| restored(s)).map(|s| s.close_app()).collect();
    let _closed_apps = match closed_apps {
        Ok(c) => c,
        Err(e) => {
            unpacked.remove();
            return Err(e);
        }
    };
    // Another program on the own data of a system restored (held now, or made: what is left at its place is set
    // aside too): nothing changes (`own_unheld`).
    if let Err(e) = unpacked.systems.iter().try_for_each(|(name, _, _)| own_unheld(&app.data_dir, name)) {
        unpacked.remove();
        return Err(e);
    }
    let mut ledger = app.ledger().conn();
    let went_to: Vec<Vec<(String, String)>> = held.iter().map(|c| crate::services::hosts(c)).collect();
    let pairs: Vec<(&crate::System, &Connection)> = systems.iter().zip(&held).map(|(s, c)| (&**s, &**c)).collect();
    let saved = match before.finish(app, &titles, Some(&ledger), &pairs) {
        Ok(p) => p,
        Err(e) => {
            unpacked.remove();
            return Err(e);
        }
    };
    if let Err(e) = unpacked.keep_out_older(&app.data_dir) {
        unpacked.remove();
        return Err(e);
    }
    // Each of the archive's systems, then the ledger.
    let mut made: Vec<(String, String, Connection)> = vec![];
    let mut done = Ok(());
    for (name, title, file) in &unpacked.systems {
        done = match systems.iter().position(|s| s.name == *name) {
            Some(i) => put(&mut held[i], file, &saved, false),
            None => {
                let at = crate::store::system_file(&app.data_dir, name);
                // Whatever is already there (a system's data the ledger lost) is kept beside it, never replaced.
                let aside = || -> Result<(), String> {
                    if at.exists() {
                        let to = at.with_file_name(format!("data.db.before-restore-{}-{}", chrono_now().replace(':', "-"), rand_suffix()));
                        std::fs::rename(&at, &to).map_err(|e| format!("“{name}”的位置上已经有数据，没能放到一边：{e}"))?;
                    }
                    Ok(())
                };
                aside().and_then(|()| swap_file(file, &at)).and_then(|()| crate::store::open(&at.to_string_lossy()).map_err(|e| format!("打开恢复后的数据库失败：{e}")).map(|c| made.push((name.clone(), title.clone(), c))))
            }
        };
        if done.is_err() {
            break;
        }
    }
    // What was drawn and cached from a database swapped above is of the one before it: forgotten now, before any
    // step below can fail and leave it (`settle` does it again for the systems it reaches).
    for (i, sys) in systems.iter().enumerate() {
        sys.cache.clear();
        sys.fns.clear();
        crate::site::forget_checks(&held[i]);
    }
    for (_, _, conn) in &made {
        crate::site::forget_checks(conn);
    }
    let ledger_in = done
        .and_then(|()| put(&mut ledger, &ledger_file, &saved, true))
        .and_then(|()| unpacked.systems.iter().try_for_each(|(name, _, _)| put_app(&app.data_dir, name, unpacked.app(name))));
    unpacked.remove();
    ledger_in.map_err(|e| format!("{e}。恢复只做了一部分：恢复前的整个环境备份在 {}，用它再恢复一次就回到恢复之前。", saved.display()))?;
    // The ledger lists the systems there are now, each where it is kept: a held one where it was, a new one in its file.
    let fail = |e: crate::db::Error| format!("恢复后记下系统失败：{e}");
    let names: Vec<&String> = unpacked.systems.iter().map(|(n, _, _)| n).collect();
    for (name, title, _) in &unpacked.systems {
        // A held one stays where it is kept; one made here is in its own file.
        let held_here = systems.iter().any(|s| s.name == *name);
        let location = listed.iter().find(|(n, _)| n == name && held_here).map_or(format!("systems/{name}/data.db"), |(_, l)| l.clone());
        // An archive that names no title for it (one from before systems) keeps the one it has here.
        let title = if title == name { titles.iter().find(|(n, _)| n == name).map_or(title, |(_, t)| t) } else { title };
        ledger
            .execute(
                "INSERT INTO systems(name, title, engine, location) VALUES (?1, ?2, 'sqlite', ?3) ON CONFLICT(name) DO UPDATE SET engine = excluded.engine, location = excluded.location",
                crate::db::params![name, title, location],
            )
            .map_err(fail)?;
    }
    for (name, _) in crate::systems::locations(&ledger).into_iter().filter(|(n, _)| !names.contains(&n)) {
        ledger.execute("DELETE FROM systems WHERE name = ?1", [&name]).map_err(fail)?;
    }
    ledger.execute_batch(LOGINS).map_err(|e| format!("恢复后清理登录失败：{e}"))?;
    for (i, sys) in systems.iter().enumerate() {
        if names.contains(&&sys.name) {
            settle(Some(sys), &held[i], &app.data_dir, &went_to[i])?;
        } else {
            app.remove_system(&sys.name);
            crate::node::stop_system(&app.data_dir, &sys.name);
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
    // Readers and writers back, then each restored system as at start: what its own database has that the
    // archive's data.db lacks, and a release stopped between its two commits, are not left for the next start.
    drop((_closed_apps, _closed_ledger, _closed));
    crate::systems::hold_moves(app);
    for sys in app.systems().iter().filter(|s| names.contains(&&s.name)) {
        crate::owncoll::moved::catch_up_and_replay(app, sys);
    }
    Ok(saved)
}

/// Restores system `name` alone, out of a backup of it or of the whole environment, leaving the ledger and every
/// other system as they are. A system the harness no longer holds (deleted) is made again from it, a SQLite file of
/// its own. Returns where the backup of what it replaced went, or, for one made again, where it is.
pub fn restore_system_live<R: Read + Seek>(app: &crate::App, name: &str, archive: R) -> Result<PathBuf, String> {
    if !system_named(name) {
        return Err(format!("没有叫“{name}”的系统。"));
    }
    let Some(sys) = app.system(name) else {
        let at = crate::store::system_file(&app.data_dir, name);
        if at.exists() {
            return Err(format!("“{name}”的位置（{}）上已经有数据了，没有动它。", at.display()));
        }
        let unpacked = unpack(archive, &app.data_dir, Some(name))?;
        let (_, title, file) = &unpacked.systems[0];
        let opened = own_unheld(&app.data_dir, name)
            .and_then(|()| unpacked.keep_out_older(&app.data_dir))
            .and_then(|()| swap_file(file, &at))
            .and_then(|()| put_app(&app.data_dir, name, unpacked.app(name)))
            .and_then(|()| crate::store::open(&at.to_string_lossy()).map_err(|e| format!("打开恢复后的数据库失败：{e}")));
        unpacked.remove();
        let conn = opened?;
        settle(None, &conn, &app.data_dir, &[])?;
        app.ledger()
            .conn()
            .execute("INSERT INTO systems(name, title, engine, location) VALUES (?1, ?2, 'sqlite', ?3)", crate::db::params![name, title, format!("systems/{name}/data.db")])
            .map_err(|e| format!("记下系统失败：{e}"))?;
        let sys = Arc::new(crate::System::new(name, app.data_dir.clone(), app.data_dir.join("systems").join(name), conn));
        app.add_system(sys.clone());
        crate::owncoll::moved::catch_up_and_replay(app, &sys);
        return Ok(at);
    };
    if sys.read().path() == Some("") {
        return Err("这个数据库在内存里，不能恢复。".into());
    }
    let unpacked = unpack(archive, &app.data_dir, Some(name))?;
    let titles = crate::systems::titles(&app.ledger().read());
    let before = match Before::begin(&app.data_dir, &format!("before-restore-{name}"), &[&sys]) {
        Ok(b) => b,
        Err(e) => {
            unpacked.remove();
            return Err(e);
        }
    };
    let _closed = sys.pause_readers();
    let mut conn = sys.conn();
    let _closed_app = match sys.close_app() {
        Ok(c) => c,
        Err(e) => {
            unpacked.remove();
            return Err(e);
        }
    };
    if let Err(e) = own_unheld(&sys.home, name) {
        unpacked.remove();
        return Err(e);
    }
    let went_to = crate::services::hosts(&conn);
    let saved = match before.finish(app, &titles, None, &[(&sys, &conn)]) {
        Ok(p) => p,
        Err(e) => {
            unpacked.remove();
            return Err(e);
        }
    };
    let put_in = unpacked
        .keep_out_older(&app.data_dir)
        .and_then(|()| put(&mut conn, &unpacked.systems[0].2, &saved, false))
        .and_then(|()| put_app(&app.data_dir, name, unpacked.app(name)));
    unpacked.remove();
    put_in?;
    settle(Some(&sys), &conn, &app.data_dir, &went_to)?;
    // As `restore_live` does.
    drop((conn, _closed_app, _closed));
    crate::owncoll::moved::catch_up_and_replay(app, &sys);
    Ok(saved)
}
