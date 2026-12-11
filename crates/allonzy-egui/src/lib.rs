//! egui frontend for allonzy.
//!
//! Talks to the allonzy service over IPC (see `allonzy-ipc`); the
//! service must already be running or starting (the `allonzy` binary
//! takes care of that). On Android, `allonzy-android` shows the [`App`].

#[cfg(target_os = "macos")]
mod macos_privacy;

use std::collections::HashMap;

pub use allonzy_frontend::{Connection, Model};

use allonzy_frontend::{CLIPBOARD_HELP, Cell, GESTURES_HELP, format_ips, non_empty, parse_ips};
use allonzy_ipc::{ClientConfig, ClientHandle, FrontendRequest, Position, Status};
use egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Vec2,
};
pub use lucide_icons::Icon;
#[cfg(not(target_os = "android"))]
use thiserror::Error;

#[cfg(not(target_os = "android"))]
#[derive(Debug, Error)]
pub enum EguiError {
    #[error("egui frontend failed: {0}")]
    Eframe(String),
}

#[cfg(not(target_os = "android"))]
/// Runs the egui frontend until its window is closed.
pub fn run() -> Result<(), EguiError> {
    // rendered from resources/mu.gallifree.Allonzy.svg
    let logo = eframe::icon_data::from_png_bytes(include_bytes!("../logo.png"))
        .expect("bundled logo is a valid png");
    let logo_image = egui::ColorImage::from_rgba_unmultiplied(
        [logo.width as usize, logo.height as usize],
        &logo.rgba,
    );
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Allonzy")
            .with_app_id("mu.gallifree.Allonzy")
            .with_icon(logo)
            .with_inner_size([1000.0, 880.0])
            .with_min_inner_size([760.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Allonzy",
        options,
        Box::new(|cc| {
            #[cfg(target_os = "macos")]
            {
                macos_privacy::fire_initial_prompts();
                let ctx = cc.egui_ctx.clone();
                macos_privacy::watch_revocation(move || {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                });
            }
            set_style(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let conn = Connection::open(move || ctx.request_repaint())?;
            let logo = cc.egui_ctx.load_texture(
                "logo",
                logo_image,
                egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)),
            );
            Ok(Box::new(App::new(conn, Some(logo), None)))
        }),
    )
    .map_err(|e| EguiError::Eframe(e.to_string()))
}

const FONT_SIZE: f32 = 16.0;

pub fn set_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "lucide".into(),
        egui::FontData::from_static(lucide_icons::LUCIDE_FONT_BYTES)
            .tweak(egui::FontTweak {
                // centers the icons on the text
                y_offset_factor: 0.17,
                ..Default::default()
            })
            .into(),
    );
    // before the fonts egui bundles for emojis, which use some of the same code points
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(1, "lucide".into());
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|style| {
        for (text_style, font) in &mut style.text_styles {
            font.size = match text_style {
                egui::TextStyle::Heading => 22.0,
                _ => FONT_SIZE,
            };
        }
        style.spacing.button_padding = Vec2::new(12.0, 8.0);
        style.spacing.item_spacing = Vec2::new(10.0, 8.0);
        // labels next to buttons are centered on them
        style.spacing.interact_size.y = 36.0;
        style.spacing.icon_width = 20.0;
    });
}

pub fn with_icon(icon: Icon, text: impl std::fmt::Display) -> String {
    format!("{}  {text}", char::from(icon))
}

fn position_label(pos: Position) -> String {
    let icon = match pos {
        Position::Left => Icon::ArrowLeft,
        Position::Right => Icon::ArrowRight,
        Position::Top => Icon::ArrowUp,
        Position::Bottom => Icon::ArrowDown,
    };
    with_icon(icon, pos)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Clients,
    Access,
    Log,
}

/// Text-field buffers for editing one client. Reset whenever the
/// service reports a config different from the one we started from.
struct Draft {
    base: ClientConfig,
    hostname: String,
    port: String,
    ips: String,
    enter_hook: String,
    leave_hook: String,
    error: Option<String>,
}

impl Draft {
    fn new(c: &ClientConfig) -> Self {
        Self {
            base: c.clone(),
            hostname: c.hostname.clone().unwrap_or_default(),
            port: c.port.to_string(),
            ips: format_ips(&c.fix_ips),
            enter_hook: c.cmd.clone().unwrap_or_default(),
            leave_hook: c.leave_cmd.clone().unwrap_or_default(),
            error: None,
        }
    }

