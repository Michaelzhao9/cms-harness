//! A binary site file's bytes beside the database (`site::Stored::Blob`): written so that no row ever names bytes
//! that are not on the disk, swept once nothing has named them for long, and the zips that come in in parts.

use crate::db::Connection;
use crate::site::{blob_path, Blob, BlobHash};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// The first release that reads a site file stored by reference. Once an environment can no longer go back below
/// it (its upgrade floor, `upgrade::State`), a binary's bytes are written beside the database.
/// This holds only while every release numbered 0.6.2 or higher is cut from a tree that has the reader, so no
/// hotfix at or above 0.6.2 may be cut from the old `main` without it.
pub const FIRST_READER: &str = "0.6.2";
/// The environment setting that has them written there before an upgrade confirms it: `HC_SITE_FILES=disk`, the
/// operator's word that no release below `FIRST_READER` runs on the data folder again.
pub const SETTING: &str = "HC_SITE_FILES";

/// Whether this environment (`home`, its data folder) writes a binary site file's bytes to `site-files`. Otherwise
/// a binary is base64 in its row, which every release reads, and today's byte limits hold (`closed`).
pub fn on_disk(home: &Path) -> bool {
    kept_why(home).0
}

/// `on_disk`, and why, in words: the setting (which raises the floor where it can), or how far back the folder may
/// still go (its upgrade floor); below the first reader, this release's rule (`ROWS`), the setting ignored.
pub fn kept_why(home: &Path) -> (bool, String) {
    let set = std::env::var(SETTING).is_ok_and(|v| v.trim() == "disk");
    match by_setting(home, set) {
        Ok(true) => return (true, format!("设了 {SETTING}=disk：这个数据文件夹从此不再退回到 {FIRST_READER} 之前的版本")),
        // Set, and refused for a reason other than this program's version: said as it is, not advised again.
        Err(e) if !rows_only() => return (false, format!("设了 {SETTING}=disk，但没能记下这个数据文件夹从此不再退回到 {FIRST_READER} 之前的版本：{e}")),
        _ => {}
    }
    let floor = crate::upgrade::State::load(home).ok().flatten().and_then(|s| s.floor);
    match floor {
        Some(f) if !crate::upgrade::older(&f, FIRST_READER) => (true, format!("这个数据文件夹最多退回到 {f}，那个版本读得了磁盘上的文件")),
        // Below the first reader, every folder alike. (One kept to the first reader, above, is a folder such a
        // program does not start on: only a test gets there with one.)
        _ if rows_only() => (false, format!("{}{ROWS}", if set { format!("这个版本不认 {SETTING}=disk。") } else { String::new() })),
        Some(f) => (false, format!("这个数据文件夹还能退回到 {f}，那个版本读不了磁盘上的文件；确认不再退回 {FIRST_READER} 之前的版本以后，设 {SETTING}=disk")),
        None => (false, format!("这个数据文件夹没有记下最多退回到哪个版本（{FIRST_READER} 之前建的，或者记录不在了）；确认不再退回 {FIRST_READER} 之前的版本以后，设 {SETTING}=disk")),
    }
}

/// What the server says at start of where a binary's bytes go (`on_disk`) and why: below the first reader, the same
/// everywhere (`rows_only`), so once; else once for each data folder, with how many systems it holds.
pub fn start_lines(app: &crate::App) -> Vec<String> {
    if rows_only() {
        return vec![format!("站点文件：{}。", kept_why(&app.data_dir).1)];
    }
    let mut homes: Vec<(PathBuf, usize)> = vec![];
    for s in app.systems() {
        match homes.iter_mut().find(|(home, _)| *home == s.home) {
            Some((_, n)) => *n += 1,
            None => homes.push((s.home.clone(), 1)),
        }
    }
    homes
        .into_iter()
        .map(|(home, n)| {
            let (on, why) = kept_why(&home);
            let at = if on { "磁盘上" } else { "数据库里（一次最多 50 MB）" };
            format!("站点文件（{}）：{n} 个系统存在{at}：{why}。", home.display())
        })
        .collect()
}

/// The setting (`set`), taken at its word: the floor rises to `FIRST_READER` before a byte goes beside the database,
/// so no release that would answer an error for such a file ever runs here. A program below `FIRST_READER` cannot
/// raise it that far (it would keep itself out too), so there the setting does nothing. An error says why it did not
/// take.
fn by_setting(home: &Path, set: bool) -> Result<bool, String> {
    if set { crate::upgrade::raise_floor(home, FIRST_READER).map(|()| true) } else { Ok(false) }
}

