# Giga Harness · состояние проекта

## Реализовано

### В работе (гибкое управление лимитами и длительная автономность)
- `src-tauri/src/store.rs`: обновлены значения по умолчанию (`max_steps = 40`, `token_limit = 200_000`), в `Run` и `Run::view()` добавлены поля отслеживания шагов и лимитов (`steps_used`, `max_steps`, `steps_remaining`, `token_limit`, `stop_reason`, `allow_checks`, `allow_commands`, `allow_git_write`) с обратной совместимостью JSON.
- `src-tauri/src/workspace.rs`: расширен журнал изменений (`MAX_CHANGES = 256`, `MAX_JOURNAL = 8 MiB`), добавлен `restore_journal_resilient` для безопасного продолжения прерванной задачи.
- Следующие шаги в рамках текущей задачи: `LoopDetector`, предупреждения перед лимитом и сохранение прогресса в `agent.rs`, расширение лимитов при продолжении в `main.rs` и `giga-worker.rs`, настройка лимитов и кнопка «Продолжить выполнение» в интерфейсе (`index.html`, `src/main.ts`, `src/style.css`).

### Этап 0 (исправление запуска Windows EXE и видимости окна)
- Новый модуль диагностики запуска [startup.rs](src-tauri/src/startup.rs) + интеграция в [main.rs](src-tauri/src/main.rs):
  - Ранний `panic::set_hook` и запись всех ошибок запуска в `startup.log` внутри профиля (`%LOCALAPPDATA%\Giga Harness` или `GIGA_HARNESS_PROFILE`).
  - Нативные Windows `MessageBoxW` при фатальных ошибках инициализации (WebView2, SQLite, блокировка профиля), чтобы релизный `windows_subsystem = "windows"` больше не завершался молча с кодом `101` (отключаются через `GIGA_HARNESS_NO_DIALOG=1` для автотестов).
  - Межпроцессная метаинформация владельца `desktop.owner.json` (`pid`, `desktop`, `exe`, `workspace`, `hwnd`) и короткое ожидание гонки холодного старта (`1.6s`).
  - Повторный запуск на том же рабочем столе активирует существующее окно (`ShowWindow` + `SetForegroundWindow`) и завершается с кодом `0`.
  - Конфликт с фоновым экземпляром из другого рабочего стола (например, изолированный `exebox-*`) диагностируется явным диалогом с предложением завершить фоновый `giga-harness.exe` и открыть окно здесь.
  - Гарантированное отображение окна внутри рабочей области монитора (`MonitorFromRect` / `GetMonitorInfoW` / `SetWindowPos`, `unminimize`, `show`, `set_focus`) и очистка `desktop.owner.json` при `RunEvent::Exit`.
- Проверен реальный запуск `src-tauri\target\release\giga-harness.exe` на основном интерактивном рабочем столе `WinSta0\Default` (видимое окно `Rect=(78,78,1454,1017)`, повторный запуск активирует существующее окно `ExitCode=0`, межстоловая блокировка корректно определяется).

### Этап A (расширенное ядро Agent Loop и готовность к проверке GigaChat 4 708B)

- Windows x64 на Rust, Tauri 2 и WebView2. Русский интерфейс, пять тем, пользовательские цвета, локальные фоны, история и настройка панелей.
- Подключение AI Studio (`api.aistudio.giga.chat/v1`), Developers (`api.giga.chat/v1` + OAuth), а также `Custom` OpenAI-совместимого HTTPS-источника с fallback на пресеты при HTTP 404/405/501, определением возможностей моделей (`supports_tools`, `supports_vision`, `supports_reasoning`) и `model_catalog`.
- Расширенный Agent Loop (`src-tauri/src/agent.rs`):
  - Профили разрешений (`read_only`, `workspace`, `extended`, `trusted`) и интерактивное подтверждение опасных/записывающих действий (`giga:confirm` + `confirm_action` / `<dialog id="confirm-dialog">`).
  - Безопасный терминал (`src-tauri/src/terminal.rs`, PowerShell/CMD в Windows Job Objects, оценка рисков `assess_risk`, отмена дерева процессов, запись `commands_run`).
  - Git-чтение (`status`, `diff`, `log`, `branches`), Git-запись (`branch`, `commit`, `restore`) и структурированный пофайловый diff (`git_diff_files`).
  - Отслеживание шагов плана (`plan` tool -> `PlanStep`), сжатие старого контекста (`compact_context`) с оценкой токенов (`estimate_tokens`) и предпросмотр контекста (`context_preview`), персистентная память проекта в SQLite (`project_memory`, `get_memory`/`save_memory`), пользовательские инструкции, настраиваемые `max_steps` и `token_limit`.
