//! Versions of the program kept in the data folder, and which of them runs.
//!
//! `<data>/versions/<version>/` holds a release's program, its notes (`latest.json`) and the notes'
//! signature; `<data>/versions/state.json` says which version runs. The program the server's supervisor
//! starts (the installed one) is never changed: when the state names another version, it runs that one in
//! its place. Nothing kept here is run before its signature and checksum are checked again.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const PROGRAM: &str = "cms-harness";
pub const NOTES: &str = "latest.json";
pub const SIGNATURE: &str = "latest.json.sig";

/// The Ed25519 key release notes are signed with, its public half in hex (made 2026-12-01; the private half is
/// only in the release workflow's secrets). The release check looks for these 64 characters in the source
/// (`scripts/upgrade-package.py --key-in`), so a package this program would not trust is never published.
/// It must not change once a release is out: installed servers believe only this one.
const PUBLIC_KEY: &str = "30b95d892d1bb129cd88d23aab369687cc80ac3e0bfe793c030050e854253a07";

/// The key this program checks signatures with. A test build takes one from `HC_TEST_UPGRADE_KEY` (hex).
pub fn key() -> Option<Vec<u8>> {
    if cfg!(debug_assertions) {
        if let Some(key) = std::env::var("HC_TEST_UPGRADE_KEY").ok().and_then(|k| hex::decode(k).ok()) {
            return Some(key);
        }
    }
    hex::decode(PUBLIC_KEY).ok().filter(|k| k.len() == 32)
}

thread_local! {
    /// What `me` says on this thread while a test runs code as another release (`as_version`).
    static SAYS: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// The version this program is. A test build runs one build as several versions: with `HC_TEST_UPGRADE_KEY`
/// set, a copy kept in a version's folder is the version the notes beside it name; on a thread inside
/// `as_version`, the version given there.
pub fn me() -> String {
    if let Some(v) = SAYS.with(|s| s.borrow().clone()).filter(|_| cfg!(debug_assertions)) {
        return v;
    }
    if cfg!(debug_assertions) && std::env::var_os("HC_TEST_UPGRADE_KEY").is_some() {
        let beside = std::env::current_exe().ok().and_then(|p| std::fs::read(p.with_file_name(NOTES)).ok());
        if let Some(notes) = beside.and_then(|b| serde_json::from_slice::<Notes>(&b).ok()) {
            return notes.version;
        }
    }
    env!("CARGO_PKG_VERSION").to_string()
}

/// Runs `f` with `me` saying `version` on this thread, so a test tries what a release that is not this build does.
/// A release build ignores it.
pub fn as_version<T>(version: &str, f: impl FnOnce() -> T) -> T {
    struct Back(Option<String>);
    impl Drop for Back {
        fn drop(&mut self) {
            SAYS.with(|s| *s.borrow_mut() = self.0.take());
        }
    }
    let _back = Back(SAYS.with(|s| s.borrow_mut().replace(version.to_string())));
    f()
}

/// What release notes call this machine, when releases are built for it.
pub fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("macos", "aarch64") => Some("macos-arm64"),
        _ => None,
    }
}

/// `1.2.3` as numbers that compare; nothing else is a version. A version names a folder, so this is also
/// what keeps one from naming a folder elsewhere.
pub fn parse(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.').map(|p| p.parse::<u64>().ok().filter(|_| p.bytes().all(|b| b.is_ascii_digit())));
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Some(a)), Some(Some(b)), Some(Some(c)), None) => Some((a, b, c)),
        _ => None,
    }
}

/// Whether `a` is an older version than `b`. What is not a version is older than any.
pub fn older(a: &str, b: &str) -> bool {
    parse(a) < parse(b)
}

/// A release's notes (`latest.json`). A field a newer release added is passed over.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Notes {
    pub version: String,
    #[serde(default)]
    pub date: String,
    /// Whether the release fixes a security problem.
    #[serde(default)]
    pub security: bool,
    /// The oldest version that still runs on a database this release has changed. None: no limit.
    #[serde(default)]
    pub back_to: Option<String>,
    /// One line about the release, by language.
    #[serde(default)]
    pub notes: Value,
    /// The program of each platform.
    #[serde(default)]
    pub files: BTreeMap<String, FileNote>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FileNote {
    pub sha256: String,
    pub size: u64,
}

