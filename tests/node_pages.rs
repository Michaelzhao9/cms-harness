//! A wrapped Next.js project's own server (`.next/standalone`), run by the harness for the pages Next made on each
//! request (`node`). The project here is a plain Node `http` server standing in for Next's: it says what it was
//! asked and what it was given. Skipped without `node` on this machine.

mod common;
use base64::Engine;
use common::{builder, ok, publish_all};
use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What the project's server answers: a first piece at once, the rest (what it was asked, its process, its
/// environment) a moment later; a redirect at `/g/moved`. It says on stderr what it was given.
const SERVER: &str = r#"const http = require('http');
http.createServer((req, res) => {
  let body = '';
  req.on('data', (c) => (body += c));
  req.on('end', () => {
    if (req.url.startsWith('/g/moved')) {
      res.writeHead(307, { location: '/g/1?_rsc=abc' });
      return res.end();
    }
    const said = JSON.stringify({ pid: process.pid, url: req.url, method: req.method, cookie: req.headers.cookie || '',
      auth: req.headers.authorization || '', host: req.headers.host || '', action: req.headers['next-action'] || '', body,
      env: Object.keys(process.env).sort(), greeting: process.env.GREETING || '',
      fwd: ['x-forwarded-for', 'x-forwarded-host', 'x-forwarded-proto', 'forwarded'].map((h) => req.headers[h] || '') });
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8',
      'set-cookie': ['hc_session=evil; Path=/', 'hc_shield=\u00e9vil; Path=/', 'theme=dark; Path=/'] });
    res.write('<!-- first -->');
    setTimeout(() => res.end(said), 400);
  });
}).listen(Number(process.env.PORT), process.env.HOSTNAME, () => console.error('listening with ' + (process.env.GREETING || 'nothing')));
// What Next writes on its standard output before the server listens.
console.log('Next.js, starting');
"#;

const ROUTES: &str = r#"{ "/page": "/", "/about/page": "/about", "/g/[id]/page": "/g/[id]" }"#;

/// A Next.js build: its pages made ahead (`/`, `/about`, and `/g/known` of the page `/g/[id]`), a file for
/// browsers, and, with `server`, its own server.
fn project(server: bool) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(&str, &[u8])> = vec![
        ("chess/package.json", b"{\"dependencies\":{\"next\":\"16\"}}"),
        ("chess/.next/BUILD_ID", b"b1"),
        ("chess/.next/app-path-routes-manifest.json", ROUTES.as_bytes()),
        ("chess/.next/server/app/index.html", b"<!DOCTYPE html><h1>lobby</h1><script src=\"/_next/static/chunks/main.js\"></script>"),
        ("chess/.next/server/app/about.html", b"<h1>about</h1>"),
        ("chess/.next/server/app/g/known.html", b"<h1>known game</h1>"),
        ("chess/.next/static/chunks/main.js", b"console.log('main')"),
    ];
    if server {
        files.extend([
            ("chess/.next/standalone/server.js", SERVER.as_bytes()),
            ("chess/.next/standalone/package.json", b"{\"name\":\"chess\"}".as_slice()),
            ("chess/.next/standalone/.next/server/app/g/[id]/page.js", b"module.exports = {}".as_slice()),
            ("chess/.next/standalone/node_modules/next/package.json", b"{\"name\":\"next\"}".as_slice()),
            // A package manager's link to a package, and what Next copies beside its server from the project.
            ("chess/.next/standalone/node_modules/linked-next", b"link:next".as_slice()),
            ("chess/.next/standalone/.env", b"DATABASE_URL=postgres://u:pw-in-env@h/db".as_slice()),
            // What this build has and the one without its server does not: the two go live together.
            ("chess/.next/static/chunks/actions.js", b"console.log('actions')".as_slice()),
        ]);
    }
    files.into_iter().map(|(n, b)| (n.to_string(), b.to_vec())).collect()
}

fn zip_of(entries: &[(String, Vec<u8>)]) -> String {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        if let Some(to) = data.strip_prefix(b"link:") {
            w.add_symlink(name.as_str(), std::str::from_utf8(to).unwrap(), opts).unwrap();
            continue;
        }
        w.start_file(name.as_str(), opts).unwrap();
        w.write_all(data).unwrap();
    }
    base64::engine::general_purpose::STANDARD.encode(w.finish().unwrap().into_inner())
}

