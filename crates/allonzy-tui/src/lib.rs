//! Terminal frontend for allonzy built with ratatui.
//!
//! Like the egui frontend it is a pure IPC client of the
//! allonzy service; the `allonzy` binary starts the service.

use std::{io, panic, time::Duration};

use allonzy_frontend::{
    CLIPBOARD_HELP, Cell, Connection, GESTURES_HELP, Model, format_ips, non_empty, parse_ips,
};
use allonzy_ipc::{ClientHandle, FrontendRequest, Position, Status};
use ratatui::{
    DefaultTerminal, Frame,
    crossterm::{
        event::{
            self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
            KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
        },
        execute,
    },
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Tabs, Wrap},
};

/// Runs the terminal frontend until the user quits.
pub fn run() -> io::Result<()> {
    let conn = Connection::open(|| {}).map_err(io::Error::other)?;
    // ratatui's own panic hook (set by `init`) does not release the mouse
    let hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = execute!(io::stdout(), DisableMouseCapture);
        hook(info);
    }));
    let mut terminal = ratatui::init();
    let result =
        execute!(io::stdout(), EnableMouseCapture).and_then(|()| App::new(conn).run(&mut terminal));
    let _ = execute!(io::stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Clients,
    Access,
    Log,
}

impl Tab {
    const ALL: [Tab; 3] = [Tab::Clients, Tab::Access, Tab::Log];
    fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap()
    }
    fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }
}

/// Which client field a text prompt edits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Hostname,
    Port,
    Ips,
    EnterHook,
    LeaveHook,
}

impl Field {
    fn title(self) -> &'static str {
        match self {
            Field::Hostname => "Hostname",
            Field::Port => "Port",
            Field::Ips => "Fixed IPs (comma separated)",
            Field::EnterHook => "Enter hook command",
            Field::LeaveHook => "Leave hook command",
        }
    }
}

enum Mode {
    Normal,
    Help,
    EditClient {
        handle: ClientHandle,
        field: Field,
        buf: String,
    },
    ListenPort {
        buf: String,
    },
    ConfirmDelete(ClientHandle),
    /// authorizing an incoming fingerprint: typing its description
    Authorize {
        fingerprint: String,
        buf: String,
    },
    /// manually adding a key: first the fingerprint, then the description
    AddKeyFingerprint {
        buf: String,
    },
    AddKeyDescription {
        fingerprint: String,
        buf: String,
    },
}

/// What a left click on a screen area does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    /// same as pressing this key
    Key(KeyCode, KeyModifiers),
    /// select the nth client
    Client(usize),
    /// select the nth client and toggle it
    ToggleClient(usize),
    /// select the nth authorized device
    AuthorizedKey(usize),
}

impl Hit {
    fn key(code: KeyCode) -> Self {
        Hit::Key(code, KeyModifiers::NONE)
    }
}

/// What is being dragged on the layout map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dragged {
    Device,
    Client(ClientHandle),
}

type Hits = Vec<(Rect, Hit)>;

struct App {
    conn: Connection,
    model: Model,
    connected: bool,
    tab: Tab,
    mode: Mode,
    clients: ListState,
    keys: ListState,
    /// last validation error, shown in the footer
    error: Option<String>,
    /// lines the log is scrolled up from its end
    log_scroll: usize,
    /// clickable areas of the last drawn frame, first match wins
    hits: Hits,
    /// cells of the layout map in the last drawn frame
    cells: Vec<(Rect, Cell)>,
    drag: Option<Dragged>,
    /// cell the mouse is on while dragging
    drag_target: Option<Cell>,
    quit: bool,
}

impl App {
    fn new(conn: Connection) -> Self {
        Self {
            conn,
            model: Model::default(),
            connected: true,
            tab: Tab::Clients,
            mode: Mode::Normal,
            clients: ListState::default(),
            keys: ListState::default(),
            error: None,
            log_scroll: 0,
            hits: Hits::new(),
            cells: Vec::new(),
            drag: None,
            drag_target: None,
            quit: false,
        }
    }

