//! The shape of a kind of content, by hand: a field changed, taken away, pointed at another kind of content or
//! put in another place; a kind of content taken away; and who may read, add, change and remove its records, as
//! a few choices. Each form holds everyday things and goes through `update_collection` or `delete_collection`
//! as the logged-in admin, so the tool's checks apply and a draft results. What a tool refuses is said back with
//! fields called what people call them.

use super::content::{self, blocking, internal, Out, Posted};
use super::session::AdminUser;
use super::simple::{failed, named};
use crate::schema::{CollectionDef, FieldDef, FieldType};
use crate::{changes, Shared};
use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use serde_json::json;

const NOTE: &str = "后台手动操作";
const NO_FIELD: &str = "没有这个字段：可能已经被删掉了。";

/// A tool's refusal as a person reads it: fields by their titles, not by the names programs use. `now` is the
/// field the form was about, as the form has it.
pub(super) fn plain(def: &CollectionDef, now: &FieldDef, said: &str) -> String {
    let quoted = |s: &str| format!("“{s}”");
    let said = said.replace(&quoted(&now.name), &quoted(&now.title));
    def.fields.iter().filter(|f| f.name != now.name).fold(said, |s, f| s.replace(&quoted(&f.name), &quoted(&f.title)))
}

/// What a form says a field is: what it holds (`kind`), its choices (`options`) or the kind of content it picks
/// from (`target`), one or several (`many`), whether it must be filled in (`required`) and may not repeat
/// (`unique`), and what a new record starts with (`default`). `was` is the field as it stands, when it exists:
/// what the form leaves out of `kind` and `target` stays as it was.
pub(super) fn typed(app: &crate::App, posted: &Posted, name: &str, title: &str, was: Option<&FieldDef>) -> Result<FieldDef, String> {
    use FieldType::*;
    let kind = match (posted.one("kind"), was) {
        ("", Some(f)) => f.kind,
        (k, _) => serde_json::from_value::<FieldType>(json!(k)).map_err(|_| format!("不认识「{title}」的类型。"))?,
    };
    let options: Vec<String> = match kind {
        Select => posted.one("options").split([',', '，', '、', '\n']).map(|o| o.trim().to_string()).filter(|o| !o.is_empty()).collect(),
        _ => vec![],
    };
    if kind == Select && options.is_empty() {
        return Err(format!("「{title}」是选项，要写上有哪几个可选（用逗号分开）。"));
    }
    let target = match kind {
        Relation => {
            let t = Some(posted.one("target").trim()).filter(|t| !t.is_empty()).or(was.and_then(|f| f.target.as_deref())).unwrap_or_default();
            if !crate::schema::valid_name(t) || changes::collection_view(&app.conn(), t)?.is_none() {
                return Err("选一下它连到哪种内容。".into());
            }
            Some(t.to_string())
        }
        _ => None,
    };
    let ticked = |key: &str| !posted.one(key).is_empty();
    let multiple = ticked("many") && matches!(kind, Select | Media | Relation);
    let unique = ticked("unique");
    if unique && (!matches!(kind, Text | Number | Date) || multiple) {
        return Err("只有文字、数字和日期可以要求不能重复。".into());
    }
    let mut f = FieldDef {
        name: name.to_string(),
        title: title.to_string(),
        kind,
        required: ticked("required"),
        unique,
        // An index goes with the field while the field can still have one.
        index: was.is_some_and(|w| w.index) && matches!(kind, Text | Number | Boolean | Date | Select | Relation) && !multiple,
        multiple,
        default: None,
        options,
        target,
        translate: was.and_then(|w| w.translate),
    };
    // The default is typed the way a record's own value is, and read the same way.
    let start = posted.one("default").trim();
    if !start.is_empty() && !matches!(kind, Media | Relation) {
        f.default = Some(content::from_raw(&f, &[start.to_string()])).filter(|v| !v.is_null());
    }
    if unique && f.default.is_some() {
        return Err("要求不能重复的字段不能有默认内容：每条新记录都会拿到同一个。两样留一样。".into());
    }
    Ok(f)
}

