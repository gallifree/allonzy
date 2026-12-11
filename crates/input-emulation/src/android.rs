//! Android: a virtual USB keyboard and mouse.
//!
//! Only adb's user may create input devices, so a helper running as that user
//! (`crates/allonzy-android-helper`) does it. This side makes the HID reports.

use async_trait::async_trait;
use input_event::{Event, KeyboardEvent, PointerEvent};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

use super::{Emulation, EmulationHandle};
use crate::error::{AndroidEmulationCreationError, EmulationError};

/// devices of the helper
const KEYBOARD: u8 = 0;
const MOUSE: u8 = 1;

/// distance of continuous scrolling that equals one click of a mouse wheel
const PIXELS_PER_TICK: f64 = 15.0;

pub(crate) struct AndroidEmulation {
    helper: TcpStream,
    devices: Devices,
}

impl AndroidEmulation {
    pub(crate) async fn new() -> Result<Self, AndroidEmulationCreationError> {
        // "<port> <token>", written when the app starts the helper
        let path = std::env::var("ALLONZY_HELPER").unwrap_or_default();
        let info = std::fs::read_to_string(path).unwrap_or_default();
        let (port, token) = info
            .split_once(' ')
            .and_then(|(port, token)| Some((port.parse().ok()?, token)))
            .ok_or(AndroidEmulationCreationError::NotSetUp)?;
        let helper = timeout(Duration::from_secs(2), connect(port, token))
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))?;
        Ok(Self {
            helper,
            devices: Default::default(),
        })
    }

    async fn send(&mut self, (device, report): (u8, Vec<u8>)) -> io::Result<()> {
        let mut frame = vec![device, report.len() as u8];
        frame.extend(report);
        self.helper.write_all(&frame).await
    }
}

async fn connect(port: u16, token: &str) -> io::Result<TcpStream> {
    let mut helper = TcpStream::connect(("127.0.0.1", port)).await?;
    helper.set_nodelay(true)?;
    helper.write_all(token.as_bytes()).await?;
    // closes the connection if the token is wrong
    helper.read_u8().await?;
    Ok(helper)
}

#[async_trait]
impl Emulation for AndroidEmulation {
    async fn consume(&mut self, event: Event, _: EmulationHandle) -> Result<(), EmulationError> {
        if let Some(report) = self.devices.report(event) {
            self.send(report).await?;
        }
        Ok(())
    }

    async fn create(&mut self, _: EmulationHandle) {}

    async fn destroy(&mut self, _: EmulationHandle) {
        self.devices = Default::default();
        for report in [
            self.devices.keyboard(),
            self.devices.media(),
            self.devices.mouse(0, 0, 0, 0),
        ] {
            // the devices are gone anyway if the helper is
            let _ = self.send(report).await;
        }
    }

    async fn terminate(&mut self) {}
}

/// State of the virtual devices: HID reports always contain all of it.
#[derive(Default)]
struct Devices {
    modifiers: u8,
    keys: Vec<u8>,
    media_key: u16,
    buttons: u8,
    /// motion (x, y) and scrolling (vertical, horizontal) too small to be sent yet
    motion: [f64; 2],
    scroll: [f64; 2],
}

impl Devices {
    fn report(&mut self, event: Event) -> Option<(u8, Vec<u8>)> {
        match event {
            Event::Keyboard(KeyboardEvent::Key { key, state, .. }) => self.key(key, state != 0),
            Event::Pointer(PointerEvent::Motion { dx, dy, .. }) => {
                let [dx, dy] = take_whole(&mut self.motion, [dx, dy], i16::MAX);
                (dx != 0 || dy != 0).then(|| self.mouse(dx, dy, 0, 0))
            }
            Event::Pointer(PointerEvent::Button { button, state, .. }) => {
                let bit = button
                    .checked_sub(input_event::BTN_LEFT)
                    .filter(|b| *b < 5)?;
                set_bit(&mut self.buttons, bit as u8, state != 0);
                Some(self.mouse(0, 0, 0, 0))
            }
            Event::Pointer(PointerEvent::Axis { axis, value, .. }) => {
                self.scroll(axis, value / PIXELS_PER_TICK)
            }
            Event::Pointer(PointerEvent::AxisDiscrete120 { axis, value }) => {
                self.scroll(axis, value as f64 / 120.0)
            }
            // modifiers are pressed as keys
            Event::Keyboard(KeyboardEvent::Modifiers { .. }) | Event::Swipe { .. } => None,
        }
    }

