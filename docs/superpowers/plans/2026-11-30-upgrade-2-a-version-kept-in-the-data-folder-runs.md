# Upgrade, part 2: a version kept in the data folder runs — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A signed release kept under `<HC_DATA>/versions/` runs in place of the installed program when `versions/state.json` names it, nothing kept there runs unless its signature and checksum still check out, and a version that was tried and did not confirm is put aside with the reason.

**Architecture:** One new module, `src/upgrade.rs`. `verified` checks release notes against a public key and a program against the notes; `keep` unpacks an upgrade package into `versions/<version>/`; `State` is `versions/state.json`; `decide` is the five steps of the spec as a function of the folder, with no process state, so every step has a unit test; `at_start`, `confirm` and `give_up` wrap it with this process's own version, key and `exec`. `src/main.rs` calls `at_start` before it opens anything.

**Tech Stack:** Rust 2021; `ring` (Ed25519), `sha2`, `hex`, `zip`, `serde_json`, all already dependencies.

**Spec:** `docs/superpowers/specs/2026-11-29-upgrade-design.md`, the sections “签名和发版” (what a program accepts) and “版本放在哪里，怎么换过去”. This is part 2 of 4. Part 1 (a database old versions can read) is on this branch. Part 3 is the rehearsal, the switch from the running server (stop writes, save the database, write `trying`, run the new program), going back, and the admin page; part 4 is signing and the upgrade packages in the release workflow, the Gitee mirror, downloading, the daily check and the notice.

## Global Constraints

- Work in the worktree `/Users/hongjiazhao/Desktop/code/cms-harness/.claude/worktrees/upgrade-base`, branch `worktree-upgrade-base`. Other sessions commit to `main` in the main checkout: never commit, stash, reset or switch branches there.
- Toolchain: `cargo +1.98.0 … --locked`, with `CARGO_BUILD_JOBS=6` and `-- --test-threads=4`. Never change `Cargo.lock`, never add a dependency, leave `.cargo/config.toml` as it is.
- Before the last task is done, the whole suite passes three ways: SQLite (`CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --no-fail-fast -- --test-threads=4`), SQLite on a file (`HC_TEST_FILE=1` and the same command), Postgres (`HC_TEST_DATABASE_URL="postgres://postgres:$(docker inspect hc-pg --format '{{range .Config.Env}}{{println .}}{{end}}' | sed -n 's/^POSTGRES_PASSWORD=//p')@127.0.0.1:5433/postgres"` and the same command; the server is the Docker container `hc-pg`; never print the password). Then `CARGO_BUILD_JOBS=6 cargo +1.98.0 clippy --all-targets --locked -- -D warnings` is clean.
- Known before this plan, on `main` too, and not this plan's to fix: `tests/channels_link.rs` fails two tests on a SQLite file and three on Postgres (“a read connection was asked to write”, and a foreign key on `connections`). Anything else that fails is this plan's.
- Test first: write the test, run it, see it fail for the stated reason, then implement.
- No `unsafe`. No new dependency.
- Nothing kept in the data folder is run before `kept` has checked it again. A version string is joined to a path only after `parse` accepted it (digits and dots: it cannot name another folder).
- What only tests need (`HC_TEST_UPGRADE_KEY`, `HC_TEST_UPGRADE_FAIL`) is read only when `cfg!(debug_assertions)`: a release build has none of it.
- Comments and doc comments are plain English describing what is, in the existing voice. User-facing messages are Chinese. The messages of this part go to stderr, so they need no line in `src/i18n/en.tsv`.
- Ponytail: the shortest correct change; a deliberate simplification carries `// ponytail:` naming its ceiling.
- Commit messages end with `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`. Commit on the working branch only; never push.

---

## File Structure

- Create `src/upgrade.rs` — everything about kept versions: `Notes`, `verified`, `kept`, `keep`, `State`, `decide`, `at_start`, `confirm`, `give_up`, `prune`, and its unit tests.
- Modify `src/lib.rs` — `pub mod upgrade;`.
- Modify `src/main.rs` — `at_start` before anything is opened; the `version` command; `confirm` and `give_up` around opening the database.
- Modify `src/api.rs:859` — the MCP endpoint names the version that runs (`upgrade::me()`).
- Create `tests/upgrade_start.rs` — the built program started on data folders laid out as an upgrade would leave them.

---

### Task 1: Release notes, and what makes a program acceptable

