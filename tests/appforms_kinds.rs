//! The back office's forms over a system's own tables, the same on every kind of database: SQLite always, and each
//! server the environment names a test database for (`HC_TEST_PG_URL`, `HC_TEST_MYSQL_URL`), emptied first. The
//! tests take turns: the system's address is the process's environment.
//!
//! `HC_TEST_MILLION=1` also runs the list of a table of a million rows on each.
mod common;
use cms_harness::owndb;
use common::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Kind {
    name: &'static str,
    /// None: the system's own `app.db`.
    url: Option<String>,
    reset: &'static str,
    /// `products` (a key the database numbers, a column of bytes, one it works out), `pairs` (a key of two
    /// columns), `loose` (no key); one row with bytes in `products`, two in `loose`.
    tables: &'static str,
    /// `big`: a million rows, an index on `n`.
    big: &'static str,
    /// `products.doubled` is worked out by the database itself; on a Postgres older than 12, which has no such
    /// columns, a trigger fills it and it is a column like the others.
    computed: bool,
}

const DIGITS: &str = "CREATE TABLE digits(i INTEGER); INSERT INTO digits VALUES (0), (1), (2), (3), (4), (5), (6), (7), (8), (9);";

fn kinds() -> Vec<Kind> {
    let mut out = vec![Kind {
        name: "SQLite",
        url: None,
        reset: "",
        tables: r"CREATE TABLE products(id INTEGER PRIMARY KEY, name TEXT NOT NULL, kind TEXT, price NUMERIC, on_sale BOOLEAN NOT NULL DEFAULT 0, at TIMESTAMP, info JSON, pic BLOB,
                    doubled NUMERIC GENERATED ALWAYS AS (price * 2) VIRTUAL);
                  CREATE INDEX products_price ON products(price);
                  CREATE TABLE pairs(a INTEGER NOT NULL, b TEXT NOT NULL, note TEXT, PRIMARY KEY(a, b));
                  CREATE TABLE loose(name TEXT, n INTEGER);
                  INSERT INTO products(name, pic) VALUES ('带图的', X'010203');
                  INSERT INTO loose VALUES ('甲', 1), ('乙', 2);",
        big: "CREATE TABLE big(id INTEGER PRIMARY KEY, n INTEGER NOT NULL, label TEXT);",
        computed: true,
    }];
    if let Ok(url) = std::env::var("HC_TEST_PG_URL") {
        let (v, _) = owndb::connect(&url, "site").unwrap().run("SELECT current_setting('server_version_num')::int AS v", &[], owndb::Want::One).unwrap();
        let computed = v[0]["v"].as_i64().unwrap() >= 120_000;
        let (reset, doubled) = if computed {
            ("DROP SCHEMA public CASCADE; CREATE SCHEMA public;", "doubled NUMERIC GENERATED ALWAYS AS (price * 2) STORED);")
        } else {
            (
                "DROP SCHEMA public CASCADE; CREATE SCHEMA public; CREATE FUNCTION doubling() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.doubled := NEW.price * 2; RETURN NEW; END $$;",
                "doubled NUMERIC); CREATE TRIGGER doubling BEFORE INSERT OR UPDATE ON products FOR EACH ROW EXECUTE PROCEDURE doubling();",
            )
        };
        let tables = format!(
            r"CREATE TABLE products(id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name TEXT NOT NULL, kind TEXT, price NUMERIC(10,2), on_sale BOOLEAN NOT NULL DEFAULT false,
                at TIMESTAMPTZ, info JSONB, pic BYTEA, {doubled}
              CREATE INDEX products_price ON products(price);
              CREATE TABLE pairs(a INTEGER NOT NULL, b TEXT NOT NULL, note TEXT, PRIMARY KEY(a, b));
              CREATE TABLE loose(name TEXT, n INTEGER);
              INSERT INTO products(name, pic) VALUES ('带图的', '\x010203');
              INSERT INTO loose VALUES ('甲', 1), ('乙', 2);"
        );
        out.push(Kind {
            name: "Postgres",
            url: Some(url),
            reset,
            tables: Box::leak(tables.into_boxed_str()),
            big: "CREATE TABLE big(id BIGINT PRIMARY KEY, n INTEGER NOT NULL, label TEXT);",
            computed,
        });
    }
    if let Ok(url) = std::env::var("HC_TEST_MYSQL_URL") {
        out.push(Kind {
            name: "MySQL",
            url: Some(url),
            reset: "DROP TABLE IF EXISTS products, pairs, loose, ghost, big, digits, odd, kept, _hc_migrations, _hc_history, _hc_commits",
            tables: r"CREATE TABLE products(id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(100) NOT NULL, kind VARCHAR(20), price DECIMAL(10,2), on_sale BOOLEAN NOT NULL DEFAULT 0,
                        at DATETIME, info JSON, pic BLOB, doubled DECIMAL(12,2) AS (price * 2) STORED, KEY products_price(price)) DEFAULT CHARSET=utf8mb4;
                      CREATE TABLE pairs(a INT NOT NULL, b VARCHAR(20) NOT NULL, note TEXT, PRIMARY KEY(a, b)) DEFAULT CHARSET=utf8mb4;
                      CREATE TABLE loose(name VARCHAR(20), n INT) DEFAULT CHARSET=utf8mb4;
                      INSERT INTO products(name, pic) VALUES ('带图的', X'010203');
                      INSERT INTO loose VALUES ('甲', 1), ('乙', 2);",
            big: "CREATE TABLE big(id INT PRIMARY KEY, n INT NOT NULL, label VARCHAR(20)) DEFAULT CHARSET=utf8mb4;",
            computed: true,
        });
    }
    out
}

