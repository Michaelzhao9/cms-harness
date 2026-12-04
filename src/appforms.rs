//! Forms over a system's own tables (`appdata`): how the back office shows them, and every change made to their
//! rows by hand, kept so that it can be taken back.
//!
//! `_server/forms.json`, among the system's site files (drafted and published like the rest), says which tables of
//! the system's own database the back office shows and how: for each, its plain name, the column a row is called by, the order of the
//! list, and the fields, each a column with a plain label and a kind. A column no field names is not shown; a table
//! no form names is not in the back office; no file, nothing. The AI writes the file with the file tools.
//!
//! A change by hand goes live at once (decision 5 of phase 2): the row is written in the system's own database,
//! whatever its kind, and what it was before and after, who and when, is kept beside it (`_hc_history`), in the same
//! transaction, from where the row's page takes it back with one click. The pages and the `app_rows` tool are one
//! path: the tool.
//!
//! Each column reads as a kind of field (`kind_of`). Bytes are shown as how many there are, and a column the
//! database works out itself is shown as it is: neither is changed by hand. A table without a primary key on a server
//! is listed, never changed (nothing names one of its rows); a key of several columns is written `{"a": 1, "b": 2}`.

use crate::appdata::json_of;
use crate::auth::Actor;
use crate::db::Connection;
use crate::owndb::{Begin, Column, Driver, Ends, Fail, Want};
use serde::Serialize;
use serde_json::{json, Map, Value};

/// The forms file.
pub const FORMS: &str = "_server/forms.json";

/// Where changes by hand were kept before they moved into the system's own database (`_hc_history`), in the
/// system's database: kept for an older version, and brought over once (`adopt`).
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

/// The kind of field a column reads as in `forms.json`, by the database's own type: what the back office takes for
/// a table no form shows, and what `app_data` suggests to whoever writes one. `binary` for bytes, which are shown as
/// how many there are and never changed by hand.
pub fn kind_of(c: &Column) -> &'static str {
    let t = c.kind.as_str();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if c.binary {
        "binary"
    } else if t.ends_with("[]") {
        "text"
    } else if has(&["bool"]) || t == "tinyint(1)" {
        "yes_no"
    } else if has(&["timestamp", "datetime"]) {
        "datetime"
    } else if t.starts_with("date") {
        "date"
    } else if has(&["json", "clob", "mediumtext", "longtext"]) {
        "long_text"
    } else if has(&["int", "serial", "numeric", "decimal", "real", "double", "float"]) && !has(&["interval", "point"]) {
        "number"
    } else {
        "text"
    }
}

/// A whole number, as a key read from an address is taken.
fn whole(c: &Column) -> bool {
    (c.kind.contains("int") || c.kind.contains("serial")) && !c.kind.contains("interval") && !c.kind.contains("point") && !c.kind.ends_with("[]")
}

/// Most rows a list counts: past it, it says there are more.
pub const COUNTED: i64 = 10_000;

/// A table of the system's own database, with its columns and the columns a row is known by.
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    /// Its primary key, in order; SQLite's `rowid` when it has none; empty when nothing names one of its rows (a
    /// table on a server without a primary key): listed, never changed by hand.
    pub key: Vec<String>,
}

impl Table {
    pub fn of(app: &mut dyn Driver, name: &str) -> Result<Table, String> {
        let missing = || format!("系统自己的数据里没有叫“{name}”的表：app_data 列出它有哪些表。");
        if !ident(name) {
            return Err(missing());
        }
        let columns = app.columns(name).map_err(|e| e.said)?;
        if columns.is_empty() {
            return Err(missing());
        }
        let mut keyed: Vec<&Column> = columns.iter().filter(|c| c.key > 0).collect();
        keyed.sort_by_key(|c| c.key);
        let key = match (keyed.as_slice(), app.dialect().row_id) {
            ([], Some(id)) => vec![id.to_string()],
            // A key of bytes reads as how many there are: nothing names a row by it.
            (k, _) if k.iter().any(|c| c.binary) => vec![],
            (k, _) => k.iter().map(|c| c.name.clone()).collect(),
        };
        Ok(Table { name: name.to_string(), columns, key })
    }

    fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    fn has(&self, column: &str) -> bool {
        self.column(column).is_some()
    }

    /// The columns no one changes by hand: bytes, what the database works out itself, and what is only shown.
    fn locked(&self) -> Vec<&str> {
        self.columns.iter().filter(|c| c.binary || c.generated || c.as_text).map(|c| c.name.as_str()).collect()
    }

    /// Its columns as `app_rows` describes them: the database's type, the kind of field, and whether a person may
    /// change it.
    fn described(&self) -> Value {
        self.columns.iter().map(|c| json!({ "name": c.name, "type": c.kind, "kind": kind_of(c), "locked": c.binary || c.generated || c.as_text })).collect()
    }

