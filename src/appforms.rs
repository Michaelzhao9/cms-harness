//! Forms over a system's own tables (`appdata`): how the back office shows them, and every change made to their
//! rows by hand, kept so that it can be taken back.
//!
//! `_server/forms.json`, among the system's site files (drafted and published like the rest), says which tables of
//! `app.db` the back office shows and how: for each, its plain name, the column a row is called by, the order of the
//! list, and the fields, each a column with a plain label and a kind. A column no field names is not shown; a table
//! no form names is not in the back office; no file, nothing. The AI writes the file with the file tools.
//!
//! A change by hand goes live at once (decision 5 of phase 2): the row is written in `app.db`, and what it was before
//! and after, who and when, is kept in the system's own database (`app_history`), from where the row's page takes it
//! back with one click. The pages and the `app_rows` tool are one path: the tool.

use crate::appdata::{json_of, param};
use crate::auth::Actor;
use crate::db::{Connection, OptionalExtension, Value as Sql};
use serde::Serialize;
use serde_json::{json, Map, Value};

/// The forms file.
pub const FORMS: &str = "_server/forms.json";

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS app_history(id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL DEFAULT (datetime('now')),
  actor TEXT NOT NULL, app_table TEXT NOT NULL, row_key TEXT NOT NULL, old_row TEXT, new_row TEXT, undoes INTEGER);
CREATE INDEX IF NOT EXISTS app_history_row ON app_history(app_table, row_key, id);";

/// The kinds a field may be.
pub const KINDS: [&str; 11] = ["text", "long_text", "number", "money", "date", "datetime", "yes_no", "picture", "file", "choice", "link"];
/// Most forms one file holds, and fields one form.
const MAX: usize = 100;
/// Most rows one list hands back.
const MAX_LIMIT: i64 = 200;

#[derive(Clone, Debug, Serialize)]
pub struct Field {
    pub column: String,
    pub label: String,
    pub kind: String,
    /// A choice's options.
    pub options: Vec<String>,
    /// A link's table.
    pub to: Option<String>,
    /// Shown in the back office, never changed there by hand: what the system itself fills in (a total, a time).
    pub readonly: bool,
    /// A row is not saved by hand without it.
    pub required: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Form {
    pub table: String,
    pub title: String,
    pub title_column: Option<String>,
    pub fields: Vec<Field>,
    pub order: Option<String>,
    /// The columns the list shows, in this order; the back office picks by itself when none is said.
    pub list: Vec<String>,
}

/// What a form and a field of `forms.json` may say: a key that is none of these is refused, so that nothing
/// written there is taken for something the back office does.
const FORM_KEYS: [&str; 6] = ["table", "title", "title_column", "order", "list", "fields"];
const FIELD_KEYS: [&str; 7] = ["column", "label", "kind", "options", "to", "readonly", "required"];

/// The first key of `v` that is not one of `known`.
fn unknown<'a>(v: &'a Value, known: &[&str]) -> Option<&'a str> {
    v.as_object()?.keys().map(String::as_str).find(|k| !known.contains(k))
}

impl Form {
    pub fn field(&self, column: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.column == column)
    }
}

