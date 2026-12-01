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

    #[test]
    fn versions_compare_as_numbers() {
        assert!(older("0.9.0", "0.10.0") && !older("1.0.0", "0.99.99") && !older("0.6.0", "0.6.0"));
        for odd in ["0.6", "0.6.0.1", "0.6.0-rc1", "../x", "+1.2.3", "", "1..2"] {
            assert_eq!(parse(odd), None, "{odd}");
        }
        assert!(older("nonsense", "0.0.1"), "what is not a version is older than any");
    }
}
