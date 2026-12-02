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
    assert_eq!(ask("GET", "/api/notes/")["joined"], false);
    // What the project's own helper is handed, with the method it is handed: the sign-in is one of these.
    let login = ask("POST", "/auth/login");
    assert_eq!((&login["by"], &login["method_is"], &login["full"]), (&json!("helper"), &json!("sure"), &json!("/api/auth/login")), "{login}");
    assert_eq!(ask("PATCH", "/notes/")["full"], "/api/notes/");
    // A client of its own with a base, a `+` after a base, the part of a template after its base.
    assert_eq!(ask("DELETE", "/notes/")["full"], "/api/notes/");
    assert_eq!(ask("GET", "/auth/me")["full"], "/api/auth/me");
    let avatar = ask("GET", "/avatar");
    assert_eq!((&avatar["joined"], &avatar["full"]), (&json!(true), &json!("/api/avatar")), "{avatar}");
    assert_eq!(ask("GET", "/notes/")["joined"], true, "the template after its base");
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
