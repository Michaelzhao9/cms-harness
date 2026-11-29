//! HTTPS by the program itself: a kept certificate is served for its name, a name that is not the environment's
//! gets no greeting, and port 80 sends everything to https.

mod common;

use common::*;
use std::sync::Arc;

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";

/// A certificate for `name`, as one got earlier would have been kept.
fn keep(data: &std::path::Path, name: &str) {
    let cert = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    let at = data.join("tls").join(name);
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(at.join("cert.pem"), cert.cert.pem()).unwrap();
    std::fs::write(at.join("key.pem"), cert.signing_key.serialize_pem()).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    std::fs::write(at.join("issued"), now.to_string()).unwrap();
}

#[tokio::test]
async fn a_kept_certificate_is_served_and_a_stranger_gets_nothing() {
    let app = app_at("https://example.com");
    ok(&app, &builder(), "write_site_file", serde_json::json!({"path": "index.html", "content": "<h1>首页</h1>", "note": "x"}));
    publish_all(&app);
    keep(&app.data_dir, "example.com");
    let settings = cms_harness::tls::Settings { directory: "https://acme.invalid/dir".into(), email: None, root: None };
    let certs = Arc::new(cms_harness::tls::Certs::new(settings, &app.data_dir));
    let https = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (s_port, h_port) = (https.local_addr().unwrap().port(), http.local_addr().unwrap().port());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let served = tokio::spawn(cms_harness::tls::serve(app.clone(), cms_harness::api::router(app.clone()), certs, https, http, async {
        let _ = stopped.await;
    }));

    let client = |name: &str, port: u16| {
        reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .redirect(reqwest::redirect::Policy::none())
            .resolve(name, std::net::SocketAddr::from(([127, 0, 0, 1], port)))
            .user_agent(UA)
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap()
    };
    let page = client("example.com", s_port).get(format!("https://example.com:{s_port}/")).send().await.unwrap();
    assert_eq!(page.status(), 200);
    assert!(page.text().await.unwrap().contains("首页"));
    // A name under no surface, which nobody may get a certificate for: no greeting at all.
    assert!(client("stranger.example.com", s_port).get(format!("https://stranger.example.com:{s_port}/")).send().await.is_err());
    // Port 80: to https, path and query kept.
    let plain = client("example.com", h_port).get(format!("http://example.com:{h_port}/about?x=1")).send().await.unwrap();
    assert_eq!((plain.status().as_u16(), plain.headers()["location"].to_str().unwrap()), (301, "https://example.com/about?x=1"));
    let challenge = client("example.com", h_port).get(format!("http://example.com:{h_port}/.well-known/acme-challenge/nothing-asked")).send().await.unwrap();
    assert_eq!(challenge.status(), 404, "only a token being asked about is answered");

    let _ = stop.send(());
    served.await.unwrap().unwrap();
}

#[test]
fn only_the_environments_own_names_are_its() {
    let app = app_at("https://example.com");
    ok(&app, &builder(), "set_end", serde_json::json!({"name": "teacher", "title": "老师端", "note": "x"}));
    publish_all(&app);
    assert!(cms_harness::tls::ours(&app, "example.com") && cms_harness::tls::ours(&app, "www.example.com"));
    assert!(!cms_harness::tls::ours(&app, "teacher.example.com"), "an 端's subdomain only when 端 are on subdomains");
    let _ = app.env_end_subdomains.set(true);
    assert!(cms_harness::tls::ours(&app, "teacher.example.com"));
    assert!(!cms_harness::tls::ours(&app, "student.example.com") && !cms_harness::tls::ours(&app, "other.org"));
}
