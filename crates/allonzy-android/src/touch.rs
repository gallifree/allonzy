//! Converts Android touch pointers into egui events.
//!
//! Every pointer is forwarded as an `egui::Event::Touch` (multi-touch), and the
//! *first* finger additionally drives the emulated mouse pointer, which is what
//! egui widgets react to (same strategy as egui-winit).

use egui::{Event, Modifiers, PointerButton, Pos2, TouchDeviceId, TouchId, TouchPhase};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Default)]
pub struct TouchInput {
    /// Pointer id currently emulating the mouse.
    primary: Option<i32>,
    /// Number of fingers currently down.
    down: usize,
    events: Vec<Event>,
}

impl TouchInput {
    /// Feed one pointer update. `pos` is in egui points.
    pub fn touch(&mut self, id: i32, phase: Phase, pos: Pos2) {
        let egui_phase = match phase {
            Phase::Down => TouchPhase::Start,
            Phase::Move => TouchPhase::Move,
            Phase::Up => TouchPhase::End,
            Phase::Cancel => TouchPhase::Cancel,
        };
        self.events.push(Event::Touch {
            device_id: TouchDeviceId(0),
            id: TouchId(id as u64),
            phase: egui_phase,
            pos,
            force: None,
        });

        match phase {
            Phase::Down => self.down += 1,
            Phase::Up | Phase::Cancel => self.down = self.down.saturating_sub(1),
            Phase::Move => {}
        }

        // Mouse emulation for the primary finger only.
        if self.primary.is_some_and(|p| p != id) {
            return;
        }
        match phase {
            Phase::Down => {
                self.primary = Some(id);
                self.events.push(Event::PointerMoved(pos));
                self.events.push(self.button(pos, true));
            }
            Phase::Move => self.events.push(Event::PointerMoved(pos)),
            Phase::Up => {
                self.primary = None;
                self.events.push(self.button(pos, false));
                self.events.push(Event::PointerGone);
            }
            Phase::Cancel => {
                // No button release: a cancelled gesture must not become a click.
                self.primary = None;
                self.events.push(Event::PointerGone);
            }
        }
    }

    /// Whether at least one finger is on the screen (used to keep frames
    /// coming so egui can detect long presses).
    pub fn any_down(&self) -> bool {
        self.down > 0
    }

    /// Reset after the surface disappears (fingers may never be released).
    pub fn reset(&mut self) {
        self.primary = None;
        self.down = 0;
        self.events.push(Event::PointerGone);
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    fn button(&self, pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }
}
