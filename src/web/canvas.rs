//! The preview's canvas: saving what an admin changes by hand. The preview frame only reports what was pointed
//! at; the admin page sends the edit here with its CSRF token, and everything in it is checked as if it came
//! from anyone: the element must exist in the file's draft, properties and values come from fixed lists, text
//! is escaped. Edits are drafts like any other change, and each one is written down (`hand`), so the admin can
//! show what was changed by hand and take any of it back.

use super::content::{blocking, internal, Out};
use super::session::{self, AdminUser};
use crate::changes::{self, Target};
use crate::db::Connection;
use crate::schema::{CollectionDef, FieldDef, FieldType};
use crate::site::{self, Mode};
use crate::{canvas, hand, Shared};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::{Extension, Form};
use serde::Deserialize;
use serde_json::{json, Value};

const NOTE: &str = "在画板上手动调整";
const UNDO_NOTE: &str = "撤销改动";
const REDO_NOTE: &str = "重做撤销的改动";
const PAGE_NOTE: &str = "手动新建网页";
const RECORD_NOTE: &str = "在预览里新建";
const TYPED_NOTE: &str = "在页面上直接写";

/// Steps of one action (a drag, a preset's five properties) arrive one by one: within this many seconds they
/// are one entry.
const ONE_ACTION: u32 = 10;

#[derive(Deserialize)]
pub struct StyleForm {
    csrf: String,
    src: String,
    #[serde(default = "all")]
    tier: String,
    prop: String,
    /// Empty clears the property.
    #[serde(default)]
    value: String,
    /// A page address: the edit applies on that page only. Empty: on every page using the element.
    #[serde(default)]
    page: String,
    /// The tag name the admin saw there (checked when given).
    #[serde(default)]
    tag: String,
}

fn all() -> String {
    "all".into()
}

#[derive(Deserialize)]
pub struct TextForm {
    csrf: String,
    src: String,
    text: String,
    #[serde(default)]
    tag: String,
    /// The text as it was shown before the edit: when the page did not write it itself, it came from a record
    /// (`from_record`), and this is how that record is found.
    #[serde(default)]
    was: String,
    /// The text's pieces, as JSON, when it holds bold, links and the like (`canvas::set_pieces`).
    #[serde(default)]
    pieces: String,
    /// `<record>:<field>`, when the element said it shows that field of that record and nothing else
    /// (`data-hc-field`): the text is that field's new value.
    #[serde(default)]
    field: String,
}

fn bad(msg: impl Into<String>) -> Out {
    Out::Fail(StatusCode::BAD_REQUEST, msg.into())
}

/// The draft source of the element named by `src` and its tag, or why it cannot be edited.
/// `expect` is the tag name the admin saw (empty: not checked): when the file changed meanwhile and another
/// element now sits there, nothing is edited.
fn element(conn: &Connection, src: &str, expect: &str) -> Result<(String, String, canvas::Tag), Out> {
    // ponytail: of an element in a record's rich text only the words change so far (`typed_element`); its style,
    // its place and the pen come with the record's own layout.
    if canvas::parse_record_src(src).is_some() {
        return Err(bad("正文里的这个元素现在只能点两下改文字；拖动、缩放、样式和画笔还没有接到正文里。"));
    }
    let (path, n) = canvas::parse_src(src).ok_or_else(|| bad("不认识这个元素：请刷新预览再选。"))?;
    let source = site::file(conn, Mode::Preview, path).map_err(internal)?.ok_or_else(|| bad("这个元素所在的文件已经不在了：请刷新预览。"))?;
    let tag = canvas::tags(&source).into_iter().nth(n - 1).ok_or_else(|| bad("这个元素已经不在文件里了：请刷新预览。"))?;
    if !expect.is_empty() && !expect.eq_ignore_ascii_case(&tag.name) {
        return Err(bad("这个元素已经变了（文件刚被改过）：请刷新预览再选。"));
    }
    Ok((path.to_string(), source, tag))
}

/// The one spelling of an element's key.
fn key(path: &str, tag: &canvas::Tag) -> String {
    format!("{path}#{}", tag.n)
}

fn canvas_target() -> Target {
    Target::Setting(canvas::KEY.into())
}

/// Saves the canvas document as a draft, or drops the draft when it matches what is live.
fn save_canvas(conn: &Connection, user: &AdminUser, doc: &Value) -> Result<(), Out> {
    let target = canvas_target();
    let empty = |v: &Value| v["els"].as_object().is_none_or(|m| m.is_empty());
    let live = changes::setting(conn, canvas::KEY, false);
    if live == *doc || (empty(&live) && empty(doc)) {
        return changes::discard(conn, &target).map_err(internal);
    }
    changes::save_draft(conn, &user.actor(), &target, doc, NOTE).map_err(internal)
}

/// What a hand edit of an element is, for its entry: the kind of edit, the element and what people call it.
fn what(kind: &str, path: &str, source: &str, tag: &canvas::Tag) -> Value {
    json!({ "kind": kind, "src": key(path, tag), "el": canvas::label(source, tag) })
}

/// Puts the checked new content of a page's file into its draft, as one hand edit that can be taken back. Returns
/// the entry, which the page puts on its line of operations.
fn stage(conn: &Connection, user: &AdminUser, path: &str, new: &str, what: &Value) -> Result<Option<i64>, Out> {
    site::check_file(path, new).map_err(bad)?;
    let before = hand::before(conn, &[Target::File(path.to_string())]).map_err(internal)?;
    changes::stage_file(conn, &user.actor(), path, new, NOTE).map_err(internal)?;
    hand::record(conn, &user.actor(), before, what).map_err(internal)
}

/// After a file's elements moved: the style edits behind positions `from` on move by `by` with them.
fn shift_canvas(conn: &Connection, user: &AdminUser, path: &str, from: usize, by: isize) -> Result<(), Out> {
    let doc = changes::setting(conn, canvas::KEY, true);
    let moved = canvas::shift(&doc, path, from, by);
    if moved != doc {
        save_canvas(conn, user, &moved)?;
    }
    Ok(())
}

