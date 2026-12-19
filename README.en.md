# my-kvm

[Español](README.md) · **English**

A minimal software KVM: share one computer's mouse and keyboard with another over the local
network. Move the cursor to the server's configured edge and control passes to the client; move
it back across the return edge and it returns. It also syncs the clipboard (text and images) and
sends files when you drag them onto the window.

Current version: **1.0.0** (see [CHANGELOG.md](CHANGELOG.md)).

- Light theme, UI in **English or Spanish** (follows the system language; can be changed).
- Automatic discovery of computers and pairing with a **six-digit code**.
- TLS 1.3 encryption with certificates on both sides and SHA-256 fingerprints.
- Lives in the **system tray**: closing the window only hides it.
- No terminal window on Windows and macOS; `.app` and `.dmg` for macOS.

> **For trusted local networks only.**

## Platforms

| Platform | Input capture and sending | Injection on the client | UI and tray |
|---|---|---|---|
| Windows | Yes | Yes | Yes |
| macOS | Yes (needs permissions) | Yes (needs permissions) | Yes |
| Linux | Not implemented | Not implemented | Window yes; tray no |

Windows and macOS have been tested by hand (server on Windows, client on macOS). On Linux only
the UI builds: server and client modes exit with an explanatory error.

## Building

Common requirement: [Rust](https://rustup.rs) (2021 edition or later).

```bash
cargo build --release
cargo test
cargo clippy --all-targets
```

The binary is `target/release/my-kvm` (`target\release\my-kvm.exe` on Windows).

### Windows

- Install Rust with `rustup` and the **Visual Studio Build Tools** ("Desktop development with
  C++" workload).
- The release `.exe` opens without a terminal and carries the app icon. Started from a terminal,
  messages show there; the debug build does open a terminal.
- To control windows of elevated apps (such as Task Manager), run `my-kvm` as administrator on
  both computers: Windows blocks simulated input into higher-privilege processes.

### macOS

```bash
xcode-select --install                    # once
./scripts/package-macos.sh                # for this Mac's architecture
./scripts/package-macos.sh --universal    # Intel + Apple Silicon
```

This produces `dist/my-kvm.app` and `dist/my-kvm-<version>.dmg`. The first time, open it with
right-click → **Open** (the signature is local) and grant **my-kvm** the permissions under
**System Settings → Privacy & Security**: **Accessibility** (inject events on the client) and
**Input Monitoring** (capture on the server). After a rebuild macOS may ask for Accessibility
again: remove my-kvm from that list and add it back.

### Linux (Debian / Ubuntu)

```bash
sudo apt install build-essential pkg-config cmake \
    libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev \
    libxrandr-dev libxi-dev libgl1-mesa-dev libasound2-dev
cargo build --release
```

## Usage

Run `my-kvm` with no arguments (double-click on Windows or macOS) or `my-kvm --gui`.

### Pairing two computers (first time)

1. On the computer with the physical mouse choose **Server** and press **Start**. It announces
   itself on the network.
2. On the other computer choose **Client**. **Computers on the network** lists the servers (press
   **Scan** to refresh). One click fills in the address and fingerprint; double-click connects. If
   it does not show up, use **+ Add IP manually**.
3. The client shows a **six-digit code** and the server shows a window with the same code. Check
   that they match and press **Accept**.
4. From now on the server shows as **Verified** and the client under **Paired computers**; nothing
   else needs approving. **Remove** revokes a computer.

If the codes differ, press **Reject**: someone is in the middle, or an unexpected computer is
connecting.

### Closing, tray and quitting

The window's "X" **does not quit the app**: it hides it in the system tray and the connection
stays up. Click the tray icon to show the window; to really quit use **Close** in the icon's menu.
(On Linux, with no tray, the "X" minimizes.)

### Settings (gear)

- **Language**: Automatic (system), Español or English.
- Clipboard only, notifications on connect and disconnect, start with the system, start minimized
  to the tray, and minimize to tray.
- The version is shown at the bottom of the settings window (`my-kvm --version` in a terminal).

### Application files

Located in `%APPDATA%\my-kvm\` (Windows), `~/Library/Application Support/my-kvm/` (macOS) or
`~/.config/my-kvm/` (Linux).

| File | Contents |
|---|---|
| `gui.toml` | Last UI settings (includes `language = "auto" \| "es" \| "en"`). |
| `cert.pem`, `key.pem` | The server identity. |
| `client_cert.pem`, `client_key.pem` | This computer's identity as a client. |
| `trusted_clients.toml`, `trusted_servers.toml` | Accepted computers, by fingerprint. |

### How pairing works

- Each computer has its own certificate; its SHA-256 fingerprint is its identity. The connection
  uses TLS 1.3 with a certificate on **both sides**.
- The server announces name, port and fingerprint over UDP (`24801`). That announcement is **not
  authenticated**, so the first connection requires the code, which each computer derives from
  both fingerprints: if someone is in the middle, the codes differ.
- A request with no answer expires after 60 seconds. If a computer changes certificate, it must be
  approved again.
- Firewall: the server needs inbound TCP `24800` and UDP `24801` (and TCP `24802` if it shares audio). Announcements are broadcast and
  usually do not cross routers or guest networks; there use **+ Add IP manually**.

### Clipboard and files

- **Text** (up to 1 MiB) and **images** (PNG, up to 8 MiB) sync automatically.
- **Files and folders** do not go through the clipboard (other programs, such as remote-desktop
  tools, leave temporary files there). With both computers connected, **drag them onto the
  window**: the other computer saves them to `Downloads/my-kvm` and notifies you. If the name
  exists, ` (1)` is appended. Limits: 1000 files, 2 GiB, 16 folder levels.
- **Clipboard only** keeps syncing without the cursor crossing over.

### Sharing audio

Audio travels over its **own channel** (TCP port `24802`), separate from mouse and keyboard, so a
file copy or a control hiccup never interrupts the music. It uses the same TLS and the same paired
fingerprints.

- Each computer picks a role: **Send audio from this machine** or **Receive audio on this
  machine** (Settings, or `--audio send|receive`). One sends and the other receives; each side
  chooses its own role, so audio can flow from server to client or the other way round.
- It captures whatever the system plays. On **Windows** nothing else is needed (WASAPI loopback). On
  **Linux** it uses the *monitor* of the default output of PulseAudio or PipeWire. On **macOS** the
  system cannot capture its own output without a driver: install one such as
  [BlackHole](https://existential.audio/blackhole/), create a multi-output device that includes it,
  and use `--audio-device "BlackHole 2ch"` on the sending computer.
- Audio is encoded with Opus at 128 kbit/s, stereo, 48 kHz, with a 60 ms receive buffer to absorb
  network variation, plus packet-loss concealment. Network and audio-device latency add on top.
- The **server** is always the one listening on the audio port, whichever way the audio flows, so
  its firewall must allow inbound TCP `24802`.
- The audio channel only accepts paired computers; on the command line, as with control, it accepts
  any client.

### Shortcuts

- **Ctrl + Alt + Shift + Esc**: emergency. Returns control to the server.
- **Ctrl + Alt + Shift + L**: locks the session on both computers.

### Command line

```bash
# Server (the client sits to its right)
my-kvm --mode server --bind 0.0.0.0:24800 --edge right
# Client (to the left of the server)
my-kvm --mode client --connect 192.168.1.10:24800 --edge left --fingerprint "AB:CD:EF:..."
```

The client retries every 2 seconds. The command line **accepts any client** (it has nowhere to
show the approval and does not announce the server): use the GUI to pair with a code.

| Option | Description |
|---|---|
| `--mode server\|client` | Role of this computer. |
| `--bind IP:PORT` / `--connect IP:PORT` | Server listen address / server the client connects to. |
| `--edge left\|right\|top\|bottom` | Edge that hands over control (server) or return edge (client). |
| `--fingerprint AB:CD:…` | Server fingerprint the client accepts. |
| `--cert` / `--key` | Server certificate and key (generated if missing). |
| `--insecure`, `--no-tls` | Testing and debugging only. |
| `--clipboard-only` | Clipboard only. |
| `--audio off\|send\|receive` | Share audio: send what this machine plays, or play what arrives. |
| `--audio-port PORT` | TCP port of the audio channel (default 24802). |
| `--audio-device NAME` | Input device to capture on macOS or Linux (e.g. BlackHole or a PulseAudio monitor). |
| `--config FILE` | Base TOML (see `config.example.toml`). |
| `--gui`, `--version` | Graphical interface; version. |

## Known limitations

- Only the primary monitor is used.
- The cursor does not reproduce the exact height at which it crossed the edge.
- On macOS the scroll direction sign is not verified.
- Large file transfers share a channel with mouse and keyboard and can delay them.
- Only one client at a time.
- Linux has no mouse or keyboard capture or injection; shared audio does work.
- Audio runs over TCP: on very lossy networks it can stutter briefly. A UDP channel with Opus would be
  the next step for unstable networks.
- The receiver's clock and the output device's clock are not synchronised: over long playback there
  can be an occasional sample slip. There is no adaptive drift control.
- Only one audio stream at a time; audio cannot flow in both directions simultaneously.

## License and credits

my-kvm is released under the **GNU General Public License v3.0 or later** (GPL-3.0-or-later); the
full text is in [LICENSE](LICENSE). Copyright (C) 2026 the my-kvm authors.

The design is inspired by [lan-mouse](https://github.com/feschber/lan-mouse) (GPL-3.0).