**Files:**
- Create: `src/upgrade.rs`
- Modify: `src/lib.rs` (add `pub mod upgrade;` after `pub mod tls;`)

**Interfaces:**
- Produces: `pub const PROGRAM: &str = "cms-harness"`, `NOTES = "latest.json"`, `SIGNATURE = "latest.json.sig"`; `pub fn platform() -> Option<&'static str>`; `pub fn parse(version: &str) -> Option<(u64, u64, u64)>`; `pub fn older(a: &str, b: &str) -> bool`; `pub struct Notes { version: String, date: String, security: bool, back_to: Option<String>, notes: Value, files: BTreeMap<String, FileNote> }`; `pub fn verified(key: Option<&[u8]>, notes: &[u8], signature: &[u8], program: &[u8]) -> Result<Notes, String>`; `pub fn key() -> Option<Vec<u8>>`; `pub fn me() -> String`.

- [ ] **Step 1: Create the module with its tests and no implementation**

Add `pub mod upgrade;` to `src/lib.rs`. Create `src/upgrade.rs`:

```rust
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
        let mut files = Map::new();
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

    #[test]
    fn versions_compare_as_numbers() {
        assert!(older("0.9.0", "0.10.0") && !older("1.0.0", "0.99.99") && !older("0.6.0", "0.6.0"));
        for odd in ["0.6", "0.6.0.1", "0.6.0-rc1", "../x", "+1.2.3", "", "1..2"] {
            assert_eq!(parse(odd), None, "{odd}");
        }
        assert!(older("nonsense", "0.0.1"), "what is not a version is older than any");
    }
}
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --lib upgrade -- --test-threads=4`
Expected: does not compile: `cannot find function 'verified'`, `'platform'`, `'older'`, `'parse'`.

- [ ] **Step 3: Implement**

Insert between the constants and the tests module:

```rust
/// The Ed25519 key release notes are signed with. None until the first signed release is made (part 4 of
/// the upgrade work sets it): until then no package is accepted.
const PUBLIC_KEY: Option<[u8; 32]> = None;

/// The key this program checks signatures with. A test build takes one from `HC_TEST_UPGRADE_KEY` (hex).
pub fn key() -> Option<Vec<u8>> {
    if cfg!(debug_assertions) {
        if let Some(key) = std::env::var("HC_TEST_UPGRADE_KEY").ok().and_then(|k| hex::decode(k).ok()) {
            return Some(key);
        }
    }
    PUBLIC_KEY.map(|k| k.to_vec())
}

/// The version this program is. A test build runs one build as several versions: with `HC_TEST_UPGRADE_KEY`
/// set, a copy kept in a version's folder is the version the notes beside it name.
pub fn me() -> String {
    if cfg!(debug_assertions) && std::env::var_os("HC_TEST_UPGRADE_KEY").is_some() {
        let beside = std::env::current_exe().ok().and_then(|p| std::fs::read(p.with_file_name(NOTES)).ok());
        if let Some(notes) = beside.and_then(|b| serde_json::from_slice::<Notes>(&b).ok()) {
            return notes.version;
        }
    }
    env!("CARGO_PKG_VERSION").to_string()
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
```

- [ ] **Step 4: Run the tests to see them pass**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --lib upgrade -- --test-threads=4`
Expected: `test result: ok. 2 passed`.

- [ ] **Step 5: Commit**

```bash
git add src/upgrade.rs src/lib.rs
git commit -m "feat: a release is accepted by its signature and checksum, not by where it came from

Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>"
```

---

### Task 2: Keeping a package, and the state file

**Files:**
- Modify: `src/upgrade.rs`

**Interfaces:**
- Consumes: `verified`, `parse`, `older`, `Notes`, `PROGRAM`, `NOTES`, `SIGNATURE` (Task 1); `crate::store::private_dir(&Path) -> std::io::Result<()>`.
- Produces: `pub fn versions(data: &Path) -> PathBuf`; `pub fn kept(data: &Path, version: &str, key: Option<&[u8]>) -> Result<Notes, String>`; `pub fn keep(data: &Path, package: &[u8], me: &str, key: Option<&[u8]>) -> Result<Notes, String>`; `pub struct State { current: String, trying: Option<String>, floor: Option<String>, bad: Vec<Bad>, confirmed: Vec<String>, more: Map<String, Value> }` with `State::load(data) -> Result<Option<State>, String>` and `State::save(&self, data) -> Result<(), String>`; `pub struct Bad { version: String, reason: String, at: u64, more: Map<String, Value> }`; `fn now() -> u64`.

- [ ] **Step 1: Write the failing tests**

Add inside `mod tests`:

```rust
    /// An empty folder of this test's own.
    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cms-harness-upgrade-unit-{name}-{}", std::process::id()));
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
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --lib upgrade -- --test-threads=4`
Expected: does not compile: `cannot find function 'keep'`, `'kept'`, `'versions'`, `cannot find type 'State'`.

- [ ] **Step 3: Implement**

Insert after `verified`:

```rust
/// An upgrade package is one platform's program, the notes and their signature: at most this much of it is read.
const MAX_PACKAGE: u64 = 100 * 1024 * 1024;