const FORMS: &str = r#"[
  {"table": "products", "title": "产品", "title_column": "name", "order": "id desc", "fields": [
    {"column": "name", "label": "名称", "kind": "text"},
    {"column": "kind", "label": "种类", "kind": "choice", "options": ["鼓", "镲"]},
    {"column": "price", "label": "价格", "kind": "money"},
    {"column": "on_sale", "label": "在售", "kind": "yes_no"},
    {"column": "at", "label": "上架", "kind": "datetime"},
    {"column": "pic", "label": "图", "kind": "text"},
    {"column": "doubled", "label": "两倍", "kind": "number"}
  ]},
  {"table": "pairs", "title": "成对", "fields": [{"column": "a", "kind": "number"}, {"column": "b", "kind": "text"}, {"column": "note", "kind": "text"}]},
  {"table": "loose", "title": "没有主键", "fields": [{"column": "name", "kind": "text"}, {"column": "n", "kind": "number"}]}
]"#;

/// Points the system's own database at `kind`'s, emptied.
fn point(kind: &Kind) {
    match &kind.url {
        Some(url) => {
            std::env::set_var("HC_SYSTEM_DB_SITE", url);
            owndb::connect(url, "site").unwrap().batch(kind.reset).unwrap();
        }
        None => std::env::remove_var("HC_SYSTEM_DB_SITE"),
    }
}

/// A fresh app on `kind`, with its tables and the forms over them published.
fn on(kind: &Kind) -> cms_harness::Shared {
    point(kind);
    let app = pooled_app();
    let b = builder();
    ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-shop.sql", "content": kind.tables, "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": FORMS, "note": "t" }));
    publish_all(&app);
    app
}

fn rows(app: &cms_harness::Shared, args: Value) -> Value {
    ok(app, &builder(), "app_rows", args)
}

fn refused(app: &cms_harness::Shared, args: Value) -> String {
    err(app, &builder(), "app_rows", args)
}

/// A number as any kind hands it back: JSON, or the text of a `NUMERIC`/`DECIMAL`.
fn num(v: &Value) -> f64 {
    v.as_f64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(f64::NAN)
}

fn names(list: &Value) -> Vec<&str> {
    list["items"].as_array().unwrap().iter().map(|i| i["row"]["name"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn rows_are_found_ordered_paged_changed_and_taken_back_alike_on_every_kind() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let k = kind.name;
        let cajon = rows(&app, json!({ "table": "products", "action": "add", "values": { "name": "Cajon 鼓", "kind": "鼓", "price": 680, "on_sale": 1 } }))["key"].clone();
        rows(&app, json!({ "table": "products", "action": "add", "values": { "name": "snare 军鼓", "kind": "鼓", "price": 300, "on_sale": 0 } }));
        rows(&app, json!({ "table": "products", "action": "add", "values": { "name": "50% 吊镲", "kind": "镲", "price": 120.5, "info": "{\"a\": 1}" } }));
        assert_eq!(cajon, json!(2), "{k}");

        // What each column is: bytes and what the database works out are not changed by hand.
        let all = rows(&app, json!({ "table": "products" }));
        assert_eq!((all["total"].as_i64(), all["more"].as_bool(), all["key"].as_str()), (Some(4), Some(false), Some("id")), "{k}: {all}");
        let kinds: Vec<(String, String, bool)> = all["columns"].as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap().into(), c["kind"].as_str().unwrap().into(), c["locked"] == true)).collect();
        let want = [("id", "number", false), ("name", "text", false), ("kind", "text", false), ("price", "number", false), ("on_sale", "yes_no", false), ("at", "datetime", false), ("info", "long_text", false), ("pic", "binary", true), ("doubled", "number", kind.computed)];
        assert_eq!(kinds, want.map(|(a, b, c)| (a.to_string(), b.to_string(), c)), "{k}");
        // Newest first, as the form orders it; bytes as how many there are.
        assert_eq!(names(&all), ["50% 吊镲", "snare 军鼓", "Cajon 鼓", "带图的"], "{k}");
        assert_eq!(all["items"][3]["row"]["pic"], 3, "{k}");

        // Found the same way: letters of either case, and `%` or `_` as themselves.
        assert_eq!(names(&rows(&app, json!({ "table": "products", "search": "cajon" }))), ["Cajon 鼓"], "{k}");
        assert_eq!(names(&rows(&app, json!({ "table": "products", "search": "%" }))), ["50% 吊镲"], "{k}");
        assert_eq!(rows(&app, json!({ "table": "products", "search": "_" }))["total"], 0, "{k}");
        let drums = rows(&app, json!({ "table": "products", "filter": { "kind": "鼓" }, "order": "price desc" }));
        assert_eq!(names(&drums), ["Cajon 鼓", "snare 军鼓"], "{k}");
        assert_eq!(names(&rows(&app, json!({ "table": "products", "filter": { "price": null } }))), ["带图的"], "{k}");
        let second = rows(&app, json!({ "table": "products", "filter": { "kind": "鼓" }, "order": "price asc", "limit": 1, "offset": 1 }));
        assert_eq!((names(&second), second["total"].as_i64()), (vec!["Cajon 鼓"], Some(2)), "{k}");
        assert!(refused(&app, json!({ "table": "products", "order": "nope desc" })).contains("排序"), "{k}");

        // Changed: a time without a zone is taken as UTC; what the database works out follows.
        let changed = rows(&app, json!({ "table": "products", "action": "change", "key": "2", "values": { "price": 700, "at": "2026-03-01 10:20" } }));
        assert_eq!(num(&changed["row"]["doubled"]), 1400.0, "{k}: {changed}");
        assert!(changed["row"]["at"].as_str().unwrap().starts_with("2026-03-01 10:20"), "{k}: {changed}");
        let got = rows(&app, json!({ "table": "products", "action": "get", "key": 2 }));
        assert!(got["on_sale"] == true || got["on_sale"] == 1, "{k}: {got}");
        if kind.computed {
            assert!(refused(&app, json!({ "table": "products", "action": "change", "key": 2, "values": { "doubled": 1 } })).contains("数据库自己算出来的"), "{k}");
        }
        assert!(refused(&app, json!({ "table": "products", "action": "change", "key": 2, "values": { "pic": "x" } })).contains("二进制"), "{k}");
        // A row with bytes is not deleted by hand: taken back, they could not be put back.
        assert!(refused(&app, json!({ "table": "products", "action": "delete", "key": 1 })).contains("二进制"), "{k}");

        // Deleted, then taken back whole with its own number (one the database numbers itself included), then
        // the change before it taken back.
        rows(&app, json!({ "table": "products", "action": "delete", "key": 2 }));
        let history = rows(&app, json!({ "table": "products", "action": "history", "key": 2 }));
        let whats: Vec<&str> = history.as_array().unwrap().iter().map(|h| h["what"].as_str().unwrap()).collect();
        assert_eq!(whats, ["delete", "change", "add"], "{k}");
        rows(&app, json!({ "table": "products", "action": "undo", "change_id": history[0]["id"] }));
        let back = rows(&app, json!({ "table": "products", "action": "get", "key": 2 }));
        assert_eq!((back["name"].as_str(), num(&back["price"]), num(&back["doubled"])), (Some("Cajon 鼓"), 700.0, 1400.0), "{k}: {back}");
        rows(&app, json!({ "table": "products", "action": "undo", "change_id": history[1]["id"] }));
        assert_eq!(num(&rows(&app, json!({ "table": "products", "action": "get", "key": 2 }))["price"]), 680.0, "{k}");

        // Many at once, each kept, taken back together.
        let many = rows(&app, json!({ "table": "products", "action": "change_many", "filter": { "kind": "鼓" }, "compute": { "price": "price + 1" } }));
        assert_eq!(many["changed"], 2, "{k}: {many}");
        rows(&app, json!({ "table": "products", "action": "undo", "change_ids": many["history"] }));
        assert_eq!(num(&rows(&app, json!({ "table": "products", "action": "get", "key": 3 }))["price"]), 300.0, "{k}");
        assert_eq!(rows(&app, json!({ "table": "products", "action": "delete_many", "filter": { "kind": "镲" } }))["deleted"], 1, "{k}");
        assert_eq!(rows(&app, json!({ "table": "products" }))["total"], 3, "{k}");
    }
}

