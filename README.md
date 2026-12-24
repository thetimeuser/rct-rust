<div align="center">

# RCT — Remote Control Terminal

**Нативный Windows SSH & SFTP клиент на чистом Rust с объединённым интерфейсом консоли, файлового менеджера и встроенного редактора кода.**

[![Release](https://img.shields.io/github/v/release/japansensei/rct-rust?style=flat-square&color=3b82f6)](https://github.com/japansensei/rct-rust/releases)
[![Build Release](https://img.shields.io/github/actions/workflow/status/japansensei/rct-rust/release.yml?style=flat-square&label=release)](https://github.com/japansensei/rct-rust/actions/workflows/release.yml)
[![Rust](https://img.shields.io/badge/Rust-Edition%202024-orange?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%20x86__64-0078D6?style=flat-square&logo=windows)](https://github.com/japansensei/rct-rust/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-10b981?style=flat-square)](LICENSE)

</div>

---

## Возможности

- **Зашифрованное хранилище профилей** — сохранение названия, хоста/IP, порта, логина и пароля локально в `%APPDATA%\RCT-Rust\profiles.json`. Пароли шифруются **AES-256-GCM**, а мастер-ключ защищается через **Windows DPAPI**.
- **Интерактивная SSH-консоль (VT100)** — полноценный PTY на базе `russh` + `vt100` с поддержкой цветов (16 / 256 / TrueColor), прокрутки, буфера обмена (`Вставить` / `Копировать`), очистки, настройки размера шрифта и живого отображения задержки (`Latency: XX ms`).
- **SFTP файловый менеджер** — древовидная навигация с хлебными крошками, сортировкой, фильтром по имени, переключателем скрытых файлов (`.*`), отображением свободного места на диске (`df -B1`), созданием и переименованием файлов/папок, рекурсивным скачиванием/загрузкой и удалением.
- **Множественный выбор** — поддержка `Click`, `Ctrl+Click`, `Shift+Click`, `Ctrl+A` и `Shift+↑/↓` (правый клик сохраняет текущее выделение). Групповые операции работают сразу на весь выбранный набор: скачивание, удаление, архивация, открытие в редакторе и перетаскивание.
- **Drag-and-Drop с сервера на ПК** — нативный Win32 OLE (`DoDragDrop` / `SHCreateDataObject`): перетаскивайте один или сразу несколько файлов/папок из SFTP прямо на рабочий стол или в окно Проводника Windows.
- **Встроенный редактор кода во вкладках** — открывается в правой панели SFTP и **не перекрывает SSH-консоль**. Неблокирующая потоковая загрузка с отображением прогресса, подсветка синтаксиса (Rust, Python, Shell, JSON, TOML/INI, YAML, JS/TS, HTML/XML, CSS, SQL, Markdown), поиск и замена (`Ctrl+F`), сохранение (`Ctrl+S`), переключение CRLF/LF.
- **Архивация без внешних утилит** — pure-Rust создание `.zip` и `.tar.gz` при скачивании на ПК, а также серверная архивация и распаковка в текущей директории.
- **Настраиваемые анимации загрузки с эффектом блюра** — два стиля индикатора для переключения папок SFTP и загрузки файлов в редакторе (`Круг загрузки` и `Полоска загрузки`) с опциональным размытием фона. Настройки сохраняются в `%APPDATA%\RCT-Rust\settings.json`.
- **Современный безрамочный интерфейс** — тёмная тема на `eframe` / `egui`, кастомная двухуровневая шапка с вкладками сессий, изменением размера за 8 границ и глобальной статусной строкой со скоростью передачи.

## Горячие клавиши

| Контекст | Комбинация | Действие |
|---|---|---|
| SFTP | `Click` / `Ctrl+Click` / `Shift+Click` | Выбор одного / нескольких файлов или диапазона |
| SFTP | `Ctrl+A` | Выделить все видимые элементы |
| SFTP | `Shift+↑` / `Shift+↓` | Расширить выделение с клавиатуры |
| SFTP | `Enter` / двойной клик | Открыть папку или текстовый файл во вкладке редактора |
| SFTP | `F2` | Переименовать выбранный элемент |
| SFTP | `Delete` | Удалить выбранные элементы |
| Редактор | `Ctrl+S` | Сохранить файл на сервер |
| Редактор | `Ctrl+F` | Поиск / замена в файле |
| SSH-консоль | `Ctrl+V` | Вставить текст из буфера обмена |
| SSH-консоль | `Ctrl+Shift+C` | Скопировать содержимое видимого экрана |

## Установка

### Готовый бинарник (Windows x86_64)

1. Перейдите в раздел **[Releases](https://github.com/japansensei/rct-rust/releases/latest)**.
2. Скачайте `rct_rust-v0.1.0-windows-x86_64.exe` и при желании проверьте контрольную сумму по `SHA256SUMS.txt`.
3. Запустите файл — установка не требуется.

### Сборка из исходников

Требуется установленный toolchain Rust (edition 2024) и Windows SDK / MSVC Build Tools.

```powershell
git clone https://github.com/japansensei/rct-rust.git
cd rct-rust
cargo test --locked
cargo build --release --locked
.\target\release\rct_rust.exe
```

> В проекте используется криптографический бэкенд `ring` (через `russh`), поэтому NASM не требуется.

## Структура проекта

```text
src/
├── main.rs         # Точка входа eframe, параметры безрамочного окна
├── app.rs          # Оболочка приложения, вкладки сессий, модальные окна, статус-бар
├── theme.rs        # Тёмная палитра и стили элементов управления
├── settings.rs     # Загрузка/сохранение настроек (settings.json)
├── loader_ui.rs    # Анимации загрузки (Круг / Полоска), блюр и векторные иконки
├── crypto.rs       # AES-256-GCM шифрование и интеграция с Windows DPAPI
├── profiles.rs     # Зашифрованное хранилище профилей серверов
├── ssh.rs          # Асинхронный backend russh + russh-sftp, RTT ping, df, стриминг
├── terminal_ui.rs  # VT100-рендерер, управление фокусом и вводом
├── sftp_ui.rs      # Файловый менеджер, мультивыбор, контекстные меню, модалки
├── editor_ui.rs    # Вкладки редактора кода, подсветка синтаксиса, поиск/замена
├── archive.rs      # Pure-Rust генераторы .zip и .tar.gz
└── win_drag.rs     # Нативный Win32 OLE outbound drag-and-drop
```

## Лицензия

Проект распространяется под лицензией [MIT](LICENSE).