    /// `values` as they are written: each a column of the table a person may change, a time without a zone in a
    /// column with zones taken as UTC (as the back office shows it).
    fn written(&self, values: &Map<String, Value>) -> Result<Map<String, Value>, String> {
        if self.key.is_empty() {
            return Err(format!("表“{}”没有主键：后台认不出它的哪一行是哪一行，只能看，不能改。要改它，给它加一个主键（写一个迁移）。", self.name));
        }
        let mut out = Map::new();
        for (c, v) in values {
            let Some(col) = self.column(c) else { return Err(format!("表“{}”没有“{c}”这一列。", self.name)) };
            if col.binary || col.generated || col.as_text {
                let why = match (col.binary, col.generated) {
                    (true, _) => "存的是二进制的内容（后台只显示它有多大）".to_string(),
                    (_, true) => "是数据库自己算出来的".to_string(),
                    _ => format!("是 {} 类型，后台只显示它", col.kind),
                };
                return Err(format!("表“{}”的“{c}”列{why}，后台不改它。", self.name));
            }
            let v = match v.as_str() {
                Some(s) if col.kind.contains("with time zone") && zoneless(s) => json!(format!("{s}+00")),
                _ => v.clone(),
            };
            out.insert(c.clone(), v);
        }
        Ok(out)
    }

    /// A column, or the row id, as its name is written in sql.
    fn q(&self, app: &dyn Driver, c: &str) -> String {
        if app.dialect().row_id == Some(c) { c.to_string() } else { app.quote(c) }
    }

    /// What a `SELECT` reads of a row: every column as `Column::read` reads it, and the row id when that is the key.
    fn reads(&self, app: &dyn Driver) -> String {
        let mut out: Vec<String> = self.columns.iter().map(|c| if c.read == app.quote(&c.name) { c.read.clone() } else { format!("{} AS {}", c.read, app.quote(&c.name)) }).collect();
        if let [id] = self.key.as_slice() {
            if !self.has(id) {
                out.push(format!("{id} AS _hc_key"));
            }
        }
        out.join(", ")
    }

    /// What `RETURNING` names to give back a row's key.
    fn key_reads(&self, app: &dyn Driver) -> String {
        self.key.iter().map(|k| if self.has(k) { app.quote(k) } else { format!("{k} AS _hc_key") }).collect::<Vec<_>>().join(", ")
    }

    /// `WHERE` for one row by its key, its marks filled by `key_values`.
    fn by_key(&self, app: &dyn Driver) -> String {
        self.key.iter().map(|k| format!("{} = ?", self.q(app, k))).collect::<Vec<_>>().join(" AND ")
    }

    /// The key as the table holds it: a number for a whole-number column, whatever text an address carried; for a
    /// key of several columns, each by name (an address carries it as JSON).
    pub fn key_of(&self, key: &Value) -> Value {
        let part = |column: &str, v: &Value| {
            let number = self.column(column).is_none_or(whole);
            match v {
                Value::String(s) if number => s.trim().parse::<i64>().map_or_else(|_| v.clone(), Value::from),
                other => other.clone(),
            }
        };
        match self.key.as_slice() {
            [one] => part(one, key),
            [] => key.clone(),
            many => {
                let given = match key {
                    Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                    other => other.clone(),
                };
                Value::Object(many.iter().map(|k| (k.clone(), part(k, &given[k]))).collect())
            }
        }
    }

    /// The values that fill `by_key`'s marks.
    fn key_values(&self, key: &Value) -> Result<Vec<Value>, String> {
        match self.key.as_slice() {
            [] => Err(format!("表“{}”没有主键：后台认不出它的哪一行是哪一行，只能看，不能改。", self.name)),
            [_] => Ok(vec![key.clone()]),
            many => many.iter().map(|k| key.get(k).filter(|v| !v.is_null()).cloned().ok_or_else(|| format!("表“{}”的主键有几列：key 写成 {{{}}}。", self.name, many.iter().map(|k| format!("\"{k}\": …")).collect::<Vec<_>>().join(", ")))).collect(),
        }
    }

    /// A row's key, from what was read of it.
    fn key_from(&self, row: &Map<String, Value>) -> Value {
        match self.key.as_slice() {
            [] => Value::Null,
            [one] => row.get(one).or(row.get("_hc_key")).cloned().unwrap_or(Value::Null),
            many => Value::Object(many.iter().map(|k| (k.clone(), row.get(k).cloned().unwrap_or(Value::Null))).collect()),
        }
    }