    fn is_dirty(&self) -> bool {
        let c = &self.base;
        self.hostname.trim() != c.hostname.as_deref().unwrap_or_default()
            || self.port.trim() != c.port.to_string()
            || self.ips.trim() != format_ips(&c.fix_ips)
            || self.enter_hook.trim() != c.cmd.as_deref().unwrap_or_default()
            || self.leave_hook.trim() != c.leave_cmd.as_deref().unwrap_or_default()
    }

    /// Builds the requests needed to apply the draft, or a validation error.
    fn requests(&self, h: ClientHandle) -> Result<Vec<FrontendRequest>, String> {
        let c = &self.base;
        let mut reqs = Vec::new();
        let hostname = non_empty(&self.hostname);
        if hostname != c.hostname {
            reqs.push(FrontendRequest::UpdateHostname(h, hostname));
        }
        let port: u16 = self
            .port
            .trim()
            .parse()
            .map_err(|_| format!("invalid port: {}", self.port.trim()))?;
        if port != c.port {
            reqs.push(FrontendRequest::UpdatePort(h, port));
        }
        let ips = parse_ips(&self.ips)?;
        if ips != c.fix_ips {
            reqs.push(FrontendRequest::UpdateFixIps(h, ips));
        }
        let enter = non_empty(&self.enter_hook);
        let leave = non_empty(&self.leave_hook);
        let hooks_changed = enter != c.cmd || leave != c.leave_cmd;
        if enter != c.cmd {
            reqs.push(FrontendRequest::UpdateEnterHook(h, enter));
        }
        if leave != c.leave_cmd {
            reqs.push(FrontendRequest::UpdateLeaveHook(h, leave));
        }
        if hooks_changed {
            // hook updates are not persisted by the service on their own
            reqs.push(FrontendRequest::SaveConfiguration);
        }
        Ok(reqs)
    }
}

/// Contents of the first tab on a device that does not control others.
pub type DeviceTab = Box<dyn FnMut(&mut egui::Ui, &Model)>;

pub struct App {
    logo: Option<egui::TextureHandle>,
    device_tab: Option<DeviceTab>,
    conn: Connection,
    model: Model,
    connected: bool,
    tab: Tab,
    selected: Option<ClientHandle>,
    drafts: HashMap<ClientHandle, Draft>,
    port_draft: Option<String>,
    auth_desc: String,
    new_key_desc: String,
    new_key_fp: String,
    confirm_delete: Option<ClientHandle>,
}

impl App {
    pub fn new(
        conn: Connection,
        logo: Option<egui::TextureHandle>,
        device_tab: Option<DeviceTab>,
    ) -> Self {
        Self {
            logo,
            device_tab,
            conn,
            model: Model::default(),
            connected: true,
            tab: Tab::Clients,
            selected: None,
            drafts: HashMap::new(),
            port_draft: None,
            auth_desc: String::new(),
            new_key_desc: String::new(),
            new_key_fp: String::new(),
            confirm_delete: None,
        }
    }

    fn request(&mut self, r: FrontendRequest) {
        self.conn.request(&mut self.model, r);
    }

