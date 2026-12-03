//! The workbench: the site preview page, and the chat on every admin page — posting a message, starting over,
//! stopping, the event stream, and the view that both the templates and `admin.js` render.

use super::Office;
use super::address::Address;
use super::admin::back_to;
use super::content::{self, Out};
use super::session::AdminUser;
use crate::changes::{self, Target};
use crate::chat::{self, Attachment, Change, Conversation};
use crate::llm::{Block, Role};
use axum::extract::{Query, Request};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Extension;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

/// How long one answer of the event stream waits for news before it says "nothing yet".
const LONGEST_WAIT: u64 = 25;
/// What the browser waits before asking the event stream again (`retry:`), in milliseconds.
const RETRY_MS: u32 = 300;

/// The site page a site file serves, when it is one: `index.html` → `/`, `news/index.html` → `/news/`, `about.html` → `/about`.
fn page_of(path: &str) -> Option<String> {
    let stem = path.strip_suffix(".html")?;
    match stem.strip_suffix("index") {
        // Its folder's page; `shop/reindex.html` is a page of its own.
        Some(dir) if dir.is_empty() || dir.ends_with('/') => Some(format!("/{dir}")),
        _ => Some(stem).filter(|p| !p.starts_with('_') && *p != "404").map(|p| format!("/{p}")),
    }
}

/// One change line for the chat's change list: its number (its target's place in `list_pending`, none once
/// published or dropped), where it is, the old and new value, and where clicking goes. And the entry of the write
/// that made it, with what can be done with it (`marks`: `hand::marks`): taken back, done again, or neither, as it
/// went live.
fn change_line(app: &Office, ch: &Change, order: &[String], marks: &HashMap<i64, &str>) -> Value {
    let n = order.iter().position(|t| *t == ch.target).map(|i| i + 1);
    let entry = ch.hand.filter(|id| marks.contains_key(id));
    let target = Target::parse(&ch.target);
    let href = target.as_ref().map_or_else(|_| "/admin".to_string(), place);
    let mut line = json!({ "n": n, "crumb": [], "field": ch.field, "before": "", "after": "", "href": href, "page": null,
        "entry": entry, "entry_state": entry.and_then(|id| marks.get(&id)) });
    match target {
        Ok(Target::Record(id)) => {
            let found = content::load(app, id).ok().and_then(|row| {
                let def = content::collection(app, &row.collection).ok()?;
                let (current, _) = content::docs(app, &def, &row).ok()?;
                Some((def, current))
            });
            match found {
                Some((def, current)) => {
                    line["crumb"] = json!([def.title, content::record_title(&def, &current, id)]);
                    if let Some(f) = def.fields.iter().find(|f| f.name == ch.field) {
                        line["field"] = json!(f.title);
                        line["before"] = json!(content::show(f, &ch.before));
                        line["after"] = json!(content::show(f, &ch.after));
                    }
                }
                None => line["crumb"] = json!([format!("记录 #{id}")]),
            }
        }
        Ok(Target::Collection(name)) => line["crumb"] = json!(["集合", name]),
        Ok(Target::View(name)) => line["crumb"] = json!(["界面", name]),
        Ok(Target::File(path)) => {
            line["page"] = json!(page_of(&path));
            line["crumb"] = json!(["页面文件", path]);
        }
        Ok(Target::Notes) => line["crumb"] = json!(["站点说明"]),
        Ok(Target::Setting(key)) => line["crumb"] = json!(["设置", crate::changes::setting_title(&key)]),
        Err(_) => line["crumb"] = json!([ch.target]),
    }
    line
}

/// Where to see a drafted object: a page's file in the preview, anything else on its own page.
pub(super) fn place(target: &Target) -> String {
    match target {
        Target::Record(id) => format!("/admin/r/{id}"),
        Target::Collection(name) => format!("/admin/c/{name}"),
        Target::View(name) => format!("/admin/v/{name}"),
        Target::File(path) => page_of(path).map_or_else(|| "/admin".to_string(), |p| format!("/admin?p={p}")),
        Target::Notes => "/admin/settings#s-notes".into(),
        Target::Setting(key) if key == "member_login" => "/admin/people".into(),
        Target::Setting(_) => "/admin/settings".into(),
    }
}

/// The visible text of the assistant's messages.
fn replies(messages: &[crate::llm::Message]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m.role == Role::Assistant)
        .map(|m| m.content.iter().filter_map(|b| if let Block::Text(t) = b { Some(t.trim()) } else { None }).collect::<Vec<_>>().join("\n\n"))
        .filter(|t| !t.is_empty())
        .collect()
}

