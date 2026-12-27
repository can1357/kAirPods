# kAirPods

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](https://www.gnu.org/licenses/gpl-3.0)
[![KDE Plasma 6](https://img.shields.io/badge/KDE%20Plasma-6-blue)](https://kde.org/plasma-desktop/)
[![CI](https://github.com/can1357/kAirPods/actions/workflows/ci.yml/badge.svg)](https://github.com/can1357/kAirPods/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Built%20with-Rust-orange.svg)](https://www.rust-lang.org/)

Native **AirPods®** integration for **KDE Plasma 6** powered by a modern, low-latency Rust backend.

<p align="center">
  <img src="screenshot.png" width="300" alt="kAirPods panel widget showing battery levels and controls"/>
</p>

---

## ✨ Features

- 🔋 **Real-time battery monitoring** for AirPods, AirPods Max, case, and individual earbuds
- 🔇 **Noise control** switching between ANC, Transparency, and Off modes
- 👂 **Ear detection** status and control
- 🎙️ [**HD microphone**](#hd-microphone-experimental) (optional) keeps A2DP playback active while recording on compatible AirPods
- ⏯️ **Auto play/pause** - Automatically pauses media when AirPods are removed and resumes when reinserted
- 🪫 **System battery reporting** - exports the AirPods level to BlueZ, so UPower and desktop battery indicators show it (disable with `export_bluez_battery = false` in `~/.config/kairpods/config.toml`)
- 🎨 **Native Plasma integration** with theme-aware panel widget
- 🌍 **Translated** into German, Spanish, French, Italian, Japanese, Dutch, Polish, Brazilian Portuguese, Russian, Turkish and Simplified Chinese
- ⚡ **Zero-lag Bluetooth L2CAP** communication for instant updates
- 🔧 **System-wide D-Bus service** architecture (no root required)

---

## 🚀 Quick Install

### One-liner install (recommended)

```bash
curl -fsSL https://raw.githubusercontent.com/can1357/kAirPods/master/scripts/get.sh | bash

# With options:
curl -fsSL https://raw.githubusercontent.com/can1357/kAirPods/master/scripts/get.sh | bash -s -- --verbose --debug
```

### Manual install

```bash
# Clone the repository
git clone https://github.com/can1357/kAirPods.git
cd kAirPods

# Run the automated installer
./scripts/install.sh
```

The installer will:

- ✅ Check all prerequisites and dependencies
- ✅ Add you to the `bluetooth` group (if it exists)
- ✅ Build the Rust service in release mode
- ✅ Install all components system-wide
- ✅ Start the service via systemd
- ✅ Guide you through adding the widget

---

## 📋 Prerequisites

| Component          | Minimum Version | Notes                                              |
| ------------------ | --------------- | -------------------------------------------------- |
| **KDE Plasma**     | 6.0             | Required for widget support                        |
| **Rust toolchain** | 1.88+           | [Install Rust](https://rustup.rs/)                 |
| **BlueZ**          | 5.50+           | Bluetooth stack (package: `bluez` or `bluez-libs`) |
| **Linux Kernel**   | 5.10+           | L2CAP socket support                               |
| **systemd**        | 247+            | User services support                              |
| **D-Bus**          | 1.12+           | IPC communication                                  |

### 📦 Development Packages

<details>
<summary><b>Debian/Ubuntu</b></summary>

```bash
sudo apt install build-essential pkg-config libdbus-1-dev libbluetooth-dev
```

</details>

<details>
<summary><b>Fedora</b></summary>

```bash
sudo dnf install gcc pkg-config dbus-devel bluez-libs-devel
```

</details>

<details>
<summary><b>Arch Linux</b></summary>

```bash
sudo pacman -S base-devel pkgconf dbus bluez-libs
```

</details>

---

## 🎯 Getting Started

### 1️⃣ **Pair Your AirPods**

First, pair your AirPods through KDE System Settings → Bluetooth

### 2️⃣ **Install kAirPods**

```bash
./scripts/install.sh
```

### 3️⃣ **Add the Widget**

- Right-click on your Plasma panel
- Select "Add Widgets"
- Search for "kAirPods"
- Drag to panel

### 4️⃣ **Enjoy!**

Click the widget to see battery levels and control your AirPods

The case battery appears alongside the earbuds when it is reported. If it is
missing, put at least one earbud in the case, open the lid, and wait for an
update. The case level may disappear again when neither earbud is in the case.

---

## HD microphone (experimental)

This optional service feature publishes a separate **AirPods name (HD)**
input in PipeWire. It uses the AirPods' AAC-ELD microphone stream over the
existing Bluetooth control connection. The service offers this experimental
input only for recognized AirPods Pro 2 and Pro 3 models. Firmware support
for the undocumented stream may vary. Playback uses the system's A2DP
codec, including SBC or AAC when available.

The default build and installer leave this feature out. To try it with an
existing installation, install the [build prerequisites](#-development-packages)
and the additional development libraries for PipeWire and FFmpeg. On Debian
or Ubuntu, use packages from the same suite as your installed audio stack.

```sh
sudo apt install libpipewire-0.3-dev libavcodec-dev libavutil-dev
cd service
cargo build --locked --release --features hd-mic
```

Set `hd_mic = true` at the top level of `~/.config/kairpods/config.toml`.
For a temporary test, stop the installed service, then run the new binary in
the foreground. Close other AirPods control daemons first.

```sh
systemctl --user stop kairpodsd.service
./target/release/kairpodsd
```

Select **High Fidelity Playback (A2DP)** and the input ending in **(HD)**
in Plasma's Sound settings. Choosing the ordinary Bluetooth microphone can
still switch to call audio. The HD input has low priority so you can choose
it explicitly. An active recorder or input level meter starts capture.
When the last recorder pauses or closes, the service discards audio
immediately and waits two seconds before sending the stop command.

Some AirPods play in only one ear after the HD mic stops. If the same
pair is playing over A2DP 800 ms after the stop, the service briefly
suspends and resumes that output. Expect a short gap (about 400 ms).
Reopening the mic during the wait cancels recovery. This workaround uses
`pactl` with JSON support (`pulseaudio-utils` on Debian) and follows
[LibrePods #888](https://github.com/librepods-org/librepods/pull/888).
Without `pactl` the mic still works, but recovery is skipped.

If the decoder receives no usable frames for three seconds, the service
restarts capture once. After another three seconds without frames it logs
a warning and removes the input until the AirPods reconnect. Check the
selected input again before resuming dictation.

To finish the test, press Ctrl+C, remove the setting and run
`systemctl --user start kairpodsd.service`. To test without hardware,
run `cargo test --locked --features hd-mic` and `tests/hd-mic.sh` from
`service/`. The latter uses a private server and needs `pipewire`,
`pw-link` and a C compiler.

Protocol credit goes to [LibrePods and LuanAdemi](https://github.com/librepods-org/librepods/pull/655).
The PipeWire and FFmpeg implementation and test fixture are adapted from
[EarPort](https://github.com/Anoryth/earport/tree/d77e0d30c9deeca5a3b8b6236416e5b4d680994e/daemon).

## 🛠️ Troubleshooting

<details>
<summary><b>Service won't start / No devices detected</b></summary>

1. **Check bluetooth group** (installer handles this automatically):

   ```bash
   groups | grep bluetooth
   ```

2. **Check service logs**:

   ```bash
   systemctl --user status kairpodsd
   journalctl --user -u kairpodsd -f
   ```

3. **Ensure AirPods are paired** via KDE Bluetooth settings first
</details>

<details>
<summary><b>Permission denied errors</b></summary>

- The installer automatically adds you to the bluetooth group
- If you still have issues, try: `sudo setcap 'cap_net_raw,cap_net_admin+eip' $(command -v kairpodsd)`
</details>

<details>
<summary><b>Widget not showing up</b></summary>

- Restart plasmashell: `systemctl --user restart plasma-plasmashell`
- Or simply log out and back in
</details>

<details>
<summary><b>Battery not showing / Debug logging</b></summary>

If your AirPods connect but battery information is missing, enable debug logging to help diagnose the issue:

#### Method 1: Running manually with debug output

1. **Stop the service**:
   ```bash
   systemctl --user stop kairpodsd.service
   ```

2. **Start in debug mode**:
   ```bash
   # Shows general debug info and all Bluetooth packets
   RUST_LOG=kairpodsd=debug,kairpodsd::bluetooth::l2cap=trace kairpodsd
   
   # Or use the full path if needed
   RUST_LOG=kairpodsd=debug,kairpodsd::bluetooth::l2cap=trace /usr/bin/kairpodsd
   ```

3. **Reproduce the issue**:
   - Put your AirPods in your ears (or just open the case)
   - Wait about 30 seconds for the handshake and first battery message
   - Copy the terminal output (you can redact MAC addresses like AA:BB:CC:DD:EE:FF)

#### Method 2: Using systemd with debug config

1. **Create config file**:
   ```bash
   mkdir -p ~/.config/kairpods
   echo 'log_filter = "debug"' > ~/.config/kairpods/config.toml
   ```

2. **Restart the service**:
   ```bash
   systemctl --user restart kairpodsd.service
   ```

3. **View logs**:
   ```bash
   journalctl --user -u kairpodsd.service -b --no-pager
   ```

The debug output will show:
- Connection handshake details
- All Bluetooth packet exchanges
- Battery update messages (or lack thereof)
- Any parsing errors or protocol issues

Common causes for missing battery info:
- BlueZ experimental features not enabled (installer handles this automatically)
- Enhanced Retransmission Mode (ERTM) disabled
- Outdated BlueZ version (need ≥ 5.50)
</details>

---

## 🏗️ Architecture

```
                             ┌─────────────────────────┐
                             │      Plasma Widget      │
                             │  (Kirigami / QML UI)    │
                             └───────────▲─────────────┘
                                         │  D-Bus IPC
                                         │
┌───────────────────────┐   manages   ┌──▼────────────────┐
│   plasmashell (GUI)   │◀────────────│   kairpodsd       │
│  + panel & widgets    │  systemd-u  │  (Rust service)   │
└───────────────────────┘             └──┬────────────────┘
                                         │  Bluetooth L2CAP
                                         │
                                   ┌─────▼───────┐
                                   │  AirPods    │
                                   └─────────────┘

```

- **Backend**: High-performance Rust service (`kairpodsd`) with direct L2CAP access
- **Frontend**: QML Plasmoid with Kirigami components
- **IPC**: D-Bus interface at `org.kairpods.manager`

---

## 🔌 D-Bus API

For developers and power users:

```bash
# List connected devices
busctl --user call org.kairpods /org/kairpods/manager \
    org.kairpods.manager GetDevices

# Control noise mode
busctl --user call org.kairpods /org/kairpods/manager \
    org.kairpods.manager SendCommand ssa{sv} "AA:BB:CC:DD:EE:FF" "set_noise_mode" 1 "value" s "anc"
```

<details>
<summary><b>Full API Reference</b></summary>

### Methods

- `GetDevices() → s` - Returns JSON array of all connected AirPods
- `GetDevice(address: s) → s` - Returns JSON state of specific device
- `SendCommand(address: s, action: s, params: a{sv}) → b` - Send commands
- `ConnectDevice(address: s) → b` - Connect to AirPods
- `DisconnectDevice(address: s) → b` - Disconnect from AirPods

### Signals

- `BatteryUpdated(address: s, battery: s)` - Battery level changes
- `NoiseControlChanged(address: s, mode: s)` - Noise control changes
- `DeviceConnected(address: s)` - Connection events
- `DeviceDisconnected(address: s)` - Disconnection events
</details>

---

## 🗑️ Uninstalling

```bash
./scripts/install.sh --uninstall
```

Or with curl:

```bash
curl -fsSL https://raw.githubusercontent.com/can1357/kAirPods/master/scripts/get.sh | bash -s -- --uninstall
```

---

## 📄 License

This project is licensed under the **GNU General Public License v3.0** or later.  
See the [LICENSE](LICENSE) file for details.

---

## 🤝 Contributing

Contributions are welcome! Please feel free to submit a Pull Request. Translators: see [Translating the widget](CONTRIBUTING.md#translating-the-widget).

For more details on manual installation, advanced configuration, or packaging for distributions, see [INSTALL.md](INSTALL.md).
