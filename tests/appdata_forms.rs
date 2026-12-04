//! Forms over a system's own tables: `_server/forms.json` says which tables the back office shows and how; rows
//! are listed, added, changed and deleted there and by the `app_rows` tool, live at once, each change kept in the
//! row's history and taken back with one click.
mod common;
use axum::http::{header, StatusCode};
use cms_harness::auth::{self, Actor, Scope};
use common::*;
use serde_json::{json, Value};

const FORMS: &str = r#"[
  {"table": "products", "title": "产品", "title_column": "name", "order": "id desc", "fields": [
    {"column": "name", "label": "名称", "kind": "text"},
    {"column": "kind", "label": "种类", "kind": "choice", "options": ["鼓", "镲"]},
    {"column": "price", "label": "价格", "kind": "money"},
    {"column": "on_sale", "label": "在售", "kind": "yes_no"},
    {"column": "maker", "label": "厂家", "kind": "link", "to": "makers"}
  ]},
  {"table": "makers", "title": "厂家", "title_column": "name", "fields": [{"column": "name", "label": "名字", "kind": "text"}]}
]"#;

/// Two tables, `products` with a column no form shows (`secret`), and the forms over them, published; one maker.
fn back_end(app: &cms_harness::Shared, system: &str) {
    let b = builder();
    ok(app, &b, "write_site_file", json!({ "system": system, "path": "_server/migrations/001-shop.sql", "note": "t", "content":
        "CREATE TABLE makers(id INTEGER PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE products(id INTEGER PRIMARY KEY, name TEXT NOT NULL, kind TEXT, price REAL, on_sale INTEGER NOT NULL DEFAULT 0, maker INTEGER, secret TEXT);" }));
    ok(app, &b, "write_site_file", json!({ "system": system, "path": "_server/forms.json", "content": FORMS, "note": "t" }));
    ok(app, &b, "publish", json!({ "system": system, "note": "发布" }));
    ok(app, &b, "app_rows", json!({ "system": system, "table": "makers", "action": "add", "values": { "name": "星河" } }));
}

fn price(app: &cms_harness::Shared, id: i64) -> Value {
    cms_harness::tools::call(app, &builder(), "app_rows", json!({ "table": "products", "action": "get", "key": id })).map(|r| r["price"].clone()).unwrap_or(Value::Null)
}

/// The `seen` mark of the form on a row's page.
fn seen(page: &str) -> String {
    let at = page.find("name=\"seen\" value=\"").unwrap_or_else(|| panic!("no seen: {page}")) + "name=\"seen\" value=\"".len();
    page[at..at + page[at..].find('"').unwrap()].to_string()
}

fn location(headers: &axum::http::HeaderMap) -> String {
    headers[header::LOCATION].to_str().unwrap().to_string()
}

