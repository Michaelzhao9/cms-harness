//! What a wrapped Next.js project's own server answers (`crate::node`), on the live site only: its pages made on
//! each request, the requests its router makes for them, and its server actions (`Next-Action`). Asked after the
//! system's routes and functions and before a page is looked for; a file at the address is sent instead. Never
//! through the kept pages (`pages`): the server's answer goes as it comes, piece by piece.

use super::address::Moved;
use crate::ends::Door;
use crate::site::{Blob, Mode};
use crate::Shared;
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::Semaphore;

/// The header Next's server actions are posted with.
const ACTION: &str = "next-action";
/// How a message is framed on one connection: never handed on.
const HOP: [&str; 9] = ["connection", "keep-alive", "transfer-encoding", "te", "trailer", "upgrade", "proxy-connection", "proxy-authenticate", "proxy-authorization"];
/// The most of a server action's body held to be sent on (Next's own limit is 1 MB unless the project raises it).
const MAX_ACTION: usize = 16 << 20;
/// Server actions held at once (`MAX_ACTION` each), and requests at the projects' servers at once.
const MOST_ACTIONS: usize = 8;
const MOST_AT_ONCE: usize = 256;
/// The longest a server action's body takes to come in, and a server takes to begin its answer.
const WAIT: Duration = Duration::from_secs(60);
/// What a proxy says of the visitor: never as the visitor sent it (`forward` sets it).
const FORWARDED: [&str; 6] = ["forwarded", "x-forwarded-for", "x-forwarded-host", "x-forwarded-proto", "x-forwarded-port", "x-real-ip"];
/// The first part of an address that is the harness's own, never the project's server's.
const NEVER: [&str; 9] = ["api", "admin", "_hc", "mcp", "uploads", "_server", "_fn", "account", "_r"];

/// The request answered by the project's server, or handed back when it is not that server's. Its surface's door
/// first, as for its pages and functions: a visitor goes to log in, a member it does not let in is told so.
pub async fn page(app: &Shared, req: Request) -> Result<Response, Box<Request>> {
    let sys = super::Sys::of(app, req.extensions());
    if !crate::node::on(&sys.name) {
        return Err(Box::new(req));
    }
    let action = req.method() == Method::POST && req.headers().contains_key(ACTION);
    if !action && !matches!(*req.method(), Method::GET | Method::HEAD) {
        return Err(Box::new(req));
    }
    let stored = req.uri().path().to_string();
    // On a surface's own address, the address as its front end asked it, and the surface. Under a folder of the
    // site's address, the server's pages would ask for their files from the root, where they are not: not sent.
    let (end, asked) = match req.extensions().get::<Moved>() {
        Some(Moved(from)) => (stored.trim_start_matches('/').split('/').next().unwrap_or_default().to_string(), from.split(['?', '#']).next().unwrap_or("/").to_string()),
        None => (String::new(), stored.clone()),
    };
    let first = asked.trim_start_matches('/').split('/').next().unwrap_or_default();
    if NEVER.contains(&first) || crate::func::is_fn_path(asked.trim_start_matches('/')) || asked.starts_with("/_next/static/") || asked.starts_with("/_next/image") {
        return Err(Box::new(req));
    }
    let token = crate::auth::cookie_value(req.headers(), crate::members::COOKIE);
    let (e, a, at) = (end.clone(), asked.clone(), stored.clone());
    let found = super::reading(sys.clone(), move |s, conn| {
        let (blob, meta) = crate::node::bundle(conn, Mode::Live, &s.site_files(), &e)?;
        let rel = at.trim_start_matches('/');
        let member = token.filter(|_| crate::members::login_enabled(conn, false)).and_then(|t| crate::members::at(conn, &t, &at)).map(|m| crate::members::member_json(&m));
        // What the harness answers itself, on the address the visitor asked (on a surface's own address, what the
        // surface does not have is the site's).
        if crate::pages::harness_answers(conn, &a, member.as_ref()) {
            return None;
        }
        if !action && !(meta.pages.iter().any(|p| crate::node::matches(p, &a)) && !crate::pages::candidates(rel).iter().any(|c| crate::site::exists(conn, Mode::Live, c))) {
            return None;
        }
        Some(match crate::ends::door(conn, &crate::ends::load(conn, false), rel, member.as_ref()) {
            Door::Open => Ok((blob, meta)),
            closed => Err(closed),
        })
    })
    .await;
    match found {
        Ok(Some(Ok((blob, meta)))) => Ok(forward(app, &sys, &end, &blob, &meta, &asked, req).await),
        Ok(Some(Err(closed))) => Ok(door(closed, action, &stored, &req)),
        _ => Err(Box::new(req)),
    }
}

