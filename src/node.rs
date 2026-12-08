//! A wrapped Next.js project's own server (`.next/standalone`), run here for the pages Next made on each request
//! (`next.per_request_pages`), where the server's environment turns it on for the system (`ON`). Off by default.
//!
//! The server comes in with the wrap as one archive (`pack`), a site file of the back end's folder (`bundle_path`):
//! drafted, published, versioned, backed up, moved and taken out with the release like the rest of the back end,
//! and never sent to a visitor (`site::kept_by_server`). Only the published one runs: unpacked under the data
//! folder by its hash (`unpack`), started by the first request that needs it, started again when it dies (soon
//! after, and later each time it dies again at once), stopped when another release is live (`tidy`, and the
//! request that finds it), when the system is deleted (`stop_system`) and when the harness stops (`stop_all`).
//! It ends by itself when the harness does, however that ends: it watches the pipe the harness holds (`WATCH`).
//!
//! It is given an environment of its own: nothing of the harness's but `PATH`, and what the server's environment
//! names for it (`child_env`). It runs as the harness's own user, so it can read what that user can.

use crate::site::{Blob, Mode, Stored};
use std::collections::HashMap;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// The systems whose wrapped Next.js servers run here: `HC_NODE=<system>[,<system>…]`.
pub const ON: &str = "HC_NODE";
/// The Node program: `HC_NODE_BIN`, else `node` on the `PATH`.
pub const BIN: &str = "HC_NODE_BIN";
/// What a system's server is given besides: `HC_NODE_ENV_<SYSTEM>__<NAME>=value` reaches it as `NAME=value`
/// (the system's name in capitals, `-` as `_`).
pub const ENV: &str = "HC_NODE_ENV_";
/// What the harness sets itself; the rest of its environment does not reach the server.
const SET: [&str; 4] = ["PATH", "NODE_ENV", "HOSTNAME", "PORT"];
/// What the archive says of itself, beside the server's files (`Meta`).
pub const META: &str = ".hc-next.json";
/// The folder of the back end that holds each surface's archive.
pub const DIR: &str = "_server/next";
/// How long a server has to start listening.
const READY: Duration = Duration::from_secs(30);
/// A server that dies sooner than this after it started is waited for before the next start, longer each time.
const STEADY: Duration = Duration::from_secs(10);
/// The longest of those waits.
const MOST_WAIT: Duration = Duration::from_secs(60);
/// The script every server is started with (`--require`), written beside the unpacked servers: it ends the server
/// when its standard input does, which the harness holds open while it runs and the system closes when it ends; and
/// it says on its standard output each port the server listens on (`LISTENING`), so that a port is known to be the
/// server's own, not another program's that took it first.
const WATCH: &str = "// cms-harness: this server ends when the harness that started it does (its standard input ends).\n\
process.stdin.on('end', () => process.exit(0)).on('error', () => process.exit(0)).resume();\n\
const net = require('net');\n\
const listen = net.Server.prototype.listen;\n\
net.Server.prototype.listen = function (...args) {\n\
  this.once('listening', () => {\n\
    const at = this.address();\n\
    if (at && typeof at === 'object') process.stdout.write('cms-harness listening ' + at.port + '\\n');\n\
  });\n\
  return listen.apply(this, args);\n\
};\n";
/// What `WATCH` says before the port.
const LISTENING: &str = "cms-harness listening ";

/// Whether system `system`'s wrapped Next.js servers run here (`ON`).
pub fn on(system: &str) -> bool {
    std::env::var(ON).is_ok_and(|v| v.split(',').any(|s| s.trim() == system))
}

fn bin() -> String {
    std::env::var(BIN).ok().filter(|b| !b.trim().is_empty()).unwrap_or_else(|| "node".into())
}

/// The site file that holds surface `end`'s server (`""`: the site itself). No surface's name starts with `_`.
pub fn bundle_path(end: &str) -> String {
    format!("{DIR}/{}.zip", if end.is_empty() { "_site" } else { end })
}

