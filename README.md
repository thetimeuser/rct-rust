<div align="center">

# RCT — Remote Control Terminal

**Кроссплатформенный SSH & SFTP клиент на чистом Rust с объединённым интерфейсом консоли, файлового менеджера, редактора кода и предпросмотра медиа.**

[![Release](https://img.shields.io/github/v/release/thetimeuser/rct-rust?style=flat-square&color=3b82f6)](https://github.com/thetimeuser/rct-rust/releases)
[![Build Release](https://img.shields.io/github/actions/workflow/status/thetimeuser/rct-rust/release.yml?style=flat-square&label=release)](https://github.com/thetimeuser/rct-rust/actions/workflows/release.yml)
[![Rust](https://img.shields.io/badge/Rust-Edition%202024-orange?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20Linux%20%7C%20macOS-0078D6?style=flat-square)](https://github.com/thetimeuser/rct-rust/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-10b981?style=flat-square)](LICENSE)

<br />
<br />

<img src="assets/poster.jpg" alt="RCT — Консоль и файлы в одном окне" width="100%" />

</div>

---

## Возможности

- **Зашифрованное хранилище профилей** — пароли шифруются **AES-256-GCM**, мастер-ключ защищается через **Windows DPAPI** (`%APPDATA%\RCT-Rust\profiles.json`).
- **Интерактивная SSH-консоль (VT100)** — PTY на базе `russh` + `vt100` с поддержкой цветов (16 / 256 / TrueColor), прокрутки, буфера обмена, живой задержки (`Latency: XX ms`) и быстрого изменения размера шрифта прямо в нижней панели (`[ − | 14.0 px | + ]`).
- **SFTP файловый менеджер** — хлебные крошки, сортировка, фильтр, скрытые файлы (`.*`), свободное место диска (`df -B1`), создание и переименование, рекурсивные операции, множественный выбор (`Click`, `Ctrl+Click`, `Shift+Click`, `Ctrl+A`, `Shift+↑/↓`).
- **Drag-and-Drop с сервера на ПК** — нативный Win32 OLE (`DoDragDrop` / `SHCreateDataObject`) для одного или нескольких файлов и папок.
- **Предпросмотр аудио / видео / картинок во вкладках** — открывается в правой панели SFTP и не перекрывает SSH-консоль:
  - **Аудио** (MP3, WAV, FLAC, OGG, OPUS, M4A, AAC, WMA): интерактивная волна, живой эквалайзер, обложка/винил, теги ID3 / Vorbis / INFO, скорость, громкость, loop.
  - **Видео** (MP4, MKV, MOV, AVI, WebM): воспроизведение на Windows Media Foundation, скраббер, управление звуком и полные метаданные потоков.
  - **Фото** (PNG, JPG, WebP, GIF, BMP, ICO, TIFF): декодирование через WIC, зум колесом мыши, панорамирование, поворот 90°, EXIF/PNG-метаданные.
  - Временные файлы скачиваются в `%TEMP%\rct_rust_preview` и автоматически удаляются при закрытии (а также при следующем запуске после аварийного завершения).
- **Встроенный редактор кода во вкладках** — неблокирующая потоковая загрузка, подсветка синтаксиса, поиск и замена (`Ctrl+F`), сохранение (`Ctrl+S`), CRLF/LF.
- **Pure-Rust архивация** — `.zip` и `.tar.gz` локально и на сервере + распаковка.
- **Настройки, языки и автообновление** — переключение **Русский / English**, проверка обновлений на GitHub, уведомление внизу и бесшовное обновление (`portable` заменяет `.exe`, `stable` обновляет только изменённые файлы).

<img src="assets/poster_media_preview.jpeg" alt="Предпросмотр медиа-файлов" width="100%" />

## Установка

### Готовые сборки

Перейдите в раздел **[Releases](https://github.com/thetimeuser/rct-rust/releases/latest)** и выберите свою платформу:

- **Windows (x86_64)**
  - **`rct_0.1.2fix_stable.exe`** — установщик: запись в реестре («Установленные приложения»), ярлыки в меню «Пуск» и на рабочем столе, дифференциальные автообновления.
  - **`rct_0.1.2fix_portable.exe`** — переносимая версия без установки.
- **Linux (x86_64)**
  - **`rct_0.1.2fix_linux_x86_64.tar.gz`** — архив с бинарником `rct_rust`.
- **macOS (Apple Silicon / Intel)**
  - **`rct_0.1.2fix_macos_arm64.tar.gz`** — сборка для Apple Silicon (M1–M4).
  - **`rct_0.1.2fix_macos_x86_64.tar.gz`** — сборка для Intel Mac.

> На Linux и macOS работают SSH-консоль, SFTP, редактор кода и архивы; нативный предпросмотр медиа (Media Foundation / WIC), OLE Drag-and-Drop и автообновление (WinHTTP) пока доступны только на Windows.

Контрольные суммы всех сборок доступны в `SHA256SUMS.txt`.

### Сборка из исходников

```powershell
git clone https://github.com/thetimeuser/rct-rust.git
cd rct-rust
cargo test --locked --all-targets
cargo build --release --locked --bin rct_rust
.\target\release\rct_rust.exe
```

## История изменений

Краткий список изменений — в [CHANGELOG.md](CHANGELOG.md), подробный журнал обновлений — в [docs/UPDATE_LOG.md](docs/UPDATE_LOG.md).

## Лицензия

Проект распространяется под лицензией [MIT](LICENSE).
