//! Every tool by hand. What the assistant and an agent do through tools, a person does here through a form: one
//! form per tool, made from the tool's own schema, run as the logged-in admin with the same checks. Nothing the
//! assistant can do is out of a person's reach, and a tool added later is here without anything written for it.

use super::Office;
use super::content::{self, blocking, internal, Out};
use super::session::AdminUser;
use crate::changes::Target;
use crate::site::{self, Mode};
use crate::{hand, tools};
use axum::extract::{Path, Query, Request};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use serde_json::{json, Map, Value};

/// Tools that take a whole file as base64: each has an upload form of its own in the admin. And the rehearsal
/// of an upgrade, which the admin starts and waits for elsewhere (`web::upgrade`): it runs for minutes.
const ELSEWHERE: [&str; 4] = ["upload_media", "upload_site_bundle", "wrap_project", "rehearse_upgrade"];

/// What a change made here is noted as when the person writes no note of their own.
const NOTE: &str = "后台手动操作";

/// Fields whose text runs to many lines.
const LONG: [&str; 9] = ["content", "instruction", "old", "new", "text", "notes", "script", "body", "set_script"];

/// The values a schema allows when it lists them (`enum`, or one `const` per alternative).
fn options(schema: &Value) -> Vec<String> {
    let direct = schema["enum"].as_array().into_iter().flatten();
    let alternatives = ["oneOf", "anyOf"].into_iter().flat_map(|k| schema[k].as_array().into_iter().flatten()).flat_map(|s| s["const"].as_str().map(|c| json!(c)).into_iter().chain(s["enum"].as_array().into_iter().flatten().cloned()));
    direct.cloned().chain(alternatives).filter_map(|v| v.as_str().map(String::from)).collect()
}

/// Whether the schema allows a value of JSON type `name`.
fn allows(schema: &Value, name: &str) -> bool {
    match &schema["type"] {
        Value::String(t) => t == name,
        Value::Array(list) => list.iter().any(|t| t == name),
        _ => false,
    }
}

/// How a field of a tool is filled in by hand: a list to choose from, a tick, a number, a line or several of
/// text, or (anything with a shape of its own) JSON.
fn kind(name: &str, schema: &Value) -> &'static str {
    if !options(schema).is_empty() {
        "select"
    } else if allows(schema, "boolean") {
        "bool"
    } else if allows(schema, "integer") || allows(schema, "number") {
        "number"
    } else if allows(schema, "string") {
        if LONG.contains(&name) { "long" } else { "text" }
    } else {
        "json"
    }
}

/// The fields of one tool's form, required ones first, each with the value it shows.
fn fields(spec: &tools::ToolSpec, values: &Map<String, Value>) -> Vec<Value> {
    let required: Vec<&str> = spec.schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut out: Vec<Value> = spec.schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        // The page is about the system the back office shows: the form does not ask which.
        .filter(|(name, _)| *name != "system")
        .map(|(name, schema)| {
            json!({
                // A note is asked of every change; left empty here, it is `NOTE`.
                "name": name, "kind": kind(name, schema), "required": required.contains(&name.as_str()) && name != "note",
                "doc": schema["description"], "options": options(schema), "value": values.get(name).and_then(Value::as_str).unwrap_or_default(),
            })
        })
        .collect();
    out.sort_by_key(|f| !f["required"].as_bool().unwrap_or(false));
    out
}