    fn sync_drafts(&mut self) {
        self.drafts
            .retain(|h, _| self.model.clients.contains_key(h));
        for (h, (c, _)) in &self.model.clients {
            match self.drafts.get_mut(h) {
                Some(d) if d.base == *c => {}
                Some(d) => *d = Draft::new(c),
                None => {
                    self.drafts.insert(*h, Draft::new(c));
                }
            }
        }
        if self
            .selected
            .is_some_and(|h| !self.model.clients.contains_key(&h))
        {
            self.selected = None;
        }
        if self.selected.is_none() {
            self.selected = self.model.clients.keys().next().copied();
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if let Some(logo) = &self.logo {
                ui.image((logo.id(), Vec2::splat(24.0)));
            }
            ui.heading("Allonzy");
            ui.separator();
            let first = match self.device_tab {
                Some(_) => with_icon(Icon::Smartphone, "Device"),
                None => with_icon(Icon::Monitor, "Clients"),
            };
            ui.selectable_value(&mut self.tab, Tab::Clients, first);
            let access = format!(
                "Access{}",
                if self.model.pending_auth.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", self.model.pending_auth.len())
                }
            );
            ui.selectable_value(
                &mut self.tab,
                Tab::Access,
                with_icon(Icon::ShieldCheck, access),
            );
            ui.selectable_value(&mut self.tab, Tab::Log, with_icon(Icon::ScrollText, "Log"));
        });
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            if !self.connected {
                ui.colored_label(
                    Color32::RED,
                    with_icon(Icon::TriangleAlert, "service disconnected"),
                );
                ui.separator();
            }
            if self.device_tab.is_none()
                && status_chip(ui, Icon::MousePointerClick, "Capture", self.model.capture)
            {
                self.request(FrontendRequest::EnableCapture);
            }
            if status_chip(ui, Icon::Keyboard, "Emulation", self.model.emulation) {
                self.request(FrontendRequest::EnableEmulation);
            }
            ui.separator();
            ui.label("Port");
            let current = self.model.port.map(|p| p.to_string()).unwrap_or_default();
            let draft = self.port_draft.get_or_insert_with(|| current.clone());
            let resp = ui.add(egui::TextEdit::singleline(draft).desired_width(72.0));
            if !resp.has_focus() && *draft != current && !resp.lost_focus() {
                // not being edited: follow the service
                *draft = current.clone();
            }
            let submit = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let changed = *draft != current;
            if (ui
                .add_enabled(changed, egui::Button::new(with_icon(Icon::Check, "Apply")))
                .clicked()
                || submit)
                && changed
            {
                match draft.trim().parse::<u16>() {
                    Ok(port) => {
                        self.request(FrontendRequest::ChangePort(port));
                        self.request(FrontendRequest::SaveConfiguration);
                    }
                    Err(_) => self.model.push_log(format!("invalid port: {draft}")),
                }
            }
            if let Some(e) = &self.model.port_error {
                ui.colored_label(Color32::RED, char::from(Icon::TriangleAlert).to_string())
                    .on_hover_text(e);
            }
        });
    }

    fn clients_tab(&mut self, ui: &mut egui::Ui) {
        if let Some(device_tab) = &mut self.device_tab {
            return device_tab(ui, &self.model);
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong(with_icon(Icon::LayoutGrid, "Screen layout"));
            ui.weak("Drag a client or this device to a side");
        });
        self.layout_canvas(ui);
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            ui.strong(with_icon(Icon::Monitor, "Clients"));
            if ui.button(with_icon(Icon::Plus, "Add client")).clicked() {
                self.request(FrontendRequest::Create);
            }
        });
        if self.model.clients.is_empty() {
            ui.weak("No clients yet.");
        }
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
            for (h, (c, s)) in &self.model.clients {
                let icon = if s.active {
                    Icon::Power
                } else {
                    Icon::PowerOff
                };
                let name = Model::client_label(c, *h);
                let text = with_icon(icon, format!("{name}  ·  {}", c.pos));
                if ui
                    .selectable_label(self.selected == Some(*h), text)
                    .clicked()
                {
                    self.selected = Some(*h);
                }
            }
        });

        if let Some(h) = self.selected {
            ui.add_space(8.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.client_details(ui, h);
            });
        }
    }

    /// A small map of this device with clients placed on its four sides.
    /// All of them can be dragged. While all clients share a side, one of
    /// them is in the center instead and this device is opposite of it.
    fn layout_canvas(&mut self, ui: &mut egui::Ui) {
        let size = Vec2::new(ui.available_width(), 200.0);
        let (canvas, _) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter_at(canvas);
        let visuals = ui.visuals().clone();
        painter.rect_filled(canvas, CornerRadius::same(6), visuals.extreme_bg_color);

        let center = Rect::from_center_size(canvas.center(), Vec2::new(size.x * 0.36, 60.0));
        let slot = |cell: Cell| -> Rect {
            let Some(pos) = cell else { return center };
            let (w, h) = (center.width(), center.height());
            let gap = 8.0;
            match pos {
                Position::Left => Rect::from_min_max(
                    Pos2::new(canvas.left() + gap, center.top()),
                    Pos2::new(center.left() - gap, center.bottom()),
                ),
                Position::Right => Rect::from_min_max(
                    Pos2::new(center.right() + gap, center.top()),
                    Pos2::new(canvas.right() - gap, center.bottom()),
                ),
                Position::Top => Rect::from_center_size(
                    Pos2::new(center.center().x, (canvas.top() + center.top()) / 2.0),
                    Vec2::new(w, (center.top() - canvas.top() - 2.0 * gap).min(h)),
                ),
                Position::Bottom => Rect::from_center_size(
                    Pos2::new(center.center().x, (canvas.bottom() + center.bottom()) / 2.0),
                    Vec2::new(w, (canvas.bottom() - center.bottom() - 2.0 * gap).min(h)),
                ),
            }
        };

        let all = [
            None,
            Some(Position::Left),
            Some(Position::Right),
            Some(Position::Top),
            Some(Position::Bottom),
        ];
        let cell_at = |p: Pos2| all.into_iter().find(|cell| slot(*cell).contains(p));
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let dragging = ui.ctx().dragged_id();

        // empty slot outlines; highlight the drop target while dragging
        for pos in all {
            let r = slot(pos);
            let hovered = dragging.is_some() && pointer.is_some_and(|p| r.contains(p));
            let stroke = if hovered {
                Stroke::new(2.0, visuals.selection.stroke.color)
            } else {
                Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color)
            };
            painter.rect_stroke(r, CornerRadius::same(4), stroke, StrokeKind::Inside);
        }

        let mut device = slot(self.model.device_cell());
        let resp = ui
            .interact(device, Id::unique("this-device"), Sense::drag())
            .on_hover_cursor(egui::CursorIcon::Grab);
        if let Some(p) = pointer {
            if resp.dragged() {
                device = Rect::from_center_size(p, device.size());
            }
            if resp.drag_stopped()
                && let Some(target) = cell_at(p)
            {
                for r in self.model.drop_device(target) {
                    self.request(r);
                }
            }
        }
        painter.rect(
            device,
            CornerRadius::same(4),
            visuals.selection.bg_fill,
            Stroke::NONE,
            StrokeKind::Inside,
        );
        painter.text(
            device.center(),
            Align2::CENTER_CENTER,
            with_icon(Icon::Laptop, "This device"),
            FontId::proportional(FONT_SIZE),
            visuals.selection.stroke.color,
        );

        let mut drop: Option<(ClientHandle, Cell)> = None;
        let mut clicked = None;
        for pos in all {
            let r = slot(pos);
            let here: Vec<_> = self
                .model
                .clients
                .iter()
                .filter(|(h, _)| self.model.client_cell(**h) == pos)
                .collect();
            if here.is_empty() {
                continue;
            }
            let n = here.len() as f32;
            for (i, (h, (c, s))) in here.into_iter().enumerate() {
                // stack clients sharing a side
                let cell = if matches!(pos, Some(Position::Left | Position::Right)) {
                    let ch = r.height() / n;
                    Rect::from_min_size(
                        Pos2::new(r.left(), r.top() + ch * i as f32),
                        Vec2::new(r.width(), ch),
                    )
                } else {
                    let cw = r.width() / n;
                    Rect::from_min_size(
                        Pos2::new(r.left() + cw * i as f32, r.top()),
                        Vec2::new(cw, r.height()),
                    )
                }
                .shrink(3.0);
                let id = Id::unique(("client-box", *h));
                let resp = ui.interact(cell, id, Sense::click_and_drag());
                if resp.clicked() {
                    clicked = Some(*h);
                }
                let draw_rect = if resp.dragged() {
                    match pointer {
                        Some(p) => Rect::from_center_size(p, cell.size()),
                        None => cell,
                    }
                } else {
                    cell
                };
                if resp.drag_stopped()
                    && let Some(target) = pointer.and_then(cell_at)
                {
                    drop = Some((*h, target));
                }
                let fill = if s.active {
                    Color32::from_rgb(46, 125, 50)
                } else {
                    visuals.widgets.inactive.bg_fill
                };
                let stroke = if self.selected == Some(*h) {
                    Stroke::new(2.0, visuals.selection.stroke.color)
                } else {
                    Stroke::NONE
                };
                ui.painter().rect(
                    draw_rect,
                    CornerRadius::same(4),
                    fill,
                    stroke,
                    StrokeKind::Inside,
                );
                ui.painter().text(
                    draw_rect.center(),
                    Align2::CENTER_CENTER,
                    with_icon(Icon::Monitor, Model::client_label(c, *h)),
                    FontId::proportional(FONT_SIZE),
                    visuals.strong_text_color(),
                );
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
            }
        }
        if let Some(h) = clicked {
            self.selected = Some(h);
        }
        if let Some((h, pos)) = drop {
            self.selected = Some(h);
            for r in self.model.drop_client(h, pos) {
                self.request(r);
            }
        }
    }

    fn client_details(&mut self, ui: &mut egui::Ui, h: ClientHandle) {
        let Some((config, state)) = self.model.clients.get(&h).cloned() else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.strong(Model::client_label(&config, h));
            ui.weak(format!("#{h}"));
            let mut active = state.active;
            let label = if active {
                with_icon(Icon::Power, "Active")
            } else {
                with_icon(Icon::PowerOff, "Inactive")
            };
            if ui.toggle_value(&mut active, label).changed() {
                self.request(FrontendRequest::Activate(h, active));
            }
            let mut pos = config.pos;
            egui::ComboBox::from_id_salt(("pos", h))
                .selected_text(position_label(pos))
                .show_ui(ui, |ui| {
                    for p in [
                        Position::Left,
                        Position::Right,
                        Position::Top,
                        Position::Bottom,
                    ] {
                        ui.selectable_value(&mut pos, p, position_label(p));
                    }
                });
            if pos != config.pos {
                self.request(FrontendRequest::UpdatePosition(h, pos));
            }

            // status
            if state.alive {
                ui.colored_label(
                    Color32::from_rgb(46, 160, 67),
                    with_icon(Icon::Wifi, "reachable"),
                );
            } else {
                ui.weak(with_icon(Icon::WifiOff, "not connected"));
            }
            if state.resolving {
                ui.spinner();
                ui.weak("resolving…");
            }
            if let Some(addr) = state.active_addr {
                ui.weak(format!("via {addr}"));
            }
            if let Some(commit) = state.peer_commit {
                let commit = String::from_utf8_lossy(&commit).to_string();
                ui.weak(format!("peer build {commit}"));
            }
        });
        if !state.ips.is_empty() {
            let mut ips: Vec<_> = state.ips.iter().copied().collect();
            ips.sort();
            ui.weak(format!("Known IPs: {}", format_ips(&ips)));
        }
        ui.separator();

        let Some(draft) = self.drafts.get_mut(&h) else {
            return;
        };
        egui::Grid::new(("client-form", h))
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.label("Hostname");
                ui.add(
                    egui::TextEdit::singleline(&mut draft.hostname).desired_width(f32::INFINITY),
                );
                ui.end_row();
                ui.label("Port");
                ui.add(egui::TextEdit::singleline(&mut draft.port).desired_width(70.0));
                ui.end_row();
                ui.label("Fixed IPs");
                ui.add(
                    egui::TextEdit::singleline(&mut draft.ips)
                        .hint_text("192.168.1.10, …")
                        .desired_width(f32::INFINITY),
                );
                ui.end_row();
                ui.label("Enter hook");
                ui.add(
                    egui::TextEdit::singleline(&mut draft.enter_hook)
                        .hint_text("command")
                        .desired_width(f32::INFINITY),
                );
                ui.end_row();
                ui.label("Leave hook");
                ui.add(
                    egui::TextEdit::singleline(&mut draft.leave_hook)
                        .hint_text("command")
                        .desired_width(f32::INFINITY),
                );
                ui.end_row();
            });
        if let Some(e) = &draft.error {
            ui.colored_label(Color32::RED, e);
        }

        let dirty = draft.is_dirty();
        let mut apply = None;
        let mut revert = false;
        let mut resolve = false;
        let mut delete = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(dirty, egui::Button::new(with_icon(Icon::Check, "Apply")))
                .clicked()
            {
                apply = Some(draft.requests(h));
            }
            if ui
                .add_enabled(dirty, egui::Button::new(with_icon(Icon::Undo2, "Revert")))
                .clicked()
            {
                revert = true;
            }
            resolve = ui
                .button(with_icon(Icon::RefreshCw, "Resolve DNS"))
                .clicked();
            delete = ui
                .button(RichText::new(with_icon(Icon::Trash2, "Delete")).color(Color32::LIGHT_RED))
                .clicked();
        });
        if revert {
            *draft = Draft::new(&config);
        }
        match apply {
            Some(Ok(reqs)) => {
                draft.error = None;
                for r in reqs {
                    self.request(r);
                }
            }
            Some(Err(e)) => draft.error = Some(e),
            None => {}
        }
        if resolve {
            self.request(FrontendRequest::ResolveDns(h));
        }
        if delete {
            self.confirm_delete = Some(h);
        }
    }

    fn access_tab(&mut self, ui: &mut egui::Ui) {
        ui.label("Choose which devices are allowed to control this one.");
        ui.add_space(8.0);
        section(
            ui,
            Icon::Fingerprint,
            "This device's fingerprint",
            |ui| match self.model.fingerprint.clone() {
                Some(fp) => {
                    ui.monospace(&fp);
                    if ui.button(with_icon(Icon::Copy, "Copy")).clicked() {
                        ui.ctx().copy_text(fp);
                    }
                    ui.weak(
                        "Authorize this fingerprint on the devices you want to control from here.",
                    );
                }
                None => {
                    ui.weak("unknown");
                }
            },
        );

        if self.device_tab.is_none() {
            section(ui, Icon::Clipboard, "Clipboard", |ui| {
                let clipboard = self.model.clipboard;
                if switch(ui, clipboard, "Share the clipboard with authorized devices") {
                    self.request(FrontendRequest::ShareClipboard(!clipboard));
                }
                for line in CLIPBOARD_HELP {
                    ui.weak(line);
                }
            });

            section(ui, Icon::Hand, "Touchpad gestures", |ui| {
                let gestures = self.model.gestures;
                if switch(ui, gestures, "Send touchpad gestures to other devices") {
                    self.request(FrontendRequest::ShareGestures(!gestures));
                }
                ui.weak(GESTURES_HELP);
            });
        }

        section(ui, Icon::Link, "Connected devices", |ui| {
            if self.model.incoming.is_empty() {
                ui.weak("No device is currently controlling this one.");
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
                ui.label(format!("{name} ({}){pos}", i.addr));
            }
        });

        section(ui, Icon::ShieldCheck, "Authorized devices", |ui| {
            let mut remove = None;
            let mut keys: Vec<_> = self.model.authorized.iter().collect();
            keys.sort_by(|a, b| a.1.cmp(b.1));
            for (fp, desc) in keys {
                ui.horizontal(|ui| {
                    ui.label(desc);
                    if ui.button(with_icon(Icon::Trash2, "Remove")).clicked() {
                        remove = Some(fp.clone());
                    }
                });
                ui.monospace(fp);
            }
            if self.model.authorized.is_empty() {
                ui.weak("None yet.");
            }
            if let Some(fp) = remove {
                self.request(FrontendRequest::RemoveAuthorizedKey(fp));
            }
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_key_desc)
                        .hint_text("description")
                        .desired_width(140.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_key_fp)
                        .hint_text("sha256 fingerprint")
                        .desired_width(320.0),
                );
                let ok = !self.new_key_desc.trim().is_empty() && !self.new_key_fp.trim().is_empty();
                if ui
                    .add_enabled(
                        ok,
                        egui::Button::new(with_icon(Icon::ShieldPlus, "Authorize")),
                    )
                    .clicked()
                {
                    let (d, f) = (
                        self.new_key_desc.trim().to_owned(),
                        self.new_key_fp.trim().to_owned(),
                    );
                    self.request(FrontendRequest::AuthorizeKey(d, f));
                    self.new_key_desc.clear();
                    self.new_key_fp.clear();
                }
            });
        });
    }

    fn log_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.model.log.is_empty() {
                    ui.weak("Nothing logged yet.");
                }
                for line in &self.model.log {
                    ui.monospace(line);
                }
            });
    }

    /// Popup for the first device waiting for authorization.
    fn auth_dialog(&mut self, ctx: &egui::Context) {
        let Some(fp) = self.model.pending_auth.first().cloned() else {
            return;
        };
        let mut decision = None;
        egui::Window::new("Unauthorized device")
            .max_width(ctx.content_rect().width() - 40.0)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("A device tried to connect with this fingerprint:");
                ui.monospace(&fp);
                ui.label("Only authorize it if it matches the fingerprint shown on that device.");
                ui.horizontal(|ui| {
                    ui.label("Description");
                    ui.text_edit_singleline(&mut self.auth_desc);
                });
                ui.horizontal(|ui| {
                    let ok = !self.auth_desc.trim().is_empty();
                    if ui
                        .add_enabled(
                            ok,
                            egui::Button::new(with_icon(Icon::ShieldPlus, "Authorize")),
                        )
                        .clicked()
                    {
                        decision = Some(true);
                    }
                    if ui.button(with_icon(Icon::X, "Ignore")).clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                let desc = self.auth_desc.trim().to_owned();
                self.request(FrontendRequest::AuthorizeKey(desc, fp.clone()));
                self.model.pending_auth.retain(|f| *f != fp);
                self.auth_desc.clear();
            }
            Some(false) => {
                self.model.pending_auth.retain(|f| *f != fp);
                self.auth_desc.clear();
            }
            None => {}
        }
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(h) = self.confirm_delete else {
            return;
        };
        let label = self
            .model
            .clients
            .get(&h)
            .map(|(c, _)| Model::client_label(c, h))
            .unwrap_or_else(|| format!("#{h}"));
        let mut decision = None;
        egui::Window::new("Delete client?")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!("Remove {label} from the configuration?"));
                ui.horizontal(|ui| {
                    if ui.button(with_icon(Icon::Trash2, "Delete")).clicked() {
                        decision = Some(true);
                    }
                    if ui.button(with_icon(Icon::X, "Cancel")).clicked() {
                        decision = Some(false);
                    }
                });
            });
        if let Some(d) = decision {
            if d {
                self.request(FrontendRequest::Delete(h));
            }
            self.confirm_delete = None;
        }
    }
}

