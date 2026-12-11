//! Mouse and keyboard access: starts the helper that creates the virtual
//! devices (`allonzy-android-helper`) as adb's user, through the Wireless
//! debugging of this device. It runs until the device restarts.

use crate::adb;
use allonzy_ipc::FrontendRequest;
use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    thread,
    time::Duration,
};

/// "<port> <token>" of the helper, read by `input-emulation`
pub const HELPER_FILE: &str = "helper";
/// written by Access.kt
const KEY_FILE: &str = "adb_key.pk8";
const PUBLIC_KEY_FILE: &str = "adb_key.pub";
/// exists once the app is paired
const PAIRED_FILE: &str = "adb_paired";

/// Android only installs executables that look like libraries.
const HELPER: &str = "liballonzy_helper.so";

static DIRS: OnceLock<Dirs> = OnceLock::new();
/// shown to the user
static MESSAGE: Mutex<String> = Mutex::new(String::new());

struct Dirs {
    files: PathBuf,
    libs: PathBuf,
}

pub fn init(files: &Path, libs: &Path) {
    DIRS.get_or_init(|| Dirs {
        files: files.into(),
        libs: libs.into(),
    });
}

fn dirs() -> Result<&'static Dirs, String> {
    DIRS.get().ok_or_else(|| "not initialized".into())
}

pub fn message() -> String {
    MESSAGE.lock().expect("lock").clone()
}

pub fn set_message(message: String) {
    *MESSAGE.lock().expect("lock") = message;
}

pub fn is_paired() -> bool {
    dirs().is_ok_and(|d| d.files.join(PAIRED_FILE).exists())
}

/// Pairs with "Pair device with pairing code" of Wireless debugging at `port`.
pub fn pair(port: u16, code: &str) -> Result<(), String> {
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err("the pairing code has 6 digits".into());
    }
    let files = &dirs()?.files;
    let public_key = fs::read_to_string(files.join(PUBLIC_KEY_FILE)).map_err(error)?;
    adb::pair(local(port), code, &key()?, public_key.trim())?;
    fs::write(files.join(PAIRED_FILE), "").map_err(error)
}

/// Starts the helper. `port` is the one of Wireless debugging.
pub fn start(port: u16) -> Result<(), String> {
    let dirs = dirs()?;
    stop_previous(&dirs.files.join(HELPER_FILE));

    let mut random = [0; 18];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut random)
        .map_err(|_| "no randomness")?;
    let token: String = random[..16].iter().map(|b| format!("{b:02x}")).collect();
    let helper_port = 20_000 + u16::from_ne_bytes([random[16], random[17]]) % 40_000;

    let line = start_line(&dirs.libs.join(HELPER), helper_port, &token)?;
    let output = adb::exec(local(port), &key()?, &line)?;
    if !output.is_empty() {
        log::warn!("helper: {}", String::from_utf8_lossy(&output));
    }
    if !(0..30).any(|_| {
        thread::sleep(Duration::from_millis(200));
        connect(helper_port, &token).is_ok()
    }) {
        return Err("mouse and keyboard access could not be started".into());
    }
    let path = dirs.files.join(HELPER_FILE);
    fs::write(path, format!("{helper_port} {token}")).map_err(error)?;

    // let the service use it
    let (_reader, mut writer) = allonzy_ipc::try_connect().map_err(error)?;
    writer
        .request(FrontendRequest::EnableEmulation)
        .map_err(error)
}

fn stop_previous(path: &Path) {
    let info = fs::read_to_string(path).unwrap_or_default();
    if let Some((port, token)) = info.split_once(' ')
        && let Ok(port) = port.parse()
        && let Ok(mut helper) = connect(port, token)
    {
        let _ = helper.write_all(&[0xff, 0]);
    }
}

fn connect(port: u16, token: &str) -> std::io::Result<TcpStream> {
    let timeout = Duration::from_secs(2);
    let mut helper = TcpStream::connect_timeout(&local(port), timeout)?;
    helper.set_read_timeout(Some(timeout))?;
    helper.write_all(token.as_bytes())?;
    helper.read_exact(&mut [0])?;
    Ok(helper)
}

/// `setsid` lets the helper outlive the connection to Wireless debugging.
fn start_line(helper: &Path, port: u16, token: &str) -> Result<String, String> {
    // goes through a shell
    let allowed = |b: u8| b.is_ascii_alphanumeric() || b"/._-=~+".contains(&b);
    let helper = helper
        .to_str()
        .filter(|h| h.starts_with("/data/app/") && h.bytes().all(allowed))
        .ok_or("the app is installed in an unexpected place")?;
    Ok(format!(
        "setsid {helper} {port} {token} </dev/null >/dev/null 2>&1 &"
    ))
}

fn local(port: u16) -> SocketAddr {
    ([127, 0, 0, 1], port).into()
}

fn key() -> Result<Vec<u8>, String> {
    fs::read(dirs()?.files.join(KEY_FILE)).map_err(error)
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}