/// The notes, when they are signed with `key` and `program` is the file they name for this platform.
pub fn verified(key: Option<&[u8]>, notes: &[u8], signature: &[u8], program: &[u8]) -> Result<Notes, String> {
    let key = key.ok_or("这个程序里还没有编进核对签名用的公钥，不能核对升级包。")?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(notes, signature)
        .map_err(|_| "版本说明的签名不对：它不是 cms-harness 的发布流程签的，或者被改过。")?;
    let read: Notes = serde_json::from_slice(notes).map_err(|e| format!("版本说明读不懂：{e}"))?;
    if parse(&read.version).is_none() {
        return Err(format!("版本说明里的版本号“{}”不是 1.2.3 这样的。", read.version));
    }
    let platform = platform().ok_or("这个平台不能在后台升级，请手动替换程序。")?;
    let file = read.files.get(platform).ok_or_else(|| format!("这个版本没有 {platform} 的程序。"))?;
    if program.len() as u64 != file.size || hex::encode(Sha256::digest(program)) != file.sha256.to_lowercase() {
        return Err("程序文件和版本说明里的校验值对不上：文件不完整，或者被改过。".into());
    }
    Ok(read)
}

/// An upgrade package is one platform's program, the notes and their signature: at most this much of it is read.
const MAX_PACKAGE: u64 = 100 * 1024 * 1024;

/// Where the kept versions and the state are.
pub fn versions(data: &Path) -> PathBuf {
    data.join("versions")
}

/// The notes of a version kept in the data folder, when everything about it still checks out. Asked before
/// every run of it: the data folder can be written to, and nothing in it is trusted for having been there.
pub fn kept(data: &Path, version: &str, key: Option<&[u8]>) -> Result<Notes, String> {
    if parse(version).is_none() {
        return Err(format!("“{version}”不是一个版本号。"));
    }
    let dir = versions(data).join(version);
    let read = |name: &str| std::fs::read(dir.join(name)).map_err(|e| format!("读不到 {}：{e}", dir.join(name).display()));
    let notes = verified(key, &read(NOTES)?, &read(SIGNATURE)?, &read(PROGRAM)?)?;
    if notes.version != version {
        return Err(format!("{} 里放的是 {}，不是 {version}。", dir.display(), notes.version));
    }
    Ok(notes)
}

/// Keeps an upgrade package (a zip of the program, the notes and their signature) under its version, when
/// it is acceptable and newer than `me`, the version running: a signed older release has holes that are
/// known, and is not an upgrade. Which version runs does not change.
pub fn keep(data: &Path, package: &[u8], me: &str, key: Option<&[u8]>) -> Result<Notes, String> {
    if package.len() as u64 > MAX_PACKAGE {
        return Err("升级包超过 100 MB。".into());
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(package)).map_err(|e| format!("升级包打不开：{e}"))?;
    let mut read = |name: &str| -> Result<Vec<u8>, String> {
        use std::io::Read;
        let file = zip.by_name(name).map_err(|_| format!("升级包里没有 {name}。"))?;
        let mut bytes = Vec::new();
        file.take(MAX_PACKAGE + 1).read_to_end(&mut bytes).map_err(|e| format!("升级包里的 {name} 读不出来：{e}"))?;
        if bytes.len() as u64 > MAX_PACKAGE {
            return Err(format!("升级包里的 {name} 超过 100 MB。"));
        }
        Ok(bytes)
    };
    let (notes, signature, program) = (read(NOTES)?, read(SIGNATURE)?, read(PROGRAM)?);
    let accepted = verified(key, &notes, &signature, &program)?;
    if !older(me, &accepted.version) {
        return Err(format!("这个升级包是 {}，不比现在运行的 {me} 新。", accepted.version));
    }
    let dir = versions(data).join(&accepted.version);
    let failed = |e: std::io::Error| format!("升级包没能存进 {}：{e}", dir.display());
    crate::store::private_dir(&dir).map_err(failed)?;
    std::fs::write(dir.join(NOTES), &notes).map_err(failed)?;
    std::fs::write(dir.join(SIGNATURE), &signature).map_err(failed)?;
    std::fs::write(dir.join(PROGRAM), &program).map_err(failed)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir.join(PROGRAM), std::os::unix::fs::PermissionsExt::from_mode(0o700)).map_err(failed)?;
    // The first package kept here starts the state: what runs now is the current version.
    let mut state = State::load(data)?.unwrap_or_default();
    if state.current.is_empty() {
        state.current = me.to_string();
        state.confirmed.push(me.to_string());
    }
    state.save(data)?;
    Ok(accepted)
}