    /// Row `key`'s key once `values` are written to it: the key itself may be what changed.
    fn moved(&self, key: &Value, values: &Map<String, Value>) -> Value {
        match self.key.as_slice() {
            [one] => values.get(one).map_or_else(|| key.clone(), |k| self.key_of(k)),
            _ => {
                let mut k = key.clone();
                for c in &self.key {
                    if let (Some(v), Some(o)) = (values.get(c), k.as_object_mut()) {
                        o.insert(c.clone(), v.clone());
                    }
                }
                self.key_of(&k)
            }
        }
    }
}

/// A time written as `YYYY-MM-DD HH:MM[:SS[.fff]]`, with no zone after it.
fn zoneless(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 16 && b[4] == b'-' && b[7] == b'-' && (b[10] == b' ' || b[10] == b'T') && b[13] == b':' && b[11..].iter().all(|c| c.is_ascii_digit() || *c == b':' || *c == b'.')
}

fn said(e: Fail) -> String {
    e.said
}

/// The first row `sql` reads, by column.
fn first(app: &mut dyn Driver, sql: &str, params: &[Value]) -> Result<Option<Map<String, Value>>, String> {
    let (rows, _) = app.run(sql, params, Want::One).map_err(said)?;
    Ok(rows.as_array().and_then(|r| r.first()).and_then(|r| r.as_object().cloned()))
}

/// A number a database handed back, as JSON or as its text.
fn number(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(0)
}

/// One row read by its key: every column, by name.
fn row(app: &mut dyn Driver, t: &Table, key: &Value) -> Result<Option<Map<String, Value>>, String> {
    let sql = format!("SELECT {} FROM {} WHERE {}", t.reads(app), app.quote(&t.name), t.by_key(app));
    Ok(first(app, &sql, &t.key_values(key)?)?.map(|mut r| {
        r.remove("_hc_key");
        r
    }))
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
/// in the text fields a form shows (every column but bytes when the table has no form).
fn chosen(app: &dyn Driver, form: Option<&Form>, t: &Table, ask: &Ask) -> Result<(String, Vec<Value>), String> {
    let mut wheres = vec![];
    let mut values: Vec<Value> = vec![];
    if let Some(c) = ask.filter.keys().find(|c| !t.has(c)) {
        return Err(format!("表“{}”没有“{c}”这一列。", t.name));
    }
    for (c, v) in &ask.filter {
        if v.is_null() {
            wheres.push(format!("{} IS NULL", app.quote(c)));
        } else {
            values.push(v.clone());
            wheres.push(format!("{} = ?", app.quote(c)));
        }
    }
    let search = ask.search.trim();
    if !search.is_empty() {
        let shown: Vec<&Column> = match form {
            Some(f) => f.fields.iter().filter(|x| matches!(x.kind.as_str(), "text" | "long_text" | "choice")).filter_map(|x| t.column(&x.column)).filter(|c| !c.binary).collect(),
            None => t.columns.iter().filter(|c| !c.binary).collect(),
        };
        if !shown.is_empty() {
            let like = format!("%{}%", search.replace('!', "!!").replace('%', "!%").replace('_', "!_"));
            let like_op = app.dialect().like;
            wheres.push(format!("({})", shown.iter().map(|c| format!("{} {like_op} ? ESCAPE '!'", c.text)).collect::<Vec<_>>().join(" OR ")));
            values.extend(shown.iter().map(|_| json!(like)));
        }
    }
    Ok((if wheres.is_empty() { String::new() } else { format!(" WHERE {}", wheres.join(" AND ")) }, values))
}

/// How many rows `wheres` picks, counted to `most` at most: past it, (`most`, true). A count that stops there reads
/// at most that many entries of an index, however long the table.
fn counted(app: &mut dyn Driver, t: &Table, wheres: &str, values: &[Value], most: i64) -> Result<(i64, bool), String> {
    let sql = format!("SELECT count(*) AS n FROM (SELECT 1 AS x FROM {}{wheres} LIMIT {}) AS c", app.quote(&t.name), most + 1);
    let n = first(app, &sql, values)?.map_or(0, |r| number(&r["n"]));
    Ok((n.min(most), n > most))
}

/// How many rows table `table` has, to `COUNTED` at most: past it, (`COUNTED`, true).
pub fn count(app: &mut dyn Driver, table: &str) -> Result<(i64, bool), String> {
    let t = Table { name: table.to_string(), columns: vec![], key: vec![] };
    counted(app, &t, "", &[], COUNTED)
}

/// A page of rows: each its key and its columns, and how many there are in all (to `COUNTED`; `more` past it).
pub fn list(app: &mut dyn Driver, form: Option<&Form>, t: &Table, ask: &Ask) -> Result<Value, String> {
    let (wheres, values) = chosen(app, form, t, ask)?;
    let (by, desc) = match ask.order.as_deref().or(form.and_then(|f| f.order.as_deref())) {
        Some(o) => order_of(o).filter(|(c, _)| t.has(c) || t.key.contains(c)).ok_or_else(|| format!("排序要写表“{}”的一列，可以跟 asc 或 desc。", t.name))?,
        None => (t.key.first().cloned().unwrap_or_default(), true),
    };
    let dir = if desc { "DESC" } else { "ASC" };
    // The order asked for, then the key: a page holds the same rows each time it is read.
    let mut order: Vec<String> = vec![];
    for c in std::iter::once(&by).chain(&t.key).filter(|c| !c.is_empty()) {
        let c = format!("{} {dir}", t.q(app, c));
        if !order.contains(&c) {
            order.push(c);
        }
    }
    let (total, more) = counted(app, t, &wheres, &values, COUNTED)?;
    let limit = if ask.limit <= 0 { 20 } else { ask.limit.min(MAX_LIMIT) };
    let sql = format!(
        "SELECT {} FROM {}{wheres}{} LIMIT {limit} OFFSET {}",
        t.reads(app),
        app.quote(&t.name),
        if order.is_empty() { String::new() } else { format!(" ORDER BY {}", order.join(", ")) },
        ask.offset.max(0),
    );
    let (rows, _) = app.run(&sql, &values, Want::All).map_err(|e| format!("读不出表“{}”：{}", t.name, e.said))?;
    let items: Vec<Value> = rows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|r| {
            let key = t.key_from(r);
            let mut row = r.clone();
            row.remove("_hc_key");
            json!({ "key": key, "row": row })
        })
        .collect();
    let key = match t.key.as_slice() {
        [] => Value::Null,
        [one] => json!(one),
        many => json!(many),
    };
    Ok(json!({ "table": t.name, "key": key, "items": items, "total": total, "more": more, "columns": t.described(), "locked": t.locked() }))
}

