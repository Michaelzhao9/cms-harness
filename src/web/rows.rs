//! The back office over a system's own tables (`appforms`): each table `forms.json` shows has a list (search,
//! filters by its choices and yes/no fields, sorting, pages) and a form to add, change and delete a row, which goes
//! live at once, with the row's changes listed and each one taken back with a click. Every read and write is the
//! `app_rows` tool, as the signed-in admin.

use super::content::{blocking, checked, internal, param, query_string, said_error, shell, tool, Out, Params, Posted};
use super::session::AdminUser;
use super::Office;
use crate::appforms::{Field, Form};
use crate::auth::Scope;
use axum::extract::{Path, Query, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const PER_PAGE: i64 = 20;
/// For each link field, the rows it may point at: (key, name).
type Links = HashMap<String, Vec<(String, String)>>;
const STALE: &str = "这一行在你打开之后被改过：请刷新页面看到最新的内容后再改。你填的内容还在下面。";

fn missing() -> Out {
    Out::Fail(StatusCode::NOT_FOUND, "没有这个页面。".into())
}

/// The form of `table`, or no page.
fn form_of(app: &Office, table: &str) -> Result<Form, Out> {
    crate::appforms::form(&app.sys.read(), table).map_err(internal)?.ok_or_else(missing)
}

/// `app_rows` as the admin; what is not theirs is no page.
fn rows(app: &Office, user: &AdminUser, args: Value) -> Result<Value, String> {
    tool(app, user, "app_rows", args)
}

fn not_theirs(e: String) -> Out {
    if e == crate::reach::NOT_THEIRS { missing() } else { internal(e) }
}

/// A key as an address has it.
fn key_text(key: &Value) -> String {
    match key {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// What a value is in a form's input.
fn to_input(f: &Field, v: &Value) -> String {
    match (f.kind.as_str(), v) {
        (_, Value::Null) => String::new(),
        ("yes_no", v) => if v.as_f64().is_some_and(|n| n != 0.0) || v == "1" || v == true { "1" } else { "0" }.into(),
        ("money", Value::Number(n)) => format!("{:.2}", n.as_f64().unwrap_or_default()),
        // A time with a zone is shown in UTC (`+00`), and typed in it (`appforms`).
        ("datetime", Value::String(s)) => s.replacen(' ', "T", 1).trim_end_matches("+00").to_string(),
        (_, Value::String(s)) => s.clone(),
        (_, other) => other.to_string(),
    }
}

/// What an input means for the column: empty is nothing, a number is a number.
fn from_input(f: &Field, raw: &str) -> Result<Value, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    // A whole number that fits as one; any other as its text, for the database to read: through a 64-bit float a
    // decimal of many places, or a whole number past 2^63, would come out rounded.
    let number = || match raw.parse::<i64>() {
        Ok(n) => Ok(Value::from(n)),
        Err(_) if is_number(raw) => Ok(json!(raw)),
        Err(_) => Err(format!("“{}”要填一个数字。", f.label)),
    };
    Ok(match f.kind.as_str() {
        "number" => number()?,
        "money" => json!((raw.parse::<f64>().map_err(|_| format!("“{}”要填金额，比如 12.50。", f.label))? * 100.0).round() / 100.0),
        "yes_no" => json!(i64::from(raw == "1")),
        "datetime" => json!(raw.replacen('T', " ", 1)),
        "link" => raw.parse::<i64>().map_or_else(|_| json!(raw), Value::from),
        "choice" if !f.options.iter().any(|o| o == raw) => return Err(format!("“{}”只能选给出的几项。", f.label)),
        // A browser sends a textarea's line breaks as CR LF.
        _ => json!(raw.replace("\r\n", "\n")),
    })
}

/// A number as an `<input type="number">` holds it (HTML's valid floating-point number): `-1.5e3`, not `NaN`.
fn is_number(s: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let s = s.strip_prefix('-').unwrap_or(s);
    let (s, exp) = s.split_once(['e', 'E']).map_or((s, None), |(m, e)| (m, Some(e)));
    let whole = match s.split_once('.') {
        Some((i, f)) => digits(i) && digits(f),
        None => digits(s),
    };
    whole && exp.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)))
}

