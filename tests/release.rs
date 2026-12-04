//! Finding and fetching a release: the program asks its two download sources which release is the newest,
//! takes the first answer whose signature checks out, downloads that release's package from there (or from
//! the other source when that fails), and says once that a newer version exists. The sources here are small
//! servers of the test's own, and the key is a test key.
#![cfg(unix)]

mod common;

use axum::http::{HeaderMap, StatusCode};
use cms_harness::release::{Releases, Source};
use cms_harness::{hooks, upgrade, Shared};
use common::*;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MINE: &str = env!("CARGO_PKG_VERSION");

fn pair() -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap()
}

fn public() -> Vec<u8> {
    pair().public_key().as_ref().to_vec()
}

/// A release as the release workflow publishes one: the notes, their signature, this platform's package.
struct Release {
    version: String,
    notes: Vec<u8>,
    signature: Vec<u8>,
    package: Vec<u8>,
}

fn zip(program: &[u8], notes: &[u8], signature: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in [("cms-harness", program), ("latest.json", notes), ("latest.json.sig", signature)] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn release(version: &str, security: bool) -> Release {
    let program = format!("the program of {version}").into_bytes();
    let mut files = serde_json::Map::new();
    files.insert(upgrade::platform().unwrap().into(), json!({ "sha256": hex::encode(Sha256::digest(&program)), "size": program.len() }));
    let notes = json!({ "version": version, "date": "2026-12-20", "security": security, "notes": { "zh": "修了几处问题", "en": "A few fixes" }, "files": files });
    let notes = serde_json::to_vec_pretty(&notes).unwrap();
    let signature = pair().sign(&notes).as_ref().to_vec();
    let package = zip(&program, &notes, &signature);
    Release { version: version.into(), notes, signature, package }
}

fn package_name(version: &str) -> String {
    format!("cms-harness-v{version}-{}.upgrade.zip", upgrade::platform().unwrap())
}

/// A stand-in for a download source: it serves the files put on it, answers 404 for anything else, and keeps
/// what it was asked (the method and address, and the headers).
#[derive(Clone)]
struct Origin {
    base: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<(String, HeaderMap)>>>,
}

impl Origin {
    /// `slow`: how long it takes over every answer.
    async fn new(slow: Duration) -> Origin {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = Origin { base: format!("http://{}", tcp.local_addr().unwrap()), files: Arc::default(), asked: Arc::default() };
        let o = origin.clone();
        let handle = move |req: axum::extract::Request| {
            let o = o.clone();
            async move {
                o.asked.lock().unwrap().push((format!("{} {}", req.method(), req.uri()), req.headers().clone()));
                tokio::time::sleep(slow).await;
                match o.files.lock().unwrap().get(req.uri().path()) {
                    Some(bytes) => (StatusCode::OK, bytes.clone()),
                    None => (StatusCode::NOT_FOUND, b"Not Found".to_vec()),
                }
            }
        };
        tokio::spawn(async move { axum::serve(tcp, axum::Router::new().fallback(handle)).await.unwrap() });
        origin
    }

    fn put(&self, path: &str, bytes: &[u8]) {
        self.files.lock().unwrap().insert(path.into(), bytes.to_vec());
    }

    /// Publishes a release as the newest, in both shapes: as GitHub has it (the newest release's files right
    /// under one address) and as Gitee has it (`/latest` names the tag, the files are under the tag).
    fn publish(&self, r: &Release) {
        self.put("/latest", json!({ "id": 1, "tag_name": format!("v{}", r.version), "body": "…" }).to_string().as_bytes());
        for under in [String::new(), format!("/v{}", r.version)] {
            self.put(&format!("{under}/latest.json"), &r.notes);
            self.put(&format!("{under}/latest.json.sig"), &r.signature);
            self.put(&format!("{under}/{}", package_name(&r.version)), &r.package);
        }
    }

    /// Puts other bytes where the package of `version` is, in both shapes.
    fn package(&self, version: &str, bytes: &[u8]) {
        self.put(&format!("/{}", package_name(version)), bytes);
        self.put(&format!("/v{version}/{}", package_name(version)), bytes);
    }

    fn github(&self) -> Source {
        Source { name: "GitHub", latest: None, files: self.base.clone() }
    }

    fn gitee(&self) -> Source {
        Source { name: "Gitee", latest: Some(format!("{}/latest", self.base)), files: self.base.clone() }
    }

    /// What it was asked, in order.
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().iter().map(|(what, _)| what.clone()).collect()
    }

    fn gave_package(&self) -> bool {
        self.asked().iter().any(|a| a.ends_with(".upgrade.zip"))
    }
}

/// A source nothing listens at.
fn down(name: &'static str) -> Source {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    Source { name, latest: None, files: format!("http://127.0.0.1:{port}") }
}

