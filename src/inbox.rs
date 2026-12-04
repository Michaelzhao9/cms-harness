//! A handed-over site's own forms, answered. When a site is recognized, a form its pages post to an address of
//! the site that nothing answers (a script of the old server that did not come with the files) is given a back
//! end, as a builder would write it (`appdata`): a table each sending is a row of (a migration), a function that
//! keeps it and sends the visitor back to the page they sent it from, the route that runs that function at the
//! form's address with its lines in the interface description, and the table's form in the admin (`appforms`),
//! under the name the page gives the form. All are drafts, published with the rest: nothing answers a visitor
//! before. The page is never changed.
//!
//! Not drafted: a form sent elsewhere or with GET (a search), one an address of the system or the harness already
//! answers, one with a password (it would be kept where the admin lists it), one a surface's pages send (only the
//! site itself is the system's own address space), one on a database of another kind than SQLite (its table is
//! made otherwise). A file sent with a form is not kept. What was drafted is kept in the lens (`KEY`), so that
//! recognizing again drafts nothing twice and a route a person took away stays away.

use crate::appdata::{INTERFACE, MIGRATIONS, ROUTES};
use crate::appforms::FORMS;
use crate::db::Connection;
use crate::site::Mode;
use serde_json::{json, Value};
use std::collections::HashSet;

/// The lens's record of the forms given a back end: `[{ "form": "POST /send.php", "table", "name", "fields":
/// [{ "column", "label", "kind" }] }]`.
pub const KEY: &str = "inboxes";
/// Most fields of one form kept.
const MAX_FIELDS: usize = 50;
/// The columns every table has besides the form's own.
const SENT: &str = "提交时间";
const PAGE: &str = "页面";

/// What recognizing drafts for a surface's forms (`plan`): the files, the lens's new entries, and why a form
/// that looked like one to answer was not given a back end (by its place among the forms).
#[derive(Default)]
pub struct Plan {
    pub files: Vec<(String, String)>,
    pub entries: Vec<Value>,
    pub why: Vec<(usize, String)>,
}

/// `name` as a table's or a column's: lower-case letters, digits and `_`, never empty or starting with a digit.
fn ident(name: &str, or: &str) -> String {
    let words: Vec<String> = name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_ascii_lowercase).collect();
    let out: String = words.join("_").chars().take(40).collect();
    let out = out.trim_end_matches('_');
    match out.chars().next() {
        None => or.to_string(),
        Some(c) if c.is_ascii_digit() || out.starts_with("sqlite_") => format!("f_{out}"),
        Some(_) => out.to_string(),
    }
}