/// A turn's cards, each request with where it stands now, and what each puts live as a person reads it (`lines`:
/// where it is, and where clicking goes).
fn cards_view(app: &Office, cards: &[crate::chat::Card]) -> Vec<Value> {
    if cards.is_empty() {
        return vec![];
    }
    let mut out: Vec<Value> = {
        let conn = app.sys.conn();
        cards
            .iter()
            .map(|card| {
                let mut v = json!(card);
                if let crate::chat::Card::Request { id, .. } = card {
                    v["state"] = json!(crate::requests::get(&conn, *id).ok().flatten().map_or_else(|| "expired".to_string(), |r| r.status));
                }
                match card {
                    crate::chat::Card::Request { targets, .. } | crate::chat::Card::Published { targets, .. } => v["targets"] = json!(crate::changes::describe(&conn, targets)),
                    crate::chat::Card::Connect { app: kind, admin } => v["now"] = super::channels::card(app, *admin, kind),
                    crate::chat::Card::System { .. } | crate::chat::Card::People { .. } => {}
                }
                v
            })
            .collect()
    };
    // The writer is let go by now: `change_line` takes it again.
    for v in &mut out {
        let lines: Vec<Value> = v["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|t| match t.strip_prefix("records:") {
                // A collection's records as one line: `news（12 条记录）`.
                Some(many) => json!({ "crumb": [many], "href": format!("/admin/c/{}", many.split('（').next().unwrap_or_default()) }),
                None => {
                    let line = change_line(app, &Change { target: t.to_string(), field: String::new(), before: Value::Null, after: Value::Null, hand: None }, &[], &Default::default());
                    json!({ "crumb": line["crumb"], "href": line["href"] })
                }
            })
            .collect();
        v["lines"] = json!(lines);
    }
    out
}

/// The conversation as the chat shows it: one entry per admin message with its steps, replies and changes;
/// the last one also carries what is happening right now.
fn turns(app: &Office, c: &Conversation, order: &[String], marks: &HashMap<i64, &str>) -> Vec<Value> {
    let count = c.turns.len();
    c.turns
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let next = c.turns.get(i + 1);
            let last = i + 1 == count;
            // This turn's part of a flat list: from its mark to the next turn's (clamped, so a bad mark never panics).
            fn part<T>(all: &[T], from: usize, to: Option<usize>) -> &[T] {
                let to = to.unwrap_or(all.len()).min(all.len());
                &all[from.min(to)..to]
            }
            let msgs = part(&c.messages, t.messages + 1, next.map(|n| n.messages));
            let steps = part(&c.steps, t.steps, next.map(|n| n.steps));
            let changes = part(&c.changes, t.changes, next.map(|n| n.changes));
            let shown = cards_view(app, part(&c.cards, t.cards, next.map(|n| n.cards)));
            json!({
                "k": i + 1,
                "text": t.text,
                "files": t.files.iter().map(|f| json!({ "name": f.name, "size": crate::attach::size_text(f.size), "picture": f.picture, "badge": f.badge, "note": f.note })).collect::<Vec<_>>(),
                "steps": steps,
                "replies": replies(msgs),
                "changes": changes.iter().map(|ch| change_line(app, ch, order, marks)).collect::<Vec<_>>(),
                "published": shown.iter().any(|c| (c["kind"] == "published" && c["undone"].is_null()) || c["state"] == "approved"),
                "undone": shown.iter().any(|c| c["kind"] == "published" && !c["undone"].is_null()),
                "asked": shown.iter().any(|c| c["state"] == "pending"),
                "cards": shown,
                "streaming": if last { c.streaming.as_str() } else { "" },
                // The end of what the model is thinking aloud, while it has not begun its reply.
                "thinking": if last && c.running && c.streaming.is_empty() { thought(&c.thinking) } else { String::new() },
                "running": last && c.running,
                "question": if last { json!(c.question) } else { Value::Null },
                "error": if last { json!(c.error) } else { Value::Null },
                "stopped": last && c.stopped,
                "ok": !(last && (c.running || c.error.is_some() || c.stopped || c.question.is_some())),
            })
        })
        .collect()
}

