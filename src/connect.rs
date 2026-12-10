use crate::client::ClientManager;
use crate::clipboard::Clipboard;
use crate::config::local_commit;
use crate::transport::{self, Transport};
use allonzy_ipc::{ClientHandle, DEFAULT_PORT};
use allonzy_proto::{MAX_EVENT_SIZE, ProtoEvent};
use local_channel::mpsc::{Receiver, Sender, channel};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    io,
    net::SocketAddr,
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use thiserror::Error;
use tokio::{
    net::UdpSocket,
    sync::Mutex,
    task::{JoinSet, spawn_local},
};
use webrtc_dtls::{
    config::{Config, ExtendedMasterSecretType},
    conn::DTLSConn,
    crypto::Certificate,
};

#[derive(Debug, Error)]
pub(crate) enum AllonzyConnectionError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Dtls(#[from] webrtc_dtls::Error),
    #[error("not connected")]
    NotConnected,
    #[error("emulation is disabled on the target device")]
    TargetEmulationDisabled,
    #[error("Connection timed out")]
    Timeout,
}

const DEFAULT_CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);

/// transports in the order they are tried
#[derive(Clone, Copy, Debug)]
enum Protocol {
    Quic,
    Dtls,
    Tcp,
}

async fn connect(
    protocol: Protocol,
    addr: SocketAddr,
    cert: Certificate,
) -> Result<(Transport, SocketAddr), (SocketAddr, AllonzyConnectionError)> {
    log::info!("connecting to {addr} ({protocol:?}) ...");
    let res = match protocol {
        Protocol::Quic => transport::connect_quic(addr, &cert)
            .await
            .map_err(Into::into),
        Protocol::Dtls => connect_dtls(addr, cert).await,
        Protocol::Tcp => transport::connect_tcp(addr, &cert)
            .await
            .map_err(Into::into),
    };
    match res {
        Ok(conn) => Ok((conn, addr)),
        Err(e) => Err((addr, e)),
    }
}

async fn connect_dtls(
    addr: SocketAddr,
    cert: Certificate,
) -> Result<Transport, AllonzyConnectionError> {
    let conn = Arc::new(UdpSocket::bind("0.0.0.0:0").await?);
    conn.connect(addr).await?;
    let config = Config {
        certificates: vec![cert],
        server_name: "ignored".to_owned(),
        insecure_skip_verify: true,
        extended_master_secret: ExtendedMasterSecretType::Require,
        ..Default::default()
    };
    let timeout = tokio::time::sleep(DEFAULT_CONNECTION_TIMEOUT);
    tokio::select! {
        _ = timeout => Err(AllonzyConnectionError::Timeout),
        result = DTLSConn::new(conn, config, true, None) => Ok(Transport::Dtls(Arc::new(result?))),
    }
}

/// Connects to any of `addrs`. A transport is only
/// tried once the previous one has failed for all of them.
async fn connect_any(
    addrs: &[SocketAddr],
    cert: Certificate,
) -> Result<(Transport, SocketAddr), AllonzyConnectionError> {
    for protocol in [Protocol::Quic, Protocol::Dtls, Protocol::Tcp] {
        let mut joinset = JoinSet::new();
        for &addr in addrs {
            joinset.spawn_local(connect(protocol, addr, cert.clone()));
        }
        while let Some(r) = joinset.join_next().await {
            match r.expect("join error") {
                Ok(conn) => return Ok(conn),
                Err((a, e)) => log::warn!("failed to connect to {a} ({protocol:?}): `{e}`"),
            }
        }
    }
    Err(AllonzyConnectionError::NotConnected)
}

pub(crate) struct AllonzyConnection {
    cert: Certificate,
    client_manager: ClientManager,
    clipboard: Option<Clipboard>,
    conns: Rc<Mutex<HashMap<SocketAddr, Transport>>>,
    connecting: Rc<Mutex<HashSet<ClientHandle>>>,
    recv_rx: Receiver<(ClientHandle, ProtoEvent)>,
    recv_tx: Sender<(ClientHandle, ProtoEvent)>,
    ping_response: Rc<RefCell<HashSet<SocketAddr>>>,
}

impl AllonzyConnection {
    pub(crate) fn new(
        cert: Certificate,
        client_manager: ClientManager,
        clipboard: Option<Clipboard>,
    ) -> Self {
        let (recv_tx, recv_rx) = channel();
        Self {
            cert,
            client_manager,
            clipboard,
            conns: Default::default(),
            connecting: Default::default(),
            recv_rx,
            recv_tx,
            ping_response: Default::default(),
        }
    }

    pub(crate) async fn recv(&mut self) -> (ClientHandle, ProtoEvent) {
        self.recv_rx.recv().await.expect("channel closed")
    }