/// Where the kept versions and the state are.
pub fn versions(data: &Path) -> PathBuf {
    data.join("versions")
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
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
```

- [ ] **Step 4: Run the tests to see them pass**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --lib upgrade -- --test-threads=4`
Expected: `test result: ok. 4 passed`.

- [ ] **Step 5: Commit**

```bash
git add src/upgrade.rs
git commit -m "feat: an upgrade package is kept under its version, beside a state that says which version runs

Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>"
```

---

### Task 3: The first thing a program does: which version runs

**Files:**
- Modify: `src/upgrade.rs`

**Interfaces:**
- Consumes: `State`, `Bad`, `kept`, `versions`, `older`, `now`, `PROGRAM` (Tasks 1 and 2).
- Produces: `pub struct Installed { pub path: PathBuf, pub version: String, pub is_me: bool }`; `pub enum Start { Go, Trying, Run(PathBuf), Refuse(String) }` (derives `Debug, PartialEq`); `pub fn decide(data: &Path, me: &str, installed: &Installed, key: Option<&[u8]>, serving: bool) -> Result<Start, String>`; `fn below(version: &str, floor: &Option<String>) -> bool`.

The five steps of the spec (“程序每次启动的第一件事”), in order, the first that fits:

1. No state: go on.
2. This program is the version being tried: go on as a switch (`Start::Trying`).
3. This is the installed program, and the current version is another, not older than it, not below the floor, and checks out: run that one (`Start::Run`). Otherwise stay, and say why on stderr.
4. A server is starting and a version is still being tried: it did not confirm. It goes to `bad`, `trying` is cleared.
5. This is the installed program and it is newer than the current version: it is the current version now.

Then: this program is below the floor: refuse to start (`Start::Refuse`).

- [ ] **Step 1: Write the failing tests**

Add inside `mod tests`:

```rust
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
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --lib upgrade -- --test-threads=4`
Expected: does not compile: `cannot find function 'decide'`, `cannot find struct 'Installed'`, `failed to resolve: use of undeclared type 'Start'`.

- [ ] **Step 3: Implement**

Insert after `impl State`:

```rust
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
```

- [ ] **Step 4: Run the tests to see them pass**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --lib upgrade -- --test-threads=4`
Expected: `test result: ok. 11 passed`.

- [ ] **Step 5: Commit**

```bash
git add src/upgrade.rs
git commit -m "feat: which version runs is decided from the data folder, in five steps

Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>"
```

---

### Task 4: The program does it: hand over, confirm, give up

**Files:**
- Modify: `src/upgrade.rs`
- Modify: `src/main.rs` (the doc comment at the top, `USAGE`, the `known` match, after `let data = …`, the `Err(e)` arm of opening the database, the `None =>` arm of the command match)
- Modify: `src/api.rs:859`
- Create: `tests/upgrade_start.rs`

**Interfaces:**
- Consumes: everything of Tasks 1 to 3.
- Produces: `pub fn installed() -> Installed`; `pub fn at_start(data: &Path, serving: bool) -> Result<bool, String>` (Ok(true): this is the version being tried; Err: do not start, with why); `pub fn confirm(data: &Path) -> Result<(), String>`; `pub fn give_up(data: &Path, reason: &str) -> String`; `fn prune(data: &Path, state: &State)`. Part 3 calls `keep`, `confirm` (after its page check) and `give_up`, and starts a switch by writing `State::trying` and running `versions(data).join(v).join(PROGRAM)` with `HC_INSTALLED_PATH` and `HC_INSTALLED_VERSION` set as `installed()` has them.

- [ ] **Step 1: Write the failing unit test for what is left on disk**

Add inside `mod tests` of `src/upgrade.rs`:

```rust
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
```

- [ ] **Step 2: Write the failing tests with the real program**

Create `tests/upgrade_start.rs`:

```rust
//! Which version runs, with the built program: the installed one hands over to the version the data folder
//! names, never to one that does not check out, and a version that was tried confirms itself or is put aside.
#![cfg(unix)]
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

const INSTALLED: &str = env!("CARGO_BIN_EXE_cms-harness");
const MINE: &str = env!("CARGO_PKG_VERSION");
const NEWER: &str = "99.0.0";

fn pair() -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap()
}

