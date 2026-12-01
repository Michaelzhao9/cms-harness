//! HTTPS by the program itself (`HC_TLS=auto`): it listens on 443 and 80, and gets each name's certificate from
//! Let's Encrypt (ACME, answered on port 80) the first time a browser asks for that name. Certificates are kept in
//! `<data>/tls/<name>/` and renewed once they are 60 days old. Only this environment's own names get one: the
//! site's host (and `www.` before it), the admin's own address, every live surface's own (surfaces on subdomains) and the
//! languages' domains; a name made up under a wildcard record gets nothing, so nobody can spend the site's
//! certificate allowance. Port 80 answers the challenges and sends everything else to https.

use crate::App;
use axum::extract::{Path as UrlPath, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use instant_acme::{Account, AccountCredentials, AuthorizationStatus, ChallengeType, Identifier, LetsEncrypt, NewAccount, NewOrder, OrderStatus, RetryPolicy};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

/// A certificate this old is renewed (Let's Encrypt's last 90 days).
const RENEW_AFTER: Duration = Duration::from_secs(60 * 24 * 3600);
/// After a name failed to get one, it is not asked for again until this has passed (Let's Encrypt allows only a
/// few failures an hour).
const BACK_OFF: Duration = Duration::from_secs(15 * 60);

/// Where certificates come from and where they are kept.
pub struct Settings {
    /// The ACME directory: Let's Encrypt's, its staging one, or another (`HC_ACME_DIRECTORY`).
    pub directory: String,
    /// Who Let's Encrypt writes to about the certificates (`HC_ACME_EMAIL`), if anyone.
    pub email: Option<String>,
    /// A root to trust for the ACME server itself (`HC_ACME_ROOT`, a PEM file): a test server's.
    pub root: Option<PathBuf>,
}

impl Settings {
    /// From the environment; `None` when `HC_TLS` is unset.
    pub fn from_env() -> Result<Option<Settings>, String> {
        match std::env::var("HC_TLS").ok().as_deref().map(str::trim) {
            None | Some("") | Some("off") => return Ok(None),
            Some("auto") => {}
            Some(v) => return Err(format!("HC_TLS“{v}”要是 auto（程序自己申请证书、提供 HTTPS）或者不设。")),
        }
        let directory = match std::env::var("HC_ACME_DIRECTORY").ok().as_deref().map(str::trim) {
            None | Some("") => LetsEncrypt::Production.url().to_string(),
            Some("staging") => LetsEncrypt::Staging.url().to_string(),
            Some(url) => url.to_string(),
        };
        let email = std::env::var("HC_ACME_EMAIL").ok().map(|e| e.trim().to_string()).filter(|e| !e.is_empty());
        let root = std::env::var("HC_ACME_ROOT").ok().filter(|p| !p.trim().is_empty()).map(PathBuf::from);
        Ok(Some(Settings { directory, email, root }))
    }
}

/// The certificates this server holds, gets and renews.
pub struct Certs {
    settings: Settings,
    dir: PathBuf,
    /// Ready configurations, by name.
    ready: Mutex<HashMap<String, Arc<ServerConfig>>>,
    /// A challenge's token → what to answer for it on port 80.
    answers: Mutex<HashMap<String, String>>,
    /// One getting at a time per name; when a name last failed.
    getting: tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    failed: Mutex<HashMap<String, Instant>>,
    account: tokio::sync::OnceCell<Account>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// A name as a certificate holds it: lowercase, without a port or a trailing dot, made of what a host name is.
fn clean(name: &str) -> Option<String> {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    let ok = !name.is_empty() && name.len() <= 253 && name.contains('.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.') && !name.starts_with(['.', '-']);
    ok.then_some(name)
}

/// Whether `name` is one of this environment's own: the only names a certificate is asked for.
pub fn ours(app: &App, name: &str) -> bool {
    let host = |origin: &str| origin.split_once("://").map_or(origin, |(_, h)| h).split(':').next().unwrap_or_default().to_ascii_lowercase();
    let site = host(&app.origin);
    if name == site || name == format!("www.{site}") {
        return true;
    }
    if app.admin_address().is_some_and(|a| host(&a) == name) {
        return true;
    }
    if let Some(end) = name.strip_suffix(&format!(".{site}")) {
        if crate::ends::on_subdomains(app) && app.systems().iter().any(|s| crate::ends::load(&s.read(), false).iter().any(|e| e.name == end)) {
            return true;
        }
    }
    crate::langs::load(&app.site().read(), false).is_some_and(|l| l.list.iter().any(|l| l.domain.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(name))))
}

impl Certs {
    pub fn new(settings: Settings, data: &std::path::Path) -> Certs {
        Certs {
            settings,
            dir: data.join("tls"),
            ready: Mutex::new(HashMap::new()),
            answers: Mutex::new(HashMap::new()),
            getting: tokio::sync::Mutex::new(HashMap::new()),
            failed: Mutex::new(HashMap::new()),
            account: tokio::sync::OnceCell::new(),
        }
    }

    fn config(chain: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>) -> Result<Arc<ServerConfig>, String> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .and_then(|b| b.with_no_client_auth().with_single_cert(chain, key))
            .map_err(|e| format!("证书不能用：{e}"))?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(config))
    }

    /// A kept certificate for `name`, read from disk: its configuration and how old it is.
    fn kept(&self, name: &str) -> Option<(Arc<ServerConfig>, Duration)> {
        let at = self.dir.join(name);
        let chain = CertificateDer::pem_file_iter(at.join("cert.pem")).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        let key = PrivateKeyDer::from_pem_file(at.join("key.pem")).ok()?;
        let issued: u64 = std::fs::read_to_string(at.join("issued")).ok()?.trim().parse().ok()?;
        let config = Self::config(chain, key).ok()?;
        Some((config, Duration::from_secs(now_secs().saturating_sub(issued))))
    }

    /// The configuration to greet a browser asking for `name` with: kept, or got now (which takes a few seconds,
    /// once). `ours` is whether the name is this environment's, asked by the caller off the request's thread.
    pub async fn for_name(&self, name: &str, ours: bool) -> Result<Arc<ServerConfig>, String> {
        let name = clean(name).ok_or_else(|| format!("“{name}”不是一个域名。"))?;
        if let Some(c) = self.ready.lock().unwrap_or_else(|e| e.into_inner()).get(&name) {
            return Ok(c.clone());
        }
        if !ours {
            return Err(format!("“{name}”不是这个环境的网址，不给它申请证书。"));
        }
        let one = self.getting.lock().await.entry(name.clone()).or_default().clone();
        let _turn = one.lock().await;
        // Someone else may have got it while this waited its turn.
        if let Some(c) = self.ready.lock().unwrap_or_else(|e| e.into_inner()).get(&name) {
            return Ok(c.clone());
        }
        if let Some((config, _)) = self.kept(&name) {
            self.ready.lock().unwrap_or_else(|e| e.into_inner()).insert(name.clone(), config.clone());
            return Ok(config);
        }
        self.get(&name).await
    }

    /// Asks the ACME server for a certificate for `name`, keeps it, and makes it the one served.
    async fn get(&self, name: &str) -> Result<Arc<ServerConfig>, String> {
        if self.failed.lock().unwrap_or_else(|e| e.into_inner()).get(name).is_some_and(|at| at.elapsed() < BACK_OFF) {
            return Err(format!("“{name}”刚才没申请到证书，过一会儿再试。"));
        }
        let got = self.order(name).await;
        match got {
            Ok((chain, key)) => {
                let at = self.dir.join(name);
                let keep = || -> std::io::Result<()> {
                    std::fs::create_dir_all(&at)?;
                    write_private(&at.join("key.pem"), key.as_bytes())?;
                    std::fs::write(at.join("cert.pem"), chain.as_bytes())?;
                    std::fs::write(at.join("issued"), now_secs().to_string())
                };
                keep().map_err(|e| format!("保存“{name}”的证书失败：{e}"))?;
                let (config, _) = self.kept(name).ok_or_else(|| format!("“{name}”的证书读不回来。"))?;
                self.ready.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string(), config.clone());
                eprintln!("已为 {name} 申请到证书。");
                Ok(config)
            }
            Err(e) => {
                self.failed.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string(), Instant::now());
                eprintln!("为 {name} 申请证书失败：{e}");
                Err(e)
            }
        }
    }

    async fn account(&self) -> Result<&Account, String> {
        self.account
            .get_or_try_init(|| async {
                let builder = || match &self.settings.root {
                    Some(root) => Account::builder_with_root(root),
                    None => Account::builder(),
                };
                let path = self.dir.join("account.json");
                if let Some(credentials) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<AccountCredentials>(&t).ok()) {
                    return builder().map_err(|e| e.to_string())?.from_credentials(credentials).await.map_err(|e| e.to_string());
                }
                let contact = self.settings.email.as_ref().map(|e| format!("mailto:{e}"));
                let contacts: Vec<&str> = contact.iter().map(String::as_str).collect();
                let new = NewAccount { contact: &contacts, terms_of_service_agreed: true, only_return_existing: false };
                let (account, credentials) = builder().map_err(|e| e.to_string())?.create(&new, self.settings.directory.clone(), None).await.map_err(|e| e.to_string())?;
                std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
                write_private(&path, serde_json::to_string(&credentials).map_err(|e| e.to_string())?.as_bytes()).map_err(|e| e.to_string())?;
                Ok(account)
            })
            .await
    }

    /// One ACME order for `name`, answered over port 80: the certificate chain and its key, both PEM.
    async fn order(&self, name: &str) -> Result<(String, String), String> {
        let account = self.account().await.map_err(|e| format!("登记 ACME 账号失败：{e}"))?;
        let ids = [Identifier::Dns(name.to_string())];
        let mut order = account.new_order(&NewOrder::new(&ids)).await.map_err(|e| e.to_string())?;
        let mut tokens = vec![];
        let mut authorizations = order.authorizations();
        while let Some(authz) = authorizations.next().await {
            let mut authz = authz.map_err(|e| e.to_string())?;
            if authz.status == AuthorizationStatus::Valid {
                continue;
            }
            let mut challenge = authz.challenge(ChallengeType::Http01).ok_or("ACME 服务器没有给 http-01 的验证方式。")?;
            let answer = challenge.key_authorization().as_str().to_string();
            self.answers.lock().unwrap_or_else(|e| e.into_inner()).insert(challenge.token.clone(), answer);
            tokens.push(challenge.token.clone());
            challenge.set_ready().await.map_err(|e| e.to_string())?;
        }
        let retry = RetryPolicy::new().timeout(Duration::from_secs(60));
        let status = order.poll_ready(&retry).await;
        let done = async {
            match status.map_err(|e| e.to_string())? {
                OrderStatus::Ready => {}
                other => return Err(format!("验证没通过（{other:?}）：确认 {name} 解析到这台服务器，而且 80 端口能从外面访问。")),
            }
            let key = order.finalize().await.map_err(|e| e.to_string())?;
            let chain = order.poll_certificate(&retry).await.map_err(|e| e.to_string())?;
            Ok((chain, key))
        }
        .await;
        let mut answers = self.answers.lock().unwrap_or_else(|e| e.into_inner());
        for t in tokens {
            answers.remove(&t);
        }
        done
    }

    /// What port 80 answers for a challenge's token.
    fn answer(&self, token: &str) -> Option<String> {
        self.answers.lock().unwrap_or_else(|e| e.into_inner()).get(token).cloned()
    }

    /// Renews every kept certificate old enough, for the names still this environment's.
    pub async fn renew(&self, app: &Arc<App>) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let names: Vec<String> = entries.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok()).collect();
        for name in names {
            let old = self.kept(&name).is_some_and(|(_, age)| age >= RENEW_AFTER);
            let a = app.clone();
            let n = name.clone();
            let still = tokio::task::spawn_blocking(move || ours(&a, &n)).await.unwrap_or(false);
            if old && still {
                let _ = self.get(&name).await;
            }
        }
    }
}

