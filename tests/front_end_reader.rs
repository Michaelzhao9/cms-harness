//! What a front end asks of a back end, read from its own files: the list the AI grows a back end from.
mod common;
use common::*;
use serde_json::{json, Value};

fn find<'a>(asks: &'a Value, method: &str, address: &str) -> Option<&'a Value> {
    asks["asks"].as_array().unwrap().iter().find(|a| a["method"] == method && a["address"] == address)
}

#[test]
fn every_call_a_front_end_makes_is_listed_with_its_method_and_the_code_around_it() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_end", json!({ "name": "shop", "title": "商店", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "shop/index.html", "content": "<!doctype html><html><body><form action=\"/api/contact\" method=\"post\"><input name=\"email\"><textarea name=\"words\"></textarea></form><script type=\"module\" src=\"/shop/app.js\"></script></body></html>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "shop/app.js", "content": r#"
const list = await fetch("/api/products?sort=new").then(r => r.json());
render(list.items.map(p => p.name));
await fetch("/api/orders", { method: "POST", body: JSON.stringify({ product: 1, qty: 2 }) });
const me = await axios.get("/api/me");
const live = new EventSource("/api/live");
const logo = "/shop/logo.png";
"#, "note": "t" }));
    let asks = ok(&app, &b, "read_front_end", json!({ "end": "shop" }));
    let products = find(&asks, "GET", "/api/products?sort=new").expect("the list");
    assert!(products["near"].as_str().unwrap().contains("p.name"), "the code that reads the answer comes along: {products}");
    assert_eq!(find(&asks, "POST", "/api/orders").expect("the order")["method_is"], "sure");
    assert_eq!(find(&asks, "GET", "/api/me").expect("the client call")["method_is"], "sure");
    assert_eq!(find(&asks, "GET", "/api/live").expect("the stream")["by"], "stream");
    let form = find(&asks, "POST", "/api/contact").expect("the form");
    assert!(form["near"].as_str().unwrap().contains("name=\"words\""), "{form}");
    assert!(asks["asks"].as_array().unwrap().iter().all(|a| !a["address"].as_str().unwrap().contains("logo")), "a file is not a call: {asks}");
    // Nothing was changed by reading.
    let page = ok(&app, &b, "get_site_file", json!({ "path": "shop/app.js" }));
    assert!(page.to_string().contains("fetch(\\\"/api/orders\\\""), "{page}");
}

/// A front end written the way hand-written apps are: a base it puts before its addresses, a helper every write
/// goes through, a client of its own, a socket and another server put together from pieces.
const CLIENT: &str = r#"
const API_BASE = "/api";
const STATUS_HOST = "https://api.teamnotes.example";
async function request(method, path, body) {
  const res = await fetch(API_BASE + path, { method, body: body ? JSON.stringify(body) : undefined });
  return res.json();
}
const client = {
  baseURL: "/api",
  get(path) { return fetch(this.baseURL + path).then(r => r.json()); },
  delete(path) { return fetch(this.baseURL + path, { method: "DELETE" }); },
};
window.api = {
  list(limit) { return fetch("/api/notes?limit=" + limit); },
  one(id) { return fetch(`/api/notes/${id}`).then(r => r.json()); },
  comments(id) { return fetch(`${API_BASE}/notes/${id}/comments`).then(r => r.json()); },
  rename(id, title) { return request("PATCH", "/notes/" + id, { title }); },
  remove(id) { return client.delete("/notes/" + id); },
  login(email, password) { return request("POST", "/auth/login", { user: { email, password } }); },
  me() { return client.get("/auth/me"); },
  avatar() { return fetch(API_BASE + "/avatar"); },
  status() { return fetch(STATUS_HOST + "/v1/status").then(r => r.json()); },
  track(what) { navigator.sendBeacon("/api/track", JSON.stringify({ what })); },
  generated() { return this.request({ path: "/articles", method: "POST", body: {} }); },
};
const ws = new WebSocket((location.protocol === "https:" ? "wss://" : "ws://") + location.host + "/ws");
const docs = "https://developer.mozilla.org/en-US/docs/Web/API/WebSocket";
const routes = [{ path: "/about", component: About }];
"#;

