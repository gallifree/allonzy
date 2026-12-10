//! Toolkit-independent pieces shared by the egui and terminal frontends:
//! a connection to the allonzy service and a state model that mirrors
//! what the service reports through [`FrontendEvent`]s.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    net::SocketAddr,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::SystemTime,
};

use allonzy_ipc::{
    ClientConfig, ClientHandle, ClientState, ConnectionError, FrontendEvent, FrontendRequest,
    FrontendRequestWriter, Position, Status,
};

/// Max number of lines kept in [`Model::log`].
const LOG_LIMIT: usize = 200;

/// Connection to the allonzy service.
///
/// Events are read on a background thread; `wake` is invoked after each
/// event so UI toolkits can schedule a redraw.
pub struct Connection {
    events: Receiver<FrontendEvent>,
    writer: FrontendRequestWriter,
    connected: bool,
}

impl Connection {
    /// Connects to the service, waiting until it is reachable.
    /// The service itself is started by the `allonzy` binary.
    pub fn open(wake: impl Fn() + Send + 'static) -> Result<Self, ConnectionError> {
        let (mut reader, writer) = allonzy_ipc::connect()?;
        let (tx, events) = mpsc::channel();
        thread::Builder::new()
            .name("allonzy-ipc-reader".into())
            .spawn(move || {
                while let Some(event) = reader.next_event() {
                    match event {
                        Ok(event) => {
                            if tx.send(event).is_err() {
                                break;
                            }
                            wake();
                        }
                        Err(e) => {
                            log::error!("ipc: {e}");
                            break;
                        }
                    }
                }
                // dropping `tx` lets the UI notice the service is gone
                wake();
            })?;
        Ok(Self {
            events,
            writer,
            connected: true,
        })
    }

    /// Sends a request; failures are logged into the model.
    pub fn request(&mut self, model: &mut Model, request: FrontendRequest) {
        if let Err(e) = self.writer.request(request) {
            model.push_log(format!("failed to send request: {e}"));
        }
    }

    /// Applies all pending events to `model`. Returns false once the
    /// service has disconnected.
    pub fn poll(&mut self, model: &mut Model) -> bool {
        loop {
            match self.events.try_recv() {
                Ok(event) => model.apply(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if self.connected {
                        model.push_log("lost connection to the allonzy service");
                    }
                    self.connected = false;
                    break;
                }
            }
        }
        self.connected
    }
}

/// An incoming device (another machine controlling this one).
#[derive(Debug, Clone)]
pub struct Incoming {
    pub addr: SocketAddr,
    pub fingerprint: String,
    /// side it last entered from, if it has entered yet
    pub pos: Option<Position>,
}

/// What sharing the clipboard does, for display next to the option.
pub const CLIPBOARD_HELP: [&str; 3] = [
    "Copy on one device, move the cursor to another one and paste.",
    "Works with text and images (e.g. screenshots) up to 32 MiB, not files.",
    "Both devices must authorize each other, and port + 1 (UDP) must be open.",
];

/// What sharing gestures does, for display next to the option.
pub const GESTURES_HELP: &str =
    "Swipe with 3 or 4 fingers to switch workspaces or apps over there.";

/// A cell of the layout map: one of the four sides, or the center (`None`).
pub type Cell = Option<Position>;

/// Mirror of the service state, built purely from [`FrontendEvent`]s.
#[derive(Debug, Default)]
pub struct Model {
    pub clients: BTreeMap<ClientHandle, (ClientConfig, ClientState)>,
    pub port: Option<u16>,
    pub port_error: Option<String>,
    pub capture: Status,
    pub emulation: Status,
    /// fingerprint -> description
    pub authorized: HashMap<String, String>,
    /// this device's public key fingerprint
    pub fingerprint: Option<String>,
    /// fingerprints that attempted to connect and need approval
    pub pending_auth: Vec<String>,
    pub incoming: Vec<Incoming>,
    /// whether the clipboard is shared with authorized devices
    pub clipboard: bool,
    /// whether touchpad gestures are sent to other devices
    pub gestures: bool,
    pub log: VecDeque<String>,
    /// whether the log history of the service was received
    log_synced: bool,
}

impl Model {
    pub fn push_log(&mut self, line: impl Into<String>) {
        self.push_log_at(SystemTime::now(), line);
    }

