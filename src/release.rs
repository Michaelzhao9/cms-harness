//! Finding and fetching a release.
//!
//! Releases are published in two places, Gitee and GitHub, and each gives the same files: the newest release's
//! notes (`latest.json`), their signature, and one upgrade package for each platform. The program asks both at
//! once and goes by whichever first gives notes signed with its key, so a server inside China is answered by
//! Gitee and one elsewhere by GitHub, with nothing set and no region guessed. A source is only where bytes come
//! from: what they are worth is for the signature to say. A request says nothing of the site it comes from.
//!
//! What was seen is kept in `<data>/versions/seen.json`, so the admin shows it without the network. The first
//! time a version newer than the running one is seen, the notification destinations are told, once.

use crate::upgrade::{self, older, Notes, NOTES, PROGRAM, SIGNATURE};
use crate::{App, Shared};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// The most that is read of the notes, their signature, or a source's word on which release is the newest.
const SMALL: u64 = 1024 * 1024;
/// No package is read past this, whatever the notes say (Gitee takes no larger file either).
const MAX_PACKAGE: u64 = 100 * 1024 * 1024;
/// How long both sources together have to say which release is the newest.
const ASK: Duration = Duration::from_secs(20);
/// How long one source has to give a package.
const DOWNLOAD: Duration = Duration::from_secs(600);
const DAY: u64 = 24 * 60 * 60;

/// One place releases are published.
#[derive(Clone, Debug)]
pub struct Source {
    pub name: &'static str,
    /// Where it says which release is the newest: JSON with a `tag_name`, the release's files then being
    /// under `<files>/<tag_name>`. None: `files` is the newest release already.
    pub latest: Option<String>,
    pub files: String,
}

impl Source {
    /// The address a release's files are under: those of `version`, or, with none named, of the newest one.
    async fn folder(&self, http: &reqwest::Client, version: Option<&str>) -> Result<String, String> {
        let Some(latest) = &self.latest else {
            return Ok(self.files.clone());
        };
        let tag = match version {
            Some(version) => format!("v{version}"),
            None => {
                let said: Value = serde_json::from_slice(&get(http, latest.clone(), SMALL, ASK).await?).map_err(|_| "回答读不懂。")?;
                said["tag_name"].as_str().unwrap_or_default().to_string()
            }
        };
        // The tag becomes part of an address: nothing but `v1.2.3` does.
        if tag.strip_prefix('v').and_then(upgrade::parse).is_none() {
            return Err("回答读不懂。".into());
        }
        Ok(format!("{}/{tag}", self.files))
    }
}

/// Where releases come from, and the key their notes are signed with.
#[derive(Clone, Debug)]
pub struct Releases {
    pub sources: Vec<Source>,
    pub key: Option<Vec<u8>>,
}

/// The newest release this environment has seen.
#[derive(Serialize, Clone, Debug)]
pub struct Known {
    pub notes: Notes,
    /// When a source last said so, in seconds since 1970.
    pub at: u64,
    /// Which source said so.
    pub source: String,
    /// Whether it is newer than the version running.
    pub newer: bool,
    /// Whether its program is kept in the data folder already, and checks out.
    pub kept: bool,
}

/// The newest release as a source gave it, its signature checked.
struct Answer {
    notes: Notes,
    text: String,
    signature: Vec<u8>,
    /// Which of the sources gave it.
    source: usize,
}

/// `versions/seen.json`: the notes as they came, with their signature, so that reading them back believes the
/// signature and not the file. Like the state beside it, the file only ever gains fields, and what another
/// version wrote in it stays.
#[derive(Serialize, Deserialize)]
struct Seen {
    notes: String,
    /// In hex.
    signature: String,
    at: u64,
    source: String,
    #[serde(flatten)]
    more: Map<String, Value>,
}

