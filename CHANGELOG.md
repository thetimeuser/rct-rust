# Changelog

## [0.3.3] - 2026-12-26

### English
- Fixed launch animations.

### Русский
- Исправление анимаций запуска.

## [0.3.2] - 2026-12-26

### English
- Bug fixes and stability improvements.

### Русский
- Исправление найденных ошибок и повышение стабильности.

## [0.3.1] - 2026-12-26

### English
- **Server identity verification**: first connection to a server prompts for host key confirmation; changed keys are rejected automatically before credentials are sent.
- **System tray improvements**: added minimize and restore animations, preserved maximized and windowed states on restore, faster application exit, single-instance window activation, and a Stop MCP action in the tray menu.
- **Snowfall animation update**: higher-detail snowfall and top edge decoration with hanging icicles that dim automatically behind modal dialogs.
- **Reliability and security improvements**: safer file downloads without overwriting existing files, unsaved-change confirmations before closing tabs or exiting, background loading for local folders, stricter MCP permission and session controls, and safer Windows uninstall behavior.
- **Interface wording**: refined application and installer texts to concise official descriptions.

### Русский
- **Проверка подлинности сервера**: при первом подключении запрашивается подтверждение ключа сервера; при изменении ключа соединение прерывается автоматически до отправки учётных данных.
- **Улучшения системного трея**: добавлены анимации сворачивания и разворачивания, сохранение оконного и полноэкранного режимов, быстрый выход из приложения, активация уже запущенного окна и пункт остановки MCP в меню трея.
- **Обновление анимации снега**: повышенная детализация снежинок и верхнего оформления с сосульками, корректное затемнение под диалоговыми окнами.
- **Надёжность и безопасность**: скачивание без перезаписи существующих файлов, предупреждения о несохранённых изменениях перед закрытием вкладок и выходом, фоновая загрузка локальных папок, усиленный контроль прав и сессий MCP, безопасное удаление в Windows.
- **Тексты интерфейса**: приведены к единому официальному стилю в приложении и установщике.

## [0.3.0] - 2026-12-26

### English
- **Light and Dark themes**: theme selection in Settings with preview cards. Text colors remain consistent regardless of the system theme.
- **Local file browser**: switch between the SSH console and **This Device** in the left panel to browse local drives and transfer files and folders in both directions via drag-and-drop or toolbar buttons.
- **Area selection**: hold the left mouse button and drag to select multiple files and folders (`Ctrl` adds to the current selection).
- **System tray operation**: closing the window hides RCT to the tray so active SSH and MCP sessions continue running; use the tray icon context menu to open or exit.
- **Updated Windows installer**: two-column layout, official RCT icon, language switch (`RU / EN`), available disk space display, and smooth step transitions.
- **Interface transitions and performance**: added transition animations between views and tabs and reduced background resource usage.
- **Snowfall animation**: updated optional snowfall effect along main panel edges (configurable in Settings).
- **MCP fixes**: resolved duplicate entries in the connected agents list.

### Русский
- **Светлая и тёмная темы**: выбор темы в «Настройках» с карточками предпросмотра. Цвет текста не зависит от системной темы.
- **Локальные файлы «Это устройство»**: раздел рядом с SSH-консолью с доступом к дискам, быстрым переходом к основным папкам и двусторонним переносом файлов и папок.
- **Выделение областью**: удержание левой кнопки мыши выделяет несколько файлов и папок одновременно (`Ctrl` добавляет к выбору).
- **Работа в системном трее**: закрытие окна сворачивает приложение в трей с сохранением активных SSH- и MCP-сессий; выход выполняется через контекстное меню иконки.
- **Обновлённый установщик Windows**: двухколоночное окно, официальная иконка RCT, переключатель языка (`RU / EN`), отображение свободного места на диске и плавные переходы между шагами.
- **Анимации переходов и производительность**: добавлены переходы между разделами и вкладками, снижена фоновая нагрузка.
- **Анимация снега**: обновлён опциональный эффект снега на панелях (отключается в «Настройках»).
- **Исправления MCP**: устранено дублирование записей в списке подключённых агентов.

## [0.2.0] - 2026-12-25

### English
- **MCP connector**: connect Cursor, Claude Desktop, Windsurf, and Antigravity to servers using separate access keys without sharing server passwords. Includes per-server and per-action permissions, directory restrictions, key expiration, destructive command blocking, optional manual confirmation, connected agents list with disconnect controls, action log, and configuration snippets.
- **Unified SFTP address bar**: combined clickable path segments and manual input (`Ctrl+L` or click the empty area to edit).
- **Header layout update**: profile search (`Ctrl+K`) and **+ New profile** moved to the Profiles screen so server tabs can use the full bar width.
- **Simplified status bar**: displays connection status, latency, transfer speed, active MCP status, time, and font size. Data directory path moved to Settings.
- **Consistent terminal footer language**: status and latency text follow the selected interface language (English / Russian).
- **Audio player update**: removed the equalizer and its toggle button.
- **MCP improvements**: creating the first key starts the MCP server automatically, and command exit codes are reported reliably.

### Русский
- **Коннектор MCP**: подключение Cursor, Claude Desktop, Windsurf и Antigravity к серверам по отдельным ключам доступа без передачи паролей. Предусмотрены права доступа для каждого сервера и действия, ограничение каталогов, срок действия ключей, блокировка опасных команд, опциональное ручное подтверждение, список подключённых агентов с отключением, журнал действий и готовые конфигурации.
- **Единая адресная строка в SFTP**: кликабельные элементы пути и ручной ввод объединены в одну строку (`Ctrl+L` или клик по пустой области для редактирования).
- **Обновлённая панель вкладок**: поиск профилей (`Ctrl+K`) и кнопка **+ Новый профиль** перенесены в раздел «Профили».
- **Упрощённая строка состояния**: отображаются статус, задержка, скорость передачи, состояние MCP, время и размер шрифта. Путь к каталогу данных перенесён в «Настройки».
- **Единый язык панели терминала**: подпись состояния и задержки соответствует выбранному языку интерфейса (Русский / English).
- **Аудиоплеер**: удалён эквалайзер и кнопка его переключения.
- **Улучшения MCP**: создание первого ключа запускает сервер автоматически, коды завершения команд возвращаются корректно.

## [0.1.2fix] - 2026-12-25
- Исправлена синхронизация звука и видео.
- Изменение громкости больше не влияет на скорость воспроизведения видео.
- Изменение скорости воспроизведения больше не искажает тон звука и не нарушает синхронизацию.
- Файлы предпросмотра сохраняются во время работы приложения и не загружаются повторно, если не изменялись.
- Исправлено наложение кнопок при уменьшении ширины окна.
- Добавлены сборки для Linux и macOS.

## [0.1.2] - 2026-12-25
- Встроенный предпросмотр аудио, видео и изображений во вкладках.
- Автоматическое удаление временных файлов предпросмотра при закрытии приложения.
- Настройки приложения: язык (**Русский / English**), размер шрифта, проверка обновлений.
- Автоматическое обновление через GitHub.
- Отдельные сборки для Windows: установщик и переносимая версия.
- Обновлённый интерфейс и иконки.

## [0.1.1] - 2026-12-24
- Новый логотип и иконка приложения.
- Единый индикатор загрузки.
- Управление размером шрифта консоли перенесено в нижнюю панель.
- Скорректированы отступы и границы панелей.

## [0.1.0] - 2026-12-24
- Первый релиз: профили серверов, интерактивная SSH-консоль, SFTP с множественным выбором и перетаскиванием файлов, архивы (`.zip` / `.tar.gz`), встроенный редактор кода во вкладках.