#[tokio::test]
async fn a_key_of_several_columns_names_a_row_and_a_table_without_one_is_listed() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let k = kind.name;
        let made = rows(&app, json!({ "table": "pairs", "action": "add", "values": { "a": 1, "b": "x", "note": "一" } }));
        assert_eq!(made["key"], json!({ "a": 1, "b": "x" }), "{k}: {made}");
        rows(&app, json!({ "table": "pairs", "action": "add", "values": { "a": 1, "b": "y" } }));
        let list = rows(&app, json!({ "table": "pairs", "order": "b asc" }));
        assert_eq!((list["key"].clone(), list["items"][1]["key"].clone()), (json!(["a", "b"]), json!({ "a": 1, "b": "y" })), "{k}: {list}");
        // As an address carries it, or as the tool writes it.
        assert_eq!(rows(&app, json!({ "table": "pairs", "action": "get", "key": "{\"a\": \"1\", \"b\": \"x\"}" }))["note"], "一", "{k}");
        rows(&app, json!({ "table": "pairs", "action": "change", "key": { "a": 1, "b": "x" }, "values": { "note": "二" } }));
        let history = rows(&app, json!({ "table": "pairs", "action": "history", "key": { "a": 1, "b": "x" } }));
        assert_eq!(history.as_array().unwrap().len(), 2, "{k}: {history}");
        rows(&app, json!({ "table": "pairs", "action": "undo", "change_id": history[0]["id"] }));
        assert_eq!(rows(&app, json!({ "table": "pairs", "action": "get", "key": { "a": 1, "b": "x" } }))["note"], "一", "{k}");
        assert!(refused(&app, json!({ "table": "pairs", "action": "get", "key": 1 })).contains("\"a\""), "{k}");
        rows(&app, json!({ "table": "pairs", "action": "delete", "key": { "a": 1, "b": "y" } }));
        assert_eq!(rows(&app, json!({ "table": "pairs" }))["total"], 1, "{k}");
        let gone = rows(&app, json!({ "table": "pairs", "action": "history", "key": { "a": 1, "b": "y" } }));
        let back = rows(&app, json!({ "table": "pairs", "action": "undo", "change_id": gone[0]["id"] }));
        assert_eq!((back["key"].clone(), back["row"]["b"].clone()), (json!({ "a": 1, "b": "y" }), json!("y")), "{k}: {back}");

        // A table without a key: listed everywhere; changed by SQLite's row number, on a server not at all.
        let loose = rows(&app, json!({ "table": "loose", "order": "n asc" }));
        assert_eq!((loose["total"].as_i64(), names(&loose)), (Some(2), vec!["甲", "乙"]), "{k}: {loose}");
        let s = admin_session(&app, "builder").await;
        let (_, _, page) = get_with(&app, "/admin/d/loose", Some(&s.0)).await;
        assert!(page.contains("甲"), "{k}: {page}");
        if kind.url.is_none() {
            assert_eq!(loose["key"], "rowid", "{k}");
            rows(&app, json!({ "table": "loose", "action": "change", "key": loose["items"][0]["key"], "values": { "n": 5 } }));
            // Deleted and taken back: under the same row number, its history with it.
            let gone = rows(&app, json!({ "table": "loose", "action": "delete", "key": 1 }));
            let back = rows(&app, json!({ "table": "loose", "action": "undo", "change_id": gone["history"] }));
            assert_eq!((back["key"].clone(), back["row"]["name"].clone(), back["row"]["n"].clone()), (json!(1), json!("甲"), json!(5)), "{k}: {back}");
            let kept = rows(&app, json!({ "table": "loose", "action": "history", "key": 1 }));
            assert_eq!(kept.as_array().map(Vec::len), Some(3), "{k}: {kept}");
            assert!(page.contains("href=\"/admin/d/loose/1\""), "{k}: {page}");
        } else {
            assert_eq!((loose["key"].clone(), loose["items"][0]["key"].clone()), (Value::Null, Value::Null), "{k}");
            assert!(refused(&app, json!({ "table": "loose", "action": "add", "values": { "n": 5 } })).contains("没有主键"), "{k}");
            assert!(!page.contains("href=\"/admin/d/loose/"), "{k}: no row has a page of its own: {page}");
        }

        // The pages: a row of two columns at its own address; bytes by their size.
        let (_, _, page) = get_with(&app, "/admin/d/pairs", Some(&s.0)).await;
        let href = page.split("href=\"").filter_map(|h| h.split('"').next()).find(|h| h.starts_with("/admin/d/pairs/") && h.contains("%22x%22")).unwrap_or_else(|| panic!("{k}: {page}"));
        let (status, _, row) = get_with(&app, href, Some(&s.0)).await;
        assert!(status.is_success() && row.contains("value=\"一\""), "{k}: {href} {status} {row}");
        let (_, _, row) = get_with(&app, "/admin/d/products/1", Some(&s.0)).await;
        assert!(row.contains("3 字节") && !row.contains("name=\"v.pic\"") && row.contains("name=\"v.doubled\"") != kind.computed, "{k}: {row}");
        // Saved from the page as from the tool: a yes or no in whatever the database keeps it as.
        let (status, _, body) = post_form(&app, "/admin/d/products", Some(&s), &[("v.name", "踩镲"), ("v.on_sale", "1"), ("v.price", "9.9")]).await;
        assert_eq!(status.as_u16(), 303, "{k}: {body}");
        let found = rows(&app, json!({ "table": "products", "search": "踩镲" }));
        assert!(found["items"][0]["row"]["on_sale"] == true || found["items"][0]["row"]["on_sale"] == 1, "{k}: {found}");
    }
}