fn file(data: &Path) -> PathBuf {
    upgrade::versions(data).join("seen.json")
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The notes, when `signature` is that of the release key over them and they name a version. The program they
/// describe is not here yet: `upgrade::keep` checks it against them when it arrives.
fn signed(key: &[u8], notes: &[u8], signature: &[u8]) -> Option<Notes> {
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(notes, signature).ok()?;
    serde_json::from_slice::<Notes>(notes).ok().filter(|n| upgrade::parse(&n.version).is_some())
}

/// What is kept of the newest release seen, when its signature still checks out.
fn seen(data: &Path, key: Option<&[u8]>) -> Option<(Seen, Notes)> {
    let seen: Seen = serde_json::from_slice(&std::fs::read(file(data)).ok()?).ok()?;
    let notes = signed(key?, seen.notes.as_bytes(), &hex::decode(&seen.signature).ok()?)?;
    Some((seen, notes))
}

/// One public file. An address that answers anything but the file has not answered.
async fn get(http: &reqwest::Client, url: String, max: u64, within: Duration) -> Result<Vec<u8>, String> {
    let failed = |e: reqwest::Error| format!("没有连上，或者中途断了（{}）。", e.without_url());
    let mut answer = http.get(url).timeout(within).send().await.map_err(failed)?;
    if !answer.status().is_success() {
        return Err(format!("回答是 {}。", answer.status().as_u16()));
    }
    let large = || "文件比版本说明里写的大得多，没有读完。".to_string();
    if answer.content_length().is_some_and(|n| n > max) {
        return Err(large());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = answer.chunk().await.map_err(failed)? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > max {
            return Err(large());
        }
    }
    Ok(bytes)
}

/// A client that says its name and nothing else: no cookie is kept, and no address or id of the site is sent.
fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().user_agent(PROGRAM).connect_timeout(Duration::from_secs(10)).build().map_err(|e| e.to_string())
}

/// The notes inside a package, when it can be opened at all (`upgrade::keep` says what is wrong with one that cannot).
fn inside(package: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(package)).ok()?;
    let mut notes = Vec::new();
    zip.by_name(NOTES).ok()?.take(SMALL).read_to_end(&mut notes).ok()?;
    Some(notes)
}

/// What a group reads of a new version.
fn announcement(notes: &Notes) -> String {
    let mut text = format!("有新版本 {}", notes.version);
    if notes.security {
        text.push_str("（安全修补，请尽快升级）");
    }
    let line = notes.notes["zh"].as_str().or(notes.notes["en"].as_str()).unwrap_or_default().trim();
    if !line.is_empty() {
        text.push_str(&format!("：{line}"));
    }
    text
}

/// One look is written down at a time: two that see a new version together say so once.
static WRITING: Mutex<()> = Mutex::new(());

impl Releases {
    /// The two sources and the key of this program. A test build takes two stand-ins from
    /// `HC_TEST_UPGRADE_SOURCES` (`<for Gitee> <for GitHub>`, the first saying its newest tag at `/latest`).
    pub fn real() -> Releases {
        let mut gitee = Source {
            name: "Gitee",
            latest: Some("https://gitee.com/api/v5/repos/mr_z1111/cms-harness/releases/latest".into()),
            files: "https://gitee.com/mr_z1111/cms-harness/releases/download".into(),
        };
        let mut github = Source { name: "GitHub", latest: None, files: "https://github.com/Michaelzhao9/cms-harness/releases/latest/download".into() };
        if cfg!(debug_assertions) {
            if let Some((for_gitee, for_github)) = std::env::var("HC_TEST_UPGRADE_SOURCES").ok().as_deref().and_then(|s| s.split_once(' ')) {
                gitee.latest = Some(format!("{for_gitee}/latest"));
                gitee.files = for_gitee.into();
                github.files = for_github.into();
            }
        }
        Releases { sources: vec![gitee, github], key: upgrade::key() }
    }

    /// The newest release seen, read from the data folder: the network is not asked.
    pub fn known(&self, data: &Path) -> Option<Known> {
        let (seen, notes) = seen(data, self.key.as_deref())?;
        let kept = upgrade::kept(data, &notes.version, self.key.as_deref()).is_ok();
        Some(Known { newer: older(&upgrade::me(), &notes.version), kept, at: seen.at, source: seen.source, notes })
    }

    /// Asks every source at once which release is the newest; the first whose notes are signed with the key
    /// is the answer. None: nobody answered so. A program with no key believes nobody, and asks nobody.
    async fn ask(&self, http: &reqwest::Client) -> Option<Answer> {
        let key = self.key.as_deref()?;
        let asking = self.sources.iter().enumerate().map(|(source, s)| {
            Box::pin(async move {
                let folder = s.folder(http, None).await?;
                let (text, signature) = tokio::try_join!(get(http, format!("{folder}/{NOTES}"), SMALL, ASK), get(http, format!("{folder}/{SIGNATURE}"), SMALL, ASK))?;
                let notes = signed(key, &text, &signature).ok_or("版本说明的签名不对")?;
                let text = String::from_utf8(text).map_err(|_| "版本说明读不懂")?;
                Ok::<_, String>(Answer { notes, text, signature, source })
            })
        });
        if self.sources.is_empty() {
            return None;
        }
        tokio::time::timeout(ASK, futures_util::future::select_ok(asking)).await.ok()?.ok().map(|(answer, _)| answer)
    }