/// After a file was rewritten: the style edits of its elements follow them into the new source.
fn follow_canvas(conn: &Connection, user: &AdminUser, path: &str, old: &str, new: &str) -> Result<(), Out> {
    let doc = changes::setting(conn, canvas::KEY, true);
    let (moved, _) = canvas::remap(&doc, path, old, new);
    if moved != doc {
        save_canvas(conn, user, &moved)?;
    }
    Ok(())
}

/// After two elements of a file traded places (`canvas::swap`): their style edits go with them, by position.
fn trade_canvas(conn: &Connection, user: &AdminUser, path: &str, [at, a, b]: [usize; 3]) -> Result<(), Out> {
    let doc = changes::setting(conn, canvas::KEY, true);
    let moved = canvas::trade(&doc, path, at, a, b);
    if moved != doc {
        save_canvas(conn, user, &moved)?;
    }
    Ok(())
}

/// Every style value of one element in a canvas document: (page it is limited to, width, property) → value.
fn styles_of(doc: &Value, key: &str) -> std::collections::BTreeMap<(Option<String>, String, String), String> {
    let el = &doc["els"][key];
    let scopes = std::iter::once((None, &el["style"])).chain(el["pages"].as_object().into_iter().flatten().map(|(page, s)| (Some(page.clone()), s)));
    let mut out = std::collections::BTreeMap::new();
    for (page, style) in scopes {
        for (tier, props) in style.as_object().into_iter().flatten() {
            for (prop, v) in props.as_object().into_iter().flatten() {
                out.insert((page.clone(), tier.clone(), prop.clone()), v.as_str().unwrap_or_default().to_string());
            }
        }
    }
    out
}

/// Writes down how one element's styles changed between two canvas documents. A step that follows another on the
/// same element within `ONE_ACTION` joins its entry; a step that sets a value back to what the entry found (an
/// undo from the keyboard) takes that change out of the entry again. Returns the entry the last step is in.
fn note_styles(conn: &Connection, user: &AdminUser, old: &Value, new: &Value, key: &str, label: &Value, fp: &str) -> Result<Option<i64>, Out> {
    let mut last = None;
    let (was, now) = (styles_of(old, key), styles_of(new, key));
    let mut by_page: std::collections::BTreeMap<Option<String>, Vec<Value>> = Default::default();
    for k in was.keys().chain(now.keys()).collect::<std::collections::BTreeSet<_>>() {
        if was.get(k) != now.get(k) {
            by_page.entry(k.0.clone()).or_default().push(json!({ "tier": k.1, "prop": k.2, "old": was.get(k), "new": now.get(k) }));
        }
    }
    let actor = user.actor();
    for (page, steps) in by_page {
        let same = |e: &hand::Entry| e.what["kind"] == "style" && e.what["src"] == key && e.what["page"] == json!(page);
        let fresh = hand::latest(conn, &actor, ONE_ACTION).map_err(internal)?.filter(same);
        // Whenever it was written, the newest entry is the one an undo from the keyboard takes back.
        let newest = match &fresh {
            Some(e) => Some(e.clone()),
            None => hand::latest(conn, &actor, u32::MAX / 2).map_err(internal)?.filter(same),
        };
        let mut left = vec![];
        let mut entry = newest.clone();
        for step in steps {
            let Some(e) = entry.as_mut() else {
                left.push(step);
                continue;
            };
            let Some(list) = e.what["changes"].as_array_mut() else { continue };
            match list.iter().position(|c| c["tier"] == step["tier"] && c["prop"] == step["prop"]) {
                Some(i) if list[i]["old"] == step["new"] => {
                    list.remove(i);
                }
                Some(i) if fresh.is_some() => list[i]["new"] = step["new"].clone(),
                None if fresh.is_some() => list.push(step),
                _ => left.push(step),
            }
        }
        if let (Some(e), Some(before)) = (&entry, &newest) {
            last = Some(e.id);
            if e.what != before.what {
                match e.what["changes"].as_array().is_some_and(|l| l.is_empty()) {
                    true => {
                        hand::remove(conn, e.id).map_err(internal)?;
                        last = None;
                    }
                    false => hand::rewrite(conn, e.id, &e.what).map_err(internal)?,
                }
            }
        }
        if !left.is_empty() {
            let what = json!({ "kind": "style", "src": key, "el": label, "fp": fp, "page": page, "changes": left });
            last = Some(hand::note(conn, &actor, &what, &[canvas_target()]).map_err(internal)?);
        }
    }
    Ok(last)
}

fn done(conn: &Connection, extra: Value) -> Result<Out, Out> {
    let pending = changes::pending_order(conn).map_err(internal)?.len();
    let mut out = json!({ "pending": pending, "hand": hand::count(conn).map_err(internal)? });
    if let (Some(o), Value::Object(e)) = (out.as_object_mut(), extra) {
        o.extend(e);
    }
    Ok(Out::Json(out))
}

fn allowed(user: &AdminUser, csrf: &str) -> Result<(), Out> {
    session::check_csrf(user, csrf).map_err(|s| Out::Fail(s, "表单已失效，请刷新页面后再试。".into()))?;
    may_edit(user)
}

fn may_edit(user: &AdminUser) -> Result<(), Out> {
    if !user.actor().can(crate::auth::Scope::Structure) {
        return Err(Out::Fail(StatusCode::FORBIDDEN, "你的角色不能改网页。".into()));
    }
    Ok(())
}

/// Sets or clears one style property of one element, for one width tier.
pub async fn style(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Form(f): Form<StyleForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        let conn = app.conn();
        let (path, source, tag) = element(&conn, &f.src, &f.tag)?;
        let k = key(&path, &tag);
        let fp = canvas::fingerprint(&source, &tag);
        let old = changes::setting(&conn, canvas::KEY, true);
        // What it was, so the admin can undo this edit.
        let page = Some(f.page.as_str()).filter(|p| !p.is_empty());
        let was = canvas::current(&old, &k, page, &f.tier, &f.prop);
        let value = Some(f.value.as_str()).filter(|v| !v.trim().is_empty());
        let doc = canvas::set_style(&old, &k, &fp, page, &f.tier, &f.prop, value).map_err(bad)?;
        save_canvas(&conn, &user, &doc)?;
        let entry = note_styles(&conn, &user, &old, &doc, &k, &canvas::label(&source, &tag), &fp)?;
        done(&conn, json!({ "old": was, "entry": entry }))
    })
    .await
}