/// A name of a table or a column as forms may say it: letters, digits and `_`, never the harness's own.
fn ident(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && !s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !s.starts_with("_hc_") && !s.starts_with("sqlite_")
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// `column` or `column asc|desc`: (column, descending).
fn order_of(s: &str) -> Option<(String, bool)> {
    let mut parts = s.split_whitespace();
    let column = parts.next()?.to_string();
    let desc = match parts.next().map(str::to_ascii_lowercase).as_deref() {
        None | Some("asc") => false,
        Some("desc") => true,
        _ => return None,
    };
    (ident(&column) && parts.next().is_none()).then_some((column, desc))
}

/// Reads `forms.json` as it is being written: a key the back office does not know is refused, so that nothing is
/// written there in the belief that it does something.
pub fn parse(text: &str) -> Result<Vec<Form>, String> {
    read(text, true)
}

/// Reads `forms.json`. An unreadable file is said so, never taken for no forms at all. `strict`: a key the back
/// office does not know is refused (`parse`); a file that is already live is read without that, so one written
/// before the keys were checked goes on showing its tables.
fn read(text: &str, strict: bool) -> Result<Vec<Form>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("{FORMS} 读不懂（要是一个 JSON 列表）：{e}"))?;
    let list = v.as_array().ok_or_else(|| format!("{FORMS} 要是一个列表：[{{\"table\": \"products\", \"title\": \"产品\", \"title_column\": \"name\", \"fields\": [{{\"column\": \"name\", \"label\": \"名称\", \"kind\": \"text\"}}]}}]。"))?;
    if list.len() > MAX {
        return Err(format!("{FORMS} 最多 {MAX} 张表。"));
    }
    let mut out: Vec<Form> = vec![];
    for (i, f) in list.iter().enumerate() {
        let at = |what: String| format!("{FORMS} 第 {} 项：{what}", i + 1);
        if let Some(key) = unknown(f, &FORM_KEYS).filter(|_| strict) {
            return Err(at(format!("没有“{key}”这一项，后台不认它：一张表能写的是 {}。", FORM_KEYS.join("、"))));
        }
        let table = f["table"].as_str().unwrap_or_default().trim().to_string();
        if !ident(&table) {
            return Err(at("table 写表的名字（字母、数字和 _）。".into()));
        }
        if out.iter().any(|o| o.table == table) {
            return Err(at(format!("表 {table} 写了两次。")));
        }
        let title_column = f["title_column"].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if title_column.as_deref().is_some_and(|c| !ident(c)) {
            return Err(at("title_column 写一列的名字。".into()));
        }
        let order = f["order"].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if order.as_deref().is_some_and(|o| order_of(o).is_none()) {
            return Err(at("order 写一列的名字，可以跟 asc 或 desc，比如 \"id desc\"。".into()));
        }
        let given = f["fields"].as_array().ok_or_else(|| at("fields 要是一个列表。".into()))?;
        if given.len() > MAX {
            return Err(at(format!("一张表最多 {MAX} 项。")));
        }
        let mut fields: Vec<Field> = vec![];
        for (j, x) in given.iter().enumerate() {
            let at = |what: &str| at(format!("第 {} 个字段：{what}", j + 1));
            if let Some(key) = unknown(x, &FIELD_KEYS).filter(|_| strict) {
                return Err(at(&format!("没有“{key}”这一项，后台不认它：一个字段能写的是 {}。", FIELD_KEYS.join("、"))));
            }
            let column = x["column"].as_str().unwrap_or_default().trim().to_string();
            if !ident(&column) || fields.iter().any(|f| f.column == column) {
                return Err(at("column 写一列的名字，每列只写一次。"));
            }
            let kind = x["kind"].as_str().unwrap_or("text").trim().to_string();
            if !KINDS.contains(&kind.as_str()) {
                return Err(at(&format!("kind 只能是 {}。", KINDS.join("、"))));
            }
            let options: Vec<String> = x["options"].as_array().into_iter().flatten().filter_map(|o| o.as_str().map(str::to_string)).collect();
            if kind == "choice" && options.is_empty() {
                return Err(at("choice 要写 options：可选的几项。"));
            }
            let to = x["to"].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            if kind == "link" && !to.as_deref().is_some_and(ident) {
                return Err(at("link 要写 to：连到同一个系统里的哪张表。"));
            }
            let label = x["label"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&column).to_string();
            let flag = |key: &str| match &x[key] {
                Value::Null => Ok(false),
                Value::Bool(b) => Ok(*b),
                _ => Err(at(&format!("{key} 写 true 或 false。"))),
            };
            fields.push(Field { column, label, kind, options, to, readonly: flag("readonly")?, required: flag("required")? });
        }
        let list: Vec<String> = match &f["list"] {
            Value::Null => vec![],
            Value::Array(columns) => columns.iter().filter_map(|c| c.as_str().map(|c| c.trim().to_string())).collect(),
            _ => return Err(at("list 写列表里要显示的几列：[\"name\", \"price\"]。".into())),
        };
        if list.len() > 8 || list.iter().any(|c| !fields.iter().any(|f| f.column == *c)) {
            return Err(at("list 里写 fields 里有的列，最多 8 列。".into()));
        }
        let title = f["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&table).to_string();
        out.push(Form { table, title, title_column, fields, order, list });
    }
    Ok(out)
}

/// The forms as published: nothing when there is no file. The tables are the live ones, made by published
/// migrations, so the forms over them are the published ones too.
pub fn forms(conn: &Connection) -> Result<Vec<Form>, String> {
    match crate::site::file(conn, crate::site::Mode::Live, FORMS)? {
        Some(text) => read(&text, false),
        None => Ok(vec![]),
    }
}

