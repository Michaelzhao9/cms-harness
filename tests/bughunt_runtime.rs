//! What a read through the runtime's parts found wrong, each held here by the case that showed it: publish requests
//! read on a connection that only reads, a function called on a surface's own address, a routine's times, what a
//! function says after it waited for a service, an answer too deep to read, the notification rounds, a publish
//! set for a time that names its own zone.
//!
//! The service here runs on this machine, so the whole file allows private addresses (`HC_FETCH_ALLOW_PRIVATE`).

mod common;

use axum::http::{header, Request, StatusCode};
use cms_harness::{hooks, requests, schedule, Shared};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::time::Duration;
use tower::ServiceExt;

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写函数"}));
}

/// What waits to be sent to the notification destinations.
fn waiting(app: &Shared) -> i64 {
    app.conn().query_row("SELECT count(*) FROM hook_outbox", [], |r| r.get(0)).unwrap()
}

#[test]
fn a_request_is_read_on_a_connection_that_only_reads() {
    let app = pooled_app();
    news(&app);
    publish_all(&app);
    let id = ok(&app, &builder(), "create_record", json!({"collection": "news", "data": {"title": "a", "slug": "a"}, "note": "x"}))["id"].as_i64().unwrap();
    let rid = requests::create(&app.conn(), &app.ledger().read(), &builder(), &[format!("record:{id}")], "加一条", "chat:x").unwrap();
    // A chat app asks whether its request still waits, on a reader: asking must not need to write.
    assert_eq!(requests::get(&app.read(), rid).unwrap().unwrap().status, "pending");
    assert_eq!(requests::open(&app.read()).unwrap().iter().map(|r| r.id).collect::<Vec<_>>(), [rid]);
    // One nobody decided on in time is read as lapsed there too, though only a writer writes that down.
    app.conn().execute("UPDATE publish_requests SET created_at = datetime('now', '-8 days') WHERE id = ?1", [rid]).unwrap();
    assert_eq!(requests::get(&app.read(), rid).unwrap().unwrap().status, "expired");
    assert!(requests::open(&app.read()).unwrap().is_empty());
    assert!(requests::approve(&app.conn(), &app.ledger().read(), &builder(), rid).unwrap_err().contains("过期"));
    let kept: String = app.conn().query_row("SELECT status FROM publish_requests WHERE id = ?1", [rid], |r| r.get(0)).unwrap();
    assert_eq!(kept, "expired");
}

/// A GET to `path` on `host`, as the member whose session `token` is (none: a visitor): the answer as JSON.
async fn on_host(app: &Shared, host: &str, path: &str, token: Option<&str>) -> (StatusCode, Value) {
    let mut req = Request::get(path).header(header::HOST, host).header(header::USER_AGENT, "Mozilla/5.0 (Macintosh) AppleWebKit/605.1.15 Safari/605.1.15");
    if let Some(t) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes))))
}

