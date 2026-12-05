//! A file a wrap held back (a script, data or a note no page reaches) is served only after an un-hold of it is
//! published by someone who can change the site's settings. Nothing else opens it: not a release of the file
//! without the list, not a release taken back, not a version restored, not a move, not a discard, not an un-hold
//! that is only a draft. And what a take-out hands back of it goes beside the site, never in it.

mod common;

use base64::Engine;
use cms_harness::auth::Actor;
use cms_harness::Shared;
use common::*;
use serde_json::{json, Value};
use std::io::Write;

const PAGE: &[u8] = b"<h1>Shop</h1>";
const CONFIG: &[u8] = b"{\"db_password\": \"x\"}";
const NOTES: &[u8] = b"# deploy with the root password";
const TOOL: &[u8] = b"require('fs').readFileSync('/etc/secret')";
/// The three files no page reaches, as a wrap of `PAGE` beside them holds them back.
const HELD: [&str; 3] = ["config.json", "notes.md", "tool.js"];

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn wrap_as(app: &Shared, who: &Actor, end: &str, entries: &[(&str, &[u8])]) -> Value {
    ok(app, who, "wrap_project", json!({ "end": end, "zip_base64": base64::engine::general_purpose::STANDARD.encode(zip_of(entries)), "note": "包进来" }))
}

/// The page and the three files no page reaches, `config` as the config's bytes.
fn project(config: &'static [u8]) -> [(&'static str, &'static [u8]); 4] {
    [("index.html", PAGE), ("config.json", config), ("notes.md", NOTES), ("tool.js", TOOL)]
}

fn wrap(app: &Shared, config: &'static [u8]) -> Value {
    wrap_as(app, &builder(), "", &project(config))
}

fn publish(app: &Shared, targets: &[&str]) -> Value {
    ok(app, &builder(), "publish", json!({ "targets": targets, "note": "发布" }))
}

/// The wrap's files, with what its page needs to go live with it (`setting:as_is`), and never the list.
const FILES: [&str; 5] = ["file:index.html", "file:config.json", "file:notes.md", "file:tool.js", "setting:as_is"];

async fn status(app: &Shared, path: &str) -> u16 {
    get_with(app, path, None).await.0.as_u16()
}

async fn assert_held(app: &Shared, folder: &str, when: &str) {
    for f in HELD {
        assert_eq!(status(app, &format!("{folder}/{f}")).await, 404, "{folder}/{f} is held back {when}");
    }
}

fn undo(app: &Shared, release: i64) -> Value {
    ok(app, &builder(), "undo_release", json!({ "release_id": release, "note": "撤回" }))
}

#[tokio::test]
async fn w1_a_release_of_the_files_without_the_list_keeps_them_held_back() {
    let app = common::app();
    wrap(&app, CONFIG);
    // A file of a front end that came in as it was goes live with `setting:as_is` or after it: that first, alone, then
    // the held files alone, without the page and without the list.
    publish(&app, &["setting:as_is"]);
    publish(&app, &["file:config.json", "file:notes.md", "file:tool.js"]);
    assert_held(&app, "", "published alone, the list still waiting").await;
    let p = publish(&app, &["file:index.html"]);
    assert_eq!(status(&app, "/").await, 200, "the page went live: {p}");
    assert_held(&app, "", "though the list that names them still waits").await;
    // A file the pages used, held back by a later wrap that no longer reaches it, is held back once its new bytes go
    // live, list or not.
    let app = common::app();
    wrap_as(&app, &builder(), "", &[("index.html", b"<script src=\"tool.js\"></script>"), ("tool.js", b"1")]);
    publish_all(&app);
    assert_eq!(status(&app, "/tool.js").await, 200, "a page loads it");
    wrap_as(&app, &builder(), "", &[("index.html", PAGE), ("tool.js", b"2")]);
    publish(&app, &["file:index.html", "file:tool.js"]);
    assert_eq!(status(&app, "/tool.js").await, 404, "no page loads it any more");
}