/// What an input of a page shows for field `column`: its type and its value, as a browser would send it back.
fn shown(page: &str, column: &str) -> (String, String) {
    let at = page.find(&format!("id=\"f-{column}\"")).unwrap_or_else(|| panic!("no field {column}: {page}"));
    let tag = &page[at..at + page[at..].find('>').unwrap()];
    let attr = |name: &str| tag.split(&format!("{name}=\"")).nth(1).map(|v| v[..v.find('"').unwrap()].to_string()).unwrap_or_default();
    let value = attr("value").replace("&#x2f;", "/").replace("&quot;", "\"").replace("&#x27;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    (attr("type"), value)
}

/// A column of a type the forms cannot read as it is is shown as its text and the table listed; one they cannot
/// write back (MySQL's `BIT`) is not changed by hand. A save from a row's page leaves alone what that page could not
/// put in its inputs (a time of `infinity`, a zero date, microseconds, `NaN`: shown as text), and a number of many
/// places is written as it was typed, not through a float.
#[tokio::test]
async fn odd_columns_are_listed_and_a_save_leaves_what_its_inputs_cannot_hold() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let k = kind.name;
        let b = builder();
        let (tables, long) = match k {
            // `jsonpath` is Postgres 12 and later, as generated columns are (`computed`): before, no such column.
            "Postgres" if kind.computed => (
                "CREATE TYPE date_kind AS ENUM ('early', 'late');
                 CREATE TABLE odd(id INTEGER PRIMARY KEY, name TEXT, until TIMESTAMPTZ, amount NUMERIC(40,10), mood date_kind, span daterange, path jsonpath);
                 INSERT INTO odd VALUES (1, 'a', 'infinity', 'NaN', 'late', '[2026-01-01,2026-02-01)', '$.a'),
                   (2, 'b', '2026-12-04 10:00:00.123456+00', 1, 'early', NULL, NULL);",
                true,
            ),
            "Postgres" => (
                "CREATE TYPE date_kind AS ENUM ('early', 'late');
                 CREATE TABLE odd(id INTEGER PRIMARY KEY, name TEXT, until TIMESTAMPTZ, amount NUMERIC(40,10), mood date_kind, span daterange);
                 INSERT INTO odd VALUES (1, 'a', 'infinity', 'NaN', 'late', '[2026-01-01,2026-02-01)'),
                   (2, 'b', '2026-12-04 10:00:00.123456+00', 1, 'early', NULL);",
                true,
            ),
            "MySQL" => (
                "CREATE TABLE odd(id INT PRIMARY KEY, name VARCHAR(20), until DATETIME(6), amount DECIMAL(40,10), flags BIT(3)) DEFAULT CHARSET=utf8mb4;
                 INSERT INTO odd VALUES (1, 'a', NULL, 1.5, b'101'), (2, 'b', '2026-12-04 10:00:00.123456', 1, b'001');",
                true,
            ),
            _ => (
                "CREATE TABLE odd(id INTEGER PRIMARY KEY, name TEXT, until TIMESTAMP, amount NUMERIC);
                 INSERT INTO odd VALUES (1, 'a', '2026-12-04 10:00:00.123456', 'NaN'), (2, 'b', '2026-12-04 10:00:00.123456', 1);",
                false,
            ),
        };
        ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/002-odd.sql", "content": tables, "note": "t" }));
        let forms = FORMS.trim_end().trim_end_matches(']').to_string()
            + r#", {"table": "odd", "title": "怪", "fields": [{"column": "name", "kind": "text"}, {"column": "until", "kind": "datetime"}, {"column": "amount", "kind": "number"}]}]"#;
        ok(&app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": forms, "note": "t" }));
        publish_all(&app);
        if let ("MySQL", Some(url)) = (k, &kind.url) {
            // A zero date, as a site that came with its database may have: MySQL takes one only when told to.
            owndb::connect(url, "site").unwrap().batch("SET SESSION sql_mode = ''; UPDATE odd SET until = '0000-00-00 00:00:00' WHERE id = 1").unwrap();
        }
        let list = rows(&app, json!({ "table": "odd", "order": "id asc" }));
        assert_eq!(list["total"], 2, "{k}: {list}");
        let first = &list["items"][0]["row"];
        match k {
            "Postgres" => {
                assert_eq!((first["mood"].as_str(), first["span"].as_str()), (Some("late"), Some("[2026-01-01,2026-02-01)")), "{k}: {list}");
                assert_eq!(first["path"].as_str(), kind.computed.then_some("$.\"a\""), "{k}: {list}");
            }
            "MySQL" => {
                assert_eq!(first["flags"], "101", "{k}: {list}");
                assert!(list["locked"].to_string().contains("flags"), "{k}: {list}");
                assert!(refused(&app, json!({ "table": "odd", "action": "change", "key": 1, "values": { "flags": "1" } })).contains("后台只显示它"), "{k}");
            }
            _ => {}
        }
        let s = admin_session(&app, "builder").await;
        for id in [1, 2] {
            let before = rows(&app, json!({ "table": "odd", "action": "get", "key": id }));
            let (_, _, page) = get_with(&app, &format!("/admin/d/odd/{id}"), Some(&s.0)).await;
            let (until, amount) = (shown(&page, "until"), shown(&page, "amount"));
            // Each kind's odd time is one its input cannot hold.
            assert_eq!(until.0, "text", "{k} {id}: {until:?}");
            let seen = page.split("name=\"seen\" value=\"").nth(1).map(|v| v[..v.find('"').unwrap()].to_string()).unwrap();
            let fields = [("v.name", format!("改{id}")), ("v.until", until.1.clone()), ("v.amount", amount.1.clone()), ("seen", seen), ("changed", r#"["v.name"]"#.into())];
            let fields: Vec<(&str, &str)> = fields.iter().map(|(a, b)| (*a, b.as_str())).collect();
            let (status, _, body) = post_form(&app, &format!("/admin/d/odd/{id}"), Some(&s), &fields).await;
            assert_eq!(status.as_u16(), 303, "{k} {id}: {body}");
            let after = rows(&app, json!({ "table": "odd", "action": "get", "key": id }));
            assert_eq!((after["name"].as_str(), &after["until"], &after["amount"]), (Some(format!("改{id}").as_str()), &before["until"], &before["amount"]), "{k} {id}: {before} {after}");
        }
        if long {
            // Thirty places, typed into the page: as typed, not as a float would round it.
            let many = "123456789012345678901234567890.1234567891";
            let (_, _, page) = get_with(&app, "/admin/d/odd/2", Some(&s.0)).await;
            let seen = page.split("name=\"seen\" value=\"").nth(1).map(|v| v[..v.find('"').unwrap()].to_string()).unwrap();
            let (status, _, body) = post_form(&app, "/admin/d/odd/2", Some(&s), &[("v.amount", many), ("seen", &seen), ("changed", r#"["v.amount"]"#)]).await;
            assert_eq!(status.as_u16(), 303, "{k}: {body}");
            let after = rows(&app, json!({ "table": "odd", "action": "get", "key": 2 }));
            assert_eq!(after["amount"].as_str(), Some(many), "{k}: {after}");
        }
    }
}

/// A row's `seen` mark, as its page carries it.
fn seen_of(page: &str) -> String {
    page.split("name=\"seen\" value=\"").nth(1).map(|v| v[..v.find('"').unwrap()].to_string()).unwrap()
}

/// Table `kept`: one row holding what a form's inputs do not send back as they were shown, and its form.
fn kept(app: &cms_harness::Shared, k: &str) {
    let b = builder();
    let table = match k {
        "Postgres" => "CREATE TABLE kept(id INTEGER PRIMARY KEY, name TEXT, note TEXT, kind TEXT, owner INTEGER, flag BOOLEAN, at TIMESTAMP, body TEXT);
            INSERT INTO kept VALUES (1, '甲', E'line one\\nline two', '木鱼', 999, NULL, '2026-03-01 10:20:00', E'a\\nb');",
        "MySQL" => "CREATE TABLE kept(id INT PRIMARY KEY, name VARCHAR(20), note VARCHAR(100), kind VARCHAR(20), owner INT, flag BOOLEAN, at DATETIME, body TEXT) DEFAULT CHARSET=utf8mb4;
            INSERT INTO kept VALUES (1, '甲', 'line one\\nline two', '木鱼', 999, NULL, '2026-03-01 10:20:00', 'a\\nb');",
        _ => "CREATE TABLE kept(id INTEGER PRIMARY KEY, name TEXT, note TEXT, kind TEXT, owner INTEGER, flag BOOLEAN, at TIMESTAMP, body TEXT);
            INSERT INTO kept VALUES (1, '甲', 'line one' || char(10) || 'line two', '木鱼', 999, NULL, '2026-03-01 10:20:00', 'a' || char(10) || 'b');",
    };
    ok(app, &b, "write_site_file", json!({ "path": "_server/migrations/002-kept.sql", "content": table, "note": "t" }));
    let forms = FORMS.trim_end().trim_end_matches(']').to_string()
        + r#", {"table": "kept", "title": "留", "title_column": "name", "fields": [{"column": "name", "kind": "text"}, {"column": "note", "kind": "text"},
            {"column": "kind", "kind": "choice", "options": ["鼓", "镲"]}, {"column": "owner", "kind": "link", "to": "products"}, {"column": "flag", "kind": "yes_no"},
            {"column": "at", "kind": "datetime"}, {"column": "body", "kind": "long_text"}]}]"#;
    ok(app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": forms, "note": "t" }));
    publish_all(app);
}

/// A save from a row's page writes the fields the person changed, as the page names them, and nothing else: not what
/// a browser sends back for a field left alone, which is not always what was shown (a select with no option for
/// the value sends it empty, a one-line input drops line breaks, an unticked box says 0 for nothing set, a time's
/// input drops `:00` seconds, a textarea sends CR LF). A form that does not name them is refused.
#[tokio::test]
async fn a_save_writes_only_the_fields_the_person_changed() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let k = kind.name;
        kept(&app, k);
        let s = admin_session(&app, "builder").await;
        let before = rows(&app, json!({ "table": "kept", "action": "get", "key": 1 }));
        assert_eq!(before["note"], "line one\nline two", "{k}: {before}");
        let (_, _, page) = get_with(&app, "/admin/d/kept/1", Some(&s.0)).await;
        // A value with a line break is shown where it can be kept, whatever the field's kind.
        assert!(page.contains("<textarea class=\"in\" id=\"f-note\""), "{k}: {page}");
        // What Chrome sends for that page with only the name changed.
        let sent = |changed: Option<&'static str>, name: &'static str, kind: &'static str| {
            let mut f = vec![("seen", seen_of(&page)), ("v.name", name.to_string()), ("v.note", "line oneline two".into()), ("v.kind", kind.into()), ("v.owner", String::new()),
                ("v.flag", "0".into()), ("v.at", "2026-03-01T10:20".into()), ("v.body", "a\r\nb".into())];
            f.extend(changed.map(|c| ("changed", c.to_string())));
            f
        };
        let post = |fields: Vec<(&'static str, String)>| {
            let (app, s) = (app.clone(), s.clone());
            async move {
                let fields: Vec<(&str, &str)> = fields.iter().map(|(a, b)| (*a, b.as_str())).collect();
                post_form(&app, "/admin/d/kept/1", Some(&s), &fields).await
            }
        };
        // Without the page's list of what changed, nothing is written.
        let (status, _, body) = post(sent(None, "乙", "")).await;
        assert!(status.as_u16() == 400 && body.contains("分不出改了哪几项"), "{k}: {status} {body}");
        // The page it comes back with names nothing: saved again without the script, it is refused again.
        assert!(body.contains("name=\"changed\" value=\"\" data-changed"), "{k}: {body}");
        let (status, _, body) = post(sent(Some(""), "乙", "")).await;
        assert!(status.as_u16() == 400 && body.contains("分不出改了哪几项"), "{k}: {status} {body}");
        assert_eq!(rows(&app, json!({ "table": "kept", "action": "get", "key": 1 })), before, "{k}");
        // A refused save shows again what was changed, named as changed, and the rest as the row has it.
        let (status, _, body) = post(sent(Some(r#"["v.name", "v.kind"]"#), "丙", "不在")).await;
        assert!(status.as_u16() == 400 && body.contains("只能选给出的几项"), "{k}: {status} {body}");
        assert!(body.contains("name=\"changed\" value=\"[&quot;v.name&quot;,&quot;v.kind&quot;]\" data-changed") && body.contains("value=\"丙\""), "{k}: {body}");
        assert!(body.contains(">\nline one\nline two</textarea>"), "{k}: {body}");
        assert_eq!(rows(&app, json!({ "table": "kept", "action": "get", "key": 1 })), before, "{k}");

        let (status, _, body) = post(sent(Some(r#"["v.name"]"#), "乙", "")).await;
        assert_eq!(status.as_u16(), 303, "{k}: {body}");
        let after = rows(&app, json!({ "table": "kept", "action": "get", "key": 1 }));
        let mut expected = before.clone();
        expected["name"] = json!("乙");
        assert_eq!(after, expected, "{k}");
        let history = rows(&app, json!({ "table": "kept", "action": "history", "key": 1 }));
        let e = &history[0];
        let touched: Vec<&String> = e["after"].as_object().unwrap().keys().filter(|c| e["before"][c.as_str()] != e["after"][c.as_str()]).collect();
        assert_eq!(touched, ["name"], "{k}: {history}");
    }
}

/// The same in a browser: a person types into one field of a row's page and saves with its button; the page's own
/// script names that field, and the row's other columns stay as they were. Needs `node` 22 and Chrome.
#[tokio::test]
async fn a_row_saved_in_a_browser_keeps_every_field_the_person_left_alone() {
    const TEST: &str = "a_row_saved_in_a_browser_keeps_every_field_the_person_left_alone";
    let (version, numbers) = node();
    if numbers.first().copied().unwrap_or(0) < 22 {
        return tell(&format!("SKIPPED: {TEST}: no `node` 22 or later on this machine, so no browser was driven."));
    }
    let _one = ONE.lock().await;
    let app = on(&kinds().remove(0));
    kept(&app, "SQLite");
    let before = rows(&app, json!({ "table": "kept", "action": "get", "key": 1 }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = cms_harness::api::router(app.clone());
    tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    let (cookie, _) = admin_session(&app, "builder").await;
    // The page at the address the test app knows itself by (`common`), each request sent to this listener.
    let out = tokio::process::Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/row-save.mjs"))
        .args(["http://127.0.0.1:4200/admin/d/kept/1", &format!("http://127.0.0.1:{port}"), &cookie, "f-name", "乙"])
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.code() == Some(2) {
        return tell(&format!("SKIPPED: {TEST}: {said} on this machine, so no browser was driven."));
    }
    tell(&format!("RAN with node {version} and headless Chrome: {TEST}"));
    assert!(said.starts_with("/admin/d/kept/1?saved=1") && said.contains("已保存"), "{said} {}", String::from_utf8_lossy(&out.stderr));
    let mut expected = before.clone();
    expected["name"] = json!("乙");
    assert_eq!(rows(&app, json!({ "table": "kept", "action": "get", "key": 1 })), expected);
}

#[tokio::test]
async fn the_checks_and_the_listing_see_the_tables_of_every_kind() {
    for kind in kinds() {
        let _one = ONE.lock().await;
        let app = on(&kind);
        let k = kind.name;
        let b = builder();
        let listed = ok(&app, &b, "app_data", json!({}));
        let products = listed["tables"].as_array().unwrap().iter().find(|t| t["table"] == "products").unwrap_or_else(|| panic!("{k}: {listed}"));
        assert_eq!((products["kinds"]["pic"].as_str(), products["kinds"]["on_sale"].as_str(), products["key"].clone(), products["generated"].clone()), (Some("binary"), Some("yes_no"), json!(["id"]), if kind.computed { json!(["doubled"]) } else { json!([]) }), "{k}: {products}");
        assert!(!listed.to_string().contains("_hc_"), "{k}: the harness's own tables are not listed: {listed}");
        assert_eq!(ok(&app, &b, "app_data", json!({ "drafted": true }))["tables"].as_array().map(Vec::len), listed["tables"].as_array().map(Vec::len), "{k}");

        // A form over a table nothing makes is said; one a drafted migration makes is not.
        let forms = FORMS.replacen('[', r#"[{"table": "ghost", "fields": [{"column": "x", "kind": "text"}]},"#, 1);
        ok(&app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": forms, "note": "t" }));
        let checked = ok(&app, &b, "check_system", json!({}));
        assert!(checked["problems"].to_string().contains("ghost"), "{k}: {checked}");
        ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/002-ghost.sql", "content": "CREATE TABLE ghost(id INTEGER PRIMARY KEY, x TEXT);", "note": "t" }));
        let checked = ok(&app, &b, "check_system", json!({}));
        assert!(!checked["problems"].to_string().contains("ghost"), "{k}: {checked}");
        // Scripts and migrations leave the harness's own tables alone.
        assert!(err(&app, &b, "app_data", json!({ "sql": "SELECT * FROM _hc_history" })).contains("_hc_"), "{k}");
    }
}

#[tokio::test]
async fn changes_kept_by_an_older_version_are_brought_over_once() {
    let _one = ONE.lock().await;
    let kind = kinds().remove(0);
    let app = on(&kind);
    rows(&app, json!({ "table": "loose", "action": "list" }));
    // As an older version kept them: in the system's database.
    app.conn().execute_batch(cms_harness::appforms::SCHEMA).unwrap();
    app.conn()
        .execute("INSERT INTO app_history(id, actor, app_table, row_key, old_row, new_row) VALUES (7, 'old@test', 'pairs', '{\"a\":1,\"b\":\"x\"}', NULL, '{\"a\":1,\"b\":\"x\",\"note\":\"旧\"}')", [])
        .unwrap();
    rows(&app, json!({ "table": "pairs", "action": "add", "values": { "a": 1, "b": "x", "note": "旧" } }));
    let history = rows(&app, json!({ "table": "pairs", "action": "history", "key": { "a": 1, "b": "x" } }));
    let ids: Vec<i64> = history.as_array().unwrap().iter().map(|h| h["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, [8, 7], "{history}");
    assert_eq!(history[1]["actor"], "old@test");
}

/// A page of 50 rows of a million, ordered by an indexed column: read through the tool and the page, and the
/// database's plan for the same statement read no whole table.
#[tokio::test]
async fn a_page_of_fifty_of_a_million_rows_reads_no_whole_table() {
    if std::env::var("HC_TEST_MILLION").is_err() {
        eprintln!("HC_TEST_MILLION not set: not run");
        return;
    }
    for kind in kinds() {
        let _one = ONE.lock().await;
        point(&kind);
        let app = pooled_app();
        let b = builder();
        let d = "(a.i + 10 * b.i + 100 * c.i + 1000 * e.i + 10000 * f.i + 100000 * g.i + 1)";
        let fill = format!("{}\n{DIGITS}\nINSERT INTO big(id, n) SELECT {d}, ({d} * 997) % 1000003 FROM digits a, digits b, digits c, digits e, digits f, digits g;\nCREATE INDEX big_n ON big(n);\nDROP TABLE digits;", kind.big);
        ok(&app, &b, "write_site_file", json!({ "path": "_server/migrations/001-big.sql", "content": fill, "note": "t" }));
        ok(&app, &b, "write_site_file", json!({ "path": "_server/forms.json", "content": r#"[{"table": "big", "order": "n desc", "fields": [{"column": "n", "kind": "number"}]}]"#, "note": "t" }));
        let started = Instant::now();
        publish_all(&app);
        eprintln!("{}: a million rows made in {:?}", kind.name, started.elapsed());
        // The statement `appforms::list` makes for that page, as each database plans it: no reading of the whole
        // table, no sorting of it. (Its count reads at most 10001 entries, whatever the plan says.)
        let (explain, sql) = match kind.name {
            "SQLite" => ("EXPLAIN QUERY PLAN ", r#"SELECT "id", "n", "label" FROM "big" ORDER BY "n" DESC, "id" DESC LIMIT 50 OFFSET 0"#),
            "Postgres" => ("EXPLAIN ", r#"SELECT "id", "n", "label" FROM "big" ORDER BY "n" DESC, "id" DESC LIMIT 50 OFFSET 0"#),
            _ => ("EXPLAIN ", "SELECT `id`, `n`, `label` FROM `big` ORDER BY `n` DESC, `id` DESC LIMIT 50 OFFSET 0"),
        };
        let mut c = cms_harness::appdata::connect(&app.data_dir, "site").unwrap();
        // MySQL plans by statistics it brings up to date in the background, seconds after a load: until then it
        // takes the table for the one page it had when made, and sorts all of it (measured: 158 ms a page here).
        if kind.name == "MySQL" {
            c.batch("ANALYZE TABLE big").unwrap();
        }
        let plan = c.run(&format!("{explain}{sql}"), &[], owndb::Want::All).unwrap().0;
        let text: String = plan.as_array().unwrap().iter().map(|r| format!("{r}\n")).collect();
        eprintln!("{}: {text}", kind.name);
        let whole = ["SCAN big\"", "TEMP B-TREE", "Seq Scan", "\"ALL\"", "filesort"].iter().any(|w| text.contains(w)) || text.replace("Incremental Sort", "").contains("Sort  (");
        assert!(!whole, "{}: {text}", kind.name);
        rows(&app, json!({ "table": "big", "limit": 1 }));
        let mut best = Duration::MAX;
        for _ in 0..5 {
            let started = Instant::now();
            let list = rows(&app, json!({ "table": "big", "limit": 50 }));
            best = best.min(started.elapsed());
            eprintln!("{}: {:?}", kind.name, started.elapsed());
            assert_eq!((list["items"].as_array().unwrap().len(), list["total"].as_i64(), list["more"].as_bool()), (50, Some(10_000), Some(true)), "{}", kind.name);
            assert!(list["items"][0]["row"]["n"].as_i64() >= list["items"][1]["row"]["n"].as_i64(), "{}", kind.name);
        }
        let s = admin_session(&app, "builder").await;
        let started = Instant::now();
        let (status, _, page) = get_with(&app, "/admin/d/big", Some(&s.0)).await;
        let paged = started.elapsed();
        assert!(status.is_success() && page.contains("超过 10000 条"), "{}: {page}", kind.name);
        eprintln!("{}: 50 rows of a million through the tool, best of 5: {best:?}; the page: {paged:?}", kind.name);
    }
}

/// Data pages are not done through ODBC yet: on a system whose own database is reached through `odbc:`, every read
/// and write of them (the pages, `app_rows`) is refused in one sentence before anything is asked of that database,
/// and nothing is saved. The kind is told from the address alone: nothing listens at it, no driver is needed.
#[tokio::test]
async fn a_system_reached_through_odbc_has_its_data_pages_refused_and_nothing_saved() {
    let _one = ONE.lock().await;
    let app = on(&kinds().remove(0));
    let s = admin_session(&app, "builder").await;
    rows(&app, json!({ "table": "products", "action": "change", "key": 1, "values": { "name": "改过" } }));
    let id = rows(&app, json!({ "table": "products", "action": "history", "key": 1 }))[0]["id"].clone();
    let before = rows(&app, json!({ "table": "products", "action": "list" }));
    std::env::set_var("HC_SYSTEM_DB_SITE", "odbc:Driver={no-such-driver};Server=127.0.0.1;Port=1;Database=d;UID=u;PWD=p");
    let plain = |said: &str| said.contains("数据页") && said.contains("odbc:") && said.contains("函数");
    for args in [
        json!({ "table": "products", "action": "list" }),
        json!({ "table": "products", "action": "get", "key": 1 }),
        json!({ "table": "products", "action": "add", "values": { "name": "新" } }),
        json!({ "table": "products", "action": "change", "key": 1, "values": { "on_sale": true } }),
        json!({ "table": "products", "action": "delete", "key": 1 }),
        json!({ "table": "products", "action": "change_many", "all": true, "values": { "on_sale": true } }),
        json!({ "table": "products", "action": "delete_many", "all": true }),
        json!({ "table": "products", "action": "history", "key": 1 }),
        json!({ "table": "products", "action": "undo", "change_id": id }),
    ] {
        let said = refused(&app, args.clone());
        assert!(plain(&said), "{args}: {said}");
    }
    for path in ["/admin/d/products", "/admin/d/products/1"] {
        let (_, _, page) = get_with(&app, path, Some(&s.0)).await;
        assert!(plain(&page), "{path}: {page}");
    }
    let undo = format!("/admin/d/products/1/undo/{id}");
    for path in ["/admin/d/products", "/admin/d/products/1", "/admin/d/products/1/delete", undo.as_str()] {
        let (status, _, page) = post_form(&app, path, Some(&s), &[("v.name", "不该存下"), ("changed", r#"["v.name"]"#)]).await;
        assert!(status.is_client_error() || status.is_server_error(), "{path}: {status}");
        // A save of a row the page could not show is no page (no form to send it from); the others say why.
        assert!(path == "/admin/d/products/1" || plain(&page), "{path}: {status} {page}");
    }
    std::env::remove_var("HC_SYSTEM_DB_SITE");
    assert_eq!(rows(&app, json!({ "table": "products", "action": "list" })), before);
}