/// What an archive says of the server in it (`META`).
#[derive(serde::Serialize, serde::Deserialize, Debug, Default)]
pub struct Meta {
    /// Its `server.js`, as a path inside the archive.
    pub server: String,
    /// The pages Next makes each time they are asked for, as Next writes them (`/g/[id]`).
    pub pages: Vec<String>,
}

/// The server of a Next.js build: the entries of `zip` (by index, with their paths inside `.next/standalone/`),
/// with what it says of itself (`meta`), written into `files` (a system's `site-files`) by its hash. Each entry is
/// copied as it was packed: nothing is inflated here (`unpack` checks what it holds).
pub fn pack<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, entries: &[(usize, String)], meta: &Meta, files: &Path) -> Result<crate::blobs::Written, String> {
    let failed = |e: zip::result::ZipError| format!("把项目的服务器（.next/standalone）存成一个压缩包失败：{e}");
    let mut out = zip::ZipWriter::new_stream(crate::blobs::Writer::new(files)?);
    for (i, rel) in entries {
        let f = zip.by_index_raw(*i).map_err(failed)?;
        out.raw_copy_file_rename(f, rel).map_err(failed)?;
    }
    out.start_file(META, zip::write::SimpleFileOptions::default()).map_err(failed)?;
    out.write_all(&serde_json::to_vec_pretty(meta).unwrap_or_default()).map_err(|e| failed(e.into()))?;
    out.finish().map_err(failed)?.into_inner().finish()
}

/// What the archive `blob` of `files` says of itself, read once for each.
pub fn meta(files: &Path, blob: &Blob) -> Option<Arc<Meta>> {
    static READ: LazyLock<Mutex<HashMap<String, Arc<Meta>>>> = LazyLock::new(Default::default);
    if let Some(m) = READ.lock().unwrap_or_else(|e| e.into_inner()).get(blob.blob.as_str()) {
        return Some(m.clone());
    }
    let file = std::fs::File::open(crate::site::blob_path(files, &blob.blob)).ok()?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).ok()?;
    let mut text = String::new();
    zip.by_name(META).ok()?.take(1 << 20).read_to_string(&mut text).ok()?;
    let meta: Meta = serde_json::from_str(&text).ok()?;
    let meta = Arc::new(meta);
    let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
    // ponytail: one entry for each archive this server has read, forgotten all at once past this many.
    if read.len() > 256 {
        read.clear();
    }
    read.insert(blob.blob.as_str().to_string(), meta.clone());
    Some(meta)
}

/// Surface `end`'s server as `mode` sees it, in system `files`' folder, with what it says.
pub fn bundle(conn: &crate::db::Connection, mode: Mode, files: &Path, end: &str) -> Option<(Blob, Arc<Meta>)> {
    match crate::site::stored(conn, mode, &bundle_path(end)).ok()?? {
        Stored::Blob(b) => meta(files, &b).map(|m| (b, m)),
        Stored::Text(_) => None,
    }
}

/// A Next.js project's server goes live with the files its build made for browsers (`_next/static/` of its
/// surface), and they with it: either one alone would send pages that ask for what the other does not have. A
/// release that takes one of them while the other waits is refused with what to add. Asked by every release
/// (`changes::run_publish`) beside `site::as_is_along`.
pub fn along(conn: &crate::db::Connection, chosen: &[crate::changes::Target]) -> Result<(), String> {
    use crate::changes::Target;
    let waiting = |like: &str| -> Result<Vec<String>, String> {
        let sql = "SELECT path FROM site_files WHERE (draft IS NOT NULL OR draft_deleted = 1) AND path LIKE ?1 ESCAPE '\\' ORDER BY path";
        conn.prepare(sql).and_then(|mut s| s.query_map([like], |r| r.get(0))?.collect()).map_err(|e| format!("读取待发布的文件失败：{e}"))
    };
    let taken = |p: &str| chosen.contains(&Target::File(p.to_string()));
    for bundle in waiting(&format!("{}/%.zip", DIR.replace('_', "\\_")))? {
        let name = bundle.trim_start_matches(DIR).trim_start_matches('/').trim_end_matches(".zip");
        let folder = if name == "_site" { String::new() } else { format!("{name}/") };
        let built = waiting(&format!("{}\\_next/static/%", folder.replace('_', "\\_")))?;
        let (with, without): (Vec<&String>, Vec<&String>) = built.iter().partition(|p| taken(p));
        let missing: Vec<String> = match taken(&bundle) {
            true => without.iter().map(|p| format!("file:{p}")).collect(),
            false if !with.is_empty() => vec![format!("file:{bundle}")],
            false => continue,
        };
        if missing.is_empty() {
            continue;
        }
        let more = if missing.len() > 5 { format!(" 等 {} 个", missing.len()) } else { String::new() };
        return Err(format!(
            "Next.js 项目自己的服务器（{bundle}）和它构建出来给浏览器的文件（{folder}_next/static/）要一起发布，只发一边，页面会要另一边没有的东西：请把 {}{more} 一起发布。",
            missing[..missing.len().min(5)].join("、")
        ));
    }
    Ok(())
}