- Интерфейс готов к живому тесту с настоящим ключом GigaChat 4 708B: в строке запуска агента доступны переключатели `Запуск проверок`, `Терминал`, `Git-запись`, в настройках — выбор `Профиль прав агента`, а при опасных или терминальных действиях открывается диалог подтверждения.

## Результаты последних проверок (текущая сборка)

- `npx tsc --noEmit` и `npm test` (`vite build` + Playwright): **6/6** UI-тестов прошли.
- `cargo clippy --locked --all-targets -- -D warnings`: прошёл без предупреждений и ошибок.
- `cargo test --locked`: **37** unit-тестов + **4** интеграционных (`tests/runtime.rs`) прошли; 1 интерактивный UIA-тест (`edits_and_invokes_controls_in_an_explicitly_selected_window`) пропущен как `#[ignore]` (требует обычного интерактивного рабочего стола Windows).
- Релизная сборка `giga-worker.exe` + `npm run tauri build -- --bundles nsis`: собрана без ошибок.
- `tools/worker-acceptance.mjs`: прошёл (`bad -> failed test -> good -> passed test`, IPC `submit, queue, status, cancel, result, EOF`).
- `tools/desktop-acceptance.mjs`: прошёл (`startup_ms: 6509`, `restart_ms: 748`), скриншоты в `docs/screenshots/` проверены визуально.
- **Ожидание живого теста:** после этапа A приложение подготовлено к ручному вводу API-ключа и реальной проверке **GigaChat 4 708B** через `C:\Users\Рахим\Desktop\Giga Harness\Portable\giga-harness.exe`.

## Готовые файлы на Рабочем столе

- Портативное приложение: `C:\Users\Рахим\Desktop\Giga Harness\Portable\giga-harness.exe` (16 740 352 байт)
- Worker: `C:\Users\Рахим\Desktop\Giga Harness\Portable\giga-worker.exe` (8 413 184 байт)
- Установщик NSIS: `C:\Users\Рахим\Desktop\Giga Harness\Giga Harness_0.1.0_x64-setup.exe` (6 572 057 байт)
- Архив и суммы: `Giga-Harness-Portable-x64.zip` (9 206 897 байт) и `SHA256SUMS.txt` в `C:\Users\Рахим\Desktop\Giga Harness\`

## Следующие этапы (после проверки GigaChat 4 708B)

1. Завершить мультимодальные вложения (`Run.images` + проверка `supports_vision` + UI предпросмотр) и доп. папки `extra_dirs` в `agent.rs` + интерактивный терминал/память/контекст/diff в панелях UI.
2. Этап B: полноценный Computer Use (мониторы, фокус, запуск программ, `SendInput` мышь/клавиатура, PNG-скриншоты, `Mode::Computer` в `agent.rs`) и встроенный Browser Use.
3. Этап C: гостевой MCP-клиент (stdio + HTTP/SSE), система Agent Skills (`SKILL.md` progressive disclosure) и расширение Worker/Codex-режима.
4. Этап D: полная полировка UI/UX (Impeccable / Unslop / UI-UX Pro Max), расширенный регресс, замер простоя (`< 150 MiB`, `~0% CPU`), `installer-acceptance.ps1 -Desktop` и финальный релиз.