/// Whether the input a field of `kind` is shown in can hold `text` as it is. One that cannot (Postgres's `infinity`,
/// MySQL's zero date, a year before 1, a time to the microsecond, a number `NaN`) the browser shows empty and sends
/// back empty: saving another field of the row would empty the column. Such a value is shown in a text field.
fn holds(kind: &str, text: &str) -> bool {
    let two = |s: &str, most: u32| s.len() == 2 && s.parse::<u32>().is_ok_and(|n| n <= most);
    // A day the month has: WebKit empties `2026-02-30` too.
    let date = |d: &str| match d.split('-').collect::<Vec<_>>()[..] {
        [y, m, day] if y.len() == 4 && m.len() == 2 && day.len() == 2 => match (y.parse::<u32>(), m.parse::<u32>(), day.parse::<u32>()) {
            (Ok(y), Ok(m), Ok(day)) if y >= 1 && (1..=12).contains(&m) => {
                let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
                (1..=[31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][m as usize - 1]).contains(&day)
            }
            _ => false,
        },
        _ => false,
    };
    let time = |t: &str| {
        let (hms, part) = t.split_once('.').map_or((t, None), |(a, b)| (a, Some(b)));
        let ok = match hms.split(':').collect::<Vec<_>>()[..] {
            [h, m] => two(h, 23) && two(m, 59),
            [h, m, s] => two(h, 23) && two(m, 59) && two(s, 59),
            _ => false,
        };
        ok && part.is_none_or(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
    };
    text.is_empty()
        || match kind {
            "date" => date(text),
            "datetime" => text.split_once('T').is_some_and(|(d, t)| date(d) && time(t)),
            "number" => is_number(text),
            _ => true,
        }
}

/// A value as the list and the history say it.
fn show(f: &Field, v: &Value, links: &HashMap<String, String>) -> String {
    match (f.kind.as_str(), v) {
        (_, Value::Null) => String::new(),
        ("yes_no", _) => if to_input(f, v) == "1" { "是" } else { "否" }.into(),
        ("money", Value::Number(n)) => format!("{:.2}", n.as_f64().unwrap_or_default()),
        ("binary", v) => format!("{} 字节", key_text(v)),
        ("link", v) => links.get(&key_text(v)).cloned().unwrap_or_else(|| key_text(v)),
        ("long_text", Value::String(s)) if s.chars().count() > 80 => format!("{}…", s.chars().take(80).collect::<String>()),
        (_, v) => key_text(v),
    }
}

/// A list cell's text: its first 80 characters, whatever kind the column is. The whole value is on the row's own
/// page; a page of rows stays small whatever a function kept.
fn cut(text: String) -> String {
    match text.char_indices().nth(80) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

/// An uploaded picture's address, to show it small.
fn thumb(f: &Field, v: &Value) -> Option<String> {
    v.as_str().filter(|p| f.kind == "picture" && p.starts_with("/uploads/") && !p.ends_with(".pdf")).map(str::to_string)
}

/// A row's name: its title column, else its key.
fn title_of(form: &Form, row: &Value, key: &Value) -> String {
    form.title_column.as_deref().and_then(|c| row.get(c)).map(key_text).filter(|t| !t.is_empty()).unwrap_or_else(|| format!("#{}", key_text(key)))
}

/// The rows a link field may point at, (key, name), from its table: named by that table's own title column.
fn links_of(app: &Office, user: &AdminUser, form: &Form) -> Links {
    let mut out = HashMap::new();
    for f in form.fields.iter().filter(|f| f.kind == "link") {
        let Some(to) = f.to.as_deref() else { continue };
        let target = crate::appforms::form(&app.sys.read(), to).ok().flatten();
        let order = target.as_ref().and_then(|t| t.title_column.clone()).map(|c| format!("{c} asc"));
        // ponytail: the first 200 rows of the linked table; a picker that searches when one table outgrows that.
        let found = rows(app, user, json!({ "table": to, "limit": 200, "order": order })).unwrap_or_default();
        let choices = found["items"].as_array().into_iter().flatten().map(|i| {
            let name = target.as_ref().map_or_else(|| format!("#{}", key_text(&i["key"])), |t| title_of(t, &i["row"], &i["key"]));
            (key_text(&i["key"]), name)
        });
        out.insert(f.column.clone(), choices.collect());
    }
    out
}

/// The form as its table is (`app_rows`' `columns`): a column of bytes shows how many there are, and neither it nor
/// one the database works out itself is changed by hand, whatever the form says.
fn fit(form: &mut Form, listed: &Value) {
    for c in listed["columns"].as_array().into_iter().flatten() {
        if let Some(f) = form.fields.iter_mut().find(|f| c["name"] == f.column.as_str()) {
            if c["kind"] == "binary" {
                f.kind = "binary".into();
            }
            f.readonly |= c["locked"] == true;
        }
    }
}

/// The list of a table, and the form shown beside it.
fn list_ctx(app: &Office, user: &AdminUser, form: &mut Form, params: &Params, current: Option<&str>) -> Result<(Value, Links), Out> {
    let base = format!("/admin/d/{}", form.table);
    let page = param(params, "page").parse::<i64>().unwrap_or(1).max(1);
    let q = param(params, "q").trim().to_string();
    let mut kept: Vec<(String, String)> = vec![("q".into(), q.clone())];
    // Filters: one control for each choice and yes/no field.
    let (mut filter, mut filters) = (Map::new(), vec![]);
    for f in form.fields.iter().filter(|f| matches!(f.kind.as_str(), "choice" | "yes_no")) {
        let name = format!("f_{}", f.column);
        let value = param(params, &name).to_string();
        if !value.is_empty() {
            filter.insert(f.column.clone(), if f.kind == "yes_no" { json!(i64::from(value == "1")) } else { json!(value) });
        }
        let options: Vec<Value> = match f.kind.as_str() {
            "yes_no" => vec![json!({ "value": "", "label": "全部" }), json!({ "value": "1", "label": "是" }), json!({ "value": "0", "label": "否" })],
            _ => std::iter::once(json!({ "value": "", "label": "全部" })).chain(f.options.iter().map(|o| json!({ "value": o, "label": o }))).collect(),
        };
        filters.push(json!({ "name": name, "title": f.label, "value": value, "options": options }));
        kept.push((name, value));
    }
    // Sorting: by a field the list shows, a click on its heading; a second click turns it round.
    let sort = param(params, "sort").to_string();
    let desc = param(params, "dir") == "desc";
    let order = form.field(&sort).map(|_| format!("{sort} {}", if desc { "desc" } else { "asc" }));
    let mut args = json!({ "table": form.table, "limit": PER_PAGE, "offset": (page - 1) * PER_PAGE, "search": q, "filter": filter });
    if let Some(o) = &order {
        args["order"] = json!(o);
    }
    let (items, total, more, keyed, list_error) = match rows(app, user, args) {
        Ok(r) => {
            fit(form, &r);
            (r["items"].as_array().cloned().unwrap_or_default(), r["total"].as_i64().unwrap_or(0), r["more"] == true, !r["key"].is_null(), None)
        }
        Err(e) if e == crate::reach::NOT_THEIRS => return Err(missing()),
        Err(e) => (vec![], 0, false, false, Some(e)),
    };
    let form: &Form = form;
    let links = links_of(app, user, form);
    let named: HashMap<String, HashMap<String, String>> = links.iter().map(|(c, l)| (c.clone(), l.iter().cloned().collect())).collect();
    let none = HashMap::new();
    // The columns: the ones the form says (`list`), in its order; else the row's name first, then what fits on a
    // line (a long text does not).
    let mut shown: Vec<&Field> = match form.list.is_empty() {
        false => form.list.iter().filter_map(|c| form.field(c)).collect(),
        true => form.fields.iter().filter(|f| f.kind != "long_text").collect(),
    };
    if form.list.is_empty() {
        if let Some(i) = form.title_column.as_deref().and_then(|c| shown.iter().position(|f| f.column == c)) {
            let f = shown.remove(i);
            shown.insert(0, f);
        }
        shown.truncate(6);
    }
    let kept_ref = |extra: &[(&str, &str)]| -> String {
        let mut q: Vec<(&str, &str)> = kept.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        q.extend_from_slice(extra);
        format!("{base}{}", query_string(&q))
    };
    let columns: Vec<Value> = shown
        .iter()
        .map(|f| {
            let on = sort == f.column;
            let dir = if on && !desc { "desc" } else { "asc" };
            json!({ "label": f.label, "href": kept_ref(&[("sort", f.column.as_str()), ("dir", dir)]), "sorted": on.then_some(if desc { "desc" } else { "asc" }) })
        })
        .collect();
    let list: Vec<Value> = items
        .iter()
        .map(|i| {
            let key = key_text(&i["key"]);
            let cells: Vec<Value> = shown.iter().map(|f| json!({ "text": cut(show(f, &i["row"][&f.column], named.get(&f.column).unwrap_or(&none))), "thumb": thumb(f, &i["row"][&f.column]) })).collect();
            // A row nothing names (a table without a primary key) has no page of its own.
            json!({ "key": key, "href": keyed.then(|| format!("{base}/{}", enc(&key))), "cells": cells, "current": current == Some(key.as_str()) })
        })
        .collect();
    // Past what is counted (`appforms::COUNTED`) the pages go on while they are full.
    let pages = ((total + PER_PAGE - 1) / PER_PAGE).max(1).max(if more && items.len() as i64 == PER_PAGE { page + 1 } else { 0 });
    let sorted: Vec<(&str, &str)> = if order.is_some() { vec![("sort", sort.as_str()), ("dir", if desc { "desc" } else { "asc" })] } else { vec![] };
    let at = |n: i64| {
        let n = n.to_string();
        let mut extra = sorted.clone();
        extra.push(("page", if n == "1" { "" } else { &n }));
        kept_ref(&extra)
    };
    let pager = (pages > 1).then(|| json!({ "page": page, "pages": pages, "prev": (page > 1).then(|| at(page - 1)), "next": (page < pages).then(|| at(page + 1)) }));
    // A row just deleted: its undo, right where the admin lands.
    let deleted = match (param(params, "deleted"), param(params, "change").parse::<i64>()) {
        (k, Ok(id)) if !k.is_empty() => Some(json!({ "undo": format!("{base}/{}/undo/{id}", enc(k)) })),
        _ => None,
    };
    let ctx = json!({
        "heading": form.title, "summary": if more { format!("超过 {total} 条") } else { format!("{total} 条") }, "table": form.table, "base": base, "q": q,
        "searched": !q.is_empty() || !filters.iter().all(|f| f["value"] == ""), "filters": filters, "sort": order.as_ref().map(|_| &sort), "dir": if desc { "desc" } else { "asc" },
        "columns": columns, "rows": list, "pager": pager, "list_error": list_error, "deleted": deleted,
        "can_change": keyed && user.actor().can(Scope::Write), "error": said_error(user, params),
    });
    Ok((ctx, links))
}

/// What was typed into a form that was refused, to show again.
struct Typed {
    raw: HashMap<String, Vec<String>>,
    /// The fields of a row's form the person had changed (`values_of`); None: all, a new row's.
    changed: Option<Vec<String>>,
    error: String,
    status: StatusCode,
    seen: Option<String>,
}

/// The form's fields, holding `row` (or what was typed).
fn fields(form: &Form, row: &Value, typed: Option<&Typed>, links: &Links) -> Vec<Value> {
    form.fields
        .iter()
        .map(|f| {
            let name = format!("v.{}", f.column);
            // What was typed, for a field the person changed; the row's own value for the others.
            let typed = typed.filter(|t| t.changed.as_ref().is_none_or(|c| c.contains(&name)));
            let value = typed.and_then(|t| t.raw.get(&name)).and_then(|v| v.last().cloned()).unwrap_or_else(|| to_input(f, &row[&f.column]));
            let options: Vec<Value> = match f.kind.as_str() {
                "choice" => f.options.iter().map(|o| json!({ "value": o, "label": o })).collect(),
                "link" => links.get(&f.column).into_iter().flatten().map(|(k, n)| json!({ "value": k, "label": n })).collect(),
                _ => vec![],
            };
            // What a field nobody changes by hand reads as, a link by the name of what it points at.
            let named: HashMap<String, String> = links.get(&f.column).into_iter().flatten().cloned().collect();
            // A yes/no nobody set is neither: a box would show it as 否 and could never say 否 (ticked and unticked, it is
            // where it began, so not a change). And a value a select has no option for is shown as it is, not as 未选.
            let unset = f.kind == "yes_no" && value.is_empty();
            let other = matches!(f.kind.as_str(), "choice" | "link") && !value.is_empty() && !options.iter().any(|o| o["value"] == value.as_str());
            json!({ "name": name, "column": f.column, "label": f.label, "kind": f.kind, "value": value, "checked": value == "1", "unset": unset, "other": other, "options": options, "thumb": thumb(f, &row[&f.column]),
                "readonly": f.readonly, "required": f.required, "shown": show(f, &row[&f.column], &named), "holds": holds(&f.kind, &value),
                // A one-line input drops line breaks from what it is given.
                "lines": value.contains(['\n', '\r']) })
        })
        .collect()
}

/// A row's mark, to tell a form opened on an older copy of it.
fn seen(row: &Value) -> String {
    crate::auth::sha256_hex(&row.to_string())[..16].to_string()
}

/// A row's kept changes, in words.
fn history_of(form: &Form, entries: &Value, base: &str, links: &Links, may: bool) -> Vec<Value> {
    let named: HashMap<String, HashMap<String, String>> = links.iter().map(|(c, l)| (c.clone(), l.iter().cloned().collect())).collect();
    let none = HashMap::new();
    entries
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            let text = match (e["undoes"].as_i64(), e["what"].as_str()) {
                (Some(_), _) => "撤销了一次改动",
                (None, Some("add")) => "新增了这一行",
                (None, Some("delete")) => "删除了这一行",
                _ => "改了这一行",
            };
            let changes: Vec<Value> = form
                .fields
                .iter()
                .filter(|f| e["before"].is_object() && e["after"].is_object() && e["before"][&f.column] != e["after"][&f.column])
                .map(|f| {
                    let l = named.get(&f.column).unwrap_or(&none);
                    json!({ "label": f.label, "old": show(f, &e["before"][&f.column], l), "new": show(f, &e["after"][&f.column], l) })
                })
                .collect();
            let undone = e["undone"] == true;
            json!({ "text": text, "actor": e["actor"], "at": e["at"], "changes": changes, "undone": undone, "can_undo": may && !undone,
                "undo": format!("{base}/{}/undo/{}", enc(&key_text(&e["key"])), e["id"]) })
        })
        .collect()
}

