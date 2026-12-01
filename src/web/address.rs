//! Where the admin lives. one address (the default): site and admin on the site's address (`HC_ORIGIN`).
//! separate addresses: the site there, the admin on its own origin such as `https://admin.example.com`, routed by Host.
//! Chosen in Settings → Address (saved as `site_settings.admin_origin`), overridden by `HC_ADMIN_ORIGIN`, and
//! recoverable with `cms-harness admin-origin off`. A running server reads the choice again at least every
//! `cache::FRESH`, so the command applies to it without a restart.

use super::content;
use super::session::AdminUser;
use crate::{App, Shared};
use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Extension;
use rand::{rngs::OsRng, RngCore};
use crate::db::Connection;
use std::time::{Duration, Instant};

/// How long the old address keeps answering for the admin after a switch.
pub const GRACE: Duration = Duration::from_secs(600);

/// The address facts of one request, set by the front middleware for every handler.
#[derive(Clone, Debug)]
pub struct Address {
    /// The admin's own origin in separate mode.
    pub admin: Option<String>,
    /// The origin this request reached us at: the admin origin on its host, a surface's own (surfaces on subdomains), else the
    /// site's. A browser's write must come from it.
    pub here: String,
    /// surfaces on subdomains on a real domain: the site's host, so that a member's login holds on every surface's address.
    pub shared: Option<String>,
}

impl Address {
    /// Admin cookies get `Secure` on an https admin address.
    pub fn secure(&self) -> bool {
        self.here.starts_with("https://")
    }

    /// `; Domain=<site host>` for a member's cookies when they are to reach every surface's address.
    pub fn domain(&self) -> String {
        self.shared.as_ref().map_or_else(String::new, |h| format!("; Domain={h}"))
    }
}

/// surfaces on subdomains: the origin a request reached a surface at, when `plan` put it there.
#[derive(Clone, Debug)]
pub struct EndHost(pub String);

/// A request `plan` moved into its surfaces's folder: the path and query it came with, for what the surface does not have.
#[derive(Clone, Debug)]
pub struct Moved(pub String);

/// What the front door does with a request's host.
pub enum Plan {
    /// Nothing: it goes on as it came.
    Stay,
    /// Somewhere else, the same request.
    Redirect(String),
    /// A subdomain of the site no surface has.
    Missing,
    /// On a surface's own address (`EndHost`); with a path, moved into its folder (`Moved`).
    End { origin: String, path: Option<String> },
}

/// Paths every address answers alike: the API, uploads, member accounts, the server's own, a form's post.
fn shared_path(method: &Method, path: &str) -> bool {
    let under = |p: &str| path == p || path.starts_with(&format!("{p}/"));
    under("/api") || under("/uploads") || under("/account") || under("/_hc") || path == "/mcp" || path == "/sitemap.xml" || path == "/robots.txt"
        || (*method == Method::POST && path.matches('/').count() == 2 && path.ends_with("/new"))
}

/// surfaces on subdomains, decided from the request's host. On: the site's own host sends a surface's old folder address
/// (`/teacher/…`) to the surface's own (`teacher.example.com/…`), and a surface's host serves its folder at the root:
/// `/x` there is `/teacher/x` here, its own paths and the shared ones (`shared_path`) are as they are, the admin
/// and record links go to the site. Off: a surface's host sends everything back to its folder on the site.
pub fn plan(app: &App, host: &str, method: &Method, path: &str, query: Option<&str>) -> Plan {
    let site = host_key(&app.origin);
    let host = host_key(host);
    let q = query.map_or(String::new(), |q| format!("?{q}"));
    let on = crate::ends::on_subdomains(app);
    if host == site {
        if !on || side(path) != Side::Site || shared_path(method, path) {
            return Plan::Stay;
        }
        // However many slashes it began with: what follows the surface's name is cut from the same trimmed path.
        let trimmed = path.trim_start_matches('/');
        let raw = trimmed.split('/').next().unwrap_or_default();
        let first = crate::routes::decode(raw);
        if first.is_empty() {
            return Plan::Stay;
        }
        return match crate::ends::find(app, &first).map(|(_, e)| e) {
            Some(e) => {
                let rest = &trimmed[raw.len()..];
                Plan::Redirect(format!("{}{}{q}", crate::ends::origin_of(app, &e.name), if rest.is_empty() { "/" } else { rest }))
            }
            None => Plan::Stay,
        };
    }
    let Some(name) = host.strip_suffix(&format!(".{site}")).filter(|n| !n.is_empty() && !n.contains('.')) else { return Plan::Stay };
    let found = crate::ends::find(app, name).map(|(_, e)| e);
    let Some(end) = found else {
        // The admin's own address, or a language's, may be a subdomain of the site too.
        let bare = host.split(':').next().unwrap_or_default();
        let theirs = app.admin_address().is_some_and(|a| host_key(&a) == host)
            || crate::langs::load(&app.site().read(), false).is_some_and(|l| l.list.iter().any(|l| l.domain.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(bare))));
        return match (theirs, name) {
            (true, _) => Plan::Stay,
            (false, "www") => Plan::Redirect(format!("{}{path}{q}", app.origin)),
            (false, _) => Plan::Missing,
        };
    };
    let folder = format!("/{}", end.name);
    if !on {
        return Plan::Redirect(format!("{}{folder}{path}{q}", app.origin));
    }
    let under = |p: &str| path == p || path.starts_with(&format!("{p}/"));
    if under("/admin") || under("/_r") {
        return Plan::Redirect(format!("{}{path}{q}", app.origin));
    }
    let origin = crate::ends::origin_of(app, &end.name);
    if shared_path(method, path) || under(&folder) {
        return Plan::End { origin, path: None };
    }
    Plan::End { origin, path: Some(format!("{folder}{path}{q}")) }
}

