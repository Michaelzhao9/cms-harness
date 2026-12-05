//! HTTP routes. One small function per route; database work runs on the blocking pool.

use crate::auth::{actor_from_key, Actor, Scope};
use crate::web::Sys;
use crate::{changes, media, query, tools, App, Shared};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing::{get, post}, Extension, Json, Router};
use crate::db::Connection;
use serde_json::{json, Value};

type Params = Query<Vec<(String, String)>>;
type Fail = (StatusCode, String);

const MIB: usize = 1024 * 1024;
/// The most a tool call (`/api/v1/tools/…`, `/mcp`) may send.
const TOOL_CALL: usize = 8 * MIB;

pub fn router(app: Shared) -> Router {
    let routes = Router::new()
        .route("/api/v1/tools", get(list_tools))
        .route("/api/v1/tools/{name}", post(call_tool))
        .route("/mcp", post(mcp))
        .route("/api/v1/site/bundle", post(site_bundle))
        .route("/api/v1/ends/wrap", post(wrap_project))
        .route("/api/v1/uploads", post(upload_start))
        .route("/api/v1/uploads/{id}", get(upload_length).put(upload_part))
        .route("/api/v1/content/{collection}", get(list).post(submit).layer(DefaultBodyLimit::max(crate::access::MAX_SUBMIT_BYTES + 1024)))
        .route("/api/v1/content/{collection}/changes", get(changes))
        .route("/api/v1/content/{collection}/changes/stream", get(stream))
        .route("/api/v1/content/{collection}/{id}", get(one).patch(change).delete(remove).layer(DefaultBodyLimit::max(crate::access::MAX_SUBMIT_BYTES + 1024)))
        .route("/api/v1/search", get(search))
        .route("/api/v1/media", post(upload).layer(DefaultBodyLimit::max(media::UPLOAD_BODY_LIMIT)))
        .route("/uploads/{*path}", get(serve))
        .layer(DefaultBodyLimit::max(MIB))
        .with_state(app.clone())
        .merge(crate::web::router(app.clone()))
        .layer(axum::middleware::from_fn_with_state(app.clone(), crate::web::guard));
    // The front door runs before the routes are matched (a layer on a router runs after): on a surface's own address
    // it moves the request into the surface's folder (`address::plan`).
    Router::new()
        .fallback_service(routes)
        .layer(axum::middleware::from_fn_with_state(app, crate::web::security_headers))
        .layer(axum::middleware::from_fn(crate::web::gzip::compress))
}

/// `{ "ok": false, "error": … }` with the given status.
pub fn error_response(status: StatusCode, msg: String) -> Response {
    (status, Json(json!({ "ok": false, "error": msg }))).into_response()
}

/// The key from an `Authorization: Bearer <key>` header.
pub fn bearer(headers: &HeaderMap) -> Option<String> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, key) = v.trim().split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| key.trim().to_string()).filter(|k| !k.is_empty())
}

fn db(e: impl std::fmt::Display) -> Fail {
    (StatusCode::INTERNAL_SERVER_ERROR, format!("读取数据库失败：{e}"))
}

async fn list(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, Path(c): Path<String>, Query(p): Params, v: Option<Extension<crate::web::Visitor>>, h: HeaderMap) -> Response {
    read(app, sys, c, None, p, &h, v).await
}

/// the shield's budget of records for the content API: `got` is refused (429) when it takes `visitor` (who has no key)
/// past what one client may read a minute.
fn metered(app: &App, visitor: Option<&crate::web::Visitor>, keyed: bool, got: Result<Value, Fail>) -> Result<Value, Fail> {
    match &got {
        Ok(v) if !keyed => spend(app, visitor, counted(v)).and(got),
        _ => got,
    }
}

/// What an answer costs of the shield's budget: its records, at least one.
fn counted(v: &Value) -> u32 {
    v["items"].as_array().map_or(1, |a| a.len().max(1)) as u32
}

/// `n` records read by `visitor` (who has no key), or the 429 when that takes them past the budget.
fn spend(app: &App, visitor: Option<&crate::web::Visitor>, n: u32) -> Result<(), Fail> {
    match visitor.is_none_or(|v| app.shield.spend(&v.0, n, std::time::Instant::now())) {
        true => Ok(()),
        false => Err((StatusCode::TOO_MANY_REQUESTS, format!("读取太多了：每分钟最多 {} 条，请过一会儿再试。", crate::shield::RECORDS_PER_MINUTE))),
    }
}

/// What `viewer` finds of `q` among the published records they may read (`only`: in that one collection), each
/// with where it lives.
pub(crate) fn search_blocking(conn: &Connection, q: &str, only: Option<&str>, viewer: crate::access::Viewer, limit: usize) -> Result<Value, String> {
    let hits = crate::search::search(conn, q, only, viewer, limit)?;
    // The records behind the hits and where each lives, read a collection at a time, not a hit at a time.
    let mut ids: std::collections::BTreeMap<&str, Vec<i64>> = Default::default();
    for hit in &hits {
        ids.entry(&hit.collection).or_default().push(hit.id);
    }
    let mut found = std::collections::HashMap::new();
    for (collection, ids) in ids {
        let Ok(def) = changes::live_def(conn, collection) else { continue };
        // The search already left out what this viewer may not read.
        let rows = crate::access::visible_rows(conn, &def, &crate::access::Scope::All, &ids, true)?;
        let urls = crate::routes::urls_for_in(conn, crate::site::Mode::Live, &def, &rows.iter().map(|r| (r.id, &r.raw)).collect::<Vec<_>>(), None);
        for (row, url) in rows.into_iter().zip(urls) {
            let mut data = row.doc;
            data["id"] = json!(row.id);
            found.insert((collection, row.id), (url, data));
        }
    }
    let items: Vec<Value> = hits
        .iter()
        .filter_map(|hit| found.remove(&(hit.collection.as_str(), hit.id)).map(|(url, data)| json!({ "collection": hit.collection, "id": hit.id, "url": url, "snippet": hit.snippet, "data": data })))
        .collect();
    Ok(json!({ "items": items }))
}