/// Replaces the text of one element: in its template when the page writes it there, else in the record it came
/// from (`from_record`).
pub async fn text(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Form(f): Form<TextForm>) -> Response {
    blocking(move || {
        session::check_csrf(&user, &f.csrf).map_err(|s| Out::Fail(s, "表单已失效，请刷新页面后再试。".into()))?;
        // A text the preview traced to its record: written there, whatever the page around it is.
        if !f.field.is_empty() {
            return typed_field(&app, &user, &f.field, &f.text);
        }
        if let Some(at) = canvas::parse_record_src(&f.src) {
            return typed_element(&app, &user, at, &f);
        }
        let conn = app.conn();
        let (path, source, tag) = element(&conn, &f.src, &f.tag)?;
        let written = match serde_json::from_str::<Vec<String>>(&f.pieces) {
            // Words between tags: the tags stay, so nothing moves.
            Ok(pieces) => canvas::set_pieces(&source, tag.n, &pieces).map(|new| (new, tag.n, 0)),
            Err(_) => canvas::set_text(&source, tag.n, &f.text),
        };
        // A text the page shows from data: changed where it is kept, the record, as a draft. An editor may do
        // that; changing the page itself is a builder's.
        let (new, from, by) = match written {
            Err(why) if !f.was.trim().is_empty() => {
                drop(conn);
                return from_record(&app, &user, &f.was, &f.text).map_err(|_| bad(why));
            }
            other => {
                may_edit(&user)?;
                other.map_err(bad)?
            }
        };
        let mut what = what("text", &path, &source, &tag);
        what["new"] = json!(f.text.chars().take(200).collect::<String>());
        let entry = stage(&conn, &user, &path, &new, &what)?;
        // Line breaks are tags: the edits after it move. Its fingerprint holds its text: its own edits follow.
        let old = changes::setting(&conn, canvas::KEY, true);
        let mut doc = canvas::shift(&old, &path, from, by);
        let k = key(&path, &tag);
        if doc["els"].get(&k).is_some() {
            let tag = canvas::tags(&new).into_iter().nth(tag.n - 1).ok_or_else(|| internal("改完文字后找不到这个元素。".into()))?;
            doc["els"][&k]["fp"] = json!(canvas::fingerprint(&new, &tag));
        }
        if doc != old {
            save_canvas(&conn, &user, &doc)?;
        }
        // The preview's positions moved too: it reloads.
        done(&conn, json!({ "reload": by != 0, "entry": entry }))
    })
    .await
}

/// The record a text on the page came from, found by the text itself, and that text changed in it as a draft:
/// the one string field, of all the records, that holds exactly `was`. None, or more than one, is an error
/// (`text` then says the page cannot be changed there). Answers as `text` does, with what was changed.
// ponytail: found by its value, not traced through the template; a text that two records share is left to the
// chat or the record's own page. Trace outputs in the preview's render if that turns out common.
fn from_record(app: &crate::App, user: &AdminUser, was: &str, text: &str) -> Result<Out, String> {
    // The preview sends a text as its element held it: the template's own line wrap and indentation around
    // `{{ … }}` are not part of what the record holds.
    let (was, text) = (was.trim(), text.trim());
    let conn = app.conn();
    // A cheap first look in the database, by the text's longest run that JSON and HTML write as it is; then
    // field by field.
    let run = was.split(['&', '<', '>', '"', '\\', '\n', '\t']).max_by_key(|s| s.len()).unwrap_or_default();
    let like = format!("%{}%", run.replace('%', "\\%").replace('_', "\\_"));
    let sql = format!("SELECT id, collection, coalesce(draft, published) FROM records WHERE coalesce(draft, published) {} ?1 ESCAPE '\\' LIMIT 20", conn.engine().like());
    let rows: Vec<(i64, String, Option<String>)> = conn
        .prepare(&sql)
        .and_then(|mut q| q.query_map([&like], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|rows| rows.flatten().collect()))
        .map_err(|e| e.to_string())?;
    // A field that is the text, or else (a paragraph of a long text, of a rich text) holds it once: its new value.
    let (mut whole, mut part): (Vec<_>, Vec<_>) = (vec![], vec![]);
    for (id, collection, doc) in rows {
        let Ok(def) = changes::effective_def(&conn, &collection) else { continue };
        let doc: Value = doc.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default();
        for f in def.fields.iter().filter(|f| matches!(f.kind, FieldType::Text | FieldType::Richtext)) {
            let Some(v) = doc[&f.name].as_str() else { continue };
            let found = (id, f.name.clone(), def.title.clone(), f.title.clone());
            if f.kind == FieldType::Text && v.trim() == was {
                whole.push((found, text.to_string()));
                continue;
            }
            // Rich text is HTML: the words are there as HTML writes them.
            let (needle, new) = match f.kind {
                FieldType::Richtext => (html(was), html(text)),
                _ => (was.to_string(), text.to_string()),
            };
            // ponytail: a short text could sit by chance in an unrelated record; under 6 characters only a whole
            // field counts.
            if was.chars().count() >= 6 && v.matches(needle.as_str()).count() == 1 {
                part.push((found, v.replacen(needle.as_str(), &new, 1)));
            }
        }
    }
    let one = match (whole.len(), part.len()) {
        (1, _) => whole.pop(),
        (0, 1) => part.pop(),
        _ => None,
    };
    let Some(((id, field, collection, title), text)) = one else { return Err("不止一处，或者一处都没有".into()) };
    let (id, text) = (&id, text.as_str());
    // A hand edit like any other: on the line, taken back and done again from there.
    let target = Target::Record(*id);
    let before = hand::before(&conn, std::slice::from_ref(&target))?;
    drop(conn);
    crate::tools::call(app, &user.actor(), "update_record", json!({ "id": id, "data": { field: text }, "note": "在预览里直接改文字" }))?;
    let conn = app.conn();
    let what = json!({ "kind": "record", "label": format!("{collection} · {title}"), "new": text.chars().take(200).collect::<String>() });
    let entry = hand::record(&conn, &user.actor(), before, &what)?;
    done(&conn, json!({ "reload": true, "entry": entry, "record": { "id": id, "collection": collection, "field": title } })).map_err(|_| "".to_string())
}