/// Where a change asks after its commit, should the commit get no answer (`Driver::committed`): a new connection to
/// the same database, and the environment's name, which begins each commit's own (`appdata::Own::new`).
pub struct After<'a> {
    pub pool: &'a crate::owndb::Pool,
    pub harness: &'a str,
}

impl After<'_> {
    /// Commits the open transaction, which wrote a change and its history entries `noted`. A commit that got no
    /// answer is asked after by its ticket on a new connection, for `SETTLE` at most; one still not known then is
    /// said not known, never not made: the entries were written with the change, kept with it or not at all, and
    /// tell later which it was.
    fn commit(&self, app: &mut dyn Driver, t: &Table, noted: &[i64]) -> Result<(), String> {
        // Thirty-two characters, as `appdata::Own::new` names a run's commit.
        let id = match self.harness {
            "" => format!("{:032x}", rand::random::<u128>()),
            named => format!("{named}.{:023x}", rand::random::<u128>() >> 36),
        };
        let ticket = app.ticket(&id, None);
        let e = match app.commit() {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        if e.ends == Ends::Unknown {
            match ticket.as_deref().and_then(|k| crate::appdata::asked(self.pool, k)) {
                Some(true) => return Ok(()),
                Some(false) => {}
                // Nothing written: nothing lost either way.
                None if noted.is_empty() => return Ok(()),
                None => {
                    let (first, n) = (noted[0], noted.len());
                    let which = if n == 1 { format!("这次改动在改动记录里是第 {first} 条") } else { format!("这次 {n} 行的改动，第一条改动记录是第 {first} 条") };
                    return Err(format!("表“{}”可能改成了，也可能没有：{}，现在问不到。{which}：改动记录里有它，就是改成了；没有，就是没改成。查到以前不要再做一次。", t.name, e.said));
                }
            }
        }
        Err(format!("表“{}”没有改成：{}", t.name, e.said))
    }
}

/// Writes one change: `change` in a transaction of the system's own database, with the entry that keeps it in the
/// same transaction, kept together or not at all. The entry's number, and the row's key.
fn written(app: &mut dyn Driver, unanswered: &After, actor: &Actor, t: &Table, undoes: Option<i64>, change: impl FnOnce(&mut dyn Driver) -> Result<(Value, Option<Map<String, Value>>, Option<Map<String, Value>>), String>) -> Result<(i64, Value), String> {
    app.begin(Begin::Write).map_err(said)?;
    let done = change(app).and_then(|(key, before, after)| Ok((note(app, actor, t, &key, before.as_ref(), after.as_ref(), undoes)?, key)));
    match done {
        Ok(done) => {
            unanswered.commit(app, t, &[done.0])?;
            Ok(done)
        }
        Err(e) => {
            app.rollback();
            Err(e)
        }
    }
}

