//! Round four: answers compressed for browsers that take gzip, and Postgres over TLS.

mod common;

use axum::http::{header, HeaderMap, Request, StatusCode};
use cms_harness::auth::Scope;
use cms_harness::db::Connection;
use cms_harness::Shared;
use common::*;
use http_body_util::BodyExt;
use serde_json::json;
use std::io::Read;
use std::time::Duration;
use tower::ServiceExt;

fn file(app: &Shared, path: &str, content: &str) {
    ok(app, &builder(), "write_site_file", json!({"path": path, "content": content, "note": "写文件"}));
}

async fn fetch(app: &Shared, path: &str, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::get(path);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

fn gunzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    flate2::read::GzDecoder::new(bytes).read_to_end(&mut out).unwrap();
    out
}

fn varies(h: &HeaderMap) -> bool {
    h.get_all(header::VARY).iter().any(|v| v.to_str().unwrap().to_ascii_lowercase().contains("accept-encoding"))
}

/// A page, a stylesheet, a script and a function's JSON, each well over a kilobyte.
fn big_site(app: &Shared) {
    let words = "<p>陶瓷杯，手工上釉，每一只都和下一只有点不同。</p>\n".repeat(60);
    file(app, "index.html", &format!("<!doctype html><html><head><title>店</title></head><body>{words}</body></html>"));
    file(app, "style.css", &".cup { color: #333; margin: 0 auto; }\n".repeat(60));
    file(app, "app.js", &"console.log('陶瓷杯');\n".repeat(80));
    file(app, "_fn/cups.js", "export default () => ({ cups: Array.from({ length: 200 }, (_, i) => ({ i, name: '陶瓷杯' })) })");
    publish_all(app);
}

// ---- 1: text answers are compressed for a browser that asks ----

#[tokio::test]
async fn pages_styles_scripts_and_json_are_gzipped_for_a_browser_that_asks() {
    let app = app();
    big_site(&app);
    let bearer = format!("Bearer {}", key(&app, &[Scope::Read]));
    // `/` twice: first rendered and kept, then from the page cache.
    for path in ["/", "/", "/style.css", "/app.js", "/_fn/cups", "/api/v1/tools"] {
        let plain = fetch(&app, path, &[("authorization", &bearer)]).await;
        let gz = fetch(&app, path, &[("authorization", &bearer), ("accept-encoding", "gzip, deflate, br")]).await;
        assert_eq!((plain.0, gz.0), (StatusCode::OK, StatusCode::OK), "{path}");
        assert_eq!(gz.1.get(header::CONTENT_ENCODING).map(|v| v.to_str().unwrap()), Some("gzip"), "{path}: {:?}", gz.1);
        assert!(plain.1.get(header::CONTENT_ENCODING).is_none(), "{path}");
        assert!(varies(&gz.1) && varies(&plain.1), "caches in between keep the two apart: {path}");
        assert!(gz.2.len() < plain.2.len() / 2, "{path}: {} of {}", gz.2.len(), plain.2.len());
        assert_eq!(gunzip(&gz.2), plain.2, "{path}");
        assert!(gz.1.get(header::CONTENT_LENGTH).is_none_or(|n| n.to_str().unwrap() == gz.2.len().to_string()), "{path}");
    }
    let (_, h, _) = fetch(&app, "/", &[("accept-encoding", "gzip")]).await;
    assert_eq!(h["x-cms-cache"], "hit");
}

#[tokio::test]
async fn a_client_that_does_not_take_gzip_gets_the_page_as_it_is() {
    let app = app();
    big_site(&app);
    // The page is kept in the cache with its gzip copy: none of these may get that copy.
    let (_, h, _) = fetch(&app, "/", &[("accept-encoding", "gzip")]).await;
    assert_eq!(h["content-encoding"], "gzip");
    for asked in [None, Some("identity"), Some("gzip;q=0"), Some("br"), Some("deflate, gzip;q=0.0")] {
        let headers: Vec<(&str, &str)> = asked.map(|a| ("accept-encoding", a)).into_iter().collect();
        let (status, h, body) = fetch(&app, "/", &headers).await;
        assert_eq!((status, &h["x-cms-cache"]), (StatusCode::OK, &"hit".parse::<axum::http::HeaderValue>().unwrap()), "{asked:?}");
        assert!(h.get(header::CONTENT_ENCODING).is_none(), "{asked:?}");
        assert!(body.starts_with(b"<!doctype html>"), "{asked:?}");
    }
}

