//! Settings: access (URLs and API keys), the chat model, skills, site notes, look, and accounts.
//! Keys, the accounts, the chat model and skills write system tables directly (the only admin writes
//! outside `tools::call`); they need an admin and CSRF. Site notes go through `set_site_notes`.
//!
//! The accounts are three roles, each managing the next (`manages`): the top admin appoints admins and editors,
//! an admin looks after the editors whose surfaces are within their own, an editor manages nobody. What belongs
//! to the whole environment (the model, keys, addresses, the upgrade) is for admins who have all of it; backup
//! and restore are the top admin's alone. An account with surfaces of its own is given its two personal rows,
//! an admin also the editors row, and no word of the rest.

use super::Office;
use super::admin::MARKS;
use super::content::{self, Out, Posted};
use super::session::{self, AdminUser};
use crate::auth::{self, Scope};
use crate::{chatgpt, llm, skills, App, Shared};
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Extension;
use crate::db::OptionalExtension;
use serde_json::{json, Value};

const NOTES_NOTE: &str = "后台修改站点说明";
const ENV_MODEL: &str = "对话用的模型由服务器的环境变量（LLM_PROVIDER、LLM_MODEL、LLM_API_KEY）设置，这里不能改：请改环境变量后重启。";
const NEW_URL_NEEDS_KEY: &str = "换了接口地址：请重新填一次密钥。保存过的密钥只会发给原来的地址。";
/// A skill zip upload: the 20 MB download cap plus room for the form.
pub const SKILL_BODY_LIMIT: usize = skills::MAX_DOWNLOAD + 1024 * 1024;
const LAST_BUILDER: &str = "至少要留一位管理员：请先添加另一位管理员，再删除这个账号。";
const TOP_ONLY: &str = "只有最高管理员可以添加管理员，和把一个账号改成管理员或编辑。你可以添加编辑。";
const TOP_OWN_PASSWORD: &str = "最高管理员的密码只能由他自己改。";
const ADMINS_ONLY: &str = "账号由管理员来管：编辑不能添加、重设或删除账号。";
const TOP_STAYS: &str = "最高管理员的账号不能删除：整个环境归它管理，别的管理员也由它任命。";
const TOP_HAS_ALL: &str = "最高管理员管理整个环境，不能只分给它几个端。";

/// The chat model section: the environment's setting (read-only) or what a builder saved, the services to pick
/// from, and the models a detect found. The key is never read into the page, only whether one is saved.
fn model_section(app: &Office, form: &ModelForm, builder: bool) -> Value {
    let provider = |p: llm::Provider| if p == llm::Provider::Anthropic { "Anthropic" } else { "兼容 OpenAI 的接口" };
    if let Some(env) = app.env_model.get() {
        return json!({ "env": { "provider": provider(env.provider), "model": env.model, "base_url": env.base_url, "key_set": env.api_key.is_some() } });
    }
    let saved = llm::load_saved(&app.ledger().read()).ok().flatten();
    let preset = form.preset.clone().or_else(|| saved.as_ref().map(|(p, _)| p.clone())).unwrap_or_else(|| "anthropic".into());
    let base_url = form.base_url.clone().unwrap_or_else(|| saved.as_ref().filter(|(p, _)| *p == preset).map(|(_, s)| s.base_url.clone()).unwrap_or_default());
    let model = saved.as_ref().map(|(_, s)| s.model.clone()).unwrap_or_default();
    let chosen = form.models.as_ref().and_then(|m| llm::default_model(llm::preset(&preset).map_or(llm::Provider::OpenAi, |p| p.provider), m));
    json!({
        "presets": llm::PRESETS.iter().map(|p| json!({ "id": p.id, "name": p.name, "base_url": p.base_url, "on": p.id == preset })).collect::<Vec<_>>(),
        "preset": preset,
        "base_url": base_url,
        "model": model,
        "key_set": saved.as_ref().is_some_and(|(_, s)| s.api_key.is_some()),
        "saved": saved.is_some(),
        "chatgpt": chatgpt_section(app, builder),
        "models": form.models.as_ref().map(|list| list.iter().map(|m| json!({ "id": m.id, "name": m.name,
            "on": chosen.as_deref() == Some(m.id.as_str()) || (chosen.is_none() && m.id == model) })).collect::<Vec<_>>()),
    })
}

/// Where a ChatGPT sign-in comes back to by itself: this server, when the browser reaches it on this computer
/// (the callback is always `127.0.0.1`, on whichever computer the browser runs).
// ponytail: decided by the address the server was started with. A local server whose admin lives on another
// address of its own still comes back here, signed in, and shows the sign-in page first.
fn chatgpt_returns_here(app: &Office) -> Option<String> {
    let origin = reqwest::Url::parse(&app.origin).ok()?;
    let local = origin.scheme() == "http" && matches!(origin.host_str()?, "127.0.0.1" | "localhost");
    local.then(|| format!("http://127.0.0.1:{}{}", origin.port_or_known_default().unwrap_or(80), chatgpt::CALLBACK))
}

/// The ChatGPT sign-in as the model section shows it: who is signed in, or the link that starts one. The link is
/// the same one for as long as its attempt is young, so the page can be opened again while the person is away.
fn chatgpt_section(app: &Office, builder: bool) -> Value {
    let login = chatgpt::load(&app.data_dir);
    let here = chatgpt_returns_here(app);
    let url = (builder && !login.signed_in() && app.env_model.get().is_none())
        .then(|| {
            let mut attempt = app.chatgpt.lock().unwrap_or_else(|e| e.into_inner());
            if !attempt.pending.as_ref().is_some_and(chatgpt::Pending::fresh) {
                attempt.pending = chatgpt::start(&app.data_dir, here.clone().unwrap_or_else(|| chatgpt::ELSEWHERE.into())).ok();
            }
            attempt.pending.as_ref().map(|p| p.url.clone())
        })
        .flatten();
    json!({
        "signed_in": login.signed_in(),
        "email": login.email,
        // Signed out of an account this installation is still registered with: the next sign-in returns to it.
        "known": !login.signed_in() && login.client_id.is_some(),
        "url": url,
        "returns_here": here.is_some(),
        "usage_url": chatgpt::USAGE_URL,
    })
}

/// What a model form posted, for showing the page again with the admin's choice (never the key).
#[derive(Default)]
struct ModelForm {
    preset: Option<String>,
    base_url: Option<String>,
    models: Option<Vec<llm::ModelInfo>>,
}

fn skill_list(app: &Office) -> Vec<Value> {
    skills::list(&app.ledger().read())
        .unwrap_or_default()
        .into_iter()
        .map(|s| json!({ "name": s.name, "description": s.description, "source": s.source, "enabled": s.enabled,
            "installed": s.installed_at.chars().take(10).collect::<String>(), "files": s.files }))
        .collect()
}

/// The admin's own default chat size (the Appearance choice), not this session's.
fn chat_default(app: &Office, user: &AdminUser) -> String {
    app.ledger()
        .read()
        .query_row("SELECT json_extract(prefs, '$.chat') FROM admins WHERE id = ?1", [user.id], |r| r.get::<_, Option<String>>(0))
        .ok()
        .flatten()
        .filter(|c| c == "floating")
        .unwrap_or_else(|| "docked".into())
}

fn scope_label(s: Scope) -> &'static str {
    match s {
        Scope::Read => "读",
        Scope::Write => "写",
        Scope::Structure => "改结构",
        Scope::Publish => "发布",
    }
}

/// What an account may do, as its own row says it.
fn role_label(user: &AdminUser) -> &'static str {
    match (user.top, user.role.as_str(), user.whole()) {
        (true, ..) => "最高管理员，什么都可以做",
        (_, "builder", true) => "管理员，可以改页面、结构和内容",
        (_, "builder", false) => "管理员，管理分给你的端：可以改页面、结构和内容",
        (_, _, true) => "编辑，可以改内容和发布",
        (_, _, false) => "编辑，管理分给你的端：可以改内容和发布",
    }
}

