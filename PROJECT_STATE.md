# Giga Harness · состояние проекта

## Реализовано (базовая стабилизированная версия)

- Windows x64 на Rust, Tauri 2 и WebView2. Русский интерфейс, пять тем, пользовательские цвета, локальные фоны, история и настройка панелей.
- AI Studio и Developers с каталогом моделей, SSE, OAuth и DPAPI. Локальный mock. В агентных задачах Studio GigaChat 4 использует нативные вызовы инструментов (`giga_action`). Для остальных моделей предусмотрен проверяемый JSON-контракт.
- Агентный цикл с чтением и правками файлов, поиском, Git `status/diff/log`, откатом, продолжением и отменой. Запуск проверок (`python_test`, `cargo_test`, `npm_test`) требует отдельного разрешения.
- Windows UI Automation для явно выбранного окна. Worker CLI (`run`, `serve`, `status`, `result`), очередь, JSON Lines и внешний MCP-адаптер (`tools/worker-mcp.mjs`). Локальный Browser Use как отдельная CLI-утилита (`tools/browser-test.mjs`).

## Проверки и исправления

- **Причина прошлых ошибок интеграционного тестирования:**
  1. В `src-tauri/tests/runtime.rs` ранний запуск передавал `current_exe()` вместо `env!("CARGO_BIN_EXE_giga-worker")` для `--giga-check-helper`, из-за чего тестовый раннер завершался с кодом 101 (`Unrecognized option: 'giga-check-helper'`). Исправлено передачей бинарника `giga-worker`.
  2. В `src-tauri/src/provider/tests.rs` тест `joins_studio_native_action_fragments_and_rejects_multiple_actions` изначально падал до добавления поля `native_call` в `provider::Reply`. Реализовано и проверено.
  3. Скрипт `tools/installer-acceptance.ps1` не парсился в Windows PowerShell 5.1 из-за отсутствия UTF-8 BOM. Исправлено добавлением UTF-8 BOM.
  4. Скрипт `tools/idle-measure.ps1` запрашивал все процессы через `Win32_PerfFormattedData_PerfProc_Process` без фильтра (~23.6с на снимок). Оптимизировано фильтром по `IDProcess` (~0.6с).
- **Текущие результаты проверок:**
  - `cargo test --locked`: 24 unit-теста + 4 интеграционных (`tests/runtime.rs`) прошли; 1 интерактивный UIA-тест помечен `#[ignore]` (в изолированном sandbox desktop `EnumWindows` возвращает `FALSE` — требует обычного интерактивного рабочего стола Windows).
  - `cargo test --locked --no-default-features --lib`: 24 прошли.
  - `npm test` (`tsc && vite build && playwright test`): 6/6 UI-тестов прошли.
  - `node --test tools/browser-test.test.mjs tools/worker-mcp.test.mjs` с `GIGA_WORKER_EXE`: 6/6 прошли.
  - `tools/worker-acceptance.mjs` и `tools/desktop-acceptance.mjs`: прошли (`startup_ms: 1381`, `restart_ms: 820` в установленной версии).
  - `tools/installer-acceptance.ps1 -Desktop`: прошёл полный цикл установки, проверки Worker + Desktop и удаления.
  - `tools/idle-measure.ps1` (15.54с): 0% CPU в простое, 7 процессов (`giga-harness` + 6 `msedgewebview2`), `private_working_set_mib: 81.68` MiB.
- **Открытый пункт приёмки:** действующий ключ GigaChat не вводился; живая генерация с реальным ключом требует ручной проверки через форму приложения.

## Готовые файлы

- Установщик: `C:\Users\Рахим\Desktop\Giga Harness\Giga Harness_0.1.0_x64-setup.exe` (6.12 MiB, без цифровой подписи).
- Портативное приложение: `C:\Users\Рахим\Desktop\Giga Harness\Portable\giga-harness.exe`.
- Worker: `C:\Users\Рахим\Desktop\Giga Harness\Portable\giga-worker.exe`.
- Архив и суммы: `Giga-Harness-Portable-x64.zip` и `SHA256SUMS.txt` в той же папке.

## Следующие этапы (в работе по ТЗ)

1. Расширенный Agent Loop: разрешения (`Read Only`, `Workspace`, `Extended`, `Trusted`) с подтверждением опасных действий, полноценный терминал с Job Objects, Git-операции записи и визуальный diff, сжатие контекста, предпросмотр контекста, проектная память и вложения изображений.
2. Полноценный Computer Use (мониторы, фокус окон, запуск программ, мышь/клавиатура `SendInput`, скриншоты, интеграция в Agent Loop) и встроенный Browser Use.
3. Гостевой MCP-клиент (stdio + HTTP/SSE), система Agent Skills (`SKILL.md` с progressive disclosure) и расширение Worker/Codex-режима.
4. UI/UX полировка всех новых панелей (правая панель: План, Файлы, Изменения, Инструменты, Контекст, Модель; нижняя панель: Терминал, Журнал, Ошибки, Тесты; строка состояния; левая панель с проектами), комплексное тестирование и финальная сборка.
