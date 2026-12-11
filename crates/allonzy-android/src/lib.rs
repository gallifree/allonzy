//! Android app: runs the service, and shows the egui frontend in a
//! GameActivity. The Java side is in `android/`.

// mouse and keyboard access needs adb's rights, which the app gets from the device itself
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod adb;

#[cfg(target_os = "android")]
mod access;
#[cfg(target_os = "android")]
mod bridge;
#[cfg(target_os = "android")]
mod main_loop;
#[cfg(target_os = "android")]
mod render;
#[cfg(target_os = "android")]
mod service;
#[cfg(target_os = "android")]
mod touch;