/// Why more than today's limits cannot come in while binaries go into rows (`on_disk` false): `what` says how
/// much there is.
pub fn closed(what: &str) -> String {
    if rows_only() {
        return format!("{what}：{ROWS}。");
    }
    format!("{what}，文件还存在数据库里，一次最多 50 MB、一个文件最多 5 MB。请运维设置 `{SETTING}=disk`（确认不再退回 {FIRST_READER} 之前的版本以后）；用应用内升级的服务器，确认新版以后会自动打开。")
}

/// Whether this program keeps every binary in its row, wherever it runs: it is below `FIRST_READER`, which it can
/// keep no data folder to (`by_setting`), so the setting does nothing and today's limits hold everywhere. What a
/// person reads then says what this release does, and leaves the rest to the next (`ROWS`).
pub fn rows_only() -> bool {
    crate::upgrade::older(&crate::upgrade::me(), FIRST_READER)
}

/// This release's rule where it keeps binaries in rows (`rows_only`), in the words a person reads.
pub const ROWS: &str = "这个版本的站点文件都存在数据库里：一次最多 50 MB，一个文件最多 5 MB，更大的放不进来；存在磁盘上、放得下更大的项目，是下一个版本的事";

/// The line the upload box shows: where a binary's bytes go.
pub fn kept_line(home: &Path) -> &'static str {
    if on_disk(home) { "文件存放：磁盘" } else { "文件存放：数据库（一次最多 50 MB）" }
}

/// Inside a `site-files` folder, what is not yet or no longer a blob (`<hh>/<hash>`): bytes on their way in, and
/// a blob taken aside by a sweep.
const TMP: &str = ".tmp";
/// Zips coming in in parts.
const PARTS: &str = ".parts";
/// When the tick last swept the folder.
const SWEPT: &str = ".swept";

fn failed(p: &Path, e: std::io::Error) -> String {
    format!("写入“{}”失败：{e}", p.display())
}

/// Bytes on their way into a `site-files` folder: written to a file of their own there while their hash is taken
/// (`finish`), then put under it (`place`). Dropped before that, they leave nothing.
pub struct Writer {
    tmp: Option<PathBuf>,
    file: std::io::BufWriter<std::fs::File>,
    sha: sha2::Sha256,
    size: u64,
}

impl Writer {
    pub fn new(files: &Path) -> Result<Writer, String> {
        let dir = files.join(TMP);
        crate::store::private_dir(&dir).map_err(|e| failed(&dir, e))?;
        let tmp = dir.join(format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>()));
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e| failed(&tmp, e))?;
        Ok(Writer { tmp: Some(tmp), file: std::io::BufWriter::with_capacity(256 << 10, file), sha: Default::default(), size: 0 })
    }

    /// How many bytes were written.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The bytes written, checked by nothing but their own hash, and not yet under their name: `place` puts them
    /// there.
    pub fn finish(self) -> Result<Written, String> {
        self.done(None)
    }

    /// `finish`, when the bytes must be `expected`; when they are not, nothing is kept.
    pub fn finish_checked(self, expected: &BlobHash) -> Result<Written, String> {
        self.done(Some(expected))
    }

    fn done(mut self, expected: Option<&BlobHash>) -> Result<Written, String> {
        use sha2::Digest;
        let tmp = self.tmp.clone().unwrap_or_default();
        self.file.flush().map_err(|e| failed(&tmp, e))?;
        let hash = BlobHash::parse(&hex::encode(std::mem::take(&mut self.sha).finalize())).ok_or("SHA-256 算错了")?;
        if expected.is_some_and(|e| *e != hash) {
            return Err(format!("内容和它的名字对不上：应是 {}，算出来是 {hash}。", expected.map(BlobHash::as_str).unwrap_or_default()));
        }
        Ok(Written { tmp: self.tmp.take(), blob: Blob { blob: hash, size: self.size } })
    }
}

/// Bytes in a `site-files` folder under a name of their own, checked, waiting for `place` to put them under their
/// hash. Dropped before that, they leave nothing.
pub struct Written {
    tmp: Option<PathBuf>,
    pub blob: Blob,
}

