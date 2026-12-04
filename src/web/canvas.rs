//! The preview's canvas: saving what an admin changes by hand. The preview frame only reports what was pointed
//! at; the admin page sends the edit here with its CSRF token, and everything in it is checked as if it came
//! from anyone: the element must exist in the file's draft, properties and values come from fixed lists, text
//! is escaped. Edits are drafts like any other change, and each one is written down (`hand`), so the admin can
//! show what was changed by hand and take any of it back.

use super::Office;
use super::content::{blocking, internal, Out};
use super::session::{self, AdminUser};
use crate::changes::{self, Target};
use crate::db::Connection;
use crate::schema::{CollectionDef, FieldDef, FieldType};
use crate::site::{self, Mode};
use crate::{canvas, hand};
use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::Response;
use axum::{Extension, Form};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

const NOTE: &str = canvas::HAND_NOTE;
const UNDO_NOTE: &str = canvas::UNDO_NOTE;
const REDO_NOTE: &str = canvas::REDO_NOTE;
const PAGE_NOTE: &str = canvas::PAGE_NOTE;
const RECORD_NOTE: &str = "在预览里新建";
const TYPED_NOTE: &str = "在页面上直接写";

/// The elements of a page that Enter ends with a new paragraph after them.
const GOES_ON: [&str; 9] = ["p", "li", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote"];

/// Steps of one action (a drag, a preset's five properties) arrive one by one: within this many seconds they
/// are one entry.
const ONE_ACTION: u32 = 10;

#[derive(Deserialize)]
pub struct StyleForm {
    csrf: String,
    /// The load of the page in the preview this comes from, as `hello` answered (`on_drawn`).
    #[serde(default)]
    drawn: String,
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
    /// The words of an element the page's script draws, to say which it was in the list of hand edits.
    #[serde(default)]
    text: String,
    /// What the person did that this is a step of (a drag's width, height and place; a preset's five properties):
    /// the steps of one action are one entry, taken back together, and the next action is an entry of its own.
    /// Empty: a step joins the entry of the same element written in the last `ONE_ACTION` seconds.
    #[serde(default)]
    action: String,
}

fn all() -> String {
    "all".into()
}

#[derive(Deserialize)]
pub struct TextForm {
    csrf: String,
    /// The load of the page in the preview this comes from, as `hello` answered (`on_drawn`).
    #[serde(default)]
    drawn: String,
    src: String,
    text: String,
    #[serde(default)]
    tag: String,
    /// The text as it was shown before the edit: when the page did not write it itself, it came from a record
    /// (`from_record`), and this is how that record is found. Sent with every edit from the preview, and the words
    /// are written only where they are shown now (`seen`); the admin's own fields send none.
    #[serde(default)]
    was: Option<String>,
    /// The text's pieces, as JSON, when it holds bold, links and the like (`canvas::set_pieces`).
    #[serde(default)]
    pieces: String,
    /// `<record>:<field>`, when the element said it shows that field of that record and nothing else
    /// (`data-hc-field`): the text is that field's new value. With `@<language>` after it the page was in another
    /// of the site's languages.
    #[serde(default)]
    field: String,
    /// `1`: the text was ended with Enter in a record's rich text, so the next paragraph begins after it.
    #[serde(default)]
    next: String,
    /// The template of the page the preview shows, as the preview's own script read it before the page's scripts ran.
    #[serde(default)]
    page: String,
    /// Sent by the admin when it takes out the paragraph Enter began, which the person left without a word
    /// (`dropBegun`): the step of the line that began it, as the answer to that Enter said (`entry`).
    #[serde(default)]
    begun: Option<String>,
}

/// An edit whose element no longer shows what the person saw when they began typing in it: a conflict (409), told
/// as it is, never turned into a question for the chat as a refusal (400) of words the canvas cannot place is.
const NOT_SEEN: &str = "这里显示的字和文件里现在的不一样（页面的脚本动过它，或刚有别的修改）：没有写进去。请刷新预览再试。";

fn bad(msg: impl Into<String>) -> Out {
    Out::Fail(StatusCode::BAD_REQUEST, msg.into())
}

/// The draft source of the element named by `src` and its tag, or why it cannot be edited: an element of a site
/// file, or of a record's rich text (`canvas::record_path`), whose "file" is that field of the record's draft.
/// `expect` is the tag name the admin saw (empty: not checked): when the source changed meanwhile and another
/// element now sits there, nothing is edited.
fn element(conn: &Connection, src: &str, expect: &str) -> Result<(String, String, canvas::Tag), Out> {
    // Only its look can change: the rest of it is the script's.
    if canvas::split_key(src).1.is_some() {
        return Err(bad(DRAWN));
    }
    let (path, n, source, gone) = match canvas::parse_record_src(src) {
        Some((id, field, n)) => {
            let gone = "这个元素已经不在这条内容里了：请刷新预览。";
            let rec = record_doc(conn, id).ok_or_else(|| bad(gone))?;
            rec.def.field(field).filter(|f| f.kind == FieldType::Richtext && !f.multiple).ok_or_else(|| bad(gone))?;
            (canvas::record_path(id, field), n, rec.doc[field].as_str().unwrap_or_default().to_string(), gone)
        }
        // The system's own page for a record that has none (`pages::record_alone`).
        None if src.starts_with("_hc/record.html#") => return Err(bad("这是系统自带的页面，它本身的样子改不了：上面的字可以点两下改，正文里面的东西都能改。")),
        None => {
            let (path, n) = canvas::parse_src(src).ok_or_else(|| bad("不认识这个元素：请刷新预览再选。"))?;
            // Only a page template's markup: a script, a function or the server's files are program code, where
            // words written as markup would be code.
            if !canvas::page_template(path) {
                return Err(bad("画板只能改网页模板（.html）里的元素：这个文件是脚本或服务器的，请在对话里说。"));
            }
            let source = site::file(conn, Mode::Preview, path).map_err(internal)?.ok_or_else(|| bad("这个元素所在的文件已经不在了：请刷新预览。"))?;
            (path.to_string(), n, source, "这个元素已经不在文件里了：请刷新预览。")
        }
    };
    let tag = canvas::tags(&source).into_iter().nth(n - 1).ok_or_else(|| bad(gone))?;
    if !expect.is_empty() && !expect.eq_ignore_ascii_case(&tag.name) {
        return Err(Out::Fail(StatusCode::CONFLICT, "这个元素已经变了（文件刚被改过）：请刷新预览再选。".into()));
    }
    Ok((path, source, tag))
}

/// How many of the things a page's script draws inside one element may have hand edits of their own; and inside all
/// of them.
const DRAWN_KEYS: usize = 100;
const DRAWN_ALL: usize = 1000;

/// How many pages one element may have looks of its own on; how many elements and pages the hand edits may name in
/// all; how big they may be written out.
const PAGES_EACH: usize = 100;
const NAMED_ALL: usize = 3000;
const EDITS_BYTES: usize = 512 * 1024;

/// Why `new` (the hand edits after one more, of the element `k`) holds more than they may, when it grew past a limit.
/// Fewer or smaller is always taken, so an edit can still be cleared.
fn too_much(old: &Value, new: &Value, k: &str) -> Option<String> {
    let pages = |doc: &Value, k: &str| doc["els"][k]["pages"].as_object().map_or(0, |m| m.len());
    let named = |doc: &Value| doc["els"].as_object().map_or(0, |m| m.len() + m.values().map(|el| el["pages"].as_object().map_or(0, |p| p.len())).sum::<usize>());
    let size = |doc: &Value| doc.to_string().len();
    if pages(new, k) > pages(old, k) && pages(new, k) > PAGES_EACH {
        return Some(format!("这个元素已经在 {PAGES_EACH} 个页面上各有自己的样子了，不能再加：请先清掉一些，或者改成所有页面都一样。"));
    }
    if named(new) > named(old) && named(new) > NAMED_ALL {
        return Some(format!("手动调整已经有 {NAMED_ALL} 处了，不能再加：请先发布或清掉一些。"));
    }
    (size(new) > size(old) && size(new) > EDITS_BYTES).then(|| "手动调整写下来已经太大了，不能再加：请先发布或清掉一些。".to_string())
}

/// What can be done to an element a page's script draws, besides its look and its words.
const DRAWN: &str = "这个元素是页面的脚本画出来的：在画板上只能改它的样子（也可以在某个宽度隐藏它）和写死在网页文件里的字；删掉、复制、挪位置、加东西进去，请在对话里说。";

/// An element of a template, or one the page's script draws inside it (`<path>#<n> <sub>`): the template element's
/// draft source and tag as `element` gives them, and the selector of the drawn one. `expect` is the drawn element's
/// tag there.
fn anchor(conn: &Connection, src: &str, expect: &str) -> Result<(String, String, canvas::Tag, Option<String>), Out> {
    let (base, sub) = canvas::split_key(src);
    let Some(sub) = sub else {
        let (path, source, tag) = element(conn, src, expect)?;
        return Ok((path, source, tag, None));
    };
    canvas::check_sub(sub).map_err(bad)?;
    if !expect.is_empty() && !expect.eq_ignore_ascii_case(canvas::sub_tag(sub)) {
        return Err(Out::Fail(StatusCode::CONFLICT, "这个元素已经变了：请刷新预览再选。".into()));
    }
    let (path, source, tag) = element(conn, base, "")?;
    Ok((path, source, tag, Some(sub.to_string())))
}

/// The one spelling of an element's key.
fn key(path: &str, tag: &canvas::Tag) -> String {
    format!("{path}#{}", tag.n)
}

/// The key of an element, or of one its page's script draws inside it (`sub`).
fn key_of(path: &str, tag: &canvas::Tag, sub: Option<&str>) -> String {
    match sub {
        Some(sub) => format!("{path}#{} {sub}", tag.n),
        None => key(path, tag),
    }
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

/// Where the styles of an element are kept: the site's hand edits (`setting:canvas`), or one record's own layout
/// (`canvas::PAGE` in its document).
#[derive(Clone, Copy, PartialEq)]
enum Sheet {
    Site,
    Record(i64),
}

impl Sheet {
    /// For an element of the source at `path`, styled wherever it is drawn (`page` None) or on the page at `page`
    /// only. The elements of a record's rich text are that record's; so is any element styled for one page only
    /// when that page is a record's own.
    fn of(conn: &Connection, path: &str, page: Option<&str>) -> Sheet {
        match canvas::record_of(path) {
            Some((id, _)) => Sheet::Record(id),
            None => page.and_then(|p| record_at(conn, p)).map_or(Sheet::Site, Sheet::Record),
        }
    }

    fn doc(self, conn: &Connection) -> Value {
        match self {
            Sheet::Site => changes::setting(conn, canvas::KEY, true),
            Sheet::Record(id) => site::record_layout(conn, Mode::Preview, id),
        }
    }

    fn save(self, conn: &Connection, user: &AdminUser, doc: &Value) -> Result<(), Out> {
        match self {
            Sheet::Site => save_canvas(conn, user, doc),
            Sheet::Record(id) => save_page(conn, user, id, doc),
        }
    }
}

/// The 端's folder (`""`: the site itself) of the front end wrapped as it came that the file at `path` is in, when it
/// is in one (`site::as_is`): its pages are its own, never templates, and its `{{` is text.
fn wrapped(conn: &Connection, path: &str) -> Option<String> {
    site::as_is(conn, Mode::Preview, path).map(|(end, _)| end)
}

/// The record whose own page is at the address `page` in the preview, when it is one.
fn record_at(conn: &Connection, page: &str) -> Option<i64> {
    let path = page.split(['?', '#']).next().unwrap_or_default();
    let segments: Vec<String> = path.trim_matches('/').split('/').map(crate::routes::decode).collect();
    crate::routes::resolve(conn, Mode::Preview, &segments, crate::access::Viewer::of(None)).map(|found| found.id)
}

/// Puts a record's own layout into the record's draft (none at all when it holds nothing).
fn save_page(conn: &Connection, user: &AdminUser, id: i64, page: &Value) -> Result<(), Out> {
    crate::tools::save_layout(conn, &user.actor(), id, page, NOTE).map(drop).map_err(bad)
}

/// Puts the checked new content of an element's source into its draft, as one hand edit that can be taken back:
/// a page's file, or a record's rich text. Returns the entry, which the page puts on its line of operations.
fn stage(app: &Office, conn: &Connection, user: &AdminUser, path: &str, new: &str, what: &Value) -> Result<Option<i64>, Out> {
    let Some((id, field)) = canvas::record_of(path) else {
        site::check_written(conn, path, new).map_err(bad)?;
        let before = hand::before(conn, &[Target::File(path.to_string())]).map_err(internal)?;
        changes::stage_file(conn, &user.actor(), path, new, NOTE).map_err(internal)?;
        return hand::record(conn, &user.actor(), before, what).map_err(internal);
    };
    let gone = || bad("这条内容已经不在了：请刷新预览。");
    let rec = record_doc(conn, id).ok_or_else(gone)?;
    // Rich text is cleaned as it is written. What the cleaning would take away would move the positions the
    // edit was worked out with: such an edit is not made.
    let clean = crate::schema::check_value(rec.def.field(field).ok_or_else(gone)?, &json!(new)).map_err(bad)?;
    if canvas::tags(clean.as_str().unwrap_or_default()).len() != canvas::tags(new).len() {
        return Err(bad("这样改完，正文里会有网页上不能有的东西，所以没有改。"));
    }
    let target = Target::Record(id);
    let before = hand::before(conn, std::slice::from_ref(&target)).map_err(internal)?;
    // `update_record` checks it as it checks every write of a record: who may, and within whose reach.
    crate::tools::call_on(app, &app.sys, conn, &user.actor(), "update_record", json!({ "id": id, "data": { field: new }, "note": TYPED_NOTE })).map_err(bad)?;
    hand::record(conn, &user.actor(), before, what).map_err(internal)
}

/// Rewrites the style edits of the elements of `path` after its source changed (`how`): in the site's hand edits
/// for a file; for a record's rich text in the record's own layout, where it is one more step of the hand edit
/// just written (the entry is of the two together, and taking it back puts both back).
fn restyle(conn: &Connection, user: &AdminUser, path: &str, how: impl FnOnce(&Value) -> Value) -> Result<(), Out> {
    let at = Sheet::of(conn, path, None);
    let doc = at.doc(conn);
    let moved = how(&doc);
    if moved == doc {
        return Ok(());
    }
    at.save(conn, user, &moved)?;
    if let Sheet::Record(id) = at {
        let target = Target::Record(id).to_string();
        if let Some(e) = hand::latest(conn, &user.actor(), ONE_ACTION).map_err(internal)?.filter(|e| e.about == [target]) {
            hand::extend(conn, e.id, &e.what).map_err(internal)?;
        }
    }
    Ok(())
}

/// After a source's elements moved: the style edits behind positions `from` on move by `by` with them.
fn shift_canvas(conn: &Connection, user: &AdminUser, path: &str, from: usize, by: isize) -> Result<(), Out> {
    restyle(conn, user, path, |doc| canvas::shift(doc, path, from, by))
}

/// After a source was rewritten: the style edits of its elements follow them into the new source.
fn follow_canvas(conn: &Connection, user: &AdminUser, path: &str, old: &str, new: &str) -> Result<(), Out> {
    restyle(conn, user, path, |doc| canvas::remap(doc, path, old, new).0)
}

/// After two elements of a source traded places (`canvas::swap`): their style edits go with them, by position.
fn trade_canvas(conn: &Connection, user: &AdminUser, path: &str, [at, a, b]: [usize; 3]) -> Result<(), Out> {
    restyle(conn, user, path, |doc| canvas::trade(doc, path, at, a, b))
}

/// Saves an element's styles where they are kept (`at`) and writes the change down. In the site's hand edits each
/// property is taken back on its own (`note_styles`). In a record's own layout the change is an edit of the
/// record's draft like any other, taken back by putting the draft back; the steps of one action (a drag, a
/// preset's five properties) are one entry, and a step that sets a value back to what the entry found takes that
/// change out of it again.
// ponytail: an undo from the keyboard that comes later than `ONE_ACTION` after the edit is written down as a
// change of its own, not taken out of the entry it undoes. Match it to that entry if people trip over it.
#[allow(clippy::too_many_arguments)]
fn put_styles(conn: &Connection, user: &AdminUser, at: Sheet, old: &Value, new: &Value, key: &str, label: &Value, fp: &str, action: &str) -> Result<Option<i64>, Out> {
    let Sheet::Record(id) = at else {
        save_canvas(conn, user, new)?;
        return note_styles(conn, user, old, new, key, label, fp, action);
    };
    let (was, now) = (styles_of(old, key), styles_of(new, key));
    let steps: Vec<Value> = was
        .keys()
        .chain(now.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter(|k| was.get(k) != now.get(k))
        .map(|k| json!({ "tier": k.1, "prop": k.2, "old": was.get(k), "new": now.get(k) }))
        .collect();
    if steps.is_empty() {
        return Ok(None);
    }
    let actor = user.actor();
    let fresh = hand::latest(conn, &actor, ONE_ACTION).map_err(internal)?.filter(|e| e.what["kind"] == "style" && e.what["src"] == key && e.what["rec"] == id && same_action(e, action));
    let before = hand::before(conn, &[Target::Record(id)]).map_err(internal)?;
    save_page(conn, user, id, new)?;
    let Some(mut entry) = fresh else {
        let mut what = json!({ "kind": "style", "src": key, "el": label, "fp": fp, "rec": id, "changes": steps });
        if !action.is_empty() {
            what["action"] = json!(action);
        }
        return hand::record(conn, &actor, before, &what).map_err(internal);
    };
    if let Some(list) = entry.what["changes"].as_array_mut() {
        for step in steps {
            match list.iter().position(|c| c["tier"] == step["tier"] && c["prop"] == step["prop"]) {
                Some(i) if list[i]["old"] == step["new"] => drop(list.remove(i)),
                Some(i) => list[i]["new"] = step["new"].clone(),
                None => list.push(step),
            }
        }
    }
    if entry.what["changes"].as_array().is_some_and(|list| list.is_empty()) {
        hand::remove(conn, entry.id).map_err(internal)?;
        return Ok(None);
    }
    hand::extend(conn, entry.id, &entry.what).map_err(internal)?;
    Ok(Some(entry.id))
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

/// Whether an entry is of the action a step names: any, when the step names none.
fn same_action(e: &hand::Entry, action: &str) -> bool {
    action.is_empty() || e.what["action"] == action
}

/// Writes down how one element's styles changed between two canvas documents. A step of the same action as the
/// entry of the same element just written joins it (with no action named: one within `ONE_ACTION`), and a step
/// that sets a value back to what that entry found takes that change out of it again. A step with no action named
/// also takes back, from the newest entry of the element, a change it sets back. The next action is an entry of its
/// own, so it is taken back on its own. Returns the entry the last step is in.
#[allow(clippy::too_many_arguments)]
fn note_styles(conn: &Connection, user: &AdminUser, old: &Value, new: &Value, key: &str, label: &Value, fp: &str, action: &str) -> Result<Option<i64>, Out> {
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
        let fresh = hand::latest(conn, &actor, ONE_ACTION).map_err(internal)?.filter(|e| same(e) && same_action(e, action));
        let newest = match &fresh {
            Some(e) => Some(e.clone()),
            None if action.is_empty() => hand::latest(conn, &actor, u32::MAX / 2).map_err(internal)?.filter(same),
            None => None,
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
            let mut what = json!({ "kind": "style", "src": key, "el": label, "fp": fp, "page": page, "changes": left });
            if !action.is_empty() {
                what["action"] = json!(action);
            }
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
pub async fn style(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<StyleForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        on_drawn(&user, &f.drawn, &f.src, &[])?;
        let conn = app.sys.conn();
        let (path, source, tag, sub) = anchor(&conn, &f.src, &f.tag)?;
        let k = key_of(&path, &tag, sub.as_deref());
        let fp = canvas::fingerprint(&source, &tag);
        // A drawn element is called by what the page showed of it; its template element is what the edit follows.
        let label = match &sub {
            Some(_) => json!({ "tag": f.tag.to_ascii_lowercase(), "text": f.text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(32).collect::<String>() }),
            None => canvas::label(&source, &tag),
        };
        let page = Some(f.page.as_str()).filter(|p| !p.is_empty());
        let at = Sheet::of(&conn, &path, page);
        // In a record's own layout an edit is of that record's page already.
        let page = page.filter(|_| at == Sheet::Site);
        let value = Some(f.value.as_str()).filter(|v| !v.trim().is_empty());
        // A page wrapped as it came is its own file, with no template to draw a look on one address alone: its looks
        // are written into it at publish, for wherever it is shown.
        if let (Some(_), Some(_), Sheet::Site) = (page, value, at) {
            if wrapped(&conn, &path).is_some() {
                return Err(bad("这一页是原样包进来的：它的样子只能整页一起改（发布时写进它自己的文件），不能只改某个网址。"));
            }
        }
        let old = at.doc(&conn);
        // What it was, so the admin can undo this edit.
        let was = canvas::current(&old, &k, page, &f.tier, &f.prop);
        // Cleared with nothing waiting for it: what a publish wrote into the file for it comes out of the file.
        if let (None, None, Sheet::Site) = (value, &was, at) {
            if let Some((new, was)) = canvas::unbake(&source, &tag, sub.as_deref(), page, &f.tier, &f.prop) {
                let mut what = what("unstyle", &path, &source, &tag);
                what["src"] = json!(k);
                what["el"] = label;
                let entry = stage(&app, &conn, &user, &path, &new, &what)?;
                return done(&conn, json!({ "old": was, "entry": entry, "reload": true }));
            }
        }
        // What a script draws can be named in endless ways: an element takes edits for so many of them, and the site
        // for so many in all, no more.
        if let (Some(_), Some(_), None) = (&sub, value, old["els"].get(&k)) {
            let base = key(&path, &tag);
            let drawn: Vec<&String> = old["els"].as_object().into_iter().flat_map(|m| m.keys()).filter(|key| key.contains(' ')).collect();
            if drawn.iter().filter(|key| key.strip_prefix(base.as_str()).is_some_and(|r| r.starts_with(' '))).count() >= DRAWN_KEYS {
                return Err(bad(format!("这个元素里脚本画的东西已经有 {DRAWN_KEYS} 处手动调整了，不能再加：请先清掉一些，或者在对话里说。")));
            }
            if drawn.len() >= DRAWN_ALL {
                return Err(bad(format!("脚本画的东西已经有 {DRAWN_ALL} 处手动调整了，不能再加：请先清掉一些，或者在对话里说。")));
            }
        }
        // Under an element of a template other pages use too (the body in a layout), what a page's script draws
        // differs from page to page, kinds and places alike: its looks are this page's alone, never every page's.
        if let (Some(sub), Some(_), None, Sheet::Site) = (&sub, value, page, at) {
            if canvas::pages_using(&draft_texts(&conn)?, &path) > 1 {
                return Err(bad(if canvas::bare_kind(sub) {
                    "这个元素在几个页面共用的模板里：只按标签认出的“同类”会落到别的页面上。请改成只改这一个。"
                } else {
                    "这个元素在几个页面共用的模板里：脚本在每一页画的东西不一样，它的样子只能按这一页改。请刷新预览再改。"
                }));
            }
        }
        let doc = canvas::set_style(&old, &k, &fp, page, &f.tier, &f.prop, value).map_err(bad)?;
        if let Some(why) = too_much(&old, &doc, &k) {
            return Err(bad(why));
        }
        let entry = put_styles(&conn, &user, at, &old, &doc, &k, &label, &fp, &f.action)?;
        done(&conn, json!({ "old": was, "entry": entry }))
    })
    .await
}

/// Replaces the text of one element: of a record's field when the preview traced it there (`field`), in a record's
/// rich text when the element is one of its own, in its template when the page writes it there, else in the
/// record it came from (`from_record`).
pub async fn text(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<TextForm>) -> Response {
    blocking(move || {
        session::check_csrf(&user, &f.csrf).map_err(|s| Out::Fail(s, "表单已失效，请刷新页面后再试。".into()))?;
        // A text the preview traced to its record: written there, whatever the page around it is.
        if !f.field.is_empty() {
            return typed_field(&app, &user, &f);
        }
        if canvas::split_key(&f.src).1.is_some() {
            return drawn_text(&app, &user, &f);
        }
        on_drawn(&user, &f.drawn, &f.src, &[])?;
        let conn = app.sys.conn();
        let (path, source, tag) = element(&conn, &f.src, &f.tag)?;
        // The paragraph Enter began, named by its place as the load that drew it had it: still that paragraph only
        // while nothing changed where it is since the step that began it. Deleted, taken back, or the text written
        // since, its place may hold another element now, which stays.
        if let Some(entry) = &f.begun {
            let target = match canvas::record_of(&path) {
                Some((id, _)) => Target::Record(id),
                None => Target::File(path.clone()),
            };
            let still = entry.parse().is_ok_and(|id| hand::left_as_is(&conn, id, &target).unwrap_or(false));
            if !still || !f.text.trim().is_empty() {
                return Err(Out::Fail(StatusCode::CONFLICT, NOT_SEEN.into()));
            }
        }
        // The words go only into an element that shows now what the person saw when they began: a page's script
        // may have marked another element as the one being typed in.
        let seen = f.was.as_deref().is_none_or(|was| canvas::shows_in(&source, &tag, was));
        // Writing a record's text is an editor's work; changing a page is a builder's.
        let body = canvas::record_of(&path).is_some();
        // In a template `{`, `}` and `%` may be its code; in a record's rich text or a page wrapped as it came they are
        // characters like any other.
        let template = !body && wrapped(&conn, &path).is_none();
        // A paragraph of a record's rich text left with nothing in it goes; so does one of a page, when what was in
        // it was written there as plain words.
        let paragraph = ["p", "li"].contains(&tag.name.as_str()) && canvas::set_text_of(&source, tag.n, "", template).is_ok();
        if f.text.trim().is_empty() && (body || (paragraph && f.pieces.is_empty())) {
            if !body {
                may_edit(&user)?;
            }
            if !seen {
                return Err(Out::Fail(StatusCode::CONFLICT, NOT_SEEN.into()));
            }
            let (new, from, by) = canvas::restructure(&source, tag.n, false).map_err(bad)?;
            let entry = stage(&app, &conn, &user, &path, &new, &what("remove", &path, &source, &tag))?;
            shift_canvas(&conn, &user, &path, from, by)?;
            return done(&conn, json!({ "reload": true, "entry": entry }));
        }
        let written = match serde_json::from_str::<Vec<String>>(&f.pieces) {
            // Words between tags: the tags stay, so nothing moves.
            Ok(pieces) => canvas::set_pieces_of(&source, tag.n, &pieces, template).map(|new| (new, tag.n, 0)),
            Err(_) => canvas::set_text_of(&source, tag.n, &f.text, template),
        };
        // A text the page shows from data: changed where it is kept, the record, as a draft.
        let (mut new, from, by) = match written {
            Err(why) if !body && f.was.as_deref().is_some_and(|was| !was.trim().is_empty()) => {
                drop(conn);
                return from_record(&app, &user, &f.drawn, f.was.as_deref().unwrap_or_default(), &f.text).map_err(|_| bad(why));
            }
            other => {
                if !body {
                    may_edit(&user)?;
                }
                let written = other.map_err(bad)?;
                if !seen {
                    return Err(Out::Fail(StatusCode::CONFLICT, NOT_SEEN.into()));
                }
                written
            }
        };
        // Ended with Enter in a record's rich text, or in a paragraph, heading or item a page writes: the next
        // paragraph (or item of the list) begins right after this one, empty, for the preview to go on writing in.
        let mut next = None;
        if f.next == "1" && (body || GOES_ON.contains(&tag.name.as_str())) {
            let end = canvas::tags(&new).into_iter().nth(tag.n - 1).and_then(|t| canvas::element_range(&new, &t)).map(|(_, end)| end);
            if let Some(end) = end {
                next = Some(canvas::tags(&new[..end]).len() + 1);
                new.insert_str(end, if tag.name == "li" { "<li></li>" } else { "<p></p>" });
            }
        }
        let mut what = what("text", &path, &source, &tag);
        what["new"] = json!(f.text.chars().take(200).collect::<String>());
        let entry = stage(&app, &conn, &user, &path, &new, &what)?;
        // Line breaks are tags: the edits after it move. Its fingerprint holds its text: its own edits follow.
        let k = key(&path, &tag);
        restyle(&conn, &user, &path, |doc| {
            let mut doc = canvas::shift(doc, &path, from, by);
            if let Some(n) = next {
                doc = canvas::shift(&doc, &path, n, 1);
            }
            if doc["els"].get(&k).is_some() {
                if let Some(tag) = canvas::tags(&new).into_iter().nth(tag.n - 1) {
                    doc["els"][&k]["fp"] = json!(canvas::fingerprint(&new, &tag));
                }
            }
            doc
        })?;
        // The preview's positions moved too: it reloads.
        done(&conn, json!({ "reload": by != 0 || next.is_some(), "entry": entry, "edit": next.map(|n| format!("{path}#{n}")) }))
    })
    .await
}

/// The record a text on the page came from, found by the text itself, and that text changed in it as a draft:
/// the one string field, of all the records, that holds exactly `was`. None, or more than one, is an error
/// (`text` then says the page cannot be changed there). Answers as `text` does, with what was changed.
// ponytail: found by its value, not traced through the template; a text that two records share is left to the
// chat or the record's own page. Trace outputs in the preview's render if that turns out common.
fn from_record(app: &Office, user: &AdminUser, drawn: &str, was: &str, text: &str) -> Result<Out, String> {
    // The preview sends a text as its element held it: the template's own line wrap and indentation around
    // `{{ … }}` are not part of what the record holds.
    let (was, text) = (was.trim(), text.trim());
    let conn = app.sys.conn();
    // A cheap first look in the database, by the text's longest run that JSON and HTML write as it is; then
    // field by field.
    let run = was.split(['&', '<', '>', '"', '\\', '\n', '\t']).max_by_key(|s| s.len()).unwrap_or_default();
    let like = format!("%{}%", run.replace('%', "\\%").replace('_', "\\_"));
    let sql = "SELECT id, collection, coalesce(draft, published) FROM records WHERE coalesce(draft, published) LIKE ?1 ESCAPE '\\' LIMIT 20";
    let rows: Vec<(i64, String, Option<String>)> = conn
        .prepare(sql)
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
    // Only a field the page it was typed on printed.
    if let Some(printed) = printed(user, drawn) {
        let on = |(id, name, _, _): &(i64, String, String, String)| printed.contains(&format!("{id}:{name}"));
        whole.retain(|(found, _)| on(found));
        part.retain(|(found, _)| on(found));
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
    crate::tools::call_in(app, &app.sys, &user.actor(), "update_record", json!({ "id": id, "data": { field: text }, "note": "在预览里直接改文字" }))?;
    let conn = app.sys.conn();
    let what = json!({ "kind": "record", "label": format!("{collection} · {title}"), "new": text.chars().take(200).collect::<String>() });
    let entry = hand::record(&conn, &user.actor(), before, &what)?;
    done(&conn, json!({ "reload": true, "entry": entry, "record": { "id": id, "collection": collection, "field": title } })).map_err(|_| "".to_string())
}

/// A text typed into an element the page's script draws: changed where the files of the page shown write it, when
/// that is one place (`canvas::find_text`), as a hand edit of that file. Otherwise refused with the reason: one no
/// file writes that a record holds comes from data, and one written in several places (or used by the server's
/// programs, or compared by the code) could be the wrong one. Words a file writes once may still be a value the code
/// looks for, or data too: once the page has drawn again the preview looks whether the element shows the new words,
/// and the admin takes the edit back when it does not (admin.js, `checking`).
fn drawn_text(app: &Office, user: &AdminUser, f: &TextForm) -> Result<Out, Out> {
    allowed(user, &f.csrf)?;
    if !f.pieces.is_empty() {
        return Err(bad("这段字分成了几段：里面夹着别的元素，是脚本拼出来的。请在对话里说要怎么改。"));
    }
    on_drawn(user, &f.drawn, &f.src, &[])?;
    let conn = app.sys.conn();
    let (path, _, tag, sub) = anchor(&conn, &f.src, &f.tag)?;
    let was = f.was.as_deref().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    if was == f.text.split_whitespace().collect::<Vec<_>>().join(" ") {
        return done(&conn, json!({}));
    }
    // Only the files the page shown is made of and runs, from its own template (`page`, as the server told the admin
    // when the page loaded): a page template that loads the anchor's, else the anchor's own template.
    let all = draft_texts(&conn)?;
    // A file any template pulls in is template text, wherever this page loads it from: a page wrapped as it came is
    // none on its own, but is one where a template includes it.
    let as_is = changes::setting(&conn, site::AS_IS, true);
    let ends = crate::ends::load(&conn, true);
    let wrapped_at = |p: &str| as_is.get(crate::ends::of(&ends, p).map_or("", |e| e.name.as_str())).is_some();
    let templates = canvas::templated(&all, &|p| !wrapped_at(p));
    let files_of = |page: &str, all: Vec<(String, String)>| {
        let folder = wrapped(&conn, page).unwrap_or_default();
        canvas::page_files(all, page, &folder)
    };
    let shown = (canvas::page_template(&f.page) && all.iter().any(|(p, _)| *p == f.page)).then(|| files_of(&f.page, all.clone()));
    let files = match shown {
        Some(files) if files.iter().any(|(p, _)| *p == path) => files,
        _ => files_of(&path, all.clone()),
    };
    // Words found once as words a page shows are changed; the preview looks at the page again after, and an edit
    // that changed some other thing than these words (a value the script compares, data) is taken back there.
    let (i, a, b, spot) = canvas::find_text(&files, &was).map_err(|why| {
        bad(match why {
            canvas::NotFound::Nowhere if in_records(&conn, &was) => "这段字来自数据：内容里有它，它不是网页的设计。请到那条内容里改，或者在对话里说。".to_string(),
            canvas::NotFound::Nowhere => "网页文件里没有这段字：它来自数据，或是脚本拼出来的。请在对话里说要怎么改。".to_string(),
            canvas::NotFound::Many(n) => format!("这段字在文件里有 {n} 处：也许还是程序要比对的值，不知道该改哪一处。请在对话里说。"),
            canvas::NotFound::Server(file) => format!("这段字是程序用的值：它写在服务器的程序里（{file}），不是网页上的字。请在对话里说。"),
            canvas::NotFound::Code => "这段字是程序用的值（地址、文件名、选择器，或拿来比对的值），不是网页上给人看的字。请在对话里说。".to_string(),
        })
    })?;
    let (file, old) = &files[i];
    let new = canvas::put_text(old, a, b, spot, &f.text, templates.contains(file)).map_err(bad)?;
    let what = json!({ "kind": "text", "src": key_of(&path, &tag, sub.as_deref()), "el": { "tag": f.tag.to_ascii_lowercase(), "text": was.chars().take(32).collect::<String>() }, "new": f.text.trim().chars().take(200).collect::<String>() });
    let entry = stage(app, &conn, user, file, &new, &what)?;
    // A page's own template keeps the hand edits of its elements.
    if file.ends_with(".html") {
        follow_canvas(&conn, user, file, old, &new)?;
    }
    // Words in a file several pages use change on each of them: the admin says how many.
    let pages = match file.ends_with(".html") {
        true => canvas::pages_using(&all, file),
        false => {
            let folder_of = |p: &str| crate::ends::of(&ends, p).map(|e| e.name.clone()).filter(|end| as_is.get(end).is_some()).unwrap_or_default();
            canvas::pages_loading(&all, file, &folder_of)
        }
    };
    // The script that draws it runs again with its new words.
    done(&conn, json!({ "reload": true, "entry": entry, "file": file, "pages": pages }))
}

/// Every text file of the system as its drafts have it: (path, source).
fn draft_texts(conn: &Connection) -> Result<Vec<(String, String)>, Out> {
    let mut stmt = conn.prepare("SELECT path, coalesce(draft, published) FROM site_files WHERE draft_deleted = 0").map_err(|e| internal(e.to_string()))?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).map_err(|e| internal(e.to_string()))?;
    Ok(rows.filter_map(|r| r.ok()).filter(|(p, _)| !site::is_binary(p)).map(|(p, j)| (p, j.and_then(|j| serde_json::from_str::<String>(&j).ok()).unwrap_or_default())).collect())
}

/// Whether a record (live or drafted) holds `text` as one of its values.
fn in_records(conn: &Connection, text: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM records, json_tree(coalesce(records.draft, records.published)) AS t WHERE t.type = 'text' AND trim(t.atom) = ?1 LIMIT 1",
        [text],
        |_| Ok(()),
    )
    .is_ok()
}

/// Words as HTML writes them.
fn html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A record as its draft has it (its live copy when nothing waits, as the definition in force for drafts reads
/// it), with its collection's definition.
struct Written {
    id: i64,
    def: CollectionDef,
    doc: Value,
}

/// Record `id`, to be written on a page. None when it is not there or waits to be deleted.
fn record_doc(conn: &Connection, id: i64) -> Option<Written> {
    let (collection, draft, live): (String, Option<String>, Option<String>) =
        conn.query_row("SELECT collection, draft, published FROM records WHERE id = ?1 AND draft_deleted = 0", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?;
    let doc = match (draft, live) {
        (Some(draft), _) => serde_json::from_str(&draft).ok()?,
        (None, Some(live)) => changes::to_current(conn, &collection, &serde_json::from_str(&live).ok()?).ok()?,
        (None, None) => return None,
    };
    Some(Written { id, def: changes::effective_def(conn, &collection).ok()?, doc })
}

/// Writes `value` into one text field of a record: a draft, and a hand edit like any other, on the line of
/// operations. `update_record` checks it as it checks every write (who may, what the field takes). A record that
/// has never been live takes its address from its title while it is being written: the answer then says where
/// its page is now (`path`).
fn write_field(app: &Office, user: &AdminUser, rec: &Written, field: &FieldDef, value: Value, said: &str) -> Result<Out, Out> {
    let Written { id, def, doc: was } = rec;
    let id = *id;
    let target = Target::Record(id);
    let before = hand::before(&app.sys.conn(), std::slice::from_ref(&target)).map_err(internal)?;
    crate::tools::call_in(app, &app.sys, &user.actor(), "update_record", json!({ "id": id, "data": { field.name.as_str(): value }, "note": TYPED_NOTE })).map_err(bad)?;
    let conn = app.sys.conn();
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

/// The record and field a `data-hc-field` names (`<record>:<field>`), or why nothing is written there. A page in
/// another of the site's languages (`@<language>`) shows translations.
// ponytail: a text typed on such a page should become that language's translation; until it does it is refused
// in words, not written into the default language's text.
fn field_of(conn: &Connection, of: &str) -> Result<(Written, FieldDef), Out> {
    let no = || bad("这里显示的内容已经变了，不能直接写：请刷新预览再试。");
    if let Some((_, lang)) = of.split_once('@') {
        return Err(bad(format!("这一页是另一种语言（{lang}）的，在页面上写的字还存不进它的翻译里：请打开这条内容，在翻译里改。")));
    }
    let (id, name) = of.split_once(':').and_then(|(id, name)| Some((id.parse::<i64>().ok()?, name))).ok_or_else(no)?;
    let rec = record_doc(conn, id).ok_or_else(no)?;
    let field = rec.def.field(name).filter(|f| !f.multiple).ok_or_else(no)?.clone();
    Ok((rec, field))
}

/// A text typed into an element that shows one field of one record and nothing else: the field's new value.
/// Typed where a rich text goes, each line is a paragraph; ended with Enter, the next paragraph begins after them.
fn typed_field(app: &Office, user: &AdminUser, f: &TextForm) -> Result<Out, Out> {
    on_drawn(user, &f.drawn, "", &[&f.field])?;
    let (rec, field) = field_of(&app.sys.conn(), &f.field)?;
    // Only into a field that holds what the element showed when the person began: a page's script may have named
    // another record's field, and a value shown cut short or changed would lose what was not shown.
    if let Some(was) = f.was.as_deref() {
        let now = rec.doc[field.name.as_str()].as_str().unwrap_or_default();
        let same = match field.kind {
            FieldType::Richtext => canvas::shows(now, was),
            _ => canvas::same_words(now, was),
        };
        if !same {
            return Err(Out::Fail(StatusCode::CONFLICT, "这里显示的字和这条内容里现在存的不一样（也许显示时截短或改了写法，或页面的脚本动过它）：没有写进去。请刷新预览，或到这条内容里改。".into()));
        }
    }
    match field.kind {
        FieldType::Text => write_field(app, user, &rec, &field, json!(f.text.trim()), &f.text),
        FieldType::Richtext => {
            let path = canvas::record_path(rec.id, &field.name);
            let old = rec.doc[field.name.as_str()].as_str().unwrap_or_default();
            let mut new: String = f.text.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| format!("<p>{}</p>", html(l))).collect();
            let next = (f.next == "1" && !new.is_empty()).then(|| canvas::tags(&new).len() + 1);
            if next.is_some() {
                new.push_str("<p></p>");
            }
            let what = json!({ "kind": "record", "label": format!("{} · {}", rec.def.title, field.title), "new": f.text.trim().chars().take(200).collect::<String>() });
            let conn = app.sys.conn();
            let entry = stage(app, &conn, user, &path, &new, &what)?;
            follow_canvas(&conn, user, &path, old, &new)?;
            done(&conn, json!({ "reload": true, "entry": entry, "edit": next.map(|n| format!("{path}#{n}")) }))
        }
        _ => Err(bad("这里显示的内容已经变了，不能直接写：请刷新预览再试。")),
    }
}

/// Where the pen adds on a record's own page: into that record's rich text, right after the block that holds the
/// element clicked when that is in it (`src`), else at its end (`field`, the rich text the page said is its own).
/// On a page of many records, the same for the rich text of the record the element clicked shows (`near`).
/// None when none names one: the pen then adds to the page's template, as on any page.
fn body_place(conn: &Connection, src: &str, field: &str, near: &str) -> Result<Option<(String, String, Option<usize>)>, Out> {
    if canvas::parse_record_src(src).is_some() {
        let (path, source, tag) = element(conn, src, "")?;
        return Ok(Some((path, source, Some(tag.n))));
    }
    let rich = |(rec, field): (Written, FieldDef)| (field.kind == FieldType::Richtext).then(|| (canvas::record_path(rec.id, &field.name), rec.doc[field.name.as_str()].as_str().unwrap_or_default().to_string(), None));
    if !field.is_empty() {
        return Ok(rich(field_of(conn, field)?));
    }
    // A field the clicked element shows that cannot take it (not rich text, another language's): the template.
    Ok(field_of(conn, near).ok().and_then(rich))
}

/// Adds `markup` (one element) to a record's rich text, where `body_place` said, with the look it starts with in
/// the record's own layout. Answers as `add` does.
#[allow(clippy::too_many_arguments)]
fn add_to_body(app: &Office, conn: &Connection, user: &AdminUser, path: &str, source: &str, after: Option<usize>, markup: &str, look: &[(&str, &str)], added: &str) -> Result<Out, Out> {
    let tags = canvas::tags(source);
    // After the outermost block around the element clicked: rich text has no block made to hold others.
    let end = after.and_then(|n| tags.get(n - 1)).and_then(|clicked| {
        let mut top = None;
        for t in &tags {
            let range = canvas::element_range(source, t).unwrap_or((t.start, t.open_end));
            if top.is_none_or(|(_, end)| t.start >= end) {
                top = Some(range);
            }
            if t.n == clicked.n {
                break;
            }
        }
        top.map(|(_, end)| end)
    });
    let end = end.unwrap_or(source.len());
    let n = canvas::tags(&source[..end]).len() + 1;
    let new = format!("{}{markup}{}", &source[..end], &source[end..]);
    let src = format!("{path}#{n}");
    let entry = stage(app, conn, user, path, &new, &json!({ "kind": "add", "src": src, "added": added }))?;
    restyle(conn, user, path, |doc| {
        let mut doc = canvas::shift(doc, path, n, canvas::tags(markup).len().max(1) as isize);
        if let Some(tag) = canvas::tags(&new).into_iter().nth(n - 1) {
            let fp = canvas::fingerprint(&new, &tag);
            for (prop, value) in look {
                doc = canvas::set_style(&doc, &src, &fp, None, "all", prop, Some(value)).unwrap_or(doc);
            }
        }
        doc
    })?;
    done(conn, json!({ "src": src, "entry": entry, "landed": "record" }))
}

#[derive(Deserialize)]
pub struct RecordForm {
    csrf: String,
    collection: String,
}

/// Makes a record from the preview: a draft of a kind of content that has a page for each record, with nothing
/// in it yet. Answers with where its own page is, for the preview to open and the person to write on.
pub async fn new_record(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<RecordForm>) -> Response {
    blocking(move || {
        session::check_csrf(&user, &f.csrf).map_err(|s| Out::Fail(s, "表单已失效，请刷新页面后再试。".into()))?;
        let def = {
            let conn = app.sys.conn();
            let def = changes::effective_def(&conn, &f.collection).map_err(bad)?;
            if crate::routes::template(&conn, Mode::Preview, &def.name).is_none() {
                return Err(bad(format!("「{}」还没有自己的网页，所以不能在预览里新建：请到它的列表里新建，或者在对话里说给它做一个网页。", def.title)));
            }
            def
        };
        // `create_record` checks who may, like every other way of making one. A draft may wait for the fields it
        // must have: publishing asks for them.
        let made = crate::tools::call_in(&app, &app.sys, &user.actor(), "create_record", json!({ "collection": def.name, "data": {}, "note": RECORD_NOTE })).map_err(bad)?;
        let id = made["id"].as_i64().ok_or_else(|| internal("新建的内容没有编号。".into()))?;
        let conn = app.sys.conn();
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
    /// The load of the page in the preview this comes from, as `hello` answered (`on_drawn`).
    #[serde(default)]
    drawn: String,
    src: String,
    /// `remove`, `duplicate`, `earlier` or `later`.
    action: String,
    #[serde(default)]
    tag: String,
}

/// Removes an element from its template, puts a copy of it right after itself, or trades its place with the
/// element before or after it. Hand edits of the elements that move go with them. Answers where the element to
/// select is now (`src`): the copy, or the one that moved; none for one taken out.
pub async fn element_action(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<ElementForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        if !["duplicate", "remove", "earlier", "later"].contains(&f.action.as_str()) {
            return Err(bad("只能复制（duplicate）、删除（remove）、往前移（earlier）或往后移（later）。"));
        }
        on_drawn(&user, &f.drawn, &f.src, &[])?;
        let conn = app.sys.conn();
        let (path, source, tag) = element(&conn, &f.src, &f.tag)?;
        let mut what = what(&f.action, &path, &source, &tag);
        let (entry, now) = if matches!(f.action.as_str(), "earlier" | "later") {
            let (new, traded) = canvas::swap(&source, tag.n, f.action == "earlier").map_err(bad)?;
            // Kept with the entry, so that taking it back moves the style edits back the same way.
            what["traded"] = json!(traded);
            let entry = stage(&app, &conn, &user, &path, &new, &what)?;
            trade_canvas(&conn, &user, &path, traded)?;
            // Moved before its neighbour, it starts where that one did; after it, past all that one held.
            let [at, _, held] = traded;
            (entry, Some(if f.action == "earlier" { at } else { at + held }))
        } else {
            let (new, from, by) = canvas::restructure(&source, tag.n, f.action == "duplicate").map_err(bad)?;
            let entry = stage(&app, &conn, &user, &path, &new, &what)?;
            // In a record's rich text an element's look is all in the record's layout: the copy takes it along.
            let copied = f.action == "duplicate" && canvas::record_of(&path).is_some();
            restyle(&conn, &user, &path, |doc| {
                let doc = canvas::shift(doc, &path, from, by);
                if copied { canvas::copy_edits(&doc, &path, tag.n, from, by.unsigned_abs(), &new) } else { doc }
            })?;
            // A copy starts right after its original: the first position that moved.
            (entry, (f.action == "duplicate").then_some(from))
        };
        done(&conn, json!({ "entry": entry, "src": now.map(|n| format!("{path}#{n}")) }))
    })
    .await
}

#[derive(Deserialize)]
pub struct LinkForm {
    csrf: String,
    /// The load of the page in the preview this comes from, as `hello` answered (`on_drawn`).
    #[serde(default)]
    drawn: String,
    src: String,
    href: String,
    #[serde(default)]
    tag: String,
}

/// Points a link at another address.
pub async fn link(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<LinkForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        on_drawn(&user, &f.drawn, &f.src, &[])?;
        let conn = app.sys.conn();
        let (path, source, tag) = element(&conn, &f.src, &f.tag)?;
        let (new, old) = canvas::set_link(&source, tag.n, &f.href).map_err(bad)?;
        let mut what = what("link", &path, &source, &tag);
        what["old"] = json!(old);
        what["new"] = json!(f.href.trim());
        let entry = stage(&app, &conn, &user, &path, &new, &what)?;
        done(&conn, json!({ "entry": entry }))
    })
    .await
}

#[derive(Deserialize)]
pub struct AltForm {
    csrf: String,
    /// The load of the page in the preview this comes from, as `hello` answered (`on_drawn`).
    #[serde(default)]
    drawn: String,
    src: String,
    alt: String,
}

/// Says what an image shows, for someone who cannot see it.
pub async fn alt(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<AltForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        on_drawn(&user, &f.drawn, &f.src, &[])?;
        let conn = app.sys.conn();
        let (path, source, tag) = element(&conn, &f.src, "img")?;
        let (new, old) = canvas::set_alt(&source, tag.n, &f.alt).map_err(bad)?;
        let mut what = what("alt", &path, &source, &tag);
        what["old"] = json!(old);
        what["new"] = json!(f.alt.trim());
        let entry = stage(&app, &conn, &user, &path, &new, &what)?;
        done(&conn, json!({ "entry": entry }))
    })
    .await
}

/// The pictures in this system's library, newest first: what the canvas offers to put on a page.
pub async fn library(app: Office) -> Response {
    blocking(move || {
        let base = app.sys.upload_url();
        let files: Vec<Value> = crate::media::list(&app.sys)
            .into_iter()
            .filter(|(_, image)| *image)
            .take(300)
            .map(|(name, _)| {
                let size = crate::media::info(&app.sys, &name);
                json!({ "url": format!("{base}{name}"), "width": size.map(|s| s.0), "height": size.map(|s| s.1) })
            })
            .collect();
        Ok(Out::Json(json!({ "files": files })))
    })
    .await
}

#[derive(Deserialize)]
pub struct AddForm {
    csrf: String,
    /// The load of the page in the preview this comes from, as `hello` answered (`on_drawn`).
    #[serde(default)]
    drawn: String,
    /// The element clicked: the new one goes into it, or into the nearest block around it.
    #[serde(default)]
    src: String,
    /// One of `canvas::kinds`, or `embed` for `markup`.
    kind: String,
    /// On a record's own page, the rich text the page said is that record's (`data-hc-field`): what the pen
    /// adds there is the record's, not the template's.
    #[serde(default)]
    field: String,
    /// On a page of many records: the field of one record that the element clicked shows (`data-hc-field`). A rich
    /// text there takes what the pen adds as that record's own; anything else is passed over.
    #[serde(default)]
    near: String,
    /// `after`: right after the element at `src`, in the flow of the page, not inside it.
    #[serde(default)]
    place: String,
    /// For `embed`: the markup to put in, as it was written.
    #[serde(default)]
    markup: String,
}

/// Adds an element with the pen. Returns its `src`, so the preview can put it where the click was.
pub async fn add(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<AddForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        let en = crate::i18n::Lang::of_prefs(&user.prefs) == crate::i18n::Lang::En;
        on_drawn(&user, &f.drawn, &f.src, &[&f.field, &f.near])?;
        let conn = app.sys.conn();
        let embed = f.kind == "embed";
        if let Some((path, source, after)) = body_place(&conn, &f.src, &f.field, &f.near)? {
            if embed {
                return Err(bad("正文里放不了代码：正文只有文字、图片和简单的形状。把它加在页面的模板里（不在这条内容自己的页面上加），或者在对话里说。"));
            }
            let (markup, look) = canvas::new_body_element(&f.kind, en).ok_or_else(|| bad(format!("正文里不能添加“{}”。", f.kind)))?;
            return add_to_body(&app, &conn, &user, &path, &source, after, markup, look, &f.kind);
        }
        let (path, source, tag) = element(&conn, &f.src, "")?;
        let written;
        let markup = match embed {
            true => {
                written = canvas::embed(&f.markup).map_err(bad)?;
                written.as_str()
            }
            false => canvas::new_element(&f.kind, en).ok_or_else(|| bad(format!("不能添加“{}”。", f.kind)))?,
        };
        let (new, n, left) = match f.place.as_str() {
            "after" => canvas::add_after(&source, tag.n, markup),
            _ => canvas::add_markup(&source, tag.n, markup),
        }
        .map_err(bad)?;
        let entry = stage(&app, &conn, &user, &path, &new, &json!({ "kind": "add", "src": format!("{path}#{n}"), "added": f.kind }))?;
        // A block brings elements of its own: every one of them moves those after it.
        shift_canvas(&conn, &user, &path, n, canvas::tags(markup).len().max(1) as isize)?;
        done(&conn, json!({ "src": format!("{path}#{n}"), "entry": entry, "landed": if left { "list" } else { "" } }))
    })
    .await
}