    fn push_log_at(&mut self, time: SystemTime, line: impl Into<String>) {
        if self.log.len() == LOG_LIMIT {
            self.log.pop_front();
        }
        let time = jiff::Timestamp::try_from(time)
            .unwrap_or_default()
            .to_zoned(jiff::tz::TimeZone::system())
            .strftime("%H:%M:%S");
        self.log.push_back(format!("{time} {}", line.into()));
    }

    pub fn apply(&mut self, event: FrontendEvent) {
        log::debug!("frontend event: {event:?}");
        match event {
            FrontendEvent::Created(h, c, s) | FrontendEvent::State(h, c, s) => {
                self.clients.insert(h, (c, s));
            }
            FrontendEvent::NoSuchClient(h) => self.push_log(format!("no such client: {h}")),
            FrontendEvent::Deleted(h) => {
                self.clients.remove(&h);
            }
            FrontendEvent::PortChanged(port, err) => {
                self.port = Some(port);
                if let Some(e) = &err {
                    self.push_log(format!("could not change port: {e}"));
                }
                self.port_error = err;
            }
            FrontendEvent::Enumerate(clients) => {
                self.clients = clients.into_iter().map(|(h, c, s)| (h, (c, s))).collect();
            }
            FrontendEvent::CaptureStatus(s) => {
                self.capture = s;
                if s == Status::Disabled {
                    self.push_log("input capture is disabled");
                }
            }
            FrontendEvent::EmulationStatus(s) => {
                self.emulation = s;
                if s == Status::Disabled {
                    self.push_log("input emulation is disabled");
                }
            }
            FrontendEvent::AuthorizedUpdated(keys) => {
                self.pending_auth.retain(|fp| !keys.contains_key(fp));
                self.authorized = keys;
            }
            // lines before the history are part of it
            FrontendEvent::Log(time, line) if self.log_synced => self.push_log_at(time, line),
            FrontendEvent::Log(..) => {}
            FrontendEvent::LogHistory(lines) => {
                if !self.log_synced {
                    self.log_synced = true;
                    for (time, line) in lines {
                        self.push_log_at(time, line);
                    }
                }
            }
            FrontendEvent::ClipboardSharing(enabled) => self.clipboard = enabled,
            FrontendEvent::GestureSharing(enabled) => self.gestures = enabled,
            FrontendEvent::PublicKeyFingerprint(fp) => self.fingerprint = Some(fp),
            FrontendEvent::DeviceConnected { addr, fingerprint } => {
                self.push_log(format!("device connected: {addr}"));
                self.incoming.retain(|i| i.addr != addr);
                self.incoming.push(Incoming {
                    addr,
                    fingerprint,
                    pos: None,
                });
            }
            FrontendEvent::DeviceEntered {
                fingerprint,
                addr,
                pos,
            } => {
                self.push_log(format!("device entered: {addr} ({pos})"));
                match self.incoming.iter_mut().find(|i| i.addr == addr) {
                    Some(i) => i.pos = Some(pos),
                    None => self.incoming.push(Incoming {
                        addr,
                        fingerprint,
                        pos: Some(pos),
                    }),
                }
            }
            FrontendEvent::IncomingDisconnected(addr) => {
                self.push_log(format!("{addr} disconnected"));
                self.incoming.retain(|i| i.addr != addr);
            }
            FrontendEvent::ConnectionAttempt { fingerprint } => {
                if !self.pending_auth.contains(&fingerprint)
                    && !self.authorized.contains_key(&fingerprint)
                {
                    self.push_log(format!("unauthorized device: {fingerprint}"));
                    self.pending_auth.push(fingerprint);
                }
            }
        }
    }

    /// The side all clients are on, if they share one.
    fn shared_side(&self) -> Option<Position> {
        let mut sides = self.clients.values().map(|(c, _)| c.pos);
        let first = sides.next()?;
        sides.all(|s| s == first).then_some(first)
    }

    /// The client in the center of the layout map, if it is not this device.
    /// Only one client per side can be active, the others are behind it.
    fn center_client(&self) -> Option<ClientHandle> {
        self.shared_side()?;
        self.first_active(|_| true)
    }