/// Keeps one change of row `key` in `_hc_history`: who, when, the row before and after. Its number.
fn note(app: &mut dyn Driver, actor: &Actor, t: &Table, key: &Value, before: Option<&Map<String, Value>>, after: Option<&Map<String, Value>>, undoes: Option<i64>) -> Result<i64, String> {
    let text = |m: Option<&Map<String, Value>>| m.map_or(Value::Null, |m| json!(Value::Object(m.clone()).to_string()));
    let params = [json!(crate::appdata::now("%Y-%m-%d %H:%M:%S")), json!(actor.name), json!(t.name), json!(key.to_string()), text(before), text(after), json!(undoes)];
    let sql = "INSERT INTO _hc_history(at, actor, app_table, row_key, old_row, new_row, undoes) VALUES (?, ?, ?, ?, ?, ?, ?)";
    match app.dialect().returning {
        true => Ok(first(app, &format!("{sql} RETURNING id"), &params)?.map_or(0, |r| number(&r["id"]))),
        false => Ok(number(&app.run(sql, &params, Want::Run).map_err(said)?.0["last_id"])),
    }
}

fn fail(t: &Table) -> impl Fn(Fail) -> String + '_ {
    move |e| format!("表“{}”没有改成：{}", t.name, e.said)
}

/// Adds a row with `values`; what it reads like once added.
pub fn add(app: &mut dyn Driver, unanswered: &After, actor: &Actor, t: &Table, values: &Map<String, Value>) -> Result<Value, String> {
    let values = t.written(values)?;
    let (id, key) = written(app, unanswered, actor, t, None, |app| {
        let key = insert(app, t, &values, false)?;
        let after = row(app, t, &key)?;
        Ok((key, None, after))
    })?;
    // Kept: a read after it that fails (on the connection a commit's lost answer went with) does not unsay it.
    Ok(json!({ "key": key, "row": row(app, t, &key).ok().flatten(), "history": id }))
}

/// Adds a row, `back`: one put back as it was, its key included. Its key.
fn insert(app: &mut dyn Driver, t: &Table, values: &Map<String, Value>, back: bool) -> Result<Value, String> {
    let d = app.dialect();
    let sql = if values.is_empty() {
        format!("INSERT INTO {} {}", app.quote(&t.name), d.defaults)
    } else {
        let cols: Vec<String> = values.keys().map(|c| app.quote(c)).collect();
        let marks = vec!["?"; values.len()].join(", ");
        format!("INSERT INTO {}({}){} VALUES ({marks})", app.quote(&t.name), cols.join(", "), if back { d.overriding } else { "" })
    };
    let params: Vec<Value> = values.values().cloned().collect();
    if d.returning {
        let sql = format!("{sql} RETURNING {}", t.key_reads(app));
        let made = first(app, &sql, &params).map_err(|e| format!("表“{}”没有改成：{e}", t.name))?;
        return Ok(made.map_or(Value::Null, |r| t.key_from(&r)));
    }
    let (done, _) = app.run(&sql, &params, Want::Run).map_err(fail(t))?;
    // No `RETURNING`: the key as it was given, or the number the database made for it.
    match t.key.as_slice() {
        k if k.iter().all(|c| values.contains_key(c)) => Ok(t.key_of(&t.key_from(values))),
        [_] => Ok(done["last_id"].clone()),
        _ => Err(format!("表“{}”加上了一行，但读不出它的主键：主键的每一列都写上值。", t.name)),
    }
}

fn update(app: &mut dyn Driver, t: &Table, key: &Value, values: &Map<String, Value>) -> Result<(), String> {
    if values.is_empty() {
        return Ok(());
    }
    let sets: Vec<String> = values.keys().map(|c| format!("{} = ?", app.quote(c))).collect();
    let sql = format!("UPDATE {} SET {} WHERE {}", app.quote(&t.name), sets.join(", "), t.by_key(app));
    let mut params: Vec<Value> = values.values().cloned().collect();
    params.extend(t.key_values(key)?);
    app.run(&sql, &params, Want::Run).map(drop).map_err(fail(t))
}

/// Deletes row `key`, `before` it as read: refused when it holds bytes, which a deletion taken back could not put back.
fn remove(app: &mut dyn Driver, t: &Table, key: &Value, before: &Map<String, Value>) -> Result<(), String> {
    if let Some(c) = t.columns.iter().find(|c| c.binary && !before.get(&c.name).unwrap_or(&Value::Null).is_null()) {
        return Err(format!("表“{}”的这一行在“{}”列里存着二进制的内容：后台删了它就放不回来，所以不删。要删写在函数或迁移里。", t.name, c.name));
    }
    let sql = format!("DELETE FROM {} WHERE {}", app.quote(&t.name), t.by_key(app));
    app.run(&sql, &t.key_values(key)?, Want::Run).map(drop).map_err(fail(t))
}

fn gone(t: &Table, key: &Value) -> String {
    format!("表“{}”里没有编号是 {key} 的一行：也许已经被删了。", t.name)
}