/// Uploads an image and adds it with the pen (`mode=add`, into the element `src` like `add`), or points the
/// `<img>` at `src` to it (`mode=replace`). Multipart: `csrf`, `src`, `mode`, `file`.
pub async fn image(app: Office, Extension(user): Extension<AdminUser>, req: axum::extract::Request) -> Response {
    let posted = match super::content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return axum::response::IntoResponse::into_response(o),
    };
    blocking(move || {
        // `checked` has seen the CSRF token.
        may_edit(&user)?;
        // A picture sent now, or one that is in the library already (`url`).
        let sent = posted.files.iter().find(|(input, _, _)| input == "file");
        let chosen = posted.one("url").to_string();
        if sent.is_none() && chosen.is_empty() {
            return Err(bad("没有收到图片：请先选一张。"));
        }
        let src = posted.one("src").to_string();
        let replace = match posted.one("mode") {
            "replace" => true,
            "add" => false,
            _ => return Err(bad("只能添加（add）或替换（replace）图片。")),
        };
        let field = posted.one("field").to_string();
        on_drawn(&user, posted.one("drawn"), &src, &[&field, posted.one("near")])?;
        // Nothing is stored for an element that is not there, or that is not an image to replace.
        {
            let conn = app.sys.conn();
            if replace || body_place(&conn, &src, &field, posted.one("near"))?.is_none() {
                let (_, _, tag) = element(&conn, &src, posted.one("tag"))?;
                if replace && tag.name != "img" {
                    return Err(bad("只有图片能换图片。"));
                }
            }
        }
        // Uploads are checked by their content: images and PDFs. Only an image fits here.
        let url = match sent {
            Some((_, name, bytes)) => crate::media::store_upload(&app.sys, name, bytes).map_err(bad)?,
            // One of this system's own stored pictures, and nothing else.
            None => {
                let base = app.sys.upload_url();
                let known = chosen.strip_prefix(base.as_str()).filter(|name| !name.contains('/') && crate::media::info(&app.sys, name).is_some());
                known.map(|_| chosen.clone()).ok_or_else(|| bad("素材库里没有这张图片：请重新选一张。"))?
            }
        };
        if url.ends_with(".pdf") {
            return Err(bad("这里只能用图片，不能用 PDF。"));
        }
        // Read and write the template under one lock, so nothing written meanwhile is lost.
        let conn = app.sys.conn();
        if !replace {
            if let Some((path, source, after)) = body_place(&conn, &src, &field, posted.one("near"))? {
                let (markup, look) = canvas::body_image(&url).map_err(bad)?;
                return add_to_body(&app, &conn, &user, &path, &source, after, &markup, look, "image");
            }
        }
        let (path, source, tag) = element(&conn, &src, posted.one("tag"))?;
        let (new, n, left) = if replace {
            (canvas::replace_image(&source, tag.n, &url).map_err(bad)?, tag.n, false)
        } else {
            canvas::add_markup(&source, tag.n, &canvas::image_element(&url).map_err(bad)?).map_err(bad)?
        };
        let what = match replace {
            true => what("image", &path, &source, &tag),
            false => json!({ "kind": "add", "src": format!("{path}#{n}"), "added": "image" }),
        };
        let entry = stage(&app, &conn, &user, &path, &new, &what)?;
        // A replaced image keeps its place (its fingerprint ignores `src`); an added one moves those after it.
        if !replace {
            shift_canvas(&conn, &user, &path, n, 1)?;
        }
        done(&conn, json!({ "src": format!("{path}#{n}"), "entry": entry, "landed": if left { "list" } else { "" } }))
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
/// fragment), the widths at which it has edits of its own, where it points when it is a link, and, for an
/// element of a template on a record's own page, that record (`record`): it can be styled for this record alone.
#[derive(Deserialize)]
pub struct HelloForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    once: String,
}

/// A load of a page in an admin's preview, as its `hello` said (`web::site::Once`): what its render put out.
struct Drawn {
    id: u64,
    shown: site::PreviewScript,
    at: std::time::Instant,
}

/// The loads each admin session's preview made lately, newest last: so many for a session (its tabs, and the edits
/// still on their way from a load before), for so many sessions.
// ponytail: in memory, so a restart forgets them, and a page open before it is not checked until it loads again
// (`on_drawn`); keep them in the ledger if that gap matters.
static SHOWN: std::sync::LazyLock<std::sync::Mutex<HashMap<String, std::collections::VecDeque<Drawn>>>> = std::sync::LazyLock::new(Default::default);
static SHOWN_NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
const SHOWN_EACH: usize = 16;
const SHOWN_SESSIONS: usize = 1000;

/// Keeps that the preview of `user`'s session drew a page, whose render put out `shown`; the load's id.
fn drew(user: &AdminUser, shown: site::PreviewScript) -> u64 {
    let id = SHOWN_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut all = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if all.len() >= SHOWN_SESSIONS && !all.contains_key(&user.token_hash) {
        let oldest = all.iter().min_by_key(|(_, d)| d.back().map(|d| d.at)).map(|(k, _)| k.clone());
        all.remove(&oldest.unwrap_or_default());
    }
    let mine = all.entry(user.token_hash.clone()).or_default();
    mine.push_back(Drawn { id, shown, at: std::time::Instant::now() });
    while mine.len() > SHOWN_EACH {
        mine.pop_front();
    }
    id
}

/// The record fields the load `drawn` of `user`'s preview printed; none when it is not one of the session's.
fn printed(user: &AdminUser, drawn: &str) -> Option<Vec<String>> {
    let id = drawn.parse::<u64>().ok()?;
    let all = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    all.get(&user.token_hash)?.iter().find(|d| d.id == id).map(|d| d.shown.fields.clone())
}

/// Refuses an edit aimed at what the page it comes from does not hold. The admin sends which load of its preview
/// that is (`drawn`, what `hello` answered); the element (`src`) must be in a file that load's render read, or in a
/// record's rich text it printed, and each record field named (`fields`, empty ones aside) one it printed. A page's
/// script says which element and field: the server checks them against what it drew itself. A session whose preview
/// drew no page (no canvas open, a client of its own) is not checked here; one that did must name one of its loads.
fn on_drawn(user: &AdminUser, drawn: &str, src: &str, fields: &[&str]) -> Result<(), Out> {
    let all = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mine) = all.get(&user.token_hash) else { return Ok(()) };
    let refused = || Out::Fail(StatusCode::CONFLICT, "预览里画出的这一页上没有这个元素或这段内容：请刷新预览再选。".into());
    let Some(load) = drawn.parse::<u64>().ok().and_then(|id| mine.iter().find(|d| d.id == id)) else { return Err(refused()) };
    let printed = |f: &str| load.shown.fields.iter().any(|p| p == f);
    if fields.iter().any(|f| !f.is_empty() && !printed(f)) {
        return Err(refused());
    }
    let base = canvas::split_key(src).0;
    if let Some((id, field, _)) = canvas::parse_record_src(base) {
        return match printed(&format!("{id}:{field}")) {
            true => Ok(()),
            false => Err(refused()),
        };
    }
    // Nothing named, or what no template holds: the edit itself says what is wrong with it.
    match canvas::parse_src(base) {
        Some((path, _)) if canvas::page_template(path) && !path.starts_with("_hc/") && !load.shown.files.iter().any(|f| f == path) => Err(refused()),
        _ => Ok(()),
    }
}