impl Written {
    /// The text written, read back from where it waits (a text a wrap keeps aside until it is staged).
    pub(crate) fn text(&self) -> Result<String, String> {
        let tmp = self.tmp.as_deref().ok_or("已经放好了，不在临时文件夹里")?;
        std::fs::read_to_string(tmp).map_err(|e| format!("读不了“{}”：{e}", tmp.display()))
    }
}

impl Drop for Written {
    fn drop(&mut self) {
        if let Some(tmp) = self.tmp.take() {
            let _ = std::fs::remove_file(tmp);
        }
    }
}

/// Puts bytes under their names, as every writer does: each flushed to the disk under its own name first, then
/// renamed, then the folders that hold the names flushed, all before a row names any of them. A power cut leaves a
/// temporary file (swept after a day), never a name holding less than its bytes. Many at once: a disk flushes what
/// it has already written fast, one at a time it does not. Each is a new file over any copy already there, with
/// the time now, so no sweep (another process's either) takes it before its row is written.
pub fn place(files: &Path, written: Vec<Written>) -> Result<Vec<Blob>, String> {
    if written.is_empty() {
        return Ok(vec![]);
    }
    let synced = |p: &Path| std::fs::File::open(p).and_then(|f| f.sync_all()).map_err(|e| format!("把“{}”写到磁盘上失败：{e}", p.display()));
    for w in &written {
        synced(w.tmp.as_deref().unwrap_or(files))?;
    }
    let mut dirs: BTreeSet<PathBuf> = files.parent().into_iter().map(Path::to_path_buf).chain([files.to_path_buf()]).collect();
    let mut out = Vec::with_capacity(written.len());
    for mut w in written {
        let to = blob_path(files, &w.blob.blob);
        if let Some(dir) = to.parent() {
            crate::store::private_dir(dir).map_err(|e| failed(dir, e))?;
            dirs.insert(dir.to_path_buf());
        }
        let tmp = w.tmp.clone().unwrap_or_default();
        std::fs::rename(&tmp, &to).map_err(|e| failed(&to, e))?;
        // A link to the file already under that name is left where it was by the rename (POSIX): it goes now.
        let _ = std::fs::remove_file(&tmp);
        w.tmp = None;
        out.push(w.blob.clone());
    }
    dirs.iter().try_for_each(|d| synced(d))?;
    Ok(out)
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        let n = self.file.write(buf)?;
        self.sha.update(&buf[..n]);
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(tmp) = self.tmp.take() {
            let _ = std::fs::remove_file(tmp);
        }
    }
}

/// Bytes put and flushed at once: a file written by itself.
pub fn put(files: &Path, bytes: &[u8]) -> Result<Blob, String> {
    let mut w = Writer::new(files)?;
    w.write_all(bytes).map_err(|e| failed(files, e))?;
    place(files, vec![w.finish()?])?.pop().ok_or_else(|| "没有放进去".into())
}

/// Bytes a row of another folder names, made ready to be put here too (`place`): linked where both are on one
/// disk, else copied, and made new (a link shares the time of the file it links), as `Writer::finish` makes them.
pub fn adopt(from: &Path, files: &Path, hash: &BlobHash) -> Result<Written, String> {
    let src = blob_path(from, hash);
    let dir = files.join(TMP);
    crate::store::private_dir(&dir).map_err(|e| failed(&dir, e))?;
    // Owned at once: a copy that fails half-way is removed with it.
    let mut w = Written { tmp: Some(dir.join(format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>()))), blob: Blob { blob: hash.clone(), size: 0 } };
    let tmp = w.tmp.clone().unwrap_or_default();
    std::fs::hard_link(&src, &tmp)
        .or_else(|_| std::fs::copy(&src, &tmp).map(drop))
        .and_then(|_| {
            let f = std::fs::File::options().append(true).open(&tmp)?;
            f.set_modified(SystemTime::now())?;
            w.blob.size = f.metadata()?.len();
            Ok(())
        })
        .map_err(|e| failed(&tmp, e))?;
    Ok(w)
}

/// How many bytes may still be written where `dir` is, leaving 2 GiB of its disk free for the databases to go on
/// writing. A share of the disk instead would keep tens of gigabytes back on a large one, and refuse a small restore
/// on a disk with plenty free.
pub fn room(dir: &Path) -> Result<u64, String> {
    // The folder may not be there yet: the disk it will be on.
    let at = dir.ancestors().find(|a| a.exists()).unwrap_or(dir);
    let free = disk(at).map_err(|e| format!("看不了“{}”所在磁盘的空间：{e}", at.display()))?;
    Ok(free.saturating_sub(2u64 << 30))
}

