//! The canvas's keys and its Alt-drag in a browser: Escape goes one level out (and calls off a drag or a resize under
//! way), Cmd+A selects everything beside the element that is shown, 1, 2 and 3 show the three widths, and an element
//! let go with Alt leaves a copy that one undo takes back; a card of a list, one the page's script draws, or several
//! selected are moved instead, and the bar says so. None of the keys does anything of its own while a text is being
//! typed in, or while an input method composes. Driven in headless Chrome through the DevTools protocol
//! (`tests/fixtures/preview/canvas-keys.mjs`); needs `node` 22 and Chrome.
mod common;
use common::*;
use serde_json::{json, Value};

const STYLE: &str = "<style>body{margin:0;font-family:Georgia,serif}main{padding:12px}.row{display:flex;gap:24px;padding:30px 40px;align-items:flex-start}.card{flex:none;width:180px;padding:18px;border:1px solid #ccc}.card h3{margin:0 0 10px}</style>";

/// Three cards in a row; beside them a drawer the page hides. The third card's paragraph has no end written in the
/// file (the browser ends it): the server finds no end to copy.
fn page() -> String {
    format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>卡片</title>{STYLE}</head><body><main><section class=\"row\"><div class=\"card k1\"><h3>One</h3><p>a</p></div><div class=\"card k2\"><h3>Two</h3><p>b</p></div><div class=\"card k3\"><h3>Three</h3><p>c</div><div class=\"drawer\" hidden><p>d</p></div></section></main></body></html>")
}

/// The same, with the second card moved 40 px to the right at a publish before: as a publish writes it.
fn looked() -> String {
    page()
        .replace("<div class=\"card k2\">", "<div class=\"card k2\" data-hc-style=\"a1b2c3d4e5\">")
        .replace("</head>", "<!-- hc:edits --><style data-hc-edits>\n[data-hc-style=\"a1b2c3d4e5\"]{translate:40px 0px !important}\n</style><!-- /hc:edits --></head>")
}

/// Three cards that are one element of the file, written for each item of a list.
fn list() -> String {
    format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>列表</title>{STYLE}</head><body><main><section class=\"row\">{{% for t in [\"One\", \"Two\", \"Three\"] %}}<div class=\"card\"><h3>{{{{ t }}}}</h3><p>x</p></div>{{% endfor %}}</section></main></body></html>")
}

/// Three cards, a button the page's script draws beside them, and a search field inside a shadow root.
fn drawn() -> String {
    format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>脚本</title>{STYLE}</head><body><main><x-search></x-search><section class=\"row\"><div class=\"card k1\"><h3>One</h3><p>a</p></div><div class=\"card k2\"><h3>Two</h3><p>b</p></div><div class=\"card k3\"><h3>Three</h3><p>c</p></div></section></main><script src=\"/drawn.js\"></script></body></html>")
}
const DRAWN_JS: &str = "customElements.define('x-search', class extends HTMLElement { connectedCallback() { if (!this.shadowRoot) this.attachShadow({ mode: 'open' }).innerHTML = '<input>'; } });\nconst b = document.createElement('button');\nb.className = 'drawn';\nb.textContent = 'Drawn';\ndocument.querySelector('.row').append(b);\n";

