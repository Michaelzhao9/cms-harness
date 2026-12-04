//! The canvas's keys and its Alt-drag in a browser: Escape goes one level out, Cmd+A selects everything beside the
//! element, 1, 2 and 3 show the three widths, and an element let go with Alt leaves a copy that one undo takes back.
//! None of the keys does anything of its own while a text is being typed in. Driven in headless Chrome through the
//! DevTools protocol (`tests/fixtures/preview/canvas-keys.mjs`); needs `node` 22 and Chrome.
mod common;
use common::*;
use serde_json::{json, Value};

const PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>卡片</title><style>body{margin:0;font-family:Georgia,serif}main{padding:12px}.row{display:flex;gap:24px;padding:30px 40px;align-items:flex-start}.card{flex:none;width:180px;padding:18px;border:1px solid #ccc}.card h3{margin:0 0 10px}</style></head><body><main><section class=\"row\"><div class=\"card k1\"><h3>One</h3><p>a</p></div><div class=\"card k2\"><h3>Two</h3><p>b</p></div><div class=\"card k3\"><h3>Three</h3><p>c</p></div></section></main></body></html>";

/// One browser at a time: each run is timed by what it waits for, and four at once on a busy machine wait longer.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The page published, the admin served on a port of its own, and the fixture's run of `what` in it: what the run
/// saw, and the app to look at afterwards. `None` (the test said SKIPPED) when this machine has no node 22 or Chrome.
async fn run(test: &str, what: &str) -> Option<(Value, cms_harness::Shared)> {
    let (version, numbers) = node();
    if numbers.first().copied().unwrap_or(0) < 22 {
        tell(&format!("SKIPPED: {test}: no `node` 22 or later on this machine, so no browser was driven."));
        return None;
    }
    let _one = ONE.lock().await;
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": PAGE, "note": "卡片" }));
    publish_all(&app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = cms_harness::api::router(app.clone());
    tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    let (cookie, _) = admin_session(&app, "builder").await;
    let out = tokio::process::Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/preview/canvas-keys.mjs"))
        .args(["http://127.0.0.1:4200/admin?p=/index.html", &format!("http://127.0.0.1:{port}"), &cookie, what])
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.code() == Some(2) {
        tell(&format!("SKIPPED: {test}: {said} on this machine, so no browser was driven."));
        return None;
    }
    assert!(out.status.success(), "{said}\n{}", String::from_utf8_lossy(&out.stderr));
    let ran = said.lines().find(|l| l.starts_with("RAN in Chrome ")).unwrap_or_else(|| panic!("the run said no version:\n{said}"));
    tell(&format!("{ran} with node {version}: {test}"));
    let seen: Value = serde_json::from_str(said.lines().find(|l| l.starts_with('{')).unwrap()).unwrap();
    assert_eq!(seen["errors"], json!([]), "{seen}");
    Some((seen, app))
}

fn draft(app: &cms_harness::Shared) -> String {
    ok(app, &reader(), "get_site_file", json!({ "path": "index.html" }))["content"].as_str().unwrap().to_string()
}

/// Nothing was written: the page is as published and no change is on the line.
fn untouched(app: &cms_harness::Shared, seen: &Value) {
    assert_eq!(draft(app), PAGE, "{seen}");
    assert!(cms_harness::hand::list(&app.conn()).unwrap().is_empty(), "{seen}");
}

/// The cards where the page puts them: none moved, none added.
fn cards_as_published(seen: &Value, at: &str) {
    let s = &seen[at];
    assert_eq!(s["n"], 3, "{at}: {seen}");
    let tops = s["tops"].as_array().unwrap();
    assert!(tops.iter().all(|t| t == &tops[0]), "{at}: {seen}");
    assert_eq!(s["lefts"], seen["start"]["lefts"], "{at}: {seen}");
}

#[tokio::test]
async fn escape_goes_one_level_out_and_writes_nothing() {
    let Some((seen, app)) = run("escape_goes_one_level_out_and_writes_nothing", "escape").await else { return };
    assert_eq!(seen["selected"]["sel"], "div.card.k2", "{seen}");
    // Out to what holds it, then what holds that, then nothing is selected.
    assert_eq!((&seen["one_out"]["sel"], &seen["two_out"]["sel"], &seen["three_out"]["sel"]), (&json!("section.row"), &json!("main"), &json!("none")), "{seen}");
    assert_eq!(seen["three_out"]["boxes"], 0, "{seen}");
    // The same pressed in the admin, the frame not focused.
    assert_eq!(seen["admin_focused"], true, "{seen}");
    assert_eq!(seen["admin_out"]["sel"], "section.row", "{seen}");
    // While the heading is typed in, Escape ends the typing and goes no level out; the words are as they were.
    assert_eq!(seen["typing"]["editing"], "h3:Two", "{seen}");
    assert_eq!((&seen["typing_escape"]["sel"], &seen["typing_escape"]["editing"]), (&json!("h3"), &Value::Null), "{seen}");
    for at in ["one_out", "two_out", "three_out", "admin_out", "end"] {
        cards_as_published(&seen, at);
    }
    untouched(&app, &seen);
}

#[tokio::test]
async fn cmd_a_selects_everything_beside_the_element_and_not_while_typing() {
    let Some((seen, app)) = run("cmd_a_selects_everything_beside_the_element_and_not_while_typing", "select-all").await else { return };
    // The three cards, the one selected leading; the admin says how many.
    assert_eq!((&seen["all"]["sel"], &seen["all"]["boxes"]), (&json!("div.card.k2"), &json!(3)), "{seen}");
    assert!(seen["note"].as_str().is_some_and(|n| n.contains('3')), "{seen}");
    // Escape with several selected: nothing is.
    assert_eq!((&seen["all_escape"]["sel"], &seen["all_escape"]["boxes"]), (&json!("none"), &json!(0)), "{seen}");
    // The same pressed in the admin, the frame not focused.
    assert_eq!(seen["admin_focused"], true, "{seen}");
    assert_eq!((&seen["admin_all"]["sel"], &seen["admin_all"]["boxes"]), (&json!("div.card.k2"), &json!(3)), "{seen}");
    // While the heading is typed in, Cmd+A is the browser's: the words of the heading, no element more.
    assert_eq!(seen["typing"]["editing"], "h3:Two", "{seen}");
    assert_eq!((&seen["typing_all"]["boxes"], &seen["typing_all"]["editing"], &seen["typing_all"]["selected"]), (&json!(1), &json!("h3:Two"), &json!("Two")), "{seen}");
    cards_as_published(&seen, "end");
    untouched(&app, &seen);
}

#[tokio::test]
async fn one_two_and_three_show_the_three_widths_and_not_while_typing() {
    let Some((seen, app)) = run("one_two_and_three_show_the_three_widths_and_not_while_typing", "widths").await else { return };
    assert_eq!(seen["width"], "w-desktop", "{seen}");
    assert_eq!((&seen["key_2"], &seen["key_3"], &seen["key_1"]), (&json!("w-tablet"), &json!("w-mobile"), &json!("w-desktop")), "{seen}");
    // The same pressed in the admin, the frame not focused.
    assert_eq!(seen["admin_focused"], true, "{seen}");
    assert_eq!((&seen["admin_2"], &seen["admin_1"]), (&json!("w-tablet"), &json!("w-desktop")), "{seen}");
    // While the heading is typed in, 3 is typed and the width stays; in a field of the admin, the same.
    assert_eq!(seen["typing"]["editing"], "h3:Two", "{seen}");
    assert_eq!(seen["typing_3"]["width"], "w-desktop", "{seen}");
    assert!(seen["typing_3"]["state"]["editing"].as_str().is_some_and(|e| e.contains('3')), "{seen}");
    assert_eq!((&seen["field_2"]["width"], &seen["field_2"]["value"]), (&json!("w-desktop"), &json!("2")), "{seen}");
    assert_eq!(seen["width_end"], "w-desktop", "{seen}");
    cards_as_published(&seen, "end");
    untouched(&app, &seen);
}

#[tokio::test]
async fn an_element_let_go_with_alt_leaves_a_copy_that_one_undo_takes_back() {
    let Some((seen, app)) = run("an_element_let_go_with_alt_leaves_a_copy_that_one_undo_takes_back", "alt-copy").await else { return };
    let start = &seen["start"];
    // Four cards: the copy after .k2 in the page, where .k2 was let go (30 px right and 170 down, a snap away at
    // most), and .k2 and the card before it where they were (the card after it makes room for the copy in the row).
    let v = |s: &Value, k: &str, i: usize| s[k][i].as_i64().unwrap();
    for at in ["copied", "copied_still"] {
        let s = &seen[at];
        assert_eq!(s["n"], 4, "{at}: {seen}");
        let (dx, dy) = (v(s, "lefts", 2) - v(start, "lefts", 1), v(s, "tops", 2) - v(start, "tops", 1));
        assert!((dx - 30).abs() <= 8 && (dy - 170).abs() <= 8, "{at}: the copy is {dx}, {dy} from .k2: {seen}");
        for i in [0, 1] {
            assert_eq!((v(s, "lefts", i), v(s, "tops", i)), (v(start, "lefts", i), v(start, "tops", i)), "{at}: card {i} stays: {seen}");
        }
    }
    // One undo took back the copy and its place: they are one step of the line, the page is as published, and both
    // entries are taken back.
    cards_as_published(&seen, "undone");
    cards_as_published(&seen, "end");
    assert_eq!(seen["line"], json!({ "changes": 1, "ids": 2 }), "the copy and its place are one step: {seen}");
    assert_eq!(draft(&app), PAGE, "{seen}");
    assert!(cms_harness::hand::list(&app.conn()).unwrap().is_empty(), "nothing stands: {seen}");
    let conn = app.conn();
    let undone: Vec<Value> = (1..=3).filter_map(|id| cms_harness::hand::get(&conn, id).unwrap()).map(|e| e.what["undone"].clone()).collect();
    assert!(undone.len() == 2 && undone.iter().all(Value::is_i64), "the copy and its place, both taken back: {undone:?} {seen}");
}