/// The list, with the form of row `key` (or a new row's) beside it.
fn page(app: &Office, user: &AdminUser, table: &str, params: &Params, key: Option<&str>, typed: Option<Typed>) -> Result<Out, Out> {
    let mut form = form_of(app, table)?;
    let (mut ctx, links) = list_ctx(app, user, &mut form, params, key)?;
    let base = format!("/admin/d/{}", form.table);
    let may = ctx["can_change"] == true;
    let status = typed.as_ref().map_or(StatusCode::OK, |t| t.status);
    match key {
        Some(key) => {
            let history = rows(app, user, json!({ "table": table, "action": "history", "key": key })).map_err(not_theirs)?;
            let found = rows(app, user, json!({ "table": table, "action": "get", "key": key }));
            // A row that is gone keeps its page while its history does: deleting it is taken back there.
            let row = match found {
                Ok(row) => Some(row),
                Err(_) if history.as_array().is_some_and(|h| !h.is_empty()) => None,
                Err(_) => return Err(missing()),
            };
            let at = format!("{base}/{}", enc(key));
            let shown = row.clone().unwrap_or(Value::Null);
            ctx["form"] = json!({
                "key": key, "title": row.as_ref().map_or_else(|| format!("#{key}"), |r| title_of(&form, r, &json!(key))), "gone": row.is_none(),
                "fields": fields(&form, &shown, typed.as_ref(), &links), "action": at, "delete": format!("{at}/delete"),
                "seen": typed.as_ref().and_then(|t| t.seen.clone()).unwrap_or_else(|| seen(&shown)),
                // Never an empty list: a page whose script did not run would send it back as it is and seem to save.
                "changed": typed.as_ref().and_then(|t| t.changed.as_ref()).filter(|c| !c.is_empty()).map(|c| json!(c).to_string()).unwrap_or_default(),
                "error": typed.as_ref().map(|t| &t.error), "saved": typed.is_none() && param(params, "saved") == "1", "undone": typed.is_none() && param(params, "undone") == "1",
                "history": history_of(&form, &history, &base, &links, may),
            });
        }
        None if typed.is_some() || (param(params, "new") == "1" && may) => {
            ctx["form"] = json!({ "key": null, "title": "新的一行", "fields": fields(&form, &json!({}), typed.as_ref(), &links), "action": base, "error": typed.as_ref().map(|t| &t.error) });
        }
        None => {}
    }
    Ok(Out::Page(status, "rows.html", shell(app, user, &format!("d:{}", form.table), ctx)))
}