    /// First matching client, active ones take precedence.
    fn first_active(&self, filter: impl Fn(ClientHandle) -> bool) -> Option<ClientHandle> {
        let mut clients: Vec<_> = self.clients.iter().filter(|(h, _)| filter(**h)).collect();
        clients.sort_by_key(|(_, (_, s))| !s.active);
        clients.first().map(|(h, _)| **h)
    }

    /// Where this device is on the layout map: in the center, unless all
    /// clients are on the same side of it.
    pub fn device_cell(&self) -> Cell {
        self.shared_side().map(|side| side.opposite())
    }

    /// Where a client is on the layout map.
    pub fn client_cell(&self, handle: ClientHandle) -> Cell {
        if self.center_client() == Some(handle) {
            return None;
        }
        self.clients.get(&handle).map(|(c, _)| c.pos)
    }

    /// Dropping this device on a cell of the layout map.
    pub fn drop_device(&self, to: Cell) -> Vec<FrontendRequest> {
        let from = self.device_cell();
        if to == from {
            return vec![];
        }
        let Some(side) = to else {
            // back to the center, between that client and the ones behind it
            return match (self.center_client(), from) {
                (Some(h), Some(side)) if self.clients.len() > 1 => {
                    vec![FrontendRequest::UpdatePosition(h, side)]
                }
                _ => vec![],
            };
        };
        // the client it is dropped on trades places with it
        let Some(center) = self
            .first_active(|h| self.client_cell(h) == to)
            .or_else(|| self.first_active(|_| true))
        else {
            return vec![];
        };
        // moving a client activates it, so the one in the center goes last
        let others = self.clients.keys().copied().filter(|h| *h != center);
        others
            .chain([center])
            .map(|h| FrontendRequest::UpdatePosition(h, side.opposite()))
            .chain([FrontendRequest::Activate(center, true)])
            .collect()
    }

    /// Dropping a client on a cell of the layout map.
    pub fn drop_client(&self, handle: ClientHandle, to: Cell) -> Vec<FrontendRequest> {
        if to == self.client_cell(handle) {
            return vec![];
        }
        match (self.shared_side(), to) {
            (None, None) => vec![],
            (Some(_), None) => vec![FrontendRequest::Activate(handle, true)],
            // behind the other clients
            (Some(side), Some(pos)) if pos == side => self
                .first_active(|h| h != handle)
                .map(|h| FrontendRequest::Activate(h, true))
                .into_iter()
                .collect(),
            (_, Some(pos)) => vec![FrontendRequest::UpdatePosition(handle, pos)],
        }
    }

    /// Short human-readable label for a client.
    pub fn client_label(config: &ClientConfig, handle: ClientHandle) -> String {
        match &config.hostname {
            Some(h) if !h.is_empty() => h.clone(),
            _ => match config.fix_ips.first() {
                Some(ip) => ip.to_string(),
                None => format!("client #{handle}"),
            },
        }
    }
}

/// Parses a comma/space separated list of IP addresses, reporting the
/// first entry that fails to parse.
pub fn parse_ips(input: &str) -> Result<Vec<std::net::IpAddr>, String> {
    input
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().map_err(|_| format!("invalid ip address: {s}")))
        .collect()
}

