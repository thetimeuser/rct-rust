<div align="center">

# RCT — Remote Control Terminal

**English** · [Русский](README.ru.md)

<br />

**A fast, lightweight desktop SSH & SFTP client with a unified workspace: console, file manager, code editor, media preview, and an AI agent connector in one window.**

[![Release](https://img.shields.io/github/v/release/thetimeuser/rct-rust?style=flat-square&color=3b82f6)](https://github.com/thetimeuser/rct-rust/releases)
[![Build Release](https://img.shields.io/github/actions/workflow/status/thetimeuser/rct-rust/release.yml?style=flat-square&label=release)](https://github.com/thetimeuser/rct-rust/actions/workflows/release.yml)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20Linux%20%7C%20macOS-0078D6?style=flat-square)](https://github.com/thetimeuser/rct-rust/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-10b981?style=flat-square)](LICENSE)

<br />

<img src="assets/poster_english.jpeg" alt="RCT — Console and files in one window" width="100%" />

</div>

---

## What RCT lets you do

- **Saved server profiles** — store server logins and encrypted passwords locally, open multiple servers in tabs, and quickly find any profile with search (`Ctrl+K`).
- **Interactive SSH console** — full-color terminal with scrollback, clipboard support, live connection latency, and instant font size controls (`[ − | 14.0 px | + ]`).
- **SFTP file manager** — unified clickable path bar (`Ctrl+L` to type a path), sorting, filtering, hidden files toggle, free disk space indicator, folder navigation, rename/delete, multi-selection (`Click`, `Ctrl+Click`, `Shift+Click`, `Ctrl+A`), and drag-box (marquee) selection.
- **Local device file browser** — switch between the SSH console and **This Device** in the left pane to browse local drives and transfer files and folders both ways (drag-and-drop or one-click buttons).
- **Drag-and-drop to desktop** — drag single or multiple files and folders straight from a remote server onto your PC.
- **Built-in code & text editor** — opens files in tabs right beside the console without freezing the app, with syntax highlighting, find & replace (`Ctrl+F`), and quick save (`Ctrl+S`).
- **Media preview in tabs** — play audio, watch video, and inspect images directly inside the file pane without covering your terminal:
  - **Audio**: waveform scrubbing, album art, track tags & metadata, playback speed without pitch distortion, volume control, and loop.
  - **Video**: smooth playback with audio sync, timeline scrubbing, volume, speed without pitch shift, and stream details.
  - **Images**: mouse-wheel zoom, pan, 90° rotation, transparency grid, and resolution/format info.
  - **Smart temporary cache**: opened files stay cached while the app is running (re-opening the same unchanged file is instant) and are automatically wiped on exit or next startup.
- **Archives** — create and download `.zip` and `.tar.gz` archives locally or directly on the server, and extract archives on the server.
- **AI Agent Connector (MCP)** — let AI assistants (Cursor, Claude Desktop, Windsurf, Antigravity) work with your servers safely:
  - Encrypted access keys — your server passwords are never shared with AI models.
  - Fine-grained permissions per key: pick allowed servers, toggle read/write/delete/command execution, restrict allowed folders, and set key expiration.
  - Protection against dangerous commands and optional manual confirmation dialog before any command runs.
  - Live list of connected agents with one-click disconnect, full activity log, and ready-to-paste config snippets.
- **Light & Dark themes, tray & settings** — pick between **Light** and **Dark** themes with live preview cards, switch **English / Russian**, adjust font size, loading blur, and New Year snow, minimize to the system tray (right-click icon to open or exit), and update straight from GitHub Releases (portable version replaces itself seamlessly; installer updates only changed files).

<br />

<img src="assets/poster_media_preview_english.jpeg" alt="RCT — Built-in media preview" width="100%" />

---

## Download & Install

Go to **[Releases](https://github.com/thetimeuser/rct-rust/releases/latest)** and pick your platform:

- **Windows (x86_64)**
  - **`rct_0.3.0_stable.exe`** — Windows installer (adds Start Menu & Desktop shortcuts, appears in Installed Apps, supports automatic updates and uninstall).
  - **`rct_0.3.0_portable.exe`** — standalone portable app (no installation needed).
- **Linux (x86_64)**
  - **`rct_0.3.0_linux_x86_64.tar.gz`** — archive containing the `rct_rust` executable.
- **macOS (Apple Silicon / Intel)**
  - **`rct_0.3.0_macos_arm64.tar.gz`** — Apple Silicon (M1–M4).
  - **`rct_0.3.0_macos_x86_64.tar.gz`** — Intel Mac.

> **macOS first launch:** builds are unsigned, so macOS Gatekeeper may block the first run. In the folder with the extracted file, run:
> ```bash
> xattr -cr ./rct_rust && chmod +x ./rct_rust && ./rct_rust
> ```

> **Platform note:** SSH console, SFTP, code editor, archives, and the MCP connector work across Windows, Linux, and macOS. Built-in media preview, desktop drag-and-drop, and in-app auto-updates are currently Windows-only.

Checksums for all builds are listed in `SHA256SUMS.txt`.

---

## Build from source

```bash
git clone https://github.com/thetimeuser/rct-rust.git
cd rct-rust
cargo build --release --locked --bin rct_rust
```

## Changelog

See [CHANGELOG.md](CHANGELOG.md) for a concise list of what changed in each release.

## License

Licensed under the [MIT License](LICENSE).