    fn key(&mut self, key: u32, pressed: bool) -> Option<(u8, Vec<u8>)> {
        if let Some(usage) = media_usage(key) {
            self.media_key = if pressed { usage } else { 0 };
            return Some(self.media());
        }
        match key_usage(key)? {
            usage @ 0xe0..=0xe7 => set_bit(&mut self.modifiers, usage - 0xe0, pressed),
            usage => {
                self.keys.retain(|k| *k != usage);
                if pressed {
                    self.keys.push(usage);
                }
            }
        }
        Some(self.keyboard())
    }

    fn scroll(&mut self, axis: u8, ticks: f64) -> Option<(u8, Vec<u8>)> {
        // down is positive in events, up is positive in HID
        let ticks = if axis == 0 { [-ticks, 0.] } else { [0., ticks] };
        let [vertical, horizontal] = take_whole(&mut self.scroll, ticks, 127);
        (vertical != 0 || horizontal != 0)
            .then(|| self.mouse(0, 0, vertical as i8, horizontal as i8))
    }

    fn keyboard(&self) -> (u8, Vec<u8>) {
        let mut report = vec![1, self.modifiers];
        report.extend(self.keys.iter().take(6));
        report.resize(8, 0);
        (KEYBOARD, report)
    }

    fn media(&self) -> (u8, Vec<u8>) {
        let [low, high] = self.media_key.to_le_bytes();
        (KEYBOARD, vec![2, low, high])
    }

    fn mouse(&self, dx: i16, dy: i16, vertical: i8, horizontal: i8) -> (u8, Vec<u8>) {
        let mut report = vec![self.buttons];
        report.extend(dx.to_le_bytes());
        report.extend(dy.to_le_bytes());
        report.extend([vertical as u8, horizontal as u8]);
        (MOUSE, report)
    }
}

fn set_bit(bits: &mut u8, bit: u8, on: bool) {
    if on {
        *bits |= 1 << bit;
    } else {
        *bits &= !(1 << bit);
    }
}

/// Adds `values` to `rest` and takes the whole part out of it.
fn take_whole(rest: &mut [f64; 2], values: [f64; 2], max: i16) -> [i16; 2] {
    std::array::from_fn(|i| {
        let sum = rest[i] + values[i];
        let whole = sum.trunc().clamp(-f64::from(max), f64::from(max));
        rest[i] = sum.fract();
        whole as i16
    })
}

/// Linux key codes 0 to 88 as usages of the HID keyboard page, 0 if there is none
#[rustfmt::skip]
const KEY_USAGES: [u8; 89] = [
    0x00, 0x29, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, // reserved esc 1 - 8
    0x26, 0x27, 0x2d, 0x2e, 0x2a, 0x2b, 0x14, 0x1a, 0x08, 0x15, // 9 0 - = backspace tab q w e r
    0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30, 0x28, 0xe0, // t y u i o p [ ] enter ctrl
    0x04, 0x16, 0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, // a s d f g h j k l ;
    0x34, 0x35, 0xe1, 0x31, 0x1d, 0x1b, 0x06, 0x19, 0x05, 0x11, // ' ` shift \ z x c v b n
    0x10, 0x36, 0x37, 0x38, 0xe5, 0x55, 0xe2, 0x2c, 0x39, 0x3a, // m , . / shift kp* alt space caps f1
    0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, 0x41, 0x42, 0x43, 0x53, // f2 - f10 numlock
    0x47, 0x5f, 0x60, 0x61, 0x56, 0x5c, 0x5d, 0x5e, 0x57, 0x59, // scrolllock kp7 8 9 - 4 5 6 + 1
    0x5a, 0x5b, 0x62, 0x63, 0x00, 0x00, 0x64, 0x44, 0x45, // kp2 3 0 . - - 102nd f11 f12
];