/// The fields of a row's form the person changed, as its page names them (admin.js, `changed`). A form without the
/// list is refused: what a browser sends for a field left alone is not always what was shown, so it cannot be told.
fn changed_of(posted: &Posted) -> Result<Vec<String>, String> {
    serde_json::from_str(posted.one("changed")).map_err(|_| NO_SCRIPT.to_string())
}

const NO_SCRIPT: &str = "没有保存：这一页的脚本没有运行，分不出改了哪几项。刷新页面再改一次。";

/// The columns a posted form gives values for: every field it carries for a new row, only those the person changed
/// (`changed`) of a row there is (a file sent for a picture or file field is stored and its address taken).
fn values_of(app: &Office, user: &AdminUser, form: &Form, posted: &Posted, current: Option<(&Value, &[String])>) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    // What the system fills in itself is not a person's to type, whatever a form sent.
    for f in form.fields.iter().filter(|f| !f.readonly) {
        let name = format!("v.{}", f.column);
        if current.is_some_and(|(_, changed)| !changed.contains(&name)) {
            continue;
        }
        let Some(raw) = posted.fields.get(&name).and_then(|v| v.last()) else { continue };
        let new = from_input(f, raw)?;
        if f.required && new.is_null() && !posted.files.iter().any(|(input, ..)| input.strip_prefix("upload.") == Some(f.column.as_str())) {
            return Err(format!("“{}”要填。", f.label));
        }
        match current {
            Some((row, _)) if from_input(f, &to_input(f, &row[&f.column])).ok().as_ref() == Some(&new) => {}
            None if new.is_null() => {}
            _ => drop(out.insert(f.column.clone(), new)),
        }
    }
    for (input, file, bytes) in &posted.files {
        let Some(f) = input.strip_prefix("upload.").and_then(|c| form.field(c)).filter(|f| !f.readonly && matches!(f.kind.as_str(), "picture" | "file")) else { continue };
        if !user.actor().can(Scope::Write) {
            return Err(format!("“{}”没有权限上传：需要 write 权限。", user.email));
        }
        out.insert(f.column.clone(), json!(crate::media::store_upload(&app.sys, file, bytes)?));
    }
    Ok(out)
}