fn wrap(app: &cms_harness::Shared, server: bool) -> Value {
    ok(app, &builder(), "wrap_project", json!({ "end": "", "zip_base64": zip_of(&project(server)), "replace": true, "note": "把 Next 项目包进来" }))
}

/// A data folder whose site was made by `f`, on files the server's binary opens, binaries beside the database.
fn data(f: impl FnOnce(&cms_harness::Shared)) -> PathBuf {
    let dir = common::scratch::root().join(format!("hc-node-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("systems/site")).unwrap();
    let ledger = cms_harness::store::open_ledger(&cms_harness::store::ledger_file(&dir).to_string_lossy()).unwrap();
    let site = cms_harness::store::open(&dir.join("systems/site/data.db").to_string_lossy()).unwrap();
    let app = cms_harness::App::new(ledger, site, dir.clone(), "http://127.0.0.1:4200".into(), "node".into());
    app.shield.set_config(cms_harness::shield::Config { mode: cms_harness::shield::Mode::Off, ..Default::default() });
    common::open_floor(&app);
    f(&app);
    dir
}

/// The server's binary on `dir` with `env`, once it says it has started; its port; where its stderr goes.
fn serve(dir: &Path, env: &[(&str, &str)]) -> (common::scratch::Running, u16, PathBuf) {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let err = dir.join("harness.err");
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_cms-harness"));
    c.env("HC_DATA", dir).env("HC_PORT", port.to_string()).env("HC_HOST", "127.0.0.1").stdout(std::process::Stdio::piped()).stderr(std::fs::File::create(&err).unwrap());
    for unset in ["HC_DB", "HC_ORIGIN", "HC_DATABASE_URL", "HC_ADMIN_PASSWORD", "HC_TLS", "HC_READERS", "HC_NODE", "HC_NODE_BIN"] {
        c.env_remove(unset);
    }
    c.envs(env.iter().copied());
    let mut child = common::scratch::Running(c.spawn().unwrap());
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    assert!(line.contains("已启动"), "the server did not start: {line}");
    std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
    (child, port, err)
}

/// An answer over a connection of its own: status, head, body (as it came on the wire).
fn ask(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let host = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("host")).map_or(format!("127.0.0.1:{port}"), |(_, v)| v.to_string());
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Mozilla/5.0 Chrome/130.0 Safari/537.36\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("host")) {
        req += &format!("{k}: {v}\r\n");
    }
    write!(s, "{req}\r\n{body}").unwrap();
    let mut all = vec![];
    let _ = s.read_to_end(&mut all);
    let text = String::from_utf8_lossy(&all).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    (head.get(9..12).and_then(|c| c.parse().ok()).unwrap_or(0), head.to_string(), body.to_string())
}

fn get(port: u16, path: &str) -> (u16, String, String) {
    ask(port, "GET", path, &[], "")
}

/// What the project's server said it was asked, in an answer's body; `None` when it did not answer.
fn said(body: &str) -> Option<Value> {
    let from = body.find("{\"pid\"")?;
    serde_json::from_str(&body[from..=body.rfind('}')?]).ok()
}

fn alive(pid: u64) -> bool {
    std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
}

