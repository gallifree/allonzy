//! What touchpad swipes do on this device. Most platforms can not emulate
//! gestures, so swipes trigger the shortcuts usually bound to them.

use input_event::{Direction, scancode::Linux as Key};

/// Keys to press for a swipe, if it has a meaning on this platform.
#[cfg(windows)]
pub(crate) fn keys(fingers: u8, direction: Direction) -> &'static [Key] {
    use Key::*;
    match (fingers, direction) {
        // task view, show desktop
        (_, Direction::Up) => &[KeyLeftMeta, KeyTab],
        (_, Direction::Down) => &[KeyLeftMeta, KeyD],
        // switch between apps
        (3, Direction::Left) => &[KeyLeftAlt, KeyTab],
        (3, Direction::Right) => &[KeyLeftAlt, KeyLeftShift, KeyTab],
        // next / previous desktop
        (_, Direction::Left) => &[KeyLeftCtrl, KeyLeftMeta, KeyRight],
        (_, Direction::Right) => &[KeyLeftCtrl, KeyLeftMeta, KeyLeft],
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn keys(_fingers: u8, direction: Direction) -> &'static [Key] {
    use Key::*;
    match direction {
        // mission control, app exposé
        Direction::Up => &[KeyLeftCtrl, KeyUp],
        Direction::Down => &[KeyLeftCtrl, KeyDown],
        // next / previous space
        Direction::Left => &[KeyLeftCtrl, KeyRight],
        Direction::Right => &[KeyLeftCtrl, KeyLeft],
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn keys(_fingers: u8, direction: Direction) -> &'static [Key] {
    use Key::*;
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    match (desktop.contains("KDE"), direction) {
        (true, Direction::Left) => &[KeyLeftCtrl, KeyLeftMeta, KeyRight],
        (true, Direction::Right) => &[KeyLeftCtrl, KeyLeftMeta, KeyLeft],
        (true, Direction::Up | Direction::Down) => &[KeyLeftMeta, KeyW],
        _ if !desktop.contains("GNOME") => {
            log::warn!("touchpad swipes are not supported on this desktop: {desktop:?}");
            &[]
        }
        (_, Direction::Left) => &[KeyLeftCtrl, KeyLeftAlt, KeyRight],
        (_, Direction::Right) => &[KeyLeftCtrl, KeyLeftAlt, KeyLeft],
        (_, Direction::Up | Direction::Down) => &[KeyLeftMeta],
    }
}

/// niri ignores shortcuts from virtual keyboards, so it is controlled
/// directly. Returns false if this is not a niri session.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn run_niri_action(fingers: u8, direction: Direction) -> bool {
    if std::env::var_os("NIRI_SOCKET").is_none() {
        return false;
    }
    // same as the gestures of niri with natural scrolling
    let action = match (fingers, direction) {
        (3, Direction::Up) => "focus-workspace-down",
        (3, Direction::Down) => "focus-workspace-up",
        (3, Direction::Left) => "focus-column-right",
        (3, Direction::Right) => "focus-column-left",
        (_, Direction::Up) => "open-overview",
        (_, Direction::Down) => "close-overview",
        _ => return true,
    };
    let spawned = tokio::process::Command::new("niri")
        .args(["msg", "action", action])
        .spawn();
    if let Err(e) = spawned {
        log::warn!("could not run niri msg action {action}: {e}");
    }
    true
}