#[tokio::test]
async fn small_answers_pictures_uploads_and_backups_are_sent_as_they_are() {
    use base64::Engine;
    let app = app();
    big_site(&app);
    file(&app, "small.html", "<!doctype html><p>小</p>");
    let noise: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    file(&app, "logo.png", &base64::engine::general_purpose::STANDARD.encode(&noise));
    publish_all(&app);
    let pdf = format!("%PDF-1.4 {}", "陶瓷杯 ".repeat(400));
    let pdf = ok(&app, &editor(), "upload_media", json!({ "filename": "a.pdf", "data_base64": base64::engine::general_purpose::STANDARD.encode(&pdf) }))["path"].as_str().unwrap().to_string();
    for path in ["/small", "/logo.png", pdf.as_str()] {
        let (status, h, _) = fetch(&app, path, &[("accept-encoding", "gzip")]).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(h.get(header::CONTENT_ENCODING).is_none(), "{path}: {h:?}");
    }
    let session = admin_session(&app, "builder").await;
    let (status, h, _) = post_form_with(&app, "/admin/settings/backup", Some(&session), &[], &[("accept-encoding", "gzip")]).await;
    assert_eq!((status, &h[header::CONTENT_TYPE]), (StatusCode::OK, &"application/zip".parse::<axum::http::HeaderValue>().unwrap()));
    assert!(h.get(header::CONTENT_ENCODING).is_none(), "{h:?}");
}

