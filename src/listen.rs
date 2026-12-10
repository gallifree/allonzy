use allonzy_proto::{MAX_EVENT_SIZE, ProtoEvent};
use futures::{Stream, StreamExt};
use local_channel::mpsc::{Receiver, Sender, channel};
use rustls::pki_types::CertificateDer;
use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    rc::Rc,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use thiserror::Error;
use tokio::{
    sync::Mutex as AsyncMutex,
    task::{JoinHandle, spawn_local},
};
use webrtc_dtls::{
    config::{ClientAuthType::RequireAnyClientCert, Config, ExtendedMasterSecretType},
    crypto::Certificate,
    listener::listen,
};
use webrtc_util::{Error, conn::Listener};

use crate::{
    clipboard::Clipboard,
    crypto,
    transport::{Accepted, Incoming, StreamListener, Transport},
};

#[derive(Error, Debug)]
pub enum ListenerCreationError {
    #[error(transparent)]
    WebrtcUtil(#[from] webrtc_util::Error),
    #[error(transparent)]
    WebrtcDtls(#[from] webrtc_dtls::Error),
}

type Conns = Rc<AsyncMutex<Vec<(SocketAddr, Transport)>>>;

pub(crate) enum ListenEvent {
    Msg {
        event: ProtoEvent,
        addr: SocketAddr,
    },
    Accept {
        addr: SocketAddr,
        fingerprint: String,
    },
    Rejected {
        fingerprint: String,
    },
}

pub(crate) struct AllonzyListener {
    listen_rx: Receiver<ListenEvent>,
    listen_tx: Sender<ListenEvent>,
    listen_task: JoinHandle<()>,
    conns: Conns,
    clipboard: Option<Clipboard>,
    request_port_change: Sender<u16>,
    port_changed: Receiver<Result<u16, ListenerCreationError>>,
}

type VerifyPeerCertificateFn = Arc<
    dyn (Fn(&[Vec<u8>], &[CertificateDer<'static>]) -> Result<(), webrtc_dtls::Error>)
        + Send
        + Sync,
>;

impl AllonzyListener {
    pub(crate) async fn new(
        port: u16,
        cert: Certificate,
        authorized_keys: Arc<RwLock<HashMap<String, String>>>,
        clipboard: Option<Clipboard>,
    ) -> Result<Self, ListenerCreationError> {
        let (listen_tx, listen_rx) = channel();
        let (request_port_change, mut request_port_change_rx) = channel();
        let (port_changed_tx, port_changed) = channel();
        let connection_attempts: Arc<Mutex<VecDeque<String>>> = Default::default();

        let authorized = authorized_keys.clone();
        let verify_peer_certificate: Option<VerifyPeerCertificateFn> = {
            let connection_attempts = connection_attempts.clone();
            Some(Arc::new(
                move |certs: &[Vec<u8>], _chains: &[CertificateDer<'static>]| {
                    assert!(certs.len() == 1);
                    let fingerprints = certs
                        .iter()
                        .map(|c| crypto::generate_fingerprint(c))
                        .collect::<Vec<_>>();
                    if authorized
                        .read()
                        .expect("lock")
                        .contains_key(&fingerprints[0])
                    {
                        Ok(())
                    } else {
                        let fingerprint = fingerprints.into_iter().next().expect("fingerprint");
                        connection_attempts
                            .lock()
                            .expect("lock")
                            .push_back(fingerprint);
                        Err(webrtc_dtls::Error::ErrVerifyDataMismatch)
                    }
                },
            ))
        };
        let cfg = Config {
            certificates: vec![cert.clone()],
            extended_master_secret: ExtendedMasterSecretType::Require,
            client_auth: RequireAnyClientCert,
            verify_peer_certificate,
            ..Default::default()
        };

        let listen_addr = SocketAddr::new("0.0.0.0".parse().expect("invalid ip"), port);
        let mut listener = listen(listen_addr, cfg.clone()).await?;
        let mut streams = StreamListener::bind(port, &cert).await;
        let mut port = port;

        let conns: Conns = Rc::new(AsyncMutex::new(Vec::new()));

        let conns_clone = conns.clone();
        let clipboard_clone = clipboard.clone();
        let listen_task: JoinHandle<()> = {
            let listen_tx = listen_tx.clone();
            let connection_attempts = connection_attempts.clone();
            spawn_local(async move {
                loop {
                    let sleep = tokio::time::sleep(Duration::from_secs(2));
                    tokio::select! {
                        /* workaround for https://github.com/webrtc-rs/webrtc/issues/614 */
                        _ = sleep => continue,
                        c = listener.accept() => match c {
                            Ok((conn, addr)) => {
                                let conn = Transport::Dtls(conn);
                                let fingerprint = conn.peer_fingerprint().await.expect("cert");
                                add_conn(&conns_clone, addr, conn, fingerprint, &listen_tx).await;
                            },
                            Err(e) => {
                                if let Error::Std(ref e) = e {
                                    if let Some(e) = e.0.downcast_ref::<webrtc_dtls::Error>() {
                                        match e {
                                            webrtc_dtls::Error::ErrVerifyDataMismatch => {
                                                if let Some(fingerprint) = connection_attempts.lock().expect("lock").pop_front() {
                                                    listen_tx.send(ListenEvent::Rejected { fingerprint }).expect("channel closed");
                                                }
                                            }
                                            _ => log::warn!("accept: {e}"),
                                        }
                                    } else {
                                        log::warn!("accept: {e:?}");
                                    }
                                } else {
                                    log::warn!("accept: {e:?}");
                                }
                            }
                        },
                        incoming = streams.accept() => {
                            // must not block accepting others
                            spawn_local(accept_stream(
                                incoming,
                                authorized_keys.clone(),
                                conns_clone.clone(),
                                listen_tx.clone(),
                                clipboard_clone.clone(),
                            ));
                        },
                        new_port = request_port_change_rx.recv() => {
                            let new_port = new_port.expect("channel closed");
                            let listen_addr = SocketAddr::new("0.0.0.0".parse().expect("invalid ip"), new_port);
                            // the new port may be the one QUIC uses
                            streams.close().await;
                            match listen(listen_addr, cfg.clone()).await {
                                Ok(new_listener) => {
                                    let _ = listener.close().await;
                                    listener = new_listener;
                                    port = new_port;
                                    port_changed_tx.send(Ok(port)).expect("channel closed");
                                }
                                Err(e) => {
                                    log::warn!("unable to change port: {e}");
                                    port_changed_tx.send(Err(e.into())).expect("channel closed");
                                }
                            };
                            streams = StreamListener::bind(port, &cert).await;
                        },
                    };
                }
            })
        };

        Ok(Self {
            conns,
            clipboard,
            listen_rx,
            listen_tx,
            listen_task,
            port_changed,
            request_port_change,
        })
    }

    pub(crate) fn request_port_change(&mut self, port: u16) {
        self.request_port_change.send(port).expect("channel closed");
    }

    pub(crate) async fn port_changed(&mut self) -> Result<u16, ListenerCreationError> {
        self.port_changed.recv().await.expect("channel closed")
    }

    pub(crate) async fn terminate(&mut self) {
        self.listen_task.abort();
        let conns = self.conns.lock().await;
        for (_, conn) in conns.iter() {
            conn.close().await;
        }
        self.listen_tx.close();
    }

    pub(crate) async fn reply(&self, addr: SocketAddr, event: ProtoEvent) {
        log::trace!("reply {event} >=>=>=>=>=> {addr}");
        let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = event.into();
        let conns = self.conns.lock().await;
        for (a, conn) in conns.iter() {
            if *a == addr {
                let _ = conn.send(&buf[..len]).await;
            }
        }
    }

    /// send our clipboard to a connected device
    pub(crate) async fn share_clipboard(&self, addr: SocketAddr) {
        let Some(clipboard) = &self.clipboard else {
            return;
        };
        for (a, conn) in self.conns.lock().await.iter() {
            if *a == addr {
                clipboard.share(conn.clone());
            }
        }
    }

    pub(crate) async fn get_certificate_fingerprint(&self, addr: SocketAddr) -> Option<String> {
        if let Some(conn) = self
            .conns
            .lock()
            .await
            .iter()
            .find(|(a, _)| *a == addr)
            .map(|(_, c)| c.clone())
        {
            conn.peer_fingerprint().await
        } else {
            None
        }
    }
}

impl Stream for AllonzyListener {
    type Item = ListenEvent;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.listen_rx.poll_next_unpin(cx)
    }
}

async fn accept_stream(
    incoming: Incoming,
    authorized_keys: Arc<RwLock<HashMap<String, String>>>,
    conns: Conns,
    listen_tx: Sender<ListenEvent>,
    clipboard: Option<Clipboard>,
) {
    let addr = incoming.addr();
    let is_authorized = |fp: &str| authorized_keys.read().expect("lock").contains_key(fp);
    match incoming.accept(is_authorized).await {
        Ok(Accepted::Authorized(conn)) => {
            if let Some(clipboard) = clipboard {
                spawn_local(clipboard.receive(conn.clone()));
            }
            let fingerprint = conn.peer_fingerprint().await.expect("cert");
            add_conn(&conns, addr, conn, fingerprint, &listen_tx).await;
        }
        Ok(Accepted::Rejected { fingerprint }) => {
            let _ = listen_tx.send(ListenEvent::Rejected { fingerprint });
        }
        Err(e) => log::warn!("accept {addr}: {e}"),
    }
}

async fn add_conn(
    conns: &Conns,
    addr: SocketAddr,
    conn: Transport,
    fingerprint: String,
    listen_tx: &Sender<ListenEvent>,
) {
    log::info!("client connected via {}, ip: {addr}", conn.name());
    conns.lock().await.push((addr, conn.clone()));
    let _ = listen_tx.send(ListenEvent::Accept { addr, fingerprint });
    spawn_local(read_loop(conns.clone(), addr, conn, listen_tx.clone()));
}

async fn read_loop(
    conns: Conns,
    addr: SocketAddr,
    conn: Transport,
    listen_tx: Sender<ListenEvent>,
) {
    let mut b = [0u8; MAX_EVENT_SIZE];

    while conn.recv(&mut b).await.is_ok() {
        match b.try_into() {
            Ok(event) => listen_tx
                .send(ListenEvent::Msg { event, addr })
                .expect("channel closed"),
            Err(e) => {
                // Skip the malformed/unknown datagram and keep
                // listening. Each recv returns one full
                // event, so a parse error here can't desync a
                // stream; the next call gets a fresh, framed
                // message. This makes the protocol forward-
                // compatible: a peer running a newer Allonzy
                // version can introduce additional event types
                // and old peers will simply ignore them rather
                // than dropping the connection.
                log::debug!("ignoring undecodable event from {addr}: {e}");
            }
        }
    }
    log::info!("client disconnected {addr:?}");
    let mut conns = conns.lock().await;
    let index = conns
        .iter()
        .position(|(a, _)| *a == addr)
        .expect("connection not found");
    conns.remove(index);
}