/// A surface's door closed to this request: as its pages answer (`pages::Visit::route`), or for a server action
/// as its functions do (`calls::admit`).
fn door(closed: Door, action: bool, path: &str, req: &Request) -> Response {
    let (status, body) = match (closed, action) {
        (Door::Login, true) => (StatusCode::UNAUTHORIZED, "请先登录。".to_string()),
        (Door::Login, false) => {
            let next: String = path.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
            return (StatusCode::SEE_OTHER, [(header::LOCATION, format!("/account/login?next={next}"))]).into_response();
        }
        (_, true) => (StatusCode::FORBIDDEN, "你的账号不能用这个功能。".to_string()),
        (_, false) => (StatusCode::FORBIDDEN, crate::i18n::tr(crate::i18n::for_visitor(req.headers(), req.uri().query()), "你的账号不能进入这里。").into_owned()),
    };
    (status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], body).into_response()
}

/// The request sent to the server and its answer sent back as it comes: its status, its headers (but a cookie of
/// the harness's own, `func::harness_cookie`), its redirects. What it is sent of the request: what a function is
/// shown of it (`func::hidden_header`, `func::cookie_header`), with the visitor's `Host` (Next checks a server
/// action's `Origin` against it).
async fn forward(app: &Shared, sys: &Arc<crate::System>, end: &str, blob: &Blob, meta: &crate::node::Meta, asked: &str, req: Request) -> Response {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            // Node closes a connection it has had nothing on for 5 s: each request on a new one.
            .pool_max_idle_per_host(0)
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("http client")
    });
    // Held until the answer has been sent on: past that many, a visitor is told to come back.
    static AT_ONCE: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(MOST_AT_ONCE)));
    static ACTIONS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(MOST_ACTIONS)));
    let Ok(held) = AT_ONCE.clone().try_acquire_owned() else { return down(StatusCode::SERVICE_UNAVAILABLE, None) };
    let port = match crate::node::port(app, sys, end, blob, meta).await {
        Ok(p) => p,
        // Why is in the log already (`node::port`), once, not for every request that waits.
        Err(_) => return down(StatusCode::SERVICE_UNAVAILABLE, None),
    };
    let (parts, body) = req.into_parts();
    let query = parts.uri.query().map_or_else(String::new, |q| format!("?{q}"));
    let mut headers = HeaderMap::new();
    for (name, value) in &parts.headers {
        let n = name.as_str();
        if HOP.contains(&n) || FORWARDED.contains(&n) || n == "content-length" || crate::func::hidden_header(n, &String::from_utf8_lossy(value.as_bytes())) {
            continue;
        }
        if name == header::COOKIE {
            let kept = kept_cookies(value.as_bytes());
            if let (false, Ok(v)) = (kept.is_empty(), HeaderValue::from_bytes(&kept)) {
                headers.append(header::COOKIE, v);
            }
            continue;
        }
        headers.append(name.clone(), value.clone());
    }
    // What a proxy says of the visitor, from what the harness knows, never from what the visitor sent.
    let peer = parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    if let Some(ip) = super::visitor_ip(&parts.headers, peer, super::trust_proxy()).and_then(|ip| HeaderValue::from_str(&ip.to_string()).ok()) {
        headers.insert("x-forwarded-for", ip);
    }
    if let Some(host) = parts.headers.get(header::HOST) {
        headers.insert("x-forwarded-host", host.clone());
    }
    let secure = parts.extensions.get::<super::Address>().map_or(app.origin.starts_with("https://"), |a| a.secure());
    headers.insert("x-forwarded-proto", HeaderValue::from_static(if secure { "https" } else { "http" }));
    let mut ask = CLIENT.request(parts.method.clone(), format!("http://127.0.0.1:{port}{asked}{query}")).headers(headers);
    // Held until the server has taken the body (its answer begins).
    let mut _buffering = None;
    if parts.method == Method::POST {
        let Ok(permit) = ACTIONS.clone().try_acquire_owned() else { return down(StatusCode::SERVICE_UNAVAILABLE, None) };
        _buffering = Some(permit);
        match tokio::time::timeout(WAIT, axum::body::to_bytes(body, MAX_ACTION)).await {
            Ok(Ok(bytes)) => ask = ask.body(bytes),
            Ok(Err(_)) => return (StatusCode::PAYLOAD_TOO_LARGE, format!("提交的内容太大：最多 {} MB。", MAX_ACTION >> 20)).into_response(),
            Err(_) => return (StatusCode::REQUEST_TIMEOUT, "提交的内容没有传完。").into_response(),
        }
    }
    // Until its answer begins; the answer itself may stream for as long as the page takes.
    let answer = match tokio::time::timeout(WAIT, ask.send()).await {
        Ok(Ok(a)) => a,
        // Without the address: its query may carry a one-time token.
        Ok(Err(e)) => return down(StatusCode::BAD_GATEWAY, Some(&e.without_url().to_string())),
        Err(_) => return down(StatusCode::GATEWAY_TIMEOUT, Some(&format!("{} 秒没有开始回答", WAIT.as_secs()))),
    };
    drop(_buffering);
    let mut out = Response::builder().status(answer.status());
    for (name, value) in answer.headers() {
        let cookie_of_ours = name == header::SET_COOKIE && crate::func::harness_cookie(&String::from_utf8_lossy(value.as_bytes().split(|b| *b == b'=').next().unwrap_or_default()));
        if !HOP.contains(&name.as_str()) && !cookie_of_ours {
            out = out.header(HeaderName::from(name), value.clone());
        }
    }
    let pieces = futures_util::stream::unfold(Some((answer, held)), |state| async move {
        let (mut answer, held) = state?;
        match answer.chunk().await {
            Ok(Some(piece)) => Some((Ok(piece), Some((answer, held)))),
            Ok(None) => None,
            Err(e) => Some((Err(e.without_url()), None)),
        }
    });
    out.body(axum::body::Body::from_stream(pieces)).unwrap_or_else(|e| down(StatusCode::BAD_GATEWAY, Some(&e.to_string())))
}

