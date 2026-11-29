//! Outside services without `HC_FETCH_ALLOW_PRIVATE`: a service is reached over https only, and never inside the private
//! network or on this machine, whatever its address says. (Apart from `services.rs`, which allows them.)

mod common;

use common::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_is_https_and_never_inside_the_private_network() {
    let app = pooled_app();
    let save = |base: &str| {
        let form = cms_harness::services::Form { name: "inside".into(), base: base.into(), auth: "bearer".into(), secret: "sk-123456".into(), ..Default::default() };
        cms_harness::services::save(&app.conn(), &app.data_dir, &form)
    };
    assert!(save("http://api.example.com").unwrap_err().contains("https"));
    ok(&app, &builder(), "write_site_file", json!({"path": "_fn/in.js", "content": "export default function () { try { return services.call('inside', '/x'); } catch (e) { return { error: e.message }; } }", "note": "x"}));
    publish_all(&app);
    for base in ["https://127.0.0.1:9/v1", "https://localhost:9", "https://10.0.0.8", "https://[::1]:9", "https://[64:ff9b::a00:8]:9", "https://[2002:7f00:1::]:9", "https://[::a00:8]:9"] {
        save(base).unwrap();
        let (_, v) = post_json(&app, "/_fn/in", None, json!({})).await;
        assert!(v["error"].as_str().unwrap_or_default().contains("内网或本机地址"), "{base}: {v}");
    }
}