fn from(sources: Vec<Source>) -> Releases {
    Releases { sources, key: Some(public()) }
}

const NOW: Duration = Duration::ZERO;
const LATER: Duration = Duration::from_millis(400);

fn kept(app: &Shared, version: &str) -> bool {
    upgrade::kept(&app.data_dir, version, Some(&public())).is_ok()
}

/// What waits to be sent to the notification destinations: the texts, oldest first.
fn waiting(app: &Shared) -> Vec<String> {
    let conn = app.conn();
    let mut st = conn.prepare("SELECT text FROM hook_outbox WHERE event = 'upgrade' ORDER BY id").unwrap();
    let rows = st.query_map([], |r| r.get(0)).unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

#[tokio::test]
async fn both_sources_answer_and_the_first_with_signed_notes_is_used() {
    let (app, gitee, github) = (app(), Origin::new(LATER).await, Origin::new(NOW).await);
    let r = release("99.1.0", true);
    gitee.publish(&r);
    github.publish(&r);
    let releases = from(vec![gitee.gitee(), github.github()]);
    assert!(releases.known(&app.data_dir).is_none(), "nothing was ever seen");

    let seen = releases.look(&app).await.expect("a release was seen");
    assert_eq!((seen.notes.version.as_str(), seen.source.as_str(), seen.newer, seen.kept), ("99.1.0", "GitHub", true, false));
    assert!(seen.notes.security && seen.notes.date == "2026-12-20" && seen.notes.notes["zh"] == "修了几处问题" && seen.at > 0);
    // What was seen is read again without the network.
    let again = from(vec![down("Gitee"), down("GitHub")]).known(&app.data_dir).unwrap();
    assert_eq!((again.notes, again.at, again.source), (seen.notes.clone(), seen.at, seen.source));

    let got = releases.fetch(&app).await.unwrap();
    assert_eq!(got.version, "99.1.0");
    assert!(kept(&app, "99.1.0") && releases.known(&app.data_dir).unwrap().kept);
    assert!(github.gave_package() && !gitee.gave_package(), "the package comes from the source that answered first");
    let state = upgrade::State::load(&app.data_dir).unwrap().unwrap();
    assert_eq!((state.current.as_str(), state.trying), (MINE, None), "which version runs has not changed");

    // Asked again, a version already kept is not downloaded again.
    let before = github.asked().len();
    assert_eq!(releases.fetch(&app).await.unwrap().version, "99.1.0");
    assert!(!github.asked()[before..].iter().any(|a| a.ends_with(".upgrade.zip")));
}

#[tokio::test]
async fn one_source_is_down_and_the_other_serves() {
    let (app, gitee) = (app(), Origin::new(NOW).await);
    gitee.publish(&release("99.1.0", false));
    let releases = from(vec![gitee.gitee(), down("GitHub")]);
    let seen = releases.look(&app).await.unwrap();
    assert_eq!((seen.notes.version.as_str(), seen.source.as_str()), ("99.1.0", "Gitee"));
    assert_eq!(releases.fetch(&app).await.unwrap().version, "99.1.0");
    assert!(kept(&app, "99.1.0"));
    // Gitee is asked for the newest tag first, and the files are under that tag.
    let asked = gitee.asked();
    assert_eq!(asked[0], "GET /latest");
    assert!(asked.contains(&"GET /v99.1.0/latest.json".to_string()) && asked.contains(&format!("GET /v99.1.0/{}", package_name("99.1.0"))), "{asked:?}");

    // The other way round.
    let (app, github) = (common::app(), Origin::new(NOW).await);
    github.publish(&release("99.1.0", false));
    let releases = from(vec![down("Gitee"), github.github()]);
    assert_eq!(releases.look(&app).await.unwrap().source, "GitHub");
    assert_eq!(releases.fetch(&app).await.unwrap().version, "99.1.0");
}

#[tokio::test]
async fn notes_whose_signature_is_wrong_are_passed_over() {
    let (app, gitee, github) = (app(), Origin::new(LATER).await, Origin::new(NOW).await);
    gitee.publish(&release("99.1.0", false));
    // GitHub answers first, with notes somebody else signed, and with notes changed after signing.
    let mut forged = release("99.9.9", false);
    forged.signature = Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap().sign(&forged.notes).as_ref().to_vec();
    github.publish(&forged);
    let releases = from(vec![gitee.gitee(), github.github()]);
    let seen = releases.look(&app).await.unwrap();
    assert_eq!((seen.notes.version.as_str(), seen.source.as_str()), ("99.1.0", "Gitee"));

    let mut changed = release("99.1.0", false);
    changed.notes = String::from_utf8(changed.notes).unwrap().replace("99.1.0", "99.8.0").into_bytes();
    github.publish(&changed);
    assert_eq!(releases.look(&app).await.unwrap().notes.version, "99.1.0");
    assert_eq!(releases.fetch(&app).await.unwrap().version, "99.1.0");
    assert!(!upgrade::versions(&app.data_dir).join("99.9.9").exists() && !upgrade::versions(&app.data_dir).join("99.8.0").exists());

    // With nobody else answering, such notes are nothing known.
    let alone = common::app();
    assert!(from(vec![down("Gitee"), github.github()]).look(&alone).await.is_none());
    // And a program with no key in it believes nobody, and asks nobody.
    let before = gitee.asked().len();
    assert!(Releases { sources: vec![gitee.gitee()], key: None }.look(&alone).await.is_none());
    assert_eq!(gitee.asked().len(), before);
}

#[tokio::test]
async fn a_package_that_is_not_what_the_notes_say_is_refused_and_the_other_source_is_tried() {
    let (app, gitee, github) = (app(), Origin::new(LATER).await, Origin::new(NOW).await);
    let r = release("99.1.0", false);
    gitee.publish(&r);
    github.publish(&r);
    // GitHub's package is a signed one, of another release.
    github.package("99.1.0", &release("99.2.0", false).package);
    let releases = from(vec![gitee.gitee(), github.github()]);
    assert_eq!(releases.fetch(&app).await.unwrap().version, "99.1.0");
    assert!(github.gave_package() && gitee.gave_package(), "GitHub answered first, and Gitee was tried after it");
    assert!(kept(&app, "99.1.0") && !upgrade::versions(&app.data_dir).join("99.2.0").exists());

    // The right notes around a program that was changed, on both sources: nothing is kept, and why is said.
    let app = common::app();
    let changed = zip(b"another program altogether", &r.notes, &r.signature);
    gitee.package("99.1.0", &changed);
    github.package("99.1.0", &changed);
    let why = releases.fetch(&app).await.unwrap_err();
    assert!(why.contains("Gitee") && why.contains("GitHub") && why.contains("校验值"), "{why}");
    assert!(!upgrade::versions(&app.data_dir).join("99.1.0").exists());
    assert!(releases.known(&app.data_dir).is_some_and(|k| !k.kept), "the release is still known, and not kept");

    // A file far larger than the program the notes name is not read to its end.
    github.package("99.1.0", &vec![0u8; 3 * 1024 * 1024]);
    gitee.package("99.1.0", b"not a zip");
    let why = releases.fetch(&app).await.unwrap_err();
    assert!(why.contains("大得多") && why.contains("打不开"), "{why}");
}

#[tokio::test]
async fn nothing_reachable_leaves_what_is_known_as_it_was() {
    let app = app();
    let nobody = from(vec![down("Gitee"), down("GitHub")]);
    assert!(nobody.look(&app).await.is_none(), "nothing new known, and no error");
    assert!(!upgrade::versions(&app.data_dir).join("seen.json").exists());
    assert!(nobody.fetch(&app).await.unwrap_err().contains("连不上"), "a download somebody asked for says why there is none");

    let github = Origin::new(NOW).await;
    github.publish(&release("99.1.0", false));
    let seen = from(vec![down("Gitee"), github.github()]).look(&app).await.unwrap();
    let file = std::fs::read(upgrade::versions(&app.data_dir).join("seen.json")).unwrap();
    let still = nobody.look(&app).await.unwrap();
    assert_eq!((still.notes, still.at, still.source), (seen.notes, seen.at, seen.source));
    assert_eq!(std::fs::read(upgrade::versions(&app.data_dir).join("seen.json")).unwrap(), file);

    // A source whose newest tag is no version, or that has no release yet, has not answered.
    let gitee = Origin::new(NOW).await;
    gitee.put("/latest", br#"{"tag_name":"../../etc"}"#);
    let fresh = common::app();
    assert!(from(vec![gitee.gitee(), down("GitHub")]).look(&fresh).await.is_none());
    assert_eq!(gitee.asked(), ["GET /latest"]);

    // What is kept beside the versions is believed only for its signature: the data folder can be written to.
    let text = String::from_utf8(file).unwrap().replace("99.1.0", "99.7.0");
    std::fs::write(upgrade::versions(&app.data_dir).join("seen.json"), text).unwrap();
    assert!(nobody.known(&app.data_dir).is_none());
}

#[tokio::test]
async fn a_new_version_is_announced_once() {
    let (app, github) = (app(), Origin::new(NOW).await);
    hooks::add(&app.conn(), "https://example.com/hook", "", &["upgrade".to_string()]).unwrap();
    let releases = from(vec![down("Gitee"), github.github()]);

    // The newest release is the one running: nothing to say.
    github.publish(&release(MINE, true));
    let seen = releases.look(&app).await.unwrap();
    assert!(!seen.newer && waiting(&app).is_empty());

    github.publish(&release("99.1.0", false));
    assert!(releases.look(&app).await.unwrap().newer);
    assert!(releases.look(&app).await.unwrap().newer);
    releases.fetch(&app).await.unwrap();
    let said = waiting(&app);
    assert_eq!(said.len(), 1, "once for a version, not once for every look: {said:?}");
    assert!(said[0].contains("有新版本") && said[0].contains("99.1.0") && said[0].contains("修了几处问题") && !said[0].contains("安全"), "{}", said[0]);

    github.publish(&release("99.2.0", true));
    releases.look(&app).await.unwrap();
    let said = waiting(&app);
    assert_eq!(said.len(), 2);
    assert!(said[1].contains("99.2.0") && said[1].contains("安全"), "a security release is said to be one: {}", said[1]);

    // A source that lags behind gives an older release: what is known does not go back, and nothing is said.
    github.publish(&release("99.1.0", false));
    assert_eq!(releases.look(&app).await.unwrap().notes.version, "99.2.0");
    github.publish(&release("99.2.0", true));
    releases.look(&app).await.unwrap();
    assert_eq!(waiting(&app).len(), 2);
}

#[tokio::test]
async fn a_request_carries_nothing_about_the_site() {
    let (app, gitee, github) = (app_at("https://shop.example.com"), Origin::new(NOW).await, Origin::new(NOW).await);
    let r = release("99.1.0", false);
    gitee.publish(&r);
    github.publish(&r);
    // Each source in turn, so both are asked for everything.
    for releases in [from(vec![gitee.gitee(), down("GitHub")]), from(vec![down("Gitee"), github.github()])] {
        releases.look(&app).await.unwrap();
        releases.fetch(&app).await.unwrap();
        std::fs::remove_dir_all(upgrade::versions(&app.data_dir)).unwrap();
    }
    let asked: Vec<(String, HeaderMap)> = gitee.asked.lock().unwrap().iter().chain(github.asked.lock().unwrap().iter()).cloned().collect();
    assert!(asked.iter().filter(|(what, _)| what.ends_with(".upgrade.zip")).count() == 2, "{:?}", asked.iter().map(|a| &a.0).collect::<Vec<_>>());
    for (what, headers) in asked {
        assert!(what.starts_with("GET /") && !what.contains('?'), "a plain GET of a public file: {what}");
        assert_eq!(headers.get("user-agent").unwrap(), "cms-harness", "a plain client name");
        for (name, value) in &headers {
            assert!(matches!(name.as_str(), "host" | "user-agent" | "accept"), "{what} carries {name}: {value:?}");
            let value = value.to_str().unwrap();
            assert!(!value.contains("shop.example.com") && !value.contains("测试站") && !value.contains(MINE), "{name}: {value}");
        }
    }
}

/// The built program looks when it starts: the sources are replaced through the environment, which only a test
/// build reads.
#[tokio::test]
async fn the_server_looks_when_it_starts() {
    let github = Origin::new(NOW).await;
    github.publish(&release("99.1.0", false));
    let data = common::scratch::root().join(format!("cms-harness-release-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut running = common::scratch::Running(std::process::Command::new(env!("CARGO_BIN_EXE_cms-harness"))
        .env("HC_DATA", &data)
        .env("HC_HOST", "127.0.0.1")
        .env("HC_PORT", port.to_string())
        .env("HC_ORIGIN", format!("http://127.0.0.1:{port}"))
        .env("HC_TEST_UPGRADE_KEY", hex::encode(public()))
        .env("HC_TEST_UPGRADE_SOURCES", format!("{} {}", down("Gitee").files, github.base))
        .env_remove("HC_DB")
        .env_remove("HC_DATABASE_URL")
        .env_remove("HC_TLS")
        .spawn()
        .unwrap());
    let seen = upgrade::versions(&data).join("seen.json");
    let started = std::time::Instant::now();
    while !seen.exists() && started.elapsed() < Duration::from_secs(60) && running.try_wait().unwrap().is_none() {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let _ = running.kill();
    let _ = running.wait();
    let known = from(vec![]).known(&data);
    let _ = std::fs::remove_dir_all(&data);
    let known = known.expect("the server looked and kept what it saw");
    assert_eq!((known.notes.version.as_str(), known.source.as_str()), ("99.1.0", "GitHub"));
    let mut asked = github.asked();
    asked.sort();
    assert_eq!(asked, ["GET /latest.json", "GET /latest.json.sig"], "it looks, and downloads nothing nobody asked for");
}