    /// send our clipboard to a connected client
    pub(crate) async fn share_clipboard(&self, handle: ClientHandle) {
        let Some(addr) = self.client_manager.active_addr(handle) else {
            return;
        };
        let conn = self.conns.lock().await.get(&addr).cloned();
        if let (Some(clipboard), Some(conn)) = (&self.clipboard, conn) {
            clipboard.share(conn);
        }
    }

    pub(crate) async fn send(
        &self,
        event: ProtoEvent,
        handle: ClientHandle,
    ) -> Result<(), AllonzyConnectionError> {
        let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = event.into();
        let buf = &buf[..len];
        if let Some(addr) = self.client_manager.active_addr(handle) {
            let conn = {
                let conns = self.conns.lock().await;
                conns.get(&addr).cloned()
            };
            if let Some(conn) = conn {
                if !self.client_manager.alive(handle) {
                    return Err(AllonzyConnectionError::TargetEmulationDisabled);
                }
                match conn.send(buf).await {
                    Ok(_) => {}
                    Err(e) => {
                        log::warn!("client {handle} failed to send: {e}");
                        disconnect(&self.client_manager, handle, addr, &self.conns).await;
                    }
                }
                log::trace!("{event} >->->->->- {addr}");
                return Ok(());
            }
        }

        // check if we are already trying to connect
        let mut connecting = self.connecting.lock().await;
        if !connecting.contains(&handle) {
            connecting.insert(handle);
            // connect in the background
            spawn_local(connect_to_handle(
                self.client_manager.clone(),
                self.cert.clone(),
                handle,
                self.conns.clone(),
                self.connecting.clone(),
                self.recv_tx.clone(),
                self.ping_response.clone(),
                self.clipboard.clone(),
            ));
        }
        Err(AllonzyConnectionError::NotConnected)
    }
}

#[allow(clippy::too_many_arguments)]
async fn connect_to_handle(
    client_manager: ClientManager,
    cert: Certificate,
    handle: ClientHandle,
    conns: Rc<Mutex<HashMap<SocketAddr, Transport>>>,
    connecting: Rc<Mutex<HashSet<ClientHandle>>>,
    tx: Sender<(ClientHandle, ProtoEvent)>,
    ping_response: Rc<RefCell<HashSet<SocketAddr>>>,
    clipboard: Option<Clipboard>,
) -> Result<(), AllonzyConnectionError> {
    log::info!("client {handle} connecting ...");
    // sending did not work, figure out active conn.
    if let Some(addrs) = client_manager.get_ips(handle) {
        let port = client_manager.get_port(handle).unwrap_or(DEFAULT_PORT);
        let addrs = addrs
            .into_iter()
            .map(|a| SocketAddr::new(a, port))
            .collect::<Vec<_>>();
        log::info!("client ({handle}) connecting ... (ips: {addrs:?})");
        let res = connect_any(&addrs, cert).await;
        let (conn, addr) = match res {
            Ok(c) => c,
            Err(e) => {
                connecting.lock().await.remove(&handle);
                return Err(e);
            }
        };
        log::info!("client ({handle}) connected @ {addr} via {}", conn.name());
        client_manager.set_active_addr(handle, Some(addr));
        conns.lock().await.insert(addr, conn.clone());
        connecting.lock().await.remove(&handle);

        // Best-effort version handshake. Send our commit hash once
        // immediately after the handshake; the listen side
        // mirrors a Hello back so the receive loop can populate
        // `peer_commit`.
        //
        // Only do this for peers that have sent us a Hello before:
        // released versions (<= v0.11.0) have no Hello event and close
        // the whole connection on an undecodable event, after which
        // they never answer pings and the client looks permanently
        // dead ("emulation is disabled on the target device").
        if client_manager.hello_capable(handle) {
            let (buf, len) = ProtoEvent::Hello {
                commit: local_commit(),
            }
            .into();
            if let Err(e) = conn.send(&buf[..len]).await {
                log::debug!("hello send to {addr} failed: {e}");
            }
        } else {
            log::debug!("not sending Hello to {addr}: peer support unknown");
        }

        if let Some(clipboard) = clipboard {
            spawn_local(clipboard.receive(conn.clone()));
        }

        // poll connection for active
        spawn_local(ping_pong(addr, conn.clone(), ping_response.clone()));

        // receiver
        spawn_local(receive_loop(
            client_manager,
            handle,
            addr,
            conn,
            conns,
            tx,
            ping_response.clone(),
        ));
        return Ok(());
    }
    connecting.lock().await.remove(&handle);
    Err(AllonzyConnectionError::NotConnected)
}