/// Changes the columns `values` names of the row `key`; the row as it reads afterwards.
pub fn change(app: &mut dyn Driver, unanswered: &After, actor: &Actor, t: &Table, key: &Value, values: &Map<String, Value>) -> Result<Value, String> {
    let values = t.written(values)?;
    let key = t.key_of(key);
    let (id, key) = written(app, unanswered, actor, t, None, |app| {
        let before = row(app, t, &key)?.ok_or_else(|| gone(t, &key))?;
        update(app, t, &key, &values)?;
        let now = t.moved(&key, &values);
        Ok((now.clone(), Some(before), row(app, t, &now)?))
    })?;
    // Kept: a read after it that fails (on the connection a commit's lost answer went with) does not unsay it.
    Ok(json!({ "key": key, "row": row(app, t, &key).ok().flatten(), "history": id }))
}

/// Deletes the row `key`.
pub fn delete(app: &mut dyn Driver, unanswered: &After, actor: &Actor, t: &Table, key: &Value) -> Result<Value, String> {
    t.written(&Map::new())?;
    let key = t.key_of(key);
    let (id, _) = written(app, unanswered, actor, t, None, |app| {
        let before = row(app, t, &key)?.ok_or_else(|| gone(t, &key))?;
        remove(app, t, &key, &before)?;
        Ok((key.clone(), Some(before), None))
    })?;
    Ok(json!({ "deleted": key, "history": id }))
}

/// The most rows one change or deletion of many takes at once.
pub const MAX_MANY: usize = 1000;

/// Said of every read and write of the Data pages (`app_rows`) on a system whose own database is reached through
/// `odbc:`: not done there yet (yes/no and times are read and bound as other kinds), so refused, never half done.
pub const NOT_THROUGH_ODBC: &str = "这个系统自己的数据库经 odbc: 连接，后台的数据页（和 app_rows）在上面还不能用；这些表可以在函数里读写。";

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
pub fn many(app: &mut dyn Driver, unanswered: &After, actor: &Actor, form: Option<&Form>, t: &Table, ask: &Ask, what: Many) -> Result<Value, String> {
    let values = match &what {
        Many::Change { values, compute } => {
            let values = t.written(values)?;
            if let Some(c) = compute.keys().find(|c| !t.has(c)) {
                return Err(format!("表“{}”没有“{c}”这一列。", t.name));
            }
            t.written(&compute.keys().map(|c| (c.clone(), Value::Null)).collect())?;
            if values.is_empty() && compute.is_empty() {
                return Err("要写 values（每一行都改成同样的值）或 compute（每一行按自己的列算：{\"price\": \"round(price * 0.9, 2)\"}）。".into());
            }
            // One expression each: nothing that ends it and begins something else.
            if let Some((c, e)) = compute.iter().find(|(_, e)| e.trim().is_empty() || e.len() > 500 || e.contains(';') || e.contains("--") || e.contains("/*")) {
                return Err(format!("compute 里“{c}”的写法“{e}”不行：写一个 SQL 表达式（比如 round(price * 0.9, 2)），不带分号和注释，最长 500 个字符。"));
            }
            if let Some(c) = compute.iter().find(|(_, e)| crate::appdata::names_harness(e)).map(|(c, _)| c) {
                return Err(format!("compute 里“{c}”不能碰 harness 自己的表（_hc_ 开头的），名字也不能写成 U&\"…\"（Unicode 转义）。"));
            }
            values
        }
        Many::Delete => t.written(&Map::new())?,
    };
    let (wheres, picked) = chosen(app, form, t, ask)?;
    let (total, more) = counted(app, t, &wheres, &picked, COUNTED)?;
    if more || total as usize > MAX_MANY {
        let total = if more { format!("超过 {total}") } else { total.to_string() };
        return Err(format!("选中了 {total} 行，一次最多 {MAX_MANY} 行：把 filter 收窄一些，分几次做。"));
    }
    let order: Vec<String> = t.key.iter().map(|k| t.q(app, k)).collect();
    let sql = format!("SELECT {} FROM {}{wheres} ORDER BY {}", t.key_reads(app), app.quote(&t.name), order.join(", "));
    let (rows, _) = app.run(&sql, &picked, Want::All).map_err(said)?;
    let keys: Vec<Value> = rows.as_array().into_iter().flatten().filter_map(Value::as_object).map(|r| t.key_from(r)).collect();
    // The rows and their history in the system's own database, in one transaction: each kept only when the other is.
    app.begin(Begin::Write).map_err(said)?;
    let done = (|| -> Result<Vec<i64>, String> {
        let mut history = vec![];
        for key in &keys {
            let before = row(app, t, key)?.ok_or_else(|| gone(t, key))?;
            let now = match &what {
                Many::Delete => {
                    remove(app, t, key, &before)?;
                    None
                }
                Many::Change { compute, .. } => {
                    let mut sets: Vec<String> = values.keys().map(|c| format!("{} = ?", app.quote(c))).collect();
                    sets.extend(compute.iter().map(|(c, e)| format!("{} = ({e})", app.quote(c))));
                    let mut params: Vec<Value> = values.values().cloned().collect();
                    params.extend(t.key_values(key)?);
                    let sql = format!("UPDATE {} SET {} WHERE {}", app.quote(&t.name), sets.join(", "), t.by_key(app));
                    app.run(&sql, &params, Want::Run).map_err(fail(t))?;
                    let at = t.moved(key, &values);
                    let after = row(app, t, &at)?;
                    if after.as_ref() == Some(&before) {
                        continue;
                    }
                    after
                }
            };
            let at = now.as_ref().map_or_else(|| key.clone(), |r| t.key_from(r));
            history.push(note(app, actor, t, &at, Some(&before), now.as_ref(), None)?);
        }
        Ok(history)
    })();
    let history = match done {
        Ok(h) => h,
        Err(e) => {
            app.rollback();
            return Err(e);
        }
    };
    unanswered.commit(app, t, &history)?;
    let done = match what {
        Many::Delete => "deleted",
        Many::Change { .. } => "changed",
    };
    Ok(json!({ done: history.len(), "picked": keys.len(), "history": history }))
}