/// Whether `path` (from the front end's root, as asked) is the page `route` of Next's (`/g/[id]`, `/docs/[...all]`,
/// `/shop/[[...all]]`), or what Next's router of pages asks for it (`/_next/data/<build>/g/1.json`).
pub fn matches(route: &str, path: &str) -> bool {
    let path = match path.strip_prefix("/_next/data/").and_then(|rest| rest.split_once('/')).and_then(|(_, p)| p.strip_suffix(".json")) {
        Some("index") => "/",
        Some(page) => page,
        None => path,
    };
    let got: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let mut at = 0;
    for seg in route.split('/').filter(|s| !s.is_empty()) {
        if seg.starts_with("[[...") {
            return true;
        }
        if seg.starts_with("[...") {
            return at < got.len();
        }
        match got.get(at) {
            Some(g) if seg.starts_with('[') || seg == *g => at += 1,
            _ => return false,
        }
    }
    at == got.len()
}

/// The variables of the server's environment meant for system `system`'s server (`ENV`), as `NAME=value`, and the
/// names refused: one the harness sets itself (`SET`), one of the harness's own (`HC_…`). `systems`: every system's
/// name: a variable is the system's whose name is the longest that fits (`HC_NODE_ENV_SHOP__EU__X` is system
/// `shop__eu`'s where there is one).
pub fn child_env(system: &str, systems: &[String], vars: impl Iterator<Item = (String, String)>) -> (Vec<(String, String)>, Vec<String>) {
    let key = |s: &str| format!("{}__", s.to_ascii_uppercase().replace('-', "_"));
    let mine = key(system);
    let (mut passed, mut refused) = (vec![], vec![]);
    for (name, value) in vars {
        let Some(rest) = name.strip_prefix(ENV) else { continue };
        let owner = systems.iter().map(|s| key(s)).chain([mine.clone()]).filter(|k| rest.starts_with(k.as_str())).max_by_key(String::len);
        if owner.as_deref() != Some(mine.as_str()) {
            continue;
        }
        let to = &rest[mine.len()..];
        if to.is_empty() {
            continue;
        }
        if SET.contains(&to) || to.to_ascii_uppercase().starts_with("HC_") {
            refused.push(name);
            continue;
        }
        passed.push((to.to_string(), value));
    }
    (passed, refused)
}

/// What a line the server says must not show of its environment (`child_env`): each value, and the password of a
/// value that is an address (`postgres://user:password@host/db`).
fn secrets(vars: &[(String, String)]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for (_, v) in vars {
        out.push(v.clone());
        if let Some(pass) = v.split_once("://").and_then(|(_, rest)| rest.split_once('@')).and_then(|(who, _)| who.split_once(':')).map(|(_, p)| p) {
            out.push(pass.to_string());
        }
    }
    // Too short to be anything but a word of the line.
    out.retain(|s| s.len() >= 4);
    out.sort_by_key(|s| std::cmp::Reverse(s.len()));
    out
}

fn scrub(line: &str, secrets: &[String]) -> String {
    let mut line: String = line.chars().take(2000).collect();
    for s in secrets {
        line = line.replace(s.as_str(), "***");
    }
    line
}