fn team_notes(app: &cms_harness::Shared) {
    let b = builder();
    ok(app, &b, "write_site_file", json!({ "path": "index.html", "content": "<!doctype html><html><body><a href=\"/api/export.csv\">Export</a> <a href=\"/about.html\">About</a> <link rel=\"stylesheet\" href=\"/style.css\"><script src=\"/js/api.js\"></script></body></html>", "note": "t" }));
    ok(app, &b, "write_site_file", json!({ "path": "about.html", "content": "<h1>About</h1>", "note": "t" }));
    ok(app, &b, "write_site_file", json!({ "path": "style.css", "content": "body { margin: 0 }", "note": "t" }));
    ok(app, &b, "write_site_file", json!({ "path": "js/api.js", "content": CLIENT, "note": "t" }));
}

#[test]
fn calls_made_through_a_base_a_helper_or_pieces_are_found_too() {
    let app = app();
    team_notes(&app);
    let said = ok(&app, &builder(), "read_front_end", json!({}));
    let ask = |method: &str, address: &str| find(&said, method, address).unwrap_or_else(|| panic!("{method} {address} is not listed: {said:#}"));
    // Straight calls, as before, a template's first part among them.
    assert_eq!(ask("GET", "/api/notes?limit=")["by"], "fetch");
    // A template is read whole, what it puts in written `:id`.
    assert_eq!(ask("GET", "/api/notes/:id")["joined"], false);
    // What the project's own helper is handed, with the method it is handed: the sign-in is one of these.
    let login = ask("POST", "/auth/login");
    assert_eq!((&login["by"], &login["method_is"], &login["full"]), (&json!("helper"), &json!("sure"), &json!("/api/auth/login")), "{login}");
    assert_eq!(ask("PATCH", "/notes/")["full"], "/api/notes/");
    // A client of its own with a base, a `+` after a base, the part of a template after its base.
    assert_eq!(ask("DELETE", "/notes/")["full"], "/api/notes/");
    assert_eq!(ask("GET", "/auth/me")["full"], "/api/auth/me");
    let avatar = ask("GET", "/avatar");
    assert_eq!((&avatar["joined"], &avatar["full"]), (&json!(true), &json!("/api/avatar")), "{avatar}");
    let comments = ask("GET", "/notes/:id/comments");
    assert_eq!((&comments["joined"], &comments["full"]), (&json!(true), &json!("/api/notes/:id/comments")), "the template after its base: {comments}");
    // What is joined to another server's address is asked of that server, as written; never of the base.
    let status = ask("GET", "/v1/status");
    assert_eq!((&status["host"], status.get("full")), (&json!("https://api.teamnotes.example"), None), "{status}");
    // A beacon posts; a generated client says its method beside the address.
    assert_eq!(ask("POST", "/api/track")["method_is"], "sure");
    assert_eq!(ask("POST", "/articles")["by"], "client");
    // A socket whose address is put together from pieces, and a link to something only a back end can make.
    assert_eq!(ask("GET", "/ws")["by"], "socket");
    assert_eq!(ask("GET", "/api/export.csv")["by"], "link");
    // The base is a base, never something asked by itself; the other server is named, a link to documentation is not.
    assert_eq!(said["bases"].as_array().map(|b| b.iter().map(|b| b["address"].clone()).collect::<Vec<_>>()), Some(vec![json!("/api")]), "{said:#}");
    assert!(find(&said, "GET", "/api").is_none(), "{said:#}");
    assert_eq!(said["outside"].as_array().map(|o| o.iter().map(|o| o["origin"].clone()).collect::<Vec<_>>()), Some(vec![json!("https://api.teamnotes.example")]), "{said:#}");
    // The app's own pages and files are not calls.
    for not in ["/about", "/about.html", "/style.css"] {
        assert!(said["asks"].as_array().unwrap().iter().all(|a| a["address"] != not), "{not}: {said:#}");
    }
}

