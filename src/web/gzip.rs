//! Answers compressed for a client that takes gzip: pages, styles, scripts, JSON, XML, SVG and other text.
//! Pictures, fonts, archives (backups), PDFs and uploads are sent as they are (most are compressed already), so
//! is an answer under a kilobyte or one already encoded, and so is anything streamed: an answer whose length is
//! not known when it starts, like the admin chat's events, goes out piece by piece as it always did.

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::io::Write;

/// Smaller answers are not worth it: gzip's own header and the work take back most of what it saves.
pub const MIN: usize = 1024;

/// A gzip copy of an answer's body made before (a cached page's), sent instead of compressing it again.
#[derive(Clone)]
pub struct Gzipped(pub Bytes);

/// `bytes` gzipped.
pub fn gzip(bytes: &[u8]) -> Bytes {
    let mut gz = flate2::write::GzEncoder::new(Vec::with_capacity(bytes.len() / 4), flate2::Compression::default());
    // Writing to memory does not fail.
    let _ = gz.write_all(bytes);
    gz.finish().unwrap_or_default().into()
}

/// Around everything (`api::router`), outside the handlers and the guard, so it sees each answer as it leaves.
pub async fn compress(req: Request, next: Next) -> Response {
    let wants = takes_gzip(req.headers());
    let upload = req.uri().path().starts_with("/uploads/");
    let mut resp = next.run(req).await;
    let made = resp.extensions_mut().remove::<Gzipped>();
    let size = resp.body().size_hint().exact();
    if upload || !compressible(resp.headers()) || resp.headers().contains_key(header::CONTENT_ENCODING) || size.is_none_or(|n| n < MIN as u64) {
        return resp;
    }
    // Which copy is sent depends on what was asked: caches in between must keep them apart.
    resp.headers_mut().append(header::VARY, HeaderValue::from_static("accept-encoding"));
    if !wants {
        return resp;
    }
    let (mut parts, body) = resp.into_parts();
    let gz = match made {
        Some(Gzipped(gz)) => gz,
        None => {
            // The whole body is in memory already: its length was known.
            let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
            // Off the async threads: a large answer takes a while.
            let Ok(gz) = tokio::task::spawn_blocking(move || gzip(&bytes)).await else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
            gz
        }
    };
    let h = &mut parts.headers;
    h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    h.remove(header::CONTENT_LENGTH);
    // The same content in other bytes: its validator says so (`W/`), and `If-None-Match` still matches it.
    if let Some(weak) = h.get(header::ETAG).and_then(|v| v.to_str().ok()).filter(|v| v.starts_with('"')).and_then(|v| HeaderValue::from_str(&format!("W/{v}")).ok()) {
        h.insert(header::ETAG, weak);
    }
    Response::from_parts(parts, Body::from(gz))
}

/// Whether `Accept-Encoding` names gzip with a weight above zero.
fn takes_gzip(h: &HeaderMap) -> bool {
    h.get_all(header::ACCEPT_ENCODING).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).any(|item| {
        let mut parts = item.split(';');
        let coding = parts.next().unwrap_or_default().trim();
        // An unreadable weight counts as zero: sending the body as it is is never wrong.
        let q = parts.find_map(|p| p.trim().strip_prefix("q=")).map_or(1.0, |q| q.trim().parse::<f32>().unwrap_or(0.0));
        (coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip")) && q > 0.0
    })
}

/// Text by its `Content-Type`; event streams are not, whatever their length.
fn compressible(h: &HeaderMap) -> bool {
    let kind = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    match kind.split_once('/') {
        Some(("text", sub)) => sub != "event-stream",
        Some(("application", sub)) => matches!(sub, "json" | "javascript" | "xml") || sub.ends_with("+json") || sub.ends_with("+xml"),
        Some(("image", "svg+xml")) => true,
        _ => false,
    }
}