/// The bytes free on the disk `at` is on, to whoever is not its administrator.
#[cfg(unix)]
fn disk(at: &Path) -> std::io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(at.as_os_str().as_bytes())?;
    // SAFETY: `c` is a NUL-terminated path and `s` a struct the call fills in.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    #[allow(clippy::unnecessary_cast)]
    Ok(s.f_bavail as u64 * s.f_frsize as u64)
}

#[cfg(not(unix))]
fn disk(_: &Path) -> std::io::Result<u64> {
    Ok(u64::MAX)
}

/// A blob no row names is removed once it is older than this: a database copy kept from before (a nightly backup,
/// the copy an upgrade keeps to switch back to) still finds its bytes.
pub const GRACE: Duration = Duration::from_secs(30 * 24 * 3600);
/// Bytes on their way in, and a zip coming in in parts, untouched this long are left over from something that
/// stopped.
const STALE: Duration = Duration::from_secs(24 * 3600);
/// How often the tick sweeps a folder.
const EVERY: Duration = Duration::from_secs(3600);

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn older(p: &Path, limit: Duration) -> bool {
    modified(p).and_then(|t| t.elapsed().ok()).is_some_and(|age| age > limit)
}

/// The entries of folder `dir`: (name, path).
fn entries(dir: &Path) -> Vec<(String, PathBuf)> {
    std::fs::read_dir(dir).into_iter().flatten().filter_map(|e| e.ok()).filter_map(|e| Some((e.file_name().into_string().ok()?, e.path()))).collect()
}

/// The tick's sweep of system `sys`'s `site-files` (`sweep_now`), at most once an hour. Bytes a sweep that stopped
/// had taken aside are put back on every tick, the first as the server starts (`put_back`).
pub fn sweep(sys: &crate::System) -> Result<usize, String> {
    let files = sys.site_files();
    put_back(&files, GRACE);
    let recent = modified(&files.join(SWEPT)).and_then(|t| t.elapsed().ok()).is_some_and(|age| age < EVERY);
    if !files.is_dir() || recent {
        return Ok(0);
    }
    std::fs::write(files.join(SWEPT), b"").map_err(|e| failed(&files, e))?;
    leftovers(&sys.home);
    sweep_with(sys, GRACE, &mut |_| {})
}

/// A sweep that stopped between taking a blob aside and putting it back: the blob, new since (a row may name it),
/// back in its place.
fn put_back(files: &Path, grace: Duration) {
    for (name, p) in entries(&files.join(TMP)) {
        if let Some(hash) = name.strip_prefix("swept-").and_then(|r| BlobHash::parse(r.split('-').next().unwrap_or_default())) {
            let to = blob_path(files, &hash);
            if !to.exists() && !older(&p, grace) {
                let _ = to.parent().map_or(Ok(()), crate::store::private_dir).and_then(|_| std::fs::rename(&p, &to));
            }
        }
    }
}