/// Words as HTML writes them.
fn html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A record as its draft has it (its live copy when nothing waits), with its collection's definition.
struct Written {
    id: i64,
    def: CollectionDef,
    doc: Value,
}

/// Record `id`, to be written on a page. None when it is not there or waits to be deleted.
fn record_doc(conn: &Connection, id: i64) -> Option<Written> {
    let (collection, doc): (String, Option<String>) =
        conn.query_row("SELECT collection, coalesce(draft, published) FROM records WHERE id = ?1 AND draft_deleted = 0", [id], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    Some(Written { id, def: changes::effective_def(conn, &collection).ok()?, doc: serde_json::from_str(&doc?).ok()? })
}

/// Writes `value` into one field of a record: a draft, and a hand edit like any other, on the line of operations. `update_record` checks it as it checks every write (who may, what the field
/// takes; rich text is cleaned there). A record that has never been live takes its address from its title while
/// it is being written: the answer then says where its page is now (`path`).
fn write_field(app: &crate::App, user: &AdminUser, rec: &Written, field: &FieldDef, value: Value, said: &str) -> Result<Out, Out> {
    let Written { id, def, doc: was } = rec;
    let id = *id;
    let target = Target::Record(id);
    let before = hand::before(&app.conn(), std::slice::from_ref(&target)).map_err(internal)?;
    crate::tools::call(app, &user.actor(), "update_record", json!({ "id": id, "data": { field.name.as_str(): value }, "note": TYPED_NOTE })).map_err(bad)?;
    let conn = app.conn();
    let mut now = was.clone();
    now[field.name.as_str()] = value;
    let path = match crate::routes::follow_title(&conn, def, id, was, &now).map_err(internal)? {
        Some(_) => crate::routes::url_for(&conn, Mode::Preview, def, id, &now),
        None => None,
    };
    let what = json!({ "kind": "record", "label": format!("{} · {}", def.title, field.title), "new": said.trim().chars().take(200).collect::<String>() });
    let entry = hand::record(&conn, &user.actor(), before, &what).map_err(internal)?;
    done(&conn, json!({ "reload": true, "entry": entry, "path": path }))
}

/// A text typed into an element that shows one field of one record and nothing else (`of`: `<record>:<field>`):
/// the field's new value. Typed where a rich text goes, each line is a paragraph.
fn typed_field(app: &crate::App, user: &AdminUser, of: &str, text: &str) -> Result<Out, Out> {
    let no = || bad("这里显示的内容已经变了，不能直接写：请刷新预览再试。");
    let (id, name) = of.split_once(':').and_then(|(id, name)| Some((id.parse::<i64>().ok()?, name))).ok_or_else(no)?;
    let rec = record_doc(&app.conn(), id).ok_or_else(no)?;
    let field = rec.def.field(name).filter(|f| !f.multiple).ok_or_else(no)?.clone();
    let value = match field.kind {
        FieldType::Text => json!(text.trim()),
        FieldType::Richtext => json!(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| format!("<p>{}</p>", html(l))).collect::<String>()),
        _ => return Err(no()),
    };
    write_field(app, user, &rec, &field, value, text)
}

/// A text typed into one element of a record's rich text (`canvas::record_path`): that element's words change in
/// the record, the rest of the field stays as written.
fn typed_element(app: &crate::App, user: &AdminUser, (id, name, n): (i64, &str, usize), f: &TextForm) -> Result<Out, Out> {
    let gone = || bad("这个元素已经不在这条内容里了：请刷新预览。");
    let rec = record_doc(&app.conn(), id).ok_or_else(gone)?;
    let field = rec.def.field(name).filter(|f| f.kind == FieldType::Richtext && !f.multiple).ok_or_else(gone)?.clone();
    let source = rec.doc[name].as_str().unwrap_or_default();
    let tag = canvas::tags(source).into_iter().nth(n - 1).ok_or_else(gone)?;
    if !f.tag.is_empty() && !f.tag.eq_ignore_ascii_case(&tag.name) {
        return Err(bad("这个元素已经变了（文件刚被改过）：请刷新预览再选。"));
    }
    let new = match serde_json::from_str::<Vec<String>>(&f.pieces) {
        Ok(pieces) => canvas::set_pieces_of(source, n, &pieces, false),
        Err(_) => canvas::set_text_of(source, n, &f.text, false).map(|(new, _, _)| new),
    }
    .map_err(bad)?;
    write_field(app, user, &rec, &field, json!(new), &f.text)
}

#[derive(Deserialize)]
pub struct RecordForm {
    csrf: String,
    collection: String,
}

/// What a record made from the preview starts with: nothing, but for the fields that must be filled in, which get
/// something a person sees on the page and changes there.
// ponytail: a guess per kind of field; a required date, picture or relation has none, and such a record is made
// in its form. A draft that may wait for its required fields until it is published would need no guesses.
fn starter(def: &CollectionDef, en: bool) -> Result<Value, String> {
    let untitled = if en { "Untitled" } else { "未命名" };
    let mut data = serde_json::Map::new();
    for f in def.fields.iter().filter(|f| f.required && f.default.is_none()) {
        let v = match f.kind {
            _ if f.multiple => None,
            FieldType::Text => Some(json!(untitled)),
            FieldType::Richtext => Some(json!(format!("<p>{untitled}</p>"))),
            FieldType::Number => Some(json!(0)),
            FieldType::Boolean => Some(json!(false)),
            FieldType::Select => f.options.first().map(|o| json!(o)),
            _ => None,
        };
        data.insert(f.name.clone(), v.ok_or_else(|| format!("新建「{}」要先填「{}」，这在页面上填不了：请到它的列表里新建。", def.title, f.title))?);
    }
    Ok(Value::Object(data))
}

