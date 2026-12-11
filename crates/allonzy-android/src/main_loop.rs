//! Runs the frontend in the GameActivity: window, input and drawing.
//! Waits for events, and only draws when something changed.

use crate::{
    access, bridge,
    render::{Gpu, Painter, WindowSurface},
    service,
    touch::{Phase, TouchInput},
};
use allonzy_egui::{App, Connection, Icon, Model, section, with_icon};
use allonzy_ipc::Status;
use android_activity::{
    AndroidApp, InputStatus, MainEvent, PollEvent,
    input::{InputEvent, KeyAction, Keycode, MotionAction, TextInputState, TextSpan},
    ndk::native_window::NativeWindow,
};
use egui::{Color32, RichText, output::OutputEvent};
use std::{
    net::UdpSocket,
    sync::mpsc::{Receiver, channel},
    thread,
    time::{Duration, Instant},
};

/// egui needs to be updated while touched to detect long presses
const TOUCH_TICK: Duration = Duration::from_millis(50);

#[unsafe(no_mangle)]
fn android_main(android: AndroidApp) {
    bridge::set_waker(android.create_waker());
    let mut frontend = Frontend::new(android.clone());
    while !frontend.quit {
        android.poll_events(frontend.timeout(), |event| {
            frontend.on_event(event);
        });
        frontend.process_input();
        if frontend.frame_due() {
            frontend.frame();
        }
    }
}

struct Frontend {
    android: AndroidApp,
    app: Option<App>,
    /// a connection to the service, once there is one
    connection: Receiver<Connection>,
    ctx: egui::Context,
    touch: TouchInput,
    keys: Vec<egui::Event>,
    /// text of the on-screen keyboard, while it is shown
    typed: Option<String>,

    gpu: Option<Gpu>,
    painter: Option<Painter>,
    surface: Option<WindowSurface>,
    /// has to exist as long as `surface`
    window: Option<NativeWindow>,
    repaint_at: Option<Instant>,
    start: Instant,
    quit: bool,
}

impl Frontend {
    fn new(android: AndroidApp) -> Self {
        let (tx, connection) = channel();
        thread::spawn(move || {
            // waits for the service
            match Connection::open(bridge::wake) {
                Ok(c) => drop(tx.send(c)),
                Err(e) => log::error!("{e}"),
            }
            bridge::wake();
        });
        let ctx = egui::Context::default();
        allonzy_egui::set_style(&ctx);
        Self {
            android,
            app: None,
            connection,
            ctx,
            touch: Default::default(),
            keys: vec![],
            typed: None,
            gpu: None,
            painter: None,
            surface: None,
            window: None,
            repaint_at: None,
            start: Instant::now(),
            quit: false,
        }
    }

    fn timeout(&self) -> Option<Duration> {
        self.surface.as_ref()?; // nothing to draw on
        let repaint = self
            .repaint_at
            .map(|t| t.saturating_duration_since(Instant::now()));
        let touch = self.touch.any_down().then_some(TOUCH_TICK);
        repaint.into_iter().chain(touch).min()
    }

    fn frame_due(&self) -> bool {
        let due = self.repaint_at.is_some_and(|t| t <= Instant::now());
        self.surface.is_some() && (due || self.touch.any_down())
    }

    fn repaint(&mut self) {
        self.repaint_at = Some(Instant::now());
    }

    fn pixels_per_point(&self) -> f32 {
        self.android.config().density().unwrap_or(160) as f32 / 160.0
    }

    fn on_event(&mut self, event: PollEvent<'_>) {
        match event {
            PollEvent::Main(MainEvent::InitWindow { .. }) => self.create_surface(),
            PollEvent::Main(MainEvent::TerminateWindow { .. }) => {
                // has to be gone when this returns
                self.surface = None;
                self.window = None;
                self.touch.reset();
            }
            PollEvent::Main(MainEvent::Destroy) => self.quit = true,
            PollEvent::Main(_) => {
                if let (Some(gpu), Some(surface), Some(window)) =
                    (&self.gpu, &mut self.surface, &self.window)
                {
                    surface.resize(gpu, window.width() as u32, window.height() as u32);
                }
            }
            _ => {}
        }
        if !matches!(event, PollEvent::Timeout) {
            self.repaint();
        }
    }