/// `GET /api/v1/search?q=…&collection=…&limit=…`: published records matching `q` that the caller may read (a key
/// sees every live collection, a member what members may see, anyone else the public ones).
async fn search(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, Query(p): Params, v: Option<Extension<crate::web::Visitor>>, h: HeaderMap) -> Response {
    let get = |k: &str| p.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let (q, only) = (get("q").unwrap_or_default(), get("collection"));
    let limit = get("limit").and_then(|l| l.parse::<usize>().ok()).unwrap_or(20).clamp(1, 50);
    let key = bearer(&h);
    let token = crate::web::members::session_token(&h);
    let at = crate::web::members::sent_from(&h);
    let a = app.clone();
    let done = tokio::task::spawn_blocking(move || {
        let conn = sys.read();
        let viewer = crate::access::viewer(&conn, keyed(&a, key.as_deref()), token.as_deref(), &at);
        Ok::<_, String>((viewer, search_blocking(&conn, &q, only.as_deref(), viewer, limit)?))
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    match done {
        Ok((viewer, found)) => {
            // Counted like a list: a search is one more way to read a collection out, a page of hits at a time.
            let mut resp = match metered(&app, v.as_deref(), viewer == crate::access::Viewer::Key, Ok(found)) {
                Ok(v) => Json(v).into_response(),
                Err((s, m)) => return error_response(s, m),
            };
            // Without credentials the answer holds only public content, so any site may read it.
            if viewer == crate::access::Viewer::Anon {
                resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            }
            resp
        }
        Err(e) => error_response(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// `POST /api/v1/content/<collection>`: a visitor or a logged-in member adds a record, when the collection's
/// `create` rule allows it. It is live at once.
async fn submit(Extension(Sys(sys)): Extension<Sys>, Path(c): Path<String>, peer: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>, h: HeaderMap, body: Bytes) -> Response {
    let data: Value = match serde_json::from_slice(&body) {
        Ok(Value::Object(o)) => Value::Object(o),
        _ => return error_response(StatusCode::BAD_REQUEST, "请提交一个 JSON 对象，例如 {\"name\": \"小王\"}。".into()),
    };
    let client = crate::web::client_key(&h, peer.map(|axum::Extension(axum::extract::ConnectInfo(a))| a), crate::web::trust_proxy());
    let token = crate::web::members::session_token(&h);
    let at = crate::web::members::sent_from(&h);
    let done = tokio::task::spawn_blocking(move || {
        let conn = sys.conn();
        let who = match crate::access::viewer(&conn, false, token.as_deref(), &at) {
            crate::access::Viewer::Member(id) => crate::access::Submitter::Member(id),
            _ => crate::access::Submitter::Public(client),
        };
        crate::media::check_sent(&sys, &conn, &c, &data)?;
        crate::access::submit(&conn, &c, &data, &who)
    })
    .await;
    match done {
        Ok(Ok(id)) => (StatusCode::CREATED, Json(json!({ "ok": true, "id": id }))).into_response(),
        Ok(Err(e)) => {
            let status = if e.contains(crate::db::BUSY) || e.contains(crate::owncoll::moved::CATCHING_UP) { StatusCode::SERVICE_UNAVAILABLE } else if e.contains("太频繁") { StatusCode::TOO_MANY_REQUESTS } else if e.contains("登录") { StatusCode::UNAUTHORIZED } else if e.contains("不接受") || e.starts_with("没有可以提交") { StatusCode::FORBIDDEN } else { StatusCode::BAD_REQUEST };
            error_response(status, e)
        }
        Err(e) => error_response(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

type Peer = Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>;

/// `PATCH /api/v1/content/<collection>/<id>`: a member changes the fields sent, when the collection's `update`
/// rule allows it. Live at once.
async fn change(Extension(Sys(sys)): Extension<Sys>, Path((c, id)): Path<(String, String)>, peer: Peer, h: HeaderMap, body: Bytes) -> Response {
    let mut data = match serde_json::from_slice(&body) {
        Ok(Value::Object(o)) => o,
        _ => return error_response(StatusCode::BAD_REQUEST, "请提交一个 JSON 对象，里面只放要改的字段，例如 {\"name\": \"小王\"}。".into()),
    };
    // The version the writer read, if it says (`_version`, or `If-Match`): a record changed since is not overwritten.
    let said = data.remove("_version");
    let expect = match said.as_ref().map(Value::as_i64) {
        Some(None) => return error_response(StatusCode::BAD_REQUEST, "_version 是读出来的记录里的 _version，一个整数。".into()),
        Some(v) => v,
        None => h.get(header::IF_MATCH).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().trim_start_matches("W/").trim_matches('"').parse().ok()),
    };
    let data = Value::Object(data);
    let a = sys.clone();
    written(sys, id, peer, h, move |conn, id, who| {
        crate::media::check_sent(&a, conn, &c, &data).map_err(|e| (crate::access::Refusal::Invalid, e))?;
        crate::access::update(conn, &c, id, &data, who, expect)
    })
    .await
}

/// `DELETE /api/v1/content/<collection>/<id>`: a member removes a record, when the `delete` rule allows it.
async fn remove(Extension(Sys(sys)): Extension<Sys>, Path((c, id)): Path<(String, String)>, peer: Peer, h: HeaderMap) -> Response {
    written(sys, id, peer, h, move |conn, id, who| crate::access::delete(conn, &c, id, who)).await
}

/// Runs a member's or visitor's write to one record and answers for it.
async fn written(
    app: std::sync::Arc<crate::System>, id: String, peer: Peer, h: HeaderMap,
    write: impl FnOnce(&Connection, i64, &crate::access::Submitter) -> Result<(), crate::access::Refused> + Send + 'static,
) -> Response {
    use crate::access::Refusal;
    // The same answer as a record that is not there: ids are whole numbers.
    let id: i64 = id.parse().unwrap_or(-1);
    let client = crate::web::client_key(&h, peer.map(|axum::Extension(axum::extract::ConnectInfo(a))| a), crate::web::trust_proxy());
    let token = crate::web::members::session_token(&h);
    let at = crate::web::members::sent_from(&h);
    let done = tokio::task::spawn_blocking(move || {
        let conn = app.conn();
        let who = match crate::access::viewer(&conn, false, token.as_deref(), &at) {
            crate::access::Viewer::Member(id) => crate::access::Submitter::Member(id),
            _ => crate::access::Submitter::Public(client),
        };
        write(&conn, id, &who)
    })
    .await;
    match done {
        Ok(Ok(())) => Json(json!({ "ok": true, "id": id })).into_response(),
        Ok(Err((why, e))) => {
            let status = match why {
                Refusal::Login => StatusCode::UNAUTHORIZED,
                Refusal::Forbidden => StatusCode::FORBIDDEN,
                Refusal::Invalid => StatusCode::BAD_REQUEST,
                Refusal::Conflict => StatusCode::CONFLICT,
                Refusal::Busy => StatusCode::TOO_MANY_REQUESTS,
                Refusal::Broken if e.contains(crate::db::BUSY) || e.contains(crate::owncoll::moved::CATCHING_UP) => StatusCode::SERVICE_UNAVAILABLE,
                Refusal::Broken => StatusCode::INTERNAL_SERVER_ERROR,
            };
            error_response(status, e)
        }
        Err(e) => error_response(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn one(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, Path((c, id)): Path<(String, String)>, Query(p): Params, v: Option<Extension<crate::web::Visitor>>, h: HeaderMap) -> Response {
    match id.parse() {
        Ok(id) => read(app, sys, c, Some(id), p, &h, v).await,
        Err(_) => error_response(StatusCode::NOT_FOUND, format!("记录“{id}”不存在：记录编号是整数。")),
    }
}

async fn read(app: Shared, sys: std::sync::Arc<crate::System>, collection: String, id: Option<i64>, params: Vec<(String, String)>, h: &HeaderMap, visitor: Option<Extension<crate::web::Visitor>>) -> Response {
    let key = bearer(h);
    let token = crate::web::members::session_token(h);
    let at = crate::web::members::sent_from(h);
    // A visitor with neither a key nor a session sees what every other such visitor sees: the answer is kept like
    // a page, until something it read is published again, and sent from memory to the next one.
    // ponytail: kept among the pages (`cache::LIMIT`, `cache::MAX_BYTES`, oldest out first), and anyone can make
    // new keys (`?offset=N`) as with a page's query; give the API a budget of its own if lists push pages out.
    let kept = (key.is_none() && token.is_none()).then(|| format!("api|{}", json!([collection, id, params])));
    if let Some(hit) = kept.as_deref().and_then(|k| sys.cache.peek(k)) {
        return from_cache(&app, hit, visitor.as_deref());
    }
    let (a, who) = (app.clone(), visitor.clone());
    let done = tokio::task::spawn_blocking(move || {
        // Who is asking (a key, a member's session) is looked up, never written down: a reader's work.
        let conn = sys.read();
        conn.one_view();
        // Kept after all, once the counters are read again: no answer to make (`Err` is that, not a failure).
        if let Some(hit) = kept.as_deref().and_then(|k| sys.cache.get(&conn, conn.writes(), k)) {
            return Err(hit);
        }
        let viewer = crate::access::viewer(&conn, keyed(&a, key.as_deref()), token.as_deref(), &at);
        let (public, got, deps) = read_blocking(&conn, &collection, id, &params, viewer, None, true);
        // Counted before it is kept: a visitor past the budget adds nothing to the cache (a new `?offset=` each time
        // would push pages out).
        let got = metered(&a, who.as_deref(), viewer == crate::access::Viewer::Key, got);
        let kept = match (kept, &got) {
            (Some(k), Ok(v)) if !deps.contains(crate::site::CLOCK) => Some(keep(&sys, &conn, k, deps, public, v)),
            _ => None,
        };
        Ok((public, got, kept))
    })
    .await;
    let (public, result, kept) = match done {
        Ok(Err(hit)) => return from_cache(&app, hit, visitor.as_deref()),
        Ok(Ok(made)) => made,
        Err(e) => (false, Err(db(e)), None),
    };
    let mut resp = match (result, kept) {
        (Ok(_), Some((body, gz))) => {
            let mut resp = ([(header::CONTENT_TYPE, "application/json")], body).into_response();
            resp.headers_mut().insert("x-cms-cache", HeaderValue::from_static("miss"));
            if let Some(gz) = gz {
                resp.extensions_mut().insert(crate::pages::Gzipped(gz));
            }
            resp
        }
        (Ok(v), None) => Json(v).into_response(),
        (Err((s, m)), _) => error_response(s, m),
    };
    if public {
        resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    }
    resp
}

/// How long a kept answer may be served even when nothing it read changed: its `cursor` stays far from the
/// changes the feed has let go of (`feed::KEEP_DAYS`), past which asking for the changes after it fails.
const KEPT_FOR: std::time::Duration = std::time::Duration::from_secs(3600);

/// Keeps a visitor's answer under `key` with what it read (`deps`), as `conn` saw it; gives back its bytes and
/// their gzip copy, for the answer being sent.
fn keep(sys: &crate::System, conn: &Connection, key: String, deps: std::collections::BTreeSet<String>, public: bool, v: &Value) -> (Bytes, Option<Bytes>) {
    let body = serde_json::to_vec(v).unwrap_or_default();
    let mut headers = vec![(header::CONTENT_TYPE.to_string(), "application/json".to_string())];
    if public {
        headers.push((header::ACCESS_CONTROL_ALLOW_ORIGIN.to_string(), "*".to_string()));
    }
    let mut entry = crate::cache::Entry::new(200, headers, body);
    entry.items = counted(v);
    entry.until = Some(std::time::Instant::now() + KEPT_FOR);
    let bytes = entry.body.clone();
    (bytes, sys.cache.keep(conn, key, deps, entry))
}

/// A kept answer, counted against the visitor's budget as the answer it was the first time.
fn from_cache(app: &App, hit: std::sync::Arc<crate::cache::Entry>, visitor: Option<&crate::web::Visitor>) -> Response {
    match spend(app, visitor, hit.items) {
        Ok(()) => crate::pages::kept(hit, None),
        Err((s, m)) => {
            // As the answer it stands for would: a page of another site reads the refusal, not a failed request.
            let mut resp = error_response(s, m);
            if let Some((name, value)) = hit.headers.iter().find(|(name, _)| *name == header::ACCESS_CONTROL_ALLOW_ORIGIN) {
                resp.headers_mut().insert(name.clone(), value.clone());
            }
            resp
        }
    }
}

/// A live collection and what `viewer` may read of it; why not, as the answer to give. `member` is the viewer
/// when the caller already has them (the preview's stand-in, who is no stored account); not `live`: the drafted
/// collection, as an admin's preview reads it.
fn readable(conn: &Connection, name: &str, viewer: crate::access::Viewer, member: Option<&Value>, live: bool) -> Result<(crate::schema::CollectionDef, crate::access::Scope), Fail> {
    let def = if live { changes::live_def(conn, name) } else { changes::effective_def(conn, name) }.map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let scope = crate::access::read_scope(conn, &def, viewer, member).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let Some(scope) = scope else {
        // Someone who is logged in gains nothing by logging in again: they are told they may not.
        if matches!(viewer, crate::access::Viewer::Member(_)) {
            return Err((StatusCode::FORBIDDEN, format!("你的账号没有权限读集合“{name}”：它不对会员开放。")));
        }
        let why = match def.access.read {
            crate::schema::Read::Members | crate::schema::Read::Owner => "只有登录的会员能看",
            _ => "不是公开的",
        };
        return Err((StatusCode::UNAUTHORIZED, format!("集合“{name}”{why}：请登录，或在 Authorization 头里带上有效的 Bearer 密钥。")));
    };
    Ok((def, scope))
}

/// (collection is public, result, what it read: the collections, as the page cache names them). `member` and
/// `live` as `readable` takes them: the preview reads the drafts.
pub(crate) fn read_blocking(conn: &Connection, name: &str, id: Option<i64>, params: &[(String, String)], viewer: crate::access::Viewer, member: Option<&Value>, live: bool) -> (bool, Result<Value, Fail>, std::collections::BTreeSet<String>) {
    let mut deps = std::collections::BTreeSet::from([format!("c:{name}")]);
    let (def, scope) = match readable(conn, name, viewer, member, live) {
        Ok(found) => found,
        Err(e) => return (false, Err(e), deps),
    };
    let public = def.access.is_public();
    read_by(&mut deps, &scope);
    let run = || -> Result<Value, Fail> {
        // `total=false`: the list is not counted. A collection's own field called total keeps the name when it could
        // hold "false" (text, a choice, true or false); one that cannot (a number, a date, a relation, a file) leaves
        // the parameter its meaning.
        use crate::schema::FieldType as F;
        let uncounted = def.field("total").is_none_or(|f| matches!(f.kind, F::Number | F::Date | F::Relation | F::Media)) && params.iter().any(|(k, v)| k == "total" && v == "false");
        let params: Vec<(String, String)> = params.iter().filter(|(k, _)| !(uncounted && k == "total")).cloned().collect();
        let (mut q, expand) = query::parse_params(&def, &params).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        scope.apply(&mut q);
        if let Some(id) = id {
            q.filters.push(("id".into(), query::Op::Eq, json!(id)));
        } else if def.single {
            q.limit = 1;
        }
        // Taken before the list is read: a change made while it is read comes again in the changes after it.
        let cursor = crate::feed::cursor(conn).map_err(db)?;
        let (rows, total, more) = if uncounted {
            let (rows, more) = query::page(conn, &def, &q, live).map_err(db)?;
            (rows, None, more)
        } else {
            let (rows, total) = query::run(conn, &def, &q, live).map_err(db)?;
            let more = q.offset + (rows.len() as i64) < total;
            (rows, Some(total), more)
        };
        let mut items: Vec<Value> = rows.into_iter().map(query::Row::item).collect();
        expand_items(conn, &def, &mut items, &expand, viewer, member, live, &mut deps).map_err(db)?;
        let not_found = |m: String| (StatusCode::NOT_FOUND, m);
        if id.is_some() {
            items.pop().ok_or_else(|| not_found(format!("集合“{name}”里没有已发布的记录 {}。", id.unwrap_or_default())))
        } else if def.single {
            items.pop().ok_or_else(|| not_found(format!("单例集合“{name}”还没有已发布的记录。")))
        } else if let Some(total) = total {
            Ok(json!({ "items": items, "total": total, "more": more, "cursor": cursor }))
        } else {
            Ok(json!({ "items": items, "more": more, "cursor": cursor }))
        }
    };
    let got = run();
    (public, got, deps)
}

/// What a rule reads besides its own collection (`site`'s `rule_deps`): the collections it names, and the time
/// (`site::CLOCK`) when it asks it.
fn read_by(deps: &mut std::collections::BTreeSet<String>, scope: &crate::access::Scope) {
    let crate::access::Scope::Rule(rule) = scope else { return };
    deps.extend(rule.reads.iter().map(|c| format!("c:{c}")));
    if rule.by_clock {
        deps.insert(crate::site::CLOCK.into());
    }
}

/// `GET /api/v1/content/<collection>/changes?after=N`: what changed after `after` (the `cursor` of a list, or of
/// the last answer), as this reader may see it. Without `after`: nothing yet, and where to start from now.
async fn changes(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, Path(c): Path<String>, Query(p): Params, v: Option<Extension<crate::web::Visitor>>, h: HeaderMap) -> Response {
    let (key, token, at) = (bearer(&h), crate::web::members::session_token(&h), crate::web::members::sent_from(&h));
    let (public, result, keyed) = follow(app.clone(), sys, c, p, key, token, at).await;
    let result = metered(&app, v.as_deref(), keyed, result);
    let mut resp = match result {
        Ok(v) => Json(v).into_response(),
        Err((s, m)) => error_response(s, m),
    };
    if public {
        resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    }
    resp
}

/// `feed_blocking` on the blocking pool, for whoever `key` or `token` say is asking now; and whether that is a
/// valid key (whose reads are not counted).
async fn follow(app: Shared, sys: std::sync::Arc<crate::System>, c: String, p: Vec<(String, String)>, key: Option<String>, token: Option<String>, at: String) -> (bool, Result<Value, Fail>, bool) {
    tokio::task::spawn_blocking(move || {
        let conn = sys.read();
        let viewer = crate::access::viewer(&conn, keyed(&app, key.as_deref()), token.as_deref(), &at);
        let (public, got) = feed_blocking(&conn, &c, &p, viewer);
        (public, got, viewer == crate::access::Viewer::Key)
    })
    .await
    .unwrap_or_else(|e| (false, Err(db(e)), false))
}

/// The changes of a collection after the `after` in `params`, as `viewer` may see them: the records as they are
/// now (each once), the ones gone from what this reader sees, the cursor to ask from next, and whether more wait.
/// Any other parameter narrows them as it narrows a list (`?status=open`); a record that no longer matches is
/// among the gone.
fn feed_blocking(conn: &Connection, name: &str, params: &[(String, String)], viewer: crate::access::Viewer) -> (bool, Result<Value, Fail>) {
    use crate::feed;
    let (def, scope) = match readable(conn, name, viewer, None, true) {
        Ok(found) => found,
        Err(e) => return (false, Err(e)),
    };
    let public = def.access.is_public();
    let run = move || -> Result<Value, Fail> {
        let get = |k: &str| params.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        let bad = |m: String| (StatusCode::BAD_REQUEST, m);
        let limit = match get("limit") {
            None => 50,
            Some(l) => l.parse::<i64>().ok().filter(|n| (1..=feed::MAX_PAGE).contains(n)).ok_or_else(|| bad(format!("limit 必须在 1 到 {} 之间，收到 {l}。", feed::MAX_PAGE)))?,
        };
        let Some(after) = get("after") else {
            return Ok(json!({ "items": [], "removed": [], "cursor": feed::cursor(conn).map_err(db)?, "more": false }));
        };
        let after = after.parse::<i64>().ok().filter(|n| *n >= 0).ok_or_else(|| bad(format!("after 是上一次回答（或列表）里的 cursor，一个整数，收到 {after}。")))?;
        if after < feed::pruned(conn).map_err(db)? {
            return Err((StatusCode::GONE, format!("{after} 以后的变化已经不全了（变化只留 {} 天）：重新读一遍这个集合（GET /api/v1/content/{name}），用它回答里的 cursor 接着取。", feed::KEEP_DAYS)));
        }
        let rest: Vec<(String, String)> = params.iter().filter(|(k, _)| !["after", "limit"].contains(&k.as_str())).cloned().collect();
        let (mut q, expand) = query::parse_params(&def, &rest).map_err(bad)?;
        // A member who sees only their own records looks only at their own changes. One who sees records by a read
        // rule is not told what is gone: the rule is asked of a record as it is, and of one that is gone, or out of
        // the rule's reach now, telling would only say that it had been there.
        let (owner, tells) = match &scope {
            crate::access::Scope::Owner(id) => (Some(*id), true),
            crate::access::Scope::Rule(_) => (None, false),
            crate::access::Scope::All => (None, true),
        };
        scope.apply(&mut q);
        let feed::Changed { records: changed, cursor, more } = feed::changed(conn, &def.name, after, owner, limit).map_err(db)?;
        let ids: Vec<i64> = changed.iter().filter(|(_, gone)| !gone).map(|(id, _)| *id).collect();
        let rows = if ids.is_empty() {
            vec![]
        } else {
            (q.limit, q.offset, q.sort, q.ids) = (ids.len() as i64, 0, None, Some(ids));
            query::page(conn, &def, &q, true).map_err(db)?.0
        };
        let mut found: std::collections::HashMap<i64, query::Row> = rows.into_iter().map(|r| (r.id, r)).collect();
        let (mut items, mut removed) = (vec![], vec![]);
        for (id, gone) in changed {
            match found.remove(&id).filter(|_| !gone) {
                Some(row) => items.push(row.item()),
                None => removed.push(id),
            }
        }
        expand_items(conn, &def, &mut items, &expand, viewer, None, true, &mut Default::default()).map_err(db)?;
        Ok(json!({ "items": items, "removed": if tells { json!(removed) } else { Value::Null }, "cursor": cursor, "more": more }))
    };
    (public, run())
}

/// Live streams open at once, on this server.
static STREAMS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub(crate) const MAX_STREAMS: usize = 1000;
/// And how many of them one client may hold (an address, as the shield counts it): as many as the connections an
/// address may have open, so one client cannot take every slot and a classroom behind one address still fits.
pub(crate) const MAX_STREAMS_EACH: usize = 64;
static STREAMS_OF: std::sync::Mutex<std::collections::BTreeMap<String, usize>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
/// How often a stream looks for changes, and how long one stays open before the browser is made to come again.
pub(crate) const STREAM_POLL: std::time::Duration = std::time::Duration::from_secs(1);
pub(crate) const STREAM_LIFE: std::time::Duration = std::time::Duration::from_secs(3600);
/// How long a stream that has used up its client's budget of records waits before it hands out more: the shield's
/// minute.
pub(crate) const STREAM_HOLD: std::time::Duration = std::time::Duration::from_secs(60);

/// One of `STREAMS`, given back when the stream ends. A system's stream routes take theirs here too (`web::func`).
pub(crate) struct Slot(String);

impl Slot {
    /// A slot for `client`, unless the server or the client has none left.
    pub(crate) fn take(client: String) -> Option<Slot> {
        use std::sync::atomic::Ordering;
        let mut each = STREAMS_OF.lock().unwrap_or_else(|e| e.into_inner());
        let mine = each.get(&client).copied().unwrap_or(0);
        if mine >= MAX_STREAMS_EACH || STREAMS.load(Ordering::Relaxed) >= MAX_STREAMS {
            return None;
        }
        STREAMS.fetch_add(1, Ordering::Relaxed);
        each.insert(client.clone(), mine + 1);
        Some(Slot(client))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        STREAMS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        let mut each = STREAMS_OF.lock().unwrap_or_else(|e| e.into_inner());
        match each.get_mut(&self.0) {
            Some(n) if *n > 1 => *n -= 1,
            _ => {
                each.remove(&self.0);
            }
        }
    }
}

/// Where a stream is.
struct Following {
    cursor: i64,
    /// More changes wait: ask again at once.
    hurry: bool,
    done: bool,
    started: std::time::Instant,
    /// How many times this server had written when the stream last looked for itself (`Cache::writes`).
    writes: u64,
    _slot: Slot,
}

/// Where the feed is now, as this server last read it: one look serves every stream that asks within
/// `cache::FRESH`, so a thousand streams with nothing to say cost a few queries a second between them, not a
/// thousand. `None` when it could not be read.
async fn feed_now(app: &std::sync::Arc<crate::System>, writes: u64) -> Option<i64> {
    if let Some(at) = app.feed_at.fresh(writes) {
        return Some(at);
    }
    let a = app.clone();
    tokio::task::spawn_blocking(move || a.feed_at.get(writes, || crate::feed::cursor(&a.read()).ok()).map(|(at, _)| at)).await.ok().flatten()
}

/// `GET /api/v1/content/<collection>/changes/stream`: the answers of `changes` as server-sent events, for as long
/// as the connection stays open (`new EventSource(…)` in a browser). The first is sent at once, then one each
/// time something this reader sees changed. Each event's id is its cursor, so a browser that reconnects goes on
/// from where it was (`Last-Event-ID`). Who is asking is looked up again for every answer: a member who logged
/// out, or whose access went, gets an `error` event and the stream ends.
///
/// A stream looks for itself only when there may be something to see: the feed moved past its cursor (`feed_now`,
/// one look shared by all the streams), or this server wrote since it last looked (a logout is such a write).
/// What it hands out is counted by the shield as a list's records are; past the budget it waits (`STREAM_HOLD`)
/// and goes on from where it was.
// ponytail: a member logged out through another server on the same database keeps an idle stream (and is sent
// nothing) until the next change or this server's next write; look again every so often if that ever matters.
async fn stream(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, Path(c): Path<String>, Query(mut p): Params, peer: Peer, h: HeaderMap) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use futures_util::StreamExt;
    let client = crate::web::client_key(&h, peer.map(|axum::Extension(axum::extract::ConnectInfo(a))| a), crate::web::trust_proxy());
    let Some(slot) = Slot::take(client.clone()) else {
        let mut resp = error_response(StatusCode::TOO_MANY_REQUESTS, "现在开着的实时连接太多了：过一会儿再连，或者用 changes 定时来取。".into());
        resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
        return resp;
    };
    if let Some(at) = h.get("last-event-id").and_then(|v| v.to_str().ok()).filter(|v| v.parse::<i64>().is_ok()) {
        p.retain(|(k, _)| k != "after");
        p.push(("after".into(), at.to_string()));
    }
    let (key, token, at) = (bearer(&h), crate::web::members::session_token(&h), crate::web::members::sent_from(&h));
    let visitor = crate::web::Visitor(client);
    let writes = sys.cache.writes();
    // The first answer says whether this reader may follow the collection at all, before a stream is opened.
    let (public, first, keyed) = follow(app.clone(), sys.clone(), c.clone(), p.clone(), key.clone(), token.clone(), at.clone()).await;
    let first = match metered(&app, Some(&visitor), keyed, first) {
        Ok(v) => v,
        Err((s, m)) => return error_response(s, m),
    };
    let event = |v: &Value| Event::default().id(v["cursor"].to_string()).data(v.to_string());
    let start = Following { cursor: first["cursor"].as_i64().unwrap_or(0), hurry: first["more"] == true, done: false, started: std::time::Instant::now(), writes, _slot: slot };
    let later = futures_util::stream::unfold(start, move |mut f| {
        let (app, sys, c, mut p, key, token, visitor, at) = (app.clone(), sys.clone(), c.clone(), p.clone(), key.clone(), token.clone(), visitor.clone(), at.clone());
        async move {
            p.retain(|(k, _)| k != "after");
            loop {
                if f.done || f.started.elapsed() > STREAM_LIFE {
                    return None;
                }
                if !f.hurry {
                    tokio::time::sleep(STREAM_POLL).await;
                }
                // Nothing was written here and the feed is where this stream left it: nothing to look for.
                let writes = sys.cache.writes();
                if !f.hurry && writes == f.writes && feed_now(&sys, writes).await.is_some_and(|at| at <= f.cursor) {
                    continue;
                }
                f.writes = writes;
                let mut asked = p.clone();
                asked.push(("after".into(), f.cursor.to_string()));
                let (_, got, keyed) = follow(app.clone(), sys.clone(), c.clone(), asked, key.clone(), token.clone(), at.clone()).await;
                match got {
                    Ok(v) => {
                        let news = ["items", "removed"].iter().any(|k| v[k].as_array().is_some_and(|a| !a.is_empty()));
                        if !news {
                            f.cursor = v["cursor"].as_i64().unwrap_or(f.cursor);
                            f.hurry = v["more"] == true;
                            continue;
                        }
                        // Over the budget: held back, the cursor where it was, and asked for again after the wait.
                        let Ok(v) = metered(&app, Some(&visitor), keyed, Ok(v)) else {
                            tokio::time::sleep(STREAM_HOLD).await;
                            f.hurry = true;
                            continue;
                        };
                        f.cursor = v["cursor"].as_i64().unwrap_or(f.cursor);
                        f.hurry = v["more"] == true;
                        return Some((Ok::<_, std::convert::Infallible>(event(&v)), f));
                    }
                    Err((s, m)) => {
                        f.done = true;
                        let said = json!({ "ok": false, "status": s.as_u16(), "error": m });
                        return Some((Ok(Event::default().event("error").data(said.to_string())), f));
                    }
                }
            }
        }
    });
    let events = futures_util::stream::once(std::future::ready(Ok(event(&first)))).chain(later);
    let mut resp = Sse::new(events).keep_alive(KeepAlive::new().interval(std::time::Duration::from_secs(15))).into_response();
    // A proxy in front must pass each event on as it comes, not hold them back.
    resp.headers_mut().insert("x-accel-buffering", HeaderValue::from_static("no"));
    if public {
        resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    }
    resp
}

/// Replaces relation values with the target's live record, one level deep: the ones the target collection lets
/// this viewer read. The rest stay ids. Every item's targets are read together, a relation at a time: a list of a
/// hundred records asks the database what one record would.
#[allow(clippy::too_many_arguments)]
fn expand_items(conn: &Connection, def: &crate::schema::CollectionDef, items: &mut [Value], expand: &[String], viewer: crate::access::Viewer, member: Option<&Value>, live: bool, deps: &mut std::collections::BTreeSet<String>) -> Result<(), String> {
    for name in expand {
        let Some(target) = def.field(name).and_then(|f| f.target.as_deref()) else { continue };
        deps.insert(format!("c:{target}"));
        // Read as the list itself was: by the same viewer, in the preview the drafts.
        let Ok(tdef) = (if live { changes::live_def(conn, target) } else { changes::effective_def(conn, target) }) else { continue };
        let Some(scope) = crate::access::read_scope(conn, &tdef, viewer, member)? else { continue };
        read_by(deps, &scope);
        let mut ids: Vec<i64> = items
            .iter()
            .flat_map(|item| match &item[name] {
                Value::Array(a) => a.iter().filter_map(Value::as_i64).collect::<Vec<_>>(),
                v => v.as_i64().into_iter().collect(),
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let found: std::collections::HashMap<i64, Value> = crate::access::visible_rows(conn, &tdef, &scope, &ids, live)?
            .into_iter()
            .map(|r| {
                let mut out = r.doc;
                out["id"] = json!(r.id);
                (r.id, out)
            })
            .collect();
        let fetch = |v: &Value| v.as_i64().and_then(|id| found.get(&id).cloned()).unwrap_or_else(|| v.clone());
        for item in items.iter_mut() {
            item[name] = match &item[name] {
                Value::Array(a) => Value::Array(a.iter().map(fetch).collect()),
                v => fetch(v),
            };
        }
    }
    Ok(())
}

async fn serve(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, Path(name): Path<String>, Query(p): Params, h: HeaderMap) -> Response {
    // Another system's are under `~<its name>/` (`System::upload_url`), the site's right here.
    let name = match name.strip_prefix('~') {
        Some(rest) => match rest.strip_prefix(&format!("{}/", sys.name)).filter(|_| sys.name != crate::systems::SITE) {
            Some(name) => name.to_string(),
            None => return error_response(StatusCode::NOT_FOUND, "文件不存在：请检查 /uploads/ 后面的文件名。".into()),
        },
        None => name,
    };
    if let Some(own) = name.strip_prefix(&format!("{}/", media::MEMBER_DIR)) {
        return member_file(app, sys, own.to_string(), h).await;
    }
    // `?w=640`: a copy no wider than that (one of media::WIDTHS); anything else is the original.
    let width = p.iter().find(|(k, _)| k == "w").and_then(|(_, v)| v.parse::<u32>().ok());
    let found = tokio::task::spawn_blocking(move || match width {
        Some(w) => media::thumb(&sys, &name, w),
        None => media::read(&sys, &name),
    })
    .await
    .ok()
    .flatten();
    let Some((bytes, content_type)) = found else {
        return error_response(StatusCode::NOT_FOUND, "文件不存在：请检查 /uploads/ 后面的文件名。".into());
    };
    let mut resp = bytes.into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if content_type == "application/pdf" || content_type == media::DOWNLOAD {
        h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    }
    resp
}

/// `/uploads/m/<name>`: a member's file, for them, an admin, a key, or whoever may read a live record that holds
/// it. Anyone else is told it is not there, as for a name that never was.
async fn member_file(app: Shared, sys: std::sync::Arc<crate::System>, name: String, h: HeaderMap) -> Response {
    let key = bearer(&h);
    let token = crate::web::members::session_token(&h);
    let at = crate::web::members::sent_from(&h);
    let found = tokio::task::spawn_blocking(move || {
        // Who is asking and what they may read is looked up, never written: a reader's work.
        let conn = sys.read();
        let (owner, bytes, content_type) = media::read_member_file(&sys, &conn, &name)?;
        let viewer = crate::access::viewer(&conn, keyed(&app, key.as_deref()), token.as_deref(), &at);
        let open = match viewer {
            crate::access::Viewer::Key => true,
            crate::access::Viewer::Member(id) if id == owner => true,
            _ if crate::web::session::from_cookie(&app.ledger().read(), &h).is_some() => true,
            _ => holders(&conn, &name).into_iter().any(|(id, collection)| read_blocking(&conn, &collection, Some(id), &[], viewer, None, true).1.is_ok()),
        };
        open.then_some((bytes, content_type))
    })
    .await
    .ok()
    .flatten();
    let Some((bytes, content_type)) = found else {
        return error_response(StatusCode::NOT_FOUND, "文件不存在：请检查 /uploads/ 后面的文件名。".into());
    };
    let mut resp = bytes.into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    // Who may open it is asked every time: nothing on the way may keep a copy for the next one asking.
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if content_type == "application/pdf" || content_type == media::DOWNLOAD {
        h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    }
    resp
}

/// Live records that hold the member's file `name`: (id, collection).
// ponytail: the first 20 are asked; a file put in more records than that opens for readers of those 20.
fn holders(conn: &Connection, name: &str) -> Vec<(i64, String)> {
    let found = conn
        .prepare("SELECT r.id, r.collection FROM file_uses u JOIN records r ON r.id = u.record WHERE u.name = ?1 AND r.published IS NOT NULL ORDER BY r.id LIMIT 20")
        .and_then(|mut st| st.query_map([name], |r| Ok((r.get(0)?, r.get(1)?)))?.collect());
    found.unwrap_or_default()
}

/// `POST /api/v1/media`: one multipart field named `file`.
async fn upload(State(app): State<Shared>, Extension(Sys(sys)): Extension<Sys>, headers: HeaderMap, form: Multipart) -> Response {
    let key = bearer(&headers);
    let a = app.clone();
    let authed = tokio::task::spawn_blocking(move || key.and_then(|k| actor_from_key(&a.ledger().read(), &k))).await.ok().flatten();
    let Some(actor) = authed else {
        return error_response(StatusCode::UNAUTHORIZED, "上传需要密钥：请在 Authorization 头里带上有效的 Bearer 密钥。".into());
    };
    if !actor.can(Scope::Write) {
        return error_response(StatusCode::FORBIDDEN, format!("“{}”没有权限上传：需要 write 权限。", actor.name));
    }
    let (name, bytes) = match one_file(form).await {
        Ok(f) => f,
        Err(refused) => return *refused,
    };
    match tokio::task::spawn_blocking(move || media::store_upload(&sys, &name, &bytes).map(|path| media::stored(&sys, path))).await {
        Ok(Ok(kept)) => Json(json!({ "ok": true, "result": kept })).into_response(),
        Ok(Err(e)) => error_response(StatusCode::BAD_REQUEST, e),
        Err(e) => error_response(StatusCode::INTERNAL_SERVER_ERROR, format!("保存文件失败：{e}")),
    }
}

/// The one file of an upload form, in a multipart field named `file`: (the name it was sent under, its bytes).
pub async fn one_file(mut form: Multipart) -> Result<(String, Vec<u8>), Box<Response>> {
    let bad = |e: axum::extract::multipart::MultipartError| Box::new(error_response(e.status(), format!("读取上传内容失败：{}。", e.body_text())));
    let mut file: Option<(String, Vec<u8>)> = None;
    loop {
        let field = match form.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => return Err(bad(e)),
        };
        if field.name() != Some("file") {
            continue;
        }
        if file.is_some() {
            return Err(Box::new(error_response(StatusCode::BAD_REQUEST, "一次只能上传一个文件：请只带一个名为 file 的字段。".into())));
        }
        let name = field.file_name().unwrap_or("upload").to_string();
        match field.bytes().await {
            Ok(b) => file = Some((name, b.to_vec())),
            Err(e) => return Err(bad(e)),
        }
    }
    file.ok_or_else(|| Box::new(error_response(StatusCode::BAD_REQUEST, "没有收到文件：请用 multipart 表单，把文件放在名为 file 的字段里。".into())))
}

// ---- tools over REST and MCP ----

/// Whether `key` is one the ledger knows, not revoked.
fn keyed(app: &crate::App, key: Option<&str>) -> bool {
    key.is_some_and(|k| actor_from_key(&app.ledger().read(), k).is_some())
}

/// The actor behind the request's key, or a 401 response. A key is looked up by a reader: a wrong one is refused,
/// and the list of tools given, without waiting for the writer. (A tool then takes the writer itself.)
pub(crate) async fn actor(app: &Shared, headers: &HeaderMap) -> Result<Actor, Box<Response>> {
    let key = bearer(headers);
    let a = app.clone();
    tokio::task::spawn_blocking(move || key.and_then(|k| actor_from_key(&a.ledger().read(), &k)))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| Box::new(error_response(StatusCode::UNAUTHORIZED, "缺少或无效的密钥：请在 Authorization 头里带上 Bearer 密钥。".into())))
}

/// Runs one tool on the blocking pool. Tool errors are `Err(message)`.
async fn run_tool(app: &Shared, actor: Actor, name: String, args: Value) -> Result<Value, String> {
    let a = app.clone();
    tokio::task::spawn_blocking(move || tools::call(&a, &actor, &name, args))
        .await
        .unwrap_or_else(|e| Err(format!("服务器内部错误：{e}")))
}

fn scope_name(scope: Scope) -> String {
    serde_json::to_value(scope).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

async fn list_tools(State(app): State<Shared>, headers: HeaderMap) -> Response {
    let actor = match actor(&app, &headers).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    let list: Vec<Value> = tools::specs()
        .iter()
        .filter(|s| actor.can(s.scope) && tools::offered(&actor, s.name))
        .map(|s| json!({ "name": s.name, "description": s.description, "scope": scope_name(s.scope), "inputSchema": s.schema }))
        .collect();
    Json(json!({ "ok": true, "tools": list })).into_response()
}

async fn call_tool(State(app): State<Shared>, Path(name): Path<String>, headers: HeaderMap, body: axum::body::Body) -> Response {
    let actor = match actor(&app, &headers).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    let body = match read_body(body, TOOL_CALL).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let args: Value = if body.is_empty() {
        Value::Null
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => return error_response(StatusCode::BAD_REQUEST, format!("请求体不是合法的 JSON：{e}。请发送一个 JSON 对象作为工具参数。")),
        }
    };
    match run_tool(&app, actor, name, args).await {
        Ok(result) => Json(json!({ "ok": true, "result": result })).into_response(),
        Err(e) => error_response(StatusCode::BAD_REQUEST, e),
    }
}

/// `POST /api/v1/site/bundle?note=…&replace=1`: a zip as the raw body, for bundles too large for a tool call; or
/// `?upload=<id>`, a zip sent in parts before (`upload_start`).
/// The same tool, the same rules and scope check as `upload_site_bundle`.
async fn site_bundle(State(app): State<Shared>, Query(p): Params, headers: HeaderMap, body: axum::body::Body) -> Response {
    use base64::Engine;
    let actor = match actor(&app, &headers).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    let param = |k: &str| p.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
    // A zip sent in parts is named by its id alone: a body besides it is refused unread, as the tool refuses both.
    let limit = if param("upload").is_empty() { crate::site::MAX_BUNDLE_BYTES } else { 0 };
    let body = match read_body(body, limit).await {
        Ok(b) => b,
        Err(_) if limit == 0 => return error_response(StatusCode::BAD_REQUEST, "给 zip_base64（zip 的 base64），或者 upload（分段传完的压缩包的 id），只给一个。".into()),
        Err(r) => return *r,
    };
    let replace = matches!(param("replace").as_str(), "1" | "true");
    let hand = matches!(param("replace_hand_edits").as_str(), "1" | "true");
    let system = Some(param("system")).filter(|s| !s.is_empty());
    // A zip sent in parts before (`upload_start`) is named by its id; else the body is the zip.
    let (zip, upload) = match param("upload") {
        id if !id.is_empty() => (String::new(), id),
        _ => (base64::engine::general_purpose::STANDARD.encode(&body), String::new()),
    };
    let args = json!({ "system": system, "zip_base64": zip, "upload": upload, "note": param("note"), "replace": replace, "replace_hand_edits": hand });
    match run_tool(&app, actor, "upload_site_bundle".into(), args).await {
        Ok(result) => Json(json!({ "ok": true, "result": result })).into_response(),
        Err(e) => error_response(StatusCode::BAD_REQUEST, e),
    }
}

/// `POST /api/v1/ends/wrap?end=…&title=…&note=…&replace=1`: a project's zip as the raw body, wrapped into a surface.
/// The same tool, the same rules and scope check as `wrap_project`.
async fn wrap_project(State(app): State<Shared>, Query(p): Params, headers: HeaderMap, body: axum::body::Body) -> Response {
    use base64::Engine;
    let actor = match actor(&app, &headers).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    let param = |k: &str| p.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    // A zip sent in parts is named by its id alone: a body besides it is refused unread, as `site_bundle` does.
    let limit = if param("upload").is_some() { 0 } else { crate::blobs::MAX_ONE_REQUEST };
    let body = match read_body(body, limit).await {
        Ok(b) => b,
        Err(_) if limit == 0 => return error_response(StatusCode::BAD_REQUEST, "给 zip_base64（zip 的 base64），或者 upload（分段传完的压缩包的 id），只给一个。".into()),
        Err(r) => return *r,
    };
    let yes = |k: &str| matches!(param(k).as_deref(), Some("1" | "true"));
    // A zip sent in parts before (`upload_start`) is named by its id; else the body is the zip.
    let (zip, upload) = match param("upload") {
        Some(id) => (String::new(), id),
        None => (base64::engine::general_purpose::STANDARD.encode(&body), String::new()),
    };
    let args = json!({
        "system": param("system"), "end": param("end").unwrap_or_default(), "title": param("title"), "note": param("note").unwrap_or_default(),
        "zip_base64": zip, "upload": upload, "replace": yes("replace"), "replace_hand_edits": yes("replace_hand_edits"),
    });
    match run_tool(&app, actor, "wrap_project".into(), args).await {
        Ok(result) => Json(json!({ "ok": true, "result": result })).into_response(),
        Err(e) => error_response(StatusCode::BAD_REQUEST, e),
    }
}

/// A raw body, read only once its sender has a valid key (a body read by the extractor would be held before the
/// key is looked at): at most `limit` bytes.
async fn read_body(body: axum::body::Body, limit: usize) -> Result<Bytes, Box<Response>> {
    axum::body::to_bytes(body, limit)
        .await
        .map_err(|_| {
            let more = match crate::blobs::rows_only() {
                true => format!("这个版本一个压缩包最多 {} MB，比一次请求大的分段传（POST /api/v1/uploads）", crate::site::MAX_BUNDLE_BYTES >> 20),
                false => "更大的 zip 请分段传（POST /api/v1/uploads）".to_string(),
            };
            Box::new(error_response(StatusCode::PAYLOAD_TOO_LARGE, format!("请求体超过 {} MB，或没有传完：{more}。", limit >> 20)))
        })
}

/// Who sends a zip in parts, and into which system (`system`, else their own): one who may wrap a project there.
async fn uploader(app: &Shared, headers: &HeaderMap, p: &[(String, String)]) -> Result<(Actor, std::sync::Arc<crate::System>), Box<Response>> {
    let actor = actor(app, headers).await?;
    if !actor.can(Scope::Structure) {
        return Err(Box::new(error_response(StatusCode::FORBIDDEN, format!("“{}”没有权限包进项目：需要 structure 权限。", actor.name))));
    }
    let named = p.iter().find(|(n, _)| n == "system").map(|(_, v)| v.as_str());
    match crate::systems::for_actor(app, &actor, named) {
        Ok(sys) => Ok((actor, sys)),
        Err(e) => Err(Box::new(error_response(StatusCode::NOT_FOUND, e))),
    }
}

/// `POST /api/v1/uploads?system=…` `{"size": bytes, "name": "site.zip"}`: a zip too large for one request starts
/// coming in in parts. Answers its id and the size of a part; then `PUT /api/v1/uploads/{id}?at=<offset>` with
/// each part in order, and `POST /api/v1/ends/wrap?upload=<id>&…` once all are there.
async fn upload_start(State(app): State<Shared>, Query(p): Params, headers: HeaderMap, body: axum::body::Body) -> Response {
    let (actor, sys) = match uploader(&app, &headers, &p).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    let body = match read_body(body, MIB).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let said: Value = serde_json::from_slice(&body).unwrap_or_default();
    let (size, name) = (said["size"].as_u64().unwrap_or(0), said["name"].as_str().unwrap_or("project.zip").to_string());
    match tokio::task::spawn_blocking(move || crate::blobs::start(&sys, &actor.name, size, &name)).await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(id) => Json(json!({ "ok": true, "id": id, "part": crate::blobs::PART })).into_response(),
        Err(e) => error_response(StatusCode::BAD_REQUEST, e),
    }
}

/// The answer to a piece of an upload (`blobs::append`), here and in the admin: the length its bytes have now, 409
/// when the piece did not continue where they end.
pub(crate) fn appended(a: crate::blobs::Appended) -> Response {
    match a {
        crate::blobs::Appended::Done(n) => Json(json!({ "ok": true, "length": n })).into_response(),
        crate::blobs::Appended::Elsewhere(n) => (StatusCode::CONFLICT, Json(json!({ "ok": false, "length": n, "error": "这一段接不上：从 length 接着传。" }))).into_response(),
        crate::blobs::Appended::Refused(e) => error_response(StatusCode::BAD_REQUEST, e),
    }
}

/// `PUT /api/v1/uploads/{id}?at=<offset>`: the next part, as the raw body.
async fn upload_part(State(app): State<Shared>, Path(id): Path<String>, Query(p): Params, headers: HeaderMap, body: axum::body::Body) -> Response {
    let (actor, sys) = match uploader(&app, &headers, &p).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    let Some(at) = p.iter().find(|(n, _)| n == "at").and_then(|(_, v)| v.parse().ok()) else {
        return error_response(StatusCode::BAD_REQUEST, "要说这一段从第几个字节接着传：?at=<offset>。".into());
    };
    appended(crate::blobs::append(sys, actor.name, id, at, body).await)
}

/// `GET /api/v1/uploads/{id}`: how many bytes of it are here, of how many.
async fn upload_length(State(app): State<Shared>, Path(id): Path<String>, Query(p): Params, headers: HeaderMap) -> Response {
    let (actor, sys) = match uploader(&app, &headers, &p).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    match crate::blobs::status(&sys, &actor.name, &id) {
        Ok((up, len, _)) => Json(json!({ "ok": true, "length": len, "size": up.size, "name": up.name })).into_response(),
        Err(e) => error_response(StatusCode::NOT_FOUND, e),
    }
}

// Protocol revisions checked against https://modelcontextprotocol.io/docs/2026-07-28/learn/versioning on 2026-11-23.
// 2026-07-28 has no initialize handshake: clients send tools/list and tools/call directly, which this stateless
// endpoint accepts. Older clients open with initialize and one of the handshake revisions.
const MCP_LATEST: &str = "2026-07-28";
const MCP_HANDSHAKE: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

fn rpc_result(id: &Value, result: Value) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

fn rpc_error(id: &Value, code: i64, message: String) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })).into_response()
}

async fn mcp(State(app): State<Shared>, headers: HeaderMap, body: axum::body::Body) -> Response {
    let actor = match actor(&app, &headers).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    let body = match read_body(body, TOOL_CALL).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return rpc_error(&Value::Null, -32700, format!("请求不是合法的 JSON：{e}")),
    };
    if req.is_array() {
        return rpc_error(&Value::Null, -32600, "不支持 JSON-RPC 批量请求：请一次发送一个请求。".into());
    }
    // A request without an id is a notification: nothing to answer.
    let Some(id) = req.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let info = json!({ "name": "cms-harness", "version": crate::upgrade::me() });
    match req["method"].as_str().unwrap_or_default() {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let version = MCP_HANDSHAKE.iter().find(|v| **v == asked).copied().unwrap_or(MCP_HANDSHAKE[0]);
            rpc_result(&id, json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": info,
                "instructions": "这是一个让 AI 搭系统、改系统的后台（网站、前端的后端、数据、会员）。所有修改先存为草稿，发布需要带 publish 权限的密钥。开始做事之前先调用 get_guide 读一遍这里的做事说明：怎么接进一个现成的前端、照着它长出后端、怎么试、怎么发布。"
            }))
        }
        "server/discover" => {
            let mut versions = vec![MCP_LATEST];
            versions.extend(MCP_HANDSHAKE);
            rpc_result(&id, json!({ "supportedVersions": versions, "capabilities": { "tools": {} }, "serverInfo": info }))
        }
        "ping" => rpc_result(&id, json!({})),
        "tools/list" => {
            let list: Vec<Value> = tools::specs()
                .iter()
                .filter(|s| actor.can(s.scope) && tools::offered(&actor, s.name))
                .map(|s| json!({ "name": s.name, "description": s.description, "inputSchema": s.schema }))
                .collect();
            rpc_result(&id, json!({ "tools": list }))
        }
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default().to_string();
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            // A failed tool is a normal result flagged isError, so the model can read the message and retry.
            let (text, is_error) = match run_tool(&app, actor, name, args).await {
                Ok(v) => (v.to_string(), false),
                Err(e) => (e, true),
            };
            rpc_result(&id, json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
        }
        other => rpc_error(&id, -32601, format!("Method not found: {other}")),
    }
}

