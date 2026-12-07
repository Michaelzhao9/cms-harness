//! A collection as a plain table of a database: its columns, the SQL that makes it on each kind, and a record to and
//! from a row. Nothing here opens a database; `moved` is what keeps a system's content in tables of its own database.
//!
//! One mapping: a take-out's `data/collections.db` is it on SQLite (`export::collections_db`), and a system whose
//! content lives in its own database keeps its collections in the same tables, on whichever kind that is.
//!
//! A record is what `export::records` gives: its fields under their names, `id`, and what it carries beside (`META`).
//! A table has `id`, a column per field in the definition's order, then `META`: a field's name cannot start with `_`
//! (`schema::valid_name`), so no field is ever one of them. On MySQL a unique text field has one more column after
//! them, which MySQL works out and nobody writes (`hashed`).
//!
//! What a unique field calls the same is the same on every kind (`tests/owncoll_servers.rs`). Two texts or dates are
//! when their bytes are: no case or trailing space is ignored, and text of any length is compared whole; where a
//! plain index cannot take it, through its MD5 on Postgres (10 has no other hash of its own) and its SHA-256 on
//! MySQL (9 has no `MD5`), so two texts made on purpose to share an MD5 would be refused as the same on Postgres.
//! Two numbers are when they are equal: 5 and 5.0 are. ponytail: past 2^53 a whole number is told apart on SQLite
//! alone, as Postgres and MySQL hold a double; a type that holds every number exactly on all three would lift it.

pub mod moved;

use crate::schema::{CollectionDef, FieldDef, FieldType};
use serde_json::Value;

/// Which database a table is made in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Sqlite,
    Postgres,
    Mysql,
}

impl Kind {
    /// `name` as an identifier in this kind's SQL, as `owndb::Driver::quote` writes it.
    pub fn quote(self, name: &str) -> String {
        match self {
            Kind::Mysql => format!("`{}`", name.replace('`', "``")),
            Kind::Sqlite | Kind::Postgres => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    }
}

/// What a record carries beside its fields, each a column after them, in this order (`export::record_keys` says what
/// each is).
pub const META: [&str; 7] = ["_owner", "_slug", "_version", "_submitted_at", "_updated_at", crate::langs::KEY, crate::canvas::PAGE];

/// The columns of `def`'s table, in order: `id`, each field, `META`.
pub fn columns(def: &CollectionDef) -> Vec<&str> {
    std::iter::once("id").chain(def.fields.iter().map(|f| f.name.as_str())).chain(META).collect()
}

/// What makes `def`'s table in a database of `kind`, one statement each: the table, then an index for each field
/// that is `unique` (a unique one) or `index`, and for each of `indexes`. The indexes are named as data.db names its
/// own (`query::index_name`).
pub fn create(kind: Kind, def: &CollectionDef) -> Vec<String> {
    let q = |n: &str| kind.quote(n);
    // ponytail: on Postgres and MySQL an `id` comes from the harness alone; the one counter every collection's ids
    // come from, so that another program's rows get one too, is made with the bookkeeping that moves content there.
    let id = match kind {
        // Never an id a deleted record had: links, relations and versions still name it.
        Kind::Sqlite => "id INTEGER PRIMARY KEY AUTOINCREMENT",
        Kind::Postgres | Kind::Mysql => "id BIGINT PRIMARY KEY",
    };
    let cols: Vec<String> = std::iter::once(id.to_string())
        .chain(def.fields.iter().map(|f| format!("{} {}", q(&f.name), field_type(kind, f))))
        .chain(META.iter().map(|m| format!("{} {}", q(m), meta_type(kind, m))))
        .chain(def.fields.iter().filter(|f| kind == Kind::Mysql && f.unique && long(f)).map(|f| {
            // VIRTUAL: what MySQL 8 makes for an index on an expression itself; nothing in the row, and made later
            // on a filled table it is added in place, writes going on, where a STORED one copies the table.
            format!("{} CHAR(64) AS (SHA2({}, 256)) VIRTUAL", q(&hashed(&f.name)), q(&f.name))
        }))
        .collect();
    let mut out = vec![format!("CREATE TABLE {}({}){}", q(&def.name), cols.join(", "), charset(kind))];
    for f in def.fields.iter().filter(|f| f.unique || f.index) {
        out.push(index(kind, def, &[f.name.as_str()], f.unique));
    }
    for names in &def.indexes {
        out.push(index(kind, def, &names.iter().map(String::as_str).collect::<Vec<_>>(), false));
    }
    out
}

/// The names of the indexes `create` makes for `def` after its table, in its order (`query::index_name`).
pub(crate) fn index_names(def: &CollectionDef) -> Vec<String> {
    let single = def.fields.iter().filter(|f| f.unique || f.index).map(|f| f.name.clone());
    single.chain(def.indexes.iter().map(|n| n.join("+"))).map(|n| crate::query::index_name(&def.name, &n)).collect()
}

/// The table of the definitions, a row each: `name`, and `definition` as its JSON.
pub fn definitions_table(kind: Kind) -> String {
    let (name, definition) = match kind {
        Kind::Sqlite => ("TEXT", "TEXT"),
        Kind::Postgres => ("text", "text"),
        // A collection's name has at most 40 characters (`schema::valid_name`).
        Kind::Mysql => ("VARCHAR(40)", "MEDIUMTEXT"),
    };
    format!("CREATE TABLE _collections(name {name} PRIMARY KEY, definition {definition} NOT NULL){}", charset(kind))
}

/// After a table's columns: on MySQL, text in any language (a 5.7 server's own default is latin1), compared byte
/// for byte as the harness compares it (MySQL's default ignores case).
fn charset(kind: Kind) -> &'static str {
    if kind == Kind::Mysql { " DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin" } else { "" }
}