fn save_blocking(app: &Office, user: &AdminUser, table: &str, key: Option<&str>, posted: Posted) -> Result<Out, Out> {
    let form = form_of(app, table)?;
    let base = format!("/admin/d/{}", form.table);
    let changed = key.map(|_| changed_of(&posted).unwrap_or_default());
    let retry = |status: StatusCode, error: String| {
        page(app, user, table, &vec![], key, Some(Typed { raw: posted.fields.clone(), changed: changed.clone(), error, status, seen: Some(posted.one("seen").to_string()) }))
    };
    let Some(key) = key else {
        let values = match values_of(app, user, &form, &posted, None) {
            Ok(v) => v,
            Err(e) => return retry(StatusCode::BAD_REQUEST, e),
        };
        return match rows(app, user, json!({ "table": table, "action": "add", "values": values })) {
            Ok(r) => Ok(Out::Go(format!("{base}/{}?saved=1", enc(&key_text(&r["key"]))))),
            Err(e) => retry(StatusCode::BAD_REQUEST, e),
        };
    };
    let current = rows(app, user, json!({ "table": table, "action": "get", "key": key })).map_err(|_| missing())?;
    if posted.one("seen") != seen(&current) {
        return retry(StatusCode::CONFLICT, STALE.into());
    }
    let changed = match changed_of(&posted) {
        Ok(c) => c,
        Err(e) => return retry(StatusCode::BAD_REQUEST, e),
    };
    let values = match values_of(app, user, &form, &posted, Some((&current, &changed))) {
        Ok(v) => v,
        Err(e) => return retry(StatusCode::BAD_REQUEST, e),
    };
    if values.is_empty() {
        return Ok(Out::Go(format!("{base}/{}", enc(key))));
    }
    match rows(app, user, json!({ "table": table, "action": "change", "key": key, "values": values })) {
        Ok(r) => Ok(Out::Go(format!("{base}/{}?saved=1", enc(&key_text(&r["key"]))))),
        Err(e) => retry(StatusCode::BAD_REQUEST, e),
    }
}

