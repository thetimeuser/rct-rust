# Changelog

## [0.2.0] - 2026-12-25

### English
- **AI Agent Connector (MCP)**: connect Cursor, Claude Desktop, Windsurf, and Antigravity to your servers without exposing passwords. Includes encrypted access keys, per-server and per-action permissions, folder restrictions, key expiration, dangerous-command blocking, optional manual command approval, live connected agents list with instant disconnect, activity log, and ready-to-paste config snippets.
- **Unified SFTP address bar**: clickable breadcrumbs and manual path input are merged into one bar (`Ctrl+L` or click the empty area to edit).
- **Cleaner layout**: profile search (`Ctrl+K`) and **+ New profile** moved into the Profiles screen so open server tabs get the full top bar width.
- **Simpler status bar**: now shows only live status, ping, transfer speed, active MCP port/agents, time, and font size (local data folder moved into Settings).
- **Localized console footer**: matches the selected UI language (English / Russian) with clean status and latency display.
- **Audio player cleanup**: removed the equalizer bar and its toolbar toggle.
- **MCP usability polish**: creating the first key starts the MCP server automatically, command exit codes are reported reliably, and UTF-8 text is preserved across all clients.

### Русский
- **Коннектор для ИИ-агентов (MCP)**: подключение Cursor, Claude Desktop, Windsurf и Antigravity к вашим серверам без передачи паролей. Есть зашифрованные ключи доступа, права на каждый сервер и действие, ограничение папок, срок действия ключей, блокировка опасных команд, подтверждение команд вручную, список подключённых агентов с мгновенным отключением, журнал действий и готовые конфиги.
- **Единая адресная строка в SFTP**: кликабельные крошки и поле ввода пути объединены в один блок (`Ctrl+L` или клик по пустой области строки для редактирования).
- **Чистая шапка вкладок**: поиск профилей (`Ctrl+K`) и кнопка **+ Новый профиль** перенесены в раздел «Профили», освободив место под открытые серверы.
- **Упрощённый статус-бар**: оставлена только живая информация (статус, пинг, скорость, статус MCP, время и размер шрифта); путь к папке данных перенесён в «Настройки».
- **Единый язык подвала консоли**: подпись и задержка теперь полностью соответствуют выбранному языку интерфейса (Русский / English).
- **Убран эквалайзер** из аудиоплеера вместе с кнопкой его переключения.
- **Удобство работы MCP**: при создании первого ключа сервер запускается автоматически, коды завершения команд возвращаются корректно, кириллица отображается без искажений.

## [0.1.2fix] - 2026-12-25
- Точная синхронизация звука и видео (убрано небольшое опережение).
- Изменение громкости больше не замедляет и не ускоряет видео.
- Изменение скорости видео и аудио больше не искажает голос и не вызывает рассинхрон.
- Скачанные для предпросмотра файлы сохраняются до закрытия программы и не скачиваются заново, если файл не изменился.
- Исправлено наслоение кнопок при сужении окна.
- Добавлены готовые сборки для Linux и macOS.

## [0.1.2] - 2026-12-25
- Встроенный предпросмотр аудио, видео и фото во вкладках рядом с консолью.
- Временные файлы предпросмотра автоматически удаляются при закрытии программы.
- Настройки приложения: смена языка (**Русский / English**), размер шрифта, проверка обновлений.
- Автоматическое обновление через GitHub.
- Отдельные сборки для Windows: установщик и переносимая версия.
- Обновлённый интерфейс и иконки.

## [0.1.1] - 2026-12-24
- Новый логотип и иконка приложения.
- Единый индикатор загрузки.
- Управление размером шрифта консоли перенесено в нижнюю панель.
- Поправлены отступы и рамки панелей.

## [0.1.0] - 2026-12-24
- Первый релиз: сохранённые профили серверов, интерактивная SSH-консоль, SFTP с множественным выбором и перетаскиванием файлов, архивы (`.zip` / `.tar.gz`), встроенный редактор кода во вкладках.