    fn run(mut self, terminal: &mut DefaultTerminal) -> io::Result<()> {
        while !self.quit {
            self.connected = self.conn.poll(&mut self.model);
            self.clamp_selection();
            if matches!(self.mode, Mode::Normal)
                && let Some(fp) = self.model.pending_auth.first().cloned()
            {
                self.mode = Mode::Authorize {
                    fingerprint: fp,
                    buf: String::new(),
                };
            }
            terminal.draw(|f| self.draw(f))?;
            if event::poll(Duration::from_millis(100))? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => self.on_key(key),
                    Event::Mouse(mouse) => self.on_mouse(mouse),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn request(&mut self, r: FrontendRequest) {
        self.conn.request(&mut self.model, r);
    }

    fn handles(&self) -> Vec<ClientHandle> {
        self.model.clients.keys().copied().collect()
    }

    fn selected_client(&self) -> Option<ClientHandle> {
        self.clients
            .selected()
            .and_then(|i| self.handles().get(i).copied())
    }

    fn sorted_keys(&self) -> Vec<(String, String)> {
        let mut keys: Vec<_> = self
            .model
            .authorized
            .iter()
            .map(|(fp, d)| (fp.clone(), d.clone()))
            .collect();
        keys.sort_by(|a, b| a.1.cmp(&b.1));
        keys
    }

    fn clamp_selection(&mut self) {
        clamp(&mut self.clients, self.model.clients.len());
        clamp(&mut self.keys, self.model.authorized.len());
    }

    // ---------------------------------------------------------------- input

    fn on_mouse(&mut self, mouse: MouseEvent) {
        match mouse.kind {
            MouseEventKind::Down(_) if matches!(self.mode, Mode::Help) => self.mode = Mode::Normal,
            MouseEventKind::Down(MouseButton::Left) => {
                match hit_at(&self.hits, mouse.column, mouse.row) {
                    Some(Hit::Key(code, modifiers)) => self.on_key(KeyEvent::new(code, modifiers)),
                    Some(Hit::Client(i)) => self.clients.select(Some(i)),
                    Some(Hit::ToggleClient(i)) => {
                        self.clients.select(Some(i));
                        self.on_key(KeyCode::Char(' ').into());
                    }
                    Some(Hit::AuthorizedKey(i)) => self.keys.select(Some(i)),
                    None => {}
                }
                self.drag_target = None;
                self.drag = self.cell_at(&mouse).and_then(|cell| {
                    if cell == self.model.device_cell() {
                        return Some(Dragged::Device);
                    }
                    // clicking a client selected it
                    self.selected_client()
                        .filter(|h| self.model.client_cell(*h) == cell)
                        .map(Dragged::Client)
                });
            }
            MouseEventKind::Drag(MouseButton::Left) if self.drag.is_some() => {
                self.drag_target = self.cell_at(&mouse);
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.drag_target = None;
                if let (Some(dragged), Some(cell)) = (self.drag.take(), self.cell_at(&mouse)) {
                    let requests = match dragged {
                        Dragged::Device => self.model.drop_device(cell),
                        Dragged::Client(h) => self.model.drop_client(h, cell),
                    };
                    for r in requests {
                        self.request(r);
                    }
                }
            }
            MouseEventKind::ScrollUp if matches!(self.mode, Mode::Normal) => match self.tab {
                Tab::Log => self.log_scroll += 1,
                _ => self.on_key(KeyCode::Up.into()),
            },
            MouseEventKind::ScrollDown if matches!(self.mode, Mode::Normal) => match self.tab {
                Tab::Log => self.log_scroll = self.log_scroll.saturating_sub(1),
                _ => self.on_key(KeyCode::Down.into()),
            },
            _ => {}
        }
    }

    fn cell_at(&self, mouse: &MouseEvent) -> Option<Cell> {
        self.cells
            .iter()
            .find(|(area, _)| area.contains((mouse.column, mouse.row).into()))
            .map(|(_, cell)| *cell)
    }

    fn on_key(&mut self, key: KeyEvent) {
        self.error = None;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        let mode = std::mem::replace(&mut self.mode, Mode::Normal);
        self.mode = match mode {
            Mode::Normal => {
                self.on_normal_key(key);
                return;
            }
            Mode::Help => Mode::Normal,
            Mode::ConfirmDelete(h) => {
                if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    self.request(FrontendRequest::Delete(h));
                }
                Mode::Normal
            }
            Mode::EditClient {
                handle,
                field,
                mut buf,
            } => match edit(&mut buf, key) {
                Prompt::Editing => Mode::EditClient { handle, field, buf },
                Prompt::Cancel => Mode::Normal,
                Prompt::Submit => {
                    self.apply_field(handle, field, &buf);
                    Mode::Normal
                }
            },
            Mode::ListenPort { mut buf } => match edit(&mut buf, key) {
                Prompt::Editing => Mode::ListenPort { buf },
                Prompt::Cancel => Mode::Normal,
                Prompt::Submit => {
                    match buf.trim().parse::<u16>() {
                        Ok(p) => {
                            self.request(FrontendRequest::ChangePort(p));
                            self.request(FrontendRequest::SaveConfiguration);
                        }
                        Err(_) => self.error = Some(format!("invalid port: {buf}")),
                    }
                    Mode::Normal
                }
            },
            Mode::Authorize {
                fingerprint,
                mut buf,
            } => match edit(&mut buf, key) {
                Prompt::Editing => Mode::Authorize { fingerprint, buf },
                Prompt::Cancel => {
                    self.model.pending_auth.retain(|f| *f != fingerprint);
                    Mode::Normal
                }
                Prompt::Submit => match non_empty(&buf) {
                    Some(desc) => {
                        self.model.pending_auth.retain(|f| *f != fingerprint);
                        self.request(FrontendRequest::AuthorizeKey(desc, fingerprint));
                        Mode::Normal
                    }
                    None => {
                        self.error = Some("a description is required".into());
                        Mode::Authorize { fingerprint, buf }
                    }
                },
            },
            Mode::AddKeyFingerprint { mut buf } => match edit(&mut buf, key) {
                Prompt::Editing => Mode::AddKeyFingerprint { buf },
                Prompt::Cancel => Mode::Normal,
                Prompt::Submit => match non_empty(&buf) {
                    Some(fingerprint) => Mode::AddKeyDescription {
                        fingerprint,
                        buf: String::new(),
                    },
                    None => Mode::Normal,
                },
            },
            Mode::AddKeyDescription {
                fingerprint,
                mut buf,
            } => match edit(&mut buf, key) {
                Prompt::Editing => Mode::AddKeyDescription { fingerprint, buf },
                Prompt::Cancel => Mode::Normal,
                Prompt::Submit => {
                    match non_empty(&buf) {
                        Some(desc) => {
                            self.request(FrontendRequest::AuthorizeKey(desc, fingerprint))
                        }
                        None => self.error = Some("a description is required".into()),
                    }
                    Mode::Normal
                }
            },
        };
    }

    fn on_normal_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Tab => self.tab = self.tab.next(),
            KeyCode::BackTab => self.tab = self.tab.next().next(),
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('1') => self.tab = Tab::Clients,
            KeyCode::Char('2') => self.tab = Tab::Access,
            KeyCode::Char('3') => self.tab = Tab::Log,
            KeyCode::Char('c') => self.request(FrontendRequest::EnableCapture),
            KeyCode::Char('m') => self.request(FrontendRequest::EnableEmulation),
            KeyCode::Char('P') => {
                self.mode = Mode::ListenPort {
                    buf: self.model.port.map(|p| p.to_string()).unwrap_or_default(),
                }
            }
            _ => match self.tab {
                Tab::Clients => self.on_clients_key(key),
                Tab::Access => self.on_access_key(key),
                Tab::Log => {}
            },
        }
    }

    fn on_clients_key(&mut self, key: KeyEvent) {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Down | KeyCode::Char('j') if !shift => self.clients.select_next(),
            KeyCode::Up | KeyCode::Char('k') if !shift => self.clients.select_previous(),
            KeyCode::Char('a') => self.request(FrontendRequest::Create),
            _ => {}
        }
        let Some(h) = self.selected_client() else {
            return;
        };
        let Some((config, state)) = self.model.clients.get(&h).cloned() else {
            return;
        };
        let edit = |field: Field, value: String| Mode::EditClient {
            handle: h,
            field,
            buf: value,
        };
        match key.code {
            KeyCode::Char(' ') | KeyCode::Enter => {
                self.request(FrontendRequest::Activate(h, !state.active))
            }
            KeyCode::Char('d') | KeyCode::Delete => self.mode = Mode::ConfirmDelete(h),
            KeyCode::Char('r') => self.request(FrontendRequest::ResolveDns(h)),
            KeyCode::Char('h') => {
                self.mode = edit(Field::Hostname, config.hostname.unwrap_or_default())
            }
            KeyCode::Char('o') => self.mode = edit(Field::Port, config.port.to_string()),
            KeyCode::Char('i') => self.mode = edit(Field::Ips, format_ips(&config.fix_ips)),
            KeyCode::Char('e') => {
                self.mode = edit(Field::EnterHook, config.cmd.unwrap_or_default())
            }
            KeyCode::Char('l') => {
                self.mode = edit(Field::LeaveHook, config.leave_cmd.unwrap_or_default())
            }
            KeyCode::Char('p') => {
                let next = match config.pos {
                    Position::Left => Position::Top,
                    Position::Top => Position::Right,
                    Position::Right => Position::Bottom,
                    Position::Bottom => Position::Left,
                };
                self.request(FrontendRequest::UpdatePosition(h, next));
            }
            // shift + arrow places the client directly on that side
            KeyCode::Left if shift => {
                self.request(FrontendRequest::UpdatePosition(h, Position::Left))
            }
            KeyCode::Right if shift => {
                self.request(FrontendRequest::UpdatePosition(h, Position::Right))
            }
            KeyCode::Up if shift => self.request(FrontendRequest::UpdatePosition(h, Position::Top)),
            KeyCode::Down if shift => {
                self.request(FrontendRequest::UpdatePosition(h, Position::Bottom))
            }
            _ => {}
        }
    }

    fn on_access_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.keys.select_next(),
            KeyCode::Up | KeyCode::Char('k') => self.keys.select_previous(),
            KeyCode::Char('b') => {
                self.request(FrontendRequest::ShareClipboard(!self.model.clipboard))
            }
            KeyCode::Char('g') => {
                self.request(FrontendRequest::ShareGestures(!self.model.gestures))
            }
            KeyCode::Char('n') | KeyCode::Char('a') => {
                self.mode = Mode::AddKeyFingerprint { buf: String::new() }
            }
            KeyCode::Char('x') | KeyCode::Char('d') | KeyCode::Delete => {
                let keys = self.sorted_keys();
                if let Some((fp, _)) = self.keys.selected().and_then(|i| keys.get(i)) {
                    self.request(FrontendRequest::RemoveAuthorizedKey(fp.clone()));
                }
            }
            _ => {}
        }
    }

    fn apply_field(&mut self, h: ClientHandle, field: Field, buf: &str) {
        let req = match field {
            Field::Hostname => FrontendRequest::UpdateHostname(h, non_empty(buf)),
            Field::Port => match buf.trim().parse() {
                Ok(p) => FrontendRequest::UpdatePort(h, p),
                Err(_) => {
                    self.error = Some(format!("invalid port: {buf}"));
                    return;
                }
            },
            Field::Ips => match parse_ips(buf) {
                Ok(ips) => FrontendRequest::UpdateFixIps(h, ips),
                Err(e) => {
                    self.error = Some(e);
                    return;
                }
            },
            Field::EnterHook => FrontendRequest::UpdateEnterHook(h, non_empty(buf)),
            Field::LeaveHook => FrontendRequest::UpdateLeaveHook(h, non_empty(buf)),
        };
        let persist = matches!(field, Field::EnterHook | Field::LeaveHook);
        self.request(req);
        if persist {
            // hook updates are not persisted by the service on their own
            self.request(FrontendRequest::SaveConfiguration);
        }
    }

    // ---------------------------------------------------------------- drawing

    fn draw(&mut self, f: &mut Frame) {
        self.hits.clear();
        self.cells.clear();
        let [header, body, footer] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(2),
        ])
        .areas(f.area());

        self.draw_header(f, header);
        match self.tab {
            Tab::Clients => self.draw_clients(f, body),
            Tab::Access => self.draw_access(f, body),
            Tab::Log => self.draw_log(f, body),
        }
        self.draw_footer(f, footer);
        self.draw_popup(f);
    }

    fn draw_header(&mut self, f: &mut Frame, area: Rect) {
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(" Allonzy ".bold());
        let inner = block.inner(area);
        f.render_widget(block, area);

        let [tabs_area, status_area] =
            Layout::horizontal([Constraint::Length(34), Constraint::Min(0)]).areas(inner);
        let pending = self.model.pending_auth.len();
        let access = if pending > 0 {
            format!("Access ({pending})")
        } else {
            "Access".into()
        };
        let titles = ["Clients".to_string(), access, "Log".to_string()];
        let mut x = tabs_area.x;
        for (title, key) in titles.iter().zip(['1', '2', '3']) {
            let width = title.len() as u16 + 2; // one column of padding on each side
            let rect = Rect::new(x, tabs_area.y, width, 1).intersection(tabs_area);
            self.hits.push((rect, Hit::key(KeyCode::Char(key))));
            x += width + 1; // divider
        }
        let tabs = Tabs::new(titles)
            .select(self.tab.index())
            .highlight_style(Style::new().fg(Color::Cyan).bold().underlined());
        f.render_widget(tabs, tabs_area);

        let mut spans = vec![];
        if !self.connected {
            spans.push("⚠ service disconnected  ".red().bold());
        }
        spans.extend(status_span("capture", self.model.capture));
        spans.push("  ".into());
        spans.extend(status_span("emulation", self.model.emulation));
        spans.push("  port ".dim());
        spans.push(
            self.model
                .port
                .map(|p| p.to_string())
                .unwrap_or_else(|| "?".into())
                .bold(),
        );
        if self.model.port_error.is_some() {
            spans.push(" ⚠".red());
        }
        f.render_widget(
            Paragraph::new(Line::from(spans)).alignment(Alignment::Right),
            status_area,
        );
    }

    fn draw_clients(&mut self, f: &mut Frame, area: Rect) {
        let [list_area, detail_area] =
            Layout::horizontal([Constraint::Percentage(38), Constraint::Min(0)]).areas(area);

        let items: Vec<ListItem> = self
            .model
            .clients
            .iter()
            .map(|(h, (c, s))| {
                let dot = if s.active {
                    "●".green()
                } else {
                    "○".dark_gray()
                };
                ListItem::new(Line::from(vec![
                    dot,
                    " ".into(),
                    Model::client_label(c, *h).into(),
                    format!("  {}", c.pos).dim(),
                ]))
            })
            .collect();
        let empty = items.is_empty();
        let list = List::new(items)
            .block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .title(" Clients "),
            )
            .highlight_style(
                Style::new()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("▶ ");
        f.render_stateful_widget(list, list_area, &mut self.clients);
        for (row, i) in list_rows(list_area, &self.clients, self.model.clients.len()) {
            // selection marker and status dot
            let dot = Rect { width: 4, ..row }.intersection(row);
            self.hits.push((dot, Hit::ToggleClient(i)));
            self.hits.push((row, Hit::Client(i)));
        }
        if empty {
            let inner = list_area.inner(ratatui::layout::Margin::new(2, 1));
            f.render_widget(
                Paragraph::new("No clients. Press `a` to add one.").dim(),
                inner,
            );
        }

        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(" Details ");
        let inner = block.inner(detail_area);
        f.render_widget(block, detail_area);

        let [layout_area, info_area] =
            Layout::vertical([Constraint::Length(9), Constraint::Min(0)]).areas(inner);
        self.draw_layout(f, layout_area);

        let Some(h) = self.selected_client() else {
            return;
        };
        let Some((c, s)) = self.model.clients.get(&h) else {
            return;
        };
        let opt = |v: &Option<String>| match v {
            Some(v) => Span::raw(v.clone()),
            None => "—".dark_gray(),
        };
        let key = |k: &'static str| format!("[{k}] ").cyan();
        let mut lines = vec![
            Line::from(vec![
                Model::client_label(c, h).bold(),
                format!("  #{h}  ").dim(),
                if s.active {
                    "active".green()
                } else {
                    "inactive".dark_gray()
                },
                "  ".into(),
                if s.alive {
                    "reachable".green()
                } else {
                    "not connected".dark_gray()
                },
                if s.resolving {
                    "  resolving…".yellow()
                } else {
                    "".into()
                },
            ]),
            Line::default(),
            Line::from(vec![key("h"), "Hostname   ".into(), opt(&c.hostname)]),
            Line::from(vec![
                key("o"),
                "Port       ".into(),
                c.port.to_string().into(),
            ]),
            Line::from(vec![
                key("p"),
                "Position   ".into(),
                c.pos.to_string().into(),
            ]),
            Line::from(vec![
                key("i"),
                "Fixed IPs  ".into(),
                if c.fix_ips.is_empty() {
                    "—".dark_gray()
                } else {
                    format_ips(&c.fix_ips).into()
                },
            ]),
            Line::from(vec![key("e"), "Enter hook ".into(), opt(&c.cmd)]),
            Line::from(vec![key("l"), "Leave hook ".into(), opt(&c.leave_cmd)]),
        ];
        if !s.ips.is_empty() {
            let mut ips: Vec<_> = s.ips.iter().copied().collect();
            ips.sort();
            lines.push(Line::from(vec![
                "    Known IPs  ".dim(),
                format_ips(&ips).dim(),
            ]));
        }
        if let Some(addr) = s.active_addr {
            lines.push(Line::from(vec![
                "    Address    ".dim(),
                addr.to_string().dim(),
            ]));
        }
        if let Some(commit) = s.peer_commit {
            lines.push(Line::from(vec![
                "    Peer build ".dim(),
                String::from_utf8_lossy(&commit).to_string().dim(),
            ]));
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), info_area);
        // look the `[key]` labels up on screen: wrapping may have moved them
        if info_area.width >= 3 {
            let buffer = f.buffer_mut();
            for row in info_area.rows() {
                let symbol = |dx: u16| buffer[(row.x + dx, row.y)].symbol();
                if let ("[", k @ ("h" | "o" | "p" | "i" | "e" | "l"), "]") =
                    (symbol(0), symbol(1), symbol(2))
                {
                    let key = KeyCode::Char(k.as_bytes()[0].into());
                    self.hits.push((row, Hit::key(key)));
                }
            }
        }
    }

    /// 3x3 grid: this device in the middle, clients on their sides. While
    /// all clients share a side, one of them is in the middle instead and
    /// this device is on the opposite side. All of them can be dragged.
    /// Clicking an empty side moves the selected client there, clicking
    /// an occupied one selects the (next) client on that side.
    fn draw_layout(&mut self, f: &mut Frame, area: Rect) {
        let rows = Layout::vertical([Constraint::Ratio(1, 3); 3]).split(area);
        let cell =
            |r: usize, c: usize| Layout::horizontal([Constraint::Ratio(1, 3); 3]).split(rows[r])[c];
        let selected = self.selected_client();
        for (pos, area, arrow) in [
            (None, cell(1, 1), None),
            (Some(Position::Top), cell(0, 1), Some(KeyCode::Up)),
            (Some(Position::Left), cell(1, 0), Some(KeyCode::Left)),
            (Some(Position::Right), cell(1, 2), Some(KeyCode::Right)),
            (Some(Position::Bottom), cell(2, 1), Some(KeyCode::Down)),
        ] {
            self.cells.push((area, pos));
            let is_target = self.drag_target == Some(pos);
            if pos == self.model.device_cell() {
                let block = Block::bordered().border_type(BorderType::Double);
                let block = if is_target {
                    block.yellow()
                } else {
                    block.cyan()
                };
                f.render_widget(
                    Paragraph::new("this device".bold())
                        .alignment(Alignment::Center)
                        .block(block),
                    area,
                );
                continue;
            }

            let mut line = Vec::new();
            let mut here = Vec::new();
            for (i, (h, (c, s))) in self.model.clients.iter().enumerate() {
                if self.model.client_cell(*h) != pos {
                    continue;
                }
                let mut style = if s.active {
                    Style::new().green()
                } else {
                    Style::new()
                };
                if selected == Some(*h) {
                    style = style.bold().reversed();
                }
                if !here.is_empty() {
                    line.push(", ".dim());
                }
                line.push(Span::styled(Model::client_label(c, *h), style));
                here.push(i);
            }
            let border = if is_target {
                Style::new().yellow()
            } else if here.is_empty() {
                Style::new().dark_gray()
            } else {
                Style::new()
            };
            f.render_widget(
                Paragraph::new(Line::from(line))
                    .alignment(Alignment::Center)
                    .block(Block::bordered().border_style(border)),
                area,
            );

            let next = here
                .iter()
                .find(|i| Some(**i) > self.clients.selected())
                .or(here.first());
            let hit = match (next, arrow) {
                (Some(i), _) => Hit::Client(*i),
                (None, Some(arrow)) => Hit::Key(arrow, KeyModifiers::SHIFT),
                (None, None) => continue,
            };
            self.hits.push((area, hit));
        }
    }

    fn draw_access(&mut self, f: &mut Frame, area: Rect) {
        let [top, clipboard_area, gestures_area, keys_area] = Layout::vertical([
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(3),
            Constraint::Min(0),
        ])
        .areas(area);

        let mut clipboard = vec![Line::from(vec![
            "[b] ".cyan(),
            if self.model.clipboard {
                "Shared with authorized devices".green()
            } else {
                "Not shared".red()
            },
        ])];
        clipboard.extend(CLIPBOARD_HELP.map(|line| line.dim().into()));
        f.render_widget(
            Paragraph::new(clipboard).block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .title(" Clipboard "),
            ),
            clipboard_area,
        );
        let row = Rect::new(
            clipboard_area.x,
            clipboard_area.y + 1,
            clipboard_area.width,
            1,
        );
        self.hits.push((
            row.intersection(clipboard_area),
            Hit::key(KeyCode::Char('b')),
        ));

        let gestures = Line::from(vec![
            "[g] ".cyan(),
            if self.model.gestures {
                "On   ".green()
            } else {
                "Off  ".red()
            },
            GESTURES_HELP.dim(),
        ]);
        f.render_widget(
            Paragraph::new(gestures).block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .title(" Touchpad gestures "),
            ),
            gestures_area,
        );
        self.hits
            .push((gestures_area, Hit::key(KeyCode::Char('g'))));

        let mut lines = vec![Line::from(vec![
            "This device: ".dim(),
            self.model
                .fingerprint
                .clone()
                .unwrap_or_else(|| "unknown".into())
                .bold(),
        ])];
        lines.push(Line::default());
        if self.model.incoming.is_empty() {
            lines.push("No device is currently controlling this one.".dim().into());
        }
        for i in &self.model.incoming {
            let name = self
                .model
                .authorized
                .get(&i.fingerprint)
                .cloned()
                .unwrap_or_else(|| "unknown".into());
            let pos = i
                .pos
                .map(|p| format!(" · entered from {p}"))
                .unwrap_or_default();
            lines.push(Line::from(format!("● {name} ({}){pos}", i.addr)));
        }
        f.render_widget(
            Paragraph::new(lines).block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .title(" Connected devices "),
            ),
            top,
        );

        let items: Vec<ListItem> = self
            .sorted_keys()
            .into_iter()
            .map(|(fp, desc)| ListItem::new(Line::from(vec![desc.bold(), "  ".into(), fp.dim()])))
            .collect();
        let list = List::new(items)
            .block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .title(" Authorized devices "),
            )
            .highlight_style(Style::new().bg(Color::DarkGray))
            .highlight_symbol("▶ ");
        f.render_stateful_widget(list, keys_area, &mut self.keys);
        for (row, i) in list_rows(keys_area, &self.keys, self.model.authorized.len()) {
            self.hits.push((row, Hit::AuthorizedKey(i)));
        }
    }

    fn draw_log(&mut self, f: &mut Frame, area: Rect) {
        let height = area.height.saturating_sub(2) as usize;
        let end = self.model.log.len().saturating_sub(height);
        self.log_scroll = self.log_scroll.min(end);
        let skip = end - self.log_scroll;
        let lines: Vec<Line> = self
            .model
            .log
            .iter()
            .skip(skip)
            .map(|l| Line::from(l.as_str()))
            .collect();
        f.render_widget(
            Paragraph::new(lines).block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .title(" Log "),
            ),
            area,
        );
    }

    fn draw_footer(&mut self, f: &mut Frame, area: Rect) {
        use KeyCode::{Char, Down, Tab as TabKey};
        // the most useful ones, all of them are in `help_lines`
        let hints: &[Hint] = match (&self.mode, self.tab) {
            (Mode::Normal, Tab::Clients) => &[
                ("↑↓", "select", Down),
                ("Space", "on/off", Char(' ')),
                ("Shift+arrows", "move", Char('p')),
                ("a", "add", Char('a')),
                ("d", "delete", Char('d')),
                ("?", "help", Char('?')),
                ("q", "quit", Char('q')),
            ],
            (Mode::Normal, Tab::Access) => &[
                ("↑↓", "select", Down),
                ("n", "authorize", Char('n')),
                ("x", "remove", Char('x')),
                ("b", "clipboard", Char('b')),
                ("g", "gestures", Char('g')),
                ("?", "help", Char('?')),
                ("q", "quit", Char('q')),
            ],
            (Mode::Normal, Tab::Log) => &[
                ("Tab", "switch tab", TabKey),
                ("?", "help", Char('?')),
                ("q", "quit", Char('q')),
            ],
            // popups show their own
            _ => &[],
        };
        let status: Line = match (&self.error, self.model.log.back()) {
            (Some(e), _) => e.clone().red().into(),
            (None, Some(l)) => l.clone().dim().into(),
            (None, None) => Line::default(),
        };
        f.render_widget(Paragraph::new(status), area);
        let hints_area = Rect {
            y: area.y + 1,
            height: area.height.saturating_sub(1),
            ..area
        };
        self.hits.extend(draw_hints(f, hints_area, hints));
    }

    fn draw_popup(&mut self, f: &mut Frame) {
        let (title, body, buf): (String, Vec<Line>, Option<&str>) = match &self.mode {
            Mode::Normal => return,
            Mode::Help => ("Keys".into(), help_lines(), None),
            Mode::EditClient { field, buf, .. } => (field.title().into(), vec![], Some(buf)),
            Mode::ListenPort { buf } => ("Listen port".into(), vec![], Some(buf)),
            Mode::ConfirmDelete(h) => {
                let label = self
                    .model
                    .clients
                    .get(h)
                    .map(|(c, _)| Model::client_label(c, *h))
                    .unwrap_or_default();
                (
                    "Delete client".into(),
                    vec![Line::from(format!("Delete {label}? (y/n)"))],
                    None,
                )
            }
            Mode::Authorize { fingerprint, buf } => (
                "Unauthorized device".into(),
                vec![
                    "A device tried to connect with fingerprint:".into(),
                    fingerprint.clone().bold().into(),
                    "Only authorize it if it matches the one shown on that device."
                        .yellow()
                        .into(),
                    "Description (enter = authorize, esc = ignore):".into(),
                ],
                Some(buf),
            ),
            Mode::AddKeyFingerprint { buf } => (
                "Authorize device".into(),
                vec!["Fingerprint:".into()],
                Some(buf),
            ),
            Mode::AddKeyDescription { fingerprint, buf } => (
                "Authorize device".into(),
                vec![fingerprint.clone().dim().into(), "Description:".into()],
                Some(buf),
            ),
        };
        let hints: &[Hint] = match &self.mode {
            Mode::Help => &[("any key", "close", KeyCode::Esc)],
            Mode::ConfirmDelete(_) => &[
                ("y", "delete", KeyCode::Char('y')),
                ("n", "keep", KeyCode::Char('n')),
            ],
            _ => &[
                ("Enter", "confirm", KeyCode::Enter),
                ("Esc", "cancel", KeyCode::Esc),
            ],
        };
        let height = body.len() as u16 + if buf.is_some() { 3 } else { 0 } + 3;
        let area = centered(f.area(), 70, height);
        f.render_widget(Clear, area);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(format!(" {title} "))
            .cyan();
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [text_area, input_area, hints_area] = Layout::vertical([
            Constraint::Length(body.len() as u16),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(inner);
        f.render_widget(
            Paragraph::new(body).wrap(Wrap { trim: false }).reset(),
            text_area,
        );
        if let Some(buf) = buf {
            let input = Paragraph::new(format!("{buf}▏"))
                .block(Block::bordered())
                .reset();
            f.render_widget(input, input_area);
        }
        // replaces the areas behind the popup: it is modal
        self.hits = draw_hints(f, hints_area, hints);
        self.cells.clear();
    }
}

/// Label of a key, what it does and the key itself.
type Hint = (&'static str, &'static str, KeyCode);

/// Draws clickable key hints on the right, or on several rows if needed.
fn draw_hints(f: &mut Frame, area: Rect, hints: &[Hint]) -> Hits {
    const GAP: u16 = 2;
    let lines: Vec<Line> = hints
        .iter()
        .map(|(key, label, _)| Line::from(vec![key.cyan().bold(), " ".into(), label.dim()]))
        .collect();
    let total: u16 = lines.iter().map(|l| l.width() as u16 + GAP).sum();
    let start = area.right().saturating_sub(total).max(area.x);
    let mut hits = Hits::new();
    let (mut x, mut y) = (start, area.y);
    for (line, (_, _, key)) in lines.into_iter().zip(hints) {
        let width = line.width() as u16;
        if x > area.x && x + width > area.right() {
            x = area.x;
            y += 1;
        }
        let rect = Rect::new(x, y, width, 1).intersection(area);
        f.render_widget(Paragraph::new(line).reset(), rect);
        hits.push((rect, Hit::key(*key)));
        x += width + GAP;
    }
    hits
}

fn help_lines() -> Vec<Line<'static>> {
    let groups: &[(&str, &[(&str, &str)])] = &[
        (
            "Anywhere",
            &[
                ("Tab / 1–3", "switch tab"),
                ("↑↓ / j k", "select"),
                ("c / m", "enable input capture / emulation"),
                ("P", "change the port of this device"),
                ("q / Esc", "quit"),
            ],
        ),
        (
            "Clients",
            &[
                ("Space / Enter", "turn on or off"),
                ("Shift+arrows", "move to that side (p: next side)"),
                ("a / d", "add / delete"),
                ("h / o / i", "edit the hostname / port / IP addresses"),
                ("e / l", "edit the enter / leave hook"),
                ("r", "look up the hostname again"),
            ],
        ),
        (
            "Access",
            &[
                ("n / x", "authorize / remove a device"),
                ("b", "share the clipboard or not"),
                ("g", "send touchpad gestures or not"),
            ],
        ),
    ];
    let mut lines = Vec::new();
    for (title, keys) in groups {
        lines.push(title.dim().bold().into());
        for (key, label) in *keys {
            lines.push(Line::from(vec![
                format!("  {key:<16}").cyan(),
                Span::raw(*label),
            ]));
        }
    }
    lines.push(
        "The mouse works too: click keys, drag devices on the map."
            .dim()
            .into(),
    );
    lines
}