/// A `Cookie` header's bytes as the project's server is sent them: the harness's own cookies (`func::harness_cookie`)
/// taken out, the rest as they came, whatever bytes they hold.
fn kept_cookies(raw: &[u8]) -> Vec<u8> {
    let theirs = |c: &&[u8]| !c.is_empty() && !crate::func::harness_cookie(&String::from_utf8_lossy(c.split(|b| *b == b'=').next().unwrap_or_default()));
    raw.split(|b| *b == b';').map(<[u8]>::trim_ascii).filter(theirs).collect::<Vec<_>>().join(b"; ".as_slice())
}

/// The server did not answer: said in a line to the visitor without why, and why in the log.
fn down(status: StatusCode, why: Option<&str>) -> Response {
    if let Some(why) = why {
        eprintln!("Next.js 服务器没有回答（{status}）：{why}");
    }
    let headers = [(header::CONTENT_TYPE, "text/plain; charset=utf-8"), (header::CACHE_CONTROL, "no-store"), (header::RETRY_AFTER, "2")];
    (status, headers, "这个页面由网站自己的服务器来做，它现在没有回答：请稍后再打开。").into_response()
}

/// In the preview, a page the project's server makes on each request (`path`, as the preview asks it): it is made
/// only on the live site, from what is published. The preview says so, and asks no server: what it would show is
/// the live release's, and a page's own server may write.
pub fn in_preview(sys: &crate::System, conn: &crate::db::Connection, path: &str) -> Option<Response> {
    if !crate::node::on(&sys.name) {
        return None;
    }
    let rel = path.trim_start_matches('/');
    let ends = crate::ends::load(conn, true);
    let (end, asked) = match crate::ends::of(&ends, rel) {
        Some(e) => (e.name.clone(), format!("/{}", rel.strip_prefix(e.name.as_str()).unwrap_or_default().trim_start_matches('/'))),
        None => (String::new(), path.to_string()),
    };
    let (_, meta) = crate::node::bundle(conn, Mode::Preview, &sys.site_files(), &end)?;
    let page = meta.pages.iter().any(|p| crate::node::matches(p, &asked)) && !crate::pages::candidates(rel).iter().any(|c| crate::site::exists(conn, Mode::Preview, c));
    let note = "<!DOCTYPE html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>发布以后才有</title>\
        <p style=\"font:16px/1.6 system-ui,sans-serif;max-width:36em;margin:3em auto\">这个页面每次有人打开时，由项目自己的 Next.js 服务器现做。\
        预览里不运行它：发布以后，在线上的地址打开。</p></html>";
    page.then(|| ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], note).into_response())
}
