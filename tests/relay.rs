//! What a function keeps going between its runs (`relay`): waits on an outside service, a member's assistant asked
//! from a function, secrets. The service here runs on this machine (`HC_FETCH_ALLOW_PRIVATE`); the model is a script.
mod common;
use axum::http::Request;
use common::assistant::*;
use common::*;
use serde_json::{json, Value};
use std::time::Duration;

fn setup() -> cms_harness::Shared {
    std::env::set_var("HC_FETCH_ALLOW_PRIVATE", "1");
    let app = app();
    tokio::spawn(cms_harness::relay::run(app.clone()));
    app
}

/// A service on this machine: `/poll` answers `{cursor}` with the cursor it was asked for, after a moment.
async fn service() -> String {
    let handle = |req: axum::extract::Request| async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let cursor = req.uri().query().and_then(|q| q.strip_prefix("cursor=")).unwrap_or("none").to_string();
        let file = req.uri().path() == "/file";
        let body = if file { "plain bytes".to_string() } else { json!({ "cursor": cursor }).to_string() };
        axum::response::Response::builder().header("content-type", if file { "application/octet-stream" } else { "application/json" }).body(axum::body::Body::from(body)).unwrap()
    };
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", tcp.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(tcp, axum::Router::new().fallback(handle)).await.unwrap() });
    base
}

fn register(app: &cms_harness::Shared, name: &str, base: &str) {
    let form = cms_harness::services::Form { name: name.into(), base: base.into(), auth: "none".into(), ..Default::default() };
    cms_harness::services::save(&app.conn(), &app.data_dir, &form).unwrap();
}

fn file(app: &cms_harness::Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({ "path": path, "content": content, "note": "n" }));
}