/// What a restore left in the data folder `home` when it stopped: the archive the settings page was taking in
/// (`.restore-<hex>.zip`), and an upload on its way out of one (`.restore-<hex>.part`), untouched for a day.
fn leftovers(home: &Path) {
    for (name, p) in entries(home) {
        if name.starts_with(".restore-") && older(&p, STALE) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// `sweep_now` of system `sys`, its reader held only while what names a blob is read; `between` is called with each
/// blob it takes, between its first look and its taking aside.
pub fn sweep_with(sys: &crate::System, grace: Duration, between: &mut dyn FnMut(&Path)) -> Result<usize, String> {
    let named = named(&sys.read())?;
    sweep_named(&named, &sys.site_files(), grace, between)
}

/// Removes from `files` (a system's `site-files`) each blob that no row of `conn`, that system's database, names
/// and whose file is older than `grace`, and what was left over on its way in. Answers how many blobs went.
///
/// What names a blob: `NAMERS`. No other system's rows: no two systems share a folder (`site::files_dir`); a blob
/// moved to another system is a name of that system's own, which this one never removes. A command beside the server (a restore) puts each blob it is about
/// to name as a new file with the time now (`Writer::finish`, `adopt`), so a blob older than `grace` is never one
/// a row is about to name: an old one the restore names is written again first, and the sweep looks at the time of
/// what it takes once more after taking it aside.
pub fn sweep_now(conn: &Connection, files: &Path, grace: Duration) -> Result<usize, String> {
    sweep_named(&named(conn)?, files, grace, &mut |_| {})
}

fn sweep_named(named: &Connection, files: &Path, grace: Duration, between: &mut dyn FnMut(&Path)) -> Result<usize, String> {
    let is_named = |hash: &BlobHash| named.query_row("SELECT EXISTS (SELECT 1 FROM named WHERE hash = ?1)", [hash.as_str()], |r| r.get::<_, bool>(0)).map_err(|e| format!("读取哪些内容有引用失败：{e}"));
    put_back(files, grace);
    for (_, p) in entries(&files.join(TMP)) {
        if older(&p, STALE) {
            let _ = std::fs::remove_file(&p);
        }
    }
    let parts = files.join(PARTS);
    for (name, p) in entries(&parts) {
        // An upload is alive while its bytes keep coming: both its files go by the time of its `.part`.
        let id = name.split('.').next().unwrap_or_default();
        let bytes = parts.join(format!("{id}.part"));
        if older(if bytes.exists() { &bytes } else { &p }, STALE) {
            let _ = std::fs::remove_file(&p);
        }
    }
    let mut gone = 0;
    for (folder, dir) in entries(files) {
        if folder.len() != 2 || !dir.is_dir() {
            continue;
        }
        for (name, p) in entries(&dir) {
            let Some(hash) = BlobHash::parse(&name).filter(|h| h.as_str().starts_with(&folder)) else { continue };
            if !older(&p, grace) || is_named(&hash)? {
                continue;
            }
            between(&p);
            // Taken aside, then its time read again there: a writer that put a new copy in its place before it was
            // taken (another process, a restore) made it new, and it goes back.
            let aside = files.join(TMP).join(format!("swept-{hash}-{:016x}", rand::random::<u64>()));
            if crate::store::private_dir(&files.join(TMP)).and_then(|_| std::fs::rename(&p, &aside)).is_err() {
                continue;
            }
            if older(&aside, grace) {
                let _ = std::fs::remove_file(&aside);
                gone += 1;
            } else {
                let _ = std::fs::rename(&aside, &p);
            }
        }
    }
    Ok(gone)
}

/// Every row of a system's database that names bytes beside it, and nothing else does: a site file's live copy and
/// draft, each version of a file (the copy it put live and the one before it), and each hand edit's drafts of a
/// file (the one it replaced, and the one it had left once taken back). The sweep keeps what they name, a backup
/// packs it, a move carries it. Each table of a system's database was checked for others (come-whole notes, stage
/// B round 3); a new place that keeps a site file's stored form is added here.
/// (the file, its stored form, whether it is the file's live copy or draft.) A reference is short; a binary's
/// base64 is long and is not read (`octet_length` reads no text). A later release may add fields to a reference
/// (`Blob`): it stays far below the bound.
const NAMERS: &str = "SELECT path, published, 1 FROM site_files WHERE octet_length(published) < 4096 AND published LIKE '{%'
    UNION ALL SELECT path, draft, 1 FROM site_files WHERE octet_length(draft) < 4096 AND draft LIKE '{%'
    UNION ALL SELECT substr(target, 6), doc, 0 FROM versions WHERE target LIKE 'file:%' AND octet_length(doc) < 4096 AND doc LIKE '{%'
    UNION ALL SELECT substr(target, 6), prev, 0 FROM versions WHERE target LIKE 'file:%' AND octet_length(prev) < 4096 AND prev LIKE '{%'
    UNION ALL SELECT substr(s.value ->> '$.target', 6), d.value, 0
      FROM hand_edits, json_each(CASE WHEN json_valid(states) THEN states ELSE '[]' END) s, json_each(json_array(s.value ->> '$.draft', s.value ->> '$.left[0]')) d
      WHERE s.value ->> '$.target' LIKE 'file:%' AND octet_length(d.value) < 4096 AND d.value LIKE '{%'";

/// One row that names bytes (`NAMERS`): which, the site file it is of, and whether it is that file's live copy or
/// draft (else an earlier version, or a hand edit's).
pub(crate) struct Namer {
    pub blob: Blob,
    pub path: String,
    pub current: bool,
}

/// Each row of `conn` that names bytes (`NAMERS`), to `each` as it is read, never all at once: until `each` says
/// to stop.
pub(crate) fn each_namer(conn: &Connection, each: &mut dyn FnMut(Namer) -> Result<bool, String>) -> Result<(), String> {
    let fail = |e: crate::db::Error| format!("读取站点文件的引用失败：{e}");
    let mut stmt = conn.prepare(NAMERS).map_err(fail)?;
    stmt.each([], fail, |r| {
        let (path, json, current) = (r.get::<_, String>(0).map_err(fail)?, r.get::<_, String>(1).map_err(fail)?, r.get::<_, i64>(2).map_err(fail)? == 1);
        match serde_json::from_str::<Blob>(&json) {
            Ok(blob) => each(Namer { blob, path, current }),
            Err(_) => Ok(true),
        }
    })
}

/// Every blob a row of `conn` names (`NAMERS`), each once: a table `named(hash)` in a database of its own on the
/// disk (SQLite's private temporary one, gone when it is closed), never all in memory.
pub(crate) fn named(conn: &Connection) -> Result<Connection, String> {
    let fail = |e: crate::db::Error| format!("记下哪些内容有引用失败：{e}");
    let named = Connection::open("").and_then(|n| n.execute_batch("CREATE TABLE named(hash TEXT PRIMARY KEY) WITHOUT ROWID").map(|()| n)).map_err(fail)?;
    named.execute_batch("BEGIN").map_err(fail)?;
    each_namer(conn, &mut |n| named.execute("INSERT OR IGNORE INTO named(hash) VALUES (?1)", [n.blob.blob.as_str()]).map(|_| true).map_err(fail))?;
    named.execute_batch("COMMIT").map_err(fail)?;
    Ok(named)
}

/// The largest zip sent in one request: what the proxy in front lets through (the servers' nginx is set to
/// `client_max_body_size 64m`; its own default is 1 MB).
pub const MAX_ONE_REQUEST: usize = 64 << 20;
/// One piece of a zip coming in in parts: the page sends them in this size.
pub const PART: u64 = 16 << 20;
/// The most one piece may be.
pub const MAX_PART: u64 = 32 << 20;

/// A zip coming in in parts: what its first call said (`<id>.json` beside its bytes, `<id>.part`).
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Upload {
    pub size: u64,
    pub name: String,
    pub actor: String,
}

/// An upload's id is 32 lowercase hex characters, the only name a path is made of here.
fn id_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn part_files(files: &Path, id: &str) -> Result<(PathBuf, PathBuf), String> {
    if !id_ok(id) {
        return Err("没有这个上传。".into());
    }
    let dir = files.join(PARTS);
    Ok((dir.join(format!("{id}.json")), dir.join(format!("{id}.part"))))
}

/// Zips coming in in parts into one system at once.
pub const MAX_OPEN: usize = 4;
/// Zips one key or account sends in parts at once, into the whole environment: their oldest goes when they start
/// one more.
pub const MAX_OPEN_OF_ONE: usize = 2;

/// One start at a time: each counts what those before it hold.
static STARTING: Mutex<()> = Mutex::new(());

/// The zips coming in in parts into any system of the environment at `home`: (its `.json`, what it said, how many
/// of its bytes are here, when the last of them came).
fn open_uploads(home: &Path) -> Vec<(PathBuf, Upload, u64, SystemTime)> {
    let systems = std::fs::read_dir(home.join("systems")).into_iter().flatten().filter_map(|e| e.ok()?.file_name().into_string().ok());
    let mut out = vec![];
    for name in std::iter::once(crate::systems::SITE.to_string()).chain(systems) {
        for e in std::fs::read_dir(crate::site::files_dir(home, &name).join(PARTS)).into_iter().flatten().filter_map(|e| e.ok()) {
            let meta = e.path();
            let Some(up) = (meta.extension().is_some_and(|x| x == "json")).then(|| std::fs::read(&meta).ok()).flatten().and_then(|b| serde_json::from_slice::<Upload>(&b).ok()) else { continue };
            if let Ok(m) = std::fs::metadata(meta.with_extension("part")) {
                out.push((meta, up, m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
            }
        }
    }
    out
}

/// Starts a zip coming in in parts for `actor` into system `sys`: `size` bytes, named `name`. Refused before a byte
/// is sent when binaries go into rows and it is over today's 50 MB, when `MAX_OPEN` are coming into the system
/// already, or when the disk has no room for it beside what the zips still coming will write. The disk's room is
/// theirs as soon as they start. An actor who has `MAX_OPEN_OF_ONE` coming already loses the one whose bytes
/// came last longest ago.
pub fn start(sys: &crate::System, actor: &str, size: u64, name: &str) -> Result<String, String> {
    if size == 0 {
        return Err("压缩包是空的。".into());
    }
    let mb = |n: u64| n.div_ceil(1 << 20);
    if size > crate::site::MAX_BUNDLE_BYTES as u64 && !on_disk(&sys.home) {
        return Err(closed(&format!("这个压缩包有 {} MB", mb(size))));
    }
    let files = sys.site_files();
    let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    let mut open = open_uploads(&sys.home);
    let mut mine: Vec<(SystemTime, PathBuf)> = open.iter().filter(|(_, up, ..)| up.actor == actor).map(|(m, .., t)| (*t, m.clone())).collect();
    // Theirs past the cap with this one, the one whose bytes came last longest ago first.
    mine.sort();
    mine.truncate((mine.len() + 1).saturating_sub(MAX_OPEN_OF_ONE));
    let dropped: Vec<PathBuf> = mine.into_iter().map(|(_, m)| m).collect();
    open.retain(|(m, ..)| !dropped.contains(m));
    let here = files.join(PARTS);
    if open.iter().filter(|(m, ..)| m.parent() == Some(here.as_path())).count() >= MAX_OPEN {
        return Err(format!("这个系统已经有 {MAX_OPEN} 个压缩包在分段传：等它们传完、包进来再传（一天没动的会清掉）。"));
    }
    let held = open.iter().map(|(_, up, len, _)| up.size.saturating_sub(*len)).fold(0u64, u64::saturating_add);
    let room = room(&files)?;
    if size.saturating_add(held) > room {
        return Err(format!("磁盘空间不够：这个压缩包有 {} MB，还在传的压缩包还要占 {} MB，磁盘上还能放 {} MB（要留出 2 GB）。", mb(size), mb(held), mb(room)));
    }
    for m in dropped {
        let _ = std::fs::remove_file(m.with_extension("part"));
        let _ = std::fs::remove_file(m);
    }
    let id = format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>());
    let (meta, bytes) = part_files(&files, &id)?;
    crate::store::private_dir(&files.join(PARTS)).map_err(|e| failed(&files, e))?;
    let up = Upload { size, name: name.chars().take(200).collect(), actor: actor.to_string() };
    std::fs::write(&meta, serde_json::to_vec(&up).unwrap_or_default()).map_err(|e| failed(&meta, e))?;
    crate::store::private_file(&bytes).map_err(|e| failed(&bytes, e))?;
    Ok(id)
}

/// What upload `id` of system `sys` said it would be, and how many bytes of it are here; only for the one who
/// started it.
pub fn status(sys: &crate::System, actor: &str, id: &str) -> Result<(Upload, u64, PathBuf), String> {
    let (meta, bytes) = part_files(&sys.site_files(), id)?;
    let up: Upload = std::fs::read(&meta).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("没有这个上传：可能放了一天没传完，已经清掉了。")?;
    if up.actor != actor {
        return Err("没有这个上传。".into());
    }
    let len = std::fs::metadata(&bytes).map(|m| m.len()).map_err(|_| "没有这个上传。")?;
    Ok((up, len, bytes))
}

/// The uploads a piece is being written to just now: a second piece for one of them waits for none, it is refused.
static APPENDING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Held while a piece of an upload is written (`appending`).
pub struct Appending(String);

impl Drop for Appending {
    fn drop(&mut self) {
        APPENDING.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

/// Upload `id` held for one piece, or `None` while another piece of it is being written.
pub fn appending(id: &str) -> Option<Appending> {
    APPENDING.lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_string()).then(|| Appending(id.to_string()))
}

/// What became of a piece of an upload (`append`).
pub enum Appended {
    /// Added: the length now.
    Done(u64),
    /// Not where the bytes end (a piece sent again, or two at once): nothing added; the length now.
    Elsewhere(u64),
    Refused(String),
}

/// One piece of upload `id` of system `sys`, sent by `actor`, continuing at byte `at`: its bytes added to the
/// upload's as they arrive, never past the size it said. A piece cut off on the way leaves what arrived of it;
/// the page asks for the length and goes on from there.
pub async fn append(sys: std::sync::Arc<crate::System>, actor: String, id: String, at: u64, body: axum::body::Body) -> Appended {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let (up, _, bytes) = match status(&sys, &actor, &id) {
        Ok(s) => s,
        Err(e) => return Appended::Refused(e),
    };
    let len = || std::fs::metadata(&bytes).map(|m| m.len()).unwrap_or(0);
    let Some(_held) = appending(&id) else { return Appended::Elsewhere(len()) };
    let mut now = len();
    if at != now {
        return Appended::Elsewhere(now);
    }
    let mut out = match tokio::fs::OpenOptions::new().append(true).open(&bytes).await {
        Ok(f) => f,
        Err(e) => return Appended::Refused(failed(&bytes, e)),
    };
    let mut chunks = body.into_data_stream();
    while let Some(chunk) = chunks.next().await {
        let Ok(chunk) = chunk else { break };
        let n = chunk.len() as u64;
        if now + n > up.size || now + n - at > MAX_PART {
            let _ = out.flush().await;
            return Appended::Refused(format!("这一段太长：压缩包说它有 {} 字节，一段最多 {} MB。", up.size, MAX_PART >> 20));
        }
        if let Err(e) = out.write_all(&chunk).await {
            return Appended::Refused(failed(&bytes, e));
        }
        now += n;
    }
    match out.flush().await {
        Ok(()) => Appended::Done(now),
        Err(e) => Appended::Refused(failed(&bytes, e)),
    }
}

/// The bytes of a finished upload, to be read (`wrap::take`); refused while some are still to come.
pub fn finished(sys: &crate::System, actor: &str, id: &str) -> Result<PathBuf, String> {
    let (up, len, bytes) = status(sys, actor, id)?;
    match len == up.size {
        true => Ok(bytes),
        false => Err(format!("这个压缩包还没传完：{len} / {} 字节。", up.size)),
    }
}

/// An upload done with: its files go.
pub fn forget(sys: &crate::System, id: &str) {
    if let Ok((meta, bytes)) = part_files(&sys.site_files(), id) {
        let _ = std::fs::remove_file(meta);
        let _ = std::fs::remove_file(bytes);
    }
}

/// The systems a large zip is being taken into just now (by their folder): one at a time each.
static TAKING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Held while a zip is taken into a system (`taking`).
pub struct Taking(String);

impl Drop for Taking {
    fn drop(&mut self) {
        TAKING.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

/// System `sys` held for taking a zip in, or refused while another is being taken into it.
pub fn taking(sys: &crate::System) -> Result<Taking, String> {
    let at = sys.dir.to_string_lossy().into_owned();
    match TAKING.lock().unwrap_or_else(|e| e.into_inner()).insert(at.clone()) {
        true => Ok(Taking(at)),
        false => Err("这个系统正在包进另一个项目：等它好了再来。".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_raises_the_floor_where_it_can_and_does_nothing_where_it_cannot() {
        let home = std::env::temp_dir().join(format!("hc-setting-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&home).unwrap();
        let floor = || crate::upgrade::State::load(&home).unwrap().and_then(|s| s.floor);
        // A program below the first reader: no floor it may write keeps out a release that cannot read the files.
        crate::upgrade::as_version("0.6.1", || {
            assert!(by_setting(&home, true).is_err());
            assert!(crate::upgrade::raise_floor(&home, FIRST_READER).is_err());
        });
        assert_eq!(floor(), None);
        crate::upgrade::as_version(FIRST_READER, || {
            assert_eq!(by_setting(&home, false), Ok(false));
            assert_eq!(floor(), None);
            assert_eq!(by_setting(&home, true), Ok(true));
        });
        assert_eq!(floor().as_deref(), Some(FIRST_READER));
        assert!(on_disk(&home));
        // A state that cannot be read: the setting is refused with why, which `kept_why` says instead of advising it.
        let bad = home.join("bad");
        std::fs::create_dir_all(bad.join("versions")).unwrap();
        std::fs::write(bad.join("versions").join("state.json"), "not json").unwrap();
        crate::upgrade::as_version(FIRST_READER, || assert!(by_setting(&bad, true).is_err_and(|e| e.contains("state.json"))));
        let _ = std::fs::remove_dir_all(&home);
    }
}
