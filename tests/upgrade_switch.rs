//! Upgrading and going back, with the built program and a real browser's requests: a rehearsal on a copy, the
//! switch, a version that does not pass handing back, and nothing written before or since ever missing. On
//! SQLite, or with `HC_TEST_DATABASE_URL` on a Postgres database made for each test.
#![cfg(unix)]
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const INSTALLED: &str = env!("CARGO_BIN_EXE_cms-harness");
const MINE: &str = env!("CARGO_PKG_VERSION");
const NEWER: &str = "99.0.0";
const AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";
const PASSWORD: &str = "secret-pass-1";

fn pair() -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap()
}

/// Stops the program when the test ends, however it ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// One environment of one test: its data folder, its address, on Postgres its database, and a builder's browser.
struct Site {
    data: PathBuf,
    origin: String,
    port: u16,
    /// Postgres: the server's address and the database made there for this test.
    database: Option<(String, String)>,
    /// Switches of the test build, set for every program started here.
    env: Vec<(&'static str, &'static str)>,
    client: reqwest::Client,
    /// The builder's session cookie and its CSRF token, and an API key that may do everything a key may.
    session: std::cell::RefCell<(String, String)>,
    key: std::cell::RefCell<String>,
}

impl Site {
    fn new(name: &str, env: &[(&'static str, &'static str)]) -> Site {
        let data = std::env::temp_dir().join(format!("cms-harness-switch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(data.join("versions")).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let database = std::env::var("HC_TEST_DATABASE_URL").ok().map(|url| {
            let made = format!("hc_switch_{}_{}", name.replace('-', "_"), std::process::id());
            let conn = cms_harness::db::Connection::open_scratch(&url).unwrap();
            let _ = conn.execute_batch(&format!("DROP DATABASE IF EXISTS {made} WITH (FORCE)"));
            conn.execute_batch(&format!("CREATE DATABASE {made}")).unwrap();
            (url, made)
        });
        let client = reqwest::Client::builder().user_agent(AGENT).redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(30)).build().unwrap();
        Site { data, origin: format!("http://127.0.0.1:{port}"), port, database, env: env.to_vec(), client, session: Default::default(), key: Default::default() }
    }

    /// The address of this test's own database on the Postgres server.
    fn database_url(&self) -> Option<String> {
        let (url, made) = self.database.as_ref()?;
        let (server, _) = url.split('?').next().unwrap().rsplit_once('/').unwrap();
        Some(format!("{server}/{made}"))
    }

    /// This build's program kept as `version`, signed, as an upgrade package leaves one.
    fn keep(&self, version: &str, back_to: Option<&str>) {
        let dir = self.data.join("versions").join(version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(INSTALLED, dir.join("cms-harness")).unwrap();
        let bytes = std::fs::read(dir.join("cms-harness")).unwrap();
        let mut files = serde_json::Map::new();
        files.insert(cms_harness::upgrade::platform().unwrap().into(), json!({ "sha256": hex::encode(Sha256::digest(&bytes)), "size": bytes.len() }));
        let notes = serde_json::to_vec(&json!({ "version": version, "back_to": back_to, "files": files })).unwrap();
        std::fs::write(dir.join("latest.json.sig"), pair().sign(&notes).as_ref()).unwrap();
        std::fs::write(dir.join("latest.json"), notes).unwrap();
    }

    fn set(&self, state: Value) {
        std::fs::write(self.data.join("versions/state.json"), state.to_string()).unwrap();
    }

    fn state(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.data.join("versions/state.json")).unwrap()).unwrap()
    }

    /// The installed program on this environment, as a supervisor starts it.
    fn command(&self) -> Command {
        self.command_of(INSTALLED.as_ref())
    }

    fn command_of(&self, program: &std::path::Path) -> Command {
        let mut c = Command::new(program);
        c.env("HC_DATA", &self.data)
            .env("HC_TEST_UPGRADE_KEY", hex::encode(pair().public_key().as_ref()))
            .env("HC_HOST", "127.0.0.1")
            .env("HC_PORT", self.port.to_string())
            .env("HC_ORIGIN", &self.origin)
            .env("HC_ADMIN_PASSWORD", PASSWORD);
        for name in ["HC_DB", "HC_DATABASE_URL", "HC_TLS", "HC_INSTALLED_PATH", "HC_INSTALLED_VERSION", "HC_TEST_UPGRADE_FAIL", "HC_TEST_UPGRADE_CRASH", "HC_TEST_REHEARSE_FAIL", "HC_TEST_REHEARSE_PAGES"] {
            c.env_remove(name);
        }
        if let Some(url) = self.database_url() {
            c.env("HC_DATABASE_URL", url);
        }
        c.envs(self.env.iter().copied());
        c
    }

    /// What a command of the installed program prints.
    fn cli(&self, args: &[&str]) -> String {
        let out = self.command().args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Starts the server and waits until it answers.
    async fn start(&self) -> Running {
        self.start_with(self.command()).await
    }

    async fn start_with(&self, mut command: Command) -> Running {
        let mut running = Running(command.spawn().unwrap());
        let started = Instant::now();
        loop {
            if let Ok(Some(status)) = running.0.try_wait() {
                panic!("the program stopped as it started ({status})");
            }
            match self.client.get(format!("{}/admin/login", self.origin)).send().await {
                Ok(r) if r.status() == 200 => return running,
                _ if started.elapsed() < Duration::from_secs(60) => tokio::time::sleep(Duration::from_millis(200)).await,
                other => panic!("the program never answered: {other:?}"),
            }
        }
    }

    /// A builder who manages the whole environment signs in, and a key is made: what the tests act as.
    async fn sign_in(&self) {
        self.cli(&["admin", "builder@test.dev", "builder"]);
        *self.key.borrow_mut() = self.cli(&["key", "seed", "write", "structure", "publish"]);
        let login = self.client.post(format!("{}/admin/login", self.origin)).header("origin", &self.origin).header("content-type", "application/x-www-form-urlencoded").body(format!("email=builder%40test.dev&password={PASSWORD}")).send().await.unwrap();
        assert_eq!(login.status(), 303, "{}", login.text().await.unwrap());
        let cookie = login.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
        let page = self.client.get(format!("{}/admin", self.origin)).header("cookie", &cookie).send().await.unwrap().text().await.unwrap();
        let csrf = page.split("name=\"csrf\" value=\"").nth(1).expect("the admin's page carries the session's token").split('"').next().unwrap().to_string();
        *self.session.borrow_mut() = (cookie, csrf);
    }

    /// One tool through the API, as an agent with the key calls it.
    async fn tool(&self, name: &str, args: Value) -> Value {
        let key = self.key.borrow().clone();
        let resp = self.client.post(format!("{}/api/v1/tools/{name}", self.origin)).bearer_auth(key).header("content-type", "application/json").body(args.to_string()).send().await.unwrap();
        let (status, text) = (resp.status(), resp.text().await.unwrap());
        assert_eq!(status, 200, "{name}: {text}");
        serde_json::from_str::<Value>(&text).unwrap()["result"].clone()
    }

    /// A small site, live: a public collection with two records, a page that lists them, a function; and a
    /// page that waits to be published.
    async fn seed(&self) {
        self.sign_in().await;
        self.tool("create_collection", json!({ "name": "news", "title": "新闻", "note": "建新闻", "fields": [{ "name": "title", "title": "标题", "type": "text", "required": true }] })).await;
        self.tool("update_collection", json!({ "name": "news", "public_read": true, "note": "公开" })).await;
        for title in ["开业", "搬家"] {
            self.tool("create_record", json!({ "collection": "news", "note": "n", "data": { "title": title } })).await;
        }
        self.tool("write_site_file", json!({ "path": "index.html", "note": "首页", "content": "<h1>新闻</h1>{% for n in collection('news') %}[{{ n.title }}]{% endfor %}" })).await;
        self.tool("write_site_file", json!({ "path": "_fn/hello.js", "note": "函数", "content": "export default () => reply.json({ ok: true })" })).await;
        self.tool("publish", json!({ "note": "上线" })).await;
        self.tool("write_site_file", json!({ "path": "about.html", "note": "草稿", "content": "<h1>关于</h1>" })).await;
    }

    /// One more record, live at once.
    async fn write(&self, title: &str) {
        self.tool("create_record", json!({ "collection": "news", "note": "n", "data": { "title": title } })).await;
        self.tool("publish", json!({ "note": "上线" })).await;
    }

    /// The titles of the live records, as the home page shows them and as the public API lists them.
    async fn titles(&self) -> (String, String) {
        let get = |path: &'static str| async move { self.client.get(format!("{}{path}", self.origin)).send().await.unwrap().text().await.unwrap() };
        (get("/").await, get("/api/v1/content/news").await)
    }

    async fn all_there(&self, titles: &[&str]) {
        let (home, api) = self.titles().await;
        for title in titles {
            assert!(home.contains(&format!("[{title}]")) && api.contains(title), "“{title}” is missing: {home} / {api}");
        }
    }

    /// `GET /admin/upgrade/report`, asked until the server answers (it is away for a moment during a switch).
    async fn report(&self) -> Value {
        let (started, cookie) = (Instant::now(), self.session.borrow().0.clone());
        loop {
            let asked = self.client.get(format!("{}/admin/upgrade/report", self.origin)).header("cookie", &cookie).send().await;
            match asked {
                Ok(r) if r.status() == 200 => return serde_json::from_str(&r.text().await.unwrap()).unwrap(),
                Ok(r) if r.status() != 502 && r.status() != 503 => panic!("the report was refused: {} {}", r.status(), r.text().await.unwrap()),
                _ if started.elapsed() < Duration::from_secs(90) => tokio::time::sleep(Duration::from_millis(200)).await,
                other => panic!("the server never came back: {other:?}"),
            }
        }
    }

    /// A form posted by the signed-in builder: the status and what was answered.
    async fn post(&self, path: &str, fields: &[(&str, &str)]) -> (u16, String) {
        let (cookie, csrf) = self.session.borrow().clone();
        let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
        let body = fields.iter().chain(&[("csrf", csrf.as_str())]).map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&");
        let resp = self.client.post(format!("{}{path}", self.origin)).header("cookie", cookie).header("origin", &self.origin).header("content-type", "application/x-www-form-urlencoded").body(body).send().await.unwrap();
        (resp.status().as_u16(), resp.text().await.unwrap())
    }

    /// Rehearses `version` and waits for the report.
    async fn rehearse(&self, version: &str) -> Value {
        let (status, said) = self.post("/admin/upgrade/rehearse", &[("version", version)]).await;
        assert_eq!((status, serde_json::from_str::<Value>(&said).ok()), (200, Some(json!({ "rehearsing": version }))), "{said}");
        let started = Instant::now();
        loop {
            let now = self.report().await;
            if now["rehearsing"].is_null() {
                assert_eq!(now["report"]["version"], version, "{now}");
                return now["report"].clone();
            }
            assert!(started.elapsed() < Duration::from_secs(120), "the rehearsal never ended: {now}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Waits until the server that answers is `version`.
    async fn runs(&self, version: &str) {
        let started = Instant::now();
        loop {
            let now = self.report().await;
            if now["current"] == version && self.state()["trying"].is_null() {
                return;
            }
            assert!(started.elapsed() < Duration::from_secs(90), "{version} never ran: {now}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// The copies of the database saved before a switch.
    fn saved(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.data.join("backups")).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".db")).collect();
        names.sort();
        names
    }

    /// Whether the rehearsal left its copy behind: the folder, or on Postgres the schema.
    fn copy_left(&self) -> bool {
        let schema = self.database_url().is_some_and(|url| {
            let conn = cms_harness::db::Connection::open_scratch(&url).unwrap();
            conn.query_row("SELECT count(*) FROM pg_namespace WHERE nspname = 'hc_rehearsal'", [], |r| r.get::<_, i64>(0)).unwrap() > 0
        });
        schema || self.data.join(".rehearsal").exists()
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data);
        if let Some((url, made)) = &self.database {
            if let Ok(conn) = cms_harness::db::Connection::open_scratch(url) {
                let _ = conn.execute_batch(&format!("DROP DATABASE IF EXISTS {made} WITH (FORCE)"));
            }
        }
    }
}

#[tokio::test]
async fn an_upgrade_keeps_every_record_written_before_it() {
    let site = Site::new("up", &[]);
    let _running = site.start().await;
    site.seed().await;
    site.keep(NEWER, Some(MINE));
    site.set(json!({ "current": MINE, "confirmed": [MINE] }));

    let report = site.rehearse(NEWER).await;
    assert_eq!((&report["passed"], &report["complete"], &report["direction"], &report["from"], &report["problems"]), (&json!(true), &json!(true), &json!("upgrade"), &json!(MINE), &json!([])), "{report}");
    assert_eq!((&report["checked"], &report["unchecked"]), (&json!(5), &json!(0)), "two live files, and three with the draft laid over them: {report}");
    assert!(!site.copy_left(), "the copy is gone once the rehearsal is over");
    assert_eq!((site.state()["current"].clone(), site.report().await["current"].clone()), (json!(MINE), json!(MINE)), "a rehearsal switches nothing");

    // Not without the builder's word.
    let (status, said) = site.post("/admin/upgrade/switch", &[("version", NEWER)]).await;
    assert!(status == 409 && said.contains("确认"), "{status} {said}");
    let (status, said) = site.post("/admin/upgrade/switch", &[("version", NEWER), ("confirm", "yes")]).await;
    assert_eq!(status, 200, "{said}");
    let said: Value = serde_json::from_str(&said).unwrap();
    assert_eq!((&said["switching"], &said["from"]), (&json!(NEWER), &json!(MINE)));
    site.runs(NEWER).await;

    let state = site.state();
    assert_eq!((&state["current"], &state["confirmed"], &state["floor"], &state["bad"]), (&json!(NEWER), &json!([MINE, NEWER]), &json!(MINE), &json!([])), "{state}");
    site.all_there(&["开业", "搬家"]).await;
    // The ledger and every system, each saved: here the ledger and system `site`.
    let saved = site.saved();
    assert!(saved.len() == 2 && saved.iter().all(|s| s.starts_with(&format!("before-upgrade-{NEWER}-"))), "{saved:?}");
    let ledger = format!("before-upgrade-{NEWER}-ledger-");
    assert!(saved.iter().any(|s| s.starts_with(&ledger)), "{saved:?}");
    let of_site = saved.iter().find(|s| !s.starts_with(&ledger)).unwrap();
    assert_eq!(said["saved"], site.data.join("backups").join(of_site).to_string_lossy().as_ref());
    assert_eq!(site.cli(&["version"]), NEWER, "the installed program hands over to it from now on");
    assert_eq!(site.report().await["back"], json!([MINE]), "and the version before can be gone back to");
}

#[tokio::test]
async fn a_rehearsal_that_fails_switches_nothing() {
    let site = Site::new("norehearsal", &[("HC_TEST_REHEARSE_FAIL", NEWER)]);
    let _running = site.start().await;
    site.seed().await;
    site.keep(NEWER, None);
    site.set(json!({ "current": MINE, "confirmed": [MINE] }));

    // Before any rehearsal there is nothing to switch on.
    let (status, said) = site.post("/admin/upgrade/switch", &[("version", NEWER), ("confirm", "yes")]).await;
    assert!(status == 409 && said.contains("先演练"), "{status} {said}");

    let report = site.rehearse(NEWER).await;
    assert_eq!((&report["passed"], &report["problems"][0]["whose"], &report["problems"][0]["what"], &report["problems"][0]["under"]), (&json!(false), &json!("program"), &json!("crash"), &json!(NEWER)), "{report}");
    assert!(report["problems"][0]["error"].as_str().unwrap().contains("故意"), "what it said as it stopped is in the report: {report}");
    assert!(!site.copy_left());
    // A failure of the program's own: the version is written down as one that failed here.
    let state = site.state();
    assert_eq!((&state["bad"][0]["version"], &state["trying"], &state["current"]), (&json!(NEWER), &Value::Null, &json!(MINE)), "{state}");

    let (status, said) = site.post("/admin/upgrade/switch", &[("version", NEWER), ("confirm", "yes")]).await;
    assert!(status == 409 && said.contains("没有通过"), "{status} {said}");
    assert_eq!(site.report().await["current"], MINE, "the old version keeps answering");
    site.all_there(&["开业", "搬家"]).await;
    assert_eq!(site.saved(), Vec::<String>::new(), "nothing was saved for a switch that never began");
    // Nor is a version that was never kept rehearsed, or the one that runs.
    assert_eq!(site.post("/admin/upgrade/rehearse", &[("version", "98.0.0")]).await.0, 409);
    assert!(site.post("/admin/upgrade/rehearse", &[("version", MINE)]).await.1.contains("现在运行的就是"));
}

#[tokio::test]
async fn a_check_that_fails_after_the_switch_leaves_the_old_version_running() {
    let site = Site::new("nocheck", &[("HC_TEST_UPGRADE_FAIL", NEWER)]);
    let _running = site.start().await;
    site.seed().await;
    site.keep(NEWER, Some(MINE));
    site.set(json!({ "current": MINE, "confirmed": [MINE] }));
    assert_eq!(site.rehearse(NEWER).await["passed"], true);
    assert_eq!(site.post("/admin/upgrade/switch", &[("version", NEWER), ("confirm", "yes")]).await.0, 200);

    // The same process became the new version, did not pass, and became the old one again.
    let started = Instant::now();
    while site.state()["bad"][0].is_null() {
        assert!(started.elapsed() < Duration::from_secs(90), "the new version never gave up: {}", site.state());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    site.runs(MINE).await;
    let state = site.state();
    assert_eq!((&state["current"], &state["trying"], &state["bad"][0]["version"], &state["floor"]), (&json!(MINE), &Value::Null, &json!(NEWER), &Value::Null), "{state}");
    assert!(state["bad"][0]["reason"].as_str().unwrap().contains("故意"), "{state}");
    site.all_there(&["开业", "搬家"]).await;
    site.write("之后写的").await;
    site.all_there(&["开业", "搬家", "之后写的"]).await;
}

#[tokio::test]
async fn a_version_that_stops_as_it_starts_is_replaced_when_the_installed_program_starts_again() {
    let site = Site::new("crash", &[("HC_TEST_UPGRADE_CRASH", NEWER)]);
    let mut running = site.start().await;
    site.seed().await;
    site.keep(NEWER, Some(MINE));
    site.set(json!({ "current": MINE, "confirmed": [MINE] }));
    assert_eq!(site.rehearse(NEWER).await["passed"], true);
    assert_eq!(site.post("/admin/upgrade/switch", &[("version", NEWER), ("confirm", "yes")]).await.0, 200);

    // The new version stops before it writes anything down: the process is gone.
    let started = Instant::now();
    let status = loop {
        if let Some(status) = running.0.try_wait().unwrap() {
            break status;
        }
        assert!(started.elapsed() < Duration::from_secs(60), "the version that stops as it starts is still running");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(!status.success());
    assert_eq!(site.state()["trying"], NEWER, "nobody said how the switch went");

    // Its supervisor starts the installed program again.
    let _again = site.start().await;
    let now = site.report().await;
    let state = site.state();
    assert_eq!((&now["current"], &state["current"], &state["trying"], &state["bad"][0]["version"]), (&json!(MINE), &json!(MINE), &Value::Null, &json!(NEWER)), "{state}");
    site.all_there(&["开业", "搬家"]).await;
}

#[tokio::test]
async fn going_back_keeps_what_was_written_since_and_so_does_upgrading_again() {
    let site = Site::new("back", &[]);
    let _running = site.start().await;
    site.seed().await;
    site.keep(NEWER, None);
    site.set(json!({ "current": MINE, "confirmed": [MINE] }));
    assert_eq!(site.rehearse(NEWER).await["passed"], true);
    assert_eq!(site.post("/admin/upgrade/switch", &[("version", NEWER), ("confirm", "yes")]).await.0, 200);
    site.runs(NEWER).await;
    site.write("升级之后写的").await;

    // Back: rehearsed the other way first, and each of the two switches is asked for by its own name.
    let (status, said) = site.post("/admin/upgrade/back", &[("version", MINE), ("confirm", "yes")]).await;
    assert!(status == 409 && said.contains("先演练"), "{status} {said}");
    let report = site.rehearse(MINE).await;
    assert_eq!((&report["passed"], &report["direction"], &report["from"], &report["problems"]), (&json!(true), &json!("back"), &json!(NEWER), &json!([])), "{report}");
    let (status, said) = site.post("/admin/upgrade/switch", &[("version", MINE), ("confirm", "yes")]).await;
    assert!(status == 409 && said.contains("不是升级"), "{status} {said}");
    let (status, said) = site.post("/admin/upgrade/back", &[("version", MINE), ("confirm", "yes")]).await;
    assert_eq!(status, 200, "{said}");
    site.runs(MINE).await;
    let state = site.state();
    assert_eq!((&state["current"], &state["bad"]), (&json!(MINE), &json!([])), "{state}");
    site.all_there(&["开业", "搬家", "升级之后写的"]).await;
    assert_eq!(site.cli(&["version"]), MINE);
    site.write("退回之后写的").await;

    // And up again: the newer version is still kept.
    assert_eq!(site.rehearse(NEWER).await["passed"], true);
    assert_eq!(site.post("/admin/upgrade/switch", &[("version", NEWER), ("confirm", "yes")]).await.0, 200);
    site.runs(NEWER).await;
    site.all_there(&["开业", "搬家", "升级之后写的", "退回之后写的"]).await;
    assert_eq!(site.saved().len(), 6, "the ledger and system `site` saved before each switch");
}

#[tokio::test]
async fn going_back_says_which_pages_will_not_show_and_goes_back_all_the_same() {
    // The older version draws no page here, as one would that lacks what the pages use.
    let site = Site::new("hidden", &[("HC_TEST_REHEARSE_PAGES", MINE)]);
    site.keep(NEWER, None);
    site.set(json!({ "current": NEWER, "confirmed": [MINE, NEWER] }));
    let _running = site.start().await;
    site.seed().await;
    assert_eq!(site.report().await["current"], NEWER);

    let report = site.rehearse(MINE).await;
    assert_eq!((&report["passed"], &report["direction"]), (&json!(true), &json!("back")), "{report}");
    let hidden: Vec<(&str, &str, &str)> = report["problems"].as_array().unwrap().iter().map(|p| (p["whose"].as_str().unwrap(), p["state"].as_str().unwrap(), p["path"].as_str().unwrap())).collect();
    assert_eq!(hidden, [("content", "live", "index.html"), ("content", "draft", "about.html"), ("content", "draft", "index.html")], "{report}");
    assert_eq!(site.state()["bad"], Value::Null, "pages that will not show are not the program's failure");

    assert_eq!(site.post("/admin/upgrade/back", &[("version", MINE), ("confirm", "yes")]).await.0, 200);
    site.runs(MINE).await;
    // The data is all there, and shows again after upgrading.
    let (_, api) = site.titles().await;
    assert!(api.contains("开业") && api.contains("搬家"), "{api}");
}

#[tokio::test]
async fn pages_that_do_not_draw_under_the_new_version_stop_the_upgrade_twice_over() {
    // The new version draws no page here, as one would that reads templates another way.
    let site = Site::new("pages", &[("HC_TEST_REHEARSE_PAGES", NEWER)]);
    let running = site.start().await;
    site.seed().await;
    site.keep(NEWER, None);
    site.set(json!({ "current": MINE, "confirmed": [MINE] }));

    // The rehearsal says which pages, and that they are the content's: nothing is switched, and the version
    // is not written down as one that failed.
    let report = site.rehearse(NEWER).await;
    let failed: Vec<(&str, &str, &str, &str)> = report["problems"].as_array().unwrap().iter().map(|p| (p["whose"].as_str().unwrap(), p["what"].as_str().unwrap(), p["state"].as_str().unwrap(), p["path"].as_str().unwrap())).collect();
    assert_eq!((&report["passed"], failed), (&json!(false), vec![("content", "page", "live", "index.html"), ("content", "page", "draft", "about.html"), ("content", "page", "draft", "index.html")]), "{report}");
    assert_eq!(site.state()["bad"], Value::Null);
    let (status, said) = site.post("/admin/upgrade/switch", &[("version", NEWER), ("confirm", "yes")]).await;
    assert!(status == 409 && said.contains("没有通过"), "{status} {said}");
    drop(running);

    // And were it switched to all the same (what broke since the rehearsal, say): it looks at the live pages
    // before it opens the doors, and hands back.
    site.set(json!({ "current": MINE, "trying": NEWER, "confirmed": [MINE] }));
    std::fs::remove_file(site.data.join("versions/rehearsal.json")).unwrap();
    let mut as_the_switch_runs_it = site.command_of(&site.data.join("versions").join(NEWER).join("cms-harness"));
    as_the_switch_runs_it.env("HC_INSTALLED_PATH", INSTALLED).env("HC_INSTALLED_VERSION", MINE);
    let _running = site.start_with(as_the_switch_runs_it).await;
    let state = site.state();
    assert_eq!((&state["current"], &state["trying"], &state["bad"][0]["version"]), (&json!(MINE), &Value::Null, &json!(NEWER)), "{state}");
    assert!(state["bad"][0]["reason"].as_str().unwrap().contains("index.html"), "which page is said: {state}");
    assert_eq!(site.report().await["current"], MINE);
    site.all_there(&["开业", "搬家"]).await;
}