/// The first word of a page in the admin's preview frame: the value its preview script was told
/// (`web::site::Once`), good once, for a preview of this admin's session. The admin takes the frame's channel only
/// when this answers, and learns which page it is from here (as it was asked, and its template), not from the frame.
pub async fn hello(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<HelloForm>) -> Response {
    blocking(move || {
        session::check_csrf(&user, &f.csrf).map_err(|s| Out::Fail(s, "表单已失效，请刷新页面后再试。".into()))?;
        let refused = || Out::Fail(StatusCode::FORBIDDEN, "这不是后台预览里刚打开的页面。".into());
        let once = super::site::take_once(&f.once).ok_or_else(refused)?;
        if !session::preview_of(&app.ledger().read(), &once.token, &user.token_hash) {
            return Err(refused());
        }
        // Which load this is: the admin names it with each edit from it (`on_drawn`).
        let drawn = drew(&user, once.drawn);
        Ok(Out::Json(json!({ "path": once.path, "file": once.file, "drawn": drawn.to_string() })))
    })
    .await
}

pub async fn info(app: Office, axum::extract::Query(q): axum::extract::Query<InfoQuery>) -> Response {
    blocking(move || {
        let conn = app.sys.conn();
        let (path, source, tag, sub) = anchor(&conn, &q.src, "")?;
        let k = key_of(&path, &tag, sub.as_deref());
        let body = canvas::record_of(&path).map(|(id, _)| id);
        let own = record_at(&conn, &q.page);
        let pages = match body {
            Some(_) => 1,
            None => {
                let mut stmt = conn
                    .prepare("SELECT path, coalesce(draft, published) FROM site_files WHERE draft_deleted = 0 AND path LIKE '%.html'")
                    .map_err(|e| internal(e.to_string()))?;
                let files: Vec<(String, String)> = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))
                    .map_err(|e| internal(e.to_string()))?
                    .filter_map(|r| r.ok())
                    .map(|(p, j)| (p, j.and_then(|j| serde_json::from_str::<String>(&j).ok()).unwrap_or_default()))
                    .collect();
                canvas::pages_using(&files, &path)
            }
        };
        // Its edits for a width may be the site's, or this record's.
        let mut tiers = match body {
            Some(_) => vec![],
            None => canvas::tiers_of(&changes::setting(&conn, canvas::KEY, true), &k, &q.page),
        };
        // And those a publish wrote into its file.
        for tier in canvas::written_tiers(&source, &tag, sub.as_deref(), &q.page) {
            if !tiers.contains(&tier) {
                tiers.push(tier);
            }
        }
        if let Some(id) = body.or(own) {
            for tier in canvas::tiers_of(&Sheet::Record(id).doc(&conn), &k, "") {
                if !tiers.contains(&tier) {
                    tiers.push(tier);
                }
            }
        }
        // A link, a picture and what it says are the template element's: a drawn one's are the script's.
        let own_tag = sub.is_none().then_some(&tag);
        Ok(Out::Json(json!({
            "pages": pages,
            "tiers": tiers,
            "href": own_tag.and_then(|t| canvas::link_of(&source, t)),
            "alt": own_tag.and_then(|t| canvas::alt_of(&source, t)),
            "image": own_tag.and_then(|t| canvas::image_of(&source, t)),
            "record": own.filter(|_| body.is_none()),
            // A page that came in as it was is its own file: a look on it is for that page alone.
            "imported": wrapped(&conn, &path).is_some(),
        })))
    })
    .await
}