fn key_usage(key: u32) -> Option<u8> {
    let usage = match key {
        0..=88 => KEY_USAGES[key as usize],
        89 => 0x87,                            // ro
        92 => 0x8a,                            // henkan
        93 => 0x88,                            // katakana / hiragana
        94 => 0x8b,                            // muhenkan
        96 => 0x58,                            // keypad enter
        97 => 0xe4,                            // right ctrl
        98 => 0x54,                            // keypad /
        99 => 0x46,                            // print screen
        100 => 0xe6,                           // right alt
        102 => 0x4a,                           // home
        103 => 0x52,                           // up
        104 => 0x4b,                           // page up
        105 => 0x50,                           // left
        106 => 0x4f,                           // right
        107 => 0x4d,                           // end
        108 => 0x51,                           // down
        109 => 0x4e,                           // page down
        110 => 0x49,                           // insert
        111 => 0x4c,                           // delete
        117 => 0x67,                           // keypad =
        119 => 0x48,                           // pause
        121 => 0x85,                           // keypad ,
        122 => 0x90,                           // hangul
        123 => 0x91,                           // hanja
        124 => 0x89,                           // yen
        125 => 0xe3,                           // left meta
        126 => 0xe7,                           // right meta
        127 => 0x65,                           // menu
        183..=194 => 0x68 + (key - 183) as u8, // f13 - f24
        _ => 0,
    };
    (usage != 0).then_some(usage)
}

/// usage of the HID consumer page
fn media_usage(key: u32) -> Option<u16> {
    Some(match key {
        113 => 0xe2,  // mute
        114 => 0xea,  // volume down
        115 => 0xe9,  // volume up
        158 => 0x224, // back
        163 => 0xb5,  // next
        164 => 0xcd,  // play / pause
        165 => 0xb6,  // previous
        166 => 0xb7,  // stop
        172 => 0x223, // home
        217 => 0x221, // search
        224 => 0x70,  // brightness down
        225 => 0x6f,  // brightness up
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use input_event::scancode::Linux;

    fn key(devices: &mut Devices, key: Linux, state: u8) -> Vec<u8> {
        let key = key as u32;
        let event = KeyboardEvent::Key {
            time: 0,
            key,
            state,
        };
        devices.report(Event::Keyboard(event)).unwrap().1
    }

    #[test]
    fn keyboard() {
        let mut d = Devices::default();
        assert_eq!(
            key(&mut d, Linux::KeyLeftShift, 1),
            [1, 2, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(key(&mut d, Linux::KeyA, 1), [1, 2, 4, 0, 0, 0, 0, 0]);
        assert_eq!(key(&mut d, Linux::KeyF12, 1), [1, 2, 4, 0x45, 0, 0, 0, 0]);
        assert_eq!(
            key(&mut d, Linux::KeyLeftShift, 0),
            [1, 0, 4, 0x45, 0, 0, 0, 0]
        );
        assert_eq!(key(&mut d, Linux::KeyA, 0), [1, 0, 0x45, 0, 0, 0, 0, 0]);
        assert_eq!(key(&mut d, Linux::KeyRightalt, 1)[1], 0x40);
        assert_eq!(key(&mut d, Linux::Key102nd, 1)[3], 0x64);
        assert_eq!(key(&mut d, Linux::KeyF24, 1)[4], 0x73);
        assert_eq!(key(&mut d, Linux::KeyVolumeUp, 1), [2, 0xe9, 0]);
        assert_eq!(key(&mut d, Linux::KeyVolumeUp, 0), [2, 0, 0]);
    }

    #[test]
    fn mouse() {
        let mut d = Devices::default();
        let mut report = |e| d.report(Event::Pointer(e)).map(|(_, r)| r);
        let motion = |dx, dy| PointerEvent::Motion { time: 0, dx, dy };
        // small movements add up
        assert_eq!(report(motion(0.5, 0.0)), None);
        assert_eq!(
            report(motion(0.5, -2.0)).unwrap(),
            [0, 1, 0, 0xfe, 0xff, 0, 0]
        );
        let button = |state| PointerEvent::Button {
            time: 0,
            button: input_event::BTN_RIGHT,
            state,
        };
        assert_eq!(report(button(1)).unwrap()[0], 2);
        assert_eq!(report(motion(1.0, 0.0)).unwrap()[..2], [2, 1]);
        assert_eq!(report(button(0)).unwrap()[0], 0);
        let scroll = |axis, value| PointerEvent::AxisDiscrete120 { axis, value };
        assert_eq!(report(scroll(0, 60)), None);
        assert_eq!(report(scroll(0, 60)).unwrap()[5] as i8, -1);
        assert_eq!(report(scroll(1, 120)).unwrap()[6] as i8, 1);
    }
}