/// Where the servers of system `system` are unpacked, under the data folder `home`.
fn folder(home: &Path, system: &str) -> PathBuf {
    home.join("node").join(system)
}

/// The archive `blob` of `files` unpacked for system `system`, by its hash: once, and whole before it is used.
/// What it holds is checked as it is unpacked: a name or a link that leads out of its folder, headers that do not
/// agree, more than the disk has room for (by what it says). ponytail: an entry that inflates past what it says is
/// not cut short; the project's own code runs here anyway.
fn unpack(home: &Path, system: &str, files: &Path, blob: &Blob) -> Result<PathBuf, String> {
    let base = folder(home, system);
    let at = base.join(&blob.blob.as_str()[..16]);
    if at.is_dir() {
        return Ok(at);
    }
    crate::store::private_dir(&base).map_err(|e| format!("建不了“{}”：{e}", base.display()))?;
    let tmp = base.join(format!(".{:016x}", rand::random::<u64>()));
    let src = crate::site::blob_path(files, &blob.blob);
    let done = (|| {
        let file = std::fs::File::open(&src).map_err(|e| format!("读不了项目的服务器（{}）：{e}", src.display()))?;
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| format!("项目的服务器的压缩包读不出来：{e}"))?;
        // By what its entries say: one packed as it streamed out (a data descriptor) says it only in the archive's
        // directory, which the zip reader's own limit does not take.
        let room = crate::blobs::room(&base)?;
        let declared = (0..zip.len()).filter_map(|i| zip.by_index_raw(i).ok().map(|f| f.size())).fold(0u64, u64::saturating_add);
        if declared > room {
            return Err(format!("项目的服务器解开有 {} MB，磁盘上还能放 {} MB（要留出 2 GB）。", declared >> 20, room >> 20));
        }
        let options = zip::read::ExtractOptions::default().enforce_header_consistency(true);
        zip.extract_with_options(&tmp, options).map_err(|e| format!("解开项目的服务器失败：{e}"))
    })();
    if let Err(e) = done {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, &at) {
        let _ = std::fs::remove_dir_all(&tmp);
        // Another start unpacked it at the same moment.
        if !at.is_dir() {
            return Err(format!("放不好解开的服务器（{}）：{e}", at.display()));
        }
    }
    Ok(at)
}

/// A server running; dropped, it is killed with its group.
struct Run {
    hash: String,
    port: u16,
    /// Holds its standard input open (`WATCH`); dropped, it is killed (`kill_on_drop`).
    child: tokio::process::Child,
    at: Instant,
}

/// One surface's server: one start at a time, whether it was let go (`stop`), and the folder (`unpack`) it
/// started or is starting from, kept by a start of another surface that clears out old ones.
#[derive(Default)]
struct Slot {
    state: tokio::sync::Mutex<State>,
    gone: AtomicBool,
    uses: Mutex<String>,
}

#[derive(Default)]
struct State {
    run: Option<Run>,
    /// How many times in a row it died soon after it started, or did not start; and not before when to try again.
    fails: u32,
    retry_at: Option<Instant>,
}

/// Each surface's server, by (system, surface).
type Slots = HashMap<(String, String), Arc<Slot>>;
static SLOTS: LazyLock<Mutex<Slots>> = LazyLock::new(Default::default);

fn slot(system: &str, end: &str) -> Arc<Slot> {
    SLOTS.lock().unwrap_or_else(|e| e.into_inner()).entry((system.to_string(), end.to_string())).or_default().clone()
}

impl Drop for Run {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            // SAFETY: a plain call on a process group the harness started (`process_group(0)`: its id is the server's).
            unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) };
        }
        let _ = self.child.start_kill();
    }
}

/// Let go of: its server, if one runs and no start holds it, is killed now; a start that holds it kills what it
/// started; else it is killed when the last request that holds the slot lets it go (`Run`'s drop).
fn stop(slot: &Slot) {
    slot.gone.store(true, Ordering::SeqCst);
    if let Ok(mut s) = slot.state.try_lock() {
        drop(s.run.take());
    }
}