    /// Keeps an answer as what is known, and tells the notification destinations the first time it is a
    /// version newer than the one running: once for a version, however often it is seen.
    fn write(&self, app: &App, answer: &Answer) -> Result<(), String> {
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = Seen { notes: answer.text.clone(), signature: hex::encode(&answer.signature), at: now(), source: self.sources[answer.source].name.into(), more: Map::new() };
        let news = match seen(&app.data_dir, self.key.as_deref()) {
            // A source that lags behind gives an older release: what is known does not go back.
            Some((was, known)) if older(&answer.notes.version, &known.version) => {
                next = Seen { at: next.at, ..was };
                false
            }
            Some((was, known)) => {
                next.more = was.more;
                older(&known.version, &answer.notes.version)
            }
            None => true,
        };
        let dir = upgrade::versions(&app.data_dir);
        let failed = |e: std::io::Error| format!("versions/seen.json 写不进去：{e}");
        crate::store::private_dir(&dir).map_err(failed)?;
        // Written beside itself and moved into place, as the state is.
        std::fs::write(dir.join("seen.json.tmp"), serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?).map_err(failed)?;
        std::fs::rename(dir.join("seen.json.tmp"), file(&app.data_dir)).map_err(failed)?;
        // Said after it is written down: a look that cannot write says nothing, instead of the same thing every time.
        if news && older(&upgrade::me(), &answer.notes.version) {
            let n = &answer.notes;
            crate::hooks::fire_everywhere(app, "upgrade", &announcement(n), json!({ "version": n.version, "date": n.date, "security": n.security, "notes": n.notes }));
        }
        Ok(())
    }

    /// Asks the sources, and keeps what they say.
    async fn asked(&self, app: &Shared, http: &reqwest::Client) -> Option<Answer> {
        let answer = self.ask(http).await?;
        let (me, app) = (self.clone(), app.clone());
        // An answer that could not be written down is still the answer: a download goes on, and `upgrade::keep`
        // says what is wrong with the data folder.
        let written = tokio::task::spawn_blocking(move || {
            if let Err(e) = me.write(&app, &answer) {
                eprintln!("{e}");
            }
            answer
        });
        written.await.ok()
    }

    /// Asks the sources now which release is the newest, and gives what is known after that. Sources that
    /// cannot be reached are no error: what was known before is what is known.
    pub async fn look(&self, app: &Shared) -> Option<Known> {
        if let Ok(http) = client() {
            self.asked(app, &http).await;
        }
        let (me, data) = (self.clone(), app.data_dir.clone());
        tokio::task::spawn_blocking(move || me.known(&data)).await.ok().flatten()
    }

    /// Downloads the newest release's package for this machine and keeps it under its version
    /// (`upgrade::keep`, which checks it again and takes nothing that is not newer than what runs): from the
    /// source that answered, then from the others. Which version runs does not change.
    pub async fn fetch(&self, app: &Shared) -> Result<Notes, String> {
        let platform = upgrade::platform().ok_or("这个平台不能在后台升级，请手动替换程序。")?;
        let http = client()?;
        let answer = self.asked(app, &http).await.ok_or("下载源现在都连不上，或者上面还没有签过名的版本。过一会儿再试，或者上传升级包。")?;
        let (me, version) = (upgrade::me(), answer.notes.version.clone());
        if !older(&me, &version) {
            return Err(format!("最新的版本是 {version}，不比现在运行的 {me} 新。"));
        }
        let size = answer.notes.files.get(platform).ok_or_else(|| format!("这个版本没有 {platform} 的程序。"))?.size;
        let (data, key, v) = (app.data_dir.clone(), self.key.clone(), version.clone());
        if tokio::task::spawn_blocking(move || upgrade::kept(&data, &v, key.as_deref()).is_ok()).await.unwrap_or(false) {
            return Ok(answer.notes);
        }
        // A package is the program, deflated or as it is, and two small files.
        let max = MAX_PACKAGE.min(size + size / 16 + SMALL);
        let name = format!("{PROGRAM}-v{version}-{platform}.upgrade.zip");
        let mut why = vec![];
        let order = std::iter::once(answer.source).chain((0..self.sources.len()).filter(|i| *i != answer.source));
        for source in order.map(|i| &self.sources[i]) {
            match self.package(app, &http, source, &answer, &name, max).await {
                Ok(notes) => return Ok(notes),
                Err(e) => why.push(format!("从 {} 下载：{e}", source.name)),
            }
        }
        Err(format!("升级包没有下载成功。{}", why.join(" ")))
    }