/// An account as its row has it.
struct Account {
    id: i64,
    email: String,
    role: String,
    top: bool,
    ends: Option<Vec<String>>,
}

impl Account {
    fn read(r: &crate::db::Row) -> crate::db::Result<Account> {
        Ok(Account { id: r.get(0)?, email: r.get(1)?, role: r.get(2)?, top: r.get(3)?, ends: crate::reach::parse(r.get(4)?) })
    }

    fn by_id(ledger: &crate::db::Connection, id: i64) -> Result<Option<Account>, Out> {
        ledger.query_row("SELECT id, email, role, top, ends FROM admins WHERE id = ?1", [id], Account::read).optional().map_err(db)
    }
}

/// Whether surfaces (`None`: the whole environment) lie within what `user` has themselves.
fn within(user: &AdminUser, ends: &Option<Vec<String>>) -> bool {
    match (&user.ends, ends) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(mine), Some(theirs)) => theirs.iter().all(|e| mine.contains(e)),
    }
}

/// One layer manages the next. The top admin manages every other account. An admin manages the editors whose
/// reach does not go beyond their own: an editor with the whole environment, or with a surface the admin lacks,
/// is the top admin's. Admins do not manage each other, an editor manages nobody, and nobody manages themselves
/// or the top account here.
fn manages(user: &AdminUser, a: &Account) -> bool {
    a.id != user.id && !a.top && (user.top || (user.role == "builder" && a.role == "editor" && within(user, &a.ends)))
}

/// Account `id` when it is `user`'s to manage. Any other, the top account and an admin's fellow admins among
/// them, is answered exactly as one that does not exist: asking by number tells nothing of who is there.
fn managed(ledger: &crate::db::Connection, user: &AdminUser, id: i64) -> Result<Result<Account, String>, Out> {
    Ok(Account::by_id(ledger, id)?.filter(|a| manages(user, a)).ok_or_else(|| format!("账号 {id} 不存在：请刷新页面。")))
}

/// The accounts row of the page, for an admin: the accounts they see (the top admin all of them, an admin the
/// editors they manage) and the surfaces they may give.
fn accounts_section(app: &Office, user: &AdminUser) -> Result<(Vec<Value>, Vec<Value>), Out> {
    let all = surfaces(&app.sys.read());
    let ledger = app.ledger().read();
    let mut stmt = ledger.prepare("SELECT id, email, role, top, ends FROM admins ORDER BY id").map_err(db)?;
    let rows: Vec<Account> = stmt.query_map([], Account::read).map_err(db)?.collect::<crate::db::Result<_>>().map_err(db)?;
    let listed = rows
        .into_iter()
        .filter(|a| user.top || manages(user, a))
        .map(|a| {
            // Each surface by its title; one that is no surface any more by the name it was given under.
            let manages = a.ends.as_ref().map(|names| {
                let title = |n: &String| all.iter().find(|s| s["name"] == **n).map_or(json!(n), |s| s["title"].clone());
                names.iter().map(|n| json!({ "name": n, "title": title(n) })).collect::<Vec<_>>()
            });
            json!({ "id": a.id, "email": a.email, "role": if a.role == "builder" { "管理员" } else { "编辑" }, "editor": a.role != "builder", "me": a.id == user.id,
                "top": a.top, "ends": a.ends, "manages": manages })
        })
        .collect();
    // Only surfaces they have themselves are theirs to give.
    let mine = all.into_iter().filter(|s| user.ends.as_ref().is_none_or(|m| m.iter().any(|e| s["name"] == e.as_str()))).collect();
    Ok((listed, mine))
}

/// Every surface there is, drafted or live, as the admins' forms offer them: the site itself first, its name
/// empty (the page calls it 网站).
fn surfaces(conn: &crate::db::Connection) -> Vec<Value> {
    let mut all = crate::ends::load(conn, true);
    for e in crate::ends::load(conn, false) {
        if !all.iter().any(|a| a.name == e.name) {
            all.push(e);
        }
    }
    std::iter::once(json!({ "name": "", "title": "" })).chain(all.into_iter().map(|e| json!({ "name": e.name, "title": e.title }))).collect()
}

/// What an accounts form chose: `None` for the whole environment, or the surfaces ticked. Only surfaces there are
/// can be given, and at least one: an account with none would open the back office onto nothing. Whoever gives
/// gives only what they have: one with surfaces of their own cannot give the whole environment, and a surface
/// they lack is answered as one that is not there.
fn chosen(conn: &crate::db::Connection, user: &AdminUser, posted: &Posted) -> Result<Option<Vec<String>>, String> {
    match posted.one("reach") {
        "whole" if user.whole() => Ok(None),
        "whole" => Err("你管理的是其中几个端，不能把整个环境分给别人：请勾选你管理的端。".into()),
        "ends" => {
            let mut picked = posted.fields.get("end").cloned().unwrap_or_default();
            picked.sort();
            picked.dedup();
            let known: Vec<Value> = surfaces(conn).into_iter().filter(|k| within(user, &Some(vec![k["name"].as_str().unwrap_or_default().to_string()]))).collect();
            if let Some(name) = picked.iter().find(|p| !known.iter().any(|k| k["name"] == **p)) {
                return Err(format!("没有“{name}”这个端：请刷新页面再选。"));
            }
            if picked.is_empty() {
                return Err("请至少勾选一个端。".into());
            }
            Ok(Some(picked))
        }
        _ => Err("请选“整个环境”，或者选“只管理选中的端”再勾选。".into()),
    }
}

fn db(e: crate::db::Error) -> Out {
    content::internal(format!("读取数据库失败：{e}"))
}

/// Things the page shows besides what it always reads.
#[derive(Default)]
struct Extra {
    error: Option<String>,
    /// (name, key): a key just created, shown this once.
    new_key: Option<(String, String)>,
    /// (email, password): a password just set, shown this once.
    revealed: Option<(String, String)>,
    /// Site notes as typed into a refused form.
    notes: Option<String>,
    /// The model form as posted (a detect, or a refused save).
    model: ModelForm,
    /// The admin address as typed into a refused Address form.
    address: Option<String>,
    saved: String,
    /// The row to show open (`s-model`, …): the one a refused form came from.
    open: Option<&'static str>,
}

/// The row of the page a form belongs to, by where it posts.
fn row_of(path: &str) -> Option<&'static str> {
    let rest = path.strip_prefix("/admin/settings/")?;
    Some(match rest.split('/').next()? {
        "keys" => "s-access",
        "notes" => "s-notes",
        "name" => "s-name",
        "password" => "s-account",
        "admins" => "s-admins",
        "appearance" => "s-look",
        "model" => "s-model",
        "backup" | "restore" => "s-backup",
        "languages" => "s-langs",
        "web-search" => "s-web",
        "skills" => "s-skills",
        "address" => "s-address",
        "hooks" => "s-hooks",
        "channels" => "s-channels",
        "services" => "s-services",
        _ => return None,
    })
}

/// A page answer with its row open, when the answer does not already say which.
fn at_row(out: Result<Out, Out>, row: Option<&'static str>) -> Result<Out, Out> {
    let open = |o: Out| match o {
        Out::Page(status, name, mut ctx) if ctx["open"].is_null() => {
            ctx["open"] = json!(row);
            Out::Page(status, name, ctx)
        }
        other => other,
    };
    out.map(open).map_err(open)
}

