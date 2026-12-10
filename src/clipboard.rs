//! Clipboard (text and images) sharing between devices.

use std::{
    collections::HashMap,
    io::{self, Cursor},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use arboard::ImageData;
use tokio::{sync::oneshot, task::spawn_local};

use crate::transport::Transport;

/// Max size of a decoded image, 8K resolution is ~130 MB
const MAX_IMAGE_SIZE: usize = 256 * 1024 * 1024;

/// first byte of a message
const TEXT: u8 = 0;
const PNG: u8 = 1;

enum Request {
    /// get the clipboard as a message, if there is anything (supported) in it
    Read(oneshot::Sender<Vec<u8>>),
    Write(Vec<u8>),
}

/// Handle to the clipboard of this device.
#[derive(Clone)]
pub(crate) struct Clipboard {
    tx: mpsc::Sender<Request>,
    authorized_keys: Arc<RwLock<HashMap<String, String>>>,
    enabled: Arc<AtomicBool>,
}

impl Clipboard {
    pub(crate) fn new(
        authorized_keys: Arc<RwLock<HashMap<String, String>>>,
        enabled: bool,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        // clipboard access is blocking, images take a while to encode
        thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || run(rx))?;
        Ok(Self {
            tx,
            authorized_keys,
            enabled: Arc::new(enabled.into()),
        })
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Clipboards may contain secrets. The connecting side does not verify
    /// who it connects to, so this has to be checked in both directions.
    async fn trusts(&self, conn: &Transport) -> bool {
        match conn.peer_fingerprint().await {
            Some(fp) => self.authorized_keys.read().expect("lock").contains_key(&fp),
            None => false,
        }
    }

    /// Sends the clipboard to a peer in the background.
    pub(crate) fn share(&self, conn: Transport) {
        let clipboard = self.clone();
        spawn_local(async move {
            if !clipboard.enabled() {
                return;
            }
            if !clipboard.trusts(&conn).await {
                log::info!("not sharing clipboard: the other device is not authorized here");
                return;
            }
            let (tx, rx) = oneshot::channel();
            let _ = clipboard.tx.send(Request::Read(tx));
            if let Ok(message) = rx.await
                && let Err(e) = conn.send_clipboard(&message).await
            {
                log::warn!("could not share clipboard: {e}");
            }
        });
    }

    /// Applies clipboards received from a peer until it disconnects.
    pub(crate) async fn receive(self, conn: Transport) {
        while let Ok(message) = conn.recv_clipboard().await {
            if !self.enabled() {
                continue;
            }
            if !self.trusts(&conn).await {
                log::info!("ignoring clipboard: the other device is not authorized here");
                continue;
            }
            if let Some(message) = message {
                let _ = self.tx.send(Request::Write(message));
            }
        }
    }
}

fn run(rx: mpsc::Receiver<Request>) {
    // must be kept: on Linux, it serves the data to other applications
    let mut clipboard = None;
    for request in rx {
        if clipboard.is_none() {
            clipboard = arboard::Clipboard::new()
                .inspect_err(|e| log::warn!("clipboard is not available: {e}"))
                .ok();
        }
        let Some(clipboard) = &mut clipboard else {
            continue;
        };
        match request {
            Request::Read(tx) => match read(clipboard) {
                Ok(Some(message)) => drop(tx.send(message)),
                Ok(None) => {}
                Err(e) => log::warn!("could not read clipboard: {e}"),
            },
            Request::Write(message) => {
                if let Err(e) = write(clipboard, &message) {
                    log::warn!("could not set clipboard: {e}");
                }
            }
        }
    }
}

fn read(clipboard: &mut arboard::Clipboard) -> io::Result<Option<Vec<u8>>> {
    if let Ok(text) = clipboard.get_text()
        && !text.is_empty()
    {
        return Ok(Some([&[TEXT], text.as_bytes()].concat()));
    }
    match clipboard.get_image() {
        Ok(image) => encode_image(&image).map(Some),
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(e) => Err(io::Error::other(e)),
    }
}

fn write(clipboard: &mut arboard::Clipboard, message: &[u8]) -> io::Result<()> {
    match message.split_first() {
        Some((&TEXT, text)) => {
            let text = std::str::from_utf8(text).map_err(io::Error::other)?;
            clipboard.set_text(text).map_err(io::Error::other)
        }
        Some((&PNG, png)) => clipboard
            .set_image(decode_image(png)?)
            .map_err(io::Error::other),
        _ => Err(io::Error::other("unknown content")),
    }
}

fn encode_image(image: &ImageData) -> io::Result<Vec<u8>> {
    let mut message = vec![PNG];
    let width = image.width.try_into().map_err(io::Error::other)?;
    let height = image.height.try_into().map_err(io::Error::other)?;
    let mut encoder = png::Encoder::new(&mut message, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&image.bytes)?;
    writer.finish()?;
    Ok(message)
}

fn decode_image(png: &[u8]) -> io::Result<ImageData<'static>> {
    let mut reader = png::Decoder::new(Cursor::new(png)).read_info()?;
    let format = reader.output_color_type();
    let size = reader.output_buffer_size();
    let (Some(size @ ..=MAX_IMAGE_SIZE), (png::ColorType::Rgba, png::BitDepth::Eight)) =
        (size, format)
    else {
        return Err(io::Error::other("image too large or unsupported"));
    };
    let mut bytes = vec![0; size];
    let info = reader.next_frame(&mut bytes)?;
    Ok(ImageData {
        width: info.width as usize,
        height: info.height as usize,
        bytes: bytes.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_survive_transfer() {
        let image = ImageData {
            width: 2,
            height: 3,
            bytes: (0..24).collect::<Vec<u8>>().into(),
        };
        let message = encode_image(&image).unwrap();
        assert_eq!(message[0], PNG);
        let decoded = decode_image(&message[1..]).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 3));
        assert_eq!(decoded.bytes, image.bytes);

        // truncated
        assert!(decode_image(&message[1..message.len() / 2]).is_err());
    }

    #[test]
    fn refuses_huge_images() {
        let mut png = vec![];
        let mut encoder = png::Encoder::new(&mut png, 100_000, 100_000);
        encoder.set_color(png::ColorType::Rgba);
        drop(encoder.write_header().unwrap());
        assert!(decode_image(&png).is_err());
    }

    /// Overwrites the clipboard, for manual verification:
    /// `cargo test -p allonzy system_clipboard -- --ignored`
    #[test]
    #[ignore]
    fn system_clipboard() {
        let mut clipboard = arboard::Clipboard::new().unwrap();
        for message in [
            [&[TEXT], "héllo".as_bytes()].concat(),
            encode_image(&ImageData {
                width: 2,
                height: 1,
                bytes: vec![255, 0, 0, 255, 0, 255, 0, 255].into(),
            })
            .unwrap(),
        ] {
            write(&mut clipboard, &message).unwrap();
            assert_eq!(read(&mut clipboard).unwrap(), Some(message));
        }
    }
}
