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
    let (status, headers, body) = post_form(&app, "/admin/d/products/1", Some(&s), &[("seen", &mark), ("v.price", "700")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location(&headers), "/admin/d/products/1?saved=1");
    assert_eq!(price(&app, 1).as_f64(), Some(700.0));
    // A form opened before that change is not saved over it.
    let (status, _, _) = post_form(&app, "/admin/d/products/1", Some(&s), &[("seen", &mark), ("v.price", "1")]).await;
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
    let (status, _, body) = post_form(&app, "/admin/d/products/1", Some(&e), &[("seen", &seen(&page)), ("v.name", "编辑改的")]).await;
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