fn wait_after(fails: u32) -> Duration {
    Duration::from_secs(1u64 << fails.saturating_sub(1).min(6)).min(MOST_WAIT)
}

/// The port of surface `end`'s server of system `sys` (`app`'s), the archive `blob` (`meta`): the one running, or
/// started now. One that died is started again, at once if it had run for a while, else after a wait that grows
/// each time; one of another archive is killed first.
pub async fn port(app: &crate::App, sys: &crate::System, end_name: &str, blob: &Blob, meta: &Meta) -> Result<u16, String> {
    let slot = slot(&sys.name, end_name);
    let mut s = slot.state.lock().await;
    if slot.gone.load(Ordering::SeqCst) {
        return Err("这个服务器刚刚停了。".into());
    }
    let label = label(&sys.name, end_name);
    if let Some(run) = s.run.as_mut() {
        let status = run.child.try_wait();
        if matches!(status, Ok(None)) && run.hash == blob.blob.as_str() {
            return Ok(run.port);
        }
        let run = s.run.take().expect("there");
        if let Ok(Some(status)) = status {
            s.fails = if run.at.elapsed() < STEADY { s.fails + 1 } else { 0 };
            s.retry_at = (s.fails > 0).then(|| Instant::now() + wait_after(s.fails));
            let again = if s.fails > 0 { format!("，{} 秒后再启动", wait_after(s.fails).as_secs()) } else { "，现在再启动".into() };
            eprintln!("{label}退出了（{status}）{again}。");
        }
        drop(run);
    }
    if let Some(at) = s.retry_at.filter(|at| *at > Instant::now()) {
        return Err(format!("它刚刚退出了，{} 秒后再启动。", at.duration_since(Instant::now()).as_secs() + 1));
    }
    // A request that held the system while it was deleted (`stop_system`) starts nothing: nothing would stop it.
    let held = |app: &crate::App| app.system(&sys.name).is_some_and(|now| std::ptr::eq(&*now, sys));
    if !held(app) {
        return Err("这个系统刚刚删掉了。".into());
    }
    let names: Vec<String> = app.systems().iter().map(|s| s.name.clone()).collect();
    *slot.uses.lock().unwrap_or_else(|e| e.into_inner()) = blob.blob.as_str()[..16].to_string();
    match start(sys, &names, &label, blob, meta).await {
        Ok(run) => {
            let port = run.port;
            if slot.gone.load(Ordering::SeqCst) || !held(app) {
                drop(run);
                return Err("这个服务器刚刚停了。".into());
            }
            s.run = Some(run);
            s.fails = 0;
            s.retry_at = None;
            Ok(port)
        }
        Err(e) => {
            s.fails += 1;
            s.retry_at = Some(Instant::now() + wait_after(s.fails));
            eprintln!("{label}没有起来，{} 秒后再试：{e}", wait_after(s.fails).as_secs());
            Err(e)
        }
    }
}

fn label(system: &str, end: &str) -> String {
    match end.is_empty() {
        true => format!("系统“{system}”的 Next.js 服务器"),
        false => format!("系统“{system}”端“{end}”的 Next.js 服务器"),
    }
}

/// A port no one listens on now. ponytail: another program may take it before the server listens; the server then
/// never says it listens there (`LISTENING`), the start fails and is tried again after its wait.
fn free_port() -> Result<u16, String> {
    std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| format!("找不到空着的端口：{e}"))
}

