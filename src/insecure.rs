//! An HTTP client which does not verify the certificates of the servers, for
//! `--no-verify-ssl`. The HTTP client of the SDK always verifies them.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use aws_sdk_s3::config::SharedHttpClient;
use aws_smithy_runtime_api::client::http::{
    HttpConnector, HttpConnectorFuture, SharedHttpConnector, http_client_fn,
};
use aws_smithy_runtime_api::client::orchestrator::{HttpRequest, HttpResponse};
use aws_smithy_runtime_api::client::result::ConnectorError;
use aws_smithy_types::body::SdkBody;
use aws_smithy_types::retry::ErrorKind;
use http::Uri;
use hyper::rt::{Read, ReadBufCursor, Write};
use hyper_rustls::{HttpsConnector, MaybeHttpsStream};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector as TcpConnector;
use hyper_util::client::legacy::connect::proxy::Tunnel;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::client::proxy::matcher::Matcher;
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use tokio::net::TcpStream;
use tower_service::Service;

use crate::error::{Error, Timeout, TimeoutError, sources};

/// Creates an HTTP client which accepts any certificates of the servers, and
/// sends the requests through the proxies of the environment variables.
pub fn http_client(
    connect_timeout: Option<Duration>,
    read_timeout: Option<Duration>,
) -> Result<SharedHttpClient, Error> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|err| Error::new(err.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoVerifier(provider)))
        .with_no_client_auth();
    let matcher = Arc::new(Matcher::from_env());
    let mut tcp = TcpConnector::new();
    tcp.enforce_http(false);
    tcp.set_connect_timeout(connect_timeout);
    // The connections to the proxies of HTTPS are also not verified, and use
    // HTTP/1.1 for the CONNECT requests and the forwarded requests.
    let proxy = hyper_rustls::HttpsConnectorBuilder::new()
        .with_tls_config(config.clone())
        .https_or_http()
        .enable_http1()
        .wrap_connector(tcp.clone());
    let https = hyper_rustls::HttpsConnectorBuilder::new()
        .with_tls_config(config)
        .https_or_http()
        .enable_http1()
        .enable_http2()
        .wrap_connector(ProxyConnector {
            tcp,
            proxy,
            matcher: matcher.clone(),
        });
    // The connector is shared to reuse the connections across the requests.
    let connector = SharedHttpConnector::new(Connector {
        client: Client::builder(TokioExecutor::new()).build(https),
        matcher,
        read_timeout,
    });
    Ok(http_client_fn(move |_, _| connector.clone()))
}

#[derive(Debug)]
struct Connector {
    client: Client<HttpsConnector<ProxyConnector>, SdkBody>,
    matcher: Arc<Matcher>,
    read_timeout: Option<Duration>,
}

impl HttpConnector for Connector {
    fn call(&self, request: HttpRequest) -> HttpConnectorFuture {
        let client = self.client.clone();
        let matcher = self.matcher.clone();
        let read_timeout = self.read_timeout;
        HttpConnectorFuture::new(async move {
            let mut request = request
                .try_into_http1x()
                .map_err(|err| ConnectorError::user(err.into()))?;
            // The requests of HTTP forwarded by the proxies carry the
            // credentials of the proxies, which the CONNECT requests carry
            // for the requests of HTTPS.
            if request.uri().scheme() == Some(&http::uri::Scheme::HTTP)
                && let Some(auth) = matcher
                    .intercept(request.uri())
                    .and_then(|intercept| intercept.basic_auth().cloned())
            {
                request
                    .headers_mut()
                    .entry(http::header::PROXY_AUTHORIZATION)
                    .or_insert(auth);
            }
            let response = client.request(request);
            let response = match read_timeout {
                Some(timeout) => tokio::time::timeout(timeout, response)
                    .await
                    .map_err(|err| timeout_error(Timeout::Read, err.into()))?,
                None => response.await,
            };
            let response = response.map_err(|err| {
                if err.is_connect() {
                    if is_connect_timeout(&err) {
                        timeout_error(Timeout::Connect, err.into())
                    } else {
                        ConnectorError::io(err.into())
                    }
                } else {
                    match std::error::Error::source(&err)
                        .and_then(|err| err.downcast_ref::<hyper::Error>())
                    {
                        Some(hyper_err) => connector_error(hyper_err)(err.into()),
                        None => ConnectorError::other(err.into(), None),
                    }
                }
            })?;
            HttpResponse::try_from(response.map(SdkBody::from_body_1_x))
                .map_err(|err| ConnectorError::other(err.into(), None))
        })
    }
}