/// Screen rows of the visible items of a bordered list.
fn list_rows(area: Rect, state: &ListState, len: usize) -> impl Iterator<Item = (Rect, usize)> {
    let inner = Block::bordered().inner(area);
    inner.rows().zip(state.offset()..len)
}

fn hit_at(hits: &Hits, x: u16, y: u16) -> Option<Hit> {
    hits.iter()
        .find(|(area, _)| area.contains((x, y).into()))
        .map(|(_, hit)| *hit)
}

enum Prompt {
    Editing,
    Submit,
    Cancel,
}

/// Minimal single-line editor: append, backspace, enter, esc.
fn edit(buf: &mut String, key: KeyEvent) -> Prompt {
    match key.code {
        KeyCode::Enter => Prompt::Submit,
        KeyCode::Esc => Prompt::Cancel,
        KeyCode::Backspace => {
            buf.pop();
            Prompt::Editing
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            buf.clear();
            Prompt::Editing
        }
        KeyCode::Char(c) => {
            buf.push(c);
            Prompt::Editing
        }
        _ => Prompt::Editing,
    }
}

fn status_span(name: &'static str, status: Status) -> [Span<'static>; 2] {
    match status {
        Status::Enabled => ["● ".green(), name.into()],
        Status::Disabled => ["● ".red(), format!("{name} off").red()],
    }
}