async fn start(sys: &crate::System, systems: &[String], label: &str, blob: &Blob, meta: &Meta) -> Result<Run, String> {
    let server = Path::new(&meta.server);
    if !server.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
        return Err(format!("压缩包里写的 server.js 的位置不对：{}", meta.server));
    }
    let (home, name, files, b) = (sys.home.clone(), sys.name.clone(), sys.site_files(), blob.clone());
    let dir = tokio::task::spawn_blocking(move || {
        let dir = unpack(&home, &name, &files, &b)?;
        let watch = home.join("node").join("watch.cjs");
        // Whole or not at all, and only when it is not already: another server may be loading it this moment.
        if std::fs::read(&watch).ok().as_deref() != Some(WATCH.as_bytes()) {
            let tmp = watch.with_extension(format!("{:016x}", rand::random::<u64>()));
            std::fs::write(&tmp, WATCH).and_then(|()| std::fs::rename(&tmp, &watch)).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("写不了“{}”：{e}", watch.display())
            })?;
        }
        // What is not this archive's, and not another surface's server's (`Slot::uses`): from a release before.
        let running: Vec<String> = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|((s, _), _)| *s == name).map(|(_, slot)| slot.uses.lock().unwrap_or_else(|e| e.into_inner()).clone()).collect();
        for e in std::fs::read_dir(folder(&home, &name)).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n != b.blob.as_str()[..16] && !n.starts_with('.') && !running.contains(&n) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        Ok::<_, String>((dir, watch))
    })
    .await
    .map_err(|e| e.to_string())??;
    let (dir, watch) = dir;
    let server = dir.join(server);
    let port = free_port()?;
    let (vars, refused) = child_env(&sys.name, systems, std::env::vars());
    if !refused.is_empty() {
        eprintln!("{label}没有拿到 {}：它们是 harness 自己的，或者是这里替它设的（{}）。", refused.join("、"), SET.join("、"));
    }
    let mut cmd = tokio::process::Command::new(bin());
    cmd.arg("--require")
        .arg(&watch)
        .arg(&server)
        .current_dir(server.parent().unwrap_or(&dir))
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into()))
        .env("NODE_ENV", "production")
        .env("HOSTNAME", "127.0.0.1")
        .env("PORT", port.to_string())
        .envs(vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| format!("启动 Node（{}）失败：{e}", bin()))?;
    if let Some(err) = child.stderr.take() {
        let (label, secrets) = (label.to_string(), secrets(&vars));
        tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(err);
            while let Some(line) = line_of(&mut lines).await {
                eprintln!("{label}：{}", scrub(&line, &secrets));
            }
        });
    }
    // Ready once it says it listens on its port (`WATCH`); what else it writes there is read and let go.
    let (said, listening) = tokio::sync::oneshot::channel::<()>();
    let mut listening = Some(listening);
    if let Some(out) = child.stdout.take() {
        let want = format!("{LISTENING}{port}");
        tokio::spawn(async move {
            let (mut lines, mut said) = (tokio::io::BufReader::new(out), Some(said));
            while let Some(line) = line_of(&mut lines).await {
                if line.trim_end() == want {
                    if let Some(said) = said.take() {
                        let _ = said.send(());
                    }
                }
            }
        });
    }
    let until = Instant::now() + READY;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("它没开始听端口就退出了（{status}），它说的在服务器的日志里。"));
        }
        match listening.as_mut() {
            Some(said) => match tokio::time::timeout(Duration::from_millis(25), said).await {
                Ok(Ok(())) => break,
                // It closed its standard output without saying so: it is ending.
                Ok(Err(_)) => listening = None,
                Err(_) => {}
            },
            None => tokio::time::sleep(Duration::from_millis(25)).await,
        }
        if Instant::now() > until {
            drop(Run { hash: String::new(), port, child, at: Instant::now() });
            return Err(format!("它 {} 秒还没开始听端口 {port}。", READY.as_secs()));
        }
    }
    eprintln!("{label}已启动：127.0.0.1:{port}（{}）。", &blob.blob.as_str()[..16]);
    Ok(Run { hash: blob.blob.as_str().to_string(), port, child, at: Instant::now() })
}