/// Returns the constructor of the error from the error of hyper, classified
/// like the client of the SDK to retry the same errors, e.g. the connections
/// reset or closed before the responses.
fn connector_error(err: &hyper::Error) -> fn(BoxError) -> ConnectorError {
    if err.is_user() {
        ConnectorError::user
    } else if err.is_closed()
        || err.is_canceled()
        || sources(err).any(|err| err.is::<std::io::Error>())
    {
        ConnectorError::io
    } else if err.is_incomplete_message() {
        |err| ConnectorError::other(err, Some(ErrorKind::TransientError))
    } else {
        |err| ConnectorError::other(err, None)
    }
}

fn timeout_error(kind: Timeout, source: BoxError) -> ConnectorError {
    ConnectorError::timeout(Box::new(TimeoutError { kind, source }))
}

/// Returns whether the error is the timeout of the connection, which the TCP
/// connector reports by the I/O error of `TimedOut` wrapping `Elapsed`, unlike
/// the timeouts of the connections reported by the system.
fn is_connect_timeout(err: &(dyn std::error::Error + 'static)) -> bool {
    sources(err).any(|err| {
        err.downcast_ref::<std::io::Error>().is_some_and(|err| {
            err.kind() == std::io::ErrorKind::TimedOut
                && err
                    .get_ref()
                    .is_some_and(|inner| inner.is::<tokio::time::error::Elapsed>())
        })
    })
}

/// Connects to the servers directly or through the CONNECT tunnels of the
/// proxies, over which the TLS connections are established. The requests of
/// HTTP are forwarded by the proxies instead, since the proxies may allow the
/// CONNECT requests only to the ports of HTTPS.
#[derive(Clone, Debug)]
struct ProxyConnector {
    tcp: TcpConnector,
    proxy: HttpsConnector<TcpConnector>,
    matcher: Arc<Matcher>,
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

impl Service<Uri> for ProxyConnector {
    type Response = Stream;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.tcp.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        match self.matcher.intercept(&dst) {
            Some(intercept) if dst.scheme() == Some(&http::uri::Scheme::HTTPS) => {
                let mut tunnel = Tunnel::new(intercept.uri().clone(), self.proxy.clone());
                if let Some(auth) = intercept.basic_auth() {
                    tunnel = tunnel.with_auth(auth.clone());
                }
                Box::pin(async move { Ok(Stream::new(tunnel.call(dst).await?, false)) })
            }
            Some(intercept) => {
                let connecting = self.proxy.clone().call(intercept.uri().clone());
                Box::pin(async move { Ok(Stream::new(connecting.await?, true)) })
            }
            None => {
                let connecting = self.tcp.call(dst);
                Box::pin(async move {
                    Ok(Stream::new(
                        MaybeHttpsStream::Http(connecting.await?),
                        false,
                    ))
                })
            }
        }
    }
}

/// The connection to the server, or to the proxy forwarding the requests,
/// to which the client sends the requests in the absolute form.
struct Stream {
    inner: MaybeHttpsStream<TokioIo<TcpStream>>,
    forwarded: bool,
}

impl Stream {
    fn new(inner: MaybeHttpsStream<TokioIo<TcpStream>>, forwarded: bool) -> Self {
        Self { inner, forwarded }
    }
}

impl Connection for Stream {
    fn connected(&self) -> Connected {
        self.inner.connected().proxy(self.forwarded)
    }
}

impl Read for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl Write for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// Accepts any certificates, while the signatures are verified with the
/// crypto provider.
#[derive(Debug)]
struct NoVerifier(Arc<CryptoProvider>);

impl ServerCertVerifier for NoVerifier {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_timeouts() {
        let elapsed = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::ZERO, std::future::pending::<()>()).await
            })
            .unwrap_err();
        let err = std::io::Error::new(std::io::ErrorKind::TimedOut, elapsed);
        assert!(is_connect_timeout(&err));
        // The timeouts of the connections reported by the system are not the
        // timeouts of the connector.
        let err = std::io::Error::from(std::io::ErrorKind::TimedOut);
        assert!(!is_connect_timeout(&err));
    }
}