#[derive(Deserialize)]
pub struct ResetForm {
    csrf: String,
    /// The load of the page in the preview this comes from, as `hello` answered (`on_drawn`).
    #[serde(default)]
    drawn: String,
    src: String,
    tier: String,
    /// The address of the page being looked at: on a record's own page, that record's edits for the width go too.
    #[serde(default)]
    page: String,
}

/// Drops the element's edits for one width, so it looks as the wider widths make it ("reset to desktop").
pub async fn reset(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<ResetForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        if !["tablet", "mobile"].contains(&f.tier.as_str()) {
            return Err(bad("只能恢复平板（tablet）或手机（mobile）宽度。"));
        }
        on_drawn(&user, &f.drawn, &f.src, &[])?;
        let conn = app.sys.conn();
        let (path, source, tag, sub) = anchor(&conn, &f.src, "")?;
        let k = key_of(&path, &tag, sub.as_deref());
        let (label, fp) = (canvas::label(&source, &tag), canvas::fingerprint(&source, &tag));
        // Where the element has edits: the site's (for a template's element), and the record's whose page this is.
        let mut sheets = vec![Sheet::of(&conn, &path, None)];
        let own = Sheet::of(&conn, &path, Some(f.page.as_str()).filter(|p| !p.is_empty()));
        if !sheets.contains(&own) {
            sheets.push(own);
        }
        let mut entry = None;
        for at in sheets {
            let old = at.doc(&conn);
            let doc = canvas::reset_tier(&old, &k, &f.tier);
            if styles_of(&doc, &k) != styles_of(&old, &k) {
                entry = put_styles(&conn, &user, at, &old, &doc, &k, &label, &fp, "")?.or(entry);
            }
        }
        // What a publish wrote into the file for that width comes out of it too.
        let written = canvas::record_of(&path).is_none().then(|| canvas::unbake_tier(&source, &tag, sub.as_deref(), &f.tier)).flatten();
        if let Some(new) = &written {
            entry = stage(&app, &conn, &user, &path, new, &what("unstyle", &path, &source, &tag))?.or(entry);
        }
        done(&conn, json!({ "entry": entry, "reload": written.is_some() }))
    })
    .await
}