fn clamp(state: &mut ListState, len: usize) {
    match state.selected() {
        _ if len == 0 => state.select(None),
        None => state.select(Some(0)),
        Some(i) if i >= len => state.select(Some(len - 1)),
        _ => {}
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::KeyEventState;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    #[test]
    fn line_editor() {
        let mut buf = String::from("ab");
        assert!(matches!(
            edit(&mut buf, key(KeyCode::Char('c'))),
            Prompt::Editing
        ));
        assert!(matches!(
            edit(&mut buf, key(KeyCode::Backspace)),
            Prompt::Editing
        ));
        assert_eq!(buf, "ab");
        assert!(matches!(
            edit(&mut buf, key(KeyCode::Enter)),
            Prompt::Submit
        ));
        assert!(matches!(edit(&mut buf, key(KeyCode::Esc)), Prompt::Cancel));
    }

    #[test]
    fn hints_are_clickable() {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(10, 2)).unwrap();
        let hints: [Hint; 3] = [
            ("a", "add", KeyCode::Char('a')),
            ("q", "quit", KeyCode::Char('q')),
            ("x", "clipped", KeyCode::Char('x')),
        ];
        let mut hits = Hits::new();
        terminal
            .draw(|f| hits = draw_hints(f, f.area(), &hints))
            .unwrap();
        let (a, q) = (Hit::key(KeyCode::Char('a')), Hit::key(KeyCode::Char('q')));
        assert_eq!(hit_at(&hits, 4, 0), Some(a));
        assert_eq!(hit_at(&hits, 5, 0), None);
        // wrapped to the second row
        assert_eq!(hit_at(&hits, 0, 1), Some(q));
        // does not fit anymore
        assert!(
            !hits
                .iter()
                .any(|(r, h)| !r.is_empty() && *h == Hit::key(KeyCode::Char('x')))
        );
    }

    #[test]
    fn hints_and_help_fit_80x24() {
        // border and hints of the popup
        assert!(help_lines().len() + 3 <= 24);
        assert!(help_lines().iter().all(|l| l.width() <= 68));

        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(20, 1)).unwrap();
        let hints: [Hint; 1] = [("↑↓", "select", KeyCode::Down)];
        let mut hits = Hits::new();
        terminal
            .draw(|f| hits = draw_hints(f, f.area(), &hints))
            .unwrap();
        // right aligned, measured in columns instead of bytes
        assert_eq!(hits[0].0, Rect::new(9, 0, 9, 1));
    }

    #[test]
    fn list_rows_follow_scroll_offset() {
        let state = ListState::default().with_offset(2);
        let rows: Vec<_> = list_rows(Rect::new(0, 0, 10, 4), &state, 3).collect();
        assert_eq!(rows, [(Rect::new(1, 1, 8, 1), 2)]);
    }

    #[test]
    fn list_clamping() {
        let mut s = ListState::default();
        clamp(&mut s, 3);
        assert_eq!(s.selected(), Some(0));
        s.select(Some(5));
        clamp(&mut s, 3);
        assert_eq!(s.selected(), Some(2));
        clamp(&mut s, 0);
        assert_eq!(s.selected(), None);
    }
}