/// One kept change, as the row's page lists it.
fn entry(r: &Map<String, Value>) -> Value {
    let parse = |v: &Value| v.as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()).unwrap_or(Value::Null);
    let (old, new) = (parse(&r["old_row"]), parse(&r["new_row"]));
    let what = match (old.is_null(), new.is_null()) {
        (true, _) => "add",
        (_, true) => "delete",
        _ => "change",
    };
    let undoes = r.get("undoes").filter(|v| !v.is_null()).map(number);
    json!({ "id": number(&r["id"]), "at": r["at"], "actor": r["actor"], "table": r["app_table"], "key": parse(&r["row_key"]), "what": what,
        "before": old, "after": new, "undoes": undoes, "undone": number(&r["undone"]) > 0 })
}

const ENTRY: &str = "SELECT id, at, actor, app_table, row_key, old_row, new_row, undoes, (SELECT count(*) FROM _hc_history u WHERE u.undoes = h.id) AS undone FROM _hc_history h";

/// The changes kept of the row `key`, newest first.
pub fn history(app: &mut dyn Driver, t: &Table, key: &Value) -> Result<Value, String> {
    let key = t.key_of(key);
    // ponytail: the 50 newest of one row, and every entry kept for good; trim old ones when a busy table's history
    // grows large.
    let sql = format!("{ENTRY} WHERE app_table = ? AND row_key = ? ORDER BY id DESC LIMIT 50");
    let (rows, _) = app.run(&sql, &[json!(t.name), json!(key.to_string())], Want::All).map_err(said)?;
    Ok(rows.as_array().into_iter().flatten().filter_map(Value::as_object).map(entry).collect())
}

/// Takes back change `id` of table `t`: the row is put back as it was before it, when nothing has changed it since.
/// Taking back is itself a change, kept like any other.
pub fn undo(app: &mut dyn Driver, unanswered: &After, actor: &Actor, t: &Table, id: i64) -> Result<Value, String> {
    t.written(&Map::new())?;
    let e = first(app, &format!("{ENTRY} WHERE id = ? AND app_table = ?"), &[json!(id), json!(t.name)])?;
    let e = entry(&e.ok_or_else(|| format!("表“{}”没有第 {id} 条改动记录。", t.name))?);
    if e["undone"] == true {
        return Err("这次改动已经撤销过了。".into());
    }
    let key = t.key_of(&e["key"]);
    let (before, after) = (e["before"].as_object().cloned(), e["after"].as_object().cloned());
    let (hid, key) = written(app, unanswered, actor, t, Some(id), |app| {
        let now = row(app, t, &key)?;
        if now != after {
            return Err("这一行在那次改动之后又被改过：不能直接撤销，先看看它现在的样子。".into());
        }
        match &before {
            // It was added: it goes.
            None => remove(app, t, &key, now.as_ref().unwrap_or(&Map::new()))?,
            Some(b) => {
                // What a person may write; bytes and what the database works out stay as they are.
                let locked = t.locked();
                let b: Map<String, Value> = b.iter().filter(|(c, _)| t.has(c) && !locked.contains(&c.as_str())).map(|(c, v)| (c.clone(), v.clone())).collect();
                match &now {
                    // It was deleted: it comes back whole, with its own key, a number SQLite gave it (`rowid`) too.
                    None => {
                        let mut b = b;
                        if let [id] = t.key.as_slice() {
                            if !t.has(id) {
                                b.insert(id.clone(), key.clone());
                            }
                        }
                        drop(insert(app, t, &b, true)?)
                    }
                    // Only what the change changed: a key the database numbers itself (`GENERATED ALWAYS`) is
                    // never written, not even with its own value.
                    Some(now) => update(app, t, &key, &b.into_iter().filter(|(c, v)| now.get(c) != Some(v)).collect())?,
                }
            }
        }
        let back = match &before {
            Some(b) if t.key.iter().all(|k| b.contains_key(k)) => t.key_of(&t.key_from(b)),
            _ => key.clone(),
        };
        Ok((back.clone(), now, row(app, t, &back)?))
    })?;
    Ok(json!({ "undone": id, "key": key, "row": row(app, t, &key).ok().flatten(), "history": hid }))
}