    fn create_surface(&mut self) {
        let Some(window) = self.android.native_window() else {
            return;
        };
        let size = (window.width() as u32, window.height() as u32);
        // SAFETY: `window` is kept as long as the surface
        let surface = match &self.gpu {
            Some(gpu) => unsafe { gpu.create_surface(window.ptr().cast()) },
            None => unsafe { Gpu::new(window.ptr().cast()) }.map(|(gpu, surface)| {
                self.gpu = Some(gpu);
                surface
            }),
        };
        let Some(gpu) = &self.gpu else {
            return log::error!("GPU is not available: {:?}", surface.err());
        };
        let format = self.painter.as_ref().map(Painter::format);
        match surface.and_then(|s| WindowSurface::new(gpu, s, size.0, size.1, format)) {
            Ok(surface) => {
                self.painter
                    .get_or_insert_with(|| Painter::new(gpu, surface.format()));
                self.surface = Some(surface);
                self.window = Some(window);
            }
            Err(e) => log::error!("could not create a surface: {e}"),
        }
    }

    fn process_input(&mut self) {
        let android = self.android.clone();
        let Ok(mut events) = android.input_events_iter() else {
            return;
        };
        while events.next(|event| self.on_input(event)) {}
    }

    fn on_input(&mut self, event: &InputEvent<'_>) -> InputStatus {
        match event {
            InputEvent::MotionEvent(motion) => {
                let phase = match motion.action() {
                    MotionAction::Down | MotionAction::PointerDown => Phase::Down,
                    MotionAction::Up | MotionAction::PointerUp => Phase::Up,
                    MotionAction::Move => Phase::Move,
                    MotionAction::Cancel => Phase::Cancel,
                    _ => return InputStatus::Unhandled,
                };
                let scale = self.pixels_per_point();
                let changed = motion.pointer_index();
                for pointer in motion.pointers() {
                    if matches!(phase, Phase::Move | Phase::Cancel)
                        || pointer.pointer_index() == changed
                    {
                        let pos = egui::pos2(pointer.x(), pointer.y()) / scale;
                        self.touch.touch(pointer.pointer_id(), phase, pos);
                    }
                }
            }
            InputEvent::KeyEvent(key)
                if key.key_code() == Keycode::Back && self.typed.is_some() =>
            {
                if key.action() == KeyAction::Up {
                    self.keys.push(press(egui::Key::Escape));
                }
            }
            InputEvent::TextEvent(state) => self.on_text(&state.text),
            InputEvent::TextAction(_) => self.keys.push(press(egui::Key::Enter)),
            _ => return InputStatus::Unhandled,
        }
        self.repaint();
        InputStatus::Handled
    }

    /// The on-screen keyboard always reports all of the text.
    fn on_text(&mut self, text: &str) {
        let Some(typed) = &mut self.typed else {
            return;
        };
        let same = typed
            .chars()
            .zip(text.chars())
            .take_while(|(a, b)| a == b)
            .count();
        for _ in same..typed.chars().count() {
            self.keys.push(press(egui::Key::Backspace));
        }
        let new: String = text.chars().skip(same).collect();
        if !new.is_empty() {
            self.keys.push(egui::Event::Text(new));
        }
        *typed = text.to_owned();
    }