fn settings_page(app: &Office, user: &AdminUser, extra: Extra) -> Result<Out, Out> {
    let nav = super::admin::nav(&app.sys, &app.sys.conn(), user, "settings", !crate::media::list(&app.sys).is_empty());
    let status = if extra.error.is_some() { StatusCode::BAD_REQUEST } else { StatusCode::OK };
    // What every account is given: its own look and its own account.
    let mut ctx = json!({
        "builder": false,
        "marks": MARKS.iter().map(|(k, label)| json!({ "key": k, "label": label, "on": nav["mark"] == *k })).collect::<Vec<_>>(),
        "chat_default": chat_default(app, user),
        "publish_direct": crate::chat::publishes_directly(&app.ledger().read(), user.id),
        "email": user.email,
        "role": role_label(user),
        "error": extra.error,
        "saved": extra.saved,
        "open": extra.open,
        // Backups with files beside the database exist only from the release that reads them.
        "disk_backups": !crate::blobs::rows_only(),
    });
    let builder = user.role == "builder";
    // An admin has the accounts they manage, whatever their own reach.
    if builder {
        let (admins, surfaces) = accounts_section(app, user)?;
        ctx["accounts"] = json!({ "top": user.top, "whole": user.whole() });
        ctx["admins"] = json!(admins);
        ctx["surfaces"] = json!(surfaces);
        ctx["revealed"] = json!(extra.revealed.map(|(email, password)| json!({ "email": email, "password": password })));
    }
    // An account with surfaces of its own is given nothing else: what the page is not given, it cannot show.
    if !user.whole() {
        return Ok(Out::Page(status, "settings.html", content::shell(app, user, "settings", ctx)));
    }
    let keys = {
        let ledger = app.ledger().read();
        let mut stmt = ledger.prepare("SELECT id, name, scopes, created_at, revoked FROM api_keys ORDER BY id DESC").map_err(db)?;
        let keys: Vec<Value> = stmt
            .query_map([], |r| {
                let scopes: Vec<Scope> = serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default();
                // Read is always included.
                let mut labels = vec![scope_label(Scope::Read)];
                labels.extend(scopes.into_iter().filter(|s| *s != Scope::Read).map(scope_label));
                let lang = crate::i18n::Lang::of_prefs(&user.prefs);
                let labels: Vec<_> = labels.into_iter().map(|l| crate::i18n::tr(lang, l)).collect();
                let sep = if lang == crate::i18n::Lang::En { ", " } else { "、" };
                Ok(json!({ "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "scopes": labels.join(sep),
                    "created": r.get::<_, String>(3)?.chars().take(10).collect::<String>(), "revoked": r.get::<_, bool>(4)? }))
            })
            .map_err(db)?
            .collect::<crate::db::Result<_>>()
            .map_err(db)?;
        keys
    };
    let notes = content::tool(app, user, "get_site_notes", json!({})).map_err(content::internal)?;
    let site = content::tool(app, user, "get_site_settings", json!({})).map_err(content::internal)?;
    let address = super::address::section(app, extra.address);
    let whole = json!({
        // Tools are the admin's, content is the site's (two different origins in separate mode).
        "mcp_url": format!("{}/mcp", address["admin"].as_str().unwrap_or(&app.origin)),
        "api_url": format!("{}/api/v1/content/", app.origin),
        "address": address,
        "keys": keys,
        "builder": builder,
        "top": user.top,
        "new_key": extra.new_key.map(|(name, key)| json!({ "name": name, "key": key })),
        "model": model_section(app, &extra.model, builder),
        "skills": skill_list(app),
        "notes": extra.notes.unwrap_or_else(|| notes["text"].as_str().unwrap_or_default().to_string()),
        "notes_status": notes["status"],
        "can_notes": user.actor().can(Scope::Structure),
        "notes_note": NOTES_NOTE,
        "web": web_section(app),
        "langs": langs_section(app),
        "site_name_draft": site["name"]["value"].as_str().unwrap_or_default(),
        "name_status": site["name"]["status"],
        // Where messages go is the builder's to see: an address is a way into someone's group.
        "hooks": if builder { crate::hooks::section(&app.sys) } else { Value::Null },
        // Which chat apps reach the assistant, and as whom.
        "channels": if builder { super::channels::section(app, user) } else { Value::Null },
        // As are the services functions may call: what they are and where, never their keys.
        "services": if builder { crate::services::section(&app.sys) } else { Value::Null },
        "database": if builder { database_section(app) } else { Value::Null },
    });
    if let (Some(all), Value::Object(more)) = (ctx.as_object_mut(), whole) {
        all.extend(more);
    }
    Ok(Out::Page(status, "settings.html", content::shell(app, user, "settings", ctx)))
}

/// The environment's database: SQLite, its file and its size.
fn database_section(app: &Office) -> Value {
    let conn = app.sys.conn();
    let file = conn.path().filter(|p| !p.is_empty());
    let size = file.and_then(|p| std::fs::metadata(p).ok()).map(|m| match m.len() {
        n if n < 1 << 20 => format!("{} KB", n.div_ceil(1024)),
        n => format!("{:.1} MB", n as f64 / f64::from(1 << 20)),
    });
    json!({ "engine": "SQLite", "place": file, "size": size })
}

fn refused(app: &Office, user: &AdminUser, error: String) -> Result<Out, Out> {
    settings_page(app, user, Extra { error: Some(error), ..Default::default() })
}

/// The Address form refused, with what was typed.
pub(super) fn address_refused(app: &Office, user: &AdminUser, error: String, typed: String) -> Result<Out, Out> {
    settings_page(app, user, Extra { error: Some(error), address: Some(typed), open: Some("s-address"), ..Default::default() })
}

/// The page after a switch, shown right here: the next request on this address may already be redirected.
pub(super) fn address_saved(app: &Office, user: &AdminUser) -> Result<Out, Out> {
    settings_page(app, user, Extra { saved: "address".into(), ..Default::default() })
}

/// A chat-app form refused: nothing typed is put back, a token least of all.
pub(super) fn channels_refused(app: &Office, user: &AdminUser, error: String) -> Result<Out, Out> {
    settings_page(app, user, Extra { error: Some(error), open: Some("s-channels"), ..Default::default() })
}

pub(super) fn subdomains_saved(app: &Office, user: &AdminUser) -> Result<Out, Out> {
    settings_page(app, user, Extra { saved: "subdomains".into(), ..Default::default() })
}

pub async fn page(app: Office, Extension(user): Extension<AdminUser>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let saved = q.into_iter().find(|(k, _)| k == "saved").map(|(_, v)| v).unwrap_or_default();
    // A ChatGPT sign-in that came back by itself and failed says why here, once.
    let error = if saved == "chatgpt-failed" && user.whole() { app.chatgpt.lock().unwrap_or_else(|e| e.into_inner()).failed.take() } else { None };
    content::blocking(move || settings_page(&app, &user, Extra { saved, open: error.as_ref().map(|_| "s-model"), error, ..Default::default() })).await
}

