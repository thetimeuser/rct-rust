<div align="center">

# RCT — Remote Control Terminal

**English** · [Русский](README.ru.md)

<br />

**Desktop SSH and SFTP client combining a terminal, file manager, code editor, media preview, and MCP connector in a single window.**

[![Release](https://img.shields.io/github/v/release/thetimeuser/rct-rust?style=flat-square&color=3b82f6)](https://github.com/thetimeuser/rct-rust/releases)
[![Build Release](https://img.shields.io/github/actions/workflow/status/thetimeuser/rct-rust/release.yml?style=flat-square&label=release)](https://github.com/thetimeuser/rct-rust/actions/workflows/release.yml)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20Linux%20%7C%20macOS-0078D6?style=flat-square)](https://github.com/thetimeuser/rct-rust/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-10b981?style=flat-square)](LICENSE)

<br />

<img src="assets/poster_english.jpeg" alt="RCT — Console and files in one window" width="100%" />

</div>

---

## Features

- **Server profiles** — store connection profiles locally, open multiple sessions in tabs, and locate profiles using search (`Ctrl+K`).
- **SSH console** — interactive terminal with scrollback, clipboard support, connection latency indicator, and font size adjustment (`[ − | 14.0 px | + ]`).
- **SFTP file manager** — combined navigation and address bar (`Ctrl+L` for manual entry), sorting, filtering, hidden files toggle, free disk space display, rename and delete operations, multi-selection (`Click`, `Ctrl+Click`, `Shift+Click`, `Ctrl+A`), and area selection by dragging.
- **Local file browser** — switch between the SSH console and **This Device** in the left panel to browse local drives and transfer files and folders in both directions via drag-and-drop or toolbar buttons.
- **Direct file download** — drag single or multiple files and folders from a remote server onto your computer.
- **Built-in text and code editor** — opens files in tabs alongside the console without blocking navigation, with syntax highlighting, find and replace (`Ctrl+F`), and saving (`Ctrl+S`).
- **Media preview** — play audio, watch video, and view images in tabs inside the file panel:
  - **Audio**: waveform seeking, cover art, metadata display, playback speed control, volume, and repeat.
  - **Video**: synchronized audio and video playback, seeking, volume, playback speed control, and stream details.
  - **Images**: zoom, pan, 90° rotation, transparency background, and image properties.
  - **Temporary cache**: opened files are reused while the application is running if unchanged and removed automatically on exit or next launch.
- **Archives** — create and download `.zip` and `.tar.gz` archives locally or on the server, and extract archives on the server.
- **MCP connector** — connect compatible AI assistants (Cursor, Claude Desktop, Windsurf, Antigravity) to your servers:
  - Separate access keys without sharing server passwords.
  - Configurable permissions per key: allowed servers, file read/write/delete, command execution, path restrictions, and expiration period.
  - Blocking of destructive commands and optional manual confirmation before execution.
  - List of active connections with disconnect controls, action log, and ready-to-use configuration snippets.
- **Interface, system tray, and updates** — **Light** and **Dark** themes, **English / Russian** language switch, font size control, optional loading blur and snowfall animation, system tray operation (right-click the tray icon to open or exit), and automatic updates via GitHub Releases.

<br />

<img src="assets/poster_media_preview_english.jpeg" alt="RCT — Built-in media preview" width="100%" />

---

## Download and Installation

Open **[Releases](https://github.com/thetimeuser/rct-rust/releases/latest)** and select your platform:

- **Windows (x86_64)**
  - **`rct_0.3.2_stable.exe`** — installer (adds Start Menu and Desktop shortcuts, registers in Installed Apps, supports updates and removal).
  - **`rct_0.3.2_portable.exe`** — portable executable requiring no installation.
- **Linux (x86_64)**
  - **`rct_0.3.2_linux_x86_64.tar.gz`** — archive containing the `rct_rust` executable.
- **macOS (Apple Silicon / Intel)**
  - **`rct_0.3.2_macos_arm64.tar.gz`** — for Apple Silicon (M1–M4).
  - **`rct_0.3.2_macos_x86_64.tar.gz`** — for Intel Mac.

> **macOS first launch:** builds are unsigned, so macOS Gatekeeper may block the first run. In the folder containing the extracted binary, run:
> ```bash
> xattr -cr ./rct_rust && chmod +x ./rct_rust && ./rct_rust
> ```

> **Platform availability:** SSH console, SFTP, editor, archives, and the MCP connector are available on Windows, Linux, and macOS. Media preview, desktop drag-and-drop, and in-app updates are currently available on Windows only.

Checksums for release files are published alongside each release.

---

## Build from Source

```bash
git clone https://github.com/thetimeuser/rct-rust.git
cd rct-rust
cargo build --release --locked --bin rct_rust
```

## Changelog

See [CHANGELOG.md](CHANGELOG.md) for the release history.

## License

Licensed under the [MIT License](LICENSE).