/// A data folder of one test's own.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("cms-harness-upgrade-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("versions")).unwrap();
        Folder(dir)
    }

    /// This build's program kept as `version`, signed, as an upgrade package leaves one. A test build takes
    /// the version of a kept copy from the notes beside it.
    fn keep(&self, version: &str, back_to: Option<&str>) -> PathBuf {
        let dir = self.0.join("versions").join(version);
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("cms-harness");
        std::fs::copy(INSTALLED, &program).unwrap();
        let bytes = std::fs::read(&program).unwrap();
        let mut files = serde_json::Map::new();
        files.insert(cms_harness::upgrade::platform().unwrap().into(), json!({ "sha256": hex::encode(Sha256::digest(&bytes)), "size": bytes.len() }));
        let notes = serde_json::to_vec(&json!({ "version": version, "back_to": back_to, "files": files })).unwrap();
        std::fs::write(dir.join("latest.json.sig"), pair().sign(&notes).as_ref()).unwrap();
        std::fs::write(dir.join("latest.json"), notes).unwrap();
        program
    }

    fn set(&self, state: Value) {
        std::fs::write(self.0.join("versions/state.json"), state.to_string()).unwrap();
    }

    fn state(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.0.join("versions/state.json")).unwrap()).unwrap()
    }

    /// `program` on this folder, as a supervisor starts it: knowing nothing of an installed program.
    fn command(&self, program: &Path) -> Command {
        let mut c = Command::new(program);
        c.env("HC_DATA", &self.0)
            .env("HC_TEST_UPGRADE_KEY", hex::encode(pair().public_key().as_ref()))
            .env("HC_HOST", "127.0.0.1")
            .env_remove("HC_DB")
            .env_remove("HC_DATABASE_URL")
            .env_remove("HC_TLS")
            .env_remove("HC_INSTALLED_PATH")
            .env_remove("HC_INSTALLED_VERSION")
            .env_remove("HC_TEST_UPGRADE_FAIL");
        c
    }

    /// What `cms-harness version` says and how it ended, asked of the installed program.
    fn version(&self) -> (String, Output) {
        let out = self.command(Path::new(INSTALLED)).arg("version").output().unwrap();
        (String::from_utf8_lossy(&out.stdout).trim().to_string(), out)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Stops the program when the test ends, however it ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts the server `command` is and waits until it answers.
async fn serve(mut command: Command) -> Running {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let origin = format!("http://127.0.0.1:{port}");
    let mut running = Running(command.env("HC_PORT", port.to_string()).env("HC_ORIGIN", &origin).spawn().unwrap());
    // Asked as a browser would: the entry protection turns script tools away.
    let client = reqwest::Client::builder().user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36").build().unwrap();
    let started = Instant::now();
    loop {
        if let Ok(Some(status)) = running.0.try_wait() {
            panic!("the program stopped as it started ({status})");
        }
        match client.get(format!("{origin}/admin/login")).send().await {
            Ok(r) => {
                assert_eq!(r.status(), 200);
                return running;
            }
            Err(_) if started.elapsed() < Duration::from_secs(60) => tokio::time::sleep(Duration::from_millis(200)).await,
            Err(e) => panic!("the program never answered: {e}"),
        }
    }
}

#[test]
fn the_installed_program_runs_the_current_version() {
    let folder = Folder::new("run");
    assert_eq!(folder.version().0, MINE, "no version was ever kept here");
    folder.keep(NEWER, None);
    folder.set(json!({ "current": NEWER, "confirmed": [MINE, NEWER] }));
    assert_eq!(folder.version().0, NEWER);
}

#[test]
fn a_program_file_that_was_changed_is_not_run() {
    let folder = Folder::new("changed");
    let program = folder.keep(NEWER, None);
    folder.set(json!({ "current": NEWER }));
    let mut bytes = std::fs::read(&program).unwrap();
    bytes.push(0);
    std::fs::write(&program, bytes).unwrap();
    let (version, out) = folder.version();
    assert_eq!(version, MINE);
    assert!(String::from_utf8_lossy(&out.stderr).contains("校验值"), "why is said");
}

#[test]
fn a_version_older_than_the_installed_program_is_not_run() {
    let folder = Folder::new("older");
    folder.keep("0.0.1", None);
    folder.set(json!({ "current": "0.0.1", "confirmed": ["0.0.1"] }));
    assert_eq!(folder.version().0, MINE);
    assert_eq!(folder.state()["current"], MINE, "the installed program is the current version now");
}

#[test]
fn a_program_older_than_the_database_allows_does_not_start() {
    let folder = Folder::new("floor");
    folder.set(json!({ "current": NEWER, "floor": NEWER }));
    let (version, out) = folder.version();
    assert!(!out.status.success() && version.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains(NEWER), "which version to install is said");
    assert!(!folder.0.join("harness.db").exists(), "nothing was opened");
}

#[tokio::test]
async fn a_version_that_did_not_confirm_is_put_aside_when_the_server_starts() {
    let folder = Folder::new("aside");
    folder.set(json!({ "current": MINE, "trying": NEWER, "confirmed": [MINE] }));
    let _running = serve(folder.command(Path::new(INSTALLED))).await;
    let state = folder.state();
    assert_eq!((&state["trying"], &state["bad"][0]["version"], &state["current"]), (&Value::Null, &json!(NEWER), &json!(MINE)));
}

#[tokio::test]
async fn a_version_being_tried_confirms_itself_once_the_database_opens() {
    let folder = Folder::new("confirm");
    let program = folder.keep(NEWER, Some(MINE));
    folder.set(json!({ "current": MINE, "trying": NEWER, "confirmed": [MINE] }));
    // As the switch runs it: told who the installed program is.
    let mut command = folder.command(&program);
    command.env("HC_INSTALLED_PATH", INSTALLED).env("HC_INSTALLED_VERSION", MINE);
    let running = serve(command).await;
    let state = folder.state();
    assert_eq!((&state["current"], &state["trying"], &state["floor"]), (&json!(NEWER), &Value::Null, &json!(MINE)));
    assert_eq!(state["confirmed"], json!([MINE, NEWER]));
    drop(running);
    assert_eq!(folder.version().0, NEWER, "the installed program hands over to it from now on");
}

#[tokio::test]
async fn a_version_being_tried_that_does_not_pass_hands_back() {
    let folder = Folder::new("back");
    let program = folder.keep(NEWER, None);
    folder.set(json!({ "current": MINE, "trying": NEWER, "confirmed": [MINE] }));
    let mut command = folder.command(&program);
    command.env("HC_INSTALLED_PATH", INSTALLED).env("HC_INSTALLED_VERSION", MINE).env("HC_TEST_UPGRADE_FAIL", NEWER);
    // The same process goes on as the installed program, and answers.
    let running = serve(command).await;
    let state = folder.state();
    assert_eq!((&state["current"], &state["trying"], &state["bad"][0]["version"]), (&json!(MINE), &Value::Null, &json!(NEWER)));
    assert!(state["bad"][0]["reason"].as_str().unwrap().contains("故意"), "{state}");
    drop(running);
    assert_eq!(folder.version().0, MINE);
}
```

- [ ] **Step 3: Run the unit test to see it fail**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --lib upgrade -- --test-threads=4`
Expected: does not compile: `cannot find function 'prune'`.

- [ ] **Step 4: Implement in `src/upgrade.rs`, and see the tests with the real program fail**

Insert after `decide`:

```rust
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
    let mut command = std::process::Command::new(program);
    command.args(std::env::args_os().skip(1));
    if program == installed.path {
        command.env_remove("HC_INSTALLED_PATH").env_remove("HC_INSTALLED_VERSION");
    } else {
        command.env("HC_INSTALLED_PATH", &installed.path).env("HC_INSTALLED_VERSION", &installed.version);
    }
    format!("没能换成 {} 运行：{}", program.display(), command.exec())
}

#[cfg(not(unix))]
fn run(program: &Path, _: &Installed) -> String {
    format!("这个系统上不能换成 {} 运行", program.display())
}

/// The first thing the program does, before it opens anything: runs the version the data folder names in
/// this process's place, or goes on. Ok(true): this is the version being switched to. Err: do not start.
pub fn at_start(data: &Path, serving: bool) -> Result<bool, String> {
    let (me, installed, key) = (me(), installed(), key());
    match decide(data, &me, &installed, key.as_deref(), serving) {
        Ok(Start::Go) => Ok(false),
        Ok(Start::Trying) => Ok(true),
        Ok(Start::Refuse(why)) => Err(why),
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
```

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --lib upgrade -- --test-threads=4`
Expected: `test result: ok. 12 passed`.

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --test upgrade_start -- --test-threads=4`
Expected: FAIL, all seven: `version` is not a command yet (the program prints its usage and ends with 2), and no program looks at `versions/state.json`.

- [ ] **Step 5: Wire it into `src/main.rs` and `src/api.rs`**

In `src/main.rs`:

Add to the doc comment at the top, after the `export` line:

```rust
//!   cms-harness version                                 print the version that runs here
```

Add to `USAGE`, after the `export` line (before the closing `";`):

```
  cms-harness version                                  打印在这里运行的版本
```

In the `known` match, change `Some("backup") => true,` to:

```rust
        Some("backup" | "version") => true,
```

Change `use cms_harness::{api, auth, backup, changes, convert, store, App};` to:

```rust
use cms_harness::{api, auth, backup, changes, convert, store, upgrade, App};
```

Directly after `let data = PathBuf::from(env("HC_DATA", "data"));`:

```rust
    // Which version runs here is settled before anything of the environment is opened: the version the data
    // folder names takes this process's place, and every command runs as it too (`upgrade`).
    let trying = match upgrade::at_start(&data, args.is_empty()) {
        Ok(trying) => trying,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::FAILURE;
        }
    };
    if args.first().map(String::as_str) == Some("version") {
        println!("{}", upgrade::me());
        return ExitCode::SUCCESS;
    }
```

Change the arm that reports a database that did not open to:

```rust
        Err(e) => {
            eprintln!("无法打开数据库 {shown}：{e}");
            // A version being switched to that cannot open the database hands back to the one before it.
            if trying {
                eprintln!("{}", upgrade::give_up(&data, &format!("打不开数据库：{e}")));
            }
            return ExitCode::FAILURE;
        }
```

Change `None => serve(conn, data, port),` to:

```rust
        None => {
            // ponytail: a version being switched to confirms as soon as the database has opened (its change of
            // structure is guarded, `store::setup`). The check of every page goes before this with the rehearsal.
            if trying {
                if let Err(e) = upgrade::confirm(&data) {
                    eprintln!("这个版本没有通过检查：{e}");
                    drop(conn);
                    eprintln!("{}", upgrade::give_up(&data, &e));
                    return ExitCode::FAILURE;
                }
            }
            serve(conn, data, port)
        }
```

The command match further down has `Some(_) => { eprintln!("{USAGE}"); ExitCode::from(2) }` as its last arm: `version` returned before it, so nothing is added there.

In `src/api.rs`, line 859, change `env!("CARGO_PKG_VERSION")` to `crate::upgrade::me()`:

```rust
    let info = json!({ "name": "cms-harness", "version": crate::upgrade::me() });
```

- [ ] **Step 6: Run the tests to see them pass**

Run: `CARGO_BUILD_JOBS=6 cargo +1.98.0 test --locked --test upgrade_start -- --test-threads=4`
Expected: `test result: ok. 7 passed`.

- [ ] **Step 7: The whole suite, three ways, and clippy**

Run the three commands and clippy of “Global Constraints”.
Expected: everything passes except the `tests/channels_link.rs` failures named there; clippy is clean.

- [ ] **Step 8: Commit**

```bash
git add src/upgrade.rs src/main.rs src/api.rs tests/upgrade_start.rs
git commit -m "feat: the installed program hands over to the version the data folder names; a version tried confirms or is put aside

Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>"
```

---

## What this part leaves for the next

- No package gets into `versions/` by itself yet: `keep` has no caller outside tests. Part 3's admin page (upload) and part 4 (download) call it.
- `PUBLIC_KEY` is `None`, so a release build accepts nothing. Part 4 sets it when the signing key is made.
- A switch is started by hand only (write `trying`, run the kept program). Part 3 starts it from the running server, after the rehearsal, and puts the check of every page before `confirm`.