#[tokio::test]
async fn a_table_is_listed_added_to_changed_deleted_and_undone_through_the_pages() {
    let app = app();
    back_end(&app, "site");
    let s = admin_session(&app, "builder").await;
    // In the sidebar, by its plain name.
    let (_, _, home) = get_with(&app, "/admin/settings", Some(&s.0)).await;
    assert!(home.contains("href=\"/admin/d/products\"") && home.contains("产品"), "{home}");

    let (status, headers, body) = post_form(&app, "/admin/d/products", Some(&s), &[("v.name", "卡洪鼓"), ("v.kind", "鼓"), ("v.price", "680"), ("v.on_sale", "0"), ("v.on_sale", "1"), ("v.maker", "1")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location(&headers), "/admin/d/products/1?saved=1");
    let made = ok(&app, &builder(), "app_rows", json!({ "table": "products", "action": "get", "key": 1 }));
    assert_eq!((made["price"].as_f64(), made["on_sale"].as_i64(), made["maker"].as_i64()), (Some(680.0), Some(1), Some(1)), "{made}");
    ok(&app, &builder(), "app_rows", json!({ "table": "products", "action": "change", "key": 1, "values": { "secret": "机密值" } }));

    // The list: its fields in words, the link by the other table's name, a column no form names nowhere.
    let (status, _, list) = get_with(&app, "/admin/d/products", Some(&s.0)).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert!(list.contains("卡洪鼓") && list.contains("680.00") && list.contains("星河") && list.contains("是"), "{list}");
    assert!(!list.contains("机密值") && !list.contains("secret"), "{list}");
    assert!(get_with(&app, "/admin/d/products?q=%E5%8D%A1%E6%B4%AA", Some(&s.0)).await.2.contains("卡洪鼓"));
    assert!(!get_with(&app, "/admin/d/products?q=zzz", Some(&s.0)).await.2.contains("卡洪鼓"));
    assert!(!get_with(&app, "/admin/d/products?f_kind=%E9%95%B2", Some(&s.0)).await.2.contains("卡洪鼓"));
    assert!(get_with(&app, "/admin/d/products?f_on_sale=1&sort=price&dir=desc", Some(&s.0)).await.2.contains("卡洪鼓"));
    // A table no form shows is no page.
    assert_eq!(get_with(&app, "/admin/d/_hc_migrations", Some(&s.0)).await.0, StatusCode::NOT_FOUND);

    // Changed, live at once.
    let (_, _, page) = get_with(&app, "/admin/d/products/1", Some(&s.0)).await;
    assert!(!page.contains("机密值") && !page.contains("v.secret"), "{page}");
    let mark = seen(&page);
    let (status, headers, body) = post_form(&app, "/admin/d/products/1", Some(&s), &[("seen", &mark), ("changed", r#"["v.price"]"#), ("v.price", "700")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location(&headers), "/admin/d/products/1?saved=1");
    assert_eq!(price(&app, 1).as_f64(), Some(700.0));
    // A form opened before that change is not saved over it.
    let (status, _, _) = post_form(&app, "/admin/d/products/1", Some(&s), &[("seen", &mark), ("changed", r#"["v.price"]"#), ("v.price", "1")]).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(price(&app, 1).as_f64(), Some(700.0));

    // Its history, and one click takes the change back.
    let history = ok(&app, &builder(), "app_rows", json!({ "table": "products", "action": "history", "key": 1 }));
    let last = &history[0];
    assert_eq!((last["what"].as_str(), last["actor"].as_str(), last["before"]["price"].as_f64(), last["after"]["price"].as_f64()), (Some("change"), Some("builder@test"), Some(680.0), Some(700.0)), "{history}");
    let (_, _, page) = get_with(&app, "/admin/d/products/1", Some(&s.0)).await;
    let undo = format!("/admin/d/products/1/undo/{}", last["id"]);
    assert!(page.contains("改了这一行") && page.contains(&undo), "{page}");
    let (status, _, body) = post_form(&app, &undo, Some(&s), &[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(price(&app, 1).as_f64(), Some(680.0));
    let (status, _, page) = post_form(&app, &undo, Some(&s), &[]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(page.contains("已经撤销过了"), "{page}");

    // Deleted, and brought back from where the admin lands.
    let (status, headers, _) = post_form(&app, "/admin/d/products/1/delete", Some(&s), &[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let to = location(&headers);
    assert!(to.starts_with("/admin/d/products?deleted=1&change="), "{to}");
    assert!(err(&app, &builder(), "app_rows", json!({ "table": "products", "action": "get", "key": 1 })).contains("没有编号是 1"));
    let (_, _, landed) = get_with(&app, &to, Some(&s.0)).await;
    let back = format!("/admin/d/products/1/undo/{}", to.rsplit('=').next().unwrap());
    assert!(landed.contains(&back), "{landed}");
    assert_eq!(post_form(&app, &back, Some(&s), &[]).await.0, StatusCode::SEE_OTHER);
    assert_eq!(price(&app, 1).as_f64(), Some(680.0), "back whole");
    assert_eq!(ok(&app, &builder(), "app_rows", json!({ "table": "products", "action": "get", "key": 1 }))["secret"], "机密值");

    // An editor changes rows, but not how the back office shows them.
    let e = admin_session(&app, "editor").await;
    let (_, _, page) = get_with(&app, "/admin/d/products/1", Some(&e.0)).await;
    let (status, _, body) = post_form(&app, "/admin/d/products/1", Some(&e), &[("seen", &seen(&page)), ("changed", r#"["v.name"]"#), ("v.name", "编辑改的")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(ok(&app, &builder(), "app_rows", json!({ "table": "products", "action": "get", "key": 1 }))["name"], "编辑改的");
    assert!(err(&app, &editor(), "write_site_file", json!({ "path": "_server/forms.json", "content": "[]", "note": "t" })).contains("权限"));
}

#[tokio::test]
async fn the_tool_changes_rows_through_the_same_history() {
    let app = app();
    back_end(&app, "site");
    let b = builder();
    let made = ok(&app, &b, "app_rows", json!({ "table": "products", "action": "add", "values": { "name": "吊镲", "kind": "镲", "price": 120 } }));
    let id = made["key"].as_i64().unwrap();
    ok(&app, &b, "app_rows", json!({ "table": "products", "action": "add", "values": { "name": "军鼓", "kind": "鼓", "price": 300 } }));
    let found = ok(&app, &b, "app_rows", json!({ "table": "products", "search": "镲" }));
    assert_eq!((found["total"].as_i64(), found["items"][0]["row"]["name"].as_str()), (Some(1), Some("吊镲")), "{found}");
    let found = ok(&app, &b, "app_rows", json!({ "table": "products", "filter": { "kind": "鼓" }, "order": "price desc", "limit": 1 }));
    assert_eq!(found["items"][0]["row"]["name"], "军鼓", "{found}");
    ok(&app, &b, "app_rows", json!({ "table": "products", "action": "change", "key": id, "values": { "price": 150 } }));
    ok(&app, &b, "app_rows", json!({ "table": "products", "action": "delete", "key": id }));
    let history = ok(&app, &b, "app_rows", json!({ "table": "products", "action": "history", "key": id }));
    let whats: Vec<&str> = history.as_array().unwrap().iter().map(|h| h["what"].as_str().unwrap()).collect();
    assert_eq!(whats, ["delete", "change", "add"]);
    // Taking back the change while the row is deleted is refused: it was changed since.
    assert!(err(&app, &b, "app_rows", json!({ "table": "products", "action": "undo", "change_id": history[1]["id"] })).contains("又被改过"));
    ok(&app, &b, "app_rows", json!({ "table": "products", "action": "undo", "change_id": history[0]["id"] }));
    assert_eq!(price(&app, id).as_f64(), Some(150.0));
    assert!(err(&app, &b, "app_rows", json!({ "table": "products", "action": "change", "key": id, "values": { "nope": 1 } })).contains("没有“nope”这一列"));
    assert!(err(&app, &b, "app_rows", json!({ "table": "_hc_migrations" })).contains("没有叫"));
    // A key that may only read is refused every change, by the API as by a call.
    let reader_key = key(&app, &[Scope::Read]);
    let (status, _) = post_json(&app, "/api/v1/tools/app_rows", Some(&reader_key), json!({ "table": "products", "action": "add", "values": { "name": "偷加的" } })).await;
    assert!(!status.is_success(), "{status}");
    assert!(err(&app, &reader(), "app_rows", json!({ "table": "products", "action": "delete", "key": id })).contains("权限"));
    assert_eq!(ok(&app, &b, "app_rows", json!({ "table": "products" }))["total"], 2);
    // A forms file that does not read is not written.
    assert!(err(&app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": r#"[{"table": "products", "fields": [{"column": "kind", "kind": "choice"}]}]"#, "note": "t" })).contains("options"));
}

#[tokio::test]
async fn an_admin_of_another_system_finds_no_such_page() {
    let app = app();
    back_end(&app, "site");
    admin_session(&app, "builder").await;
    ok(&app, &builder(), "create_system", json!({ "name": "b", "title": "系统乙", "note": "x" }));
    ok(&app, &builder(), "set_end", json!({ "system": "b", "name": "bend", "title": "乙端", "note": "x" }));
    auth::create_admin(&app.ledger().conn(), "lead@test", "builder", Some("secret-pass")).unwrap();
    let id: i64 = app.ledger().conn().query_row("SELECT id FROM admins WHERE email = 'lead@test'", [], |r| r.get(0)).unwrap();
    auth::set_ends(&app.ledger().conn(), id, Some(&["bend".to_string()])).unwrap();
    let (status, headers, body) = post_form(&app, "/admin/login", None, &[("email", "lead@test"), ("password", "secret-pass")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    for path in ["/admin/d/products?system=site", "/admin/d/products", "/admin/d/products/1"] {
        assert_eq!(get_with(&app, path, Some(&cookie)).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    let (_, _, page) = get_with(&app, "/admin/settings", Some(&cookie)).await;
    assert!(!page.contains("/admin/d/"), "{page}");
    let lead = Actor { name: "lead@test".into(), scopes: vec![Scope::Read, Scope::Write, Scope::Structure, Scope::Publish], admin: true, ends: Some(vec!["bend".into()]) };
    assert!(err(&app, &lead, "app_rows", json!({ "system": "site", "table": "makers" })).contains("没有叫“site”的系统"));
    // Their own system's data is theirs.
    back_end(&app, "b");
    assert_eq!(ok(&app, &lead, "app_rows", json!({ "table": "makers" }))["total"], 1);
    assert_eq!(get_with(&app, "/admin/d/makers", Some(&cookie)).await.0, StatusCode::OK);
}

// ---- many rows at once ----

fn stocked(app: &cms_harness::Shared) {
    back_end(app, "site");
    for (name, kind, price, on_sale) in [("卡洪鼓", "鼓", 680.0, 1), ("军鼓", "鼓", 1200.0, 1), ("吊镲", "镲", 320.0, 0), ("踩镲", "镲", 450.0, 1)] {
        ok(app, &builder(), "app_rows", json!({ "table": "products", "action": "add", "values": { "name": name, "kind": kind, "price": price, "on_sale": on_sale } }));
    }
}

fn prices(app: &cms_harness::Shared) -> Vec<(String, f64)> {
    let all = ok(app, &builder(), "app_rows", json!({ "table": "products", "order": "id asc", "limit": 200 }));
    all["items"].as_array().unwrap().iter().map(|i| (i["row"]["name"].as_str().unwrap().to_string(), i["row"]["price"].as_f64().unwrap())).collect()
}

#[test]
fn many_rows_are_changed_or_deleted_at_once_each_kept_and_taken_back() {
    let app = app();
    stocked(&app);
    let b = builder();
    let rows = |args: Value| ok(&app, &b, "app_rows", args);
    // The same value for every row picked, and a column worked out from the row itself.
    let done = rows(json!({ "table": "products", "action": "change_many", "filter": { "kind": "鼓" }, "values": { "on_sale": 0 }, "compute": { "price": "round(price * 0.9, 2)" } }));
    assert_eq!((done["changed"].as_i64(), done["history"].as_array().map(Vec::len)), (Some(2), Some(2)), "{done}");
    assert_eq!(prices(&app), [("卡洪鼓".into(), 612.0), ("军鼓".into(), 1080.0), ("吊镲".into(), 320.0), ("踩镲".into(), 450.0)]);
    // Each row has it in its own history, as if changed by hand.
    let history = rows(json!({ "table": "products", "action": "history", "key": 1 }));
    assert_eq!((history[0]["before"]["price"].as_f64(), history[0]["after"]["price"].as_f64()), (Some(680.0), Some(612.0)), "{history}");
    // Taken back together.
    let back = rows(json!({ "table": "products", "action": "undo", "change_ids": done["history"] }));
    assert_eq!((back["undone"].as_array().map(Vec::len), back["left"].as_array().map(Vec::len)), (Some(2), Some(0)), "{back}");
    assert_eq!(prices(&app)[0].1, 680.0);
    // A row the change leaves as it was gets no entry.
    let same = rows(json!({ "table": "products", "action": "change_many", "filter": { "kind": "镲" }, "values": { "kind": "镲" } }));
    assert_eq!((same["changed"].as_i64(), same["picked"].as_i64()), (Some(0), Some(2)), "{same}");

    // Which rows must be said; the whole table only when asked for outright.
    let e = err(&app, &b, "app_rows", json!({ "table": "products", "action": "delete_many" }));
    assert!(e.contains("all: true") && prices(&app).len() == 4, "{e}");
    // All of them or none: a value one row cannot take undoes the rows before it.
    let e = err(&app, &b, "app_rows", json!({ "table": "products", "action": "change_many", "all": true, "compute": { "name": "CASE WHEN id < 3 THEN name || '!' ELSE NULL END" } }));
    assert!(e.contains("没有改成"), "{e}");
    assert_eq!(prices(&app)[0].0, "卡洪鼓", "the first rows were put back");
    // An expression is one expression: nothing that ends it and starts a statement, no other column that is not there.
    // Nor one that reads the harness's own tables.
    for bad in [json!({ "price": "0; DROP TABLE products" }), json!({ "price": "0 -- x" }), json!({ "nothing": "1" }), json!({ "price": "(SELECT count(*) FROM _hc_history)" })] {
        assert!(cms_harness::tools::call(&app, &b, "app_rows", json!({ "table": "products", "action": "change_many", "all": true, "compute": bad })).is_err());
    }
    assert_eq!(prices(&app).len(), 4);

    // Deleted together, and brought back together.
    let gone = rows(json!({ "table": "products", "action": "delete_many", "search": "镲" }));
    assert_eq!(gone["deleted"].as_i64(), Some(2), "{gone}");
    assert_eq!(prices(&app).len(), 2);
    rows(json!({ "table": "products", "action": "undo", "change_ids": gone["history"] }));
    assert_eq!(prices(&app).len(), 4);
    // More than a thousand at once is done in parts, and said so.
    {
        let sys = app.site();
        let conn = sys.conn();
        let held = sys.app(&conn).unwrap();
        held.as_ref().unwrap().execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1100) INSERT INTO products(name, kind) SELECT 'x' || i, '批量' FROM n;").unwrap();
    }
    let e = err(&app, &b, "app_rows", json!({ "table": "products", "action": "delete_many", "filter": { "kind": "批量" } }));
    assert!(e.contains("1100") && e.contains("1000"), "{e}");
}

// ---- what a form may say ----

#[tokio::test]
async fn a_form_says_which_columns_the_list_shows_and_which_fields_are_read_only_or_required() {
    let app = app();
    stocked(&app);
    let b = builder();
    let forms = r#"[{"table": "products", "title": "产品", "title_column": "name", "list": ["price", "name", "secret"], "fields": [
      {"column": "name", "label": "名称", "kind": "text", "required": true},
      {"column": "price", "label": "价格", "kind": "money"},
      {"column": "kind", "label": "种类", "kind": "choice", "options": ["鼓", "镲"]},
      {"column": "secret", "label": "系统备注", "kind": "long_text", "readonly": true}
    ]}]"#;
    ok(&app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": forms, "note": "t" }));
    publish_all(&app);
    ok(&app, &b, "app_rows", json!({ "table": "products", "action": "change", "key": 1, "values": { "secret": "由系统写的" } }));
    let s = admin_session(&app, "builder").await;
    // The list shows the columns the form names, in its order.
    let (_, _, page) = get_with(&app, "/admin/d/products", Some(&s.0)).await;
    let heads: Vec<usize> = ["价格", "名称", "系统备注"].iter().map(|h| page.find(&format!(">{h}<")).unwrap_or_else(|| panic!("{h} is no column: {page}"))).collect();
    assert!(heads[0] < heads[1] && heads[1] < heads[2] && !page.contains(">种类</a>"), "in the order said, and nothing else");
    // A read-only field is shown and cannot be typed into, whatever a form sends for it.
    let (_, _, row) = get_with(&app, "/admin/d/products/1", Some(&s.0)).await;
    assert!(row.contains("由系统写的") && !row.contains("name=\"v.secret\""), "shown, with no input");
    let (status, _, body) = post_form(&app, "/admin/d/products/1", Some(&s), &[("seen", &seen(&row)), ("changed", r#"["v.name", "v.price", "v.secret"]"#), ("v.name", "卡洪鼓"), ("v.price", "700"), ("v.secret", "手改的")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    let now = ok(&app, &b, "app_rows", json!({ "table": "products", "action": "get", "key": 1 }));
    assert_eq!((now["price"].as_f64(), now["secret"].as_str()), (Some(700.0), Some("由系统写的")), "{now}");
    // A required field left empty is said, and nothing is saved.
    let (_, _, row) = get_with(&app, "/admin/d/products/1", Some(&s.0)).await;
    let (status, _, body) = post_form(&app, "/admin/d/products/1", Some(&s), &[("seen", &seen(&row)), ("changed", r#"["v.name", "v.price"]"#), ("v.name", ""), ("v.price", "1")]).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("要填"), "{status} {body}");
    assert_eq!(price(&app, 1), json!(700.0));

    // What the back office does not know is refused when written, never passed over in silence.
    for (bad, said) in [
        (r#"[{"table": "products", "filters": ["kind"], "fields": []}]"#, "filters"),
        (r#"[{"table": "products", "fields": [{"column": "name", "hidden": true}]}]"#, "hidden"),
        (r#"[{"table": "products", "list": ["nothing"], "fields": [{"column": "name"}]}]"#, "list"),
        (r#"[{"table": "products", "fields": [{"column": "name", "readonly": "yes"}]}]"#, "readonly"),
    ] {
        let e = err(&app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": bad, "note": "t" }));
        assert!(e.contains(said), "{bad}: {e}");
    }
    // A file that went live before its keys were checked goes on showing its tables: what it says beyond what the
    // back office knows is passed over there, as it always was.
    let old = r#"[{"table": "products", "title": "产品", "filters": ["kind"], "fields": [{"column": "name", "label": "名称", "kind": "text", "hidden": false}]}]"#;
    app.conn().execute("UPDATE site_files SET published = ?1, draft = NULL WHERE path = '_server/forms.json'", [serde_json::to_string(old).unwrap()]).unwrap();
    let (status, _, page) = get_with(&app, "/admin/d/products", Some(&s.0)).await;
    assert!(status == StatusCode::OK && page.contains("名称"), "{status}");
}

#[tokio::test]
async fn a_yes_no_nobody_set_can_be_set_to_no_and_a_value_with_no_option_is_shown_as_it_is() {
    let app = app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-things.sql", "note": "t", "content": "CREATE TABLE things(id INTEGER PRIMARY KEY, name TEXT NOT NULL, kind TEXT, checked INTEGER);" }));
    let forms = |options: &str| {
        format!(
            r#"[{{"table": "things", "title": "东西", "title_column": "name", "fields": [
              {{"column": "name", "label": "名称", "kind": "text"}},
              {{"column": "kind", "label": "种类", "kind": "choice", "options": {options}}},
              {{"column": "checked", "label": "查过", "kind": "yes_no"}}
            ]}}]"#
        )
    };
    ok(&app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": forms(r#"["鼓", "镲"]"#), "note": "t" }));
    ok(&app, &b, "publish", json!({ "note": "发布" }));
    // A row as a function would leave it: its yes/no never set. Then the form loses the option the row has.
    ok(&app, &b, "app_rows", json!({ "table": "things", "action": "add", "values": { "name": "军鼓", "kind": "鼓" } }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": forms(r#"["镲", "锣"]"#), "note": "t" }));
    ok(&app, &b, "publish", json!({ "note": "发布" }));
    let get = || ok(&app, &b, "app_rows", json!({ "table": "things", "action": "get", "key": 1 }));
    assert_eq!((get()["kind"].as_str(), get()["checked"].is_null()), (Some("鼓"), true), "{}", get());

    let s = admin_session(&app, "builder").await;
    let (_, _, page) = get_with(&app, "/admin/d/things/1", Some(&s.0)).await;
    // The value the select has no option for is there, chosen, and said to be outside the options: not 未选.
    assert!(page.contains("<option value=\"鼓\" selected>鼓（不在选项里）</option>"), "the row's own value is shown: {page}");
    // Neither yes nor no: a list of three, no box that reads as 否.
    assert!(page.contains("<select class=\"in\" id=\"f-checked\" name=\"v.checked\">") && page.contains("<option value=\"0\">否</option>") && !page.contains("type=\"checkbox\" id=\"f-checked\""), "three ways, not a box: {page}");
    // 否 chosen is a change, and is written; the select left alone is not.
    let (status, _, body) = post_form(&app, "/admin/d/things/1", Some(&s), &[("seen", &seen(&page)), ("changed", r#"["v.checked"]"#), ("v.name", "军鼓"), ("v.kind", "鼓"), ("v.checked", "0")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!((get()["kind"].as_str(), get()["checked"].as_i64()), (Some("鼓"), Some(0)), "{}", get());
    // Set, it is a box again; and a new row's is a box from the start.
    let (_, _, page) = get_with(&app, "/admin/d/things/1", Some(&s.0)).await;
    assert!(page.contains("type=\"checkbox\" id=\"f-checked\"") && !page.contains("未设置"), "{page}");
    let (_, _, new) = get_with(&app, "/admin/d/things?new=1", Some(&s.0)).await;
    assert!(new.contains("type=\"checkbox\" id=\"f-checked\"") && !new.contains("（不在选项里）"), "{new}");
}