fn until(what: &str, limit: Duration, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + limit;
    while !f() {
        assert!(Instant::now() < end, "{what}: not within {limit:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn no_node(test: &str) -> bool {
    let (version, _) = common::node();
    if version.is_empty() {
        common::tell(&format!("SKIPPED: {test}: no node on this machine"));
        return true;
    }
    common::tell(&format!("RAN with node {version}: {test}"));
    false
}

#[test]
fn off_by_default_a_page_made_on_each_request_is_not_made_here() {
    if no_node("off_by_default_a_page_made_on_each_request_is_not_made_here") {
        return;
    }
    let mut report = Value::Null;
    let out = common::scratch::dir().join("taken-out");
    let dir = data(|app| {
        report = wrap(app, true);
        publish_all(app);
        tokio::runtime::Runtime::new().unwrap().block_on(cms_harness::export::take_out(app, &app.site(), &out)).unwrap();
    });
    // The take-out carries the server as it was published, and says how to run it.
    let mut taken = zip::ZipArchive::new(std::fs::File::open(out.join("back-end/_server/next/_site.zip")).unwrap()).unwrap();
    let mut server = String::new();
    taken.by_name("server.js").unwrap().read_to_string(&mut server).unwrap();
    assert_eq!(server, SERVER);
    assert!(taken.by_name(".env").is_err(), "what Next copied from the project's .env stays out");
    assert!(std::fs::read_to_string(out.join("README.md")).unwrap().contains("node server.js"));
    assert_eq!(report["next"]["standalone"]["file"], "_server/next/_site.zip", "{report}");
    assert_eq!(report["next"]["per_request_pages"], json!(["/g/[id]"]), "{report}");
    let notes = report["notes"].to_string();
    assert!(notes.contains("HC_NODE=") && notes.contains("_server/next/_site.zip") && notes.contains(".env"), "{notes}");
    let (_harness, port, _) = serve(&dir, &[]);
    let (status, _, body) = get(port, "/g/1");
    assert_eq!(status, 404, "{body}");
    assert!(said(&body).is_none(), "{body}");
    let (status, _, body) = ask(port, "POST", "/about", &[("Next-Action", "a1")], "[]");
    assert_eq!(status, 405, "a server action with no server to answer it: {body}");
    assert_eq!(get(port, "/_server/next/_site.zip").0, 404, "the server's archive is never sent");
}

#[test]
fn turned_on_the_project_s_own_server_makes_its_pages_and_ends_with_the_harness() {
    if no_node("turned_on_the_project_s_own_server_makes_its_pages_and_ends_with_the_harness") {
        return;
    }
    let dir = data(|app| {
        wrap(app, true);
        publish_all(app);
    });
    let env = [
        ("HC_NODE", "site"),
        ("HC_NODE_ENV_SITE__GREETING", "hello-secret-1234"),
        ("HC_NODE_ENV_SITE__PORT", "1"),
        ("HC_NODE_ENV_SITE__HC_TOKEN", "t"),
        ("HC_NODE_ENV_SITEX__ELSE", "not site's"),
        ("HC_SECRET_OF_THE_HARNESS", "s"),
    ];
    let (harness, port, err) = serve(&dir, &env);

    // The page, from the project's server, as it streams: its first piece comes before the rest is made.
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(s, "GET /g/1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: Mozilla/5.0 Chrome/130.0\r\nCookie: hc_session=abc; theme=light; name=café\r\nAuthorization: Bearer hc_abc\r\nX-Forwarded-For: 1.1.1.1, 6.6.6.6\r\nX-Forwarded-Host: evil.example\r\nX-Forwarded-Proto: https\r\nForwarded: for=7.7.7.7\r\nConnection: close\r\n\r\n").unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut seen = vec![];
    let mut buf = [0u8; 4096];
    while !String::from_utf8_lossy(&seen).contains("<!-- first -->") {
        let n = s.read(&mut buf).unwrap();
        assert!(n > 0, "{}", String::from_utf8_lossy(&seen));
        seen.extend_from_slice(&buf[..n]);
    }
    assert!(!String::from_utf8_lossy(&seen).contains("\"pid\""), "the first piece was held until the rest came");
    s.read_to_end(&mut seen).unwrap();
    let text = String::from_utf8_lossy(&seen).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let got = said(body).unwrap_or_else(|| panic!("{text}"));
    assert_eq!(got["url"], "/g/1");
    // Node reads a header's bytes one to a character: café's é is two of them.
    assert_eq!(got["cookie"], "theme=light; name=caf\u{c3}\u{a9}", "the harness's own cookies are not the project's, its own all are: {got}");
    let host = format!("127.0.0.1:{port}");
    assert_eq!(got["fwd"], json!(["6.6.6.6", host, "http", ""]), "what a proxy says, from what the harness knows: {got}");
    assert_eq!(got["auth"], "", "nor its keys: {got}");
    assert_eq!(got["host"], format!("127.0.0.1:{port}"), "the visitor's host: {got}");
    // macOS's own libraries add one of theirs in the process itself.
    let env: Vec<&str> = got["env"].as_array().unwrap().iter().filter_map(Value::as_str).filter(|k| !k.starts_with("__CF_")).collect();
    assert_eq!(env, ["GREETING", "HOSTNAME", "NODE_ENV", "PATH", "PORT"], "only what it is given: {got}");
    assert_eq!(got["greeting"], "hello-secret-1234");
    assert!(head.contains("theme=dark") && !head.contains("hc_session") && !head.contains("hc_shield"), "nor may it set the harness's cookies: {head}");
    let pid = got["pid"].as_u64().unwrap();
    // It runs from its archive unpacked, a package's link as a link, and no .env.
    let unpacked = std::fs::read_dir(dir.join("node/site")).unwrap().flatten().map(|e| e.path()).find(|p| !p.file_name().unwrap().to_string_lossy().starts_with('.')).unwrap();
    assert_eq!(std::fs::read_link(unpacked.join("node_modules/linked-next")).unwrap(), Path::new("next"));
    assert!(!unpacked.join(".env").exists());

    // Its router's requests, its redirects, and its server actions; a file wins over its page.
    let (status, _, body) = ask(port, "GET", "/g/2?_rsc=abc", &[("RSC", "1")], "");
    assert_eq!((status, said(&body).map(|g| g["url"].clone())), (200, Some(json!("/g/2?_rsc=abc"))), "{body}");
    let (status, head, _) = get(port, "/g/moved");
    assert!(status == 307 && head.to_ascii_lowercase().contains("location: /g/1?_rsc=abc"), "{head}");
    let (status, _, body) = get(port, "/g/known");
    assert!(status == 200 && body.contains("known game") && said(&body).is_none(), "{body}");
    let (status, _, body) = ask(port, "POST", "/about", &[("Next-Action", "a1"), ("Content-Type", "text/plain")], "[1]");
    let got = said(&body).unwrap_or_else(|| panic!("{status} {body}"));
    assert_eq!((got["method"].clone(), got["action"].clone(), got["body"].clone()), (json!("POST"), json!("a1"), json!("[1]")));
    let (_, _, body) = ask(port, "POST", "/api/v1/content/posts", &[("Next-Action", "a1"), ("Content-Type", "application/json")], "{}");
    assert!(said(&body).is_none(), "the harness's own addresses are never the project's: {body}");
    assert_eq!(ask(port, "POST", "/g/1", &[], "x").0, 405, "a post that is no server action stays with the site");
    let (status, _, body) = get(port, "/about");
    assert!(status == 200 && body.contains("<h1>about</h1>"), "{body}");

    // What it says is in the harness's log, with what it was given scrubbed; what it was refused is said.
    until("its line in the log", Duration::from_secs(5), || std::fs::read_to_string(&err).unwrap_or_default().contains("listening with"));
    let log = std::fs::read_to_string(&err).unwrap();
    assert!(log.contains("listening with ***") && !log.contains("hello-secret-1234"), "{log}");
    assert!(log.contains("HC_NODE_ENV_SITE__PORT") && log.contains("HC_NODE_ENV_SITE__HC_TOKEN"), "{log}");

    // Killed, it is started again.
    assert!(std::process::Command::new("kill").args(["-9", &pid.to_string()]).status().unwrap().success());
    let mut again = 0;
    until("a new server", Duration::from_secs(15), || {
        again = said(&get(port, "/g/3").2).and_then(|g| g["pid"].as_u64()).unwrap_or(0);
        again != 0 && again != pid
    });

    // The harness killed (no chance to stop it): the server ends by itself.
    drop(harness);
    until("the server gone with the harness", Duration::from_secs(10), || !alive(again));
}

#[test]
fn a_surface_on_its_own_address_has_its_own_server_asked_what_its_visitor_asked() {
    if no_node("a_surface_on_its_own_address_has_its_own_server_asked_what_its_visitor_asked") {
        return;
    }
    let dir = data(|app| {
        let out = ok(app, &builder(), "wrap_project", json!({ "end": "game", "title": "对局", "zip_base64": zip_of(&project(true)), "note": "端" }));
        assert_eq!(out["next"]["standalone"]["file"], "_server/next/game.zip", "{out}");
        publish_all(app);
    });
    let (_harness, port, _) = serve(&dir, &[("HC_NODE", "site"), ("HC_END_SUBDOMAINS", "1")]);
    let host = format!("game.127.0.0.1:{port}");
    let (status, _, body) = ask(port, "GET", "/g/1?x=1", &[("Host", &host)], "");
    let got = said(&body).unwrap_or_else(|| panic!("{status} {body}"));
    assert_eq!((got["url"].clone(), got["host"].clone()), (json!("/g/1?x=1"), json!(host)), "{got}");
    let (status, _, body) = ask(port, "GET", "/g/known", &[("Host", &host)], "");
    assert!(status == 200 && body.contains("known game") && said(&body).is_none(), "the surface's file wins: {body}");
    let (status, _, body) = ask(port, "GET", "/g/1", &[], "");
    assert!(status == 404 && said(&body).is_none(), "the site has no server of its own: {status} {body}");
}

#[test]
fn what_the_harness_answers_itself_and_a_closed_door_never_reach_the_project_s_server() {
    if no_node("what_the_harness_answers_itself_and_a_closed_door_never_reach_the_project_s_server") {
        return;
    }
    // A project whose server makes every address it has no file for; the same project in a surface only members enter.
    let mut every = project(true);
    for (name, data) in every.iter_mut().filter(|(n, _)| n.ends_with("app-path-routes-manifest.json")) {
        *data = br#"{ "/page": "/", "/about/page": "/about", "/[...rest]/page": "/[...rest]" }"#.to_vec();
        assert!(!name.is_empty());
    }
    let mut token = String::new();
    let dir = data(|app| {
        ok(app, &builder(), "wrap_project", json!({ "end": "", "zip_base64": zip_of(&every), "note": "全包" }));
        ok(app, &builder(), "wrap_project", json!({ "end": "club", "title": "会员", "zip_base64": zip_of(&project(true)), "note": "会员端" }));
        ok(app, &builder(), "set_member_login", json!({ "enabled": true, "note": "登录" }));
        ok(app, &builder(), "set_end", json!({ "name": "club", "enter": "members", "note": "只给会员" }));
        publish_all(app);
        let site = app.site();
        let conn = site.conn();
        token = cms_harness::members::signup_finish(&conn, "m@example.com", &cms_harness::auth::hash_password("long-enough-1"), "小王", "club").unwrap();
    });
    let (_harness, port, _) = serve(&dir, &[("HC_NODE", "site"), ("HC_END_SUBDOMAINS", "1")]);
    let (status, _, body) = get(port, "/any/where");
    assert!(status == 200 && said(&body).is_some_and(|g| g["url"] == "/any/where"), "{status} {body}");
    for path in ["/sitemap.xml", "/robots.txt", "/llms.txt", "/account/login", "/_r/1"] {
        let (status, _, body) = get(port, path);
        assert!(said(&body).is_none(), "{path} is the harness's: {status} {body}");
    }
    assert!(get(port, "/robots.txt").2.contains("Sitemap:"), "robots.txt as the harness writes it");

    let club = format!("club.127.0.0.1:{port}");
    let (status, head, body) = ask(port, "GET", "/g/1", &[("Host", &club)], "");
    assert!(status == 303 && head.contains("/account/login?next=%2Fclub%2Fg%2F1") && said(&body).is_none(), "a visitor goes to log in: {head}");
    let (status, _, body) = ask(port, "POST", "/about", &[("Host", &club), ("Next-Action", "a1")], "[]");
    assert!(status == 401 && said(&body).is_none(), "a server action behind the door: {status} {body}");
    // A member it lets in reaches its server, which is not shown the member's session.
    let cookie = format!("{}={token}; theme=light", cms_harness::members::COOKIE);
    let (status, _, body) = ask(port, "GET", "/g/1", &[("Host", &club), ("Cookie", &cookie)], "");
    let got = said(&body).unwrap_or_else(|| panic!("{status} {body}"));
    assert_eq!(got["cookie"], "theme=light", "{got}");
}

#[test]
fn a_surface_s_server_goes_with_it_when_it_moves_and_when_it_is_deleted() {
    data(|app| {
        // Who may move a surface between systems: the first admin. A system whose surfaces have their own people.
        cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
        ok(app, &builder(), "create_system", json!({ "name": "shop", "title": "店", "note": "x" }));
        app.system("shop").unwrap().conn().execute("DELETE FROM site_settings WHERE key = 'accounts'", []).unwrap();
        ok(app, &builder(), "wrap_project", json!({ "system": "shop", "end": "game", "title": "对局", "zip_base64": zip_of(&project(true)), "note": "端" }));
        for end in ["arena", "court"] {
            ok(app, &builder(), "wrap_project", json!({ "end": end, "title": end, "zip_base64": zip_of(&project(true)), "note": "端" }));
        }
        ok(app, &builder(), "publish", json!({ "system": "shop", "note": "上线" }));
        publish_all(app);
        let files = |system: &str| ok(app, &common::reader(), "list_site_files", json!({ "system": system }))["items"].to_string();
        assert!(files("shop").contains("_server/next/game.zip"), "{}", files("shop"));
        ok(app, &builder(), "move_end", json!({ "name": "game", "to": "games", "new_title": "对局", "confirm": "game", "note": "挪走" }));
        assert!(!files("shop").contains("_server/next/game.zip"), "{}", files("shop"));
        assert!(files("games").contains("_server/next/game.zip"), "{}", files("games"));
        // From a system whose content is in the harness: of its back end, only the surface's server goes along.
        let out = ok(app, &builder(), "move_end", json!({ "name": "arena", "to": "fields", "new_title": "场地", "confirm": "arena", "note": "挪走" }));
        assert_eq!(out["app_data"], false, "{out}");
        assert!(!files("site").contains("_server/next/arena.zip") && files("fields").contains("_server/next/arena.zip"), "{}", files("fields"));
        ok(app, &builder(), "delete_end", json!({ "name": "court", "note": "删掉" }));
        publish_all(app);
        assert!(!files("site").contains("_server/next/court.zip"), "a later surface of that name would run it: {}", files("site"));
    });
}

#[test]
fn a_server_that_is_only_drafted_never_runs_and_the_preview_says_it_waits_for_publishing() {
    if no_node("a_server_that_is_only_drafted_never_runs_and_the_preview_says_it_waits_for_publishing") {
        return;
    }
    let dir = data(|app| {
        wrap(app, false);
        publish_all(app);
        let out = wrap(app, true);
        assert_eq!(out["next"]["standalone"]["file"], "_server/next/_site.zip", "{out}");
        // Its server and the files its build made for browsers go live together, or not at all.
        let e = cms_harness::tools::call(app, &builder(), "publish", json!({ "note": "只发服务器", "targets": ["file:_server/next/_site.zip"] })).unwrap_err();
        assert!(e.contains("_next/static/") || e.contains("一起发布"), "{e}");
    });
    let (_harness, port, _) = serve(&dir, &[("HC_NODE", "site")]);
    let (status, _, body) = get(port, "/g/1");
    assert!(status == 404 && said(&body).is_none(), "a drafted server never runs: {status} {body}");
    assert!(get(port, "/").2.contains("lobby"));
}

#[tokio::test]
async fn the_preview_of_a_page_made_on_each_request_says_it_is_made_once_published() {
    // ponytail: the gate is read from the process's environment; this test program sets it for itself only.
    std::env::set_var("HC_NODE", "site");
    let app = common::pooled_app();
    common::open_floor(&app);
    wrap(&app, true);
    let (cookie, _) = common::admin_session(&app, "builder").await;
    let base = common::preview_base(&app, &cookie).await;
    let (status, _, page) = common::get_with(&app, &format!("{base}/g/1"), Some(&cookie)).await;
    assert_eq!(status, 200, "{page}");
    assert!(page.contains("发布以后"), "{page}");
    let (_, _, page) = common::get_with(&app, &format!("{base}/g/known"), Some(&cookie)).await;
    assert!(page.contains("known game"), "a page made ahead is shown as it is: {page}");
    // Wrapped again with no server of its own: the one before goes with the release.
    let out = wrap(&app, false);
    assert!(out["next"]["standalone"].is_null(), "{out}");
    let files = ok(&app, &common::reader(), "list_site_files", json!({}))["items"].clone();
    let bundle = files.as_array().unwrap().iter().find(|f| f["path"] == "_server/next/_site.zip");
    assert!(bundle.is_none_or(|f| f["status"] != "draft"), "{files}");
}
