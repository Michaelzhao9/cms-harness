//! A database a newer version has written to: what this version cannot read is left exactly as it is, and
//! everything else goes on working.
mod common;
use cms_harness::changes;
use common::*;
use serde_json::json;

/// A definition as a later version might store it: a field type and a key this version does not know.
const FUTURE: &str = r#"{"name":"future","title":"未来","layout":"grid","fields":[{"name":"m","title":"矩阵","type":"matrix"}]}"#;

fn stored(app: &cms_harness::Shared) -> String {
    app.conn().query_row("SELECT published FROM collections WHERE name = 'future'", [], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn an_unread_definition_stops_nothing_and_is_not_touched() {
    let app = app();
    news(&app);
    ok(&app, &builder(), "update_collection", json!({ "name": "news", "public_read": true, "note": "公开" }));
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "开业", "slug": "open" } }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "index.html", "note": "首页",
        "content": "{% for n in collection('news') %}[{{ n.title }}]{% endfor %}" }));
    publish_all(&app);
    app.conn().execute("INSERT INTO collections(name, published) VALUES ('future', ?1)", [FUTURE]).unwrap();

    // What the server does as it starts.
    changes::sync_all_indexes(&app.conn()).unwrap();
    let names: Vec<String> = changes::live_defs(&app.conn()).unwrap().into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["news"]);
    let unread = changes::unread_defs(&app.conn()).unwrap();
    assert_eq!(unread.len(), 1);
    assert_eq!(unread[0].0, "future");

    // The site still answers, and other work still publishes.
    assert!(get_text(&app, "/").await.contains("[开业]"));
    ok(&app, &builder(), "create_collection", json!({ "name": "notes", "title": "便签", "note": "建便签",
        "fields": [{ "name": "text", "title": "内容", "type": "text" }] }));
    ok(&app, &builder(), "create_record", json!({ "collection": "news", "note": "n", "data": { "title": "二", "slug": "two" } }));
    publish_all(&app);
    assert!(get_text(&app, "/").await.contains("[二]"));

    // Asking for it by name says why, in words a person can act on.
    let e = err(&app, &builder(), "query_records", json!({ "collection": "future" }));
    assert!(e.contains("读不懂"), "{e}");

    // And it is byte for byte what the newer version stored.
    assert_eq!(stored(&app), FUTURE);
}