/// The tool's arguments from what the form sent. A field left empty is left out, so the tool's own default
/// applies; a required line of text may be empty.
fn arguments(spec: &tools::ToolSpec, posted: &content::Posted) -> Result<Value, String> {
    let mut args = Map::new();
    for f in fields(spec, &Map::new()) {
        let (name, kind, required) = (f["name"].as_str().unwrap_or_default(), f["kind"].as_str().unwrap_or_default(), f["required"] == true);
        let raw = posted.one(&format!("f.{name}"));
        let raw = if name == "note" && raw.trim().is_empty() && spec.schema["required"].as_array().is_some_and(|r| r.iter().any(|n| n == "note")) { NOTE } else { raw };
        let value = match kind {
            "bool" if raw.is_empty() && !required => continue,
            "bool" => json!(matches!(raw, "true" | "1" | "on")),
            _ if raw.trim().is_empty() && !(required && matches!(kind, "text" | "long")) => continue,
            "number" => raw.trim().parse::<i64>().map(|n| json!(n)).or_else(|_| raw.trim().parse::<f64>().map(|n| json!(n))).map_err(|_| format!("“{name}”要填一个数字，现在是“{raw}”。"))?,
            "json" => serde_json::from_str(raw).map_err(|e| format!("“{name}”要填 JSON（比如 [\"a\", \"b\"] 或 {{\"k\": 1}}），现在读不出来：{e}。"))?,
            _ => json!(raw.replace("\r\n", "\n")),
        };
        args.insert(name.to_string(), value);
    }
    Ok(Value::Object(args))
}

/// The page: every tool the admin may use, each a form. `open` is the tool shown open, `values` what its fields
/// hold, `result` or `error` what running it gave.
fn page(app: &Office, user: &AdminUser, open: &str, values: &Map<String, Value>, result: Option<&Value>, error: Option<String>, status: StatusCode) -> Out {
    let actor = user.actor();
    let none = Map::new();
    let list: Vec<Value> = tools::specs()
        .iter()
        .filter(|s| actor.can(s.scope) && tools::offered(&actor, s.name) && !ELSEWHERE.contains(&s.name))
        .map(|s| json!({ "name": s.name, "description": s.description, "writes": s.scope != crate::auth::Scope::Read, "fields": fields(s, if s.name == open { values } else { &none }) }))
        .collect();
    let shown = result.map(|r| serde_json::to_string_pretty(r).unwrap_or_default());
    let ctx = json!({ "tools": list, "open": open, "result": shown, "error": error });
    Out::Page(status, "toolbox.html", content::shell(app, user, "tools", ctx))
}

/// `GET /admin/tools`: the forms. `?tool=<name>` opens one, and `path`, `name`, `id` or `collection` fills the field
/// of that name; a file to write that names its `path` alone comes with the file's draft, ready to edit.
pub async fn show(app: Office, Extension(user): Extension<AdminUser>, Query(q): Query<Vec<(String, String)>>) -> Response {
    blocking(move || {
        // A link says which form and what it is about, never what to do to it: a form that came filled in (what to
        // write, the note that lets it run) would run as someone else wrote it at one press of the button.
        const ABOUT: [&str; 4] = ["path", "name", "id", "collection"];
        let mut values: Map<String, Value> = q.iter().filter(|(k, _)| ABOUT.contains(&k.as_str())).map(|(k, v)| (k.clone(), json!(v))).collect();
        let open = q.iter().find(|(k, _)| k == "tool").map_or("", |(_, v)| v.as_str());
        if let (true, Some(path), false) = (open == "write_site_file", values.get("path").and_then(Value::as_str), values.contains_key("content")) {
            if !site::is_binary(path) {
                if let Some(content) = site::file(&app.sys.conn(), Mode::Preview, path).map_err(internal)? {
                    values.insert("content".into(), json!(content));
                }
            }
        }
        Ok(page(&app, &user, open, &values, None, None, StatusCode::OK))
    })
    .await
}