/// A site and a shop surface with accounts of its own, each with a function that says who is asking; the site
/// also has one that writes when asked to. Returns the session of the shop's one account.
async fn shop_on_its_own_address(app: &Shared) -> String {
    let b = builder();
    ok(app, &b, "set_member_login", json!({ "enabled": true, "note": "n" }));
    ok(app, &b, "set_end", json!({ "name": "shop", "title": "门店端", "enter": "public", "note": "n" }));
    ok(app, &b, "create_collection", json!({"name": "codes", "title": "验证码", "note": "x", "fields": [{"name": "code", "title": "码", "type": "text"}]}));
    let who = "export default (req) => ({ me: req.member ? req.member.email : null, found: req.member ? members.get(req.member.id) !== null : null })";
    file(app, "index.html", "<h1>首页</h1>");
    file(app, "shop/index.html", "<h1>门店</h1>");
    file(app, "_fn/who.js", who);
    file(app, "shop/_fn/me.js", who);
    file(app, "_fn/w.js", "export default (req) => { if (req.query.w) db.create('codes', { code: 'x' }); return { ok: true }; }");
    ok(app, &b, "create_member", json!({ "email": "laozhou", "password": "abc12345", "name": "周", "end": "shop", "note": "n" }));
    publish_all(app);
    let (s, v) = post_json(app, "/api/v1/members/login", None, json!({ "email": "laozhou", "password": "abc12345", "end": "shop", "session": "token" })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let _ = app.env_end_subdomains.set(true);
    v["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn the_sites_function_reached_from_a_surfaces_address_knows_only_the_sites_accounts() {
    let app = app_at("https://example.com");
    let shop = shop_on_its_own_address(&app).await;
    // The shop's own function: its account is someone, and is found.
    let (s, v) = on_host(&app, "shop.example.com", "/_fn/me", Some(&shop)).await;
    assert_eq!((s, &v), (StatusCode::OK, &json!({ "me": "laozhou", "found": true })));
    // The site's function, which the shop has none of at that path: the shop's account is nobody to it, as it is
    // when the same function is asked for at the site's address.
    let (s, v) = on_host(&app, "shop.example.com", "/_fn/who", Some(&shop)).await;
    assert_eq!((s, &v), (StatusCode::OK, &json!({ "me": null, "found": null })), "another surface's account is nobody");
    let (_, v) = on_host(&app, "example.com", "/_fn/who", Some(&shop)).await;
    assert_eq!(v, json!({ "me": null, "found": null }));
}

#[tokio::test]
async fn a_function_that_stops_writing_is_forgotten_under_the_address_it_was_learnt_by() {
    let app = app_at("https://example.com");
    shop_on_its_own_address(&app).await;
    let (s, v) = on_host(&app, "shop.example.com", "/_fn/w?w=1", None).await;
    assert_eq!((s, &v), (StatusCode::OK, &json!({ "ok": true })));
    let known = || app.fn_writes.lock().unwrap().clone();
    assert_eq!(known().len(), 1, "known to write, under one address: {:?}", known());
    // It only reads this time: nothing says any more that it writes, so it starts on a reader again.
    let (s, _) = on_host(&app, "shop.example.com", "/_fn/w", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(known().is_empty(), "{:?}", known());
}

#[test]
fn a_routines_times_are_within_what_a_timers_may_be() {
    let app = app();
    let routine = |extra: Value| {
        let mut v = json!({"name": "summary", "instruction": "把昨天的订单汇总成一篇公告", "every_minutes": 1440, "at": "08:00", "tz_offset_minutes": 480, "note": "每天早上"});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    // Counted in seconds these wrap round: the first to every minute, the second to nothing at all.
    for every in [i64::MAX, 1 << 62, 366 * 1440 + 1] {
        let e = err(&app, &builder(), "set_routine", routine(json!({ "every_minutes": every })));
        assert!(e.contains("every_minutes"), "{every}: {e}");
    }
    for tz in [i64::MIN, i64::MAX, -721, 841] {
        let e = err(&app, &builder(), "set_routine", routine(json!({ "tz_offset_minutes": tz })));
        assert!(e.contains("tz_offset_minutes"), "{tz}: {e}");
    }
    ok(&app, &builder(), "set_routine", routine(json!({ "every_minutes": 366 * 1440, "tz_offset_minutes": -720 })));
}

/// A service on this machine that answers after 800 ms: longer than a function may run.
async fn slow_service() -> String {
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", tcp.local_addr().unwrap());
    let handle = || async {
        tokio::time::sleep(Duration::from_millis(800)).await;
        "ok"
    };
    tokio::spawn(async move { axum::serve(tcp, axum::Router::new().fallback(handle)).await.unwrap() });
    base
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_a_function_says_after_waiting_for_a_service_is_sent_where_there_are_no_readers() {
    std::env::set_var("HC_FETCH_ALLOW_PRIVATE", "1");
    // A database in memory has no readers: the run waits for the service on the writer, and says it there.
    let app = app_on(cms_harness::db::Connection::open_in_memory().unwrap());
    let base = slow_service().await;
    let form = cms_harness::services::Form { name: "slow".into(), base, auth: "none".into(), ..Default::default() };
    cms_harness::services::save(&app.conn(), &app.data_dir, &form).unwrap();
    hooks::add(&app.conn(), "https://example.com/hook", "", &["notify".to_string()]).unwrap();
    file(&app, "_fn/pay.js", "export default () => { const r = services.call('slow', '/pay'); notify('收到一笔付款'); return { ok: r.ok }; }");
    publish_all(&app);
    let (s, v) = post_json(&app, "/_fn/pay", None, json!({})).await;
    assert_eq!((s, &v), (StatusCode::OK, &json!({ "ok": true })));
    assert_eq!(waiting(&app), 1, "the function was told its message went: it waits to be sent");
}

#[test]
fn an_answer_too_deep_to_read_fails_the_run() {
    let app = app();
    ok(&app, &builder(), "create_collection", json!({"name": "codes", "title": "验证码", "note": "x", "fields": [{"name": "code", "title": "码", "type": "text"}]}));
    file(&app, "_fn/deep.js", "export default () => { db.create('codes', { code: 'x' }); const top = {}; let at = top; for (let i = 0; i < 200; i++) { at.in = {}; at = at.in; } return top; }");
    let r = ok(&app, &reader(), "run_function", json!({"path": "/_fn/deep"}));
    assert!(r["status"] == 500 && r["error"].as_str().is_some_and(|e| e.contains("嵌套")), "{r}");
    // Live, the visitor is not answered `null` with what the run wrote kept: it failed, and wrote nothing.
    publish_all(&app);
    let live = tokio::runtime::Runtime::new().unwrap().block_on(post_json(&app, "/_fn/deep", None, json!({})));
    assert_eq!(live.0, StatusCode::INTERNAL_SERVER_ERROR, "{}", live.1);
    let kept: i64 = app.conn().query_row("SELECT count(*) FROM records WHERE collection = 'codes'", [], |r| r.get(0)).unwrap();
    assert_eq!(kept, 0);
}

#[tokio::test]
async fn a_round_with_nothing_to_send_does_not_count_as_a_write() {
    let app = pooled_app();
    hooks::add(&app.conn(), "https://example.com/hook", "", &["notify".to_string()]).unwrap();
    // What the open change streams and the page cache go by: a write here makes each of them look again.
    let before = app.cache.writes();
    assert_eq!(hooks::deliver_due(&app).await, 0);
    assert_eq!(hooks::deliver_due(&app).await, 0);
    assert_eq!(app.cache.writes(), before, "nothing waited: the writer was not taken");
}

#[test]
fn what_is_still_good_is_not_waited_for_while_it_is_read_again() {
    use std::sync::mpsc::channel;
    let recent = std::sync::Arc::new(cms_harness::cache::Recent::<i64>::default());
    let (reading, is_reading) = channel();
    let (go_on, may_go_on) = channel::<()>();
    let slow = recent.clone();
    let read = std::thread::spawn(move || {
        slow.get(0, || {
            reading.send(()).unwrap();
            let _ = may_go_on.recv();
            Some(1)
        })
    });
    is_reading.recv().unwrap();
    // A stream asks from the async runtime, where waiting for the database behind this would stop every other.
    let (said, answer) = channel();
    let asking = recent.clone();
    std::thread::spawn(move || said.send(asking.fresh(0)));
    let got = answer.recv_timeout(Duration::from_secs(2));
    go_on.send(()).unwrap();
    assert_eq!(got, Ok(None), "it goes on without, at once");
    assert_eq!(read.join().unwrap(), Some((1, true)));
    assert_eq!(recent.fresh(0), Some(1));
}

#[test]
fn a_time_that_names_its_own_zone_is_not_moved_twice() {
    let app = app();
    let day: String = app.conn().query_row("SELECT datetime('now', '+2 days')", [], |r| r.get::<_, String>(0)).unwrap()[..10].to_string();
    for zoned in [format!("{day}T09:00:00+08:00"), format!("{day} 09:00-05:00"), format!("{day}T09:00:00Z"), format!("{day} 09:00z")] {
        let e = schedule::normalize(&app.conn(), &zoned, 480).unwrap_err();
        assert!(e.contains("时区"), "{zoned}: {e}");
    }
    // The time alone, in the zone given beside it, as before.
    let want: String = app.conn().query_row("SELECT datetime(?1, '-480 minutes')", [format!("{day} 09:00")], |r| r.get(0)).unwrap();
    assert_eq!(schedule::normalize(&app.conn(), &format!("{day}T09:00"), 480).unwrap(), want);
    for far in [i64::MIN, i64::MAX, -841, 841] {
        assert!(schedule::normalize(&app.conn(), &format!("{day} 09:00"), far).unwrap_err().contains("tz_offset_minutes"), "{far}");
    }
}
