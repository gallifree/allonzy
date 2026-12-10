//! Encrypted connections between devices.
//!
//! QUIC is preferred, then DTLS over UDP (the only transport older
//! versions speak), then TLS over TCP for networks that block UDP.
//! All of them use the same certificate and fingerprints.

use std::{
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex as SyncMutex},
    time::Duration,
};

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::{
    DigitallySignedStruct, DistinguishedName, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, ring, verify_tls13_signature},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
    version::TLS13,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Mutex,
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::sync::CancellationToken;
use webrtc_dtls::{conn::DTLSConn, crypto::Certificate};
use webrtc_util::Conn;

use crate::crypto;

const ALPN: &[u8] = b"allonzy";
/// Sent by the connecting side to open the event stream and echoed by the
/// listening side once it has authorized the peer. With TLS 1.3 the client's
/// handshake completes before the server has looked at its certificate.
const STREAM_VERSION: u8 = 1;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const SEND_TIMEOUT: Duration = Duration::from_secs(1);
/// Pings are sent every 500ms, so a silent peer is gone.
const RECV_TIMEOUT: Duration = Duration::from_secs(10);
const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CLIPBOARD_SIZE: usize = 32 * 1024 * 1024;

/// QUIC can't share the UDP port with DTLS, so it uses the next one.
fn quic_port(port: u16) -> Option<u16> {
    port.checked_add(1)
}

/// An established connection, regardless of the protocol used.
#[derive(Clone)]
pub(crate) enum Transport {
    Dtls(Arc<dyn Conn + Send + Sync>),
    Stream(Arc<StreamConn>),
}

impl Transport {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Transport::Dtls(_) => "DTLS/UDP",
            Transport::Stream(s) if s.quic.is_some() => "QUIC",
            Transport::Stream(_) => "TLS/TCP",
        }
    }

    pub(crate) async fn send(&self, buf: &[u8]) -> io::Result<()> {
        match self {
            Transport::Dtls(c) => c.send(buf).await.map(drop).map_err(io::Error::other),
            Transport::Stream(c) => c.send(buf).await,
        }
    }

    /// receive one event into `buf`
    pub(crate) async fn recv(&self, buf: &mut [u8]) -> io::Result<()> {
        match self {
            Transport::Dtls(c) => c.recv(buf).await.map(drop).map_err(io::Error::other),
            Transport::Stream(c) => c.recv(buf).await,
        }
    }

    pub(crate) async fn close(&self) {
        match self {
            Transport::Dtls(c) => drop(c.close().await),
            Transport::Stream(c) => c.close(),
        }
    }

    /// Sends the clipboard, unless the peer already has it. QUIC only: there,
    /// it uses a stream of its own and does not hold up input events.
    pub(crate) async fn send_clipboard(&self, message: &[u8]) -> io::Result<()> {
        let Transport::Stream(conn) = self else {
            return Ok(());
        };
        let Some(quic) = &conn.quic else {
            return Ok(());
        };
        if message.len() > MAX_CLIPBOARD_SIZE {
            return Err(io::Error::other("too large"));
        }
        if !conn.clipboard_changed(message) {
            return Ok(());
        }
        let mut stream = quic.open_uni().await?;
        let _ = stream.set_priority(-1);
        let res = timed(CLIPBOARD_TIMEOUT, async {
            stream.write_all(message).await.map_err(Into::into)
        })
        .await;
        if res.is_err() {
            // dropping it would make the peer believe the message is complete
            let _ = stream.reset(0u32.into());
            conn.clipboard.lock().expect("lock").take();
        }
        res
    }

    /// Receives a clipboard, `None` if that one could not be received.
    pub(crate) async fn recv_clipboard(&self) -> io::Result<Option<Vec<u8>>> {
        let Transport::Stream(conn) = self else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        let Some(quic) = &conn.quic else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        let mut stream = quic.accept_uni().await?;
        let read = async {
            stream
                .read_to_end(MAX_CLIPBOARD_SIZE)
                .await
                .map_err(io::Error::other)
        };
        match timed(CLIPBOARD_TIMEOUT, read).await {
            Ok(message) => {
                conn.clipboard_changed(&message);
                Ok(Some(message))
            }
            Err(e) => {
                log::warn!("could not receive clipboard: {e}");
                Ok(None)
            }
        }
    }

    /// certificate fingerprint of the peer
    pub(crate) async fn peer_fingerprint(&self) -> Option<String> {
        match self {
            Transport::Dtls(c) => {
                let conn: &DTLSConn = c.as_any().downcast_ref().expect("dtls conn");
                let certs = conn.connection_state().await.peer_certificates;
                certs.first().map(|c| crypto::generate_fingerprint(c))
            }
            Transport::Stream(c) => Some(c.fingerprint.clone()),
        }
    }
}