/// The system a request is for (decision 5 of the systems plan): an upload by its address (`/uploads/…` is
/// `site`'s, `/uploads/~<system>/…` another system's); on an 端's own address (`Plan::End`) that 端's; a path every address shares
/// (`shared_path`) by the 端 of the page it was sent from (`sent`, `members::sent_from`); any other by the 端 its
/// first segment names. Else system `site`.
pub fn system_for(app: &App, plan: &Plan, method: &Method, path: &str, query: Option<&str>, sent: &str) -> std::sync::Arc<crate::System> {
    let of_end = |name: &str| crate::ends::find(app, name).map(|(sys, _)| sys);
    if let Some(rest) = path.strip_prefix("/uploads/") {
        let other = rest.strip_prefix('~').and_then(|r| r.split('/').next()).and_then(|name| app.system(name));
        return other.unwrap_or_else(|| app.site());
    }
    if let Plan::End { origin, .. } = plan {
        let name = origin.split_once("://").and_then(|(_, host)| host.split('.').next()).unwrap_or_default();
        return of_end(name).unwrap_or_else(|| app.site());
    }
    let first_of = |page: &str| crate::routes::decode(page.trim_start_matches('/').split('/').next().unwrap_or_default());
    if shared_path(method, path) {
        // Said outright beats the page it came from: the account pages carry where they go back to (`next`). (An app
        // without pages names its 端 in a header: `members::sent_from`.)
        let page = (path.starts_with("/account/")).then(|| param(query, "next")).flatten().filter(|n| n.starts_with('/')).unwrap_or_else(|| sent.to_string());
        return of_end(&first_of(&page)).unwrap_or_else(|| app.site());
    }
    // ponytail: a site language's prefix is not looked through (`/en/bend/` is the site's): another system's 端 in
    // another language is reached on its subdomain. Skip a language code here if systems get languages of their own.
    if let Some(sys) = of_end(&first_of(path)) {
        return sys;
    }
    // An address no 端 names, asked by a page of another system's 端 (`fetch('/orders')` from `/bend/`): that system's,
    // when one of its routes answers it; else the site's (a link to the site's `/about`).
    let theirs = of_end(&first_of(sent)).filter(|s| s.name != crate::systems::SITE).filter(|s| {
        let conn = s.read();
        crate::appdata::routes(&conn, true).ok().flatten().is_some_and(|routes| crate::appdata::find(&routes, method.as_str(), path).is_some())
    });
    theirs.unwrap_or_else(|| app.site())
}

/// One parameter of a query string, decoded.
pub fn param(query: Option<&str>, key: &str) -> Option<String> {
    query?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| crate::routes::decode(&v.replace('+', " ")))
    })
}

/// `scheme://host[:port]`, http(s), lowercase, nothing after: the only shape stored or put into a header.
pub fn normalize(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches('/').to_ascii_lowercase();
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://"))?;
    let ok = !rest.is_empty() && !rest.starts_with(['.', '-', ':']) && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b));
    ok.then_some(s)
}

/// The host of an origin or a Host header, lowercase, without a default port.
fn host_key(s: &str) -> String {
    let s = s.to_ascii_lowercase();
    let host = s.split_once("://").map_or(s.as_str(), |(_, h)| h);
    host.strip_suffix(":443").or_else(|| host.strip_suffix(":80")).unwrap_or(host).to_string()
}