/// Runs `action` on row `key` and goes where it leads; a refusal is said on the row's page.
fn act(app: &Office, user: &AdminUser, table: &str, key: &str, args: Value) -> Result<Out, Out> {
    let form = form_of(app, table)?;
    let base = format!("/admin/d/{}", form.table);
    match rows(app, user, args) {
        Ok(r) if r.get("deleted").is_some() => Ok(Out::Go(format!("{base}{}", query_string(&[("deleted", key), ("change", &r["history"].to_string())])))),
        // Taking back an added row leaves no row to show.
        Ok(r) if r["row"].is_null() => Ok(Out::Go(base)),
        Ok(r) => Ok(Out::Go(format!("{base}/{}?undone=1", enc(&key_text(&r["key"]))))),
        Err(e) if e == crate::reach::NOT_THEIRS => Err(missing()),
        Err(error) => page(app, user, table, &vec![], Some(key), Some(Typed { raw: HashMap::new(), changed: None, error, status: StatusCode::BAD_REQUEST, seen: None })),
    }
}

// ---- routes ----

pub async fn list(app: Office, Extension(user): Extension<AdminUser>, Path(table): Path<String>, Query(params): Query<Params>) -> Response {
    blocking(move || page(&app, &user, &table, &params, None, None)).await
}