// ---- what was changed by hand, and taking it back ----

/// The list of hand edits the workbench shows: a fragment of HTML, newest first.
pub async fn hand_list(app: Office, Extension(user): Extension<AdminUser>) -> Response {
    blocking(move || {
        let shown = hand::list(&app.sys.conn()).map_err(internal)?;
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
    let src = what["src"].as_str()?;
    let (_, n) = canvas::parse_src(src)?;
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
        // Its text was changed since: the same kind of element at the same place is still it. (An entry of a drawn
        // element names that element, not its template one.)
        _ => there.filter(|t| canvas::split_key(src).1.is_none() && what["el"]["tag"] == t.name.as_str()).cloned(),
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
        "unstyle" => "去掉了样式",
        "text" => "改了文字",
        "link" => "改了链接",
        "remove" => "删除了元素",
        "duplicate" => "复制了一份",
        "earlier" => "往前移了一位",
        "later" => "往后移了一位",
        "add" => "添加了元素",
        "image" => "换了图片",
        "alt" => "改了图片的说明",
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
pub async fn hand_undo(app: Office, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, Form(f): Form<TakeBackForm>) -> Response {
    blocking(move || take_back(&app, &user, id, &f, false)).await
}

/// Does a change that was taken back again: a style edit sets each property to what the edit made it; an edit that
/// rewrote drafts puts back what it had left there, with the edits taken back together with it.
pub async fn hand_redo(app: Office, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, Form(f): Form<TakeBackForm>) -> Response {
    blocking(move || take_back(&app, &user, id, &f, true)).await
}

/// Taking back and doing again, checked alike: the CSRF token; an entry outside the admin's surfaces is answered as
/// one that is not there; every draft it rewrites must be one they may change. Asking for what is already so is
/// done at once (the page's line of operations may hold a step undone from elsewhere). When others go with it and
/// the admin did not agree to that many, nothing is done and the answer says which (`ask`).
fn take_back(app: &Office, user: &AdminUser, id: i64, f: &TakeBackForm, redo: bool) -> Result<Out, Out> {
    session::check_csrf(user, &f.csrf).map_err(|s| Out::Fail(s, "表单已失效，请刷新页面后再试。".into()))?;
    let conn = app.sys.conn();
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
    let lang = crate::i18n::Lang::of_prefs(&user.prefs);
    if f.along.is_some_and(|agreed| others.len() > agreed) {
        return done(&conn, json!({ "ask": others.len(), "which": others.iter().map(|e| said(lang, e)).collect::<Vec<_>>() }));
    }
    let said_done = if redo { "redone" } else { "undone" };
    // What it was, in the admin's words: the admin says so when it is taken back or done again from the keyboard.
    let what_it_was = said(lang, &entry);
    // A style edit of the site's hand edits is taken back property by property; one in a record's own layout
    // (`rec`) is an edit of the record's draft, put back like any other.
    if entry.what["kind"] == "style" && entry.what["rec"].is_null() {
        let lost = || bad("找不到这个元素了（它所在的文件之后被改过）：这处样式改动撤销不了，可以在画板上重新调，或者在「发布」里放弃手动调整。");
        let path = entry.what["src"].as_str().and_then(canvas::parse_src).map(|(p, _)| p.to_string()).ok_or_else(lost)?;
        let source = site::file(&conn, Mode::Preview, &path).map_err(internal)?.ok_or_else(lost)?;
        let tag = find_again(&source, &entry.what).ok_or_else(lost)?;
        let sub = entry.what["src"].as_str().and_then(|src| canvas::split_key(src).1);
        let (k, fp) = (key_of(&path, &tag, sub), canvas::fingerprint(&source, &tag));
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
        return done(&conn, json!({ said_done: 1, "said": what_it_was }));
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
    done(&conn, json!({ said_done: moved.len(), "said": what_it_was }))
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
    /// The page being looked at: a new page goes into its 端.
    #[serde(default)]
    p: String,
}

/// Makes a new page by hand: a file in the look of the pages beside it (`tools::new_page_file`), in the 端 of the
/// page being looked at, with its title, as a draft. With `nav`, a link to it is added after the last link of the
/// layout's navigation.
pub async fn new_page(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<PageForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        let title = super::simple::named(&f.title, "给网页起个标题（最多 80 个字）。").map_err(bad)?;
        let en = crate::i18n::Lang::of_prefs(&user.prefs) == crate::i18n::Lang::En;
        let hint = if en { "A new page. Click any text to change it, or tell the chat what goes here." } else { "这是新网页。点一下文字就能改，或者在对话里说这里要放什么。" };
        let conn = app.sys.conn();
        let (file, url, content) = crate::tools::new_page_file(&app.sys.name, &conn, title, &f.address, &f.p, hint).map_err(bad)?;
        let before = hand::before(&conn, &[Target::File(file.clone())]).map_err(internal)?;
        changes::stage_file(&conn, &user.actor(), &file, &content, PAGE_NOTE).map_err(internal)?;
        let entry = hand::record(&conn, &user.actor(), before, &json!({ "kind": "page", "path": url, "title": title })).map_err(internal)?;

        let mut nav = Value::Null;
        if f.nav == "1" {
            // The reason goes out inside JSON, where nothing translates it on the way.
            let lang = crate::i18n::Lang::of_prefs(&user.prefs);
            nav = json!(match link_in_nav(&app, &conn, &user, &url, title, &url) {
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
pub async fn nav_add(app: Office, Extension(user): Extension<AdminUser>, Form(f): Form<NavForm>) -> Response {
    blocking(move || {
        allowed(&user, &f.csrf)?;
        let title = super::simple::named(&f.title, "给这一项起个名字（最多 80 个字）。").map_err(bad)?;
        let conn = app.sys.conn();
        let entry = link_in_nav(&app, &conn, &user, if f.p.is_empty() { "/" } else { &f.p }, title, &f.href).map_err(bad)?;
        done(&conn, json!({ "entry": entry }))
    })
    .await
}

/// Adds a link named `title` to `url` where the page at `address` keeps the site's navigation: a copy of the
/// last link there, renamed and pointed. Returns its entry; `Err` says why not.
fn link_in_nav(app: &Office, conn: &Connection, user: &AdminUser, address: &str, title: &str, url: &str) -> Result<Option<i64>, String> {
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
    let entry = stage(app, conn, user, &layout, &new, &what).map_err(out)?;
    shift_canvas(conn, user, &layout, at, by).map_err(out)?;
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use crate::canvas::address_of;

    #[test]
    fn a_page_file_answers_at_its_address() {
        assert_eq!(address_of("about.html"), "/about");
        assert_eq!(address_of("index.html"), "/");
        assert_eq!(address_of("shop/index.html"), "/shop/");
        assert_eq!(address_of("shop/reindex.html"), "/shop/reindex");
    }
}
