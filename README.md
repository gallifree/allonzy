# Allonzy

Allonzy is a *cross-platform* mouse and keyboard sharing software similar to universal-control on Apple devices.
It allows for using multiple PCs via a single set of mouse and keyboard.
This is also known as a Software KVM switch.

Allonzy is a fork of [Lan Mouse](https://github.com/feschber/lan-mouse) by [feschber](https://github.com/feschber) and contributors, licensed under [GPL-3.0-or-later](LICENSE).

Goal of this project is to be an open-source alternative to proprietary tools like [Synergy 2/3](https://symless.com/synergy), [Share Mouse](https://www.sharemouse.com/de/)
and other open source tools like [Deskflow](https://github.com/deskflow/deskflow) or [Input Leap](https://github.com/input-leap) (Synergy fork).

Focus lies on performance, ease of use and a maintainable implementation that can be expanded to support additional backends for e.g. Android, iOS, ... in the future.

***blazingly fast™*** because it's written in rust.

## Encryption

Allonzy encrypts all network traffic. These transports are tried in order, until one connects:

| Transport | Default port | Implementation |
|-----------|--------------|----------------|
| QUIC | `4243/udp` (configured port + 1) | [quinn](https://github.com/quinn-rs/quinn) |
| DTLS over UDP (the only one supported by older versions) | `4242/udp` | [WebRTC.rs](https://github.com/webrtc-rs/webrtc) |
| TLS 1.3 over TCP | `4242/tcp` | [rustls](https://github.com/rustls/rustls) |

There are currently no mitigations in place for timing side-channel attacks.

## OS Support

Most current desktop environments and operating systems are fully supported, this includes
- GNOME >= 45
- KDE Plasma >= 6.1
- Most wlroots based compositors, including Sway (>= 1.8), Hyprland and Wayfire
- Windows
- MacOS


### Caveats / Known Issues

> [!Important]
> - **X11** currently only has support for input emulation, i.e. can only be used on the receiving end.
>
> - **Sway / wlroots**: Wlroots based compositors without libei support on the receiving end currently do not handle modifier events on the client side.
> This results in CTRL / SHIFT / ALT / SUPER keys not working with a sending device that is NOT using the `layer-shell` backend
>
> - **niri**: On the receiving end, niri passes emulated keys straight to the focused application.
> Compositor shortcuts (e.g. SUPER or Print Screen bindings) can not be triggered from another device.
>
> - **Wayfire**: If you are using [Wayfire](https://github.com/WayfireWM/wayfire), make sure to use a recent version (must be newer than October 23rd) and **add `shortcuts-inhibit` to the list of plugins in your wayfire config!**
> Otherwise input capture will not work.
>
> - **Windows**: The mouse cursor will be invisible when sending input to a Windows system if
> there is no real mouse connected to the machine.

For more detailed information about os support see [Detailed OS Support](#detailed-os-support)

### Android

The app in [`android/`](android) lets another device control an Android phone or tablet (Android 13 or newer, arm64).
It is experimental, and can not control other devices or share the clipboard yet.
Each release has it as `allonzy-<version>.apk`.

<details>
    <summary>Build and set up</summary>

Needs the Android SDK and NDK, and the Rust target `aarch64-linux-android`.

```sh
cd android
./gradlew assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

The app has no root access, so it creates the virtual mouse and keyboard with adb's rights, which it gets from the
Wireless debugging of the device itself. The app explains how to set this up once. After a restart of the device,
Wireless debugging has to be turned on again to start it.

To get the mouse back, press the release bind.
</details>

### iOS

A proof of concept for an Android / iOS application by [rohitsangwan01](https://github.com/rohitsangwan01) can be found [here](https://github.com/rohitsangwan01/lan-mouse-mobile).
It can be used as a remote control for any device supported by Allonzy.

## Installation

<details>
    <summary>MacOS</summary>

- Build the app bundle (see [Dependencies & Compiling from Source](#dependencies--compiling-from-source))
- Remove the quarantine with `xattr -rd com.apple.quarantine "Allonzy.app"`
- Launch the app
- Grant accessibility permissions in System Preferences

</details>

<details>
    <summary>Manual Installation</summary>

First make sure to [install the necessary dependencies](#dependencies--compiling-from-source).

The `allonzy` binary is compiled from source (see below).

### Installing desktop file, app icon and firewall rules (optional)
```sh
# install allonzy (replace path/to/ with the correct path)
sudo cp path/to/allonzy /usr/local/bin/

# install app icon
sudo mkdir -p /usr/local/share/icons/hicolor/scalable/apps
sudo cp resources/mu.gallifree.Allonzy.svg /usr/local/share/icons/hicolor/scalable/apps

# install desktop entry
sudo mkdir -p /usr/local/share/applications
sudo cp mu.gallifree.Allonzy.desktop /usr/local/share/applications

# when using firewalld: install firewall rule
sudo cp firewall/allonzy.xml /etc/firewalld/services
# -> enable the service in firewalld settings
```

The `allonzy` binary can be easily compiled via cargo:

### Compiling and installing manually:
```sh
# compile in release mode
cargo build --release

# install allonzy
sudo cp target/release/allonzy /usr/local/bin/
```

### Compiling and installing via cargo:
```sh
# will end up in ~/.cargo/bin
cargo install --path .
```

### Conditional compilation
Support for other platforms is omitted automatically based on the active
rust toolchain.

Additionally, available backends and frontends can be configured manually via
[cargo features](https://doc.rust-lang.org/cargo/reference/features.html).

E.g. if only support for sway is needed, the following command produces
an executable with support for only the `layer-shell` capture backend
and `wlroots` emulation backend:
```sh
cargo build --no-default-features --features layer_shell_capture,wlroots_emulation
```
For a detailed list of available features, checkout the [Cargo.toml](./Cargo.toml)

### Frontends
| Feature | Command | Description |
|---------|---------|-------------|
| `egui`  | `allonzy egui` | Native window built with [egui](https://github.com/emilk/egui). Opens by default when running `allonzy`. |
| `tui`   | `allonzy tui`  | Terminal UI built with [ratatui](https://ratatui.rs), handy over SSH. Supports keyboard and mouse (hold Shift to select text in most terminals). Logging is off unless `ALLONZY_LOG_LEVEL` is set. |

Both start the daemon if it is not already running.
</details>



## Development

### Dependencies & Compiling from Source
<details>
    <summary>MacOS</summary>

```sh
# Install dependencies
brew install pkg-config imagemagick librsvg
cargo install cargo-bundle
# Create the macOS icon file
scripts/makeicns.sh
# Create the .app bundle
cargo bundle
# Copy all dynamic libraries into the bundle, and update the bundle to find them there
scripts/copy-macos-dylib.sh
```
</details>

<details>
    <summary>Ubuntu and derivatives</summary>

```sh
sudo apt install libx11-dev libxtst-dev
```
</details>

<details>
    <summary>Arch and derivatives</summary>

```sh
sudo pacman -S libx11 libxtst
```
</details>

<details>
    <summary>Fedora and derivatives</summary>

```sh
sudo dnf install libXtst-devel libX11-devel
```
</details>
<details>
    <summary>Windows</summary>

- Install [Rust](https://www.rust-lang.org/tools/install).
</details>

## Usage
<details>
    <summary>Graphical Frontend</summary>

By default the egui frontend will open when running `allonzy`.

To connect a device you want to control, simply click the `Add client` button and enter the hostname
of the device.

On the *remote* device, authorize your *local* device for incoming traffic using the `Authorize` button
in the "Access" tab.
The fingerprint for authorization can be found in the "Access" tab of your *local* device.
It is of the form "aa:bb:cc:..."

Authorized devices can be persisted using the configuration file (see [Configuration](#configuration)).

If the device still can not be entered, make sure your firewall allows the ports listed under [Encryption](#encryption).
</details>

<details>
    <summary>Command Line Interface</summary>

The cli interface can be accessed by passing `cli` as a commandline argument.
Use
```sh
allonzy cli help
```
 to list the available commands and
```sh
allonzy cli <cmd> help
```
for information on how to use a specific command.

</details>

<details>
    <summary>Daemon Mode</summary>

Allonzy can be launched in daemon mode to keep it running in the background (e.g. for use in a systemd-service).

To do so, use the `daemon` subcommand:

```sh
allonzy daemon
```
</details>

## Clipboard
Text and images (e.g. screenshots) are shared when the cursor moves from one device to another.

- Both devices must authorize *each other*, as clipboards may contain secrets like passwords.
- It requires a QUIC connection (see [Encryption](#encryption)).
- The limit is 32 MiB. Files are not supported.
- On Wayland, it requires a compositor with the data-control protocol or XWayland.

To disable it, use the switch in the "Access" tab or set `clipboard = false` in the configuration file.

## Touchpad gestures
Swipes with three or four fingers are sent to the device the cursor is on, which turns them into its own
action: switching workspaces (GNOME, KDE, niri), spaces (macOS) or desktops and apps (Windows).

- Swipes can be sent from Linux only, using the `layer-shell` backend.
- They trigger once per swipe, the screen does not follow the fingers.
- Compositors that handle these swipes themselves must leave them to Allonzy while it controls another device.
  For niri, this requires [a patch](build-aux/niri-forward-swipes.patch).

To disable it, use the switch in the "Access" tab or set `gestures = false` in the configuration file.

## Systemd Service

In order to start allonzy with a graphical session automatically,
the [systemd-service](service/allonzy.service) can be used:

Copy the file to `~/.config/systemd/user/` and enable the service:

```sh
cp service/allonzy.service ~/.config/systemd/user
systemctl --user daemon-reload
systemctl --user enable --now allonzy.service
```
> [!Important]
> Make sure to point `ExecStart=/usr/bin/allonzy daemon` to the actual `allonzy` binary (in case it is not under `/usr/bin`, e.g. when installed manually.


## Configuration
To automatically load clients on startup, the file `$XDG_CONFIG_HOME/allonzy/config.toml` is parsed.
`$XDG_CONFIG_HOME` defaults to `~/.config/`.

To create this file you can copy the following example config:

### Example config
> [!TIP]
> key symbols in the release bind are named according
> to their names in [crates/input-event/src/scancode.rs](crates/input-event/src/scancode.rs).
> This is bound to change

```toml
# example configuration

# configure release bind
release_bind = [ "KeyA", "KeyS", "KeyD", "KeyF" ]

# optional port (defaults to 4242)
port = 4242

# share the clipboard with authorized devices (defaults to true)
clipboard = true

# send touchpad gestures to other devices (defaults to true)
gestures = true

# list of authorized tls certificate fingerprints that
# are accepted for incoming traffic
[authorized_fingerprints]
"bc:05:ab:7a:a4:de:88:8c:2f:92:ac:bc:b8:49:b8:24:0d:44:b3:e6:a4:ef:d7:0b:6c:69:6d:77:53:0b:14:80" = "iridium"

# define a client on the right side with host name "iridium"
[[clients]]
# position (left | right | top | bottom)
position = "right"
# hostname
hostname = "iridium"
# activate this client immediately when allonzy is started
activate_on_startup = true
# optional list of (known) ip addresses
ips = ["192.168.178.156"]

# define a client on the left side with IP address 192.168.178.189
[[clients]]
position = "left"
# The hostname is optional: When no hostname is specified,
# at least one ip address needs to be specified.
hostname = "thorium"
# ips for ethernet and wifi
ips = ["192.168.178.189", "192.168.178.172"]
# optional port
port = 4242
```

Where `left` can be either `left`, `right`, `top` or `bottom`.

## Roadmap
- [x] Graphical frontend (egui)
- [x] respect xdg-config-home for config file location.
- [x] IP Address switching
- [x] Liveness tracking Automatically ungrab mouse when client unreachable
- [x] Liveness tracking: Automatically release keys, when server offline
- [x] MacOS KeyCode Translation
- [x] Libei Input Capture
- [x] MacOS Input Capture
- [x] Windows Input Capture
- [x] Encryption
- [ ] X11 Input Capture
- [ ] Latency measurement and visualization
- [ ] Bandwidth usage measurement and visualization
- [x] Clipboard support (text and images)


## Detailed OS Support

In order to use a device for sending events, an **input-capture** backend is required, while receiving events requires
a supported **input-emulation** *and* **input-capture** backend.

A suitable backend is chosen automatically based on the active desktop environment / compositor.

The following sections detail the emulation and capture backends provided by allonzy and their support in desktop environments / operating systems.

### Input Emulation Support

| Desktop / Backend         | wlroots                  | libei                    | remote-desktop portal    | windows                  |   macos                                | x11                |
|---------------------------|--------------------------|--------------------------|--------------------------|--------------------------|----------------------------------------|--------------------|
| Wayland (wlroots)         | :heavy_check_mark:       |                          |                          |                          |                                        |                    |
| Wayland (KDE)             |                          | :heavy_check_mark:       | :heavy_check_mark:       |                          |                                        |                    |
| Wayland (Gnome)           |                          | :heavy_check_mark:       | :heavy_check_mark:       |                          |                                        |                    |
| Windows                   |                          |                          |                          | :heavy_check_mark:       |                                        |                    |
| MacOS                     |                          |                          |                          |                          |   :heavy_check_mark:                   |                    |
| X11                       |                          |                          |                          |                          |                                        | :heavy_check_mark: |

- `wlroots`: This backend makes use of the [wlr-virtual-pointer-unstable-v1](https://wayland.app/protocols/wlr-virtual-pointer-unstable-v1) and [virtual-keyboard-unstable-v1](https://wayland.app/protocols/virtual-keyboard-unstable-v1) protocols and is supported by most wlroots based compositors.
- `libei`: This backend uses [libei](https://gitlab.freedesktop.org/libinput/libei) and is supported by GNOME >= 45 or KDE Plasma >= 6.1.
- `xdp`: This backend uses the [freedesktop remote-desktop-portal](https://flatpak.github.io/xdg-desktop-portal/#gdbus-org.freedesktop.portal.RemoteDesktop) and is supported on GNOME and Plasma.
- `x11`: Backend for X11 sessions.
- `windows`: Backend for Windows.
- `macos`: Backend for MacOS.



### Input Capture Support

| Desktop / Backend         | layer-shell              | libei                    | windows                  |   macos                                | x11 |
|---------------------------|--------------------------|--------------------------|--------------------------|----------------------------------------|-----|
| Wayland (wlroots)         | :heavy_check_mark:       |                          |                          |                                        |     |
| Wayland (KDE)             | :heavy_check_mark:       | :heavy_check_mark:       |                          |                                        |     |
| Wayland (Gnome)           |                          | :heavy_check_mark:       |                          |                                        |     |
| Windows                   |                          |                          | :heavy_check_mark:       |                                        |     |
| MacOS                     |                          |                          |                          |   :heavy_check_mark:                   |     |
| X11                       |                          |                          |                          |                                        | WIP |

- `layer-shell`: This backend creates a single pixel wide window on the edges of Displays to capture the cursor using the [layer-shell protocol](https://wayland.app/protocols/wlr-layer-shell-unstable-v1).
- `libei`: This backend uses [libei](https://gitlab.freedesktop.org/libinput/libei) and is supported by GNOME >= 45 or KDE Plasma >= 6.1.
- `windows`: Backend for input capture on Windows.
- `macos`: Backend for input capture on MacOS.
- `x11`: TODO (not yet supported)