#[test]
fn the_self_check_does_not_pass_a_front_end_whose_socket_or_other_server_nothing_answers() {
    let app = app();
    team_notes(&app);
    let b = builder();
    let problems = |app: &cms_harness::Shared| -> Vec<(String, String)> {
        let c = ok(app, &builder(), "check_end", json!({}));
        c["problems"].as_array().unwrap().iter().map(|p| (p["kind"].as_str().unwrap().to_string(), p["at"].as_str().unwrap().to_string())).collect()
    };
    let has = |list: &[(String, String)], kind: &str, at: &str| list.iter().any(|(k, a)| k == kind && a == at);
    let first = problems(&app);
    for (kind, at) in [("socket", "/ws"), ("outside_call", "https://api.teamnotes.example"), ("backend", "/api/auth/login"), ("backend", "/api/notes"), ("backend", "/api/export.csv"), ("backend", "/api/track"), ("backend", "/v1/status")] {
        assert!(has(&first, kind, at), "{kind} {at} is not said: {first:?}");
    }
    assert!(!has(&first, "backend", "/api"), "a base is not an address anything is asked at: {first:?}");
    // The fix for another server never touches the front end.
    let c = ok(&app, &b, "check_end", json!({}));
    let fix = c["problems"].as_array().unwrap().iter().find(|p| p["kind"] == "outside_call").unwrap()["fix"].as_str().unwrap().to_string();
    assert!(fix.contains("页面不改") && fix.contains("hosts") && !fix.contains("edit_site_file"), "{fix}");

    // A back end that answers what is asked, where it is asked: the base and the address together.
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/any.js", "content": "export default () => ({})", "note": "t" }));
    let route = |m: &str, p: &str| json!({ "method": m, "path": p, "fn": "any" });
    let mut routes = vec![route("GET", "/api/notes"), route("*", "/api/notes/:id"), route("GET", "/api/notes/:id/comments"), route("POST", "/api/auth/login"), route("GET", "/api/auth/me"), route("GET", "/api/avatar"), route("POST", "/api/track"), route("POST", "/api/articles"), route("GET", "/api/export.csv"), route("GET", "/v1/status")];
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": json!(routes).to_string(), "note": "t" }));
    let left = problems(&app);
    assert_eq!(left.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["socket", "outside_call"], "{left:?}");
    // The socket gets a route of its own; the other server is said to be this system's to answer.
    routes.push(json!({ "path": "/ws", "socket": "chat", "fn": "any" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": json!(routes).to_string(), "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/server.json", "content": r#"{"hosts": ["https://api.teamnotes.example"]}"#, "note": "t" }));
    let c = ok(&app, &b, "check_end", json!({}));
    assert_eq!(c["ok"], true, "{c:#}");
    assert_eq!(c["unsure"], json!([]), "what is answered through its base is not left in doubt: {c:#}");
}

#[test]
fn a_long_address_other_addresses_are_joined_to_is_a_base() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_end", json!({ "name": "desk", "title": "工作台", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "desk/index.html", "content": "<!doctype html><html><body><script type=\"module\" src=\"/desk/assistant.js\"></script></body></html>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "desk/assistant.js", "content": r#"
const API = '/api/v1/assistant';
const reportUrl = '/desk/reports/year/all';
let ev;
function listen() { ev = new EventSource(API + '/events'); }
async function say(text) { return fetch(API + '/messages', { method: 'POST', body: JSON.stringify({ text }) }); }
"#, "note": "t" }));
    let said = ok(&app, &b, "read_front_end", json!({ "end": "desk" }));
    assert_eq!(said["bases"].as_array().map(|b| b.iter().map(|b| b["address"].clone()).collect::<Vec<_>>()), Some(vec![json!("/api/v1/assistant")]), "{said:#}");
    assert_eq!(find(&said, "GET", "/events").expect("the stream")["full"], "/api/v1/assistant/events", "{said:#}");
    assert!(find(&said, "GET", "/api/v1/assistant").is_none(), "a base is not asked by itself: {said:#}");
    // A long address nothing is joined to stays one address that is asked.
    assert!(find(&said, "GET", "/desk/reports/year/all").is_some(), "{said:#}");
    // The environment's own API answers what is asked under it.
    let c = ok(&app, &b, "check_end", json!({ "end": "desk" }));
    assert!(c["problems"].as_array().unwrap().iter().all(|p| p["kind"] != "backend" || p["at"] == "/desk/reports/year/all"), "{c:#}");
}

/// A built app as Next's bundler leaves it: the folder of its own chunks kept under a name, a helper every call goes
/// through (some of them under `/api/v1/`, as the project's own back end had them), and a Socket.IO client given a
/// path of its own.
const BUNDLED: &str = r#"
var A="string"==typeof TURBOPACK_CHUNK_BASE_PATH?TURBOPACK_CHUNK_BASE_PATH:"/_next/";
const api=async(m,p,b)=>{const r=await fetch(p,{method:m,body:JSON.stringify(b)});return r.json()};
export const guest=()=>api("POST","/api/v1/identity/guest");
export const join=(id)=>api("POST",`/api/games/${id}/join`,{});
export const game=(id,v)=>api("GET",`/api/games/${id}?after=${v}&wait=5`);
export const unqueue=()=>api("POST","/api/v1/queue/cancel");
export const unroom=()=>api("POST","/api/v1/rooms/cancel");
export const feed=(tab)=>api("GET",`/api/social/v1/feed?tab=${tab}`);
export const mine=()=>api("GET","/api/v1/content/posts");
class S{connect(){return this.connected||(this.io.open(),"open"===this.io._readyState&&this.onopen()),this}}
function createTransport(a){let b=Object.assign({},this.opts.query);b.EIO=4,b.transport=a;return b}
const defaults={path:"/engine.io",agent:!1,withCredentials:!1,upgrade:!0,timestampParam:"t"};
export const sock=()=>io("/?XTransformPort=3003",{path:"/",transports:["websocket","polling"],reconnection:!0});
"#;

#[test]
fn a_bundled_front_ends_calls_and_socket_io_client_are_read_where_they_are_asked() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<!doctype html><html><body><script src=\"/_next/static/chunks/app.js\" async></script></body></html>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_next/static/chunks/app.js", "content": BUNDLED, "note": "t" }));
    let said = ok(&app, &b, "read_front_end", json!({}));
    assert_eq!(said["bases"], json!([]), "where its own chunks are is no back end: {said:#}");
    assert!(find(&said, "POST", "/api/v1/identity/guest").is_some(), "what the environment's API does not have is the project's own: {said:#}");
    assert!(find(&said, "GET", "/api/v1/content/posts").is_none(), "what it has is the environment's: {said:#}");
    assert_eq!(find(&said, "GET", "/").expect("the Socket.IO client")["by"], "socketio", "{said:#}");
    let addresses: Vec<&str> = said["asks"].as_array().unwrap().iter().map(|a| a["address"].as_str().unwrap()).collect();
    assert!(addresses.iter().all(|a| !a.contains("engine.io") && !a.contains("open")), "{addresses:?}");

    let check = ok(&app, &b, "check_end", json!({}));
    let problems: Vec<(String, String)> = check["problems"].as_array().unwrap().iter().map(|p| (p["kind"].as_str().unwrap().to_string(), p["at"].as_str().unwrap().to_string())).collect();
    for (kind, at) in [("backend", "/api/v1/identity/guest"), ("backend", "/api/games/:id/join"), ("backend", "/api/games/:id"), ("backend", "/api/social/v1/feed"), ("socket", "/")] {
        assert!(problems.iter().any(|(k, a)| k == kind && a == at), "{kind} {at}: {problems:?}");
    }
    // Two routes that end alike are not told to share one file.
    let fix = |at: &str| check["problems"].as_array().unwrap().iter().find(|p| p["at"] == at).map(|p| p["fix"].as_str().unwrap().to_string()).unwrap_or_default();
    assert!(fix("/api/v1/queue/cancel").contains("_fn/queue-cancel.js") && fix("/api/v1/rooms/cancel").contains("_fn/rooms-cancel.js") && fix("/api/games/:id/join").contains("_fn/games-join.js"), "{check:#}");
    assert!(problems.iter().all(|(_, a)| !a.starts_with("/_next/") && !a.contains('?') && a != "/open"), "{problems:?}");
    let socket = check["problems"].as_array().unwrap().iter().find(|p| p["kind"] == "socket").unwrap();
    assert!(socket["fix"].as_str().unwrap().contains("\"socketio\""), "{socket}");

    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/any.js", "content": "export default () => ({})", "note": "t" }));
    let route = |m: &str, p: &str| json!({ "method": m, "path": p, "fn": "any" });
    let routes = json!([route("POST", "/api/v1/identity/guest"), route("POST", "/api/games/:id/join"), route("GET", "/api/social/v1/feed"), route("POST", "/api/v1/queue/cancel"), route("POST", "/api/v1/rooms/cancel"), { "path": "/", "socketio": "live", "fn": "any" }]);
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": routes.to_string(), "note": "t" }));
    let check = ok(&app, &b, "check_end", json!({}));
    let left: Vec<&str> = check["problems"].as_array().unwrap().iter().map(|p| p["at"].as_str().unwrap()).collect();
    assert_eq!(left, ["/api/games/:id"], "a route for one address under /api/games/ does not answer another: {check:#}");
    let routes = json!([routes.as_array().unwrap().clone(), vec![route("GET", "/api/games/:id")]].concat());
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": routes.to_string(), "note": "t" }));
    let check = ok(&app, &b, "check_end", json!({}));
    assert_eq!(check["problems"], json!([]), "{check:#}");
}