/// Makes a record from the preview: a draft of a kind of content that has a page for each record, with nothing
/// in it yet. Answers with where its own page is, for the preview to open and the person to write on.
pub async fn new_record(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Form(f): Form<RecordForm>) -> Response {
    blocking(move || {
        session::check_csrf(&user, &f.csrf).map_err(|s| Out::Fail(s, "表单已失效，请刷新页面后再试。".into()))?;
        let en = crate::i18n::Lang::of_prefs(&user.prefs) == crate::i18n::Lang::En;
        let (def, data) = {
            let conn = app.conn();
            let def = changes::effective_def(&conn, &f.collection).map_err(bad)?;
            if crate::routes::template(&conn, Mode::Preview, &def.name).is_none() {
                return Err(bad(format!("「{}」还没有自己的网页，所以不能在预览里新建：请到它的列表里新建，或者在对话里说给它做一个网页。", def.title)));
            }
            let data = starter(&def, en).map_err(bad)?;
            (def, data)
        };
        // `create_record` checks who may and what the record must hold, like every other way of making one.
        let made = crate::tools::call(&app, &user.actor(), "create_record", json!({ "collection": def.name, "data": data, "note": RECORD_NOTE })).map_err(bad)?;
        let id = made["id"].as_i64().ok_or_else(|| internal("新建的内容没有编号。".into()))?;
        let conn = app.conn();
        let rec = record_doc(&conn, id).ok_or_else(|| internal("找不到刚新建的内容。".into()))?;
        let path = crate::routes::url_for(&conn, Mode::Preview, &def, id, &rec.doc).ok_or_else(|| internal("刚新建的内容没有网址。".into()))?;
        // It had no draft before: taking the entry back sets the record aside.
        let before = hand::before(&conn, &[]).map_err(internal)?.and_clean([Target::Record(id)]);
        let entry = hand::record(&conn, &user.actor(), before, &json!({ "kind": "new", "title": def.title, "path": path })).map_err(internal)?;
        done(&conn, json!({ "id": id, "path": path, "entry": entry }))
    })
    .await
}

#[derive(Deserialize)]
pub struct ElementForm {
    csrf: String,
    src: String,
    /// `remove`, `duplicate`, `earlier` or `later`.
    action: String,
    #[serde(default)]
    tag: String,
}

/// Removes an element from its template, puts a copy of it right after itself, or trades its place with the
/// element before or after it. Hand edits of the elements that move go with them.
pub async fn element_action(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Form(f): Form<ElementForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        if !["duplicate", "remove", "earlier", "later"].contains(&f.action.as_str()) {
            return Err(bad("只能复制（duplicate）、删除（remove）、往前移（earlier）或往后移（later）。"));
        }
        let conn = app.conn();
        let (path, source, tag) = element(&conn, &f.src, &f.tag)?;
        let mut what = what(&f.action, &path, &source, &tag);
        let entry = if matches!(f.action.as_str(), "earlier" | "later") {
            let (new, traded) = canvas::swap(&source, tag.n, f.action == "earlier").map_err(bad)?;
            // Kept with the entry, so that taking it back moves the style edits back the same way.
            what["traded"] = json!(traded);
            let entry = stage(&conn, &user, &path, &new, &what)?;
            trade_canvas(&conn, &user, &path, traded)?;
            entry
        } else {
            let (new, from, by) = canvas::restructure(&source, tag.n, f.action == "duplicate").map_err(bad)?;
            let entry = stage(&conn, &user, &path, &new, &what)?;
            shift_canvas(&conn, &user, &path, from, by)?;
            entry
        };
        done(&conn, json!({ "entry": entry }))
    })
    .await
}

#[derive(Deserialize)]
pub struct LinkForm {
    csrf: String,
    src: String,
    href: String,
    #[serde(default)]
    tag: String,
}

/// Points a link at another address.
pub async fn link(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Form(f): Form<LinkForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        let conn = app.conn();
        let (path, source, tag) = element(&conn, &f.src, &f.tag)?;
        let (new, old) = canvas::set_link(&source, tag.n, &f.href).map_err(bad)?;
        let mut what = what("link", &path, &source, &tag);
        what["old"] = json!(old);
        what["new"] = json!(f.href.trim());
        let entry = stage(&conn, &user, &path, &new, &what)?;
        done(&conn, json!({ "entry": entry }))
    })
    .await
}

#[derive(Deserialize)]
pub struct AddForm {
    csrf: String,
    /// The element clicked: the new one goes into it, or into the nearest block around it.
    src: String,
    /// `text`, `rect`, `circle`, `line` or `button`.
    kind: String,
}

/// Adds an element with the pen. Returns its `src`, so the preview can put it where the click was.
pub async fn add(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Form(f): Form<AddForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        let en = crate::i18n::Lang::of_prefs(&user.prefs) == crate::i18n::Lang::En;
        let conn = app.conn();
        let (path, source, tag) = element(&conn, &f.src, "")?;
        let (new, n) = canvas::add(&source, tag.n, &f.kind, en).map_err(bad)?;
        let entry = stage(&conn, &user, &path, &new, &json!({ "kind": "add", "src": format!("{path}#{n}"), "added": f.kind }))?;
        shift_canvas(&conn, &user, &path, n, 1)?;
        done(&conn, json!({ "src": format!("{path}#{n}"), "entry": entry }))
    })
    .await
}

/// Uploads an image and adds it with the pen (`mode=add`, into the element `src` like `add`), or points the
/// `<img>` at `src` to it (`mode=replace`). Multipart: `csrf`, `src`, `mode`, `file`.
pub async fn image(State(app): State<Shared>, Extension(user): Extension<AdminUser>, req: axum::extract::Request) -> Response {
    let posted = match super::content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return axum::response::IntoResponse::into_response(o),
    };
    blocking(move || {
        // `checked` has seen the CSRF token.
        may_edit(&user)?;
        let Some((_, name, bytes)) = posted.files.iter().find(|(input, _, _)| input == "file") else {
            return Err(bad("没有收到图片：请先选一张。"));
        };
        let src = posted.one("src").to_string();
        let replace = match posted.one("mode") {
            "replace" => true,
            "add" => false,
            _ => return Err(bad("只能添加（add）或替换（replace）图片。")),
        };
        // Nothing is stored for an element that is not there, or that is not an image to replace.
        {
            let (_, _, tag) = element(&app.conn(), &src, posted.one("tag"))?;
            if replace && tag.name != "img" {
                return Err(bad("只有图片能换图片。"));
            }
        }
        // Uploads are checked by their content: images and PDFs. Only an image fits here.
        let url = crate::media::store_upload(&app, name, bytes).map_err(bad)?;
        if url.ends_with(".pdf") {
            return Err(bad("这里只能用图片，不能用 PDF。"));
        }
        // Read and write the template under one lock, so nothing written meanwhile is lost.
        let conn = app.conn();
        let (path, source, tag) = element(&conn, &src, posted.one("tag"))?;
        let (new, n) = if replace {
            (canvas::replace_image(&source, tag.n, &url).map_err(bad)?, tag.n)
        } else {
            canvas::add_markup(&source, tag.n, &canvas::image_element(&url).map_err(bad)?).map_err(bad)?
        };
        let what = match replace {
            true => what("image", &path, &source, &tag),
            false => json!({ "kind": "add", "src": format!("{path}#{n}"), "added": "image" }),
        };
        let entry = stage(&conn, &user, &path, &new, &what)?;
        // A replaced image keeps its place (its fingerprint ignores `src`); an added one moves those after it.
        if !replace {
            shift_canvas(&conn, &user, &path, n, 1)?;
        }
        done(&conn, json!({ "src": format!("{path}#{n}"), "entry": entry }))
    })
    .await
}