type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// Events framed on a reliable stream (QUIC or TLS/TCP), each one
/// prefixed with its length as a single byte.
pub(crate) struct StreamConn {
    reader: Mutex<Reader>,
    writer: Mutex<Writer>,
    closed: CancellationToken,
    fingerprint: String,
    quic: Option<quinn::Connection>,
    /// hash of the clipboard both sides have
    clipboard: SyncMutex<Option<u64>>,
}

impl StreamConn {
    /// remembers the clipboard and returns whether it is a new one
    fn clipboard_changed(&self, message: &[u8]) -> bool {
        let mut hasher = DefaultHasher::new();
        message.hash(&mut hasher);
        let hash = Some(hasher.finish());
        std::mem::replace(&mut *self.clipboard.lock().expect("lock"), hash) != hash
    }

    async fn send(&self, buf: &[u8]) -> io::Result<()> {
        // a single write, so that an event is never split across packets
        let mut frame = vec![u8::try_from(buf.len()).map_err(io::Error::other)?];
        frame.extend_from_slice(buf);
        let write = async {
            let mut writer = self.writer.lock().await;
            writer.write_all(&frame).await?;
            writer.flush().await
        };
        let res = tokio::select! {
            biased;
            _ = self.closed.cancelled() => Err(io::ErrorKind::NotConnected.into()),
            res = timed(SEND_TIMEOUT, write) => res,
        };
        if res.is_err() {
            // possibly a partial write: the stream is unusable now
            self.close();
        }
        res
    }

    async fn recv(&self, buf: &mut [u8]) -> io::Result<()> {
        let read = async {
            let mut reader = self.reader.lock().await;
            let mut frame = vec![0; reader.read_u8().await? as usize];
            reader.read_exact(&mut frame).await?;
            // a newer peer may send events longer than any we know
            let len = frame.len().min(buf.len());
            buf[..len].copy_from_slice(&frame[..len]);
            Ok(())
        };
        let res = tokio::select! {
            biased;
            _ = self.closed.cancelled() => Err(io::ErrorKind::NotConnected.into()),
            res = timed(RECV_TIMEOUT, read) => res,
        };
        if res.is_err() {
            self.close();
        }
        res
    }

    fn close(&self) {
        self.closed.cancel();
        if let Some(quic) = &self.quic {
            quic.close(0u32.into(), b"");
        }
    }
}

/// peer connection of which the TLS handshake is done
struct Handshake {
    reader: Reader,
    writer: Writer,
    fingerprint: String,
    quic: Option<quinn::Connection>,
}