#[tokio::test]
async fn the_chat_event_stream_is_not_compressed_and_arrives_as_it_is_sent() {
    let app = app();
    let (cookie, _) = admin_session(&app, "builder").await;
    let req = Request::get("/admin/chat/events").header(header::COOKIE, cookie).header(header::ACCEPT_ENCODING, "gzip");
    let resp = cms_harness::api::router(app.clone()).oneshot(req.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    assert!(resp.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/event-stream"));
    assert!(resp.headers().get(header::CONTENT_ENCODING).is_none(), "{:?}", resp.headers());
    // The first event comes while the stream stays open: nothing waits for its end.
    let mut body = resp.into_body();
    let frame = tokio::time::timeout(Duration::from_secs(5), body.frame()).await.expect("the first event arrives on its own").unwrap().unwrap();
    assert!(String::from_utf8_lossy(&frame.into_data().unwrap()).contains("data:"));
}

#[tokio::test]
async fn a_compressed_file_is_still_revalidated() {
    let app = app();
    big_site(&app);
    // The gzip copy is another representation: its validator is weak, and a browser sending it back gets a 304.
    let (_, h, _) = fetch(&app, "/style.css", &[("accept-encoding", "gzip")]).await;
    let weak = h[header::ETAG].to_str().unwrap().to_string();
    assert!(weak.starts_with("W/\""), "{weak}");
    let (status, _, _) = fetch(&app, "/style.css", &[("accept-encoding", "gzip"), ("if-none-match", &weak)]).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    let (_, h, _) = fetch(&app, "/style.css", &[]).await;
    let strong = h[header::ETAG].to_str().unwrap().to_string();
    assert_eq!(format!("W/{strong}"), weak);
    let (status, _, _) = fetch(&app, "/style.css", &[("if-none-match", &strong)]).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
}

// ---- 2: Postgres over TLS, as `sslmode` says ----

/// `url` with one more query parameter.
fn with(url: &str, param: &str) -> String {
    format!("{url}{}{param}", if url.contains('?') { '&' } else { '?' })
}

/// `url` with another host name.
fn host(url: &str, name: &str) -> String {
    let at = url.find('@').unwrap() + 1;
    let end = at + url[at..].find([':', '/']).unwrap();
    format!("{}{name}{}", &url[..at], &url[end..])
}

fn password(url: &str) -> &str {
    let creds = &url["postgres://".len()..url.find('@').unwrap()];
    creds.split_once(':').map_or("", |(_, p)| p)
}

/// Whether this connection is encrypted, as the server sees it.
fn encrypted(conn: &Connection) -> bool {
    conn.query_row("SELECT CASE WHEN ssl THEN 1 ELSE 0 END FROM pg_stat_ssl WHERE pid = pg_backend_pid()", [], |r| r.get::<_, i64>(0)).unwrap() == 1
}

fn refused(url: &str) -> String {
    let e = Connection::open_scratch(url).err().unwrap_or_else(|| panic!("connected: {}", url.replace(password(url), "…"))).to_string();
    assert!(password(url).is_empty() || !e.contains(password(url)), "the password is never said: {e}");
    e
}

#[test]
fn an_sslmode_libpq_does_not_have_and_a_root_that_cannot_be_read_are_said_before_connecting() {
    // Nothing listens on port 1: these are refused before anything is asked of a server.
    let e = refused("postgres://u:pa55-secret@127.0.0.1:1/db?sslmode=sometimes");
    assert!(e.contains("sslmode") && e.contains("verify-full"), "{e}");
    let e = refused("postgres://u:pa55-secret@127.0.0.1:1/db?sslmode=verify-full&sslrootcert=/nowhere/ca.pem");
    assert!(e.contains("sslrootcert") && e.contains("/nowhere/ca.pem"), "{e}");
}

#[test]
fn on_a_server_without_tls_prefer_falls_back_to_plain_and_require_is_refused() {
    let Ok(url) = std::env::var("HC_TEST_DATABASE_URL") else { return };
    assert!(!encrypted(&Connection::open_scratch(&with(&url, "sslmode=prefer")).unwrap()));
    assert!(!encrypted(&Connection::open_scratch(&with(&url, "sslmode=disable")).unwrap()));
    let e = refused(&with(&url, "sslmode=require"));
    assert!(e.contains("不接受加密连接"), "{e}");
}

/// The Postgres that takes TLS only, its certificate made for `localhost` (in subjectAltName) by the CA in its
/// `sslrootcert`, with that certificate itself beside it as `server.crt`:
/// `postgres://user:password@localhost:port/db?sslrootcert=/path/ca.crt`.
fn tls_url() -> Option<String> {
    std::env::var("HC_TEST_TLS_DATABASE_URL").ok()
}

#[test]
fn verify_full_trusts_the_very_certificate_sslrootcert_holds_and_still_checks_its_name() {
    // What a certificate that signs itself comes to: no CA in `sslrootcert`, the server's own certificate instead.
    let Some(url) = tls_url() else { return };
    let (bare, root) = url.split_once("?sslrootcert=").unwrap();
    let pinned = format!("{bare}?sslrootcert={}/server.crt", root.rsplit_once('/').unwrap().0);
    assert!(encrypted(&Connection::open_scratch(&with(&pinned, "sslmode=verify-full")).unwrap()));
    let elsewhere = with(&with(&host(&pinned, "elsewhere.invalid"), "hostaddr=127.0.0.1"), "sslmode=verify-full");
    assert!(refused(&elsewhere).contains("主机名"));
    assert!(encrypted(&Connection::open_scratch(&elsewhere.replace("verify-full", "verify-ca")).unwrap()));
}

#[test]
fn require_encrypts_the_writer_every_reader_and_a_connection_of_its_own() {
    let Some(url) = tls_url() else { return };
    let url = with(&url, "sslmode=require");
    let app = app_on(Connection::open_scratch(&url).unwrap());
    assert!(encrypted(&app.conn()));
    let reader = app.read();
    assert!(reader.read_only() && encrypted(&reader));
    drop(reader);
    // What a backup or a conversion opens.
    assert!(encrypted(&Connection::open(&url).unwrap()));
}

#[test]
fn verify_full_checks_the_chain_and_the_host_name() {
    let Some(url) = tls_url() else { return };
    assert!(encrypted(&Connection::open_scratch(&with(&url, "sslmode=verify-full")).unwrap()));
    // The same server, reached under a name its certificate does not carry.
    let elsewhere = with(&host(&url, "elsewhere.invalid"), "hostaddr=127.0.0.1");
    let e = refused(&with(&elsewhere, "sslmode=verify-full"));
    assert!(e.contains("证书") && e.contains("主机名"), "{e}");
    // verify-ca checks the chain only.
    assert!(encrypted(&Connection::open_scratch(&with(&elsewhere, "sslmode=verify-ca")).unwrap()));
    // Without its own root, the system's roots do not know who signed the certificate.
    let bare = url.split_once('?').map_or(url.as_str(), |(u, _)| u);
    for mode in ["verify-full", "verify-ca"] {
        let e = refused(&with(bare, &format!("sslmode={mode}")));
        assert!(e.contains("签发"), "{mode}: {e}");
    }
}

#[test]
fn a_server_that_takes_only_tls_refuses_disable_and_saying_nothing() {
    let Some(url) = tls_url() else { return };
    let bare = url.split_once('?').map_or(url.as_str(), |(u, _)| u);
    for plain in [with(&url, "sslmode=disable"), bare.to_string()] {
        let e = refused(&plain);
        assert!(e.contains("只接受加密连接") && e.contains("sslmode=require"), "{e}");
    }
}