/// Reads and checks the form, then the role, then runs `f`. Every answer is `no-store`: some carry a secret.
async fn handle(app: Office, user: AdminUser, req: Request, builder_only: bool, f: impl FnOnce(&Office, &AdminUser, Posted) -> Result<Out, Out> + Send + 'static) -> Response {
    let row = row_of(req.uri().path());
    // Before the body is read: a restore may be a gigabyte, and an editor's is not held in memory to be refused.
    if builder_only && user.role != "builder" {
        return (StatusCode::FORBIDDEN, format!("“{}”是编辑：只有管理员可以改这项设置。", user.email)).into_response();
    }
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    let mut resp = content::blocking(move || at_row(f(&app, &user, posted), row)).await;
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

pub async fn create_key(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    handle(app, user, req, true, |app, user, posted| {
        let name = posted.one("name").trim().to_string();
        if name.is_empty() {
            return refused(app, user, "密钥名字不能为空：写一个能认出用途的名字，比如“我的 Claude Code”。".into());
        }
        if name.chars().count() > 60 {
            return refused(app, user, "密钥名字太长：最多 60 个字符。".into());
        }
        let mut scopes = vec![Scope::Read];
        for s in posted.fields.get("scope").into_iter().flatten() {
            match Scope::parse(s) {
                Some(Scope::Read) => {}
                Some(scope) if !scopes.contains(&scope) => scopes.push(scope),
                Some(_) => {}
                None => return refused(app, user, format!("不认识的权限“{s}”：可选 write、structure、publish（read 总是包含）。")),
            }
        }
        let made = auth::create_key(&app.ledger().conn(), &name, &scopes);
        match made {
            Ok(key) => settings_page(app, user, Extra { new_key: Some((name, key)), ..Default::default() }),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

pub async fn revoke_key(app: Office, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, req: Request) -> Response {
    handle(app, user, req, true, move |app, user, posted| {
        if posted.one("confirm") != "1" {
            let name: String = app.ledger().read().query_row("SELECT name FROM api_keys WHERE id = ?1", [id], |r| r.get(0)).unwrap_or_else(|_| format!("密钥 {id}"));
            let ctx = json!({
                "heading": format!("吊销密钥“{name}”？"),
                "message": "吊销后，用这把密钥的 agent 和程序立刻失去访问，不能恢复；要再接入，得新建一把。",
                "action": format!("/admin/settings/keys/{id}/revoke"),
                "back": "/admin/settings",
                "button": "确认吊销",
            });
            return Ok(Out::Page(StatusCode::OK, "confirm.html", content::shell(app, user, "settings", ctx)));
        }
        // What it left waiting in each system goes with it: each system's writer first, then the ledger's
        // (`App::ledger`).
        let done = app.systems().iter().try_for_each(|sys| {
            let conn = sys.conn();
            auth::revoke_key(&app.ledger().conn(), &conn, id)
        });
        match done {
            Ok(()) => Ok(Out::Go("/admin/settings".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

pub async fn save_notes(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    handle(app, user, req, false, |app, user, posted| {
        let text = posted.one("text").replace("\r\n", "\n");
        match content::tool(app, user, "set_site_notes", json!({ "text": text, "note": posted.note(NOTES_NOTE) })) {
            Ok(_) => Ok(Out::Go("/admin/settings?saved=notes".into())),
            Err(e) => settings_page(app, user, Extra { error: Some(e), notes: Some(text), ..Default::default() }),
        }
    })
    .await
}

pub async fn save_name(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    handle(app, user, req, false, |app, user, posted| {
        let name = posted.one("name").trim().to_string();
        match content::tool(app, user, "set_site_settings", json!({ "name": name, "note": "后台修改站点名称" })) {
            Ok(_) => Ok(Out::Go("/admin/settings?saved=name".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

pub async fn change_password(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    handle(app, user, req, false, |app, user, posted| {
        let done = {
            let ledger = app.ledger().conn();
            // What the account's other sessions and its chat apps were in the middle of ends with the old password,
            // as it does when a builder resets it: whoever else had it may have started that.
            let theirs: Vec<String> = session::tokens_of(&ledger, user.id).into_iter().filter(|t| *t != user.token_hash).collect();
            let apps = crate::channels::link::of_admin(&ledger, user.id);
            session::change_password(&ledger, user.id, posted.one("old"), posted.one("new"), &user.token_hash).inspect(|_| {
                theirs.iter().for_each(|t| app.chat.reset(t));
                crate::channels::link::end(app, &ledger, &apps);
            })
        };
        match done {
            Ok(()) => Ok(Out::Go("/admin/settings?saved=password".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

const BACKUP_TOP_ONLY: &str = "只有最高管理员可以备份和恢复：备份里是整个环境，所有管理员的账号也在里面。";

/// The accounts are an admin's to manage: said to an editor before the form is read. Which accounts an admin
/// manages is each handler's to ask (`managed`).
fn not_admin(user: &AdminUser) -> Option<Response> {
    (user.role != "builder").then(|| (StatusCode::FORBIDDEN, ADMINS_ONLY).into_response())
}

/// Ends what an account had under way, as a new password does: each session's conversation, and its chat apps.
/// The sessions themselves stay. What there is to end is collected now; the answer ends it, after the change.
fn under_way<'a>(app: &'a App, ledger: &'a crate::db::Connection, id: i64) -> impl FnOnce() + 'a {
    let theirs = session::tokens_of(ledger, id);
    let apps = crate::channels::link::of_admin(ledger, id);
    move || {
        theirs.iter().for_each(|t| app.chat.reset(t));
        crate::channels::link::end(app, ledger, &apps);
    }
}

/// `POST /admin/settings/admins`: a new account. The top admin makes admins and editors; an admin makes editors,
/// with surfaces they have themselves.
pub async fn add_admin(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    if let Some(no) = not_admin(&user) {
        return no;
    }
    handle(app, user, req, false, |app, user, posted| {
        let email = auth::normalize_email(posted.one("email"));
        // A form that names no role adds an editor: the least that an account can be.
        let role = Some(posted.one("role")).filter(|r| !r.is_empty()).unwrap_or("editor");
        if !user.top && auth::stored_role(role) != Some("editor") {
            return refused(app, user, TOP_ONLY.into());
        }
        // `create_admin` resets an existing admin (password and role): adding must never do that.
        let made = {
            // A form that says nothing of surfaces adds an account for the whole environment, from one who has it
            // to give. What it does say is read before the account is made: a refused choice makes nobody. (Read
            // before the ledger's writer is taken: a system's is never waited for while holding it.)
            let ends = if posted.one("reach").is_empty() && user.whole() { Ok(None) } else { chosen(&app.sys.read(), user, &posted) };
            let ledger = app.ledger().conn();
            let exists = ledger.query_row("SELECT 1 FROM admins WHERE lower(email) = ?1", [&email], |_| Ok(())).optional().map_err(db)?.is_some();
            match ends {
                // Said the same of any address in use, whoever's it is.
                _ if exists => Err(format!("“{email}”已经有账号了：要给他新密码，请用列表里的“重设密码”，列表里没有的请找最高管理员。")),
                Err(e) => Err(e),
                Ok(ends) => auth::create_admin(&ledger, &email, role, None).and_then(|password| {
                    if ends.is_some() {
                        let id: i64 = ledger.query_row("SELECT id FROM admins WHERE lower(email) = ?1", [&email], |r| r.get(0)).map_err(|e| format!("读取数据库失败：{e}"))?;
                        auth::set_ends(&ledger, id, ends.as_deref())?;
                    }
                    Ok(password)
                }),
            }
        };
        match made {
            Ok(password) => settings_page(app, user, Extra { revealed: Some((email, password)), ..Default::default() }),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

pub async fn reset_admin(app: Office, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, req: Request) -> Response {
    if let Some(no) = not_admin(&user) {
        return no;
    }
    handle(app, user, req, false, move |app, user, _| {
        if id == user.id {
            return refused(app, user, "要改自己的密码，请用上面的“修改密码”，它需要原密码。".into());
        }
        let done = {
            let ledger = app.ledger().conn();
            match (about_the_top(&ledger, user, id, TOP_OWN_PASSWORD)?, managed(&ledger, user, id)?) {
                (Some(top), _) => Err(top),
                // The role is the stored one, never the form's.
                (None, Ok(a)) => {
                    let end = under_way(app, &ledger, id);
                    auth::create_admin(&ledger, &a.email, &a.role, None).map(|p| {
                        end();
                        (a.email, p)
                    })
                }
                (None, Err(e)) => Err(e),
            }
        };
        match done {
            Ok(revealed) => settings_page(app, user, Extra { revealed: Some(revealed), ..Default::default() }),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

/// What a top admin is told when a form is about a top account, their own or another's (there may be more than
/// one): no top account is narrowed, changed or removed here by anyone.
fn about_the_top(ledger: &crate::db::Connection, user: &AdminUser, id: i64, said: &str) -> Result<Option<String>, Out> {
    Ok((user.top && Account::by_id(ledger, id)?.is_some_and(|a| a.top)).then(|| said.to_string()))
}

/// `POST /admin/settings/admins/<id>/ends`: the surfaces an account manages, or the whole environment again.
pub async fn set_admin_ends(app: Office, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, req: Request) -> Response {
    if let Some(no) = not_admin(&user) {
        return no;
    }
    handle(app, user, req, false, move |app, user, posted| {
        let done = {
            let picked = chosen(&app.sys.read(), user, &posted);
            let ledger = app.ledger().conn();
            match (about_the_top(&ledger, user, id, TOP_HAS_ALL)?, managed(&ledger, user, id)?) {
                (Some(top), _) => Err(top),
                (None, Err(e)) => Err(e),
                (None, Ok(_)) => picked.and_then(|ends| {
                    let mut now = auth::ends_of(&ledger, id);
                    if let Some(list) = &mut now {
                        list.sort();
                    }
                    // Saved as it already was: nothing of theirs is interrupted.
                    if now == ends {
                        return Ok(());
                    }
                    // Given, narrowed, widened or taken back: a conversation or a chat app begun under the old
                    // surfaces does not go on under the new ones.
                    let end = under_way(app, &ledger, id);
                    auth::set_ends(&ledger, id, ends.as_deref()).map(|()| end())
                }),
            }
        };
        match done {
            Ok(()) => Ok(Out::Go("/admin/settings?saved=ends#s-admins".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

/// `POST /admin/settings/admins/<id>/role`: an editor made an admin, or an admin an editor. The top admin's alone.
pub async fn set_admin_role(app: Office, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, req: Request) -> Response {
    if !user.top {
        return (StatusCode::FORBIDDEN, TOP_ONLY).into_response();
    }
    handle(app, user, req, false, move |app, user, posted| {
        let done = {
            let ledger = app.ledger().conn();
            match (about_the_top(&ledger, user, id, "最高管理员的角色不能改。")?, managed(&ledger, user, id)?) {
                (Some(top), _) => Err(top),
                (None, Err(e)) => Err(e),
                (None, Ok(a)) if auth::stored_role(posted.one("role")) == Some(a.role.as_str()) => Ok(()),
                // What they may do changes: what they had under way does not go on with the old rights.
                (None, Ok(_)) => {
                    let end = under_way(app, &ledger, id);
                    auth::set_role(&ledger, id, posted.one("role")).map(|()| end())
                }
            }
        };
        match done {
            Ok(()) => Ok(Out::Go("/admin/settings?saved=role#s-admins".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

pub async fn remove_admin(app: Office, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, req: Request) -> Response {
    if let Some(no) = not_admin(&user) {
        return no;
    }
    handle(app, user, req, false, move |app, user, posted| {
        let found = {
            let ledger = app.ledger().conn();
            // Nobody removes the top account, itself included: there would be nobody left to appoint anyone.
            match (about_the_top(&ledger, user, id, TOP_STAYS)?, managed(&ledger, user, id)?) {
                (Some(top), _) => Err(top),
                (None, found) => found,
            }
        };
        let email = match found {
            Ok(a) => a.email,
            Err(e) => return refused(app, user, e),
        };
        if posted.one("confirm") != "1" {
            let ctx = json!({
                "heading": format!("删除账号 {email}？"),
                "message": "删除后这个账号不能再登录后台，它的登录也会马上失效。要恢复只能重新添加。",
                "action": format!("/admin/settings/admins/{id}/delete"),
                "back": "/admin/settings",
                "button": "确认删除",
            });
            return Ok(Out::Page(StatusCode::OK, "confirm.html", content::shell(app, user, "settings", ctx)));
        }
        let removed = {
            let ledger = app.ledger().conn();
            let end = under_way(app, &ledger, id);
            // One statement, so two removals at once cannot both pass the count.
            let n = ledger
                .execute("DELETE FROM admins WHERE id = ?1 AND top = 0 AND (role != 'builder' OR (SELECT count(*) FROM admins WHERE role = 'builder') > 1)", [id])
                .map_err(db)?;
            if n > 0 {
                // What their assistant was in the middle of ends with them. The number may be given to the next
                // account: no browser of this one's is theirs, and no chat app paired with this one speaks
                // as them.
                end();
                crate::auth::forget_devices(&ledger, &format!("admin:{id}")).map_err(db)?;
            }
            let exists = ledger.query_row("SELECT 1 FROM admins WHERE id = ?1", [id], |_| Ok(())).optional().map_err(db)?.is_some();
            match (n, exists) {
                (0, true) => Err(LAST_BUILDER.to_string()),
                (0, false) => Err(format!("账号 {id} 不存在：请刷新页面。")),
                _ => Ok(()),
            }
        };
        match removed {
            // Their sessions went with them (ON DELETE CASCADE).
            Ok(()) => Ok(Out::Go("/admin/settings".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

pub async fn appearance(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    // `publish`: whether this admin's own conversations publish directly when done (`chat::publishes_directly`).
    // Theirs to choose here, in a form with their session's token, and nowhere else.
    let (key, value) = match (posted.one("mark"), posted.one("chat"), posted.one("lang"), posted.one("publish")) {
        (m, "", "", "") if MARKS.iter().any(|(k, _)| *k == m) => ("mark", m.to_string()),
        ("", c @ ("docked" | "floating"), "", "") => ("chat", c.to_string()),
        ("", "", l @ ("zh" | "en"), "") => ("lang", l.to_string()),
        ("", "", "", p @ ("direct" | "ask")) => (crate::chat::DIRECT_PREF, p.to_string()),
        _ => return (StatusCode::BAD_REQUEST, "只能选列出的标记颜色（yellow、blue、green、coral、purple）、对话样子（docked、floating）或语言（zh、en）。").into_response(),
    };
    // The chat size also applies to this session at once; the next login starts with it.
    let saved = tokio::task::spawn_blocking(move || {
        let ledger = app.ledger().conn();
        session::set_admin_pref(&ledger, user.id, key, &value)?;
        if key == "chat" { session::set_pref(&ledger, &user.token_hash, key, &value) } else { Ok(()) }
    })
        .await
        .unwrap_or_else(|e| Err(format!("服务器内部错误：{e}")));
    match saved {
        // Back to the row the choice was made in, open: a choice that folds its own row away reads as lost.
        Ok(()) => Redirect::to(if key == crate::chat::DIRECT_PREF { "/admin/settings?saved=publishing#s-publish" } else { "/admin/settings?saved=look#s-look" }).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

// ---- the chat model ----

/// The form's service, address and key as settings for the model client. A saved key is only reused for the
/// address it was saved with, so a changed address cannot carry it elsewhere.
fn form_settings(app: &Office, posted: &Posted) -> Result<(String, llm::Settings), String> {
    let id = posted.one("preset");
    let p = llm::preset(id).ok_or("不认识这个模型服务。")?;
    let base_url = Some(posted.one("base_url").trim()).filter(|u| !u.is_empty()).unwrap_or(p.base_url).trim_end_matches('/').to_string();
    // A ChatGPT sign-in pays for one API only: the address is not the form's to choose.
    let base_url = if p.provider == llm::Provider::ChatGpt { chatgpt::api_url() } else { base_url };
    let typed = Some(posted.one("key").trim()).filter(|k| !k.is_empty()).map(str::to_string);
    let saved = llm::load_saved(&app.ledger().read())?.map(|(_, s)| s);
    let api_key = match (typed, saved) {
        // A sign-in, not a key: `detect_models` puts its token here for the one request.
        _ if matches!(p.provider, llm::Provider::ChatGpt | llm::Provider::ClaudeCode) => None,
        (Some(k), _) => Some(k),
        (None, Some(s)) if s.api_key.is_some() && s.base_url != base_url => return Err(NEW_URL_NEEDS_KEY.into()),
        (None, s) => s.and_then(|s| s.api_key),
    };
    Ok((id.to_string(), llm::Settings { provider: p.provider, api_key, model: String::new(), base_url }))
}

fn posted_form(posted: &Posted) -> ModelForm {
    ModelForm { preset: Some(posted.one("preset").to_string()), base_url: Some(posted.one("base_url").trim().to_string()), models: None }
}

pub async fn save_model(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    handle(app, user, req, true, |app, user, posted| {
        let refuse = |error: String| settings_page(app, user, Extra { error: Some(error), model: posted_form(&posted), ..Default::default() });
        if app.env_model.get().is_some() {
            return refuse(ENV_MODEL.into());
        }
        let (preset, settings) = match form_settings(app, &posted) {
            Ok(s) => s,
            Err(e) => return refuse(e),
        };
        if settings.provider == llm::Provider::ChatGpt && !chatgpt::load(&app.data_dir).signed_in() {
            return refuse("请先点「Continue with ChatGPT」登录，再保存。".into());
        }
        let model = Some(posted.one("model_name").trim()).filter(|m| !m.is_empty()).unwrap_or(posted.one("model"));
        let saved = llm::save(&app.ledger().conn(), &preset, &settings.base_url, model, settings.api_key.as_deref());
        match saved {
            Ok(s) => {
                app.set_model(s.client(&app.data_dir));
                Ok(Out::Go("/admin/settings?saved=model#s-model".into()))
            }
            Err(e) => refuse(e),
        }
    })
    .await
}

/// Asks the service which models the key can use and shows them to pick from. Spends the key, so builders only.
pub async fn detect_models(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    if user.role != "builder" {
        return (StatusCode::FORBIDDEN, format!("“{}”是编辑：只有管理员可以改这项设置。", user.email)).into_response();
    }
    let a = app.clone();
    let p = posted_form(&posted);
    let found = if app.env_model.get().is_some() {
        Err(ENV_MODEL.to_string())
    } else {
        match tokio::task::spawn_blocking(move || form_settings(&a, &posted)).await.unwrap_or_else(|e| Err(e.to_string())) {
            Ok((_, mut settings)) => {
                let token = if settings.provider == llm::Provider::ChatGpt { chatgpt::access_token(&app.data_dir).await.map(Some) } else { Ok(settings.api_key.take()) };
                match token {
                    Ok(key) => llm::list_models(&llm::Settings { api_key: key, ..settings }).await,
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        }
    };
    let mut resp = content::blocking(move || match found {
        Ok(models) => settings_page(&app, &user, Extra { model: ModelForm { models: Some(models), ..p }, saved: "detected".into(), ..Default::default() }),
        Err(e) => settings_page(&app, &user, Extra { error: Some(e), model: p, open: Some("s-model"), ..Default::default() }),
    })
    .await;
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

// ---- signing in with ChatGPT ----

/// Finishes the sign-in the callback belongs to and makes it the chat's model: the model chosen for it before,
/// or the first the account lists. True when this is the first time, so the page can say what it means once.
async fn chatgpt_done(app: &Shared, cb: chatgpt::Callback) -> Result<bool, String> {
    let pending = app.chatgpt.lock().unwrap_or_else(|e| e.into_inner()).pending.take_if(|p| p.is(&cb.state));
    let pending = pending.ok_or("这次登录对不上（或者等得太久了）：请重新点一次「Continue with ChatGPT」。")?;
    let mut login = chatgpt::finish(&app.data_dir, pending, cb).await?;
    let token = chatgpt::access_token(&app.data_dir).await?;
    let base_url = chatgpt::api_url();
    let models = llm::list_models(&llm::Settings { provider: llm::Provider::ChatGpt, api_key: Some(token), model: String::new(), base_url: base_url.clone() }).await?;
    let a = app.clone();
    tokio::task::spawn_blocking(move || {
        let ledger = a.ledger().conn();
        let kept = llm::load_saved(&ledger)?.filter(|(preset, _)| preset == "chatgpt").map(|(_, s)| s.model);
        let model = kept.or_else(|| models.first().map(|m| m.id.clone())).unwrap_or_default();
        let settings = llm::save(&ledger, "chatgpt", &base_url, &model, None)?;
        a.set_model(settings.client(&a.data_dir));
        Ok::<_, String>(())
    })
    .await
    .map_err(|e| e.to_string())??;
    let first = !login.welcomed;
    if first {
        login.welcomed = true;
        chatgpt::save(&app.data_dir, &login)?;
    }
    Ok(first)
}

fn chatgpt_saved(first: bool) -> &'static str {
    if first { "/admin/settings?saved=chatgpt-first#s-model" } else { "/admin/settings?saved=chatgpt#s-model" }
}

/// `GET /auth/callback`: where OpenAI sends the browser back when it runs on this server's own computer. Open to
/// anyone, as a callback is, and worth nothing without the `state` of the attempt a builder started; any other
/// request for this address is the site's.
pub async fn chatgpt_callback(app: Office, req: Request) -> Response {
    let cb = chatgpt::Callback::pasted(req.uri().query().unwrap_or_default());
    if !app.chatgpt.lock().unwrap_or_else(|e| e.into_inner()).pending.as_ref().is_some_and(|p| p.is(&cb.state)) {
        return super::site::serve(State(app.app.clone()), req).await;
    }
    let to = match chatgpt_done(&app.app, cb).await {
        Ok(first) => chatgpt_saved(first).to_string(),
        Err(e) => {
            app.chatgpt.lock().unwrap_or_else(|e| e.into_inner()).failed = Some(e);
            "/admin/settings?saved=chatgpt-failed#s-model".into()
        }
    };
    // Back to the address the admin is signed in at, which need not be the `127.0.0.1` the callback came to.
    let mut resp = Redirect::to(&format!("{}{to}", app.origin.trim_end_matches('/'))).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// The form's check, the builder's role, then `f`: the ChatGPT forms' work waits on OpenAI, so it is not `handle`'s.
async fn chatgpt_form<F: std::future::Future<Output = Result<String, String>>>(app: Office, user: AdminUser, req: Request, f: impl FnOnce(Shared, Posted) -> F) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    if user.role != "builder" {
        return (StatusCode::FORBIDDEN, format!("“{}”是编辑：只有管理员可以改这项设置。", user.email)).into_response();
    }
    let done = if app.env_model.get().is_some() { Err(ENV_MODEL.to_string()) } else { f(app.app.clone(), posted).await };
    let mut resp = content::blocking(move || match done {
        Ok(to) => Ok(Out::Go(to)),
        Err(e) => settings_page(&app, &user, Extra { error: Some(e), open: Some("s-model"), model: ModelForm { preset: Some("chatgpt".into()), ..Default::default() }, ..Default::default() }),
    })
    .await;
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// The address the browser stopped at, pasted in: how a sign-in comes back to a server on another computer.
pub async fn chatgpt_finish(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    chatgpt_form(app, user, req, |app, posted| async move {
        let pasted = posted.one("pasted").trim().to_string();
        if pasted.is_empty() {
            return Err("请把登录后浏览器地址栏里的那一整行地址粘贴进来。".into());
        }
        chatgpt_done(&app, chatgpt::Callback::pasted(&pasted)).await.map(|first| chatgpt_saved(first).to_string())
    })
    .await
}

pub async fn chatgpt_sign_out(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    chatgpt_form(app, user, req, |app, _| async move {
        let confirmed = chatgpt::sign_out(&app.data_dir).await?;
        Ok(format!("/admin/settings?saved={}#s-model", if confirmed { "chatgpt-out" } else { "chatgpt-out-unsure" }))
    })
    .await
}

/// Forgets the account, so the next sign-in can be with another one.
pub async fn chatgpt_forget(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    chatgpt_form(app, user, req, |app, _| async move {
        chatgpt::forget(&app.data_dir)?;
        app.chatgpt.lock().unwrap_or_else(|e| e.into_inner()).pending = None;
        Ok("/admin/settings?saved=chatgpt-other#s-model".to_string())
    })
    .await
}

// ---- skills ----

/// `POST /admin/settings/backup`: the whole site as a zip download (builders only).
pub async fn download_backup(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let only = match content::checked(&user, req).await {
        Ok(posted) => posted.one("only") == "1",
        Err(o) => return o.into_response(),
    };
    // A backup is the whole database: every admin's account, which account is the top one, who manages what.
    // Whoever could take one and put an edited one back would be appointing themselves, so both are the top
    // account's alone.
    if !user.top {
        return (StatusCode::FORBIDDEN, BACKUP_TOP_ONLY).into_response();
    }
    let made = tokio::task::spawn_blocking(move || {
        // The archive is written to a file the owner alone may read, and sent from there a piece at a time: a large
        // site's backup is never in memory whole. The file goes once it is sent, or once the download is dropped.
        let mut bytes = [0u8; 8];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut bytes);
        let path = app.data_dir.join(format!(".download-{}.zip", hex::encode(bytes)));
        let file = crate::store::private_file(&path).map_err(|e| format!("备份失败：{e}"))?;
        let sending = Sending(path.clone());
        // The system shown alone, or the whole environment.
        match only {
            true => crate::backup::export_system(&app, &app.sys, std::io::BufWriter::new(file))?,
            false => crate::backup::export_live(&app, std::io::BufWriter::new(file))?,
        }
        let date: String = app.sys.read().query_row("SELECT strftime('%Y%m%d-%H%M', 'now')", [], |r| r.get(0)).unwrap_or_default();
        let date = if only { format!("{}-{date}", app.sys.name) } else { date };
        Ok::<_, String>((sending, date))
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    let (sending, date) = match made {
        Ok(m) => m,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    };
    let Ok(file) = tokio::fs::File::open(&sending.0).await else { return (StatusCode::INTERNAL_SERVER_ERROR, "备份文件读不回来。").into_response() };
    let length = file.metadata().await.map(|m| m.len()).unwrap_or_default();
    let pieces = futures_util::stream::unfold((file, sending), |(mut file, sending)| async move {
        use tokio::io::AsyncReadExt;
        let mut piece = vec![0u8; 256 * 1024];
        match file.read(&mut piece).await {
            Ok(0) => None,
            Ok(n) => {
                piece.truncate(n);
                Some((Ok::<_, std::io::Error>(axum::body::Bytes::from(piece)), (file, sending)))
            }
            Err(e) => Some((Err(e), (file, sending))),
        }
    });
    (
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"cms-harness-backup-{date}.zip\"")),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::CONTENT_LENGTH, length.to_string()),
        ],
        axum::body::Body::from_stream(pieces),
    )
        .into_response()
}

/// A backup's file beside the data, being sent or come in to be restored: it goes when this does.
struct Sending(std::path::PathBuf);

impl Drop for Sending {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `POST /admin/settings/restore`: replaces the whole site with an uploaded backup (the top account only,
/// confirmed).
pub async fn restore_backup(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    // Before the body is read: see `download_backup`.
    if !user.top {
        return (StatusCode::FORBIDDEN, BACKUP_TOP_ONLY).into_response();
    }
    let row = row_of(req.uri().path());
    let (posted, file) = match came_in(&app, &user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    let mut resp = content::blocking(move || {
        let restored = (|| {
            let Some(file) = &file else {
                return refused(&app, &user, "请先选择一个备份文件（.zip）。".into());
            };
            if posted.one("confirm") != "yes" {
                return refused(&app, &user, "恢复会替换现在的全部内容：请先勾选确认。".into());
            }
            let archive = match std::fs::File::open(&file.0) {
                Ok(f) => std::io::BufReader::new(f),
                Err(e) => return refused(&app, &user, format!("传上来的备份读不回来：{e}")),
            };
            let restored = match posted.one("only") == "1" {
                true => crate::backup::restore_system_live(&app, &app.sys.name, archive),
                false => crate::backup::restore_live(&app, archive),
            };
            match restored {
                Ok(_) => Ok(Out::Go("/admin/settings?saved=restored#s-backup".into())),
                Err(e) => refused(&app, &user, e),
            }
        })();
        at_row(restored, row)
    })
    .await;
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// The restore form, its archive written to a file beside the data as it comes, never held in memory, and only as far
/// as the disk has room for. The form's token comes before the file, as the page sends it: no byte is kept before the
/// token is checked.
async fn came_in(app: &Office, user: &AdminUser, req: Request) -> Result<(Posted, Option<Sending>), Out> {
    use axum::extract::FromRequest;
    use tokio::io::AsyncWriteExt;
    let csrf = |posted: &Posted| session::check_csrf(user, posted.one("csrf")).map_err(|s| Out::Fail(s, content::CSRF_FAIL.into()));
    let multipart = req.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("multipart/form-data"));
    if !multipart {
        let posted = content::read_posted(req).await?;
        csrf(&posted)?;
        return Ok((posted, None));
    }
    let mut form = axum::extract::Multipart::from_request(req, &()).await.map_err(|e| Out::Fail(e.status(), e.body_text()))?;
    let bad = |e: axum::extract::multipart::MultipartError| Out::Fail(e.status(), format!("读取表单失败：{}。", e.body_text()));
    let failed = |e: std::io::Error| Out::Fail(StatusCode::INTERNAL_SERVER_ERROR, format!("存下传上来的备份失败：{e}"));
    let mut posted = Posted::default();
    let mut file = None;
    while let Some(mut field) = form.next_field().await.map_err(bad)? {
        let name = field.name().unwrap_or_default().to_string();
        if field.file_name().is_none() {
            posted.fields.entry(name).or_default().push(field.text().await.map_err(bad)?);
            continue;
        }
        if name != "file" || file.is_some() {
            continue;
        }
        csrf(&posted)?;
        let room = crate::blobs::room(&app.data_dir).map_err(|e| Out::Fail(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let mut bytes = [0u8; 8];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut bytes);
        let at = Sending(app.data_dir.join(format!(".restore-{}.zip", hex::encode(bytes))));
        let mut out = tokio::fs::File::from_std(crate::store::private_file(&at.0).map_err(failed)?);
        let mut written = 0u64;
        while let Some(chunk) = field.chunk().await.map_err(bad)? {
            written += chunk.len() as u64;
            if written > room {
                let mb = |n: u64| n.div_ceil(1 << 20);
                return Err(Out::Fail(StatusCode::PAYLOAD_TOO_LARGE, format!("传上来的备份超过了这台服务器的磁盘上还能放的 {} MB（要留出 2 GB）：没有恢复。", mb(room))));
            }
            out.write_all(&chunk).await.map_err(failed)?;
        }
        out.flush().await.map_err(failed)?;
        if written > 0 {
            file = Some(at);
        }
    }
    csrf(&posted)?;
    Ok((posted, file))
}

fn langs_section(app: &Office) -> Value {
    let conn = app.sys.conn();
    let draft = crate::langs::load(&conn, true);
    let status = crate::changes::target_status(&conn, &crate::changes::Target::Setting("languages".into())).unwrap_or("deleted");
    match draft {
        Some(l) => json!({ "list": l.list, "sync": l.sync, "status": status }),
        None => json!({ "list": [], "sync": false, "status": status }),
    }
}

/// `POST /admin/settings/languages`: the site's languages, a draft until published (builders only).
pub async fn save_languages(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    handle(app, user, req, true, |app, user, posted| {
        let get = |k: &str| posted.fields.get(k).cloned().unwrap_or_default();
        let (codes, names, domains, fallbacks) = (get("code"), get("name"), get("domain"), get("fallback"));
        let mut list = vec![];
        for (i, code) in codes.iter().enumerate() {
            let code = code.trim().to_ascii_lowercase();
            if code.is_empty() {
                continue;
            }
            let name = names.get(i).map(|s| s.trim().to_string()).unwrap_or_default();
            let domain = domains.get(i).map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
            let fallback: Vec<String> = fallbacks.get(i).map(|s| s.split([',', ' ', '，']).map(|x| x.trim().to_ascii_lowercase()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
            list.push(json!({ "code": code, "name": name, "domain": domain, "fallback": fallback }));
        }
        let value = if list.is_empty() { Value::Null } else { json!({ "list": list, "sync": posted.one("sync") == "1" }) };
        match content::tool(app, user, "set_site_settings", json!({ "languages": value, "note": "后台修改网站语言" })) {
            Ok(_) => Ok(Out::Go("/admin/settings?saved=langs#s-langs".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

fn web_section(app: &Office) -> Value {
    let cfg = crate::websearch::load(&app.ledger().read());
    let on = cfg.as_ref().map_or("searxng", |c| c.provider.code());
    let providers: Vec<Value> = ["searxng", "brave", "tavily"]
        .iter()
        .map(|id| json!({ "id": id, "name": crate::websearch::name(crate::websearch::Provider::parse(id).unwrap_or(crate::websearch::Provider::Searxng)), "on": *id == on }))
        .collect();
    json!({
        "enabled": cfg.as_ref().is_some_and(|c| c.enabled),
        "providers": providers,
        "base_url": cfg.as_ref().and_then(|c| c.base_url.clone()).unwrap_or_default(),
        "key_set": cfg.as_ref().is_some_and(|c| c.api_key.is_some()),
    })
}

/// `POST /admin/settings/web-search`: turns web search for the chat on or off (builders only).
pub async fn save_web_search(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    handle(app, user, req, true, |app, user, posted| {
        let saved = crate::websearch::save(&app.ledger().conn(), posted.one("provider"), posted.one("base_url"), posted.one("key"), posted.one("enabled") == "1");
        match saved {
            Ok(()) => Ok(Out::Go("/admin/settings?saved=web#s-web".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

// ---- Notifications ----

/// `POST /admin/settings/hooks`: adds a destination for messages (builders only).
pub async fn add_hook(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    handle(app, user, req, true, |app, user, posted| {
        let events = posted.fields.get("event").cloned().unwrap_or_default();
        let added = crate::hooks::add(&app.sys.conn(), posted.one("url"), posted.one("secret"), &events);
        match added {
            Ok(_) => Ok(Out::Go("/admin/settings?saved=hook#s-hooks".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

/// `POST /admin/settings/hooks/<id>/delete` (builders only).
pub async fn remove_hook(app: Office, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, req: Request) -> Response {
    handle(app, user, req, true, move |app, user, _| {
        let removed = crate::hooks::remove(&app.sys.conn(), id);
        match removed {
            Ok(()) => Ok(Out::Go("/admin/settings#s-hooks".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

/// `POST /admin/settings/hooks/<id>/test`: sends one message now and says how it went (builders only).
pub async fn test_hook(app: Office, Extension(user): Extension<AdminUser>, Path(id): Path<i64>, req: Request) -> Response {
    if let Err(o) = content::checked(&user, req).await {
        return o.into_response();
    }
    if user.role != "builder" {
        return (StatusCode::FORBIDDEN, format!("“{}”是编辑：只有管理员可以改这项设置。", user.email)).into_response();
    }
    match crate::hooks::test(&app.app, &app.sys, id).await {
        Ok(()) => Out::Go("/admin/settings?saved=hooksent#s-hooks".into()).into_response(),
        Err(e) => content::blocking(move || settings_page(&app, &user, Extra { error: Some(format!("测试消息没发出去：{e}")), open: Some("s-hooks"), ..Default::default() })).await,
    }
}

// ---- Outside services ----

/// `POST /admin/settings/services`: registers a service functions may call, or changes one; a key left empty
/// stays as it was (builders only).
pub async fn save_service(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    handle(app, user, req, true, |app, user, posted| {
        let form = crate::services::Form {
            name: posted.one("name").into(),
            base: posted.one("base").into(),
            auth: posted.one("auth").into(),
            param: posted.one("param").into(),
            secret: posted.one("secret").into(),
            sign_key: posted.one("sign_key").into(),
            verify_key: posted.one("verify_key").into(),
            note: posted.one("note").into(),
        };
        let saved = crate::services::save(&app.sys.conn(), &app.data_dir, &form);
        match saved {
            Ok(()) => Ok(Out::Go("/admin/settings?saved=service#s-services".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

/// `POST /admin/settings/services/<name>/delete` (builders only).
pub async fn remove_service(app: Office, Extension(user): Extension<AdminUser>, Path(name): Path<String>, req: Request) -> Response {
    handle(app, user, req, true, move |app, user, _| {
        let removed = crate::services::remove(&app.sys.conn(), &name);
        match removed {
            Ok(()) => Ok(Out::Go("/admin/settings#s-services".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}

pub async fn install_skill(app: Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    if user.role != "builder" {
        return (StatusCode::FORBIDDEN, format!("“{}”是编辑：只有管理员可以安装技能。", user.email)).into_response();
    }
    let upload = posted.files.iter().find(|(input, _, _)| input == "zip");
    let url = posted.one("url").trim().to_string();
    let got = match upload {
        Some((_, name, bytes)) => skills::files_from_zip(bytes, None).map(|f| (f, format!("上传的压缩包 {name}"))),
        None if url.is_empty() => Err("请填技能的链接，或者选一个压缩包上传。".into()),
        None => skills::download(&url).await.map(|f| (f, url.clone())),
    };
    content::blocking(move || {
        let installed = got.and_then(|(files, source)| skills::install(&app.ledger().conn(), files, &source, &user.email));
        match installed {
            Ok(_) => Ok(Out::Go("/admin/settings?saved=skill#s-skills".into())),
            Err(e) => refused(&app, &user, e),
        }
    })
    .await
}

pub async fn skill_action(app: Office, Extension(user): Extension<AdminUser>, Path((name, action)): Path<(String, String)>, req: Request) -> Response {
    handle(app, user, req, true, move |app, user, posted| {
        let done = match action.as_str() {
            "enable" | "disable" => skills::set_enabled(&app.ledger().conn(), &name, action == "enable"),
            "delete" if posted.one("confirm") == "1" => skills::remove(&app.ledger().conn(), &name),
            "delete" => {
                let ctx = json!({
                    "heading": format!("删除技能“{name}”？"),
                    "message": "删除后对话就不再用它。要再用，得重新安装。",
                    "action": format!("/admin/settings/skills/{name}/delete"),
                    "back": "/admin/settings#s-skills",
                    "button": "确认删除",
                });
                return Ok(Out::Page(StatusCode::OK, "confirm.html", content::shell(app, user, "settings", ctx)));
            }
            _ => return Err(Out::Fail(StatusCode::NOT_FOUND, "没有这个操作。".into())),
        };
        match done {
            Ok(()) => Ok(Out::Go("/admin/settings#s-skills".into())),
            Err(e) => refused(app, user, e),
        }
    })
    .await
}