#[derive(Deserialize)]
pub struct InfoQuery {
    src: String,
    /// The address of the page being looked at.
    #[serde(default)]
    page: String,
}

/// What the bar shows about the selected element: how many pages share it (its file is a layout or a
/// fragment), the widths at which it has edits of its own, and where it points when it is a link.
pub async fn info(State(app): State<Shared>, axum::extract::Query(q): axum::extract::Query<InfoQuery>) -> Response {
    blocking(move || {
        // An element of a record's rich text is on that record's pages only, and has no styles of its own yet.
        if canvas::parse_record_src(&q.src).is_some() {
            return Ok(Out::Json(json!({ "pages": 1, "tiers": [], "href": null })));
        }
        let conn = app.conn();
        let (path, source, tag) = element(&conn, &q.src, "")?;
        let k = key(&path, &tag);
        let mut stmt = conn
            .prepare("SELECT path, coalesce(draft, published) FROM site_files WHERE draft_deleted = 0 AND path LIKE '%.html'")
            .map_err(|e| internal(e.to_string()))?;
        let files: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))
            .map_err(|e| internal(e.to_string()))?
            .filter_map(|r| r.ok())
            .map(|(p, j)| (p, j.and_then(|j| serde_json::from_str::<String>(&j).ok()).unwrap_or_default()))
            .collect();
        let doc = changes::setting(&conn, canvas::KEY, true);
        Ok(Out::Json(json!({ "pages": canvas::pages_using(&files, &path), "tiers": canvas::tiers_of(&doc, &k, &q.page), "href": canvas::link_of(&source, &tag) })))
    })
    .await
}

#[derive(Deserialize)]
pub struct ResetForm {
    csrf: String,
    src: String,
    tier: String,
}

/// Drops the element's edits for one width, so it looks as the wider widths make it ("reset to desktop").
pub async fn reset(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Form(f): Form<ResetForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        if !["tablet", "mobile"].contains(&f.tier.as_str()) {
            return Err(bad("只能恢复平板（tablet）或手机（mobile）宽度。"));
        }
        let conn = app.conn();
        let (path, source, tag) = element(&conn, &f.src, "")?;
        let k = key(&path, &tag);
        let old = changes::setting(&conn, canvas::KEY, true);
        let doc = canvas::reset_tier(&old, &k, &f.tier);
        save_canvas(&conn, &user, &doc)?;
        let entry = note_styles(&conn, &user, &old, &doc, &k, &canvas::label(&source, &tag), &canvas::fingerprint(&source, &tag))?;
        done(&conn, json!({ "entry": entry }))
    })
    .await
}

// ---- what was changed by hand, and taking it back ----

/// The list of hand edits the workbench shows: a fragment of HTML, newest first.
pub async fn hand_list(State(app): State<Shared>, Extension(user): Extension<AdminUser>) -> Response {
    blocking(move || {
        let shown = hand::list(&app.conn()).map_err(internal)?;
        let entries: Vec<Value> = shown
            .into_iter()
            .map(|s| json!({ "id": s.entry.id, "at": s.entry.at, "actor": s.entry.actor, "what": s.entry.what, "undo": s.undo, "along": s.along }))
            .collect();
        let lang = crate::i18n::Lang::of_prefs(&user.prefs);
        Ok(Out::Page(StatusCode::OK, "hand.html", json!({ "entries": entries, "can_edit": may_edit(&user).is_ok(), "lang": lang.code() })))
    })
    .await
}

/// Where the element of a style entry is in its file now: where the entry found it when it still is that
/// element, else the one element like it.
fn find_again(source: &str, what: &Value) -> Option<canvas::Tag> {
    let (_, n) = canvas::parse_src(what["src"].as_str()?)?;
    let tags = canvas::tags(source);
    let fp = what["fp"].as_str().unwrap_or_default();
    let like = |t: &&canvas::Tag| canvas::fingerprint(source, t) == fp;
    let there = tags.get(n - 1);
    if let Some(t) = there.filter(like) {
        return Some(t.clone());
    }
    let same: Vec<&canvas::Tag> = tags.iter().filter(like).collect();
    match same.as_slice() {
        [one] => Some((*one).clone()),
        // Its text was changed since: the same kind of element at the same place is still it.
        _ => there.filter(|t| what["el"]["tag"] == t.name.as_str()).cloned(),
    }
}

#[derive(Deserialize)]
pub struct TakeBackForm {
    csrf: String,
    /// How many other entries the admin agreed may go with this one. Absent: they were told already (the list of
    /// hand edits says it on the button).
    along: Option<usize>,
}