/// `versions/state.json`: which version runs. Versions old and new read and write this file, so a field is
/// only ever added to it, and what another version wrote that this one does not know is kept as it was.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct State {
    /// The version that should run.
    #[serde(default)]
    pub current: String,
    /// The version being switched to, until it confirms.
    #[serde(default)]
    pub trying: Option<String>,
    /// The oldest version the database can go back to: the highest `back_to` of the versions confirmed here.
    #[serde(default)]
    pub floor: Option<String>,
    /// Versions that failed here, and why.
    #[serde(default)]
    pub bad: Vec<Bad>,
    /// Versions confirmed here, in order; the last is `current`.
    #[serde(default)]
    pub confirmed: Vec<String>,
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Bad {
    pub version: String,
    pub reason: String,
    /// When, in seconds since 1970.
    #[serde(default)]
    pub at: u64,
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

impl State {
    /// The state of this data folder; None when no version was ever kept in it.
    pub fn load(data: &Path) -> Result<Option<State>, String> {
        match std::fs::read(versions(data).join("state.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("versions/state.json 读不懂：{e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("versions/state.json 读不了：{e}")),
        }
    }

    /// Written beside itself and moved into place: a reader finds the old state or the new one, never half of one.
    pub fn save(&self, data: &Path) -> Result<(), String> {
        let dir = versions(data);
        let failed = |e: std::io::Error| format!("versions/state.json 写不进去：{e}");
        crate::store::private_dir(&dir).map_err(failed)?;
        let text = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("state.json.tmp"), text).map_err(failed)?;
        std::fs::rename(dir.join("state.json.tmp"), dir.join("state.json")).map_err(failed)
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The program the server's supervisor (systemd, Docker) starts. It is never changed, and nothing older
/// than it is run: it is the line whoever installed it drew.
#[derive(Clone, Debug)]
pub struct Installed {
    pub path: PathBuf,
    pub version: String,
    /// Whether this process is it. A version it ran in its place is not.
    pub is_me: bool,
}

/// What a program does first.
#[derive(Debug, PartialEq)]
pub enum Start {
    /// Go on as itself.
    Go,
    /// Go on as the version being switched to: it confirms once its checks pass (`confirm`), or gives up (`give_up`).
    Trying,
    /// Run this kept program in this process's place.
    Run(PathBuf),
    /// Do not start, and say this.
    Refuse(String),
}

fn below(version: &str, floor: &Option<String>) -> bool {
    floor.as_deref().is_some_and(|f| older(version, f))
}

/// Which version runs, as the state of the data folder has it: the five steps every start begins with, the
/// first that fits. `me` is the version deciding, `serving` whether it is starting the server (a command
/// beside a switch that is under way must not take the version being tried for one that failed).
pub fn decide(data: &Path, me: &str, installed: &Installed, key: Option<&[u8]>, serving: bool) -> Result<Start, String> {
    // 1. No version was ever kept here.
    let Some(mut state) = State::load(data)? else {
        return Ok(Start::Go);
    };
    // 2. This is the version being switched to.
    if state.trying.as_deref() == Some(me) {
        return Ok(Start::Trying);
    }
    // 3. The installed program hands over to the current version, when that one may run. Only the installed
    // program does, so one version cannot hand over to another and round again.
    if installed.is_me && state.current != me && !older(&state.current, me) {
        let fit = if below(&state.current, &state.floor) {
            Err(format!("它低于这个数据库能退到的最低版本 {}", state.floor.clone().unwrap_or_default()))
        } else {
            kept(data, &state.current, key).map(drop)
        };
        match fit {
            Ok(()) => return Ok(Start::Run(versions(data).join(&state.current).join(PROGRAM))),
            Err(why) => eprintln!("没有换成 {} 运行（{why}），仍以 {me} 运行。", state.current),
        }
    }
    let before = state.clone();
    // 4. A version was being tried and never confirmed: its checks did not pass, or it stopped as it started.
    if serving {
        if let Some(tried) = state.trying.take() {
            state.bad.push(Bad { version: tried, reason: "切换没有完成：这个版本没有通过检查，或者一启动就停了。".into(), at: now(), more: Map::new() });
        }
    }
    // 5. The installed program was replaced by hand, or the image was updated: it is the current version now.
    if installed.is_me && older(&state.current, me) {
        state.current = me.to_string();
        state.confirmed.retain(|v| v != me);
        state.confirmed.push(me.to_string());
    }
    if state != before {
        state.save(data)?;
    }
    if below(me, &state.floor) {
        let floor = state.floor.unwrap_or_default();
        return Ok(Start::Refuse(format!("这个数据库已经被更新的版本用过，最低只能用 {floor}；这个程序是 {me}，读不了它，所以没有启动。请装上 {floor} 或更新的版本。")));
    }
    Ok(Start::Go)
}

/// The installed program: this process, unless the one that ran it in its place handed on who that is.
pub fn installed() -> Installed {
    match (std::env::var_os("HC_INSTALLED_PATH"), std::env::var("HC_INSTALLED_VERSION")) {
        (Some(path), Ok(version)) => Installed { path: path.into(), version, is_me: false },
        _ => Installed { path: std::env::current_exe().unwrap_or_default(), version: me(), is_me: true },
    }
}

/// Runs `program` in this process's place: the same process, arguments and environment, told who the
/// installed program is (the installed program itself is told nothing, as its supervisor starts it).
/// Returns only when it could not be run, with why.
#[cfg(unix)]
fn run(program: &Path, installed: &Installed) -> String {
    use std::os::unix::process::CommandExt;
    let mut command = command(program, installed);
    command.args(std::env::args_os().skip(1)).env(HANDED_OVER, "1");
    format!("没能换成 {} 运行：{}", program.display(), command.exec())
}

/// Set for a program run in another's place (`run`), the installed one included.
const HANDED_OVER: &str = "HC_HANDED_OVER";

/// Whether this process was handed the data folder by the version before it, in its place (`run`).
pub fn handed_over() -> bool {
    std::env::var_os(HANDED_OVER).is_some()
}

/// `program` (a kept version's, or the installed one) with this process's environment, told who the installed
/// program is: how one version starts another, in its place (`run`) or beside it (a rehearsal).
pub fn command(program: &Path, installed: &Installed) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    // Only `run` hands the folder over; a rehearsal started by a version that was itself handed it is not.
    command.env_remove(HANDED_OVER);
    if program == installed.path {
        command.env_remove("HC_INSTALLED_PATH").env_remove("HC_INSTALLED_VERSION");
    } else {
        command.env("HC_INSTALLED_PATH", &installed.path).env("HC_INSTALLED_VERSION", &installed.version);
    }
    command
}

#[cfg(not(unix))]
fn run(program: &Path, _: &Installed) -> String {
    format!("这个系统上不能换成 {} 运行", program.display())
}

/// The first thing the program does, before it opens anything: runs the version the data folder names in
/// this process's place, or goes on. Ok(true): this is the version being switched to, starting the server
/// (a command run as that version beside the switch is no part of it). Err: do not start.
pub fn at_start(data: &Path, serving: bool) -> Result<bool, String> {
    let (me, installed, key) = (me(), installed(), key());
    match decide(data, &me, &installed, key.as_deref(), serving) {
        Ok(Start::Go) => Ok(false),
        // A test build can be told to stop here, as a version that breaks as it starts would: nothing is written.
        Ok(Start::Trying) if serving && cfg!(debug_assertions) && std::env::var("HC_TEST_UPGRADE_CRASH").is_ok_and(|v| v == me) => Err("测试：这个版本故意一启动就停。".into()),
        Ok(Start::Trying) => Ok(serving),
        Ok(Start::Refuse(why)) => Err(why),
        // ponytail: the file `decide` checked is run by its name, so whoever can write to the data folder
        // between the two could still change it. Run the bytes that were checked (a descriptor, or a copy
        // nobody else can write) if that gap has to close.
        Ok(Start::Run(program)) => {
            // Back here only when it could not be run (a data folder programs may not run from, say).
            eprintln!("{}，仍以 {me} 运行。", run(&program, &installed));
            match State::load(data) {
                Ok(Some(state)) if below(&me, &state.floor) => Err(format!("这个数据库最低只能用 {}，这个程序是 {me}，所以没有启动。", state.floor.unwrap_or_default())),
                _ => Ok(false),
            }
        }
        // A state nobody can read stops no site: the installed program is what runs.
        Err(e) => {
            eprintln!("{e}：照常以 {me} 运行。");
            Ok(false)
        }
    }
}

/// Nothing older than `version` may run on this data folder again: what it holds was changed in a way older
/// versions cannot read (`store::convert_old`, a restore of files kept beside the database). The floor only rises;
/// a folder with no state yet starts one with the version running now as the current one, as `switch` does.
/// Never above the version running now: that would keep this program out of the folder too.
pub fn raise_floor(data: &Path, version: &str) -> Result<(), String> {
    let me = me();
    if older(&me, version) {
        return Err(format!("这个程序是 {me}，不能让这个数据目录从此只给 {version} 或更新的版本用：那样它自己也启动不了。"));
    }
    raise(data, version, &me)
}

/// `raise_floor`, where a folder with no state yet starts one with `current` as the current version.
fn raise(data: &Path, version: &str, current: &str) -> Result<(), String> {
    let had = State::load(data)?;
    let mut state = had.clone().unwrap_or_default();
    if state.current.is_empty() {
        state.current = current.to_string();
        state.confirmed.push(current.to_string());
    }
    if !below(version, &state.floor) {
        state.floor = Some(version.to_string());
    }
    match had.as_ref() == Some(&state) {
        true => Ok(()),
        false => state.save(data),
    }
}

/// A data folder made just now by `version`: nothing older ever ran it, so its floor starts there, and rises
/// with the `back_to` of the versions confirmed here (`confirm`). A folder an upgrade already keeps a state in
/// is left as it is.
pub fn made(data: &Path, version: &str) -> Result<(), String> {
    match State::load(data)? {
        Some(_) => Ok(()),
        None => raise(data, version, version),
    }
}

/// The version being switched to has passed its checks: it is the current version from here on.
pub fn confirm(data: &Path) -> Result<(), String> {
    let (me, key) = (me(), key());
    if cfg!(debug_assertions) && std::env::var("HC_TEST_UPGRADE_FAIL").is_ok_and(|v| v == me) {
        return Err("测试：这个版本故意不通过检查。".into());
    }
    let Some(mut state) = State::load(data)? else {
        return Ok(());
    };
    if state.trying.as_deref() != Some(me.as_str()) {
        return Ok(());
    }
    state.trying = None;
    state.current = me.clone();
    state.confirmed.retain(|v| v != &me);
    state.confirmed.push(me.clone());
    // The floor only rises: the database keeps what the newest version confirmed here made of it.
    let back_to = kept(data, &me, key.as_deref()).ok().and_then(|n| n.back_to);
    if let Some(back_to) = back_to.filter(|b| parse(b) > state.floor.as_deref().and_then(parse)) {
        state.floor = Some(back_to);
    }
    state.save(data)?;
    prune(data, &state);
    Ok(())
}

/// The version being switched to cannot go on: why is written down, and the installed program runs in its
/// place, which goes on to the current version by its own first steps (so a kept program is checked before
/// it runs in one place only). Returns only when that could not be run, with why.
pub fn give_up(data: &Path, reason: &str) -> String {
    let (me, installed) = (me(), installed());
    if let Ok(Some(mut state)) = State::load(data) {
        if state.trying.as_deref() == Some(me.as_str()) {
            state.trying = None;
            state.bad.push(Bad { version: me, reason: reason.to_string(), at: now(), more: Map::new() });
            if let Err(e) = state.save(data) {
                eprintln!("{e}");
            }
        }
    }
    if installed.is_me {
        return "这个程序就是装好的程序，没有别的可以换回去。".into();
    }
    run(&installed.path, &installed)
}

/// The program of `version`, when this environment may run it now: a version, not below the floor of the
/// database, not older than the installed program, and either the installed program itself or a kept one
/// that checks out. Asked before every run of another version, a rehearsal's as much as a switch's.
pub fn runnable(data: &Path, version: &str) -> Result<PathBuf, String> {
    runnable_as(data, version, &installed(), key().as_deref())
}

fn runnable_as(data: &Path, version: &str, installed: &Installed, key: Option<&[u8]>) -> Result<PathBuf, String> {
    if parse(version).is_none() {
        return Err(format!("“{version}”不是一个版本号。"));
    }
    let floor = State::load(data)?.and_then(|s| s.floor);
    if below(version, &floor) {
        return Err(format!("这个数据库已经被更新的版本用过，最低只能用 {}，不能换成 {version}。", floor.unwrap_or_default()));
    }
    if older(version, &installed.version) {
        return Err(format!("{version} 比装在服务器上的程序（{}）还旧，不会运行它。", installed.version));
    }
    if version == installed.version {
        return Ok(installed.path.clone());
    }
    kept(data, version, key)?;
    Ok(versions(data).join(version).join(PROGRAM))
}

/// Starts the switch to `version`: writes down that it is being tried and runs it in this process's place. It
/// confirms itself once its checks pass, or hands back (`confirm`, `give_up`). Returns only when it could not
/// be run, with why: then nothing was switched, and the version and the reason are among the ones that failed.
pub fn switch(data: &Path, version: &str) -> String {
    let (me, installed) = (me(), installed());
    let program = match runnable(data, version) {
        Ok(p) => p,
        Err(why) => return why,
    };
    let mut state = match State::load(data) {
        Ok(s) => s.unwrap_or_default(),
        Err(why) => return why,
    };
    // Going back before any package was kept cannot be; a state that starts here starts as `keep` starts one.
    if state.current.is_empty() {
        state.current = me.clone();
        state.confirmed.push(me);
    }
    state.trying = Some(version.to_string());
    if let Err(why) = state.save(data) {
        return why;
    }
    let why = run(&program, &installed);
    state.trying = None;
    state.bad.push(Bad { version: version.to_string(), reason: why.clone(), at: now(), more: Map::new() });
    if let Err(e) = state.save(data) {
        eprintln!("{e}");
    }
    why
}

/// Writes down that `version` failed here and why, once: a later failure takes the place of an earlier one.
pub fn mark_bad(data: &Path, version: &str, reason: &str) -> Result<(), String> {
    let mut state = State::load(data)?.unwrap_or_default();
    state.bad.retain(|b| b.version != version);
    state.bad.push(Bad { version: version.to_string(), reason: reason.to_string(), at: now(), more: Map::new() });
    state.save(data)
}

/// Leaves on disk the current version, the two confirmed before it, the one being tried and any newer than
/// the current one (kept, not tried yet); older ones go. Only folders named as versions are this program's.
fn prune(data: &Path, state: &State) {
    let Ok(dirs) = std::fs::read_dir(versions(data)) else {
        return;
    };
    for dir in dirs.flatten() {
        let name = dir.file_name().to_string_lossy().into_owned();
        let stays = state.confirmed.iter().rev().take(3).any(|v| v == &name) || state.trying.as_deref() == Some(name.as_str()) || !older(&name, &state.current);
        if parse(&name).is_some() && !stays {
            let _ = std::fs::remove_dir_all(dir.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn pair() -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap()
    }

    fn public() -> Vec<u8> {
        pair().public_key().as_ref().to_vec()
    }

    /// Notes naming `program` as `version` for this platform, and their signature.
    fn signed(version: &str, program: &[u8], back_to: Option<&str>) -> (Vec<u8>, Vec<u8>) {
        let mut files = serde_json::Map::new();
        files.insert(platform().unwrap().into(), serde_json::json!({ "sha256": hex::encode(Sha256::digest(program)), "size": program.len() }));
        let notes = serde_json::to_vec(&serde_json::json!({ "version": version, "back_to": back_to, "files": files, "later": "a field a newer release added" })).unwrap();
        let signature = pair().sign(&notes).as_ref().to_vec();
        (notes, signature)
    }

    #[test]
    fn a_signed_program_is_accepted_and_anything_else_says_why() {
        let (notes, signature) = signed("0.6.0", b"program", Some("0.5.0"));
        let key = public();
        let key = Some(key.as_slice());
        let n = verified(key, &notes, &signature, b"program").unwrap();
        assert_eq!((n.version.as_str(), n.back_to.as_deref()), ("0.6.0", Some("0.5.0")));
        assert!(verified(key, &notes, &signature, b"progran").unwrap_err().contains("校验值"), "one byte of the program changed");
        let mut changed = notes.clone();
        changed[12] ^= 1;
        assert!(verified(key, &changed, &signature, b"program").unwrap_err().contains("签名"), "one bit of the notes changed");
        assert!(verified(Some(&[9u8; 32][..]), &notes, &signature, b"program").unwrap_err().contains("签名"), "another key");
        assert!(verified(None, &notes, &signature, b"program").unwrap_err().contains("公钥"), "no key in the program");
        let elsewhere = serde_json::to_vec(&serde_json::json!({ "version": "0.6.0", "files": { "plan9-mips": { "sha256": "00", "size": 1 } } })).unwrap();
        let sig = pair().sign(&elsewhere).as_ref().to_vec();
        assert!(verified(key, &elsewhere, &sig, b"program").unwrap_err().contains(platform().unwrap()), "no program for this platform");
        let odd = serde_json::to_vec(&serde_json::json!({ "version": "../0.6.0", "files": {} })).unwrap();
        let sig = pair().sign(&odd).as_ref().to_vec();
        assert!(verified(key, &odd, &sig, b"program").unwrap_err().contains("版本号"), "a version that is not one");
    }

    /// An empty folder of this test's own.
    fn dir(name: &str) -> PathBuf {
        let dir = crate::scratch::root().join(format!("cms-harness-upgrade-unit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An upgrade package of `program` as `version`, with a file in it no package should have.
    fn package(version: &str, program: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let (notes, signature) = signed(version, program, None);
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in [(PROGRAM, program), (NOTES, &notes[..]), (SIGNATURE, &signature[..]), ("extra.sh", &b"never read"[..])] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn a_package_is_kept_under_its_version_and_only_a_newer_one() {
        let data = dir("keep");
        let key = public();
        let key = Some(key.as_slice());
        let n = keep(&data, &package("0.6.0", b"program"), "0.5.1", key).unwrap();
        assert_eq!(n.version, "0.6.0");
        let folder = versions(&data).join("0.6.0");
        assert_eq!(std::fs::read(folder.join(PROGRAM)).unwrap(), b"program");
        assert!(!folder.join("extra.sh").exists(), "only the three files a package is made of are read");
        assert_eq!(kept(&data, "0.6.0", key).unwrap().version, "0.6.0");
        let state = State::load(&data).unwrap().unwrap();
        assert_eq!((state.current.as_str(), &state.trying, &state.confirmed), ("0.5.1", &None, &vec!["0.5.1".to_string()]), "what runs has not changed");
        assert!(keep(&data, &package("0.5.1", b"program"), "0.5.1", key).unwrap_err().contains("不比现在运行的"));
        assert!(keep(&data, &package("0.5.0", b"program"), "0.5.1", key).unwrap_err().contains("不比现在运行的"));
        assert!(keep(&data, b"not a zip", "0.5.1", key).unwrap_err().contains("打不开"));
        // Checked again whenever it is asked for: the data folder can be written to.
        std::fs::write(folder.join(PROGRAM), b"progran").unwrap();
        assert!(kept(&data, "0.6.0", key).unwrap_err().contains("校验值"));
        assert!(kept(&data, "../0.6.0", key).unwrap_err().contains("版本号"));
        assert!(kept(&data, "0.7.0", key).is_err(), "a version that was never kept");
    }

    #[test]
    fn the_state_keeps_what_a_newer_version_wrote_in_it() {
        let data = dir("state");
        std::fs::create_dir_all(versions(&data)).unwrap();
        let file = versions(&data).join("state.json");
        std::fs::write(&file, r#"{"current":"0.6.0","later":{"a":1},"bad":[{"version":"0.7.0","reason":"x","at":1,"also":true}]}"#).unwrap();
        let mut state = State::load(&data).unwrap().unwrap();
        assert_eq!((state.current.as_str(), state.bad[0].version.as_str(), &state.floor), ("0.6.0", "0.7.0", &None));
        state.trying = Some("0.8.0".into());
        state.save(&data).unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!((&raw["later"]["a"], &raw["bad"][0]["also"], &raw["trying"]), (&serde_json::json!(1), &serde_json::json!(true), &serde_json::json!("0.8.0")));
        assert_eq!(State::load(&dir("no-state")).unwrap(), None);
        std::fs::write(&file, "{").unwrap();
        assert!(State::load(&data).unwrap_err().contains("读不懂"));
    }

    fn on(version: &str, is_me: bool) -> Installed {
        Installed { path: "/opt/cms-harness".into(), version: version.into(), is_me }
    }

    /// A version laid out in the data folder as `keep` leaves one.
    fn lay(data: &Path, version: &str) {
        let (notes, signature) = signed(version, b"program", None);
        let dir = versions(data).join(version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(PROGRAM), b"program").unwrap();
        std::fs::write(dir.join(NOTES), notes).unwrap();
        std::fs::write(dir.join(SIGNATURE), signature).unwrap();
    }

    fn state(data: &Path, state: Value) {
        std::fs::create_dir_all(versions(data)).unwrap();
        std::fs::write(versions(data).join("state.json"), state.to_string()).unwrap();
    }

    #[test]
    fn with_no_state_the_program_just_starts() {
        let key = public();
        assert_eq!(decide(&dir("d-none"), "0.5.1", &on("0.5.1", true), Some(&key[..]), true), Ok(Start::Go));
    }

    #[test]
    fn the_version_being_tried_knows_it_is() {
        let (data, key) = (dir("d-trying"), public());
        state(&data, serde_json::json!({ "current": "0.5.1", "trying": "0.6.0" }));
        assert_eq!(decide(&data, "0.6.0", &on("0.5.1", false), Some(&key[..]), true), Ok(Start::Trying));
        assert_eq!(State::load(&data).unwrap().unwrap().trying.as_deref(), Some("0.6.0"), "nothing is written yet");
    }

    #[test]
    fn the_installed_program_hands_over_to_the_current_version() {
        let (data, key) = (dir("d-run"), public());
        lay(&data, "0.6.0");
        state(&data, serde_json::json!({ "current": "0.6.0" }));
        assert_eq!(decide(&data, "0.5.1", &on("0.5.1", true), Some(&key[..]), true), Ok(Start::Run(versions(&data).join("0.6.0").join(PROGRAM))));
        // Only the installed program hands over: a version it ran goes on as itself, so nothing can go round.
        assert_eq!(decide(&data, "0.5.5", &on("0.5.1", false), Some(&key[..]), true), Ok(Start::Go));
    }

    #[test]
    fn a_current_version_that_does_not_check_out_is_not_run() {
        let (data, key) = (dir("d-changed"), public());
        lay(&data, "0.6.0");
        std::fs::write(versions(&data).join("0.6.0").join(PROGRAM), b"progran").unwrap();
        state(&data, serde_json::json!({ "current": "0.6.0" }));
        assert_eq!(decide(&data, "0.5.1", &on("0.5.1", true), Some(&key[..]), true), Ok(Start::Go), "a changed file");
        assert_eq!(decide(&data, "0.5.1", &on("0.5.1", true), None, true), Ok(Start::Go), "no key to check it with");
        // Below the floor: neither the current version nor this one may run on the database.
        let data = dir("d-floor");
        lay(&data, "0.6.0");
        state(&data, serde_json::json!({ "current": "0.6.0", "floor": "0.7.0" }));
        match decide(&data, "0.5.1", &on("0.5.1", true), Some(&key[..]), true) {
            Ok(Start::Refuse(why)) => assert!(why.contains("0.7.0"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_current_version_older_than_the_installed_program_gives_way_to_it() {
        let (data, key) = (dir("d-older"), public());
        lay(&data, "0.5.0");
        state(&data, serde_json::json!({ "current": "0.5.0", "confirmed": ["0.4.0", "0.5.0"] }));
        assert_eq!(decide(&data, "0.5.1", &on("0.5.1", true), Some(&key[..]), false), Ok(Start::Go));
        let now = State::load(&data).unwrap().unwrap();
        assert_eq!((now.current.as_str(), now.confirmed), ("0.5.1", vec!["0.4.0".to_string(), "0.5.0".into(), "0.5.1".into()]));
    }

    #[test]
    fn a_version_that_did_not_confirm_is_put_aside_when_the_server_starts() {
        let (data, key) = (dir("d-bad"), public());
        state(&data, serde_json::json!({ "current": "0.5.1", "trying": "0.6.0" }));
        // A command beside a switch that is under way leaves it alone.
        assert_eq!(decide(&data, "0.5.1", &on("0.5.1", true), Some(&key[..]), false), Ok(Start::Go));
        assert_eq!(State::load(&data).unwrap().unwrap().trying.as_deref(), Some("0.6.0"));
        assert_eq!(decide(&data, "0.5.1", &on("0.5.1", true), Some(&key[..]), true), Ok(Start::Go));
        let now = State::load(&data).unwrap().unwrap();
        assert_eq!((now.trying, now.bad[0].version.as_str(), now.current.as_str()), (None, "0.6.0", "0.5.1"));
        assert!(now.bad[0].reason.contains("没有完成") && now.bad[0].at > 0);
    }

    #[test]
    fn a_state_that_cannot_be_read_is_an_error_not_a_guess() {
        let (data, key) = (dir("d-broken"), public());
        std::fs::create_dir_all(versions(&data)).unwrap();
        std::fs::write(versions(&data).join("state.json"), "{").unwrap();
        assert!(decide(&data, "0.5.1", &on("0.5.1", true), Some(&key[..]), true).is_err());
    }

    #[test]
    fn the_current_version_and_the_two_before_it_stay_on_disk() {
        let data = dir("prune");
        for v in ["0.1.0", "0.2.0", "0.3.0", "0.4.0", "0.5.0"] {
            lay(&data, v);
        }
        std::fs::create_dir_all(versions(&data).join("notes-of-mine")).unwrap();
        let state = State { current: "0.4.0".into(), confirmed: vec!["0.1.0".into(), "0.2.0".into(), "0.3.0".into(), "0.4.0".into()], ..State::default() };
        prune(&data, &state);
        let left = |v: &str| versions(&data).join(v).exists();
        assert!(!left("0.1.0"), "older than the two before the current one");
        assert!(left("0.2.0") && left("0.3.0") && left("0.4.0"));
        assert!(left("0.5.0"), "kept and not tried yet");
        assert!(left("notes-of-mine"), "not a version: not this program's to remove");
    }

    #[test]
    fn another_version_may_run_only_when_it_is_kept_and_not_too_old() {
        let (data, key) = (dir("runnable"), public());
        let key = Some(key.as_slice());
        lay(&data, "0.6.0");
        lay(&data, "0.4.0");
        state(&data, serde_json::json!({ "current": "0.5.1", "floor": "0.5.0" }));
        let installed = on("0.5.1", false);
        assert_eq!(runnable_as(&data, "0.6.0", &installed, key), Ok(versions(&data).join("0.6.0").join(PROGRAM)));
        assert_eq!(runnable_as(&data, "0.5.1", &installed, key), Ok(PathBuf::from("/opt/cms-harness")), "the installed program is run from where it is installed");
        assert!(runnable_as(&data, "0.4.0", &installed, key).unwrap_err().contains("0.5.0"), "below the floor of the database");
        assert!(runnable_as(&data, "0.7.0", &installed, key).is_err(), "never kept");
        assert!(runnable_as(&data, "../0.6.0", &installed, key).unwrap_err().contains("版本号"));
        std::fs::write(versions(&data).join("0.6.0").join(PROGRAM), b"progran").unwrap();
        assert!(runnable_as(&data, "0.6.0", &installed, key).unwrap_err().contains("校验值"), "checked again before every run");
        // Nothing older than the installed program runs, whatever the floor says.
        state(&data, serde_json::json!({ "current": "0.5.1" }));
        assert!(runnable_as(&data, "0.4.0", &on("0.5.1", false), key).unwrap_err().contains("装在服务器上"));
    }

    #[test]
    fn a_version_that_failed_is_written_down_once() {
        let data = dir("mark-bad");
        mark_bad(&data, "0.6.0", "first").unwrap();
        mark_bad(&data, "0.7.0", "other").unwrap();
        mark_bad(&data, "0.6.0", "second").unwrap();
        let bad: Vec<(String, String)> = State::load(&data).unwrap().unwrap().bad.into_iter().map(|b| (b.version, b.reason)).collect();
        assert_eq!(bad, vec![("0.7.0".to_string(), "other".to_string()), ("0.6.0".into(), "second".into())]);
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(older("0.9.0", "0.10.0") && !older("1.0.0", "0.99.99") && !older("0.6.0", "0.6.0"));
        for odd in ["0.6", "0.6.0.1", "0.6.0-rc1", "../x", "+1.2.3", "", "1..2"] {
            assert_eq!(parse(odd), None, "{odd}");
        }
        assert!(older("nonsense", "0.0.1"), "what is not a version is older than any");
    }
}