/// A file only this user may read: a key.
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    // Private from the moment it is made: written first and closed off after, another user of the machine could
    // open it in between and keep reading.
    std::io::Write::write_all(&mut crate::store::private_file(path)?, bytes)
}

/// Port 80: the challenges' answers, and everything else sent to https.
pub fn plain(certs: Arc<Certs>) -> Router {
    async fn challenge(State(certs): State<Arc<Certs>>, UrlPath(token): UrlPath<String>) -> Response {
        match certs.answer(&token) {
            Some(a) => ([(header::CONTENT_TYPE, "application/octet-stream")], a).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }
    async fn upgrade(req: Request) -> Response {
        let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or_default();
        let host = host.split(':').next().unwrap_or_default();
        let target = req.uri().path_and_query().map_or("/", |p| p.as_str());
        if clean(host).is_none() {
            return (StatusCode::BAD_REQUEST, "请用域名访问。").into_response();
        }
        let status = if matches!(*req.method(), axum::http::Method::GET | axum::http::Method::HEAD) { StatusCode::MOVED_PERMANENTLY } else { StatusCode::PERMANENT_REDIRECT };
        (status, [(header::LOCATION, format!("https://{host}{target}"))]).into_response()
    }
    Router::new().route("/.well-known/acme-challenge/{token}", axum::routing::get(challenge)).fallback(upgrade).with_state(certs)
}

/// Serves `app` over HTTPS on `https` and its challenges and redirects over HTTP on `http`, renewing certificates
/// twice a day, until `stop`.
pub async fn serve(app: Arc<App>, router: Router, certs: Arc<Certs>, https: TcpListener, http: TcpListener, stop: impl std::future::Future<Output = ()> + Send + 'static) -> std::io::Result<()> {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let plain_stop = {
        let mut rx = rx.clone();
        async move {
            let _ = rx.changed().await;
        }
    };
    let plain = tokio::spawn(crate::serve::serve(http, plain(certs.clone()), None, plain_stop));
    let (a, c) = (app.clone(), certs.clone());
    tokio::spawn(async move {
        loop {
            c.renew(&a).await;
            tokio::time::sleep(Duration::from_secs(12 * 3600)).await;
        }
    });
    crate::serve::serve(https, router, Some((certs, app)), async move {
        stop.await;
        let _ = tx.send(true);
    })
    .await;
    drop(rx);
    let _ = plain.await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(clean("Example.COM.").as_deref(), Some("example.com"));
        for bad in ["", "localhost", "a b.com", "-a.com", ".a.com", "a.com:443"] {
            assert_eq!(clean(bad), None, "{bad}");
        }
    }
}
