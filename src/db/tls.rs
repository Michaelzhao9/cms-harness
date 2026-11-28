//! TLS to Postgres, as libpq reads `sslmode` and `sslrootcert` in the address:
//! - `disable`: plain. So is an address that says nothing, as it always was.
//! - `prefer`: TLS when the server has it, else plain; the certificate is not checked.
//! - `require`: TLS or nothing; the certificate is not checked, unless `sslrootcert` names a root (then as `verify-ca`).
//! - `verify-ca`: the certificate's chain is checked; `verify-full`: its chain and the host name in the address.
//!
//! The chain is checked against `sslrootcert` when the address names a file, else against the roots browsers
//! trust (Mozilla's, built in; `sslrootcert=system` says the same). A certificate that signs itself is trusted
//! when `sslrootcert` holds that very certificate, as libpq trusts it. The host name is read from the
//! certificate's subjectAltName, as browsers read it, not from its CN. The driver knows the first three modes
//! only and no `sslrootcert`, so both are taken out of the address before it reads the rest.

use super::{Error, Result};
use postgres::config::SslMode;
use postgres::tls::{ChannelBinding, MakeTlsConnect, TlsConnect, TlsStream};
use postgres::Socket;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::server::ParsedCertificate;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// What the driver reads of `url`, and the TLS it opens the connection with (`None`: plain).
pub fn read(url: &str) -> Result<(postgres::Config, Option<Tls>)> {
    let (rest, mode, root) = split(url);
    let mut config: postgres::Config = rest.parse().map_err(|e: postgres::Error| Error::Other(e.to_string()))?;
    let (ssl, check) = match (mode.as_str(), &root) {
        ("" | "disable", _) => (SslMode::Disable, None),
        ("prefer", _) => (SslMode::Prefer, Some(Check::Nothing)),
        ("require", None) => (SslMode::Require, Some(Check::Nothing)),
        ("require", Some(_)) | ("verify-ca", _) => (SslMode::Require, Some(Check::Chain)),
        ("verify-full", _) => (SslMode::Require, Some(Check::Full)),
        (other, _) => return Err(Error::Other(format!("数据库地址里的 sslmode={other} 不认识：可以是 disable、prefer、require、verify-ca 或 verify-full。"))),
    };
    config.ssl_mode(ssl);
    Ok((config, check.map(|check| tls(check, root.as_deref())).transpose()?))
}

/// `url` without `sslmode` and `sslrootcert`, and their values.
fn split(url: &str) -> (String, String, Option<String>) {
    let Some((base, query)) = url.split_once('?') else { return (url.to_string(), String::new(), None) };
    let decode = |v: &str| percent_encoding::percent_decode_str(v).decode_utf8_lossy().into_owned();
    let (mut mode, mut root, mut kept) = (String::new(), None, vec![]);
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some(("sslmode", v)) => mode = decode(v),
            Some(("sslrootcert", v)) => root = Some(decode(v)),
            _ => kept.push(pair),
        }
    }
    let rest = if kept.is_empty() { base.to_string() } else { format!("{base}?{}", kept.join("&")) };
    (rest, mode, root)
}

/// How much of the server's certificate is checked.
#[derive(Clone, Copy, Debug)]
enum Check {
    Nothing,
    Chain,
    Full,
}

fn tls(check: Check, root: Option<&str>) -> Result<Tls> {
    let (mut roots, mut own) = (RootCertStore::empty(), vec![]);
    let file = root.filter(|r| *r != "system");
    match file {
        Some(path) => {
            let unread = |e: &dyn std::fmt::Display| Error::Other(format!("读不了 sslrootcert 指定的证书 {path}：{e}"));
            for cert in CertificateDer::pem_file_iter(path).map_err(|e| unread(&e))? {
                let cert = cert.map_err(|e| unread(&e))?;
                roots.add(cert.clone()).map_err(|e| unread(&e))?;
                own.push(cert);
            }
        }
        None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    // Fails only for a file with no certificate in it.
    let full = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(|e| Error::Other(format!("sslrootcert 指定的 {} 里没有可用的证书：{e}", file.unwrap_or_default())))?;
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Other(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Verifier { full, check, own }))
        .with_no_client_auth();
    Ok(Tls(Arc::new(config)))
}