/// Changes kept by an older version, in the system's database (`app_history`), brought over once into its own
/// database, where they are kept now: on SQLite, the only kind forms were used on then. What was there stays, for
/// an older version to go on reading.
fn adopt(conn: &Connection, app: &mut dyn Driver) -> Result<(), String> {
    if app.kind() != "SQLite" || !conn.query_row("SELECT EXISTS(SELECT 1 FROM app_history)", [], |r| r.get::<_, bool>(0)).unwrap_or(false) {
        return Ok(());
    }
    // Brought over already: looked at without taking the write lock, which every later call would wait for.
    if first(app, "SELECT 1 AS had FROM _hc_history LIMIT 1", &[])?.is_some() {
        return Ok(());
    }
    app.begin(Begin::Write).map_err(said)?;
    let brought = (|| -> Result<(), String> {
        if first(app, "SELECT 1 AS had FROM _hc_history LIMIT 1", &[])?.is_some() {
            return Ok(());
        }
        let old: Vec<Vec<Value>> = conn
            .prepare("SELECT id, at, actor, app_table, row_key, old_row, new_row, undoes FROM app_history ORDER BY id")
            .and_then(|mut s| s.query_map([], |r| (0..8).map(|i| r.get_ref(i).map(json_of)).collect()).and_then(|rows| rows.collect()))
            .map_err(|e| e.to_string())?;
        for r in old {
            app.run("INSERT INTO _hc_history(id, at, actor, app_table, row_key, old_row, new_row, undoes) VALUES (?, ?, ?, ?, ?, ?, ?, ?)", &r, Want::Run).map_err(said)?;
        }
        Ok(())
    })();
    match brought {
        Ok(()) => app.commit().map_err(said),
        Err(e) => {
            app.rollback();
            Err(e)
        }
    }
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

/// Runs `app_rows` on `app` (the system's own database, whatever its kind, where its history is kept too); `conn`
/// is the system's database, where its forms are.
pub fn run(conn: &Connection, app: &mut dyn Driver, unanswered: &After, actor: &Actor, a: AppRows) -> Result<Value, String> {
    adopt(conn, app)?;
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
        "add" => add(app, unanswered, actor, &t, &values()),
        "change" => change(app, unanswered, actor, &t, &key()?, &values()),
        "delete" => delete(app, unanswered, actor, &t, &key()?),
        "history" => history(app, &t, &key()?),
        "undo" => match &a.change_ids {
            // The newest first, as they would be taken back by hand; what cannot be taken back is said, the rest is.
            Some(ids) => {
                let (mut undone, mut left) = (vec![], vec![]);
                let mut ids = ids.clone();
                ids.sort_unstable_by(|a, b| b.cmp(a));
                for id in ids.into_iter().take(MAX_MANY) {
                    match undo(app, unanswered, actor, &t, id) {
                        Ok(_) => undone.push(id),
                        Err(why) => left.push(json!({ "change_id": id, "why": why })),
                    }
                }
                Ok(json!({ "undone": undone, "left": left }))
            }
            None => undo(app, unanswered, actor, &t, a.change_id.ok_or("要写 change_id：要撤销的那次改动的编号（history 里的 id）；一次撤好几个写 change_ids。")?),
        },
        many @ ("change_many" | "delete_many") => {
            let ask = Ask { search: a.search.clone().unwrap_or_default(), filter: a.filter.clone().unwrap_or_default(), ..Default::default() };
            if ask.filter.is_empty() && ask.search.trim().is_empty() && a.all != Some(true) {
                return Err(format!("{many} 要说改哪些行：写 filter（{{列: 值}}）或 search；真要整张表都动，写 all: true。"));
            }
            let form = form(conn, &t.name)?;
            let (values, compute) = (values(), a.compute.clone().unwrap_or_default());
            let what = if many == "delete_many" { Many::Delete } else { Many::Change { values: &values, compute: &compute } };
            self::many(app, unanswered, actor, form.as_ref(), &t, &ask, what)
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