/// Text of any length (a text field holds up to `schema::MAX_TEXT` characters), where a plain index cannot take it:
/// a Postgres btree entry holds about 2,700 bytes, a MySQL index holds a prefix of a text column.
pub(crate) fn long(f: &FieldDef) -> bool {
    matches!(f.kind, FieldType::Text | FieldType::Select)
}

/// On MySQL, the column of unique text field `field`'s SHA-256, which its unique index is on: an index on an
/// expression itself needs 8.0.13, and one on a prefix would refuse two texts that differ only after it.
pub(crate) fn hashed(field: &str) -> String {
    format!("_sha256_{field}")
}

/// The row of `record`, in `columns` order. A field it lacks takes the field's default, as every read shows it
/// (`schema::project`). A list or an object is left as it is: each kind writes it as its JSON (on SQLite,
/// `appdata::param`).
pub fn cells(def: &CollectionDef, record: &Value) -> Vec<Value> {
    let fields = crate::schema::project(def, record);
    columns(def).into_iter().map(|c| fields.get(c).unwrap_or(&record[c]).clone()).collect()
}

/// The record of a row, `row` in `columns` order, each cell as JSON (on SQLite `appdata::json_of`; elsewhere as
/// the driver answers): `cells` the other way. JSON text in a list's column, `_i18n` or `_page` is read back; a
/// boolean held as 1 or 0 is a boolean again; a number field's whole number held as a float is an integer, as it
/// was written. `_i18n` and `_page` are left out when the row has none, as a record without them has none.
pub fn record(def: &CollectionDef, row: &[Value]) -> Value {
    let mut out = serde_json::Map::new();
    for (col, v) in columns(def).into_iter().zip(row) {
        let json = col == crate::langs::KEY || col == crate::canvas::PAGE;
        let v = match (def.field(col), v) {
            (_, Value::Null) if json => continue,
            (Some(f), Value::String(s)) if f.multiple => parsed(s),
            (None, Value::String(s)) if json => parsed(s),
            (Some(f), Value::Number(n)) if f.kind == FieldType::Boolean => Value::Bool(n.as_f64() != Some(0.0)),
            (Some(f), Value::Number(n)) if f.kind == FieldType::Number => match n.as_f64() {
                Some(x) if n.is_f64() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 => Value::from(x as i64),
                _ => v.clone(),
            },
            _ => v.clone(),
        };
        out.insert(col.to_string(), v);
    }
    Value::Object(out)
}

/// JSON text read back; text that is not JSON (another program wrote it) stays the text.
fn parsed(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.to_string()))
}

/// The SQL type of field `f`'s column.
pub(crate) fn field_type(kind: Kind, f: &FieldDef) -> &'static str {
    use FieldType::*;
    match (kind, f.multiple, f.kind) {
        // A list: its JSON array, in order.
        (Kind::Sqlite, true, _) => "TEXT",
        (Kind::Postgres, true, _) => "jsonb",
        (Kind::Mysql, true, _) => "JSON",
        // NUMERIC keeps 5 as 5 and 5.5 as 5.5.
        (Kind::Sqlite, _, Number) => "NUMERIC",
        (Kind::Postgres, _, Number) => "double precision",
        (Kind::Mysql, _, Number) => "DOUBLE",
        (Kind::Sqlite, _, Boolean | Relation) => "INTEGER",
        (Kind::Postgres, _, Boolean) => "boolean",
        (Kind::Mysql, _, Boolean) => "BOOLEAN",
        (_, _, Relation) => "BIGINT",
        // Either form a date takes, as written: `YYYY-MM-DD` or `YYYY-MM-DDTHH:MM:SSZ`.
        (Kind::Mysql, _, Date) => "VARCHAR(20)",
        (Kind::Sqlite, _, _) => "TEXT",
        (Kind::Postgres, _, _) => "text",
        (Kind::Mysql, _, _) => "MEDIUMTEXT",
    }
}