async fn ping_pong(
    addr: SocketAddr,
    conn: Transport,
    ping_response: Rc<RefCell<HashSet<SocketAddr>>>,
) {
    loop {
        let (buf, len) = ProtoEvent::Ping.into();

        // send 4 pings, at least one must be answered
        for _ in 0..4 {
            if let Err(e) = conn.send(&buf[..len]).await {
                log::warn!("{addr}: send error `{e}`, closing connection");
                let _ = conn.close().await;
                break;
            }
            log::trace!("PING >->->->->- {addr}");

            tokio::time::sleep(Duration::from_millis(500)).await;
        }

        if !ping_response.borrow_mut().remove(&addr) {
            log::warn!("{addr} did not respond, closing connection");
            let _ = conn.close().await;
            return;
        }
    }
}

async fn receive_loop(
    client_manager: ClientManager,
    handle: ClientHandle,
    addr: SocketAddr,
    conn: Transport,
    conns: Rc<Mutex<HashMap<SocketAddr, Transport>>>,
    tx: Sender<(ClientHandle, ProtoEvent)>,
    ping_response: Rc<RefCell<HashSet<SocketAddr>>>,
) {
    let mut buf = [0u8; MAX_EVENT_SIZE];
    while conn.recv(&mut buf).await.is_ok() {
        match buf.try_into() {
            Ok(event) => {
                log::trace!("{addr} <==<==<== {event}");
                match event {
                    ProtoEvent::Pong(b) => {
                        client_manager.set_active_addr(handle, Some(addr));
                        client_manager.set_alive(handle, b);
                        ping_response.borrow_mut().insert(addr);
                    }
                    ProtoEvent::Hello { commit } => {
                        client_manager.set_peer_commit(handle, Some(commit));
                    }
                    event => tx.send((handle, event)).expect("channel closed"),
                }
            }
            // Skip undecodable datagrams without dropping the
            // connection. Each recv is one framed message, so
            // skipping is safe and keeps us forward-compatible with
            // peers that send event types we don't yet know about.
            Err(e) => log::debug!("ignoring undecodable event from {addr}: {e}"),
        }
    }
    log::warn!("recv error");
    disconnect(&client_manager, handle, addr, &conns).await;
}