/// The origin of a language's own domain (the languages' `domain`), when `host` is one: a page there is posted
/// from it, so it is the address a browser's write must come from. The site's own host is asked nothing.
pub fn language_origin(app: &App, host: &str) -> Option<String> {
    let (site, here) = (host_key(&app.origin), host_key(host));
    if here.is_empty() || here == site {
        return None;
    }
    let name = here.split(':').next().unwrap_or_default();
    let langs = crate::langs::load(&app.site().read(), false)?;
    let theirs = langs.list.iter().any(|l| l.domain.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(name)));
    theirs.then(|| format!("{}://{here}", app.origin.split_once("://").map_or("http", |(scheme, _)| scheme)))
}

/// Saves the choice: an admin origin for separate addresses, `None` for one address.
pub fn save(ledger: &Connection, origin: Option<&str>) -> Result<(), String> {
    let done = match origin {
        Some(o) => ledger.execute("INSERT INTO site_settings(key, value) VALUES('admin_origin', ?1) ON CONFLICT(key) DO UPDATE SET value = ?1", [o]),
        None => ledger.execute("DELETE FROM site_settings WHERE key = 'admin_origin'", []),
    };
    done.map(drop).map_err(|e| format!("保存网址设置失败：{e}"))
}

#[derive(Debug, PartialEq)]
enum Side {
    Admin,
    Site,
    Both,
}

/// Which host a path belongs to in separate mode. Uploads and the public content API serve both: admin pages and the
/// preview (on the admin host) use them by absolute path. The ping must answer on any address.
fn side(path: &str) -> Side {
    let under = |p: &str| path == p || path.starts_with(&format!("{p}/"));
    if under("/admin") || under("/api/v1/tools") || under("/api/v1/site") || under("/api/v1/media") || path == "/mcp" || path.starts_with("/_hc/preview") {
        Side::Admin
    } else if under("/uploads") || under("/api/v1/content") || path == "/_hc/ping" {
        Side::Both
    } else {
        Side::Site
    }
}

/// Decides where a request goes: on, or a response that sends it elsewhere (or nowhere).
/// The caller has read the mode (`admin`) off the blocking pool.
/// `subdomains`: surfaces on subdomains is on (read off the blocking pool by the caller).
pub fn route(app: &App, admin: Option<String>, subdomains: bool, req: &Request) -> Result<Address, Box<Response>> {
    // A surface on its own subdomain is reached at it, and shares its members' login with the site's host.
    let end = req.extensions().get::<EndHost>().map(|e| e.0.clone());
    let site = host_key(&app.origin);
    let real = site.split(':').next().is_some_and(|h| h.contains('.') && h.parse::<std::net::IpAddr>().is_err());
    let shared = (real && subdomains).then(|| site.split(':').next().unwrap_or_default().to_string());
    if let Some(here) = end {
        return Ok(Address { admin, here, shared });
    }
    let Some(admin) = admin else { return Ok(Address { admin: None, here: app.origin.clone(), shared }) };
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).map(str::to_string).or_else(|| req.uri().authority().map(|a| a.to_string()));
    let on_admin = host.is_some_and(|h| host_key(&h) == host_key(&admin));
    let side = side(req.uri().path());
    let target = req.uri().path_and_query().map_or("/", |p| p.as_str());
    if on_admin {
        return match side {
            Side::Site => Err(Box::new(Redirect::to(&format!("{}{target}", app.origin)).into_response())),
            _ => Ok(Address { here: admin.clone(), admin: Some(admin), shared }),
        };
    }
    if side == Side::Admin {
        let grace = app.old_admin_until.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|until| Instant::now() < until);
        return match (grace, matches!(*req.method(), Method::GET | Method::HEAD)) {
            (true, true) => Err(Box::new(Redirect::to(&format!("{admin}{target}")).into_response())),
            // A script on the site may hold an old CSRF token: the old address takes no admin POSTs at all.
            (true, false) => Err(Box::new((StatusCode::FORBIDDEN, format!("后台已经搬到 {admin}：请在新网址重新打开后台再提交。")).into_response())),
            (false, _) => Err(Box::new((StatusCode::NOT_FOUND, "找不到这个页面。").into_response())),
        };
    }
    Ok(Address { admin: Some(admin), here: app.origin.clone(), shared })
}