/// Everything the chat shows, for templates and the event stream.
/// The word the box shows for each kind of work.
const PHASE_WORDS: [(&str, &str); 6] = [("think", "思考中"), ("read", "翻看内容"), ("write", "搭建中"), ("check", "检查一遍"), ("ask", "等你回答"), ("reply", "组织语言")];

/// The end of the model's thinking aloud, as much as a glance takes in: its last few lines, cut at a character.
fn thought(thinking: &str) -> String {
    const SHOWN: usize = 220;
    let text = thinking.trim();
    let from = text.char_indices().rev().nth(SHOWN).map_or(0, |(i, _)| i);
    let tail = &text[from..];
    // From a break in the text where there is one, so it does not open mid-word.
    let tail = if from > 0 { tail.split_once(['\n', '。', '，', ' ']).map_or(tail, |(_, rest)| rest) } else { tail };
    tail.trim().to_string()
}

/// `view_in` on the system of the admin's conversation, else their own (`systems::for_actor`).
pub fn view(app: &crate::Shared, user: &AdminUser) -> Value {
    let own = crate::systems::for_actor(app, &user.actor(), None).unwrap_or_else(|_| app.site());
    view_in(&Office { app: app.clone(), sys: chat::system_of(app, &user.token_hash, &own) }, user)
}

/// The chat as a page of system `app.sys` shows it: its cards are of the conversation's own system
/// (`chat::system_of`), which a `switch_system` may have made another than the page's.
pub fn view_in(shown: &Office, user: &AdminUser) -> Value {
    let app = &Office { app: shown.app.clone(), sys: chat::system_of(&shown.app, &user.token_hash, &shown.sys) };
    let c = app.chat.get(&user.token_hash);
    let (order, always, marks) = {
        let conn = app.sys.conn();
        let ids: Vec<i64> = c.changes.iter().filter_map(|ch| ch.hand).collect();
        let marks = crate::hand::marks(&conn, &ids).unwrap_or_default();
        let order = changes::pending_order(&conn).unwrap_or_default();
        // An admin with surfaces of their own is counted, and numbered, among what is theirs.
        let order = match crate::reach::Reach::of(&conn, &user.actor()) {
            Some(reach) => order.into_iter().filter(|t| reach.named(&conn, t)).collect(),
            None => order,
        };
        (order, user.actor().can(crate::auth::Scope::Publish) && chat::publishes_directly(&app.ledger().read(), user.id), marks)
    };
    let turns = turns(app, &c, &order, &marks);
    let current = c.turns.last();
    let steps_now = current.map_or(0, |t| c.steps.len().saturating_sub(t.steps));
    // What it is doing now, in two parts: the kind of work (`phase`: the box turns that into a word that changes
    // as the work goes on) and, for a step, the step itself.
    let (phase, label) = match c.steps.last() {
        _ if !c.streaming.is_empty() => ("reply", String::new()),
        Some(s) if steps_now > 0 => (
            match s.kind {
                chat::StepKind::Write => "write",
                chat::StepKind::Check => "check",
                chat::StepKind::Ask => "ask",
                chat::StepKind::Read => "read",
            },
            s.label.clone(),
        ),
        _ => ("think", String::new()),
    };
    let last_changes: Vec<&Value> = turns.last().and_then(|t| t["changes"].as_array()).into_iter().flatten().collect();
    let mut places: Vec<String> = vec![];
    for ch in &last_changes {
        let place = ch["crumb"].as_array().and_then(|c| c.last()).and_then(Value::as_str).unwrap_or_default().to_string();
        if !place.is_empty() && !places.contains(&place) {
            places.push(place);
        }
    }
    let lang = crate::i18n::Lang::of_prefs(&user.prefs);
    let t = |s: &str| crate::i18n::tr(lang, s).into_owned();
    let places: Vec<String> = places.iter().take(3).map(|p| t(p)).collect();
    json!({
        "id": format!("{}-{}", c.id, c.revision),
        "system": app.sys.name,
        "running": c.running,
        "stopped": c.stopped,
        "error": c.error.as_deref().map(t),
        "model": app.model().is_some(),
        "plan": app.model().is_some_and(|m| m.on_chatgpt_plan()),
        "builder": user.role == "builder" && user.whole(),
        "lang": lang.code(),
        "turns": turns,
        "tasks": c.tasks,
        "approval": c.approval,
        // The admin's account publishes directly (Settings), and what holds a direct publish back in this conversation.
        "always": always,
        "outside": c.outside,
        // What one message may carry, for the page to say before anything is sent.
        "limits": { "files": crate::attach::MAX_FILES, "file": crate::attach::MAX_FILE_BYTES, "total": crate::attach::MAX_MESSAGE_BYTES },
        "status": { "phase": phase, "word": t(PHASE_WORDS.iter().find(|(p, _)| *p == phase).map_or("思考中", |(_, w)| w)), "label": t(&label), "step": steps_now },
        "pending": order.len(),
        "summary": { "changes": last_changes.len(), "places": places.join(if lang == crate::i18n::Lang::En { ", " } else { "、" }) },
    })
}