/// A titled full-width box.
pub fn section(ui: &mut egui::Ui, icon: Icon, title: &str, content: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style())
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong(with_icon(icon, title));
            content(ui);
        });
}

/// An on/off switch; returns true if it was clicked.
fn switch(ui: &mut egui::Ui, on: bool, label: &str) -> bool {
    ui.horizontal(|ui| {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(40.0, 22.0), Sense::click());
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), on, label)
        });
        let t = ui.ctx().animate_bool_responsive(resp.id, on);
        let style = ui.style().interact_selectable(&resp, on);
        let radius = rect.height() / 2.0;
        ui.painter().rect(
            rect,
            radius,
            style.bg_fill,
            style.fg_stroke,
            StrokeKind::Inside,
        );
        let x = egui::lerp(rect.left() + radius..=rect.right() - radius, t);
        ui.painter().circle_filled(
            Pos2::new(x, rect.center().y),
            radius - 5.0,
            style.fg_stroke.color,
        );
        let label = ui.add(egui::Label::new(label).sense(Sense::click()));
        resp.clicked() || label.clicked()
    })
    .inner
}

/// Shows a status indicator; returns true if "Enable" was clicked.
fn status_chip(ui: &mut egui::Ui, icon: Icon, name: &str, status: Status) -> bool {
    match status {
        Status::Enabled => {
            ui.colored_label(Color32::from_rgb(46, 160, 67), with_icon(icon, name));
            false
        }
        Status::Disabled => {
            ui.colored_label(Color32::LIGHT_RED, with_icon(icon, format!("{name} off")))
                .on_hover_text(format!("Input {} is disabled", name.to_lowercase()));
            ui.button(with_icon(Icon::Power, "Enable")).clicked()
        }
    }
}

#[cfg(not(target_os = "android"))]
impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

impl App {
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        self.connected = self.conn.poll(&mut self.model);
        self.sync_drafts();

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Clients => {
                egui::ScrollArea::vertical()
                    .show(ui, |ui| self.clients_tab(ui))
                    .inner
            }
            Tab::Access => {
                egui::ScrollArea::vertical()
                    .show(ui, |ui| self.access_tab(ui))
                    .inner
            }
            Tab::Log => self.log_tab(ui),
        });
        self.auth_dialog(ctx);
        self.delete_dialog(ctx);
    }
}