/// `POST /admin/c/<name>/field/<field>`: changes one field: its title, what it holds, and the rest `typed` reads.
/// Records that cannot follow a change of what it holds keep the field as it was: the tool says which.
pub async fn field_change(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path((name, field)): Path<(String, String)>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let back = format!("/admin/c/{name}");
        let def = content::collection(&app, &name)?;
        let Some(was) = def.field(&field) else { return Ok(failed(&user, &back, NO_FIELD)) };
        let title = match named(posted.one("title"), "字段的名字不能空着。") {
            Ok(t) => t,
            Err(e) => return Ok(failed(&user, &back, &e)),
        };
        let f = match typed(&app, &posted, &field, title, Some(was)) {
            Ok(f) => f,
            Err(e) => return Ok(failed(&user, &back, &e)),
        };
        // Every property is sent, so one the form turned off is off, and a default left empty goes.
        match content::tool(&app, &user, "update_collection", json!({ "name": name, "change_fields": [f], "note": NOTE })) {
            Ok(_) => Ok(Out::Go(back)),
            Err(e) => Ok(failed(&user, &back, &plain(&def, &f, &e))),
        }
    })
    .await
}

/// Whether the form agreed (`confirm=1`) to the number the page asked about (`?n=`).
fn agreed(posted: &Posted, q: &[(String, String)], n: i64) -> bool {
    posted.one("confirm") == "1" && q.iter().any(|(k, v)| k == "n" && v.parse() == Ok(n))
}

/// `POST /admin/c/<name>/field/<field>/delete`: takes a field away. When records hold something in it the page
/// asks first, saying how many; the answer names that number, so one that changed meanwhile is asked again.
pub async fn field_delete(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path((name, field)): Path<(String, String)>, Query(q): Query<Vec<(String, String)>>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let back = format!("/admin/c/{name}");
        let def = content::collection(&app, &name)?;
        let Some(f) = def.field(&field) else { return Ok(failed(&user, &back, NO_FIELD)) };
        if def.fields.len() == 1 {
            return Ok(failed(&user, &back, "这是最后一个字段：一种内容至少要有一个字段。整个都不要了的话，可以删掉这种内容。"));
        }
        let held = changes::affected_by_removal(&app.conn(), &name, std::slice::from_ref(&field)).map_err(internal)?;
        if held > 0 && !agreed(&posted, &q, held) {
            let ctx = json!({
                "heading": format!("删除字段“{}”？", f.title),
                "message": format!("有 {held} 条记录在“{}”里填了内容。删掉这个字段后，这些内容不再显示，但不会被清除：把字段加回来就能恢复。", f.title),
                "action": format!("/admin/c/{name}/field/{field}/delete?n={held}"),
                "back": back,
                "button": "确认删除",
            });
            return Ok(Out::Page(StatusCode::OK, "confirm.html", content::shell(&app, &user, &format!("c:{name}"), ctx)));
        }
        let mut args = json!({ "name": name, "remove_fields": [field], "note": NOTE });
        if held > 0 {
            args["confirm"] = json!(held);
        }
        match content::tool(&app, &user, "update_collection", args) {
            Ok(_) => Ok(Out::Go(back)),
            Err(e) => Ok(failed(&user, &back, &plain(&def, f, &e))),
        }
    })
    .await
}

/// `POST /admin/c/<name>/fields/order`: the order forms and lists show the fields in. Either one field moved one
/// place (`field`, and `dir` of `up` or `down`), or the whole order (`order`, names with commas between).
pub async fn fields_order(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path(name): Path<String>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let back = format!("/admin/c/{name}");
        let def = content::collection(&app, &name)?;
        let mut order: Vec<&str> = def.fields.iter().map(|f| f.name.as_str()).collect();
        let listed: Vec<&str> = posted.one("order").split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
        if listed.is_empty() {
            let Some(at) = order.iter().position(|n| *n == posted.one("field")) else { return Ok(failed(&user, &back, NO_FIELD)) };
            let to = match posted.one("dir") {
                "up" => at.checked_sub(1),
                "down" => Some(at + 1).filter(|to| *to < order.len()),
                _ => None,
            };
            // Already first or last: there is nowhere to go.
            let Some(to) = to else { return Ok(Out::Go(back)) };
            order.swap(at, to);
        } else {
            if listed.iter().any(|n| def.field(n).is_none()) {
                return Ok(failed(&user, &back, NO_FIELD));
            }
            order = vec![];
            for n in listed {
                if !order.contains(&n) {
                    order.push(n);
                }
            }
        }
        match content::tool(&app, &user, "update_collection", json!({ "name": name, "order_fields": order, "note": NOTE })) {
            Ok(_) => Ok(Out::Go(back)),
            Err(e) => Ok(failed(&user, &back, &e)),
        }
    })
    .await
}