/// The SQL type of `META` column `m`.
fn meta_type(kind: Kind, m: &str) -> &'static str {
    match (kind, m) {
        (Kind::Sqlite, "_owner") => "INTEGER",
        (_, "_owner") => "BIGINT",
        (Kind::Sqlite, "_version") => "INTEGER NOT NULL DEFAULT 0",
        (_, "_version") => "BIGINT NOT NULL DEFAULT 0",
        // A slug has at most 80 characters (`routes::check_slug`); the times are UTC, ISO 8601 (`query::iso`).
        (Kind::Mysql, "_slug") => "VARCHAR(255)",
        (Kind::Mysql, "_submitted_at" | "_updated_at") => "VARCHAR(20)",
        (Kind::Sqlite, "_slug" | "_submitted_at" | "_updated_at") => "TEXT",
        (Kind::Postgres, "_slug" | "_submitted_at" | "_updated_at") => "text",
        // `_i18n`, `_page`: an object, as JSON.
        (Kind::Sqlite, _) => "TEXT",
        (Kind::Postgres, _) => "jsonb",
        (Kind::Mysql, _) => "JSON",
    }
}

/// The index of `names` (one field, or two or three together).
fn index(kind: Kind, def: &CollectionDef, names: &[&str], unique: bool) -> String {
    let name = kind.quote(&crate::query::index_name(&def.name, &names.join("+")));
    let table = kind.quote(&def.name);
    let long = |n: &str| def.field(n).is_some_and(long);
    if let (Kind::Postgres, false, [n]) = (kind, unique, names) {
        if long(n) {
            // Found by `=` as written; no order, which a Postgres btree on text of any length cannot give either.
            return format!("CREATE INDEX {name} ON {table} USING hash ({})", kind.quote(n));
        }
    }
    let on: Vec<String> = names
        .iter()
        .map(|n| {
            let col = kind.quote(n);
            match (kind, long(n), unique) {
                (Kind::Postgres, true, _) => format!("md5({col})"),
                // 255 characters of utf8mb4 each, three to an index at most, stay inside InnoDB's 3,072 bytes.
                (Kind::Mysql, true, false) => format!("{col}(255)"),
                (Kind::Mysql, true, true) => kind.quote(&hashed(n)),
                _ => col,
            }
        })
        .collect();
    format!("CREATE {}INDEX {name} ON {table}({})", if unique { "UNIQUE " } else { "" }, on.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn def() -> CollectionDef {
        serde_json::from_value(json!({
            "name": "drums", "title": "鼓",
            "fields": [
                {"name": "title", "title": "名称", "type": "text", "unique": true},
                {"name": "order", "title": "顺序", "type": "number", "default": 3},
                {"name": "select", "title": "类别", "type": "select", "options": ["军鼓", "底鼓"], "index": true},
                {"name": "on", "title": "上架", "type": "boolean"},
                {"name": "tags", "title": "标签", "type": "text", "multiple": true},
                {"name": "body", "title": "介绍", "type": "richtext"},
                {"name": "maker", "title": "厂家", "type": "relation", "target": "makers"},
                {"name": "since", "title": "上市", "type": "date"}
            ],
            "indexes": [["select", "since"]]
        }))
        .unwrap()
    }

    /// A record goes into a table SQLite made from the definition and comes back as it went in, every field there.
    #[test]
    fn a_record_goes_through_a_sqlite_table_and_back() {
        let def = def();
        let db = crate::db::Connection::open_in_memory().unwrap();
        for sql in create(Kind::Sqlite, &def) {
            db.execute_batch(&sql).unwrap();
        }
        let rec = json!({
            "id": 7, "title": "雪鼓", "select": "军鼓", "on": true, "tags": ["新", "铜"], "body": "<p>好</p>",
            "maker": 3, "since": "2024-05-01", "price_undeclared": 1,
            "_owner": null, "_slug": "xue", "_version": 4, "_submitted_at": null, "_updated_at": "2024-05-02T08:00:00Z",
            "_i18n": {"en": {"title": "Snow", "_slug": "snow"}}, "_page": {"m": {"h1": "x"}}
        });
        let cols = columns(&def);
        let marks = vec!["?"; cols.len()].join(", ");
        let names: Vec<String> = cols.iter().map(|c| Kind::Sqlite.quote(c)).collect();
        let row: Vec<_> = cells(&def, &rec).iter().map(|v| crate::appdata::param(v).unwrap()).collect();
        db.execute(&format!("INSERT INTO drums({}) VALUES ({marks})", names.join(", ")), row).unwrap();
        let back = db
            .query_row(&format!("SELECT {} FROM drums", names.join(", ")), [], |r| {
                Ok((0..cols.len()).map(|i| crate::appdata::json_of(r.get_ref(i).unwrap())).collect::<Vec<_>>())
            })
            .unwrap();
        let mut want = rec.clone();
        want.as_object_mut().unwrap().remove("price_undeclared");
        // What the record lacked: the default, or null.
        want["order"] = json!(3);
        assert_eq!(record(&def, &back), want);

        // No translations, no page of its own: neither comes back.
        let bare = json!({"id": 8, "title": "b", "on": false, "order": 2.5, "_version": 0, "_updated_at": "2024-05-02T08:00:00Z"});
        db.execute(&format!("INSERT INTO drums({}) VALUES ({marks})", names.join(", ")), cells(&def, &bare).iter().map(|v| crate::appdata::param(v).unwrap()).collect::<Vec<_>>()).unwrap();
        let back = db
            .query_row(&format!("SELECT {} FROM drums WHERE id = 8", names.join(", ")), [], |r| {
                Ok((0..cols.len()).map(|i| crate::appdata::json_of(r.get_ref(i).unwrap())).collect::<Vec<_>>())
            })
            .unwrap();
        let back = record(&def, &back);
        assert_eq!((back.get("_i18n"), back.get("_page"), &back["on"], &back["order"], &back["tags"]), (None, None, &json!(false), &json!(2.5), &Value::Null));

        // The unique field holds against any writer.
        let clash = db.execute("INSERT INTO drums(id, title) VALUES (9, '雪鼓')", []);
        assert!(clash.is_err(), "{clash:?}");
    }

    /// A whole number a Postgres or MySQL float column gives back is the integer that was written.
    #[test]
    fn a_number_read_back_as_a_float_is_the_integer_written() {
        let def = def();
        let mut row: Vec<Value> = vec![Value::Null; columns(&def).len()];
        row[2] = json!(5.0);
        row[4] = json!(1);
        row[5] = json!("[\"a\"]");
        let back = record(&def, &row);
        assert_eq!((&back["order"], &back["on"], &back["tags"]), (&json!(5), &json!(true), &json!(["a"])));
    }

    #[test]
    fn postgres_and_mysql_tables_are_made_as_each_takes_them() {
        let def = def();
        assert_eq!(
            create(Kind::Postgres, &def),
            [
                r#"CREATE TABLE "drums"(id BIGINT PRIMARY KEY, "title" text, "order" double precision, "select" text, "on" boolean, "tags" jsonb, "body" text, "maker" BIGINT, "since" text, "_owner" BIGINT, "_slug" text, "_version" BIGINT NOT NULL DEFAULT 0, "_submitted_at" text, "_updated_at" text, "_i18n" jsonb, "_page" jsonb)"#,
                r#"CREATE UNIQUE INDEX "hc:drums:title" ON "drums"(md5("title"))"#,
                r#"CREATE INDEX "hc:drums:select" ON "drums" USING hash ("select")"#,
                r#"CREATE INDEX "hc:drums:select+since" ON "drums"(md5("select"), "since")"#,
            ]
        );
        assert_eq!(
            create(Kind::Mysql, &def),
            [
                "CREATE TABLE `drums`(id BIGINT PRIMARY KEY, `title` MEDIUMTEXT, `order` DOUBLE, `select` MEDIUMTEXT, `on` BOOLEAN, `tags` JSON, `body` MEDIUMTEXT, `maker` BIGINT, `since` VARCHAR(20), `_owner` BIGINT, `_slug` VARCHAR(255), `_version` BIGINT NOT NULL DEFAULT 0, `_submitted_at` VARCHAR(20), `_updated_at` VARCHAR(20), `_i18n` JSON, `_page` JSON, `_sha256_title` CHAR(64) AS (SHA2(`title`, 256)) VIRTUAL) DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin",
                "CREATE UNIQUE INDEX `hc:drums:title` ON `drums`(`_sha256_title`)",
                "CREATE INDEX `hc:drums:select` ON `drums`(`select`(255))",
                "CREATE INDEX `hc:drums:select+since` ON `drums`(`select`(255), `since`)",
            ]
        );
    }
}
