//! A Socket.IO connection that stops answering the server's pings is ended, and its disconnect runs; a polling
//! session that is never polled again ends the same way. Apart from `socketio.rs`: the pings here are made quick
//! (`HC_TEST_SOCKETIO_PING`), which would hurry every other session of the same test program.
mod common;
use common::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_stops_answering_pings_is_ended() {
    // A ping every 300 ms, 300 ms to answer it.
    std::env::set_var("HC_TEST_SOCKETIO_PING", "300,300");
    let app = app();
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/_fn/game.js", "note": "t", "content": r#"
export default function (req) {
  if (req.event === "join_game") socket.join("g");
  if (req.event === "disconnect") signal("g", req.body, { event: "gone" });
}
"# }));
    ok(&app, &builder(), "write_site_file", json!({ "path": "_server/_fn/size.js", "note": "t", "content": "export default () => ({ n: rooms.size('g') })" }));
    write_routes(&app, "site", r#"[{"path": "/", "socketio": "game", "fn": "game"}, {"path": "/size", "fn": "size"}]"#);
    publish_all(&app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(cms_harness::serve::serve(listener, cms_harness::api::router(app.clone()), None, std::future::pending()));
    let at = format!("ws://127.0.0.1:{port}/?EIO=4&transport=websocket");
    let (mut kept, _) = tokio_tungstenite::connect_async(&at).await.unwrap();
    let (mut lost, _) = tokio_tungstenite::connect_async(&at).await.unwrap();
    for ws in [&mut kept, &mut lost] {
        let hs: Value = serde_json::from_str(next(ws).await.unwrap().to_text().unwrap().strip_prefix('0').unwrap()).unwrap();
        assert_eq!((hs["pingInterval"].as_u64(), hs["pingTimeout"].as_u64()), (Some(300), Some(300)));
        ws.send(Message::Text("40".into())).await.unwrap();
        assert!(next(ws).await.unwrap().to_text().unwrap().starts_with("40{"));
        ws.send(Message::Text(r#"42["join_game"]"#.into())).await.unwrap();
    }
    // One answers every ping for a while and stays; the other answers none and is ended, its disconnect run.
    let began = std::time::Instant::now();
    let (mut pings, mut gone) = (0, None);
    while began.elapsed() < std::time::Duration::from_secs(2) {
        match next(&mut kept).await {
            Some(Message::Text(t)) if t.as_str() == "2" => {
                pings += 1;
                kept.send(Message::Text("3".into())).await.unwrap();
            }
            Some(Message::Text(t)) if t.contains("gone") => gone = Some(t.to_string()),
            Some(Message::Text(t)) => panic!("{t}"),
            _ => panic!("the connection that answers its pings is not ended"),
        }
    }
    assert!(pings >= 3, "{pings} pings");
    assert_eq!(gone.as_deref(), Some(r#"42["gone","ping timeout"]"#));
    let mut ended = false;
    for _ in 0..10 {
        match next(&mut lost).await {
            Some(Message::Text(t)) if t.as_str() == "2" => continue,
            Some(Message::Close(_)) | None => {
                ended = true;
                break;
            }
            Some(other) => panic!("{other:?}"),
        }
    }
    assert!(ended, "no pong, no connection");
    assert_eq!(get(&app, "/size", None).await.2["n"], 1);

    // A polling session nobody polls again is gone after a ping's interval and timeout.
    let (_, _, hello) = get_text_status(&app, "/?EIO=4&transport=polling").await;
    let hs: Value = serde_json::from_str(hello.strip_prefix('0').unwrap()).unwrap();
    let polled = format!("/?EIO=4&transport=polling&sid={}", hs["sid"].as_str().unwrap());
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    let (status, _, said) = get_text_status(&app, &polled).await;
    assert_eq!((status.as_u16(), said.as_str()), (400, r#"{"code":1,"message":"Session ID unknown"}"#));
}

async fn next(ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>) -> Option<Message> {
    tokio::time::timeout(std::time::Duration::from_millis(1500), ws.next()).await.ok().flatten().and_then(Result::ok)
}

async fn get_text_status(app: &cms_harness::Shared, path: &str) -> (axum::http::StatusCode, axum::http::HeaderMap, String) {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let resp = cms_harness::api::router(app.clone()).oneshot(axum::http::Request::get(path).body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let (s, h) = (resp.status(), resp.headers().clone());
    (s, h, String::from_utf8(resp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
}