/// The form of `table`, when the forms show it.
pub fn form(conn: &Connection, table: &str) -> Result<Option<Form>, String> {
    Ok(forms(conn)?.into_iter().find(|f| f.table == table))
}

/// A table of `app.db`, with its columns (name, declared type) and the column a row is known by: its primary key,
/// else `rowid`.
pub struct Table {
    pub name: String,
    pub columns: Vec<(String, String)>,
    pub key: String,
}

impl Table {
    pub fn of(app: &Connection, name: &str) -> Result<Table, String> {
        let missing = || format!("系统自己的数据里没有叫“{name}”的表：app_data 列出它有哪些表。");
        if !ident(name) || !app.tables().map_err(|e| e.to_string())?.iter().any(|t| t == name) {
            return Err(missing());
        }
        let info: Vec<(String, String, i64)> = app
            .prepare("SELECT name, type, pk FROM pragma_table_info(?1)")
            .and_then(|mut s| s.query_map([name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).and_then(|rows| rows.collect()))
            .map_err(|e| e.to_string())?;
        let keys: Vec<&String> = info.iter().filter(|c| c.2 > 0).map(|c| &c.0).collect();
        let key = match keys.as_slice() {
            [one] => (*one).clone(),
            _ => "rowid".to_string(),
        };
        Ok(Table { name: name.to_string(), columns: info.into_iter().map(|(n, t, _)| (n, t)).collect(), key })
    }

    fn has(&self, column: &str) -> bool {
        self.columns.iter().any(|(c, _)| c == column)
    }

    /// The key as the table holds it: a number for a whole-number key, whatever text an address carried.
    pub fn key_of(&self, key: &Value) -> Value {
        let numeric = self.key == "rowid" || self.columns.iter().any(|(c, t)| *c == self.key && t.to_ascii_uppercase().contains("INT"));
        match key {
            Value::String(s) if numeric => s.trim().parse::<i64>().map_or_else(|_| key.clone(), Value::from),
            other => other.clone(),
        }
    }

    fn check(&self, values: &Map<String, Value>) -> Result<(), String> {
        match values.keys().find(|c| !self.has(c)) {
            Some(c) => Err(format!("表“{}”没有“{c}”这一列。", self.name)),
            None => Ok(()),
        }
    }
}

/// One row read by its key: every column, by name.
fn row(app: &Connection, t: &Table, key: &Value) -> Result<Option<Map<String, Value>>, String> {
    let sql = format!("SELECT * FROM {} WHERE {} = ?1", quote(&t.name), quote(&t.key));
    let found = app.query_row(&sql, vec![param(key)?], |r| Ok(read_row(r))).optional().map_err(|e| e.to_string())?;
    Ok(found)
}

fn read_row(r: &crate::db::Row) -> Map<String, Value> {
    r.names().iter().enumerate().map(|(i, n)| (n.clone(), r.get_ref(i).map(json_of).unwrap_or(Value::Null))).collect()
}

/// A row's key as it reads.
fn key_in(app: &Connection, t: &Table, rowid: i64) -> Result<Value, String> {
    let sql = format!("SELECT {} FROM {} WHERE rowid = ?1", quote(&t.key), quote(&t.name));
    app.query_row(&sql, [rowid], |r| Ok(r.get_ref(0).map(json_of).unwrap_or(Value::Null))).map_err(|e| e.to_string())
}

/// What a list asks for.
#[derive(Default)]
pub struct Ask {
    pub search: String,
    /// Columns that must equal a value (null: be empty).
    pub filter: Map<String, Value>,
    pub order: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

/// The rows `ask` picks, as a `WHERE` (empty for every row) and what fills its marks: its filter, and its search
/// in the text fields a form shows (every column when the table has no form).
fn chosen(form: Option<&Form>, t: &Table, ask: &Ask) -> Result<(String, Vec<Sql>), String> {
    let mut wheres = vec![];
    let mut values: Vec<Sql> = vec![];
    t.check(&ask.filter)?;
    for (c, v) in &ask.filter {
        if v.is_null() {
            wheres.push(format!("{} IS NULL", quote(c)));
        } else {
            values.push(param(v)?);
            wheres.push(format!("{} = ?{}", quote(c), values.len()));
        }
    }
    let search = ask.search.trim();
    if !search.is_empty() {
        // Its text fields when a form shows the table; else every column.
        let shown: Vec<&str> = match form {
            Some(f) => f.fields.iter().filter(|x| matches!(x.kind.as_str(), "text" | "long_text" | "choice") && t.has(&x.column)).map(|x| x.column.as_str()).collect(),
            None => t.columns.iter().map(|(c, _)| c.as_str()).collect(),
        };
        if !shown.is_empty() {
            let like = format!("%{}%", search.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
            values.push(Sql::Text(like));
            let n = values.len();
            wheres.push(format!("({})", shown.iter().map(|c| format!("{} LIKE ?{n} ESCAPE '\\'", quote(c))).collect::<Vec<_>>().join(" OR ")));
        }
    }
    Ok((if wheres.is_empty() { String::new() } else { format!(" WHERE {}", wheres.join(" AND ")) }, values))
}

/// A page of rows: each its key and its columns, and how many there are in all.
pub fn list(app: &Connection, form: Option<&Form>, t: &Table, ask: &Ask) -> Result<Value, String> {
    let (wheres, values) = chosen(form, t, ask)?;
    let (by, desc) = match ask.order.as_deref().or(form.and_then(|f| f.order.as_deref())) {
        Some(o) => order_of(o).filter(|(c, _)| t.has(c) || *c == t.key).ok_or_else(|| format!("排序要写表“{}”的一列，可以跟 asc 或 desc。", t.name))?,
        None => (t.key.clone(), true),
    };
    let dir = if desc { "DESC" } else { "ASC" };
    let total: i64 = app.query_row(&format!("SELECT count(*) FROM {}{wheres}", quote(&t.name)), values.clone(), |r| r.get(0)).map_err(|e| e.to_string())?;
    let limit = if ask.limit <= 0 { 20 } else { ask.limit.min(MAX_LIMIT) };
    let sql = format!(
        "SELECT {key} AS _hc_key, * FROM {table}{wheres} ORDER BY {by} {dir}, {key} {dir} LIMIT {limit} OFFSET {offset}",
        key = quote(&t.key),
        table = quote(&t.name),
        by = quote(&by),
        offset = ask.offset.max(0),
    );
    let items: Vec<Value> = app
        .prepare(&sql)
        .and_then(|mut s| {
            s.query_map(values, |r| {
                let mut row = read_row(r);
                let key = row.remove("_hc_key").unwrap_or(Value::Null);
                Ok(json!({ "key": key, "row": row }))
            })
            .and_then(|rows| rows.collect())
        })
        .map_err(|e| format!("读不出表“{}”：{e}", t.name))?;
    Ok(json!({ "table": t.name, "key": t.key, "items": items, "total": total }))
}

/// Writes one change: `change` on `app` in a transaction, kept only when its history is kept too. The history
/// entry's number.
// ponytail: two databases, no transaction across them: the row is kept once its history is; a crash between the
// history's write and the row's commit leaves a history entry for a change that is not there (undo then refuses).
fn written(conn: &Connection, app: &Connection, actor: &Actor, t: &Table, undoes: Option<i64>, change: impl FnOnce() -> Result<(Value, Option<Map<String, Value>>, Option<Map<String, Value>>), String>) -> Result<(i64, Value), String> {
    let db = |e: crate::db::Error| e.to_string();
    let tx = app.unchecked_transaction().map_err(db)?;
    let (key, before, after) = change()?;
    let text = |m: &Option<Map<String, Value>>| m.as_ref().map(|m| Value::Object(m.clone()).to_string());
    let id: i64 = conn
        .query_row(
            "INSERT INTO app_history(actor, app_table, row_key, old_row, new_row, undoes) VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING id",
            crate::db::params![actor.name, t.name, key.to_string(), text(&before), text(&after), undoes],
            |r| r.get(0),
        )
        .map_err(db)?;
    tx.commit().map_err(db)?;
    Ok((id, key))
}

fn fail(t: &Table) -> impl Fn(crate::db::Error) -> String + '_ {
    move |e| format!("表“{}”没有改成：{e}", t.name)
}

/// Adds a row with `values`; what it reads like once added.
pub fn add(conn: &Connection, app: &Connection, actor: &Actor, t: &Table, values: &Map<String, Value>) -> Result<Value, String> {
    t.check(values)?;
    let (id, key) = written(conn, app, actor, t, None, || {
        insert(app, t, values)?;
        let rowid: i64 = app.query_row("SELECT last_insert_rowid()", [], |r| r.get(0)).map_err(|e| e.to_string())?;
        let key = key_in(app, t, rowid)?;
        Ok((key.clone(), None, row(app, t, &key)?))
    })?;
    Ok(json!({ "key": key, "row": row(app, t, &key)?, "history": id }))
}

fn insert(app: &Connection, t: &Table, values: &Map<String, Value>) -> Result<(), String> {
    let sql = if values.is_empty() {
        format!("INSERT INTO {} DEFAULT VALUES", quote(&t.name))
    } else {
        let cols: Vec<String> = values.keys().map(|c| quote(c)).collect();
        let marks: Vec<String> = (1..=values.len()).map(|i| format!("?{i}")).collect();
        format!("INSERT INTO {}({}) VALUES ({})", quote(&t.name), cols.join(", "), marks.join(", "))
    };
    let params: Vec<Sql> = values.values().map(param).collect::<Result<_, _>>()?;
    app.execute(&sql, params).map(drop).map_err(fail(t))
}

fn update(app: &Connection, t: &Table, key: &Value, values: &Map<String, Value>) -> Result<(), String> {
    if values.is_empty() {
        return Ok(());
    }
    let sets: Vec<String> = values.keys().enumerate().map(|(i, c)| format!("{} = ?{}", quote(c), i + 1)).collect();
    let sql = format!("UPDATE {} SET {} WHERE {} = ?{}", quote(&t.name), sets.join(", "), quote(&t.key), values.len() + 1);
    let mut params: Vec<Sql> = values.values().map(param).collect::<Result<_, _>>()?;
    params.push(param(key)?);
    app.execute(&sql, params).map(drop).map_err(fail(t))
}

fn gone(t: &Table, key: &Value) -> String {
    format!("表“{}”里没有编号是 {key} 的一行：也许已经被删了。", t.name)
}

/// Changes the columns `values` names of the row `key`; the row as it reads afterwards.
pub fn change(conn: &Connection, app: &Connection, actor: &Actor, t: &Table, key: &Value, values: &Map<String, Value>) -> Result<Value, String> {
    t.check(values)?;
    let key = t.key_of(key);
    let (id, key) = written(conn, app, actor, t, None, || {
        let before = row(app, t, &key)?.ok_or_else(|| gone(t, &key))?;
        update(app, t, &key, values)?;
        // The key itself may be what changed.
        let now = values.get(&t.key).map_or_else(|| key.clone(), |k| t.key_of(k));
        Ok((now.clone(), Some(before), row(app, t, &now)?))
    })?;
    Ok(json!({ "key": key, "row": row(app, t, &key)?, "history": id }))
}

/// Deletes the row `key`.
pub fn delete(conn: &Connection, app: &Connection, actor: &Actor, t: &Table, key: &Value) -> Result<Value, String> {
    let key = t.key_of(key);
    let (id, _) = written(conn, app, actor, t, None, || {
        let before = row(app, t, &key)?.ok_or_else(|| gone(t, &key))?;
        app.execute(&format!("DELETE FROM {} WHERE {} = ?1", quote(&t.name), quote(&t.key)), vec![param(&key)?]).map_err(fail(t))?;
        Ok((key.clone(), Some(before), None))
    })?;
    Ok(json!({ "deleted": key, "history": id }))
}

/// The most rows one change or deletion of many takes at once.
pub const MAX_MANY: usize = 1000;

/// What a change of many rows does to each.
pub enum Many<'a> {
    /// The same values in the columns named, and columns worked out from the row itself: each a SQL expression over
    /// its columns (`round(price * 0.9, 2)`, `upper(name)`), read by the database, never run as a statement.
    Change { values: &'a Map<String, Value>, compute: &'a std::collections::BTreeMap<String, String> },
    Delete,
}

/// Changes or deletes every row `ask` picks, each kept in its history like a change made one row at a time, so
/// each can be taken back: all of them, or none when one cannot be done. More than `MAX_MANY` at once is refused
/// with their number, to be done in parts. What was done: how many rows, and the numbers of their history entries.
pub fn many(conn: &Connection, app: &Connection, actor: &Actor, form: Option<&Form>, t: &Table, ask: &Ask, what: Many) -> Result<Value, String> {
    let db = |e: crate::db::Error| e.to_string();
    if let Many::Change { values, compute } = &what {
        t.check(values)?;
        if let Some(c) = compute.keys().find(|c| !t.has(c)) {
            return Err(format!("表“{}”没有“{c}”这一列。", t.name));
        }
        if values.is_empty() && compute.is_empty() {
            return Err("要写 values（每一行都改成同样的值）或 compute（每一行按自己的列算：{\"price\": \"round(price * 0.9, 2)\"}）。".into());
        }
        // One expression each: nothing that ends it and begins something else.
        if let Some((c, e)) = compute.iter().find(|(_, e)| e.trim().is_empty() || e.len() > 500 || e.contains(';') || e.contains("--") || e.contains("/*")) {
            return Err(format!("compute 里“{c}”的写法“{e}”不行：写一个 SQL 表达式（比如 round(price * 0.9, 2)），不带分号和注释，最长 500 个字符。"));
        }
    }
    let (wheres, picked) = chosen(form, t, ask)?;
    let total: i64 = app.query_row(&format!("SELECT count(*) FROM {}{wheres}", quote(&t.name)), picked.clone(), |r| r.get(0)).map_err(db)?;
    if total as usize > MAX_MANY {
        return Err(format!("选中了 {total} 行，一次最多 {MAX_MANY} 行：把 filter 收窄一些，分几次做。"));
    }
    let keys: Vec<Value> = app
        .prepare(&format!("SELECT {} FROM {}{wheres} ORDER BY 1", quote(&t.key), quote(&t.name)))
        .and_then(|mut s| s.query_map(picked, |r| Ok(r.get_ref(0).map(json_of).unwrap_or(Value::Null))).and_then(|rows| rows.collect()))
        .map_err(db)?;
    // The rows in the system's own data and their history in its database: each kept only when the other is.
    let tx = app.unchecked_transaction().map_err(db)?;
    let kept = conn.savepoint("hc_many").map_err(db)?;
    let text = |m: &Option<Map<String, Value>>| m.as_ref().map(|m| Value::Object(m.clone()).to_string());
    let mut history = vec![];
    for key in &keys {
        let before = row(app, t, key)?.ok_or_else(|| gone(t, key))?;
        let now = match &what {
            Many::Delete => {
                app.execute(&format!("DELETE FROM {} WHERE {} = ?1", quote(&t.name), quote(&t.key)), vec![param(key)?]).map_err(fail(t))?;
                None
            }
            Many::Change { values, compute } => {
                let mut sets: Vec<String> = values.keys().enumerate().map(|(i, c)| format!("{} = ?{}", quote(c), i + 1)).collect();
                sets.extend(compute.iter().map(|(c, e)| format!("{} = ({e})", quote(c))));
                let mut params: Vec<Sql> = values.values().map(param).collect::<Result<_, _>>()?;
                params.push(param(key)?);
                app.execute(&format!("UPDATE {} SET {} WHERE {} = ?{}", quote(&t.name), sets.join(", "), quote(&t.key), params.len()), params).map_err(fail(t))?;
                // The key itself may be what changed.
                let at = values.get(&t.key).map_or_else(|| key.clone(), |k| t.key_of(k));
                let after = row(app, t, &at).ok().flatten().or(row(app, t, key)?);
                if after.as_ref() == Some(&before) {
                    continue;
                }
                after
            }
        };
        let at = now.as_ref().and_then(|r| r.get(&t.key)).cloned().unwrap_or_else(|| key.clone());
        let id: i64 = conn
            .query_row("INSERT INTO app_history(actor, app_table, row_key, old_row, new_row) VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id", crate::db::params![actor.name, t.name, at.to_string(), text(&Some(before)), text(&now)], |r| r.get(0))
            .map_err(db)?;
        history.push(id);
    }
    kept.release().map_err(db)?;
    tx.commit().map_err(db)?;
    let done = match what {
        Many::Delete => "deleted",
        Many::Change { .. } => "changed",
    };
    Ok(json!({ done: history.len(), "picked": keys.len(), "history": history }))
}

/// One kept change, as the row's page lists it.
fn entry(r: &crate::db::Row) -> crate::db::Result<Value> {
    let parse = |s: Option<String>| s.and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(Value::Null);
    let (old, new): (Value, Value) = (parse(r.get(5)?), parse(r.get(6)?));
    let what = match (old.is_null(), new.is_null()) {
        (true, _) => "add",
        (_, true) => "delete",
        _ => "change",
    };
    Ok(json!({ "id": r.get::<_, i64>(0)?, "at": r.get::<_, String>(1)?, "actor": r.get::<_, String>(2)?, "table": r.get::<_, String>(3)?,
        "key": serde_json::from_str::<Value>(&r.get::<_, String>(4)?).unwrap_or(Value::Null), "what": what, "before": old, "after": new,
        "undoes": r.get::<_, Option<i64>>(7)?, "undone": r.get::<_, bool>(8)? }))
}

const ENTRY: &str = "SELECT id, at, actor, app_table, row_key, old_row, new_row, undoes, EXISTS(SELECT 1 FROM app_history u WHERE u.undoes = h.id) FROM app_history h";

/// The changes kept of the row `key`, newest first.
pub fn history(conn: &Connection, t: &Table, key: &Value) -> Result<Value, String> {
    let key = t.key_of(key);
    // ponytail: the 50 newest of one row, and every entry kept for good; trim old ones when a busy table's history
    // grows large.
    let sql = format!("{ENTRY} WHERE app_table = ?1 AND row_key = ?2 ORDER BY id DESC LIMIT 50");
    conn.prepare(&sql)
        .and_then(|mut s| s.query_map(crate::db::params![t.name, key.to_string()], entry).and_then(|rows| rows.collect::<crate::db::Result<Vec<Value>>>()))
        .map(Value::from)
        .map_err(|e| e.to_string())
}

/// Takes back change `id` of table `t`: the row is put back as it was before it, when nothing has changed it since.
/// Taking back is itself a change, kept like any other.
pub fn undo(conn: &Connection, app: &Connection, actor: &Actor, t: &Table, id: i64) -> Result<Value, String> {
    let e = conn.query_row(&format!("{ENTRY} WHERE id = ?1 AND app_table = ?2"), crate::db::params![id, t.name], entry).optional().map_err(|e| e.to_string())?;
    let e = e.ok_or_else(|| format!("表“{}”没有第 {id} 条改动记录。", t.name))?;
    if e["undone"] == true {
        return Err("这次改动已经撤销过了。".into());
    }
    let key = t.key_of(&e["key"]);
    let (before, after) = (e["before"].as_object().cloned(), e["after"].as_object().cloned());
    let (hid, key) = written(conn, app, actor, t, Some(id), || {
        let now = row(app, t, &key)?;
        if now != after {
            return Err("这一行在那次改动之后又被改过：不能直接撤销，先看看它现在的样子。".into());
        }
        match &before {
            // It was added: it goes.
            None => {
                app.execute(&format!("DELETE FROM {} WHERE {} = ?1", quote(&t.name), quote(&t.key)), vec![param(&key)?]).map_err(fail(t))?;
            }
            Some(b) => {
                let b: Map<String, Value> = b.iter().filter(|(c, _)| t.has(c)).map(|(c, v)| (c.clone(), v.clone())).collect();
                match &after {
                    // It was deleted: it comes back whole.
                    None => insert(app, t, &b)?,
                    Some(_) => update(app, t, &key, &b)?,
                }
            }
        }
        let back = before.as_ref().and_then(|b| b.get(&t.key)).map_or_else(|| key.clone(), |k| t.key_of(k));
        Ok((back.clone(), now, row(app, t, &back)?))
    })?;
    Ok(json!({ "undone": id, "key": key, "row": row(app, t, &key)?, "history": hid }))
}

/// `app_rows`: rows of one table of the system's own data, listed, read, added, changed, deleted and taken back,
/// each change kept in the row's history.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppRows {
    /// The table.
    pub table: String,
    /// list (default), get, add, change, delete, history (a row's kept changes), undo (take one back, or several
    /// with change_ids), change_many or delete_many (every row filter and search pick).
    #[serde(default)]
    pub action: Option<String>,
    /// The row's key (its primary key): for get, change, delete and history.
    #[serde(default)]
    pub key: Option<Value>,
    /// Column → value: for add and change.
    #[serde(default)]
    pub values: Option<Map<String, Value>>,
    /// list: text to find in the text fields.
    #[serde(default)]
    pub search: Option<String>,
    /// list: column → the value it must have (null: empty).
    #[serde(default)]
    pub filter: Option<Map<String, Value>>,
    /// list: a column, then asc or desc ("price desc").
    #[serde(default)]
    pub order: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
    /// undo: the number of the change (from history).
    #[serde(default)]
    pub change_id: Option<i64>,
    /// undo: several changes at once (the `history` a change_many or delete_many answered with).
    #[serde(default)]
    pub change_ids: Option<Vec<i64>>,
    /// change_many: column → a SQL expression over the row's own columns ("round(price * 0.9, 2)").
    #[serde(default)]
    pub compute: Option<std::collections::BTreeMap<String, String>>,
    /// change_many, delete_many: true to mean every row of the table, when neither filter nor search is given.
    #[serde(default)]
    pub all: Option<bool>,
}

