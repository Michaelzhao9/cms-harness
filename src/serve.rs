//! The accept loop, for plain HTTP and for HTTPS (`tls`): each connection in a task of its own, with a deadline
//! for its request's head (a client that sends it a byte at a time holds nothing for long), and no more than so many
//! at once from one address. Over TLS the greeting comes first, with a deadline of its own.

use crate::tls::Certs;
use crate::App;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::Router;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;

/// How long a request's head may take to arrive.
pub const HEAD: Duration = Duration::from_secs(20);
/// How long a TLS greeting may take to begin (the client's hello); getting a certificate for it may take longer.
const HELLO: Duration = Duration::from_secs(5);
/// The whole greeting, a certificate got for it included.
const GREETING: Duration = Duration::from_secs(90);
/// Connections open at once from one address. The reverse proxy in front (loopback, or `HC_TRUST_PROXY`) is every
/// visitor at once, and has no limit.
const PER_ADDRESS: usize = 64;
/// TLS greetings under way at once, from everyone, and from one address: a few addresses that open connections
/// and say nothing cannot hold every place.
const GREETINGS: usize = 1024;
const GREETINGS_PER_ADDRESS: usize = 8;
/// Connections open at once from everyone. Past this a new one is closed at once rather than the process running
/// out of file handles, which would stop it accepting anyone.
const AT_ONCE: usize = 8192;

/// Open connections by address (as the shield counts addresses: an IPv6 /64 is one); a connection holds its place
/// until it ends.
#[derive(Clone, Default)]
struct Open(Arc<Mutex<HashMap<String, usize>>>);

struct Place(Open, String);

impl Open {
    /// A place for one more connection from `ip`, unless `most` are open from it already (`None`: no limit).
    fn take(&self, ip: IpAddr, most: Option<usize>) -> Option<Place> {
        let key = crate::shield::key_of(ip);
        let mut open = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let n = open.entry(key.clone()).or_default();
        if most.is_some_and(|most| *n >= most) {
            if *n == 0 {
                open.remove(&key);
            }
            return None;
        }
        *n += 1;
        Some(Place(self.clone(), key))
    }

    fn total(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).values().sum()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut open = self.0 .0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = open.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.1);
            }
        }
    }
}

/// Serves `router` on `tcp` until `stop`, then lets open connections finish (ten seconds at most). With `tls`,
/// over HTTPS with the certificates it holds and gets.
pub async fn serve(tcp: TcpListener, router: Router, tls: Option<(Arc<Certs>, Arc<App>)>, stop: impl std::future::Future<Output = ()>) {
    let open = Open::default();
    let greeters = Open::default();
    let greeting = Arc::new(tokio::sync::Semaphore::new(GREETINGS));
    let trust_proxy = crate::web::trust_proxy();
    let (stopping, stopped) = tokio::sync::watch::channel(false);
    tokio::pin!(stop);
    loop {
        let (stream, peer) = tokio::select! {
            got = tcp.accept() => match got {
                Ok(c) => c,
                // Out of file handles and the like: a moment, then on.
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            _ = &mut stop => break,
        };
        let limited = !trust_proxy && !peer.ip().is_loopback();
        if open.total() >= AT_ONCE {
            continue;
        }
        let Some(place) = open.take(peer.ip(), limited.then_some(PER_ADDRESS)) else { continue };
        let (router, tls, greeting, greeters, stopped) = (router.clone(), tls.clone(), greeting.clone(), greeters.clone(), stopped.clone());
        tokio::spawn(async move {
            let _place = place;
            match tls {
                None => connection(TokioIo::new(stream), router, peer, stopped).await,
                Some((certs, app)) => {
                    let Some(greeter) = greeters.take(peer.ip(), limited.then_some(GREETINGS_PER_ADDRESS)) else { return };
                    let Ok(_greeting) = greeting.try_acquire() else { return };
                    let Ok(Some(tls)) = tokio::time::timeout(GREETING, greet(stream, &certs, &app)).await else { return };
                    drop(_greeting);
                    drop(greeter);
                    connection(TokioIo::new(tls), router, peer, stopped).await
                }
            }
        });
    }
    let _ = stopping.send(true);
    for _ in 0..100 {
        if open.total() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The TLS greeting: the client's hello (within `HELLO`), the name it asks for, its certificate.
async fn greet(stream: tokio::net::TcpStream, certs: &Certs, app: &Arc<App>) -> Option<tokio_rustls::server::TlsStream<tokio::net::TcpStream>> {
    let acceptor = tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), stream);
    let start = tokio::time::timeout(HELLO, acceptor).await.ok()?.ok()?;
    let name = start.client_hello().server_name().map(str::to_string)?;
    let (a, n) = (app.clone(), name.clone());
    let ours = tokio::task::spawn_blocking(move || crate::tls::ours(&a, &n)).await.unwrap_or(false);
    let config = certs.for_name(&name, ours).await.ok()?;
    tokio::time::timeout(HELLO, start.into_stream(config)).await.ok()?.ok()
}

/// One connection, HTTP/1.1, its requests answered by `router` with the caller's address beside them.
async fn connection<I>(io: I, router: Router, peer: SocketAddr, mut stopped: tokio::sync::watch::Receiver<bool>)
where
    I: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
{
    let service = hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
        req.extensions_mut().insert(ConnectInfo(peer));
        router.clone().oneshot(req.map(Body::new))
    });
    let mut builder = Builder::new(TokioExecutor::new());
    builder.http1().timer(TokioTimer::new()).header_read_timeout(HEAD);
    let conn = builder.serve_connection_with_upgrades(io, service);
    tokio::pin!(conn);
    tokio::select! {
        _ = conn.as_mut() => {}
        _ = stopped.changed() => {
            conn.as_mut().graceful_shutdown();
            let _ = conn.await;
        }
    }
}
