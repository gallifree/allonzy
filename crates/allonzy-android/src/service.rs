//! The allonzy service, on a thread of the app.

use allonzy::{config::Config, logging, service::Service};
use std::{
    path::Path,
    sync::{Mutex, Once},
    thread,
};
use tokio::task::LocalSet;

/// why the service stopped
static ERROR: Mutex<Option<String>> = Mutex::new(None);

/// Must be called first, before there are other threads.
pub fn init(files: &Path) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: no other native code of the app is running yet
        unsafe {
            std::env::set_var("HOME", files);
            std::env::set_var("XDG_CONFIG_HOME", files);
            std::env::set_var("XDG_RUNTIME_DIR", files);
            std::env::set_var("ALLONZY_HELPER", files.join(crate::access::HELPER_FILE));
        }
        let level = log::LevelFilter::Info;
        let config = android_logger::Config::default()
            .with_max_level(level)
            .with_tag("Allonzy");
        logging::init_with(android_logger::AndroidLogger::new(config), level);
    });
}

pub fn start() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        thread::spawn(|| {
            let error = match run() {
                Ok(()) => "the service has stopped".into(),
                Err(e) => e.to_string(),
            };
            log::error!("{error}");
            *ERROR.lock().expect("lock") = Some(error);
        });
    });
}

pub fn error() -> Option<String> {
    ERROR.lock().expect("lock").clone()
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    let service = async {
        Service::new(Config::new()?).await?.run().await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    runtime.block_on(LocalSet::new().run_until(service))
}