fn texts(app: &cms_harness::Shared, collection: &str) -> Vec<Value> {
    let conn = app.conn();
    let mut q = conn.prepare("SELECT published FROM records WHERE collection = ?1 AND published IS NOT NULL ORDER BY id").unwrap();
    q.query_map([collection], |r| r.get::<_, String>(0)).unwrap().flatten().map(|t| serde_json::from_str(&t).unwrap()).collect()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wait_goes_on_between_runs_until_its_function_stops_it() {
    let app = setup();
    register(&app, "chat", &service().await);
    register(&app, "anyhost", "https://*.example.com");
    ok(&app, &builder(), "create_collection", json!({ "name": "heard", "title": "听到", "note": "n", "fields": [{ "name": "cursor", "title": "c", "type": "text" }, { "name": "data", "title": "d", "type": "text" }] }));
    file(&app, "_fn/start.js", "export default () => { waits.set('poll', { service: 'chat', path: '/poll', query: { cursor: 0 }, then: '/_fn/heard', data: { who: 7 } }); return waits.get('poll'); };");
    file(&app, "_fn/heard.js", r#"export default (req) => {
  const c = Number(req.wait.body.cursor);
  db.create('heard', { cursor: String(c), data: JSON.stringify(req.wait.data) });
  if (c >= 2) waits.stop('poll'); else waits.set('poll', { service: 'chat', path: '/poll', query: { cursor: c + 1 }, then: '/_fn/heard', data: req.wait.data });
  return { ok: true };
};"#);
    // A run that fails sets up nothing.
    file(&app, "_fn/broken.js", "export default () => { waits.set('lost', { service: 'chat', path: '/poll', then: '/_fn/heard' }); throw new Error('no'); };");
    // A service of a whole domain: the call names a host under it, and only such a host.
    file(&app, "_fn/hosts.js", r#"export default () => {
  const tried = [undefined, 'api.example.com', 'evil.com', 'a.example.com.evil.com'].map(host => {
    try { waits.set('h', { service: 'anyhost', path: '/x', host, then: '/_fn/heard' }); waits.stop('h'); return 'ok'; } catch (e) { return e.message; }
  });
  return tried;
};"#);
    file(&app, "_fn/secret.js", "export default () => { secrets.set('token', { t: 'tok-0123456789' }); return [secrets.get('token'), secrets.get('none')]; };");
    publish_all(&app);

    let (_, spec) = post_json(&app, "/_fn/start", None, json!({})).await;
    assert_eq!(spec["data"], json!({ "who": 7 }), "{spec}");
    until("three answers, then stopped", || texts(&app, "heard").len() == 3).await;
    let heard = texts(&app, "heard");
    assert_eq!(heard.iter().map(|h| h["cursor"].as_str().unwrap()).collect::<Vec<_>>(), ["0", "1", "2"]);
    assert_eq!(heard[2]["data"], "{\"who\":7}");
    let left: i64 = app.conn().query_row("SELECT count(*) FROM fn_waits", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(texts(&app, "heard").len(), 3, "nothing after it was stopped");

    let (status, _) = post_json(&app, "/_fn/broken", None, json!({})).await;
    assert_eq!(status, 500);
    assert_eq!(app.conn().query_row("SELECT count(*) FROM fn_waits", [], |r| r.get::<_, i64>(0)).unwrap(), 0);

    let (_, tried) = post_json(&app, "/_fn/hosts", None, json!({})).await;
    let tried: Vec<String> = serde_json::from_value(tried).unwrap();
    assert!(tried[0].contains("host"), "{tried:?}");
    assert_eq!(tried[1], "ok");
    assert!(tried[2].contains("example.com") && tried[3].contains("example.com"), "{tried:?}");

    let (_, got) = post_json(&app, "/_fn/secret", None, json!({})).await;
    assert_eq!(got, json!([{ "t": "tok-0123456789" }, null]));
    let sealed: String = app.conn().query_row("SELECT sealed FROM fn_secrets WHERE name = 'token'", [], |r| r.get(0)).unwrap();
    assert!(!sealed.contains("tok-0123456789"), "kept sealed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_function_hands_words_and_a_file_to_a_members_assistant_and_hears_how_the_turn_ended() {
    let app = setup();
    let (three_body, _) = shelf(&app);
    register(&app, "files", &service().await);
    let model = Scripted::new(vec![done("三体还剩 2 本。"), call("u1", "change_books", json!({ "summary": "借一本三体", "body": { "action": "borrow", "id": three_body } })), done("借好了。")]);
    turn_on(&app, "shelf", model.clone());
    let (reader, cookie) = member(&app, "shelf", "xiaoli", "读者").await;
    ok(&app, &builder(), "create_collection", json!({ "name": "turns", "title": "轮", "note": "n", "fields": [{ "name": "turn", "title": "t", "type": "text" }] }));
    file(&app, "shelf/_fn/relay.js", r#"export const assistant = false;
export default (req) => {
  const b = req.body, m = req.member.id;
  if (b.do === 'say') ai.say(m, { conversation: 'wx', text: b.text, files: b.files, then: '/shelf/_fn/said', data: { n: b.n } });
  if (b.do === 'decide') ai.decide(m, { conversation: 'wx', yes: true, then: '/shelf/_fn/said', data: { n: b.n } });
  if (b.do === 'nobody') ai.say(999999, { conversation: 'wx', text: 'x' });
  return { ok: true };
};"#);
    file(&app, "shelf/_fn/said.js", "export const assistant = false;\nexport default (req) => { db.create('turns', { turn: JSON.stringify(req.turn) }); return {}; };");
    publish_all(&app);
    let relay = |body: Value| {
        let (app, cookie) = (app.clone(), cookie.clone());
        async move { ask(&app, Request::post("/shelf/_fn/relay"), "/shelf/", Some(&cookie), Some(body)).await }
    };
    let turns = || texts(&app, "turns").iter().map(|t| serde_json::from_str::<Value>(t["turn"].as_str().unwrap()).unwrap()).collect::<Vec<_>>();

    // Words and a file: the file is fetched from the service by the server, and the turn's answer comes back.
    let (status, v) = relay(json!({ "do": "say", "text": "三体还有几本？", "n": 1, "files": [{ "name": "单子.txt", "service": "files", "path": "/file" }] })).await;
    let log: Vec<String> = app.conn().prepare("SELECT coalesce(error, '') FROM fn_log ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
    assert_eq!(status.as_u16(), 200, "{v} {log:?}");
    until("the first turn's end", || turns().len() == 1).await;
    let t = &turns()[0];
    assert_eq!((&t["member"], &t["conversation"], &t["data"]["n"], &t["said"]), (&json!(reader), &json!("wx"), &json!(1), &json!(["三体还剩 2 本。"])), "{t}");
    assert!(t["pending"].is_null() && t["error"].is_null(), "{t}");
    assert!(model.all_it_saw().contains("plain bytes"), "the file reached the model");

    // A change waits for the member, and the function approves it for them.
    relay(json!({ "do": "say", "text": "借一本", "n": 2 })).await;
    until("the second turn's end", || turns().len() == 2).await;
    assert_eq!(turns()[1]["pending"]["summary"], "借一本三体");
    assert_eq!(stock(&app, three_body).0, 2, "nothing done before the yes");
    relay(json!({ "do": "decide", "n": 3 })).await;
    until("the approved turn's end", || turns().len() == 3).await;
    assert_eq!((&turns()[2]["said"], &turns()[2]["data"]["n"]), (&json!(["借好了。"]), &json!(3)));
    assert_eq!(stock(&app, three_body).0, 1);

    // Nobody's assistant is asked for someone who is not of this 端.
    let (status, v) = relay(json!({ "do": "nobody" })).await;
    assert_eq!(status.as_u16(), 500, "{v}");
}