/// `GET /admin/source?p=<page address>`: the form that edits the source of the file behind that page.
pub async fn source(app: Office, Extension(_user): Extension<AdminUser>, Query(q): Query<Vec<(String, String)>>) -> Response {
    blocking(move || {
        let address = q.iter().find(|(k, _)| k == "p").map_or("/", |(_, v)| v.as_str());
        let rel = address.split(['?', '#']).next().unwrap_or_default().trim_start_matches('/');
        let conn = app.sys.conn();
        for file in crate::pages::candidates(rel) {
            if site::check_path(&file).is_ok() && site::file(&conn, Mode::Preview, &file).map_err(internal)?.is_some() {
                return Ok(Out::Go(format!("/admin/tools?tool=write_site_file&path={}#t-write_site_file", percent_encoding::utf8_percent_encode(&file, percent_encoding::NON_ALPHANUMERIC))));
            }
        }
        // A page made from a record, or a built-in one: the list of files says where to look.
        Ok(Out::Go("/admin/tools?tool=list_site_files#t-list_site_files".into()))
    })
    .await
}

/// `POST /admin/tools/<name>`: runs the tool as this admin with what the form holds, and shows what it gave.
pub async fn run(app: Office, Extension(user): Extension<AdminUser>, Path(name): Path<String>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return axum::response::IntoResponse::into_response(o),
    };
    blocking(move || {
        let actor = user.actor();
        let Some(spec) = tools::specs().iter().find(|s| s.name == name && actor.can(s.scope) && tools::offered(&actor, s.name) && !ELSEWHERE.contains(&s.name)) else {
            return Err(Out::Fail(StatusCode::NOT_FOUND, "没有这个工具，或者你的角色不能用它。".into()));
        };
        // What the form held, to show again beside the result.
        let values: Map<String, Value> = posted.fields.iter().filter_map(|(k, v)| k.strip_prefix("f.").map(|k| (k.to_string(), json!(v.last())))).collect();
        let args = match arguments(spec, &posted) {
            Ok(a) => a,
            Err(e) => return Ok(page(&app, &user, &name, &values, None, Some(e), StatusCode::BAD_REQUEST)),
        };
        // A site file written by hand is a hand edit like one made on the canvas: listed, and taken back there.
        let file = args["path"].as_str().filter(|_| matches!(spec.name, "write_site_file" | "edit_site_file" | "delete_site_file")).filter(|p| site::check_path(p).is_ok()).map(String::from);
        let before = match &file {
            Some(p) => Some(hand::before(&app.sys.conn(), &[Target::File(p.clone())]).map_err(internal)?),
            None => None,
        };
        let out = tools::call_in(&app, &app.sys, &actor, spec.name, args);
        if let (Some(before), Some(p), Ok(_)) = (before, &file, &out) {
            hand::record(&app.sys.conn(), &actor, before, &json!({ "kind": "file", "file": p, "tool": spec.name })).map_err(internal)?;
        }
        Ok(match out {
            Ok(result) => page(&app, &user, &name, &values, Some(&result), None, StatusCode::OK),
            Err(e) => page(&app, &user, &name, &values, None, Some(e), StatusCode::BAD_REQUEST),
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_is_filled_in_the_way_its_schema_says() {
        let s = |v: Value| v;
        assert_eq!(kind("name", &s(json!({ "type": "string" }))), "text");
        assert_eq!(kind("content", &s(json!({ "type": "string" }))), "long");
        assert_eq!(kind("at", &s(json!({ "type": ["string", "null"] }))), "text");
        assert_eq!(kind("n", &s(json!({ "type": ["integer", "null"], "format": "int64" }))), "number");
        assert_eq!(kind("on", &s(json!({ "type": "boolean" }))), "bool");
        assert_eq!(kind("layout", &s(json!({ "enum": ["table", "cards"] }))), "select");
        assert_eq!(kind("layout", &s(json!({ "oneOf": [{ "const": "table" }, { "const": "cards" }] }))), "select");
        assert_eq!(kind("fields", &s(json!({ "type": "array" }))), "json");
        assert_eq!(kind("data", &s(json!({}))), "json");
    }

    #[test]
    fn every_tool_makes_a_form() {
        for spec in tools::specs() {
            for f in fields(spec, &Map::new()) {
                assert!(["select", "bool", "number", "text", "long", "json"].contains(&f["kind"].as_str().unwrap()), "{}.{}", spec.name, f["name"]);
            }
        }
    }
}