    /// One source's package of the release that was answered, kept when it is that release's.
    async fn package(&self, app: &Shared, http: &reqwest::Client, source: &Source, answer: &Answer, name: &str, max: u64) -> Result<Notes, String> {
        let folder = source.folder(http, Some(&answer.notes.version)).await?;
        let package = get(http, format!("{folder}/{name}"), max, DOWNLOAD).await?;
        let (data, key, text) = (app.data_dir.clone(), self.key.clone(), answer.text.clone());
        let kept = tokio::task::spawn_blocking(move || {
            // The package of another release, however well signed, is not the one that was asked for.
            if inside(&package).is_some_and(|notes| notes != text.as_bytes()) {
                return Err("升级包里的版本说明和下载源给出的不是同一份。".to_string());
            }
            upgrade::keep(&data, &package, &upgrade::me(), key.as_deref())
        });
        kept.await.map_err(|e| e.to_string())?
    }
}

/// The newest release this environment has seen, for the admin: read from the data folder, the network is not asked.
pub fn known(data: &Path) -> Option<Known> {
    Releases::real().known(data)
}

/// Asks the two sources now, and gives what is known after that (`Releases::look`).
pub async fn look(app: &Shared) -> Option<Known> {
    Releases::real().look(app).await
}

/// Downloads and keeps the newest release's package (`Releases::fetch`).
pub async fn fetch(app: &Shared) -> Result<Notes, String> {
    Releases::real().fetch(app).await
}

/// The server's own look, for as long as it runs: once a day, counted from the last time a source answered.
pub async fn run(app: Shared) {
    let releases = Releases::real();
    // ponytail: wakes every hour to see whether a day has passed, so a server whose sources cannot be reached
    // asks again each hour. Sleep until the day is up, and back off, if that is ever too often.
    let mut tick = tokio::time::interval(Duration::from_secs(60 * 60));
    loop {
        tick.tick().await;
        let (at, now) = (seen(&app.data_dir, releases.key.as_deref()).map_or(0, |(seen, _)| seen.at), now());
        if at > now || now - at >= DAY {
            releases.look(&app).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{tr, Lang};

    #[test]
    fn a_new_version_is_said_in_one_line() {
        let notes = |v: Value| serde_json::from_value::<Notes>(v).unwrap();
        assert_eq!(announcement(&notes(json!({ "version": "0.6.0", "notes": { "zh": "修了几处问题", "en": "A few fixes" } }))), "有新版本 0.6.0：修了几处问题");
        assert_eq!(announcement(&notes(json!({ "version": "0.6.0", "security": true, "notes": { "en": "A fix" } }))), "有新版本 0.6.0（安全修补，请尽快升级）：A fix");
        assert_eq!(announcement(&notes(json!({ "version": "0.6.0" }))), "有新版本 0.6.0");
    }

    #[test]
    fn what_the_admin_is_told_reads_in_english_too() {
        let chinese = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        for said in [
            "这个平台不能在后台升级，请手动替换程序。".to_string(),
            "下载源现在都连不上，或者上面还没有签过名的版本。过一会儿再试，或者上传升级包。".into(),
            format!("最新的版本是 {}，不比现在运行的 {} 新。", "0.6.0", "0.6.0"),
            format!("这个版本没有 {} 的程序。", "linux-x86_64"),
            "升级包没有下载成功。从 Gitee 下载：回答是 404。 从 GitHub 下载：没有连上，或者中途断了（error sending request）。".into(),
            "升级包没有下载成功。从 GitHub 下载：文件比版本说明里写的大得多，没有读完。 从 Gitee 下载：升级包里的版本说明和下载源给出的不是同一份。".into(),
            "升级包没有下载成功。从 Gitee 下载：回答读不懂。".into(),
            "有新版本".into(),
        ] {
            let english = tr(Lang::En, &said);
            assert!(!chinese(&english), "{said} -> {english}");
        }
    }
}
