//! Creates a virtual USB keyboard and mouse on Android (with the kernel's
//! uhid) for `input-emulation`, which apps are not allowed to do. The app
//! starts this as adb's user: `allonzy-helper <port> <token>`.
//!
//! Listens on 127.0.0.1 only. A client has to send the token, and gets one
//! byte back. Then it sends frames: device, report length, HID report.

#[cfg(any(target_os = "linux", target_os = "android"))]
mod uhid;

#[cfg(any(target_os = "linux", target_os = "android"))]
fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, port, token] = &args[..] else {
        return Err(std::io::Error::other(
            "usage: allonzy-helper <port> <token>",
        ));
    };
    let port = port.parse().map_err(std::io::Error::other)?;
    server::run(std::net::TcpListener::bind(("127.0.0.1", port))?, token)
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn main() {}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod server {
    use crate::uhid;
    use std::{
        io::{self, ErrorKind, Read, Write},
        net::{TcpListener, TcpStream},
        thread,
        time::Duration,
    };

    /// Frame that ends this process, instead of a device
    const STOP: u8 = 0xff;

    /// Android hides its on-screen keyboard while a keyboard is connected,
    /// so the devices are removed when they have not been used for this long.
    const IDLE: Duration = Duration::from_secs(120);

    pub fn run(listener: TcpListener, token: &str) -> io::Result<()> {
        for client in listener.incoming() {
            let (client, token) = (client?, token.to_owned());
            thread::spawn(move || {
                if let Err(e) = serve(client, &token) {
                    eprintln!("{e}");
                }
            });
        }
        Ok(())
    }

    fn serve(mut client: TcpStream, token: &str) -> io::Result<()> {
        client.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut theirs = vec![0; token.len()];
        client.read_exact(&mut theirs)?;
        if !same(&theirs, token.as_bytes()) {
            return Err(io::Error::other("wrong token"));
        }
        client.write_all(&[1])?;

        let mut devices = None;
        loop {
            // wait for the next frame
            client.set_read_timeout(devices.is_some().then_some(IDLE))?;
            match client.peek(&mut [0]) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    devices = None;
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
            client.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut header = [0; 2];
            client.read_exact(&mut header)?;
            let [device, size] = header;
            let mut report = vec![0; size.into()];
            client.read_exact(&mut report)?;
            if device == STOP {
                std::process::exit(0);
            }
            let devices = match &mut devices {
                Some(devices) => devices,
                None => devices.insert(uhid::create()?),
            };
            devices
                .get_mut(usize::from(device))
                .ok_or_else(|| io::Error::other("unknown device"))?
                .send(&report)?;
        }
    }

    /// comparison that takes the same time wherever the difference is
    fn same(a: &[u8], b: &[u8]) -> bool {
        a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn needs_the_token() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            thread::spawn(move || run(listener, "secret"));
            let reply = |token: &[u8]| {
                let mut client = TcpStream::connect(addr).unwrap();
                client.write_all(token).unwrap();
                client.read_exact(&mut [0]).is_ok()
            };
            assert!(reply(b"secret"));
            assert!(!reply(b"secreT"));
        }
    }
}