/// The paths of the system's drafted files under `prefix`.
fn paths(conn: &Connection, prefix: &str) -> Result<Vec<String>, String> {
    conn.prepare("SELECT path FROM site_files WHERE substr(path, 1, length(?1)) = ?1 AND draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL ORDER BY path")
        .and_then(|mut s| s.query_map([prefix], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .map_err(|e| format!("读取站点文件失败：{e}"))
}

/// A JSON list among the system's drafted files (`[]` for none); `None` when it is there but no list.
fn list_in(conn: &Connection, path: &str) -> Result<Option<Vec<Value>>, String> {
    Ok(match crate::site::file(conn, Mode::Preview, path)? {
        None => Some(vec![]),
        Some(text) => serde_json::from_str::<Value>(&text).ok().and_then(|v| v.as_array().cloned()),
    })
}

/// What to draft for the `forms` recognizing found on surface `end` of system `system` (`recognize`'s summary),
/// the lens (`lens`) saying which were given a back end before. Reads, writes nothing.
pub fn plan(conn: &Connection, system: &str, end: &str, forms: &Value, lens: &Value) -> Result<Plan, String> {
    let mut out = Plan::default();
    let had: Vec<&str> = lens[KEY].as_array().into_iter().flatten().filter_map(|h| h["form"].as_str()).collect();
    let routes = crate::appdata::routes(conn, false).ok().flatten().unwrap_or_default();
    let mut todo = vec![];
    for (i, f) in forms.as_array().into_iter().flatten().enumerate() {
        let (action, to) = (f["action"].as_str().unwrap_or_default(), f["to"].as_str().unwrap_or_default());
        // An address as a route names one: a path, no pattern, nothing that is code or a new line in a file.
        let plain = to.starts_with('/') && to.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._~%-".contains(&b));
        if f["method"] != "POST" || f["elsewhere"] == true || had.contains(&action) || !plain {
            continue;
        }
        // Answered already: by the harness, a function, or a route of the system.
        let rel = to.trim_start_matches('/');
        if crate::appdata::reserved(to) || ["api/v1/", "account/"].iter().any(|p| rel.starts_with(p)) || crate::func::file_of(conn, Mode::Preview, to).is_some() || crate::appdata::find(&routes, "POST", to).is_some() {
            continue;
        }
        let fields: Vec<&Value> = f["fields"].as_array().into_iter().flatten().collect();
        let why = if fields.iter().any(|x| x["type"] == "password") {
            Some("这个表单有密码框：不替它存，免得密码存在后台人人看得见的地方。要接住它，请让 AI 写它的后端。".to_string())
        } else if !end.is_empty() {
            Some("这个端的表单没有自动接上：只有网站本身的表单会自动接上。要接住它，请让 AI 写它的后端。".to_string())
        } else if crate::appdata::kind(system) != "SQLite" {
            Some(format!("这个系统的数据在 {} 上：表单没有自动接上。要接住它，请让 AI 写它的后端。", crate::appdata::kind(system)))
        } else {
            None
        };
        match why {
            Some(w) => out.why.push((i, w)),
            None => todo.push((i, f)),
        }
    }
    if todo.is_empty() {
        return Ok(out);
    }
    let (Some(mut routes), Some(mut shown)) = (list_in(conn, ROUTES)?, list_in(conn, FORMS)?) else {
        let w = format!("{ROUTES} 或 {FORMS} 不是一个 JSON 列表：表单没有自动接上。改好它们再认一次。");
        out.why.extend(todo.iter().map(|(i, _)| (*i, w.clone())));
        return Ok(out);
    };
    // The names taken: tables a migration or a form names, functions there are.
    let migrations = paths(conn, MIGRATIONS)?;
    let mut texts = String::new();
    for m in &migrations {
        texts.push_str(&crate::site::file(conn, Mode::Preview, m)?.unwrap_or_default().to_ascii_lowercase());
    }
    let functions: HashSet<String> = paths(conn, "_server/_fn/")?.into_iter().collect();
    let mut taken: HashSet<String> = shown.iter().filter_map(|s| s["table"].as_str().map(String::from)).collect();
    let mut described = crate::site::file(conn, Mode::Preview, INTERFACE)?.unwrap_or_else(|| "# 接口说明\n".into());
    let (mut next, width) = migrations
        .iter()
        .filter_map(|m| {
            let digits: String = m[MIGRATIONS.len()..].chars().take_while(char::is_ascii_digit).collect();
            Some((digits.parse::<u64>().ok()?, digits.len()))
        })
        .max()
        .map_or((1, 3), |(n, w)| (n + 1, w.max(3)));
    for (_, f) in todo {
        let to = f["to"].as_str().unwrap_or_default();
        let stem = to.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        let stem = ident(stem.split('.').next().unwrap_or_default(), "form");
        let mut table = format!("inbox_{stem}");
        let mut k = 2;
        while taken.contains(&table) || texts.contains(&table) || functions.contains(&format!("_server/_fn/{table}.js")) {
            table = format!("inbox_{stem}_{k}");
            k += 1;
        }
        taken.insert(table.clone());
        // The form's own fields, each a column; a file is not kept.
        let mut used: HashSet<String> = ["id", "sent_at", "page"].map(String::from).into();
        let mut columns: Vec<(String, String, String, &str)> = vec![];
        for x in f["fields"].as_array().into_iter().flatten().filter(|x| x["type"] != "file").take(MAX_FIELDS) {
            let name = x["name"].as_str().unwrap_or_default();
            let base = ident(name, &format!("field_{}", columns.len() + 1));
            let (mut column, mut k) = (base.clone(), 2);
            while used.contains(&column) {
                column = format!("{base}_{k}");
                k += 1;
            }
            used.insert(column.clone());
            let label = x["label"].as_str().unwrap_or(name).to_string();
            columns.push((name.to_string(), column, label, if x["type"] == "textarea" { "long_text" } else { "text" }));
        }
        if columns.is_empty() {
            continue;
        }
        let action = f["action"].as_str().unwrap_or_default();
        let name = f["name"].as_str().map(String::from).unwrap_or_else(|| stem.clone());
        let migration = format!("{MIGRATIONS}{next:0width$}-{}.sql", table.replace('_', "-"));
        next += 1;
        let defs: String = columns.iter().map(|c| format!(",\n  \"{}\" TEXT", c.1)).collect();
        out.files.push((migration, format!("-- Written when the site was recognized: what visitors send with the form at {action}, a row each.\nCREATE TABLE IF NOT EXISTS {table} (\n  id INTEGER PRIMARY KEY,\n  sent_at TEXT NOT NULL DEFAULT (datetime('now')),\n  page TEXT{defs}\n);\n")));
        let insert = format!(
            "INSERT INTO {table} (page{}) VALUES (?{})",
            columns.iter().map(|c| format!(", \"{}\"", c.1)).collect::<String>(),
            ", ?".repeat(columns.len())
        );
        let names: Vec<&str> = columns.iter().map(|c| c.0.as_str()).collect();
        let script = FUNCTION
            .replace("{ACTION}", action)
            .replace("{TABLE}", &table)
            .replace("{FIELDS}", &serde_json::to_string(&names).map_err(|e| e.to_string())?)
            .replace("{INSERT}", &serde_json::to_string(&insert).map_err(|e| e.to_string())?);
        out.files.push((format!("_server/_fn/{table}.js"), script));
        described.push_str(&format!(
            "\n## POST {to}\n\n网站页面上的表单「{}」提交到这里，像浏览器提交表单那样（application/x-www-form-urlencoded 或 multipart/form-data），字段：{}。谁都可以提交。每次提交存成表 {table} 的一行（带提交时间和从哪个页面提交的），回答 303，回到那个页面，地址后面加 ?sent=1。\n",
            name.replace(['\n', '\r'], " "),
            serde_json::to_string(&names).map_err(|e| e.to_string())?
        ));
        routes.push(json!({ "method": "POST", "path": to, "fn": table }));
        let mut fields = vec![json!({ "column": "sent_at", "label": SENT, "kind": "datetime" }), json!({ "column": "page", "label": PAGE, "kind": "text" })];
        fields.extend(columns.iter().map(|c| json!({ "column": c.1, "label": c.2, "kind": c.3 })));
        let list: Vec<&str> = ["sent_at"].into_iter().chain(columns.iter().take(4).map(|c| c.1.as_str())).collect();
        shown.push(json!({ "table": table, "title": name, "order": "id desc", "list": list, "fields": fields }));
        out.entries.push(json!({ "form": action, "table": table, "name": name, "fields": fields }));
    }
    if !out.entries.is_empty() {
        let pretty = |v: Vec<Value>| serde_json::to_string_pretty(&v).map(|t| t + "\n").map_err(|e| e.to_string());
        out.files.push((ROUTES.to_string(), pretty(routes)?));
        out.files.push((INTERFACE.to_string(), described));
        out.files.push((FORMS.to_string(), pretty(shown)?));
    }
    Ok(out)
}

/// The function a form's address runs. Only a path of this site is gone back to: what the browser says the form
/// was sent from, without its host; the home page when it says nothing usable.
const FUNCTION: &str = r##"// Written when the site was recognized: what is sent with the form at {ACTION} is kept as a row of {TABLE},
// and the visitor goes back to the page they sent it from.
const FIELDS = {FIELDS};
const INSERT = {INSERT};

export default function (req) {
  const body = req.body && typeof req.body === "object" ? req.body : {};
  let back = String(req.headers.referer || "").replace(/^[a-z][a-z0-9+.-]*:\/\/[^\/]*/i, "").split("#")[0];
  if (!/^\/(?!\/)[\x21-\x7e]*$/.test(back) || back.includes("\\")) back = "/";
  sql.run(INSERT, [back.split("?")[0], ...FIELDS.map((name) => (body[name] == null ? null : String(body[name])))]);
  return reply(303, "", { headers: { Location: back + (back.includes("?") ? "&" : "?") + "sent=1" } });
}
"##;

/// The name of the table each of `forms` (as recognizing gives them) is kept in, as `stores_into`, and the table
/// (`table`, also its function's name), from the lens.
pub fn told(forms: &mut Value, lens: &Value) {
    for f in forms.as_array_mut().into_iter().flatten() {
        if let Some(h) = lens[KEY].as_array().into_iter().flatten().find(|h| h["form"] == f["action"]) {
            f["stores_into"] = h["name"].clone();
            f["table"] = h["table"].clone();
        }
    }
}

/// The forms given a back end, as the admin shows them before they are published: each with its fields by the
/// names the page gives them (`read_recognized`'s `inboxes`).
pub fn shown(lens: &Value) -> Vec<Value> {
    lens[KEY]
        .as_array()
        .into_iter()
        .flatten()
        .map(|h| {
            let fields: Vec<Value> = h["fields"].as_array().into_iter().flatten().map(|x| json!({ "id": x["column"], "name": x["label"], "kind": x["kind"] })).collect();
            json!({ "name": h["name"], "table": h["table"], "form": h["form"], "href": format!("/admin/d/{}", h["table"].as_str().unwrap_or_default()), "fields": fields })
        })
        .collect()
}