/// The certificate checked as far as `check` says: all of it, its chain and not its name, or nothing. The
/// handshake's signatures are checked all the same, so the server holds the key of the certificate it shows.
#[derive(Debug)]
struct Verifier {
    full: Arc<WebPkiServerVerifier>,
    check: Check,
    /// The certificates in `sslrootcert`, as they are.
    own: Vec<CertificateDer<'static>>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(&self, end: &CertificateDer<'_>, more: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let checked = match self.full.verify_server_cert(end, more, name, ocsp, now) {
            // The very certificate `sslrootcert` holds: no chain to check, only its name.
            // ponytail: its dates are not looked at, as nothing signed it; a CA-signed certificate's are.
            Err(_) if self.own.iter().any(|c| c.as_ref() == end.as_ref()) => {
                rustls::client::verify_server_name(&ParsedCertificate::try_from(end)?, name).map(|()| ServerCertVerified::assertion())
            }
            checked => checked,
        };
        match (checked, self.check) {
            // The name is looked at once the chain has passed.
            (Err(rustls::Error::InvalidCertificate(CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. })), Check::Chain) => Ok(ServerCertVerified::assertion()),
            (Err(_), Check::Nothing) => Ok(ServerCertVerified::assertion()),
            (checked, _) => checked,
        }
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.full.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.full.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.full.supported_verify_schemes()
    }
}

/// What the driver opens a TLS connection with.
#[derive(Clone)]
pub struct Tls(Arc<ClientConfig>);

impl MakeTlsConnect<Socket> for Tls {
    type Stream = Stream;
    type TlsConnect = Connect;
    type Error = io::Error;

    fn make_tls_connect(&mut self, host: &str) -> io::Result<Connect> {
        let name = ServerName::try_from(host.to_string()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        Ok(Connect(self.0.clone(), name))
    }
}

pub struct Connect(Arc<ClientConfig>, ServerName<'static>);

impl TlsConnect<Socket> for Connect {
    type Stream = Stream;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<Stream>> + Send>>;

    fn connect(self, socket: Socket) -> Self::Future {
        let Connect(config, name) = self;
        Box::pin(async move { tokio_rustls::TlsConnector::from(config).connect(name, socket).await.map(Stream) })
    }
}

/// One connection, encrypted.
pub struct Stream(tokio_rustls::client::TlsStream<Socket>);

impl TlsStream for Stream {
    // ponytail: no channel binding, so the password exchange is SCRAM-SHA-256 inside TLS, not SCRAM-SHA-256-PLUS
    // bound to it; that guards an unchecked certificate (`require`) against a relay. Hash the server's
    // certificate here (tls-server-end-point) if that is wanted.
    fn channel_binding(&self) -> ChannelBinding {
        ChannelBinding::none()
    }
}

impl AsyncRead for Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().0).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_shutdown(cx)
    }
}

const UNKNOWN: &str = "Postgres 服务器的证书不是由信任的机构签发的，不连接：用 sslrootcert=<文件> 指定给它签名的 CA 证书（它自己签发自己的，就指定它本身）。";

/// A connection refused over TLS, said so whoever set the address knows what to change; `None` for any other
/// failure. Nothing of the address is in it.
pub fn said(e: &postgres::Error) -> Option<Error> {
    let mut cause = std::error::Error::source(e);
    while let Some(c) = cause {
        // What the handshake refused, inside the I/O error that carried it.
        if let Some(refused) = c.downcast_ref::<io::Error>().and_then(io::Error::get_ref).and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
            use CertificateError::{NotValidForName, NotValidForNameContext, UnknownIssuer};
            return Some(Error::Other(match refused {
                rustls::Error::InvalidCertificate(NotValidForName | NotValidForNameContext { .. }) => {
                    "Postgres 服务器的证书上没有地址里的这个主机名，按 sslmode=verify-full 不连接：地址里要写证书上的名字（证书的 subjectAltName 里的名字，CN 不算）。".to_string()
                }
                // A certificate that signs itself is a CA's, to the roots.
                rustls::Error::InvalidCertificate(UnknownIssuer) => UNKNOWN.to_string(),
                rustls::Error::InvalidCertificate(CertificateError::Other(o)) if o.to_string() == "CaUsedAsEndEntity" => UNKNOWN.to_string(),
                rustls::Error::InvalidCertificate(_) => format!("Postgres 服务器的证书没有通过检查，不连接：{refused}"),
                _ => format!("和 Postgres 服务器建立加密连接没有成功：{refused}"),
            }));
        }
        if c.to_string() == "server does not support TLS" {
            return Some(Error::Other("这个 Postgres 服务器不接受加密连接，而 sslmode 要求加密：给服务器配上 TLS，或者把 sslmode 改成 prefer 或 disable。".into()));
        }
        cause = c.source();
    }
    // Postgres's own words when its rules let in encrypted connections only.
    let db = e.as_db_error().filter(|db| db.message().contains("no encryption"))?;
    Some(Error::Other(format!("这个 Postgres 服务器只接受加密连接：在数据库地址里加上 sslmode=require（还要检查证书就用 sslmode=verify-full）。服务器说：{}", db.message())))
}