    fn frame(&mut self) {
        self.repaint_at = None;
        if let Ok(connection) = self.connection.try_recv() {
            let device_tab: allonzy_egui::DeviceTab = Box::new(device_tab);
            self.app = Some(App::new(connection, None, Some(device_tab)));
        }
        let scale = self.pixels_per_point();
        let (Some(gpu), Some(painter), Some(surface)) =
            (&self.gpu, &mut self.painter, &mut self.surface)
        else {
            return;
        };

        let [left, top, right, bottom] = bridge::insets().map(|px| px as f32);
        let [width, height] = surface.size().map(|px| px as f32);
        let rect = egui::Rect::from_min_max(
            egui::pos2(left, top) / scale,
            egui::pos2(
                (width - right).max(left + 1.0),
                (height - bottom).max(top + 1.0),
            ) / scale,
        );
        let mut events = self.touch.take_events();
        events.append(&mut self.keys);
        let mut input = egui::RawInput {
            screen_rect: Some(rect),
            time: Some(self.start.elapsed().as_secs_f64()),
            events,
            focused: true,
            ..Default::default()
        };
        let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        viewport.native_pixels_per_point = Some(scale);

        let app = &mut self.app;
        let output = self.ctx.run_ui(input, |ui| match app {
            Some(app) => app.show(ui),
            None => {
                egui::CentralPanel::default().show(ui, |ui| match service::error() {
                    Some(e) => drop(ui.colored_label(Color32::RED, e)),
                    None => drop(ui.label("Starting …")),
                });
            }
        });
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        painter.paint(
            gpu,
            surface,
            &output.textures_delta,
            &primitives,
            output.pixels_per_point,
        );

        if let Some(viewport) = output.viewport_output.get(&egui::ViewportId::ROOT)
            && viewport.repaint_delay < Duration::from_secs(3600)
        {
            self.repaint_at = Some(Instant::now() + viewport.repaint_delay);
        }
        for command in output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                bridge::copy(&text);
            }
        }
        let field = output.platform_output.events.iter().find_map(|e| match e {
            OutputEvent::FocusGained(info) => info.current_text_value.clone(),
            _ => None,
        });
        self.update_keyboard(output.platform_output.ime.is_some(), field);
    }

    /// `field` is the content of a text field that was just selected.
    fn update_keyboard(&mut self, wanted: bool, field: Option<String>) {
        if wanted && (self.typed.is_none() || field.is_some()) {
            let text = field.unwrap_or_default();
            let end = text.chars().count();
            self.android.set_text_input_state(TextInputState {
                text: text.clone(),
                selection: TextSpan { start: end, end },
                compose_region: None,
            });
            self.android.show_soft_input(false);
            self.typed = Some(text);
        } else if !wanted && self.typed.take().is_some() {
            self.android.hide_soft_input(false);
        }
    }
}

fn press(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn device_tab(ui: &mut egui::Ui, model: &Model) {
    let ready = model.emulation == Status::Enabled;
    section(
        ui,
        Icon::MousePointerClick,
        "Mouse and keyboard access",
        |ui| {
            if ready {
                ui.colored_label(
                    Color32::from_rgb(46, 160, 67),
                    with_icon(Icon::Check, "Ready to be controlled by your computer."),
                );
            } else if access::is_paired() {
                ui.label("Has to be started again after each restart of this device.");
                ui.label("1. Turn on Wireless debugging in Settings > Developer options.");
                ui.label("2. Come back and press Start.");
                ui.horizontal_wrapped(|ui| {
                    if ui.button(with_icon(Icon::Play, "Start")).clicked() {
                        bridge::start_access();
                    }
                    if ui.button(with_icon(Icon::Link, "Pair again")).clicked() {
                        bridge::set_up_access();
                    }
                });
            } else {
                ui.label("Android only allows this through its Wireless debugging. Once:");
                ui.label(
                    "1. Turn on Developer options: Settings > About, tap the build number 7 times.",
                );
                ui.label("2. Press Set up here. It opens Developer options.");
                ui.label("3. Turn on Wireless debugging, open it and tap \"Pair device with pairing code\".");
                ui.label("4. Type the code into the notification of Allonzy.");
                if ui.button(with_icon(Icon::Settings, "Set up")).clicked() {
                    bridge::set_up_access();
                }
            }
            let message = access::message();
            if !message.is_empty() && !ready {
                ui.label(RichText::new(message).strong());
            }
        },
    );
    section(ui, Icon::Monitor, "Add it to your computer", |ui| {
        let address = local_ip().unwrap_or_else(|| "not connected to a network".into());
        ui.label(format!("Add a client with the address {address}"));
        if let Some(port) = model.port {
            ui.label(format!("Port {port}"));
        }
        ui.weak("Then move your mouse to this device, and allow your computer here.");
        ui.weak("To get your mouse back, press Ctrl + Shift + Alt + Super (the left ones).");
    });
    section(ui, Icon::Keyboard, "Keyboard", |ui| {
        ui.weak("Choose the layout of your keyboard in Settings > Physical keyboard, for \"Allonzy keyboard\".");
        ui.weak("Android hides the on-screen keyboard until your computer has been idle for two minutes.");
    });
}

/// The address used to reach the network. Nothing is sent.
fn local_ip() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}