/// The next line a server wrote, whatever bytes it holds; `None` once it closed the pipe. Read to the end, so the
/// server never waits on a full one.
async fn line_of(from: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> Option<String> {
    use tokio::io::AsyncBufReadExt;
    let mut line = vec![];
    match from.read_until(b'\n', &mut line).await {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(String::from_utf8_lossy(&line).trim_end().to_string()),
    }
}

/// The servers of system `sys` that are not what runs here now: of an archive no longer live, or of a system no
/// longer turned on (`ON`), killed. Asked by the harness's chores (`schedule::tick`).
pub fn tidy(sys: &crate::System, conn: &crate::db::Connection) {
    let mine: Vec<(String, Arc<Slot>)> = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|((s, _), _)| *s == sys.name).map(|((_, end), slot)| (end.clone(), slot.clone())).collect();
    for (end_name, slot) in mine {
        // Looked at and killed under the slot's lock: a request that starts the live one waits for it, and finds none.
        let Ok(mut s) = slot.state.try_lock() else { continue };
        let Some(hash) = s.run.as_ref().map(|r| r.hash.clone()) else { continue };
        let live = on(&sys.name).then(|| bundle(conn, Mode::Live, &sys.site_files(), &end_name)).flatten();
        if live.is_none_or(|(b, _)| b.blob.as_str() != hash) {
            drop(s.run.take());
            eprintln!("{}已停：它不是现在上线的那一版了。", label(&sys.name, &end_name));
        }
    }
}

/// System `system` (of the data folder `home`) deleted: its servers killed, what they were unpacked into removed.
pub fn stop_system(home: &Path, system: &str) {
    let gone: Vec<Arc<Slot>> = {
        let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<(String, String)> = slots.keys().filter(|(s, _)| s == system).cloned().collect();
        keys.into_iter().filter_map(|k| slots.remove(&k)).collect()
    };
    gone.iter().for_each(|s| stop(s));
    let _ = std::fs::remove_dir_all(folder(home, system));
}

/// Every server killed: the harness stops.
pub fn stop_all() {
    let all: Vec<Arc<Slot>> = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).drain().map(|(_, s)| s).collect();
    all.iter().for_each(|s| stop(s));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_route_of_next_s_matches_the_addresses_it_makes() {
        assert!(matches("/g/[id]", "/g/1"));
        assert!(!matches("/g/[id]", "/g") && !matches("/g/[id]", "/g/1/2") && !matches("/g/[id]", "/h/1"));
        assert!(matches("/", "/") && !matches("/", "/a"));
        assert!(matches("/docs/[...all]", "/docs/a/b") && !matches("/docs/[...all]", "/docs"));
        assert!(matches("/shop/[[...all]]", "/shop") && matches("/shop/[[...all]]", "/shop/a/b"));
        assert!(matches("/g/[id]", "/_next/data/b1/g/7.json") && matches("/", "/_next/data/b1/index.json"));
    }

    #[test]
    fn a_variable_reaches_the_system_whose_name_fits_longest_and_never_one_the_harness_sets() {
        let systems = ["site".to_string(), "shop".to_string(), "shop__eu".to_string(), "my-app".to_string()];
        let vars = |list: &[(&str, &str)]| list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>().into_iter();
        let all = [
            ("HC_NODE_ENV_SHOP__DATABASE_URL", "postgres://u:pw1234@h/db"),
            ("HC_NODE_ENV_SHOP__EU__X", "eu"),
            ("HC_NODE_ENV_SHOP_EU__Y", "no one's"),
            ("HC_NODE_ENV_SHOP__PORT", "1"),
            ("HC_NODE_ENV_SHOP__HC_KEY", "k"),
            ("HC_NODE_ENV_MY_APP__Z", "z"),
            ("HC_SECRET", "s"),
        ];
        let (shop, refused) = child_env("shop", &systems, vars(&all));
        assert_eq!(shop, [("DATABASE_URL".to_string(), "postgres://u:pw1234@h/db".to_string())]);
        assert_eq!(refused, ["HC_NODE_ENV_SHOP__PORT", "HC_NODE_ENV_SHOP__HC_KEY"]);
        assert_eq!(child_env("shop__eu", &systems, vars(&all)).0, [("X".to_string(), "eu".to_string())]);
        assert_eq!(child_env("my-app", &systems, vars(&all)).0, [("Z".to_string(), "z".to_string())]);
        assert!(child_env("site", &systems, vars(&all)).0.is_empty());
        let s = secrets(&shop);
        assert_eq!(scrub("connect postgres://u:pw1234@h/db failed; pw1234 wrong", &s), "connect *** failed; *** wrong");
    }
}
