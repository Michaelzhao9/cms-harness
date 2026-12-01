//! Versions of the program kept in the data folder, and which of them runs.
//!
//! `<data>/versions/<version>/` holds a release's program, its notes (`latest.json`) and the notes'
//! signature; `<data>/versions/state.json` says which version runs. The program the server's supervisor
//! starts (the installed one) is never changed: when the state names another version, it runs that one in
//! its place. Nothing kept here is run before its signature and checksum are checked again.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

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

    #[test]
    fn versions_compare_as_numbers() {
        assert!(older("0.9.0", "0.10.0") && !older("1.0.0", "0.99.99") && !older("0.6.0", "0.6.0"));
        for odd in ["0.6", "0.6.0.1", "0.6.0-rc1", "../x", "+1.2.3", "", "1..2"] {
            assert_eq!(parse(odd), None, "{odd}");
        }
        assert!(older("nonsense", "0.0.1"), "what is not a version is older than any");
    }
}