/// The chat log as HTML, the part `admin.js` swaps in when the conversation moves.
fn log_html(view: &Value) -> String {
    crate::render::admin_page("chat_log.html", json!({ "chat": view, "lang": view["lang"] })).unwrap_or_else(|e| e)
}

// ---- the workbench page ----

/// The preview path asked for: a site path, never another origin or the admin.
fn preview_path(p: &str) -> String {
    // An address in Chinese (a record's, made from its title) arrives decoded: it goes on as a browser writes it,
    // so that nothing but the characters below is ever put into the page.
    let long = p.len() > 200;
    let p: String = p.bytes().map(|b| if b.is_ascii() { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
    let ok = p.starts_with('/') && !p.starts_with("//") && !p.starts_with("/admin") && !long && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-._~%".contains(&b));
    if ok { p } else { "/".into() }
}

/// Pages a site file serves, for the address bar's suggestions.
fn routes(app: &Office) -> Vec<String> {
    let conn = app.sys.conn();
    let Ok(mut st) = conn.prepare("SELECT path FROM site_files WHERE path LIKE '%.html' AND (published IS NOT NULL OR draft IS NOT NULL) ORDER BY path") else { return vec![] };
    let paths: Vec<String> = st.query_map([], |r| r.get(0)).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default();
    let mut out: Vec<String> = paths.iter().filter_map(|p| page_of(p)).collect();
    // Only system `site` answers `/`.
    if app.sys.name == crate::systems::SITE && !out.iter().any(|p| p == "/") {
        out.insert(0, "/".into());
    }
    out
}

pub async fn home(app: Office, Extension(user): Extension<AdminUser>, Extension(addr): Extension<Address>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let get = |k: &str| q.iter().rev().find(|(key, _)| key == k).map_or("", |(_, v)| v.as_str()).to_string();
    // What was changed is no longer marked on the page (the owner took the switch out): the list of changes and
    // the publish review say it.
    let (p, w, v, marks) = (preview_path(&get("p")), get("w"), get("v"), false);
    let width = if matches!(w.as_str(), "tablet" | "mobile") { w } else { "desktop".into() };
    let version = if matches!(v.as_str(), "live" | "split") { v } else { "draft".into() };
    let published = get("published") == "1";
    // Only a record's number: a link must not be able to put words of its own before the assistant.
    let chat_ctx = Some(get("ctx")).filter(|c| c.strip_prefix("record:").is_some_and(|n| !n.is_empty() && n.len() <= 18 && n.bytes().all(|b| b.is_ascii_digit()))).unwrap_or_else(|| format!("page:{p}"));
    content::blocking(move || {
        // An admin with surfaces of their own is shown a page of theirs: asked for another, or for none, they get
        // their first surface's.
        let reach = crate::reach::Reach::of(&app.sys.read(), &user.actor());
        let p = match &reach {
            Some(reach) if p == "/" && !reach.page(&p) => reach.first_page(),
            _ => p,
        };
        // A system other than `site` has no page at `/`: it opens on its first 端, or says it has none yet.
        let first = (app.sys.name != crate::systems::SITE && p == "/").then(|| crate::ends::load(&app.sys.read(), true).into_iter().next().map(|e| format!("/{}/", e.name)));
        let (p, no_end) = match first {
            Some(Some(at)) => (at, false),
            Some(None) => (p, true),
            None => (p, false),
        };
        let chat_ctx = if chat_ctx.starts_with("page:") { format!("page:{p}") } else { chat_ctx };
        let link = |w: &str, v: &str, m: bool| format!("/admin?p={p}&w={w}&v={v}&marks={}", if m { 1 } else { 0 });
        // Drafts come from the admin's own preview entry; live is the live site itself (on its own origin in separate).
        let token = super::session::issue_preview(&app.ledger().conn(), &user.token_hash, &app.sys.name).map_err(content::internal)?;
        let preview_base = format!("/_hc/preview/{token}");
        // Whom the draft preview is seen as: the stand-in with every role, or one of the system's people (of the
        // admin's own surfaces). Offered only where there are roles or people.
        let seen_as = {
            let conn = app.sys.read();
            let picked = super::session::preview_as(&app.ledger().read(), &token, &app.sys.name);
            let people: Vec<serde_json::Value> = crate::members::list(&conn, Some("active"), None, 200, 0, None)
                .map(|l| l["items"].as_array().cloned().unwrap_or_default())
                .unwrap_or_default()
                .into_iter()
                .filter(|m| reach.as_ref().is_none_or(|r| r.end(m["end"].as_str().unwrap_or_default())))
                .map(|m| {
                    let name = m["name"].as_str().filter(|n| !n.is_empty()).or(m["email"].as_str()).unwrap_or_default().to_string();
                    json!({ "id": m["id"], "name": name, "tags": crate::members::tags_of(&m["data"]).join("、"), "on": picked.as_deref() == Some(m["id"].to_string().as_str()) })
                })
                .collect();
            let roles: Vec<serde_json::Value> = super::site::roles(&conn).into_iter()
                .map(|t| { let on = picked.as_deref() == Some(format!("tag:{t}").as_str()); json!({ "tag": t, "on": on }) })
                .collect();
            let on = people.iter().find(|m| m["on"] == true).map(|m| m["name"].clone())
                .or_else(|| roles.iter().find(|r| r["on"] == true).map(|r| r["tag"].clone()));
            // Signed out is offered wherever there is a sign-in to see, even before the system has people.
            let out = picked.as_deref() == Some(super::site::OUT);
            (!roles.is_empty() || !people.is_empty() || crate::members::login_enabled(&conn, true)).then(|| json!({ "people": people, "roles": roles, "name": on, "out": out }))
        };
        // Only a checked origin goes into the page unescaped.
        let live_base = if addr.admin.is_some() { super::address::normalize(&app.origin).unwrap_or_default() } else { String::new() };
        let ctx = json!({
            "workbench": true,
            "seen_as": seen_as,
            "no_end": no_end,
            "path": p,
            "home": p == "/",
            "preview_base": preview_base,
            "live_base": live_base,
            "draft_src": format!("{preview_base}{p}"),
            "live_src": format!("{live_base}{p}"),
            "width": width,
            "version": version,
            "marks": marks,
            "routes": routes(&app).into_iter().filter(|page| reach.as_ref().is_none_or(|r| r.page(page))).collect::<Vec<_>>(),
            "theirs": reach.as_ref().is_none_or(|r| r.address(&app.sys.read(), &p)),
            // The kinds of content that have a page for each record: one is made from the preview and written on
            // its own page (`canvas::new_record`).
            // Writing content is an editor's work too; the canvas is not for an admin with surfaces of their own.
            "creatable": if reach.is_none() && user.actor().can(crate::auth::Scope::Write) {
                crate::routes::routable(&app.sys.read(), crate::site::Mode::Preview).into_iter().map(|(def, _)| json!({ "name": def.name, "title": def.title })).collect()
            } else {
                vec![]
            },
            "published": published,
            // What the canvas offers for an element's type and fill.
            "fonts": crate::canvas::FONTS.iter().zip(crate::canvas::FONT_NAMES).map(|(value, name)| json!({ "value": value, "name": name })).collect::<Vec<_>>(),
            "gradients": crate::canvas::GRADIENTS,
            // Hand edits are to pages, which an admin with surfaces of their own does not change.
            "hand": if reach.is_some() { 0 } else { crate::hand::count(&app.sys.conn()).unwrap_or(0) },
            "chat_ctx": chat_ctx,
            "q": { "marks": if marks { "1" } else { "0" } },
            // Links that change one setting of the view and keep the rest.
            "links": {
                "desktop": link("desktop", &version, marks), "tablet": link("tablet", &version, marks), "mobile": link("mobile", &version, marks),
                "draft": link(&width, "draft", marks), "live": link(&width, "live", marks), "split": link(&width, "split", marks),
                "marks": link(&width, &version, !marks), "reload": link(&width, &version, marks),
            },
        });
        let mut ctx = content::shell(&app, &user, "web", ctx);
        // Which surface the preview is in: the one whose folder the path is under, else the site.
        if let Some(ends) = ctx["nav"]["ends"].as_array_mut() {
            let inside = ends.iter().position(|e| e["name"].as_str().is_some_and(|n| !n.is_empty() && p.trim_start_matches('/').split('/').next() == Some(n)));
            // (An admin whose surfaces are all gone is shown none.)
            if let Some(end) = ends.get_mut(inside.unwrap_or(0)) {
                end["here"] = json!(true);
            }
        }
        Ok(Out::Page(StatusCode::OK, "home.html", ctx))
    })
    .await
}

// ---- posts ----

/// `admin.js` posts with this header and gets 204 or a plain error instead of a page.
fn from_script(headers: &HeaderMap) -> bool {
    headers.get("x-hc-fetch").is_some_and(|v| v == "1")
}

fn done(addr: &Address, headers: &HeaderMap) -> Response {
    if from_script(headers) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        Redirect::to(&back_to(&addr.here, headers)).into_response()
    }
}

pub async fn post(app: Office, Extension(user): Extension<AdminUser>, Extension(addr): Extension<Address>, req: Request) -> Response {
    let headers = req.headers().clone();
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    let ctx = Some(posted.one("ctx").trim().to_string()).filter(|c| !c.is_empty());
    let text = posted.one("text").to_string();
    let attachments = posted.files.into_iter().filter(|(input, _, _)| input == "files").map(|(_, filename, bytes)| Attachment { filename, bytes }).collect();
    // Reading what was attached (a long PDF, a large sheet) takes a moment: not on the threads that answer requests.
    let (a, u) = (app.clone(), user.clone());
    let started = tokio::task::spawn_blocking(move || chat::start_in(a.app.clone(), &a.sys, &u, text, attachments, ctx)).await.unwrap_or_else(|e| Err(e.to_string()));
    match started {
        Ok(()) => done(&addr, &headers),
        Err(e) => (StatusCode::BAD_REQUEST, crate::i18n::tr(crate::i18n::Lang::of_prefs(&user.prefs), &e).into_owned()).into_response(),
    }
}

/// How long a browser may keep a picture of the chat: it is named by its content, so it never changes. Private:
/// what an admin showed the assistant is for that admin's browser, not for a cache others share.
const PICTURE_CACHE: &str = "private, max-age=31536000, immutable";

/// `GET /admin/chat/picture/<name>`: a picture attached in this admin's own conversation, for its log: small with
/// `?small=1`, else as the media library keeps it. Any other name, another admin's picture included, is not found.
pub async fn picture(app: Office, Extension(user): Extension<AdminUser>, axum::extract::Path(name): axum::extract::Path<String>, Query(q): Query<Vec<(String, String)>>) -> Response {
    if !app.chat.has_picture(&user.token_hash, &name) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let small = q.iter().any(|(k, _)| k == "small");
    // Kept among the uploads of the system the conversation is about.
    let sys = chat::system_of(&app, &user.token_hash, &app.sys);
    let found = tokio::task::spawn_blocking(move || if small { crate::media::thumb(&sys, &name, crate::media::WIDTHS[0]) } else { crate::media::read(&sys, &name) }).await.ok().flatten();
    match found {
        Some((bytes, kind)) => ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, PICTURE_CACHE)], bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn new(app: Office, Extension(user): Extension<AdminUser>, Extension(addr): Extension<Address>, req: Request) -> Response {
    let headers = req.headers().clone();
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    chat::reset(&app.app, &user.token_hash);
    done(&addr, &headers)
}

pub async fn stop(app: Office, Extension(user): Extension<AdminUser>, Extension(addr): Extension<Address>, req: Request) -> Response {
    let headers = req.headers().clone();
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    chat::stop(&app.app, &user.token_hash);
    done(&addr, &headers)
}

// ---- consent ----

/// The conversation a request came from, when it is this admin's own (`chat:<their session>`).
fn mine(user: &AdminUser, r: &crate::requests::Request) -> bool {
    r.origin == format!("chat:{}", user.token_hash)
}

/// `POST /admin/requests/<id>/approve`: the admin says yes, and publishes the request as themselves. With `keep=1`
/// ("Yes, and publish directly for the rest of this conversation") their conversation gets a standing approval. The conversation it came from, if it
/// is theirs, is told.
pub async fn approve(app: Office, Extension(user): Extension<AdminUser>, Extension(addr): Extension<Address>, axum::extract::Path(id): axum::extract::Path<i64>, req: Request) -> Response {
    let headers = req.headers().clone();
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    let (a, actor) = (app.clone(), user.actor());
    let done_ = tokio::task::spawn_blocking(move || {
        let conn = a.sys.conn();
        let asked = crate::requests::get(&conn, id)?;
        crate::requests::approve(&conn, &a.ledger().read(), &actor, id).map(|release| (asked, release))
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    match done_ {
        Ok((asked, release)) => {
            if asked.as_ref().is_some_and(|r| mine(&user, r)) {
                chat::notice(&app.app, &user.token_hash, format!("（管理员同意了发布申请 #{id}，已经上线：第 {} 次发布。）", release.id));
                if posted.one("keep") == "1" {
                    chat::approve_conversation(&app.app, &user.token_hash);
                }
            }
            done(&addr, &headers)
        }
        Err(e) => (StatusCode::CONFLICT, e).into_response(),
    }
}

/// `POST /admin/chat/people/<card>/yes` or `/no`: the admin decides on something the assistant asked to do to one of
/// a system's people (`chat::Card::People`). On yes the call the card holds is made now, by the tool layer, as
/// this admin and with their rights, in the system the card names; the card and the assistant are told what came
/// of it.
pub async fn people(app: Office, Extension(user): Extension<AdminUser>, Extension(addr): Extension<Address>, axum::extract::Path((card, answer)): axum::extract::Path<(String, String)>, req: Request) -> Response {
    let headers = req.headers().clone();
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    let yes = match answer.as_str() {
        "yes" => true,
        "no" => false,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let (a, actor, token) = (app.app.clone(), user.actor(), user.token_hash.clone());
    let decided = tokio::task::spawn_blocking(move || {
        chat::decide_people(&a, &token, &card, yes, |system, tool, mut args| {
            // The call as the assistant wrote it, in the system the conversation was in then.
            if let Some(o) = args.as_object_mut() {
                o.remove("approval");
                o.insert("system".into(), json!(system));
            }
            crate::tools::call(&a, &actor, tool, args)
        })
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    match decided {
        Ok(()) => done(&addr, &headers),
        Err(e) => (StatusCode::CONFLICT, e).into_response(),
    }
}

/// `POST /admin/requests/<id>/decline`: the admin says no. The drafts stay.
pub async fn decline(app: Office, Extension(user): Extension<AdminUser>, Extension(addr): Extension<Address>, axum::extract::Path(id): axum::extract::Path<i64>, req: Request) -> Response {
    let headers = req.headers().clone();
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    let (a, actor) = (app.clone(), user.actor());
    let done_ = tokio::task::spawn_blocking(move || {
        let conn = a.sys.conn();
        let asked = crate::requests::get(&conn, id)?;
        crate::requests::decline(&conn, &actor, id).map(|_| asked)
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    match done_ {
        Ok(asked) => {
            if asked.as_ref().is_some_and(|r| mine(&user, r)) {
                chat::notice(&app.app, &user.token_hash, format!("（管理员没有同意发布申请 #{id}，改动还是草稿。）"));
            }
            done(&addr, &headers)
        }
        Err(e) => (StatusCode::CONFLICT, e).into_response(),
    }
}

/// `POST /admin/chat/approval/revoke`: the conversation's standing approval is taken back.
pub async fn revoke(app: Office, Extension(user): Extension<AdminUser>, Extension(addr): Extension<Address>, req: Request) -> Response {
    let headers = req.headers().clone();
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    chat::revoke_approval(&app.app, &user.token_hash);
    done(&addr, &headers)
}

/// `POST /admin/chat/undo/<release>`: the admin takes back a publish the assistant made directly in their
/// conversation. What that release changed goes back to what it was before and is published as the admin, with
/// their rights; what was changed again since is left as it is and named on the card. If that cannot be published,
/// nothing is taken back.
pub async fn undo(app: Office, Extension(user): Extension<AdminUser>, Extension(addr): Extension<Address>, axum::extract::Path(release): axum::extract::Path<i64>, req: Request) -> Response {
    let headers = req.headers().clone();
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    if !chat::published_here(&app.app, &user.token_hash, release) {
        return (StatusCode::CONFLICT, "这次对话里没有这次直接发布，或者它已经撤回过了。").into_response();
    }
    // The publish was made in the system the conversation is about.
    let (a, sys, actor) = (app.clone(), chat::system_of(&app, &user.token_hash, &app.sys), user.actor());
    let done_ = tokio::task::spawn_blocking(move || {
        let conn = sys.conn();
        let (back, left) = changes::undo(&conn, &actor, release, &format!("撤回第 {release} 次发布"))?;
        if back.is_empty() {
            return Err("这次发布的东西之后都又改过了，没有可以撤回的：可以到“发布记录”里一样一样恢复。".to_string());
        }
        let list = back.iter().map(|t| Target::parse(t)).collect::<Result<Vec<_>, _>>()?;
        if let Err(e) = changes::publish(&conn, &a.ledger().read(), &actor, Some(&list), &format!("撤回第 {release} 次发布")) {
            // Nothing half done: the drafts put back are dropped again.
            for t in &list {
                let _ = changes::discard(&conn, t);
            }
            return Err(format!("没有撤回：{e}"));
        }
        Ok(changes::describe(&conn, &left))
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    match done_ {
        Ok(left) => {
            chat::notice(&app.app, &user.token_hash, format!("（管理员撤回了第 {release} 次发布：线上回到了那次发布之前的样子。）"));
            chat::undone(&app.app, &user.token_hash, release, left);
            done(&addr, &headers)
        }
        Err(e) => (StatusCode::CONFLICT, e).into_response(),
    }
}

// ---- the event stream ----

/// `"<conversation id>-<revision>"` as sent in an event's `id:`.
fn parse_seen(s: &str) -> Option<(u64, u64)> {
    let (a, b) = s.trim().split_once('-')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// Server-sent events: one held-open stream per tab while a turn runs. It sends the conversation view at once
/// (unless the browser already has this revision) and again every time it changes, so streamed text arrives as
/// it is written. `since` (or `Last-Event-ID` after a reconnect) is the revision the browser has.
pub async fn events(app: Office, Extension(user): Extension<AdminUser>, headers: HeaderMap, Query(q): Query<Vec<(String, String)>>) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    let get = |k: &str| q.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    let seen = headers.get("last-event-id").and_then(|v| v.to_str().ok()).or_else(|| get("since")).and_then(parse_seen);
    let state = (app, user, seen);
    let stream = futures_util::stream::unfold(state, |(app, user, seen)| async move {
        loop {
            if let Some(seen) = seen {
                app.chat.wait_change(&user.token_hash, seen, Duration::from_secs(LONGEST_WAIT)).await;
            }
            let (id, rev, _) = app.chat.version(&user.token_hash);
            if seen == Some((id, rev)) {
                continue; // nothing new yet: keep waiting (the keep-alive comment holds the line open)
            }
            let (a, u) = (app.clone(), user.clone());
            let mut view = tokio::task::spawn_blocking(move || view_in(&a, &u)).await.unwrap_or(Value::Null);
            view["html"] = json!(log_html(&view));
            view["turns"] = Value::Null;
            let event = Event::default().id(view["id"].as_str().unwrap_or_default()).retry(Duration::from_millis(RETRY_MS as u64)).data(view.to_string());
            // A model streams a few characters at a time, and each event carries the conversation whole: the
            // pieces that arrive within a tenth of a second go out together with the next one.
            tokio::time::sleep(Duration::from_millis(100)).await;
            return Some((Ok::<_, std::convert::Infallible>(event), (app, user, Some((id, rev)))));
        }
    });
    let mut resp = Sse::new(stream).keep_alive(KeepAlive::default()).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    // nginx buffers proxied responses by default, which would hold streamed text back.
    resp.headers_mut().insert("x-accel-buffering", axum::http::HeaderValue::from_static("no"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_files_map_to_pages_and_preview_paths_stay_on_the_site() {
        assert_eq!(page_of("index.html").as_deref(), Some("/"));
        assert_eq!(page_of("news/index.html").as_deref(), Some("/news/"));
        assert_eq!(page_of("about.html").as_deref(), Some("/about"));
        assert_eq!(page_of("style.css"), None);
        assert_eq!(page_of("404.html"), None);
        assert_eq!(page_of("shop/reindex.html").as_deref(), Some("/shop/reindex"));
        assert_eq!(preview_path("/news/你好"), "/news/%E4%BD%A0%E5%A5%BD");
        for bad in ["", "https://x.example/", "//x.example", "/admin/settings", "/a\"b", "/a b"] {
            assert_eq!(preview_path(bad), "/", "{bad}");
        }
        assert_eq!(preview_path("/news/2026-11?x"), "/");
        assert_eq!(preview_path("/news/a-b_c.html"), "/news/a-b_c.html");
        assert_eq!(parse_seen("3-17"), Some((3, 17)));
        assert_eq!(parse_seen("x"), None);
    }
}