impl Handshake {
    fn new(
        reader: impl AsyncRead + Send + Unpin + 'static,
        writer: impl AsyncWrite + Send + Unpin + 'static,
        certs: Option<&[CertificateDer<'_>]>,
        quic: Option<quinn::Connection>,
    ) -> io::Result<Self> {
        let cert = certs
            .and_then(|c| c.first())
            .ok_or_else(|| io::Error::other("peer sent no certificate"))?;
        Ok(Self {
            reader: Box::new(reader),
            writer: Box::new(writer),
            fingerprint: crypto::generate_fingerprint(cert),
            quic,
        })
    }

    async fn send_version(&mut self) -> io::Result<()> {
        self.writer.write_u8(STREAM_VERSION).await?;
        self.writer.flush().await
    }

    async fn recv_version(&mut self) -> io::Result<()> {
        match self.reader.read_u8().await? {
            STREAM_VERSION => Ok(()),
            v => Err(io::Error::other(format!("unknown stream version {v}"))),
        }
    }

    fn finish(self) -> Transport {
        Transport::Stream(Arc::new(StreamConn {
            reader: Mutex::new(self.reader),
            writer: Mutex::new(self.writer),
            closed: CancellationToken::new(),
            fingerprint: self.fingerprint,
            quic: self.quic,
            clipboard: Default::default(),
        }))
    }
}

async fn timed<T>(limit: Duration, f: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    timeout(limit, f)
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}

pub(crate) async fn connect_quic(addr: SocketAddr, cert: &Certificate) -> io::Result<Transport> {
    let port = quic_port(addr.port()).ok_or(io::ErrorKind::AddrNotAvailable)?;
    let crypto = QuicClientConfig::try_from(client_config(cert)?).map_err(io::Error::other)?;
    let config = quinn::ClientConfig::new(Arc::new(crypto));
    let endpoint = quinn::Endpoint::client((Ipv4Addr::UNSPECIFIED, 0).into())?;
    timed(HANDSHAKE_TIMEOUT, async {
        let conn = endpoint
            .connect_with(config, SocketAddr::new(addr.ip(), port), "ignored")
            .map_err(io::Error::other)?
            .await?;
        let (send, recv) = conn.open_bi().await?;
        let mut peer = quic_handshake(conn, send, recv)?;
        peer.send_version().await?;
        peer.recv_version().await?;
        Ok(peer.finish())
    })
    .await
}

pub(crate) async fn connect_tcp(addr: SocketAddr, cert: &Certificate) -> io::Result<Transport> {
    let connector = TlsConnector::from(Arc::new(client_config(cert)?));
    let name = ServerName::try_from("ignored").expect("valid name");
    timed(HANDSHAKE_TIMEOUT, async {
        let tcp = TcpStream::connect(addr).await?;
        tcp.set_nodelay(true)?;
        let tls = connector.connect(name, tcp).await?;
        let certs = tls.get_ref().1.peer_certificates().map(<[_]>::to_vec);
        let (reader, writer) = tokio::io::split(tls);
        let mut peer = Handshake::new(reader, writer, certs.as_deref(), None)?;
        peer.send_version().await?;
        peer.recv_version().await?;
        Ok(peer.finish())
    })
    .await
}

fn quic_handshake(
    conn: quinn::Connection,
    send: quinn::SendStream,
    recv: quinn::RecvStream,
) -> io::Result<Handshake> {
    let certs = conn
        .peer_identity()
        .and_then(|c| c.downcast::<Vec<CertificateDer<'static>>>().ok());
    Handshake::new(recv, send, certs.as_ref().map(|c| c.as_slice()), Some(conn))
}

/// An incoming connection that has yet to prove its identity.
pub(crate) enum Incoming {
    Quic(Box<quinn::Incoming>),
    Tcp(TcpStream, SocketAddr, TlsAcceptor),
}

/// Result of [`Incoming::accept`]
pub(crate) enum Accepted {
    Authorized(Transport),
    Rejected { fingerprint: String },
}

impl Incoming {
    pub(crate) fn addr(&self) -> SocketAddr {
        match self {
            Incoming::Quic(i) => i.remote_address(),
            Incoming::Tcp(_, addr, _) => *addr,
        }
    }

    pub(crate) async fn accept(
        self,
        is_authorized: impl FnOnce(&str) -> bool,
    ) -> io::Result<Accepted> {
        timed(HANDSHAKE_TIMEOUT, async {
            let mut peer = match self {
                Incoming::Quic(incoming) => {
                    let conn = (*incoming).await?;
                    let (send, recv) = conn.accept_bi().await?;
                    quic_handshake(conn, send, recv)?
                }
                Incoming::Tcp(tcp, _, acceptor) => {
                    tcp.set_nodelay(true)?;
                    let tls = acceptor.accept(tcp).await?;
                    let certs = tls.get_ref().1.peer_certificates().map(<[_]>::to_vec);
                    let (reader, writer) = tokio::io::split(tls);
                    Handshake::new(reader, writer, certs.as_deref(), None)?
                }
            };
            peer.recv_version().await?;
            // the only place deciding who may control this device over
            // QUIC / TCP: the TLS verifier accepts any certificate
            if !is_authorized(&peer.fingerprint) {
                if let Some(quic) = &peer.quic {
                    quic.close(1u32.into(), b"unauthorized");
                }
                return Ok(Accepted::Rejected {
                    fingerprint: peer.fingerprint,
                });
            }
            peer.send_version().await?;
            Ok(Accepted::Authorized(peer.finish()))
        })
        .await
    }
}

/// Listeners for QUIC and TCP. Both are optional: without them
/// peers fall back to DTLS.
pub(crate) struct StreamListener {
    quic: Option<quinn::Endpoint>,
    tcp: Option<(TcpListener, TlsAcceptor)>,
}

impl StreamListener {
    pub(crate) async fn bind(port: u16, cert: &Certificate) -> Self {
        let quic = bind_quic(port, cert)
            .inspect_err(|e| log::warn!("QUIC is not available: {e}"))
            .ok();
        let tcp = bind_tcp(port, cert)
            .await
            .inspect_err(|e| log::warn!("TCP is not available: {e}"))
            .ok();
        Self { quic, tcp }
    }

    /// Waits for the next connection attempt. Cancel safe.
    pub(crate) async fn accept(&self) -> Incoming {
        let quic = async {
            match &self.quic {
                Some(quic) => quic.accept().await,
                None => None,
            }
        };
        let tcp = async {
            match &self.tcp {
                Some((listener, acceptor)) => match listener.accept().await {
                    Ok((tcp, addr)) => Some(Incoming::Tcp(tcp, addr, acceptor.clone())),
                    Err(e) => {
                        log::warn!("accept: {e}");
                        // e.g. out of file descriptors: don't spin
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        None
                    }
                },
                None => None,
            }
        };
        tokio::select! {
            Some(incoming) = quic => Incoming::Quic(Box::new(incoming)),
            Some(incoming) = tcp => incoming,
            else => std::future::pending().await,
        }
    }

    /// Closes the listeners (and all QUIC connections), freeing the ports.
    pub(crate) async fn close(self) {
        if let Some(quic) = self.quic {
            quic.close(0u32.into(), b"");
            let _ = timeout(Duration::from_secs(1), quic.wait_idle()).await;
        }
        // the endpoint's background task still has to drop its socket
        tokio::task::yield_now().await;
    }
}

fn bind_quic(port: u16, cert: &Certificate) -> io::Result<quinn::Endpoint> {
    let port = quic_port(port).ok_or(io::ErrorKind::AddrNotAvailable)?;
    let crypto = QuicServerConfig::try_from(server_config(cert)?).map_err(io::Error::other)?;
    let config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    quinn::Endpoint::server(config, (Ipv4Addr::UNSPECIFIED, port).into())
}

async fn bind_tcp(port: u16, cert: &Certificate) -> io::Result<(TcpListener, TlsAcceptor)> {
    let acceptor = TlsAcceptor::from(Arc::new(server_config(cert)?));
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await?;
    Ok((listener, acceptor))
}

fn private_key(cert: &Certificate) -> io::Result<PrivateKeyDer<'static>> {
    let der = cert.private_key.serialized_der.clone();
    PrivateKeyDer::try_from(der).map_err(io::Error::other)
}

fn client_config(cert: &Certificate) -> io::Result<rustls::ClientConfig> {
    let verifier = Arc::new(AnyCertificate::new());
    let mut config = rustls::ClientConfig::builder_with_provider(verifier.0.clone())
        .with_protocol_versions(&[&TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(cert.certificate.clone(), private_key(cert)?)
        .map_err(io::Error::other)?;
    config.alpn_protocols = vec![ALPN.to_vec()];
    Ok(config)
}

fn server_config(cert: &Certificate) -> io::Result<rustls::ServerConfig> {
    let verifier = Arc::new(AnyCertificate::new());
    let mut config = rustls::ServerConfig::builder_with_provider(verifier.0.clone())
        .with_protocol_versions(&[&TLS13])
        .map_err(io::Error::other)?
        .with_client_cert_verifier(verifier)
        .with_single_cert(cert.certificate.clone(), private_key(cert)?)
        .map_err(io::Error::other)?;
    config.alpn_protocols = vec![ALPN.to_vec()];
    Ok(config)
}

/// Accepts any (self-signed) certificate, as long as the peer proves that it
/// holds the private key. Devices are identified by fingerprint instead:
/// see [`Incoming::accept`]. As with DTLS, the connecting side does not
/// verify who it connects to.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl AnyCertificate {
    fn new() -> Self {
        Self(Arc::new(ring::default_provider()))
    }

    fn verify(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn no_tls12() -> Result<HandshakeSignatureValid, rustls::Error> {
    Err(rustls::Error::General("TLS 1.2 is not supported".into()))
}

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        no_tls12()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.verify(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

impl ClientCertVerifier for AnyCertificate {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        no_tls12()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.verify(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}