/// One browser at a time: each run is timed by what it waits for, and several at once on a busy machine wait longer.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// `page` published (and `drawn.js`), the admin served on a port of its own, and the fixture's run of `what` in it: what the run saw,
/// and the app to look at afterwards. `None` (the test said SKIPPED) when this machine has no node 22 or Chrome.
async fn run(test: &str, what: &str, page: &str) -> Option<(Value, cms_harness::Shared)> {
    let (version, numbers) = node();
    if numbers.first().copied().unwrap_or(0) < 22 {
        tell(&format!("SKIPPED: {test}: no `node` 22 or later on this machine, so no browser was driven."));
        return None;
    }
    let _one = ONE.lock().await;
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": page, "note": "卡片" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "drawn.js", "content": DRAWN_JS, "note": "脚本" }));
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

/// Nothing was written: the page is as published and no change stands.
fn untouched(app: &cms_harness::Shared, seen: &Value, page: &str) {
    assert_eq!(draft(app), page, "{seen}");
    assert!(cms_harness::hand::list(&app.conn()).unwrap().is_empty(), "{seen}");
}

/// What the entries of the changes made say, taken back or not.
fn entries(app: &cms_harness::Shared) -> Vec<Value> {
    let conn = app.conn();
    (1..=20).filter_map(|id| cms_harness::hand::get(&conn, id).unwrap()).map(|e| e.what).collect()
}

/// The cards where the page puts them: none moved, none added.
fn cards_as_published(seen: &Value, at: &str) {
    let s = &seen[at];
    assert_eq!(s["n"], 3, "{at}: {seen}");
    let tops = s["tops"].as_array().unwrap();
    assert!(tops.iter().all(|t| t == &tops[0]), "{at}: {seen}");
    assert_eq!(s["lefts"], seen["start"]["lefts"], "{at}: {seen}");
}

fn num(s: &Value, k: &str, i: usize) -> i64 {
    s[k][i].as_i64().unwrap_or_else(|| panic!("no {k}[{i}] in {s}"))
}

/// Every card moved 30 px right and 170 down from where it started (a snap away at most), none added.
fn all_moved(seen: &Value, at: &str) {
    let (s, start) = (&seen[at], &seen["start"]);
    assert_eq!(s["n"], 3, "{at}: {seen}");
    for i in 0..3 {
        let (dx, dy) = (num(s, "lefts", i) - num(start, "lefts", i), num(s, "tops", i) - num(start, "tops", i));
        assert!((dx - 30).abs() <= 8 && (dy - 170).abs() <= 8, "{at}: card {i} moved {dx}, {dy}: {seen}");
    }
}

/// The bar's note that the Alt-drag moved and did not copy.
fn says_not_copied(seen: &Value, at: &str) {
    assert!(seen[at].as_str().is_some_and(|n| n == "移动了，没有复制" || n == "Moved, not copied"), "{at}: {seen}");
}

#[tokio::test]
async fn escape_goes_one_level_out_calls_off_a_drag_and_writes_nothing() {
    let page = page();
    let Some((seen, app)) = run("escape_goes_one_level_out_calls_off_a_drag_and_writes_nothing", "escape", &page).await else { return };
    assert_eq!(seen["selected"]["sel"], "div.card.k2", "{seen}");
    // Out to what holds it, then what holds that, then nothing is selected.
    assert_eq!((&seen["one_out"]["sel"], &seen["two_out"]["sel"], &seen["three_out"]["sel"]), (&json!("section.row"), &json!("main"), &json!("none")), "{seen}");
    assert_eq!(seen["three_out"]["boxes"], 0, "{seen}");
    // The same pressed in the admin, the frame not focused.
    assert_eq!(seen["admin_focused"], true, "{seen}");
    assert_eq!(seen["admin_out"]["sel"], "section.row", "{seen}");
    // A menu of the admin open: Escape closes it and nothing else; the next one goes one level out.
    assert_eq!(seen["menu_closed"], true, "{seen}");
    assert_eq!((&seen["menu_then"]["sel"], &seen["menu_after"]["sel"], &seen["menu_third"]["sel"]), (&json!("section.row"), &json!("section.row"), &json!("main")), "{seen}");
    // Escape during a drag and during a resize, the button held on and let go elsewhere: each called off, the card
    // where and as large as it was, still selected.
    assert!(num(&seen["dragging"], "tops", 1) > num(&seen["start"], "tops", 1) + 40, "the drag moved it: {seen}");
    assert_eq!(seen["drag_off"]["sel"], "div.card.k2", "{seen}");
    cards_as_published(&seen, "drag_off");
    assert!(num(&seen["sizing"], "ws", 1) > num(&seen["start"], "ws", 1) + 30, "the resize grew it: {seen}");
    assert_eq!((&seen["size_off"]["sel"], &seen["size_off"]["ws"]), (&json!("div.card.k2"), &seen["start"]["ws"]), "{seen}");
    // While the heading is typed in, keys an input method takes leave the typing as it is; Escape ends it and goes
    // no level out; the words are as they were.
    assert_eq!(seen["typing"]["editing"], "h3:Two", "{seen}");
    assert_eq!(seen["ime"]["editing"], "h3:Two", "{seen}");
    assert_eq!((&seen["typing_escape"]["sel"], &seen["typing_escape"]["editing"]), (&json!("h3"), &Value::Null), "{seen}");
    for at in ["one_out", "two_out", "three_out", "admin_out", "menu_after", "size_off", "end"] {
        cards_as_published(&seen, at);
    }
    untouched(&app, &seen, &page);
}

#[tokio::test]
async fn cmd_a_selects_what_is_shown_beside_the_element_and_not_while_typing() {
    let page = page();
    let Some((seen, app)) = run("cmd_a_selects_what_is_shown_beside_the_element_and_not_while_typing", "select-all", &page).await else { return };
    // The three cards, the one selected leading, the hidden drawer beside them not; the admin says how many.
    assert_eq!((&seen["all"]["sel"], &seen["all"]["boxes"]), (&json!("div.card.k2"), &json!(3)), "{seen}");
    assert!(seen["note"].as_str().is_some_and(|n| n == "选中了 3 个" || n == "3 selected"), "{seen}");
    // Escape with several selected: nothing is.
    assert_eq!((&seen["all_escape"]["sel"], &seen["all_escape"]["boxes"]), (&json!("none"), &json!(0)), "{seen}");
    // The same pressed in the admin, the frame not focused.
    assert_eq!(seen["admin_focused"], true, "{seen}");
    assert_eq!((&seen["admin_all"]["sel"], &seen["admin_all"]["boxes"]), (&json!("div.card.k2"), &json!(3)), "{seen}");
    // While the heading is typed in, Cmd+A is the browser's: the words of the heading, no element more.
    assert_eq!(seen["typing"]["editing"], "h3:Two", "{seen}");
    assert_eq!((&seen["typing_all"]["boxes"], &seen["typing_all"]["editing"], &seen["typing_all"]["selected"]), (&json!(1), &json!("h3:Two"), &json!("Two")), "{seen}");
    cards_as_published(&seen, "end");
    untouched(&app, &seen, &page);
}

#[tokio::test]
async fn one_two_and_three_show_the_three_widths_and_not_while_typing() {
    let page = page();
    let Some((seen, app)) = run("one_two_and_three_show_the_three_widths_and_not_while_typing", "widths", &page).await else { return };
    assert_eq!(seen["width"], "w-desktop", "{seen}");
    assert_eq!((&seen["key_2"], &seen["key_3"], &seen["key_1"]), (&json!("w-tablet"), &json!("w-mobile"), &json!("w-desktop")), "{seen}");
    // The same pressed in the admin, the frame not focused.
    assert_eq!(seen["admin_focused"], true, "{seen}");
    assert_eq!((&seen["admin_2"], &seen["admin_1"]), (&json!("w-tablet"), &json!("w-desktop")), "{seen}");
    // While the heading is typed in, 3 is typed into it; in a field of the admin, 2 is typed into it.
    assert_eq!(seen["typing"]["editing"], "h3:Two", "{seen}");
    let typed = seen["typing_3"]["editing"].as_str().and_then(|e| e.strip_prefix("h3:")).unwrap_or_else(|| panic!("{seen}"));
    assert!(typed != "Two" && typed.contains('3'), "{seen}");
    assert_eq!(seen["field_2"], "2", "{seen}");
    // Every width shown, in order: the presses of 2, 3 and 1, of 2 and 1 in the admin, and the 3 and 1 pressed last.
    // Alt+2, Ctrl+2, the 3 typed in the heading and the 2 in the field showed none.
    let shown = ["w-tablet", "w-mobile", "w-desktop", "w-tablet", "w-desktop", "w-mobile", "w-desktop"];
    assert_eq!(seen["widths"], json!(shown), "{seen}");
    assert_eq!(seen["width_end"], "w-desktop", "{seen}");
    cards_as_published(&seen, "end");
    untouched(&app, &seen, &page);
}

#[tokio::test]
async fn an_element_let_go_with_alt_leaves_a_copy_that_one_undo_takes_back() {
    let page = looked();
    let Some((seen, app)) = run("an_element_let_go_with_alt_leaves_a_copy_that_one_undo_takes_back", "alt-copy", &page).await else { return };
    let start = &seen["start"];
    // Four cards: the copy after .k2 in the page, where .k2 was let go (30 px right and 170 down, a snap away at
    // most) though .k2 was moved at a publish before, and .k2 and the card before it where they were (the card
    // after it makes room for the copy in the row). Done again after an undo, the same.
    for at in ["copied", "copied_still", "redone"] {
        let s = &seen[at];
        assert_eq!(s["n"], 4, "{at}: {seen}");
        let (dx, dy) = (num(s, "lefts", 2) - num(start, "lefts", 1), num(s, "tops", 2) - num(start, "tops", 1));
        assert!((dx - 30).abs() <= 8 && (dy - 170).abs() <= 8, "{at}: the copy is {dx}, {dy} from .k2: {seen}");
        for i in [0, 1] {
            assert_eq!((num(s, "lefts", i), num(s, "tops", i)), (num(start, "lefts", i), num(start, "tops", i)), "{at}: card {i} stays: {seen}");
        }
    }
    // One undo took back the copy and its place: they are one step of the line, the page is as published, and both
    // entries are taken back.
    cards_as_published(&seen, "undone");
    cards_as_published(&seen, "end");
    assert_eq!((&seen["line"]["changes"], &seen["line"]["ids"]), (&json!(1), &json!(2)), "the copy and its place are one step: {seen}");
    assert_eq!(seen["line_end"]["changes"], 1, "{seen}");
    untouched(&app, &seen, &page);
    let undone: Vec<Value> = entries(&app).iter().map(|w| w["undone"].clone()).collect();
    assert!(undone.len() == 2 && undone.iter().all(Value::is_i64), "the copy and its place, both taken back: {undone:?} {seen}");
}

#[tokio::test]
async fn a_refused_copy_several_selected_and_a_nudge_before_a_width() {
    let page = page();
    let Some((seen, app)) = run("a_refused_copy_several_selected_and_a_nudge_before_a_width", "moved", &page).await else { return };
    // The paragraph whose end the file does not write: no copy, a toast says so, the paragraph is where it was.
    assert!(seen["refused_toasts"].as_array().is_some_and(|t| t.iter().any(|t| t == "没复制成" || t == "Not copied")), "{seen}");
    assert_eq!(seen["refused"]["p3"], seen["start"]["p3"], "{seen}");
    cards_as_published(&seen, "refused");
    // The three cards selected, let go with Alt: all moved, none copied, the bar says so; one step, one undo.
    assert_eq!(seen["all"]["boxes"], 3, "{seen}");
    all_moved(&seen, "many");
    says_not_copied(&seen, "many_note");
    says_not_copied(&seen, "many_note_after");
    assert_eq!(seen["many_line"]["ids"], 3, "{seen}");
    cards_as_published(&seen, "many_undone");
    // An arrow press and at once 2: the press is saved for the width it was made at, not the tablet's.
    assert_eq!(seen["nudge_width"], "w-tablet", "{seen}");
    let all = entries(&app);
    let nudge: Vec<&Value> = all.iter().filter(|w| w["kind"] == "style").flat_map(|w| w["changes"].as_array().into_iter().flatten()).filter(|c| c["prop"] == "translate" && c["new"] == "1px 0px").collect();
    assert!(nudge.len() == 1 && nudge[0]["tier"] != "tablet", "{nudge:?} {seen}");
    cards_as_published(&seen, "end");
    untouched(&app, &seen, &page);
    assert!(all.iter().all(|w| w["undone"].is_i64()), "every change taken back: {all:?}");
}

#[tokio::test]
async fn a_card_of_a_list_let_go_with_alt_is_moved_not_copied() {
    let page = list();
    let Some((seen, app)) = run("a_card_of_a_list_let_go_with_alt_is_moved_not_copied", "list", &page).await else { return };
    all_moved(&seen, "moved");
    says_not_copied(&seen, "note");
    says_not_copied(&seen, "note_after");
    assert_eq!(seen["line"]["changes"], 1, "{seen}");
    cards_as_published(&seen, "end");
    untouched(&app, &seen, &page);
}

#[tokio::test]
async fn what_the_page_script_draws_is_moved_alone_and_a_shadow_field_keeps_its_keys() {
    let page = drawn();
    let Some((seen, app)) = run("what_the_page_script_draws_is_moved_alone_and_a_shadow_field_keeps_its_keys", "drawn", &page).await else { return };
    // Let go with Alt: the one button, moved; the bar says it was not copied; one undo puts it back.
    assert_eq!(seen["moved"]["buttons"], 1, "{seen}");
    says_not_copied(&seen, "note");
    says_not_copied(&seen, "note_after");
    assert_eq!(seen["line"]["changes"], 1, "{seen}");
    assert_eq!(seen["undone"]["drawn"], seen["start"]["drawn"], "{seen}");
    // Selected, Cmd+A adds nothing to it; Escape goes out to what holds it.
    assert_eq!(seen["drawn_selected"]["sel"], "button.drawn", "{seen}");
    assert_eq!((&seen["drawn_all"]["sel"], &seen["drawn_all"]["boxes"]), (&json!("button.drawn"), &json!(1)), "{seen}");
    assert_eq!(seen["drawn_out"]["sel"], "section.row", "{seen}");
    // 2 typed into the field in the shadow root is the field's; the 3 and 1 pressed after it are the only widths.
    assert_eq!(seen["shadow"], "2", "{seen}");
    assert_eq!(seen["widths"], json!(["w-mobile", "w-desktop"]), "{seen}");
    cards_as_published(&seen, "end");
    untouched(&app, &seen, &page);
}
