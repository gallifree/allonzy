//! Clipboard (text and images) sharing between devices.

use std::{
    collections::HashMap,
    io,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use tokio::{sync::oneshot, task::spawn_local};

use crate::transport::Transport;

#[cfg(not(target_os = "android"))]
mod system;
/// not supported: Android only gives the clipboard to the app in the foreground
#[cfg(target_os = "android")]
mod system {
    pub(super) fn run(rx: std::sync::mpsc::Receiver<super::Request>) {
        rx.into_iter().for_each(drop);
    }
}

#[cfg_attr(target_os = "android", allow(dead_code))]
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
            .spawn(move || system::run(rx))?;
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