/// What an entry was, in a few words, to say which others go with one.
fn said(lang: crate::i18n::Lang, e: &hand::Entry) -> String {
    use crate::i18n::tr;
    let w = &e.what;
    let kind = match w["kind"].as_str().unwrap_or_default() {
        "chat" => return format!("{}{}", tr(lang, "助手："), tr(lang, w["label"].as_str().unwrap_or_default())),
        "style" => "改了样式",
        "text" => "改了文字",
        "link" => "改了链接",
        "remove" => "删除了元素",
        "duplicate" => "复制了一份",
        "earlier" => "往前移了一位",
        "later" => "往后移了一位",
        "add" => "添加了元素",
        "image" => "换了图片",
        "page" => "新建了网页",
        "new" => "新建了内容",
        "nav" => "在导航里加了链接",
        "file" => "改了源码",
        "record" => return format!("{}{}", tr(lang, "改了内容："), w["label"].as_str().unwrap_or_default()),
        _ => "手动改动",
    };
    match w["el"]["text"].as_str().or(w["title"].as_str()).filter(|t| !t.is_empty()) {
        Some(t) => format!("{} “{t}”", tr(lang, kind)),
        None => tr(lang, kind).into_owned(),
    }
}

/// Takes one change back (the assistant's or one by hand). A style edit sets each property back to what it was,
/// whatever else changed since; an edit that rewrote drafts puts them back, with the later edits of those drafts.
pub async fn hand_undo(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, Form(f): Form<TakeBackForm>) -> Response {
    blocking(move || take_back(&app, &user, id, &f, false)).await
}

/// Does a change that was taken back again: a style edit sets each property to what the edit made it; an edit that
/// rewrote drafts puts back what it had left there, with the edits taken back together with it.
pub async fn hand_redo(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, Form(f): Form<TakeBackForm>) -> Response {
    blocking(move || take_back(&app, &user, id, &f, true)).await
}

/// Taking back and doing again, checked alike: the CSRF token; an entry outside the admin's surfaces is answered as
/// one that is not there; every draft it rewrites must be one they may change. Asking for what is already so is
/// done at once (the page's line of operations may hold a step undone from elsewhere). When others go with it and
/// the admin did not agree to that many, nothing is done and the answer says which (`ask`).
fn take_back(app: &Shared, user: &AdminUser, id: i64, f: &TakeBackForm, redo: bool) -> Result<Out, Out> {
    session::check_csrf(user, &f.csrf).map_err(|s| Out::Fail(s, "表单已失效，请刷新页面后再试。".into()))?;
    let conn = app.conn();
    let actor = user.actor();
    let reach = crate::reach::Reach::of(&conn, &actor);
    let within = |t: &str| reach.as_ref().is_none_or(|r| Target::parse(t).is_ok_and(|t| r.target(&conn, &t)));
    let theirs = |t: &str| within(t) && Target::parse(t).is_ok_and(|t| actor.can(changes::own_scope(&t)));
    // What went live since is marked so first.
    hand::count(&conn).map_err(internal)?;
    let entry = hand::get(&conn, id)
        .map_err(internal)?
        .filter(|e| e.about.iter().all(|t| within(t)))
        .ok_or_else(|| Out::Fail(StatusCode::NOT_FOUND, hand::GONE.into()))?;
    if entry.published() {
        return Err(Out::Fail(StatusCode::GONE, "已经发布了，到发布记录里恢复。".into()));
    }
    if entry.undone() != redo {
        return done(&conn, json!({ "already": true }));
    }
    let involved = hand::involved(&conn, id, redo).map_err(bad)?;
    if !involved.iter().flat_map(|e| &e.about).all(|t| theirs(t)) {
        return Err(Out::Fail(StatusCode::FORBIDDEN, "你的角色不能改这处改动的内容，所以不能撤销或重做它。".into()));
    }
    let others: Vec<&hand::Entry> = involved.iter().filter(|e| e.id != id).collect();
    if f.along.is_some_and(|agreed| others.len() > agreed) {
        let lang = crate::i18n::Lang::of_prefs(&user.prefs);
        return done(&conn, json!({ "ask": others.len(), "which": others.iter().map(|e| said(lang, e)).collect::<Vec<_>>() }));
    }
    let said_done = if redo { "redone" } else { "undone" };
    if entry.what["kind"] == "style" {
        let lost = || bad("找不到这个元素了（它所在的文件之后被改过）：这处样式改动撤销不了，可以在画板上重新调，或者在「发布」里放弃手动调整。");
        let path = entry.what["src"].as_str().and_then(canvas::parse_src).map(|(p, _)| p.to_string()).ok_or_else(lost)?;
        let source = site::file(&conn, Mode::Preview, &path).map_err(internal)?.ok_or_else(lost)?;
        let tag = find_again(&source, &entry.what).ok_or_else(lost)?;
        let (k, fp) = (key(&path, &tag), canvas::fingerprint(&source, &tag));
        let mut doc = changes::setting(&conn, canvas::KEY, true);
        let page = entry.what["page"].as_str();
        let steps: Vec<&Value> = entry.what["changes"].as_array().into_iter().flatten().collect();
        // Back: the last step first, each to what it found. Again: in order, each to what it made.
        for c in if redo { steps } else { steps.into_iter().rev().collect() } {
            let (tier, prop) = (c["tier"].as_str().unwrap_or_default(), c["prop"].as_str().unwrap_or_default());
            doc = canvas::set_style(&doc, &k, &fp, page, tier, prop, c[if redo { "new" } else { "old" }].as_str()).map_err(bad)?;
        }
        save_canvas(&conn, user, &doc)?;
        hand::set_undone(&conn, id, !redo).map_err(internal)?;
        return done(&conn, json!({ said_done: 1 }));
    }
    // The files it rewrites, as they are now: the style edits of their elements follow them.
    let mut files: Vec<String> = involved.iter().flat_map(|e| &e.about).filter_map(|t| t.strip_prefix("file:").map(String::from)).collect();
    files.sort();
    files.dedup();
    let mut was = vec![];
    for p in &files {
        was.push(site::file(&conn, Mode::Preview, p).map_err(internal)?.unwrap_or_default());
    }
    let moved = match redo {
        false => hand::undo(&conn, &actor, id, UNDO_NOTE),
        true => hand::redo(&conn, &actor, id, REDO_NOTE),
    }
    .map_err(bad)?;
    // Two elements that traded places, and nothing else with it: their style edits go back as they came, by
    // position (taken back, the second is the first again).
    let traded = (involved.len() == 1).then_some(&entry.what["traded"]).and_then(|t| serde_json::from_value::<[usize; 3]>(t.clone()).ok());
    for (p, old) in files.iter().zip(&was) {
        let now = site::file(&conn, Mode::Preview, p).map_err(internal)?.unwrap_or_default();
        match traded {
            Some([at, a, b]) => trade_canvas(&conn, user, p, if redo { [at, a, b] } else { [at, b, a] })?,
            None => follow_canvas(&conn, user, p, old, &now)?,
        }
    }
    done(&conn, json!({ said_done: moved.len() }))
}