pub async fn row(app: Office, Extension(user): Extension<AdminUser>, Path((table, key)): Path<(String, String)>, Query(params): Query<Params>) -> Response {
    blocking(move || page(&app, &user, &table, &params, Some(&key), None)).await
}

pub async fn add(app: Office, Extension(user): Extension<AdminUser>, Path(table): Path<String>, req: Request) -> Response {
    match checked(&user, req).await {
        Ok(posted) => blocking(move || save_blocking(&app, &user, &table, None, posted)).await,
        Err(o) => o.into_response(),
    }
}

pub async fn save(app: Office, Extension(user): Extension<AdminUser>, Path((table, key)): Path<(String, String)>, req: Request) -> Response {
    match checked(&user, req).await {
        Ok(posted) => blocking(move || save_blocking(&app, &user, &table, Some(&key), posted)).await,
        Err(o) => o.into_response(),
    }
}

pub async fn delete(app: Office, Extension(user): Extension<AdminUser>, Path((table, key)): Path<(String, String)>, req: Request) -> Response {
    match checked(&user, req).await {
        Ok(_) => blocking(move || act(&app, &user, &table, &key, json!({ "table": table, "action": "delete", "key": key }))).await,
        Err(o) => o.into_response(),
    }
}

pub async fn undo(app: Office, Extension(user): Extension<AdminUser>, Path((table, key, id)): Path<(String, String, i64)>, req: Request) -> Response {
    match checked(&user, req).await {
        Ok(_) => blocking(move || act(&app, &user, &table, &key, json!({ "table": table, "action": "undo", "change_id": id }))).await,
        Err(o) => o.into_response(),
    }
}

#[cfg(test)]
mod tests {
    /// What WebKit's inputs keep, as a probe of it found (each other value it sends back empty).
    #[test]
    fn a_value_is_put_in_its_own_input_only_where_the_browser_keeps_it() {
        for kept in ["2026-12-04T10:00:00", "2026-12-04T10:00:00.123", "0001-01-01T00:00:00", "2024-02-29T00:00"] {
            assert!(super::holds("datetime", kept), "{kept}");
        }
        for emptied in ["2026-12-04T10:00:00.123456", "0000-00-00T00:00:00", "infinity", "2026-02-29T00:00"] {
            assert!(!super::holds("datetime", emptied), "{emptied}");
        }
        assert!(super::holds("date", "0500-06-01") && !super::holds("date", "2026-02-30") && !super::holds("date", "-infinity"));
        assert!(super::holds("number", "123456789012345678901234567890.1234567891") && super::holds("number", "-1.5e3"));
        assert!(!super::holds("number", "NaN") && !super::holds("number", "Infinity") && !super::holds("number", ".5"));
    }
}
