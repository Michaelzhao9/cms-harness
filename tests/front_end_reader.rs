//! What a front end asks of a back end, read from its own files: the list the AI grows a back end from.
mod common;
use common::*;
use serde_json::{json, Value};

fn find<'a>(asks: &'a Value, method: &str, address: &str) -> Option<&'a Value> {
    asks["asks"].as_array().unwrap().iter().find(|a| a["method"] == method && a["address"] == address)
}

#[test]
fn every_call_a_front_end_makes_is_listed_with_its_method_and_the_code_around_it() {
    let app = app();
    let b = builder();
    ok(&app, &b, "set_end", json!({ "name": "shop", "title": "商店", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "shop/index.html", "content": "<!doctype html><html><body><form action=\"/api/contact\" method=\"post\"><input name=\"email\"><textarea name=\"words\"></textarea></form><script type=\"module\" src=\"/shop/app.js\"></script></body></html>", "note": "t" }));
    ok(&app, &b, "write_site_file", json!({ "path": "shop/app.js", "content": r#"
const list = await fetch("/api/products?sort=new").then(r => r.json());
render(list.items.map(p => p.name));
await fetch("/api/orders", { method: "POST", body: JSON.stringify({ product: 1, qty: 2 }) });
const me = await axios.get("/api/me");
const live = new EventSource("/api/live");
const logo = "/shop/logo.png";
"#, "note": "t" }));
    let asks = ok(&app, &b, "read_front_end", json!({ "end": "shop" }));
    let products = find(&asks, "GET", "/api/products?sort=new").expect("the list");
    assert!(products["near"].as_str().unwrap().contains("p.name"), "the code that reads the answer comes along: {products}");
    assert_eq!(find(&asks, "POST", "/api/orders").expect("the order")["method_is"], "sure");
    assert_eq!(find(&asks, "GET", "/api/me").expect("the client call")["method_is"], "sure");
    assert_eq!(find(&asks, "GET", "/api/live").expect("the stream")["by"], "stream");
    let form = find(&asks, "POST", "/api/contact").expect("the form");
    assert!(form["near"].as_str().unwrap().contains("name=\"words\""), "{form}");
    assert!(asks["asks"].as_array().unwrap().iter().all(|a| !a["address"].as_str().unwrap().contains("logo")), "a file is not a call: {asks}");
    // Nothing was changed by reading.
    let page = ok(&app, &b, "get_site_file", json!({ "path": "shop/app.js" }));
    assert!(page.to_string().contains("fetch(\\\"/api/orders\\\""), "{page}");
}