/// `POST /admin/settings/subdomains`: `mode=on` (each surface on its own subdomain) or `mode=off`. Builders only. On is saved only
/// once a name made up under the site's host resolves to where the site does: the wildcard record is there.
pub async fn subdomains_switch(app: super::Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    if user.role != "builder" {
        return (StatusCode::FORBIDDEN, format!("“{}”是编辑：只有管理员可以改网址。", user.email)).into_response();
    }
    let host = host_key(&app.origin);
    let name = host.split(':').next().unwrap_or_default().to_string();
    let on = posted.one("mode") == "on";
    let chosen: Result<bool, String> = if app.env_end_subdomains.get().is_some() {
        Err(SUB_ENV_SET.into())
    } else if !on {
        Ok(false)
    } else if name.parse::<std::net::IpAddr>().is_ok() {
        Err(format!("网站的网址 {} 是一个 IP 地址：端要用子域名，网站得先用一个域名（设好 HC_ORIGIN）。", app.origin))
    } else if name == "localhost" || name.ends_with(".localhost") {
        // A browser sends every name under localhost here by itself.
        Ok(true)
    } else {
        wildcard(&name).await.map(|()| true)
    };
    let mut resp = content::blocking(move || {
        let on = match chosen {
            Ok(on) => on,
            Err(e) => return super::settings::address_refused(&app, &user, e, String::new()),
        };
        crate::ends::save_subdomains(&app.ledger().conn(), on).map_err(content::internal)?;
        super::settings::subdomains_saved(&app, &user)
    })
    .await;
    resp.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    resp
}

pub const SUB_ENV_SET: &str = "端的网址由服务器的环境变量 HC_END_SUBDOMAINS 设置，这里不能改：请改环境变量后重启。";

/// Whether a made-up name under `host` resolves to an address `host` itself resolves to.
async fn wildcard(host: &str) -> Result<(), String> {
    let mut bytes = [0u8; 6];
    OsRng.fill_bytes(&mut bytes);
    let probe = format!("hc-check-{}.{host}", hex::encode(bytes));
    let look = |name: String| async move {
        tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host(format!("{name}:443"))).await.ok().and_then(Result::ok).map(|a| a.map(|a| a.ip()).collect::<Vec<_>>()).unwrap_or_default()
    };
    let (site, other) = (look(host.to_string()).await, look(probe).await);
    if !other.is_empty() && other.iter().any(|ip| site.contains(ip)) {
        Ok(())
    } else {
        Err(format!("还没有通配解析：先在域名解析里加一条 *.{host}，指向这台服务器（和 {host} 一样）。解析生效（一般几分钟）以后再点一次。"))
    }
}