/// Runs `app_rows` on `app` (the system's own data), keeping history in `conn` (the system's database).
pub fn run(conn: &Connection, app: &Connection, actor: &Actor, a: AppRows) -> Result<Value, String> {
    let t = Table::of(app, a.table.trim())?;
    let key = || a.key.clone().filter(|k| !k.is_null()).ok_or_else(|| "要写 key：那一行的编号（主键）。".to_string());
    let values = || a.values.clone().unwrap_or_default();
    match a.action.as_deref().unwrap_or("list") {
        "list" => {
            let form = form(conn, &t.name)?;
            let ask = Ask { search: a.search.clone().unwrap_or_default(), filter: a.filter.clone().unwrap_or_default(), order: a.order.clone(), limit: a.limit.unwrap_or(20), offset: a.offset.unwrap_or(0) };
            list(app, form.as_ref(), &t, &ask)
        }
        "get" => {
            let k = t.key_of(&key()?);
            row(app, &t, &k)?.map(Value::Object).ok_or_else(|| gone(&t, &k))
        }
        "add" => add(conn, app, actor, &t, &values()),
        "change" => change(conn, app, actor, &t, &key()?, &values()),
        "delete" => delete(conn, app, actor, &t, &key()?),
        "history" => history(conn, &t, &key()?),
        "undo" => match &a.change_ids {
            // The newest first, as they would be taken back by hand; what cannot be taken back is said, the rest is.
            Some(ids) => {
                let (mut undone, mut left) = (vec![], vec![]);
                let mut ids = ids.clone();
                ids.sort_unstable_by(|a, b| b.cmp(a));
                for id in ids.into_iter().take(MAX_MANY) {
                    match undo(conn, app, actor, &t, id) {
                        Ok(_) => undone.push(id),
                        Err(why) => left.push(json!({ "change_id": id, "why": why })),
                    }
                }
                Ok(json!({ "undone": undone, "left": left }))
            }
            None => undo(conn, app, actor, &t, a.change_id.ok_or("要写 change_id：要撤销的那次改动的编号（history 里的 id）；一次撤好几个写 change_ids。")?),
        },
        many @ ("change_many" | "delete_many") => {
            let ask = Ask { search: a.search.clone().unwrap_or_default(), filter: a.filter.clone().unwrap_or_default(), ..Default::default() };
            if ask.filter.is_empty() && ask.search.trim().is_empty() && a.all != Some(true) {
                return Err(format!("{many} 要说改哪些行：写 filter（{{列: 值}}）或 search；真要整张表都动，写 all: true。"));
            }
            let form = form(conn, &t.name)?;
            let (values, compute) = (values(), a.compute.clone().unwrap_or_default());
            let what = if many == "delete_many" { Many::Delete } else { Many::Change { values: &values, compute: &compute } };
            self::many(conn, app, actor, form.as_ref(), &t, &ask, what)
        }
        other => Err(format!("action 只能是 list、get、add、change、delete、history、undo、change_many 或 delete_many，没有“{other}”。")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_are_read_as_written_and_refused_when_wrong() {
        let f = parse(r#"[{"table":"products","title":"产品","title_column":"name","order":"id desc","fields":[
            {"column":"name","label":"名称","kind":"text"},{"column":"kind","kind":"choice","options":["鼓","镲"]},
            {"column":"maker","label":"厂家","kind":"link","to":"makers"}]}]"#)
        .unwrap();
        assert_eq!((f[0].title.as_str(), f[0].fields[1].label.as_str(), f[0].fields[2].to.as_deref()), ("产品", "kind", Some("makers")));
        for bad in [
            "{}",
            r#"[{"table":"a b","fields":[]}]"#,
            r#"[{"table":"t","fields":[{"column":"x","kind":"colour"}]}]"#,
            r#"[{"table":"t","fields":[{"column":"x","kind":"choice"}]}]"#,
            r#"[{"table":"t","fields":[{"column":"x","kind":"link"}]}]"#,
            r#"[{"table":"t","order":"x; drop","fields":[]}]"#,
            r#"[{"table":"_hc_migrations","fields":[]}]"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