async fn disconnect(
    client_manager: &ClientManager,
    handle: ClientHandle,
    addr: SocketAddr,
    conns: &Mutex<HashMap<SocketAddr, Transport>>,
) {
    log::warn!("client ({handle}) @ {addr} connection closed");
    conns.lock().await.remove(&addr);
    client_manager.set_active_addr(handle, None);
    client_manager.set_peer_commit(handle, None);
    let active: Vec<SocketAddr> = conns.lock().await.keys().copied().collect();
    log::info!("active connections: {active:?}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        crypto,
        listen::{AllonzyListener, ListenEvent},
        transport::{Accepted, StreamListener},
    };
    use futures::StreamExt;
    use std::sync::RwLock;
    use tokio::{net::TcpListener, task::LocalSet};

    fn cert() -> Certificate {
        Certificate::generate_self_signed(["ignored".to_owned()]).unwrap()
    }

    fn local(port: u16) -> SocketAddr {
        SocketAddr::new("127.0.0.1".parse().unwrap(), port)
    }

    async fn listener(port: u16, authorized: &[&Certificate]) -> AllonzyListener {
        let keys = authorized
            .iter()
            .map(|c| (crypto::certificate_fingerprint(c), String::new()))
            .collect();
        AllonzyListener::new(port, cert(), Arc::new(RwLock::new(keys)), None)
            .await
            .unwrap()
    }

    /// events sent by the client arrive in order, replies get back
    async fn assert_works(conn: &Transport, listener: &mut AllonzyListener, client: &Certificate) {
        let Some(ListenEvent::Accept { addr, fingerprint }) = listener.next().await else {
            panic!("not accepted");
        };
        assert_eq!(fingerprint, crypto::certificate_fingerprint(client));
        for serial in 0..100 {
            let (buf, len) = ProtoEvent::Leave(serial).into();
            conn.send(&buf[..len]).await.unwrap();
        }
        for serial in 0..100 {
            match listener.next().await {
                Some(ListenEvent::Msg {
                    event: ProtoEvent::Leave(s),
                    ..
                }) => assert_eq!(s, serial),
                _ => panic!("expected Leave({serial})"),
            }
        }
        listener.reply(addr, ProtoEvent::Pong(true)).await;
        let mut buf = [0u8; MAX_EVENT_SIZE];
        conn.recv(&mut buf).await.unwrap();
        assert!(matches!(buf.try_into(), Ok(ProtoEvent::Pong(true))));
    }

    #[tokio::test]
    async fn prefers_quic() {
        LocalSet::new()
            .run_until(async {
                let client = cert();
                let mut listener = listener(42420, &[&client]).await;
                let (conn, _) = connect_any(&[local(42420)], client.clone()).await.unwrap();
                assert_eq!(conn.name(), "QUIC");
                assert_works(&conn, &mut listener, &client).await;

                // to the port occupied by QUIC
                listener.request_port_change(42421);
                assert_eq!(listener.port_changed().await.unwrap(), 42421);
                let (conn, _) = connect_any(&[local(42421)], client.clone()).await.unwrap();
                assert_eq!(conn.name(), "QUIC");
            })
            .await;
    }

    #[tokio::test]
    async fn clipboard_is_sent_once() {
        LocalSet::new()
            .run_until(async {
                let client = cert();
                let keys = [(crypto::certificate_fingerprint(&client), String::new())];
                let incoming = StreamListener::bind(42480, &cert()).await;
                let accept = async {
                    let keys = HashMap::from(keys);
                    match incoming
                        .accept()
                        .await
                        .accept(|fp| keys.contains_key(fp))
                        .await
                    {
                        Ok(Accepted::Authorized(conn)) => conn,
                        _ => panic!("not accepted"),
                    }
                };
                let (a, b) = tokio::join!(
                    connect(Protocol::Quic, local(42480), client.clone()),
                    accept
                );
                let (a, _) = a.unwrap();

                let screenshot: Vec<u8> = (0..5_000_000u32)
                    .map(|i| (i.wrapping_mul(i) >> 7) as u8)
                    .collect();
                let (sent, received) =
                    tokio::join!(a.send_clipboard(&screenshot), b.recv_clipboard());
                sent.unwrap();
                assert!(received.unwrap() == Some(screenshot.clone()));
                // neither side sends it again, so the next one is "new"
                a.send_clipboard(&screenshot).await.unwrap();
                b.send_clipboard(&screenshot).await.unwrap();
                b.send_clipboard(b"new").await.unwrap();
                assert_eq!(a.recv_clipboard().await.unwrap().unwrap(), b"new");

                // events still get through
                a.send(&[1, 2]).await.unwrap();
                let mut buf = [0; MAX_EVENT_SIZE];
                b.recv(&mut buf).await.unwrap();
                assert_eq!(buf[..2], [1, 2]);

                a.close().await;
                assert!(b.recv_clipboard().await.is_err());
            })
            .await;
    }

    #[tokio::test]
    async fn falls_back_to_dtls() {
        LocalSet::new()
            .run_until(async {
                // occupied, so that the listener can't use it for QUIC
                let _quic = UdpSocket::bind("0.0.0.0:42431").await.unwrap();
                let client = cert();
                let mut listener = listener(42430, &[&client]).await;
                let (conn, _) = connect_any(&[local(42430)], client.clone()).await.unwrap();
                assert_eq!(conn.name(), "DTLS/UDP");
                assert_works(&conn, &mut listener, &client).await;
            })
            .await;
    }

    #[tokio::test]
    async fn falls_back_to_tcp() {
        LocalSet::new()
            .run_until(async {
                let client = cert();
                let mut listener = listener(42440, &[&client]).await;
                // only forwards TCP
                let proxy = TcpListener::bind(local(42450)).await.unwrap();
                spawn_local(async move {
                    let (mut a, _) = proxy.accept().await.unwrap();
                    let mut b = tokio::net::TcpStream::connect(local(42440)).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
                });
                let (conn, _) = connect_any(&[local(42450)], client.clone()).await.unwrap();
                assert_eq!(conn.name(), "TLS/TCP");
                assert_works(&conn, &mut listener, &client).await;
            })
            .await;
    }

    #[tokio::test]
    async fn rejects_unauthorized_devices() {
        LocalSet::new()
            .run_until(async {
                let client = cert();
                let mut listener = listener(42460, &[&cert()]).await;
                for protocol in [Protocol::Quic, Protocol::Dtls, Protocol::Tcp] {
                    let res = connect(protocol, local(42460), client.clone()).await;
                    assert!(res.is_err(), "{protocol:?}");
                    let Some(ListenEvent::Rejected { fingerprint }) = listener.next().await else {
                        panic!("{protocol:?} not rejected");
                    };
                    assert_eq!(fingerprint, crypto::certificate_fingerprint(&client));
                }
            })
            .await;
    }

    #[tokio::test]
    async fn closed_connections_fail() {
        LocalSet::new()
            .run_until(async {
                let client = cert();
                let _listener = listener(42470, &[&client]).await;
                for protocol in [Protocol::Quic, Protocol::Tcp] {
                    let (conn, _) = connect(protocol, local(42470), client.clone())
                        .await
                        .unwrap();
                    conn.close().await;
                    let mut buf = [0u8; MAX_EVENT_SIZE];
                    assert!(conn.recv(&mut buf).await.is_err());
                    assert!(conn.send(&[0]).await.is_err());
                }
            })
            .await;
    }
}
