//! Access to the clipboard of the system.

use super::Request;
use arboard::ImageData;
use std::{
    io::{self, Cursor},
    sync::mpsc,
};

/// Max size of a decoded image, 8K resolution is ~130 MB
const MAX_IMAGE_SIZE: usize = 256 * 1024 * 1024;

/// first byte of a message
const TEXT: u8 = 0;
const PNG: u8 = 1;

pub(super) fn run(rx: mpsc::Receiver<Request>) {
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