// ---- what a front end really asks, seen in the preview ----

/// The preview's own address for the builder's session: `/_hc/preview/<token>`.
async fn preview_of(app: &cms_harness::Shared) -> String {
    let s = admin_session(app, "builder").await;
    let (_, _, page) = get_with(app, "/admin", Some(&s.0)).await;
    let at = page.find("/_hc/preview/").expect("the admin frames the preview");
    page[at..at + "/_hc/preview/".len() + 32].to_string()
}

/// What the preview's script would report of the calls a page made.
async fn report(app: &cms_harness::Shared, base: &str, calls: Value) -> axum::http::StatusCode {
    let req = axum::http::Request::post(format!("{base}/_hc/asked")).header(axum::http::header::CONTENT_TYPE, "text/plain").body(axum::body::Body::from(calls.to_string())).unwrap();
    tower::ServiceExt::oneshot(cms_harness::api::router(app.clone()), req).await.unwrap().status()
}

#[tokio::test]
async fn what_a_page_really_asked_in_the_preview_is_kept_and_held_against_the_back_end() {
    let app = app();
    let b = builder();
    // A front end whose code says nothing a reader could find: every address is put together as it runs.
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<!doctype html><html><body><script src=\"/app.js\"></script></body></html>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "app.js", "content": "const p = ['', 'rpc', 'orders'].join('/'); window.load = (id) => window[['fe', 'tch'].join('')](p + '/' + id);", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "data.json", "content": "[]", "note": "t" }));
    let read = ok(&app, &b, "read_front_end", json!({}));
    assert_eq!((read["count"].as_i64(), read["seen"].as_array().map(Vec::len)), (Some(0), Some(0)), "nothing can be read from it, and nobody has run it: {read}");
    let check = ok(&app, &b, "check_end", json!({}));
    assert!(check["ok"] == true && check["seen"] == 0 && check["not_checked"].as_str().unwrap().contains("预览里"), "it passes only because nothing is known, and says so: {check}");

    // Someone opens it in the preview and uses it: the page's script reports what it asked.
    let base = preview_of(&app).await;
    let calls = json!([
        { "by": "fetch", "method": "GET", "url": "/rpc/orders/12", "page": "/" },
        { "by": "fetch", "method": "GET", "url": "/rpc/orders/13?full=1", "page": "/" },
        { "by": "fetch", "method": "post", "url": "/rpc/orders", "page": "/" },
        { "by": "socket", "method": "GET", "url": "/live", "page": "/" },
        { "by": "fetch", "method": "GET", "url": "https://api.old-home.example/v2/me", "page": "/" },
        { "by": "fetch", "method": "GET", "url": "/data.json", "page": "/" },
        { "by": "fetch", "method": "GET", "url": "/api/v1/content/news", "page": "/" },
        { "by": "fetch", "method": "GET", "url": "javascript:alert(1)", "page": "/" },
        { "by": "fetch" },
        "not a call",
    ]);
    assert_eq!(report(&app, &base, calls).await, axum::http::StatusCode::NO_CONTENT);
    let read = ok(&app, &b, "read_front_end", json!({}));
    let seen: Vec<(String, String, i64, bool)> = read["seen"].as_array().unwrap().iter().map(|s| (s["method"].as_str().unwrap().to_string(), s["address"].as_str().unwrap().to_string(), s["times"].as_i64().unwrap(), s["answered"].as_bool().unwrap())).collect();
    assert_eq!(
        seen,
        [
            ("GET".to_string(), "/live".to_string(), 1, false),
            ("POST".to_string(), "/rpc/orders".to_string(), 1, false),
            ("GET".to_string(), "/rpc/orders/:id".to_string(), 2, false),
            ("GET".to_string(), "https://api.old-home.example/v2/me".to_string(), 1, false),
        ],
        "each call once, with what varies taken out; a file of its own and the environment's own addresses are no back end: {read:#}"
    );
    // The check no longer passes, and says what was really asked.
    let check = ok(&app, &b, "check_end", json!({}));
    let problems: Vec<(String, String)> = check["problems"].as_array().unwrap().iter().map(|p| (p["kind"].as_str().unwrap().to_string(), p["at"].as_str().unwrap().to_string())).collect();
    assert_eq!(check["ok"], false, "{check:#}");
    for (kind, at) in [("backend", "/rpc/orders/12"), ("backend", "/rpc/orders"), ("socket", "/live"), ("outside_call", "https://api.old-home.example")] {
        assert!(problems.iter().any(|(k, a)| k == kind && a == at), "{kind} {at}: {problems:?}");
    }
    assert!(check["problems"].to_string().contains("预览里实际请求过") && check["seen"] == 4, "{check:#}");

    // Grown to answer them, the back end is found to: by the same calls, tried against the routes as drafted.
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/any.js", "content": "export default () => ({})", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "note": "t", "content": r#"[
        {"method": "GET", "path": "/rpc/orders/:id", "fn": "any"}, {"method": "POST", "path": "/rpc/orders", "fn": "any"},
        {"path": "/live", "socket": "live"}, {"method": "GET", "path": "/v2/me", "fn": "any"}]"# }));
    let check = ok(&app, &b, "check_end", json!({}));
    assert_eq!(check["problems"].as_array().map(|p| p.iter().map(|p| p["kind"].clone()).collect::<Vec<_>>()), Some(vec![json!("outside_call")]), "the other server is still another server: {check:#}");
    ok(&app, &b, "write_site_file", json!({ "path": "_server/server.json", "content": r#"{"hosts": ["https://api.old-home.example"]}"#, "note": "t" }));
    let check = ok(&app, &b, "check_end", json!({}));
    assert!(check["ok"] == true && check["seen"] == 4 && check["seen_answered"] == 4, "{check:#}");
    // A route for the wrong method does not answer a call.
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "note": "t", "content": r#"[
        {"method": "GET", "path": "/rpc/orders/:id", "fn": "any"}, {"method": "GET", "path": "/rpc/orders", "fn": "any"},
        {"path": "/live", "socket": "live"}, {"method": "GET", "path": "/v2/me", "fn": "any"}]"# }));
    assert_eq!(ok(&app, &b, "check_end", json!({}))["ok"], false);

    // The front end changed: what the old one asked is forgotten when asked to be.
    let check = ok(&app, &b, "check_end", json!({ "forget_seen": true }));
    assert!(check["ok"] == true && check["seen"] == 0, "{check:#}");
    // Only the preview's own address takes a report: a token nobody was given is nothing.
    assert_ne!(report(&app, "/_hc/preview/00000000000000000000000000000000", json!([{ "by": "fetch", "method": "GET", "url": "/x", "page": "/" }])).await, axum::http::StatusCode::NO_CONTENT);
    assert_eq!(ok(&app, &b, "read_front_end", json!({}))["seen"], json!([]));
}

#[test]
fn a_template_s_last_part_may_stand_for_several_and_the_routes_below_its_base_answer_it() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<!doctype html><html><body><script src=\"/app.js\"></script></body></html>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "app.js", "content": "const get = (p) => fetch(`/api/${p}`).then((r) => r.json());\nwindow.go = () => get(\"a/b\");", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/_fn/any.js", "content": "export default () => ({})", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/routes.json", "content": json!([{ "method": "GET", "path": "/api/a/b", "fn": "any" }]).to_string(), "note": "t" }));
    let check = ok(&app, &b, "check_end", json!({}));
    assert!(check["problems"].as_array().unwrap().iter().all(|p| p["kind"] != "backend"), "{check:#}");
}

#[tokio::test]
async fn a_picture_a_next_page_asks_its_image_optimizer_for_shows_in_the_preview() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "index.html", "content": "<!doctype html><html><body><img src=\"/_next/image?url=%2Flogo.svg&amp;w=64&amp;q=75\"></body></html>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "logo.svg", "content": "<svg xmlns=\"http://www.w3.org/2000/svg\"/>", "note": "t" }));
    let base = preview_of(&app).await;
    let (status, headers, body) = get_with(&app, &format!("{base}/_next/image?url=%2Flogo.svg&w=64&q=75"), None).await;
    assert_eq!(status, 200, "{body}");
    assert!(headers[axum::http::header::CONTENT_TYPE].to_str().unwrap().starts_with("image/svg+xml") && body.contains("<svg"), "{headers:?} {body}");
    let (status, _, _) = get_with(&app, &format!("{base}/_next/image?url=%2F%2Fevil.example%2Fx.svg&w=64"), None).await;
    assert_eq!(status, 404);
}