#[tokio::test]
async fn x1a_a_release_taken_back_while_a_new_draft_waits_leaves_the_file_held_back() {
    // A new draft of one file waits when the release is taken back, as the chat takes one back (undo, then
    // publish what was put back).
    let app = common::app();
    wrap(&app, CONFIG);
    let r = publish_all(&app)["release_id"].as_i64().unwrap();
    assert_held(&app, "", "once published").await;
    wrap(&app, b"{\"db_password\": \"y\"}");
    let u = undo(&app, r);
    assert!(u["left"].to_string().contains("file:config.json"), "{u}");
    publish(&app, &u["publish_targets"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect::<Vec<_>>());
    assert_eq!(status(&app, "/config.json").await, 404, "the file left live stays held back");
}

#[tokio::test]
async fn x1b_a_release_taken_back_after_the_file_changed_leaves_it_held_back() {
    // The file was published again since (a release that changed nothing of the list), then the first release
    // is taken back.
    let app = common::app();
    wrap(&app, CONFIG);
    let r = publish_all(&app)["release_id"].as_i64().unwrap();
    wrap(&app, b"{\"db_password\": \"y\"}");
    publish(&app, &["file:config.json"]);
    let u = undo(&app, r);
    publish(&app, &u["publish_targets"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect::<Vec<_>>());
    assert_eq!(status(&app, "/config.json").await, 404, "the file changed since stays held back");
}

/// A release of the wrap taken back whole, and only the list's part of that published: the files are still live,
/// and the list is gone.
fn taken_back_but_the_files(app: &Shared) {
    wrap(app, CONFIG);
    let r = publish_all(app)["release_id"].as_i64().unwrap();
    undo(app, r);
    publish(app, &["setting:held_back"]);
    assert_eq!(cms_harness::changes::setting(&app.site().conn(), "held_back", false), Value::Null, "the list is gone");
}

#[tokio::test]
async fn x1c_a_release_taken_back_whole_with_only_the_list_published_leaves_the_files_held_back() {
    let app = common::app();
    taken_back_but_the_files(&app);
    assert_held(&app, "", "with the list taken back and the files still live").await;
}

#[tokio::test]
async fn a_take_out_puts_what_a_hold_keeps_in_held_back_and_not_in_site() {
    let app = common::app();
    taken_back_but_the_files(&app);
    let dir = std::env::temp_dir().join(format!("hc-hold-back-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    cms_harness::export::take_out(&app, &app.site(), &dir).await.unwrap();
    for f in HELD {
        let (beside, inside) = (dir.join("held-back").join(f).is_file(), dir.join("site").join(f).exists());
        let _ = (!beside || inside).then(|| std::fs::remove_dir_all(&dir));
        assert!(beside && !inside, "{f} goes out in held-back/ ({beside}), not in site/ ({inside})");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_move_after_a_release_taken_back_keeps_the_files_held_back() {
    let app = pooled_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    publish_all(&app);
    wrap_as(&app, &builder(), "shop", &project(CONFIG));
    let r = publish_all(&app)["release_id"].as_i64().unwrap();
    undo(&app, r);
    publish(&app, &["setting:held_back"]);
    assert_held(&app, "/shop", "in a surface, with the list taken back").await;
    ok(&app, &builder(), "move_end", json!({ "name": "shop", "to": "store", "new_title": "商店系统", "confirm": "shop", "note": "拆出去" }));
    assert_held(&app, "/shop", "after the surface moved to another system").await;
    ok(&app, &builder(), "publish", json!({ "system": "store", "note": "发布" }));
    assert_held(&app, "/shop", "after a release there").await;
}

#[tokio::test]
async fn x1d_a_version_restored_after_a_release_taken_back_stays_held_back() {
    // Taken back whole and published, then each file's version restored and published.
    let app = common::app();
    wrap(&app, CONFIG);
    let r = publish_all(&app)["release_id"].as_i64().unwrap();
    undo(&app, r);
    publish_all(&app);
    assert_eq!(status(&app, "/config.json").await, 404, "gone");
    for f in HELD {
        let target = format!("file:{f}");
        let versions = ok(&app, &builder(), "list_versions", json!({ "target": target }));
        let v = versions.as_array().unwrap().iter().find(|v| v["deleted"] == false).unwrap()["id"].as_i64().unwrap();
        ok(&app, &builder(), "restore_version", json!({ "target": target, "version_id": v, "note": "找回" }));
    }
    let p = publish_all(&app);
    assert_held(&app, "", &format!("restored and published again ({p})")).await;
}

#[tokio::test]
async fn x4_an_un_hold_that_is_only_a_draft_opens_nothing_and_a_published_one_opens_only_what_it_names() {
    let app = common::app();
    wrap(&app, CONFIG);
    ok(&app, &builder(), "set_site_settings", json!({ "held_back": ["notes.md", "tool.js"], "note": "还没想好" }));
    publish(&app, &FILES);
    assert_held(&app, "", "while the un-hold of config.json is a draft").await;
    // Published, it opens the file it names and nothing else.
    publish_all(&app);
    assert_eq!(status(&app, "/config.json").await, 200, "the un-hold is live");
    for f in ["notes.md", "tool.js"] {
        assert_eq!(status(&app, &format!("/{f}")).await, 404, "{f} was not un-held");
    }
}

#[tokio::test]
async fn discarding_the_lists_draft_opens_nothing() {
    let app = common::app();
    wrap(&app, CONFIG);
    ok(&app, &builder(), "discard_draft", json!({ "target": "setting:held_back" }));
    publish_all(&app);
    assert_held(&app, "", "after the list's draft was discarded").await;
}

#[tokio::test]
async fn x3_an_admin_of_one_surface_publishes_and_takes_back_their_wrap_and_its_files_stay_held_back() {
    let app = common::app();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    publish_all(&app);
    let who = cms_harness::auth::admin_actor("shop@test", "builder", Some(vec!["shop".into()]));
    wrap_as(&app, &who, "shop", &project(CONFIG));
    // Their pages came as they were: they go live with the setting that says so, which only the owner publishes.
    let e = err(&app, &who, "publish", json!({ "note": "我的" }));
    assert!(e.contains("setting:as_is"), "{e}");
    assert_eq!(status(&app, "/shop/").await, 404, "nothing went live");
    publish(&app, &["setting:as_is"]);
    let p = ok(&app, &who, "publish", json!({ "note": "我的" }));
    let r = p["release_id"].as_i64().unwrap();
    assert_eq!(get_with(&app, "/shop/", None).await.2, String::from_utf8_lossy(PAGE), "the page as it came, not read as a template: {p}");
    assert_held(&app, "/shop", "after their own release, which cannot carry the list").await;
    let theirs = ok(&app, &who, "list_releases", json!({}));
    assert!(theirs.to_string().contains(&format!("\"id\":{r}")), "they see the release they made: {theirs}");
    let u = ok(&app, &who, "undo_release", json!({ "release_id": r, "note": "撤回" }));
    assert!(u["put_back"].to_string().contains("file:shop/config.json"), "{u}");
    ok(&app, &who, "publish", json!({ "note": "撤回" }));
    assert_eq!(status(&app, "/shop/").await, 404, "taken back");
    assert_held(&app, "/shop", "after they took it back").await;
}

/// The owner's surface `shop` with a front end wrapped into it, waiting; and its four files as targets.
fn shop_waiting() -> (Shared, Vec<String>) {
    let app = common::app();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    publish_all(&app);
    wrap_as(&app, &builder(), "shop", &project(CONFIG));
    (app, ["index.html", "config.json", "notes.md", "tool.js"].iter().map(|f| format!("file:shop/{f}")).collect())
}

/// A page of a front end that came in as it was goes live with `setting:as_is` or not at all, whoever starts the
/// release: a schedule of the files alone fails with the publish tool's words and puts nothing live.
#[tokio::test]
async fn a_schedule_does_not_put_a_wrapped_page_live_without_the_as_is_setting() {
    let (app, files) = shop_waiting();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    let id = cms_harness::schedule::create(&app.conn(), &builder(), "2000-01-01 00:00:00", Some(files), "定时").unwrap();
    assert_eq!(cms_harness::schedule::run_due(&app.ledger().read(), &app.conn()).unwrap(), 1);
    let (done, why): (String, Option<String>) = app.conn().query_row("SELECT status, result FROM schedules WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(done == "failed" && why.as_deref().is_some_and(|w| w.contains("setting:as_is")), "{done} {why:?}");
    assert_eq!(status(&app, "/shop/").await, 404, "the schedule put nothing live");
}

/// The same for a request: refused as it is asked, since the approval publishes through the same check.
#[tokio::test]
async fn a_request_to_put_a_wrapped_page_live_without_the_as_is_setting_is_refused() {
    let (app, files) = shop_waiting();
    let e = cms_harness::requests::create(&app.conn(), &app.ledger().read(), &builder(), &files, "上线", "chat:x").unwrap_err();
    assert!(e.contains("setting:as_is"), "{e}");
    assert_eq!(status(&app, "/shop/").await, 404);
}

#[tokio::test]
async fn an_un_hold_published_in_two_releases_opens_the_file_and_a_later_hold_closes_it_for_good() {
    let app = common::app();
    wrap(&app, CONFIG);
    publish_all(&app);
    ok(&app, &builder(), "set_site_settings", json!({ "held_back": ["notes.md", "tool.js"], "note": "页面要用" }));
    let p = publish(&app, &["setting:held_back"]);
    assert_eq!(status(&app, "/config.json").await, 404, "the list alone opens nothing");
    assert!(p["held_back"].to_string().contains("config.json") && p["held_back_note"].is_string(), "and the answer says so: {p}");
    publish(&app, &["setting:un_held"]);
    assert_eq!(status(&app, "/config.json").await, 200, "the un-hold is live");
    // A wrap that holds it back again: once published, an undo of that release does not open it.
    wrap(&app, b"{\"db_password\": \"z\"}");
    let r = publish_all(&app)["release_id"].as_i64().unwrap();
    assert_eq!(status(&app, "/config.json").await, 404, "held back again");
    let u = undo(&app, r);
    publish(&app, &u["publish_targets"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect::<Vec<_>>());
    assert_eq!(status(&app, "/config.json").await, 404, "the earlier un-hold opens nothing of the new hold");
}

#[test]
fn only_an_address_a_browser_follows_reaches_a_file() {
    let app = common::app();
    let page: &[u8] = br#"<!-- <script src="old.js"></script> -->
<img src="p.png" alt="config.json"><p title="notes.md" aria-label="label.json">see tool.js and data.json</p>
<input placeholder="hint.json"><meta name="description" content="meta.json">
<style>/* .x { background: url(commented.json) } */ .y { background: url("bg.json") }</style>
<div style="background: url('inline.json')"></div>
<a href="docs&#47;guide.md">guide</a><form action="send.js"></form>
<img srcset="small.json 1x, large.json 2x"><button onclick="fetch('clicked.json')">go</button>
<script>fetch("\/esc.json"); fetch("assets%2Fpct.json"); fetch("my-config.json"); const s = "see prose.json";</script>
<script type="importmap">{"imports": {"app": "./mapped.js"}}</script>
<script src="app.js"></script>"#;
    let names = [
        "old.js", "config.json", "notes.md", "label.json", "tool.js", "data.json", "hint.json", "meta.json", "commented.json", "bg.json",
        "inline.json", "docs/guide.md", "send.js", "small.json", "large.json", "clicked.json", "esc.json", "assets/pct.json", "prose.json",
        "mapped.js", "app.js", "lib.js", "note.json",
    ];
    let mut entries: Vec<(&str, &[u8])> = names.iter().map(|n| (*n, b"1".as_slice())).collect();
    entries.retain(|(n, _)| *n != "app.js");
    entries.push(("index.html", page));
    entries.push(("app.js", b"import './lib.js'; // fetch('note.json')"));
    let out = wrap_as(&app, &builder(), "", &entries);
    let unreached: Vec<&str> = out["unreached"].as_array().unwrap().iter().map(|u| u["path"].as_str().unwrap()).collect();
    let words = ["old.js", "config.json", "notes.md", "label.json", "tool.js", "data.json", "hint.json", "meta.json", "commented.json", "prose.json", "note.json"];
    for n in words {
        assert!(unreached.contains(&n), "{n} is named only in words or a comment: held back ({unreached:?})");
    }
    for n in names.iter().filter(|n| !words.contains(n)) {
        assert!(!unreached.contains(n), "{n} is an address a browser follows ({unreached:?})");
    }
}

#[tokio::test]
async fn a_page_s_index_js_does_not_open_the_functions_code_nor_the_key_it_requires() {
    let app = common::app();
    let page: &[u8] = br#"<h1>Shop</h1><script src="index.js"></script>"#;
    let code: &[u8] = br#"const key = require("./serviceAccountKey.json");"#;
    wrap_as(&app, &builder(), "", &[("index.html", page), ("functions/index.js", code), ("functions/serviceAccountKey.json", b"{\"private_key\": \"x\"}")]);
    publish_all(&app);
    assert_eq!(status(&app, "/").await, 200);
    for f in ["/functions/index.js", "/functions/serviceAccountKey.json"] {
        assert_eq!(status(&app, f).await, 404, "{f} is reached by no address a browser follows");
    }
}

#[tokio::test]
async fn a_build_for_the_surface_s_address_reaches_its_entry_script() {
    let app = common::app();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    let page: &[u8] = br#"<h1>Shop</h1><script type="module" src="/shop/assets/app.js"></script>"#;
    wrap_as(&app, &builder(), "shop", &[("index.html", page), ("assets/app.js", b"console.log(1)"), ("config.json", CONFIG)]);
    publish_all(&app);
    assert_eq!(status(&app, "/shop/assets/app.js").await, 200, "the page's entry script");
    assert_eq!(status(&app, "/shop/config.json").await, 404, "no page reaches it");
}

#[tokio::test]
async fn an_un_hold_published_before_the_files_opens_no_later_hold_back_of_them() {
    // The un-hold goes live while the file's hold still waits for its first release.
    let app = common::app();
    wrap(&app, CONFIG);
    ok(&app, &builder(), "set_site_settings", json!({ "held_back": ["notes.md", "tool.js"], "note": "页面要用" }));
    publish(&app, &["setting:held_back", "setting:un_held"]);
    // A later wrap holds it back again: its files alone, published, keep it so.
    wrap(&app, b"{\"db_password\": \"secret\"}");
    publish(&app, &FILES);
    assert_eq!(status(&app, "/config.json").await, 404, "the earlier un-hold opens nothing of the later hold");
}

#[tokio::test]
async fn a_file_put_back_on_the_list_while_un_held_is_under_a_new_hold() {
    // Put back on the list by hand while un-held, and that release taken back.
    let app = common::app();
    wrap(&app, CONFIG);
    ok(&app, &builder(), "set_site_settings", json!({ "held_back": ["notes.md", "tool.js"], "note": "页面要用" }));
    publish(&app, &["setting:held_back", "setting:un_held"]);
    ok(&app, &builder(), "set_site_settings", json!({ "held_back": ["config.json", "notes.md", "tool.js"], "note": "还是别放开" }));
    let r = publish(&app, &["setting:held_back"])["release_id"].as_i64().unwrap();
    let u = undo(&app, r);
    publish(&app, &u["publish_targets"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect::<Vec<_>>());
    publish(&app, &FILES);
    assert_eq!(status(&app, "/config.json").await, 404, "the hold put back on the list is a new one");
}

#[tokio::test]
async fn a_wrap_drafted_before_holds_were_kept_holds_its_files_back_when_they_are_published() {
    let app = common::app();
    wrap(&app, CONFIG);
    // As a wrap left it before holds were kept: the list's draft names the files, and there is no hold.
    app.site().conn().execute("DELETE FROM options WHERE key = 'holds'", []).unwrap();
    publish(&app, &FILES);
    assert_held(&app, "", "the drafted list names them").await;
}

/// The site's database as a wrap left it before holds were kept (the list's draft names the files, no hold), and a
/// server then started on it.
fn as_before_holds_then_started(app: &Shared) {
    app.site().conn().execute("DELETE FROM options WHERE key = 'holds'", []).unwrap();
    common::another_server(app).expect("a database in a file");
}

#[tokio::test]
async fn a_wrap_drafted_before_holds_were_kept_holds_its_files_back_after_its_lists_draft_is_discarded() {
    let app = pooled_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    wrap(&app, CONFIG);
    as_before_holds_then_started(&app);
    ok(&app, &builder(), "discard_draft", json!({ "target": "setting:held_back" }));
    publish_all(&app);
    assert_held(&app, "", "after the list's draft was discarded").await;
}

#[tokio::test]
async fn a_wrap_drafted_before_holds_were_kept_is_not_opened_by_an_un_hold_on_another_persons_release() {
    let app = pooled_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    publish_all(&app);
    let who = cms_harness::auth::admin_actor("shop@test", "builder", Some(vec!["shop".into()]));
    wrap_as(&app, &who, "shop", &project(CONFIG));
    as_before_holds_then_started(&app);
    ok(&app, &builder(), "set_site_settings", json!({ "held_back": ["shop/notes.md", "shop/tool.js"], "note": "页面要用" }));
    // Their pages go live with the setting that says they came as they were, which the owner publishes (X3).
    publish(&app, &["setting:as_is"]);
    let p = ok(&app, &who, "publish", json!({ "note": "我的" }));
    assert_eq!(status(&app, "/shop/").await, 200, "their page went live: {p}");
    assert_held(&app, "/shop", "while the owner's un-hold waits for someone who can publish it").await;
    publish_all(&app);
    assert_eq!(status(&app, "/shop/config.json").await, 200, "the owner published it");
}

/// A wrap published whole before holds were kept (the list live, no hold), and a server then started on it.
fn published_before_holds_then_started() -> (Shared, i64) {
    let app = pooled_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    wrap(&app, CONFIG);
    let r = publish_all(&app)["release_id"].as_i64().unwrap();
    as_before_holds_then_started(&app);
    (app, r)
}

#[tokio::test]
async fn a_list_published_before_holds_were_kept_and_then_taken_back_leaves_the_files_held_back() {
    let (app, r) = published_before_holds_then_started();
    undo(&app, r);
    publish(&app, &["setting:held_back"]);
    assert_held(&app, "", "with the list taken back after a start").await;
}

#[tokio::test]
async fn a_list_published_before_holds_were_kept_and_then_emptied_leaves_the_files_held_back() {
    let (app, _) = published_before_holds_then_started();
    ok(&app, &builder(), "set_site_settings", json!({ "held_back": [], "note": "全放开" }));
    publish(&app, &["setting:held_back"]);
    assert_held(&app, "", "with the list emptied after a start and its un-holds still drafts").await;
}

#[tokio::test]
async fn a_hold_moved_in_meets_no_un_hold_the_target_had_of_the_same_path() {
    let app = pooled_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    publish_all(&app);
    wrap_as(&app, &builder(), "shop", &project(CONFIG));
    // The files alone: their holds keep them, not the list.
    publish(&app, &["file:shop/index.html", "file:shop/config.json", "file:shop/notes.md", "file:shop/tool.js", "setting:as_is"]);
    assert_held(&app, "/shop", "before the move").await;
    ok(&app, &builder(), "create_system", json!({ "name": "store", "title": "商店系统", "note": "建" }));
    // The target once un-held a file at that path, of a wrap whose drafts were then discarded unpublished: the
    // un-hold stays live there, naming hold 1.
    app.system("store").unwrap().conn().execute("INSERT INTO options(key, published) VALUES ('un_held', '{\"shop/config.json\": 1}')", []).unwrap();
    ok(&app, &builder(), "move_end", json!({ "name": "shop", "to": "store", "confirm": "shop", "note": "拆出去" }));
    assert_held(&app, "/shop", "after the move into a system with a stale un-hold").await;
}

#[tokio::test]
async fn x4_an_un_hold_one_person_drafts_is_not_published_by_another_who_cannot_change_the_settings() {
    let app = common::app();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    publish_all(&app);
    let who = cms_harness::auth::admin_actor("shop@test", "builder", Some(vec!["shop".into()]));
    wrap_as(&app, &who, "shop", &project(CONFIG));
    ok(&app, &builder(), "set_site_settings", json!({ "held_back": ["shop/notes.md", "shop/tool.js"], "note": "页面要用" }));
    publish(&app, &["setting:as_is"]);
    let p = ok(&app, &who, "publish", json!({ "note": "我的" }));
    assert!(!p["published"].to_string().contains("un_held"), "{p}");
    assert_eq!(status(&app, "/shop/").await, 200, "their page went live: {p}");
    assert_held(&app, "/shop", "while the owner's un-hold waits for someone who can publish it").await;
    publish_all(&app);
    assert_eq!(status(&app, "/shop/config.json").await, 200, "the owner published it");
}

/// What lists the site's files and the changes that wait says which files are held back, as `site::held_list` has
/// them: `list_site_files`, `list_pending` and the review page.
#[tokio::test]
async fn the_listings_say_which_files_are_held_back() {
    let app = common::app();
    wrap(&app, CONFIG);
    let held = |items: &Value, key: &str, name: &str| items["items"].as_array().unwrap().iter().find(|i| i[key] == name).map(|i| i["held_back"] == true);
    let files = ok(&app, &builder(), "list_site_files", json!({}));
    let pending = ok(&app, &builder(), "list_pending", json!({}));
    for f in HELD {
        assert_eq!(held(&files, "path", f), Some(true), "{f} in list_site_files: {files}");
        assert_eq!(held(&pending, "target", &format!("file:{f}")), Some(true), "{f} in list_pending: {pending}");
    }
    assert_eq!(held(&files, "path", "index.html"), Some(false), "{files}");
    assert_eq!(held(&pending, "target", "file:index.html"), Some(false), "{pending}");
    let s = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/publish", Some(&s.0)).await;
    let said = page.matches("发布以后访客也打不开").count();
    assert_eq!(said, HELD.len(), "the review says it of the three files and of nothing else: {page}");
    // Once an un-hold of one is published, it is no longer said of it.
    ok(&app, &builder(), "set_site_settings", json!({ "held_back": ["notes.md", "tool.js"], "note": "页面要用" }));
    publish_all(&app);
    let files = ok(&app, &builder(), "list_site_files", json!({}));
    assert_eq!(held(&files, "path", "config.json"), Some(false), "{files}");
    assert_eq!(held(&files, "path", "notes.md"), Some(true), "{files}");
}

// How a live page is sent (as it came, or read as a template) hangs on two settings, `as_is` and `ends`. A release
// of either leaves every live page it does not write sent as before, and a wrap is not laid over a surface's own
// templates.

/// A page that means something else read as a template: sent as it came it shows its braces, read as one it shows 2.
const RAW: &[u8] = b"<h1>Shop</h1><p>{{ 1 + 1 }}</p>";
const TEMPLATE: &str = "<p>{{ 1 + 1 }}</p>";

fn pending(app: &Shared) -> i64 {
    ok(app, &builder(), "list_pending", json!({}))["total"].as_i64().unwrap()
}

fn said(app: &Shared) -> Value {
    ok(app, &builder(), "get_site_settings", json!({}))["as_is"]["value"].clone()
}

/// The setting that says a front end came as it was does not leave the live site while a page of that front end
/// stays live: its release taken back and that draft published alone, the live site would read the page as a
/// template and show what its braces work out to. It goes with the page's removal. The same for the 端 it is in.
#[tokio::test]
async fn the_as_is_setting_is_not_taken_off_while_a_wrapped_page_stays_live() {
    let app = common::app();
    wrap_as(&app, &builder(), "", &[("index.html", RAW)]);
    let first = publish(&app, &["setting:as_is"])["release_id"].as_i64().unwrap();
    publish(&app, &["file:index.html"]);
    let page = String::from_utf8_lossy(RAW).to_string();
    assert_eq!(get_with(&app, "/", None).await.2, page);
    undo(&app, first);
    let e = err(&app, &builder(), "publish", json!({ "targets": ["setting:as_is"], "note": "撤回" }));
    assert!(e.contains("file:index.html") && e.contains("setting:as_is") && e.contains("当模板来读"), "{e}");
    assert_eq!((status(&app, "/").await, get_with(&app, "/", None).await.2), (200, page.clone()), "still live as it came");
    // A release with no list is the same release.
    let e = err(&app, &builder(), "publish", json!({ "note": "撤回" }));
    assert!(e.contains("file:index.html"), "{e}");
    assert_eq!(get_with(&app, "/", None).await.2, page);
    // With the page's removal the setting goes.
    ok(&app, &builder(), "delete_site_file", json!({ "path": "index.html", "note": "删" }));
    publish(&app, &["setting:as_is", "file:index.html"]);
    assert_ne!(get_with(&app, "/", None).await.2, page, "the page is gone");
    assert!(said(&app).as_object().is_none_or(|o| o.is_empty()), "and the setting with it: {}", said(&app));
    // The same when its 端 goes: the 端's removal alone, or what was said of it alone, its pages still live, is
    // refused; with them both go.
    let (app, files) = shop_waiting();
    let mut all: Vec<&str> = files.iter().map(String::as_str).collect();
    all.push("setting:as_is");
    publish(&app, &all);
    let page = String::from_utf8_lossy(PAGE).to_string();
    assert_eq!(get_with(&app, "/shop/", None).await.2, page);
    ok(&app, &builder(), "delete_end", json!({ "name": "shop", "note": "删" }));
    for setting in ["setting:ends", "setting:as_is"] {
        let e = err(&app, &builder(), "publish", json!({ "targets": [setting], "note": "删" }));
        assert!(e.contains("file:shop/") && e.contains(setting), "{setting}: {e}");
        assert_eq!(get_with(&app, "/shop/", None).await.2, page, "still live as it came");
    }
    publish_all(&app);
    assert_eq!(status(&app, "/shop/").await, 404);
}

/// A wrap is not laid over a surface's own templates: sent as they came they would show their source. It is said
/// before anything is drafted, with the two ways on. With `replace` the templates go in the same release, and never
/// the setting without them; that release taken back (the two steps of the chat's take-back) puts them back, read
/// as templates again.
#[tokio::test]
async fn a_wrap_is_not_laid_over_templates_of_the_surface_s_own() {
    let app = common::app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "about.html", "content": TEMPLATE, "note": "写" }));
    publish_all(&app);
    assert!(get_with(&app, "/about", None).await.2.starts_with("<p>2</p>"));
    let zip = base64::engine::general_purpose::STANDARD.encode(zip_of(&[("index.html", PAGE)]));
    let e = err(&app, &builder(), "wrap_project", json!({ "end": "", "zip_base64": zip, "note": "包进来" }));
    assert!(e.contains("about.html") && e.contains("replace") && e.contains("新的端"), "{e}");
    assert_eq!(pending(&app), 0, "nothing was drafted");
    // With `replace` it comes in, and the template's removal is part of it.
    ok(&app, &builder(), "wrap_project", json!({ "end": "", "zip_base64": zip, "replace": true, "note": "包进来" }));
    let e = err(&app, &builder(), "publish", json!({ "targets": ["setting:as_is", "file:index.html"], "note": "发布" }));
    assert!(e.contains("file:about.html") && e.contains("setting:as_is") && e.contains("按模板读"), "{e}");
    assert!(get_with(&app, "/about", None).await.2.starts_with("<p>2</p>"), "still read as a template");
    let release = publish_all(&app)["release_id"].as_i64().unwrap();
    assert_eq!(get_with(&app, "/", None).await.2, String::from_utf8_lossy(PAGE));
    assert_eq!(status(&app, "/about").await, 404);
    // Taken back: what the undo puts back is published as it names it.
    let back = undo(&app, release)["publish_targets"].clone();
    ok(&app, &builder(), "publish", json!({ "targets": back, "note": "撤回" }));
    assert!(get_with(&app, "/about", None).await.2.starts_with("<p>2</p>"), "a template again");
    assert_ne!(get_with(&app, "/", None).await.2, String::from_utf8_lossy(PAGE), "the front end is gone");
    assert!(said(&app).as_object().is_none_or(|o| o.is_empty()), "{}", said(&app));
    // A second wrap over one wrapped before loses no template: nothing to ask.
    let app = common::app();
    wrap_as(&app, &builder(), "", &[("index.html", PAGE), ("old.html", PAGE)]);
    publish_all(&app);
    wrap_as(&app, &builder(), "", &[("index.html", PAGE)]);
}

/// What a wrap said of an 端 goes when the 端 does: one made later under the same name is read as templates.
#[tokio::test]
async fn an_end_deleted_takes_what_a_wrap_said_of_it() {
    let (app, _) = shop_waiting();
    publish_all(&app);
    assert!(said(&app).get("shop").is_some());
    ok(&app, &builder(), "delete_end", json!({ "name": "shop", "note": "删" }));
    publish_all(&app);
    assert!(said(&app).get("shop").is_none(), "{}", said(&app));
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/index.html", "content": TEMPLATE, "note": "写" }));
    publish_all(&app);
    assert!(get_with(&app, "/shop/", None).await.2.starts_with("<p>2</p>"));
}

/// A page that stays as it came but would belong to another front end is held too: with the site itself and an 端
/// both wrapped, the 端's removal alone would hand its pages to the site's front end, whose addresses are not theirs.
#[tokio::test]
async fn a_wrapped_page_is_not_handed_to_another_front_end_by_a_setting_alone() {
    let (app, _) = shop_waiting();
    wrap_as(&app, &builder(), "", &[("index.html", PAGE)]);
    publish_all(&app);
    ok(&app, &builder(), "delete_end", json!({ "name": "shop", "note": "删" }));
    let e = err(&app, &builder(), "publish", json!({ "targets": ["setting:ends"], "note": "删" }));
    assert!(e.contains("file:shop/") && e.contains("网站本身") && e.contains("setting:ends"), "{e}");
    assert_eq!(status(&app, "/shop/").await, 200);
    publish_all(&app);
    assert_eq!(status(&app, "/shop/").await, 404);
}

fn live_said(app: &Shared) -> Value {
    cms_harness::changes::setting(&app.conn(), cms_harness::site::AS_IS, false)
}

/// What a wrap said of an 端 that is gone can stay live: its removal went out in a release that left
/// `setting:as_is` waiting (one with a list; or one by an admin of that surface alone, who cannot publish the
/// setting). A template then written into an 端 made again under that name does not go live as it came: its
/// release is refused until it lists the setting, and with it the page is read as a template.
#[tokio::test]
async fn a_template_does_not_go_live_as_it_came_by_what_was_said_of_an_end_before_it() {
    let (app, files) = shop_waiting();
    publish_all(&app);
    ok(&app, &builder(), "delete_end", json!({ "name": "shop", "note": "删" }));
    let mut gone: Vec<&str> = files.iter().map(String::as_str).collect();
    gone.push("setting:ends");
    publish(&app, &gone);
    assert!(live_said(&app).get("shop").is_some(), "what was said of it is still live: {}", live_said(&app));
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/index.html", "content": TEMPLATE, "note": "写" }));
    let e = err(&app, &builder(), "publish", json!({ "targets": ["setting:ends", "file:shop/index.html"], "note": "发布" }));
    assert!(e.contains("file:shop/index.html") && e.contains("setting:as_is") && e.contains("原样发给访客"), "{e}");
    assert_eq!(status(&app, "/shop/").await, 404, "nothing went live");
    publish(&app, &["setting:ends", "setting:as_is", "file:shop/index.html"]);
    assert!(get_with(&app, "/shop/", None).await.2.starts_with("<p>2</p>"), "read as a template");
    assert!(live_said(&app).get("shop").is_none(), "{}", live_said(&app));
    // The same with no 端: a wrap of the site itself taken back, its page's removal published alone, a template
    // written in its place.
    let app = common::app();
    wrap_as(&app, &builder(), "", &[("index.html", RAW)]);
    let first = publish_all(&app)["release_id"].as_i64().unwrap();
    undo(&app, first);
    publish(&app, &["file:index.html"]);
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "content": TEMPLATE, "note": "写" }));
    let e = err(&app, &builder(), "publish", json!({ "targets": ["file:index.html"], "note": "发布" }));
    assert!(e.contains("file:index.html") && e.contains("setting:as_is") && e.contains("原样发给访客"), "{e}");
    publish(&app, &["file:index.html", "setting:as_is"]);
    assert!(get_with(&app, "/", None).await.2.starts_with("<p>2</p>"), "read as a template");
}

/// An 端 made, or given another title, beside a front end wrapped as it came turns no page: `setting:ends` goes
/// live alone. One laid over a folder of that front end would take its pages for templates: refused, in words
/// that say where the page would fall.
#[tokio::test]
async fn an_end_beside_a_wrapped_front_end_goes_live_alone_and_one_over_its_folder_does_not() {
    let app = common::app();
    wrap_as(&app, &builder(), "", &[("index.html", PAGE), ("blog/index.html", RAW)]);
    publish_all(&app);
    for title in ["会员中心", "俱乐部"] {
        ok(&app, &builder(), "set_end", json!({ "name": "club", "title": title, "note": "建" }));
        publish(&app, &["setting:ends"]);
    }
    assert_eq!(get_with(&app, "/", None).await.2, String::from_utf8_lossy(PAGE));
    ok(&app, &builder(), "set_end", json!({ "name": "blog", "title": "博客", "note": "建" }));
    let e = err(&app, &builder(), "publish", json!({ "targets": ["setting:ends"], "note": "建" }));
    assert!(e.contains("file:blog/index.html") && e.contains("端“blog”") && e.contains("当模板来读") && !e.contains('；'), "{e}");
    assert_eq!(get_with(&app, "/blog/", None).await.2, String::from_utf8_lossy(RAW), "still as it came");
}

/// With the take-back of a wrap waiting, a page it left (changed since) is still as it came, and stays so under
/// a second wrap: nothing to ask.
#[tokio::test]
async fn a_second_wrap_is_not_refused_for_a_page_the_take_back_of_the_first_left() {
    let app = common::app();
    wrap_as(&app, &builder(), "", &[("index.html", PAGE), ("a.html", PAGE)]);
    let first = publish_all(&app)["release_id"].as_i64().unwrap();
    ok(&app, &builder(), "write_site_file", json!({ "path": "a.html", "content": "<h1>A</h1>", "note": "改" }));
    publish_all(&app);
    undo(&app, first);
    assert_eq!(status(&app, "/a").await, 200);
    wrap_as(&app, &builder(), "", &[("index.html", PAGE)]);
}

/// An 端 wrapped and never published, deleted: nothing of `setting:as_is` is left waiting to say nothing.
#[tokio::test]
async fn an_end_wrapped_and_never_published_leaves_no_as_is_draft_when_it_is_deleted() {
    let (app, _) = shop_waiting();
    ok(&app, &builder(), "delete_end", json!({ "name": "shop", "note": "删" }));
    let waiting = ok(&app, &builder(), "list_pending", json!({})).to_string();
    assert!(!waiting.contains("setting:as_is"), "{waiting}");
}

/// Templates moved into a system that still says "as it came" of an 端 of that name (one it no longer has) are
/// read as templates there: what it said goes before they come in.
#[tokio::test]
async fn templates_moved_into_a_system_are_not_as_they_came_by_what_it_said_of_an_end_it_had() {
    let app = pooled_app();
    cms_harness::auth::create_admin(&app.ledger().conn(), "builder@test", "builder", Some("secret-pass")).unwrap();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/index.html", "content": TEMPLATE, "note": "写" }));
    publish_all(&app);
    assert!(get_with(&app, "/shop/", None).await.2.starts_with("<p>2</p>"));
    ok(&app, &builder(), "create_system", json!({ "name": "store", "title": "商店系统", "note": "建" }));
    app.system("store").unwrap().conn().execute("INSERT INTO options(key, published) VALUES ('as_is', '{\"shop\": {\"routes_itself\": false}}')", []).unwrap();
    ok(&app, &builder(), "move_end", json!({ "name": "shop", "to": "store", "confirm": "shop", "note": "拆出去" }));
    assert!(get_with(&app, "/shop/", None).await.2.starts_with("<p>2</p>"), "{}", get_with(&app, "/shop/", None).await.2);
}

/// With the take-back of a wrap waiting, a template written since is only a draft there: a second wrap would send
/// it as it came, so it is asked about as on any surface with templates of its own.
#[tokio::test]
async fn a_second_wrap_is_refused_for_a_template_drafted_beside_the_take_back_of_the_first() {
    let app = common::app();
    wrap_as(&app, &builder(), "", &[("index.html", PAGE)]);
    let first = publish_all(&app)["release_id"].as_i64().unwrap();
    undo(&app, first);
    ok(&app, &builder(), "write_site_file", json!({ "path": "about.html", "content": TEMPLATE, "note": "写" }));
    let waiting = pending(&app);
    let zip = base64::engine::general_purpose::STANDARD.encode(zip_of(&[("index.html", PAGE)]));
    let e = err(&app, &builder(), "wrap_project", json!({ "end": "", "zip_base64": zip, "note": "包进来" }));
    assert!(e.contains("about.html") && e.contains("replace"), "{e}");
    assert_eq!(pending(&app), waiting, "nothing was drafted");
}

/// The same for a template drafted over a page the first wrap left live: the row is live as it came, what waits on
/// it is a template, and the second wrap does not bring it.
#[tokio::test]
async fn a_second_wrap_is_refused_for_a_template_drafted_over_a_page_of_the_first() {
    let app = common::app();
    wrap_as(&app, &builder(), "", &[("index.html", PAGE), ("about.html", PAGE)]);
    let first = publish_all(&app)["release_id"].as_i64().unwrap();
    undo(&app, first);
    ok(&app, &builder(), "write_site_file", json!({ "path": "about.html", "content": TEMPLATE, "note": "写" }));
    let waiting = pending(&app);
    let zip = base64::engine::general_purpose::STANDARD.encode(zip_of(&[("index.html", PAGE)]));
    let e = err(&app, &builder(), "wrap_project", json!({ "end": "", "zip_base64": zip, "note": "包进来" }));
    assert!(e.contains("about.html") && e.contains("replace"), "{e}");
    assert_eq!(pending(&app), waiting, "nothing was drafted");
}

/// A template released without the setting that makes it one: the refusal says to drop that setting's draft only
/// where a take-back waits. A new 端 laid beside a wrapped site is no take-back: dropping `setting:ends` there would
/// drop the 端 and send the template as it came.
#[tokio::test]
async fn a_refused_template_is_told_to_drop_the_drafts_only_where_a_take_back_waits() {
    let app = common::app();
    wrap_as(&app, &builder(), "", &[("index.html", PAGE)]);
    let first = publish_all(&app)["release_id"].as_i64().unwrap();
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/x.html", "content": TEMPLATE, "note": "写" }));
    let e = err(&app, &builder(), "publish", json!({ "targets": ["file:shop/x.html"], "note": "写" }));
    assert!(e.contains("setting:ends") && e.contains("也列进 targets") && !e.contains("丢掉"), "{e}");
    publish(&app, &["file:shop/x.html", "setting:ends"]);
    assert!(get_with(&app, "/shop/x", None).await.2.starts_with("<p>2</p>"), "read as a template");
    // The wrap taken back, and a template written at the site itself: here dropping the draft is a way out.
    undo(&app, first);
    ok(&app, &builder(), "write_site_file", json!({ "path": "new.html", "content": TEMPLATE, "note": "写" }));
    let e = err(&app, &builder(), "publish", json!({ "targets": ["file:new.html"], "note": "写" }));
    assert!(e.contains("setting:as_is") && e.contains("丢掉 setting:as_is 的草稿"), "{e}");
}

/// A live page a release does not write, turned only because one of the two settings is left out: the refusal
/// asks for that setting and nothing else, and with it the release goes and the page is read as before.
#[tokio::test]
async fn a_live_page_turned_by_a_setting_left_out_asks_only_for_that_setting() {
    let (app, files) = shop_waiting();
    publish_all(&app);
    ok(&app, &builder(), "delete_end", json!({ "name": "shop", "note": "删" }));
    let mut gone: Vec<&str> = files.iter().map(String::as_str).collect();
    gone.push("setting:ends");
    publish(&app, &gone);
    // The folder is the site's own now: a template there goes live as one, what was said of the 端 still live.
    ok(&app, &builder(), "write_site_file", json!({ "path": "shop/x.html", "content": TEMPLATE, "note": "写" }));
    publish(&app, &["file:shop/x.html"]);
    assert!(get_with(&app, "/shop/x", None).await.2.starts_with("<p>2</p>"));
    ok(&app, &builder(), "set_end", json!({ "name": "shop", "title": "商店", "note": "建" }));
    let e = err(&app, &builder(), "publish", json!({ "targets": ["setting:ends"], "note": "建" }));
    assert!(e.contains("file:shop/x.html") && e.contains("setting:as_is") && e.contains("也列进 targets") && !e.contains("删除"), "{e}");
    publish(&app, &["setting:ends", "setting:as_is"]);
    assert!(get_with(&app, "/shop/x", None).await.2.starts_with("<p>2</p>"), "read as a template still");
}