/// `GET /_hc/ping`: the nonce a switch is waiting for, once.
pub async fn ping(State(app): State<Shared>) -> Response {
    match app.ping_nonce.lock().unwrap_or_else(|e| e.into_inner()).take() {
        Some(n) => ([(header::CACHE_CONTROL, "no-store")], n).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// What to set up before switching: the DNS record and the proxy rule for the new host.
pub fn setup_line(app: &App, admin: &str) -> String {
    let site = host_key(&app.origin);
    let host = admin.split_once("://").map_or(admin, |(_, h)| h);
    format!("在域名解析里加一条，让 {host} 指向这台服务器（和 {site} 一样）；在反向代理里把 {host} 也转给 CMS Harness（和网站同一个端口），并原样带上 Host 头。")
}

/// Asks the new address for the ping and checks the answer is ours: the address really reaches this server.
async fn reaches_us(app: &App, origin: &str) -> Result<(), String> {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let nonce = hex::encode(bytes);
    *app.ping_nonce.lock().unwrap_or_else(|e| e.into_inner()) = Some(nonce.clone());
    let client = reqwest::Client::builder().timeout(Duration::from_secs(5)).redirect(reqwest::redirect::Policy::none()).build().map_err(|e| e.to_string())?;
    let answer = match client.get(format!("{origin}/_hc/ping")).send().await {
        Ok(r) if r.status().is_success() => r.text().await.ok(),
        _ => None,
    };
    app.ping_nonce.lock().unwrap_or_else(|e| e.into_inner()).take();
    if answer.is_some_and(|a| a.trim() == nonce) {
        Ok(())
    } else {
        Err(format!(
            "没能从 {origin} 访问到这台服务器，所以没有切换。{} 做好后再点一次。有些网络不让服务器从内部访问自己的公网地址；这时可以用环境变量 HC_ADMIN_ORIGIN 或命令 cms-harness admin-origin {origin} 来设。",
            setup_line(app, origin)
        ))
    }
}

/// `POST /admin/settings/address`: `mode=same`, or `mode=separate` with `admin_origin`. Builders only.
/// separate is saved only after the new address answers the ping. The old address keeps answering for `GRACE`.
pub async fn switch(app: super::Office, Extension(user): Extension<AdminUser>, req: Request) -> Response {
    let posted = match content::checked(&user, req).await {
        Ok(p) => p,
        Err(o) => return o.into_response(),
    };
    if user.role != "builder" {
        return (StatusCode::FORBIDDEN, format!("“{}”是编辑：只有管理员可以改网址。", user.email)).into_response();
    }
    let typed = posted.one("admin_origin").trim().to_string();
    let chosen: Result<Option<String>, String> = if app.env_admin_origin.get().is_some() {
        Err(ENV_SET.into())
    } else if posted.one("mode") == "same" {
        Ok(None)
    } else if posted.one("mode") != "separate" {
        Err("请选“同一个网址”或“分开网址”。".into())
    } else {
        match normalize(&typed) {
            None => Err(format!("“{typed}”不是一个网址：要形如 https://admin.example.com，不带路径。")),
            Some(o) if host_key(&o) == host_key(&app.origin) => Err(format!("后台的网址不能和网站一样（{}）：要分开就换一个，比如 admin. 开头的子域名。", app.origin)),
            Some(o) => reaches_us(&app, &o).await.map(|()| Some(o)),
        }
    };
    let mut resp = content::blocking(move || {
        let chosen = match chosen {
            Ok(c) => c,
            Err(e) => return super::settings::address_refused(&app, &user, e, typed),
        };
        save(&app.ledger().conn(), chosen.as_deref()).map_err(content::internal)?;
        let mut until = app.old_admin_until.lock().unwrap_or_else(|e| e.into_inner());
        *until = chosen.as_ref().map(|_| Instant::now() + GRACE);
        drop(until);
        super::settings::address_saved(&app, &user)
    })
    .await;
    resp.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    resp
}

pub const ENV_SET: &str = "网址由服务器的环境变量 HC_ADMIN_ORIGIN 设置，这里不能改：请改环境变量后重启。";

/// The Address section of the settings page.
pub fn section(app: &App, typed: Option<String>) -> serde_json::Value {
    let admin = app.admin_address();
    let example_admin = typed.clone().filter(|t| normalize(t).is_some()).or_else(|| admin.clone()).unwrap_or_else(|| {
        let site = host_key(&app.origin);
        let scheme = app.origin.split_once("://").map_or("https", |(s, _)| s);
        format!("{scheme}://admin.{}", site.strip_prefix("www.").unwrap_or(&site))
    });
    let ends = crate::ends::load(&app.site().read(), false);
    let example = ends.first().map_or("teacher", |e| e.name.as_str()).to_string();
    serde_json::json!({
        "site": app.origin,
        "admin": admin,
        "env": app.env_admin_origin.get().is_some(),
        "typed": typed,
        "setup": setup_line(app, &example_admin),
        "subdomains": crate::ends::on_subdomains(app),
        "sub_env": app.env_end_subdomains.get().is_some(),
        "sub_host": host_key(&app.origin).split(':').next().unwrap_or_default(),
        "sub_example": crate::ends::origin_of(app, &example),
        "sub_path": format!("{}/{example}/", app.origin),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_and_hosts() {
        assert_eq!(normalize(" HTTPS://Admin.Example.com/ ").as_deref(), Some("https://admin.example.com"));
        assert_eq!(normalize("http://127.0.0.1:4300").as_deref(), Some("http://127.0.0.1:4300"));
        for bad in ["admin.example.com", "ftp://a", "https://", "https://a/b", "https://a b", "https://a?x", "https://.a"] {
            assert_eq!(normalize(bad), None, "{bad}");
        }
        assert_eq!(host_key("https://admin.example.com"), host_key("admin.example.com:443"));
        assert_eq!(host_key("http://admin.example.com"), host_key("ADMIN.example.com:80"));
        assert_eq!(host_key("https://admin.example.com"), "admin.example.com");
        assert_ne!(host_key("http://127.0.0.1:4200"), host_key("127.0.0.1:4300"));
        assert_eq!(side("/admin"), Side::Admin);
        assert_eq!(side("/administrator"), Side::Site);
        assert_eq!(side("/_hc/preview/x/y.css"), Side::Admin);
        assert_eq!(side("/uploads/a.png"), Side::Both);
        assert_eq!(side("/api/v1/content/news"), Side::Both);
        assert_eq!(side("/about"), Side::Site);
    }
}
