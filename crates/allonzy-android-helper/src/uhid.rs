//! Virtual HID devices, see <https://docs.kernel.org/hid/uhid.html>.

use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
};

// types of events
const GET_REPORT: u32 = 9;
const GET_REPORT_REPLY: u32 = 10;
const CREATE2: u32 = 11;
const INPUT2: u32 = 12;
const SET_REPORT: u32 = 13;
const SET_REPORT_REPLY: u32 = 14;

const BUS_VIRTUAL: u16 = 6;

/// Keys (report 1: modifiers and 6 keys) and media keys (report 2)
#[rustfmt::skip]
const KEYBOARD: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x01, // keyboard, report 1
    0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01, // modifiers
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02,
    0x19, 0x00, 0x2a, 0xff, 0x00, 0x15, 0x00, 0x26, 0xff, 0x00, // keys
    0x75, 0x08, 0x95, 0x06, 0x81, 0x00,
    0xc0,
    0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x02, // consumer control, report 2
    0x15, 0x00, 0x26, 0xff, 0x03, 0x19, 0x00, 0x2a, 0xff, 0x03,
    0x75, 0x10, 0x95, 0x01, 0x81, 0x00,
    0xc0,
];

/// 5 buttons, 16 bit x and y, 8 bit vertical and horizontal wheel
#[rustfmt::skip]
const MOUSE: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, // mouse
    0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01, // buttons
    0x95, 0x05, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x03, 0x81, 0x03,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, // x, y
    0x75, 0x10, 0x95, 0x02, 0x81, 0x06,
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, // wheel
    0x05, 0x0c, 0x0a, 0x38, 0x02, 0x95, 0x01, 0x81, 0x06, // horizontal wheel
    0xc0, 0xc0,
];

/// Creates the keyboard and the mouse.
pub fn create() -> io::Result<[Device; 2]> {
    Ok([
        Device::new("Allonzy keyboard", KEYBOARD)?,
        Device::new("Allonzy mouse", MOUSE)?,
    ])
}

/// Exists until it is dropped.
pub struct Device(File);

impl Device {
    fn new(name: &str, descriptor: &[u8]) -> io::Result<Self> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uhid")?;
        file.write_all(&create_event(name, descriptor))?;
        Ok(Self(file))
    }

    pub fn send(&mut self, report: &[u8]) -> io::Result<()> {
        self.answer_kernel()?;
        let mut event = INPUT2.to_ne_bytes().to_vec();
        event.extend((report.len() as u16).to_ne_bytes());
        event.extend(report);
        match self.0.write(&event) {
            // Android is still setting up the device
            Err(e) if e.raw_os_error() == Some(libc::EINVAL) => Ok(()),
            result => result.map(drop),
        }
    }

    /// Refuses requests, as the kernel would wait for an answer to them.
    fn answer_kernel(&mut self) -> io::Result<()> {
        let mut event = [0; 4380];
        loop {
            match self.0.read(&mut event) {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
            let kind = u32::from_ne_bytes(event[..4].try_into().unwrap());
            let reply = match kind {
                GET_REPORT => GET_REPORT_REPLY,
                SET_REPORT => SET_REPORT_REPLY,
                _ => continue,
            };
            let mut answer = reply.to_ne_bytes().to_vec();
            answer.extend(&event[4..8]); // id
            answer.extend((libc::EIO as u16).to_ne_bytes());
            answer.extend([0; 2]); // size, for GET_REPORT
            self.0.write_all(&answer)?;
        }
    }
}

/// struct uhid_event with struct uhid_create2_req
fn create_event(name: &str, descriptor: &[u8]) -> Vec<u8> {
    let mut event = CREATE2.to_ne_bytes().to_vec();
    event.extend(name.as_bytes());
    // name: 128 bytes, physical location: 64, unique id: 64
    event.resize(4 + 128 + 64 + 64, 0);
    event.extend((descriptor.len() as u16).to_ne_bytes());
    event.extend(BUS_VIRTUAL.to_ne_bytes());
    // vendor, product, version, country
    event.extend([0; 16]);
    event.extend(descriptor);
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_event_layout() {
        let event = create_event("Allonzy mouse", MOUSE);
        assert_eq!(event[..4], 11u32.to_ne_bytes());
        assert_eq!(&event[4..17], b"Allonzy mouse");
        assert_eq!(event[260..262], (MOUSE.len() as u16).to_ne_bytes());
        assert_eq!(event[262..264], 6u16.to_ne_bytes());
        assert_eq!(&event[280..], MOUSE);
    }

    /// Bits of all input reports of a descriptor, by report id.
    fn input_bits(descriptor: &[u8]) -> std::collections::BTreeMap<u32, u32> {
        let (mut size, mut count, mut id) = (0, 0, 0);
        let mut bits = std::collections::BTreeMap::new();
        let mut rest = descriptor;
        while let [head, tail @ ..] = rest {
            let len = usize::from(head & 3);
            let value = (0..len).fold(0, |v, i| v | u32::from(tail[i]) << (8 * i));
            match head & 0xfc {
                0x74 => size = value,
                0x94 => count = value,
                0x84 => id = value,
                0x80 => *bits.entry(id).or_default() += size * count,
                _ => {}
            }
            rest = &tail[len..];
        }
        bits
    }

    /// the sizes of the reports `input-emulation` sends
    #[test]
    fn report_sizes() {
        assert_eq!(input_bits(KEYBOARD), [(1, 7 * 8), (2, 2 * 8)].into());
        assert_eq!(input_bits(MOUSE), [(0, 7 * 8)].into());
    }
}