// ---- a new page ----

#[derive(Deserialize)]
pub struct PageForm {
    csrf: String,
    title: String,
    /// The page's address: `/pricing`, `teacher/help`.
    address: String,
    /// `1`: also add a link to it where the site's navigation is.
    #[serde(default)]
    nav: String,
}

/// The address a page file answers at: `about.html` at `/about`, `shop/index.html` at `/shop/`.
fn address_of(file: &str) -> String {
    let stem = file.strip_suffix(".html").unwrap_or(file);
    match stem.strip_suffix("index") {
        Some(dir) if dir.is_empty() || dir.ends_with('/') => format!("/{dir}"),
        _ => format!("/{stem}"),
    }
}

/// Makes a new page by hand: a file like the pages beside it (same layout), with its title, as a draft. With
/// `nav`, a link to it is added after the last link of the layout's navigation.
pub async fn new_page(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Form(f): Form<PageForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        let title = super::simple::named(&f.title, "给网页起个标题（最多 80 个字）。").map_err(bad)?;
        let address = f.address.trim().trim_matches('/');
        if address.is_empty() {
            return Err(bad("写上网页的网址，比如 /pricing。"));
        }
        if address.rsplit('/').next().is_some_and(|name| name.contains('.')) {
            return Err(bad("网址里不用写扩展名：写 /pricing 就行。"));
        }
        let file = format!("{address}.html");
        site::check_path(&file).map_err(bad)?;
        let en = crate::i18n::Lang::of_prefs(&user.prefs) == crate::i18n::Lang::En;
        let conn = app.conn();
        if site::file(&conn, Mode::Preview, &file).map_err(internal)?.is_some() || site::file(&conn, Mode::Preview, &format!("{address}/index.html")).map_err(internal)?.is_some() {
            return Err(bad(format!("已经有 /{address} 这个网页了：换一个网址，或者直接打开它来改。")));
        }
        changes::check_file_count(&conn, std::slice::from_ref(&file)).map_err(bad)?;
        // Made like the home page of the folder it is in (a surface has its own layout), else like the site's.
        let dir = address.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"));
        let mut sample = None;
        for near in [format!("{dir}index.html"), "index.html".to_string()] {
            sample = site::file(&conn, Mode::Preview, &near).map_err(internal)?;
            if sample.is_some() {
                break;
            }
        }
        let hint = if en { "A new page. Click any text to change it, or tell the chat what goes here." } else { "这是新网页。点一下文字就能改，或者在对话里说这里要放什么。" };
        let content = canvas::page_like(sample.as_deref(), title, hint);
        let url = address_of(&file);
        site::check_file(&file, &content).map_err(bad)?;
        let before = hand::before(&conn, &[Target::File(file.clone())]).map_err(internal)?;
        changes::stage_file(&conn, &user.actor(), &file, &content, PAGE_NOTE).map_err(internal)?;
        let entry = hand::record(&conn, &user.actor(), before, &json!({ "kind": "page", "path": url, "title": title })).map_err(internal)?;

        let mut nav = Value::Null;
        if f.nav == "1" {
            // The reason goes out inside JSON, where nothing translates it on the way.
            let lang = crate::i18n::Lang::of_prefs(&user.prefs);
            nav = json!(match link_in_nav(&conn, &user, &url, title, &url) {
                Ok(_) => String::new(),
                Err(why) => crate::i18n::tr(lang, &why).into_owned(),
            });
        }
        done(&conn, json!({ "path": url, "nav": nav, "entry": entry }))
    })
    .await
}

#[derive(Deserialize)]
pub struct NavForm {
    csrf: String,
    /// The page being looked at: its navigation is the one that gets the link.
    #[serde(default)]
    p: String,
    title: String,
    href: String,
}

/// Adds a link to the site's navigation: its name and where it goes.
pub async fn nav_add(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Form(f): Form<NavForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        let title = super::simple::named(&f.title, "给这一项起个名字（最多 80 个字）。").map_err(bad)?;
        let conn = app.conn();
        let entry = link_in_nav(&conn, &user, if f.p.is_empty() { "/" } else { &f.p }, title, &f.href).map_err(bad)?;
        done(&conn, json!({ "entry": entry }))
    })
    .await
}

/// Adds a link named `title` to `url` where the page at `address` keeps the site's navigation: a copy of the
/// last link there, renamed and pointed. Returns its entry; `Err` says why not.
fn link_in_nav(conn: &Connection, user: &AdminUser, address: &str, title: &str, url: &str) -> Result<Option<i64>, String> {
    let none = "没有找到网站的导航（页面用的版式里要有 <nav>，里面有链接），所以没有加：可以在对话里说把它加到哪里。";
    let (layout, source) = super::simple::nav_file(conn, address)?.ok_or(none)?;
    let last = canvas::nav_link(&source).ok_or(none)?;
    let (copied, at, by) = canvas::restructure(&source, last, true)?;
    let odd = |e: String| format!("导航里的链接不是纯文字的（{e}），所以没有加：可以在对话里说把它加进去。");
    let (named, _, _) = canvas::set_text(&copied, at, title).map_err(odd)?;
    let (new, _) = canvas::set_link(&named, at, url).map_err(odd)?;
    let what = json!({ "kind": "nav", "src": format!("{layout}#{at}"), "title": title, "new": url });
    let out = |o: Out| match o {
        Out::Fail(_, why) => why,
        _ => "没能保存导航。".to_string(),
    };
    let entry = stage(conn, user, &layout, &new, &what).map_err(out)?;
    shift_canvas(conn, user, &layout, at, by).map_err(out)?;
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::address_of;

    #[test]
    fn a_page_file_answers_at_its_address() {
        assert_eq!(address_of("about.html"), "/about");
        assert_eq!(address_of("index.html"), "/");
        assert_eq!(address_of("shop/index.html"), "/shop/");
        assert_eq!(address_of("shop/reindex.html"), "/shop/reindex");
    }
}