/// `POST /admin/c/<name>/delete`: takes a kind of content away. The page always asks first, saying how many
/// records it holds and what becomes of them; the answer names that number.
pub async fn collection_delete(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path(name): Path<String>, Query(q): Query<Vec<(String, String)>>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let back = format!("/admin/c/{name}");
        let def = content::collection(&app, &name)?;
        let (count, status) = {
            let conn = app.conn();
            (changes::record_count(&conn, &name).map_err(internal)?, changes::collection_status(&conn, &name).map_err(internal)?)
        };
        if !agreed(&posted, &q, count) {
            let message = match (status, count) {
                ("draft", 0) => format!("“{}”还没有发布过，里面也没有记录：删掉后它就没有了，不能找回。", def.title),
                ("draft", _) => format!("“{}”还没有发布过：删掉后，它和里面的 {count} 条记录直接清除，不能找回。", def.title),
                _ => format!("“{}”里有 {count} 条记录。删除先是一条等待发布的改动，发布后才生效；记录不会被清除。", def.title),
            };
            let ctx = json!({
                "heading": format!("删除“{}”？", def.title),
                "message": message,
                "action": format!("/admin/c/{name}/delete?n={count}"),
                "back": back,
                "button": "确认删除",
            });
            return Ok(Out::Page(StatusCode::OK, "confirm.html", content::shell(&app, &user, &format!("c:{name}"), ctx)));
        }
        let mut args = json!({ "name": name, "note": NOTE });
        if count > 0 {
            args["confirm"] = json!(count);
        }
        match content::tool(&app, &user, "delete_collection", args) {
            // Gone for good: there is no page of its own to go back to. Else it waits to be published.
            Ok(r) if r["status"] == "deleted" => Ok(Out::Go("/admin".into())),
            Ok(_) => Ok(Out::Go("/admin/publish".into())),
            Err(e) => Ok(failed(&user, &back, &e)),
        }
    })
    .await
}

/// The choices each line of the access form offers. A rule that is a condition (the assistant's work) is none of
/// them: the form sends `keep` for it, and it stays as it is.
const READ: [&str; 4] = ["public", "members", "owner", "private"];
const CREATE: [&str; 3] = ["none", "members", "public"];
const CHANGE: [&str; 3] = ["none", "owner", "members"];

/// `POST /admin/c/<name>/access`: who may read the records on the site, add one from it, change one and remove
/// one (`read`, `create`, `update`, `delete`), each one of a few choices or `keep`.
pub async fn access(State(app): State<Shared>, Extension(user): Extension<AdminUser>, Path(name): Path<String>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    blocking(move || {
        let back = format!("/admin/c/{name}");
        content::collection(&app, &name)?;
        let mut args = json!({ "name": name, "note": NOTE });
        let mut members = false;
        for (key, choices) in [("read", &READ[..]), ("create", &CREATE[..]), ("update", &CHANGE[..]), ("delete", &CHANGE[..])] {
            match posted.one(key) {
                "keep" => {}
                choice if choices.contains(&choice) => {
                    members |= matches!(choice, "members" | "owner");
                    args[key] = json!(choice);
                }
                _ => return Ok(failed(&user, &back, "选一下谁可以看、提交、修改和删除：每一项从给出的几个里选一个。")),
            }
        }
        // A choice that names members needs member accounts: turned on with it, as a surface's door does.
        if members && !crate::members::login_enabled(&app.conn(), true) {
            if let Err(e) = content::tool(&app, &user, "set_member_login", json!({ "enabled": true, "note": NOTE })) {
                return Ok(failed(&user, &back, &e));
            }
        }
        match content::tool(&app, &user, "update_collection", args) {
            Ok(_) => Ok(Out::Go(back)),
            Err(e) => Ok(failed(&user, &back, &e)),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_names_fields_as_people_do() {
        let def: CollectionDef = serde_json::from_value(json!({ "name": "c1", "title": "报名表", "fields": [
            { "name": "f1", "title": "姓名", "type": "text" }, { "name": "f2", "title": "f1", "type": "text" }
        ] }))
        .unwrap();
        let now = FieldDef { title: "名字".into(), ..def.fields[0].clone() };
        // The field the form is about goes by the title the form gave it; another's title is not read as a name.
        assert_eq!(plain(&def, &now, "字段“f1”的值在“f2”里重复，集合“c1”"), "字段“名字”的值在“f1”里重复，集合“c1”");
    }
}