pub fn format_ips(ips: &[std::net::IpAddr]) -> String {
    ips.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Empty strings mean "unset" for optional text fields (hostname, hooks).
pub fn non_empty(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ip_list() {
        let ips = parse_ips("192.168.1.2, 10.0.0.1 ::1").unwrap();
        assert_eq!(ips.len(), 3);
        assert_eq!(format_ips(&ips), "192.168.1.2, 10.0.0.1, ::1");
        assert!(parse_ips("1.2.3").is_err());
        assert!(parse_ips("  ").unwrap().is_empty());
    }

    #[test]
    fn service_log() {
        let mut m = Model::default();
        let line = |s: &str| (SystemTime::now(), s.to_string());
        let (a, b) = (line("a"), line("b"));
        m.apply(FrontendEvent::Log(a.0, a.1.clone()));
        m.apply(FrontendEvent::LogHistory(vec![a.clone()]));
        m.apply(FrontendEvent::Log(b.0, b.1));
        // sent again when another frontend connects
        m.apply(FrontendEvent::LogHistory(vec![a]));
        assert_eq!(m.log.len(), 2);
        assert!(m.log[0].ends_with(" a") && m.log[1].ends_with(" b"));
    }

    #[test]
    fn auth_flow() {
        let mut m = Model::default();
        m.apply(FrontendEvent::ConnectionAttempt {
            fingerprint: "ab".into(),
        });
        m.apply(FrontendEvent::ConnectionAttempt {
            fingerprint: "ab".into(),
        });
        assert_eq!(m.pending_auth, vec!["ab".to_string()]);
        m.apply(FrontendEvent::AuthorizedUpdated(HashMap::from([(
            "ab".into(),
            "laptop".into(),
        )])));
        assert!(m.pending_auth.is_empty());
    }

    /// what the service does on these requests
    fn serve(m: &mut Model, requests: Vec<FrontendRequest>) {
        for request in requests {
            let h = match request {
                FrontendRequest::UpdatePosition(h, pos) => {
                    let (c, _) = m.clients.get_mut(&h).unwrap();
                    if c.pos == pos {
                        continue;
                    }
                    c.pos = pos;
                    h
                }
                FrontendRequest::Activate(h, true) => h,
                r => panic!("unexpected {r:?}"),
            };
            let pos = m.clients[&h].0.pos;
            for (other, (c, s)) in &mut m.clients {
                s.active = *other == h || (s.active && c.pos != pos);
            }
        }
    }

    #[test]
    fn layout_drag_and_drop() {
        use Position::*;
        const TOUCHY: ClientHandle = 1;
        const POWER: ClientHandle = 2;
        let mut m = Model::default();
        assert_eq!(m.device_cell(), None);
        assert!(m.drop_device(Some(Left)).is_empty());
        for (h, pos) in [(TOUCHY, Left), (POWER, Right)] {
            let config = ClientConfig {
                pos,
                ..Default::default()
            };
            let state = ClientState {
                active: true,
                ..Default::default()
            };
            m.apply(FrontendEvent::Created(h, config, state));
        }
        let cells = |m: &Model| [m.client_cell(TOUCHY), m.client_cell(POWER), m.device_cell()];
        assert_eq!(cells(&m), [Some(Left), Some(Right), None]);

        // this device trades places with the client on the right
        let requests = m.drop_device(Some(Right));
        serve(&mut m, requests);
        assert_eq!(cells(&m), [Some(Left), None, Some(Right)]);
        assert!(m.clients[&POWER].1.active && !m.clients[&TOUCHY].1.active);
        assert!(m.drop_device(Some(Right)).is_empty());

        // clients trade places
        let requests = m.drop_client(TOUCHY, None);
        serve(&mut m, requests);
        assert_eq!(cells(&m), [None, Some(Left), Some(Right)]);
        let requests = m.drop_client(TOUCHY, Some(Left));
        serve(&mut m, requests);
        assert_eq!(cells(&m), [Some(Left), None, Some(Right)]);

        // and back
        let requests = m.drop_device(None);
        serve(&mut m, requests);
        assert_eq!(cells(&m), [Some(Left), Some(Right), None]);

        // to a free side, then to the other end
        let requests = m.drop_device(Some(Top));
        serve(&mut m, requests);
        assert_eq!(cells(&m), [Some(Bottom), None, Some(Top)]);
        let requests = m.drop_device(Some(Bottom));
        serve(&mut m, requests);
        assert_eq!(cells(&m), [None, Some(Top), Some(Bottom)]);

        // a single client can be on any side, never below itself
        m.apply(FrontendEvent::Deleted(POWER));
        assert_eq!(m.device_cell(), Some(Bottom));
        assert!(m.drop_device(None).is_empty());
        assert!(m.drop_client(TOUCHY, Some(Top)).is_empty());
        let requests = m.drop_client(TOUCHY, Some(Bottom));
        serve(&mut m, requests);
        assert_eq!(m.device_cell(), Some(Top));
    }

    #[test]
    fn client_lifecycle() {
        let mut m = Model::default();
        m.apply(FrontendEvent::Created(
            1,
            ClientConfig::default(),
            ClientState::default(),
        ));
        assert_eq!(m.clients.len(), 1);
        m.apply(FrontendEvent::Deleted(1));
        assert!(m.clients.is_empty());
    }
}
