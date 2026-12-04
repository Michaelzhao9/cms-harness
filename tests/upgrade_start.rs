//! Which version runs, with the built program: the installed one hands over to the version the data folder
//! names, never to one that does not check out, and a version that was tried confirms itself or is put aside.
#![cfg(unix)]
#[path = "common/scratch.rs"]
mod scratch;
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
        let dir = scratch::root().join(format!("cms-harness-upgrade-{name}-{}", std::process::id()));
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

#[test]
fn a_command_run_as_the_version_being_tried_leaves_the_switch_alone() {
    let folder = Folder::new("beside");
    // Going back to the installed program is under way, and a command it runs meanwhile cannot open the database.
    folder.set(json!({ "current": NEWER, "trying": MINE, "confirmed": [MINE, NEWER] }));
    // (A folder where the ledger's file should be: nothing opens it.)
    std::fs::create_dir_all(folder.0.join("ledger.db")).unwrap();
    let out = folder.command(Path::new(INSTALLED)).args(["key", "k"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("无法打开数据库"), "{out:?}");
    let state = folder.state();
    assert_eq!((&state["trying"], &state["bad"]), (&json!(MINE), &Value::Null), "only the server that is switching says how it went");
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
