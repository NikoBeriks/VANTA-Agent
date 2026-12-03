# HYDROGEN_PHASE5_STATE — Advanced Agent Infrastructure (0.5.0)

Актуальная интеграция 0.5.1 описана в [отчёте Phase 5](docs/PHASE5_ACCEPTANCE.md). Ниже сохранена история разработки Hydrogen на исходной ветке.


- **Ветка**: `feature/hydrogen-agent-infrastructure`
- **Изолированный worktree**: `Giga-Harness-hydrogen-phase5`
- **Базовый коммит**: `ce0b1cb` (коммиты Codex `4f61951`, `5952570`, `ce0b1cb` не изменялись; ветки `main` и `integration/phase-4` не затрагивались)
- **Статус**: Контрольные точки 5.1–5.6 реализованы и проверены с `Source::Mock` и Playwright. Слияние с `main` не выполнялось. Интеграция 1С, офисные и творческие модули не добавлялись.

## 1. Реализованные подсистемы

### 5.1 Plugin Runtime и Hooks Engine
- **Plugin Runtime** (`src-tauri/src/extensions/plugin_runtime.rs`):
  - Манифесты (`PluginRuntimeManifest`, `protocol_version = 1`), SemVer (`^`, `>=`, `=`, `*`), запрет понижения версии при `update`.
  - Граф зависимостей с топологической проверкой и обнаружением циклов.
  - Ленивая активация (`Dormant` → `Active` при первом вызове инструмента или явной активации).
  - Регистрация инструментов (`plugin.<id>.<tool>`) с пересечением прав `min(plugin_profile, task_profile)`.
  - Изоляция: разрешены только `declarative` и `stdio_process` (с явным `operator_approved = true`); загрузка произвольных `.dll` запрещена; при эскалации прав в `update` разрешение отзывается.
  - Лимиты времени (`timeout_ms`), памяти (`max_memory_mb`), вывода (`max_output_bytes`), circuit breaker (`MAX_CONSECUTIVE_CRASHES = 3`), SQLite-журнал `plugin_logs`, безопасное отключение и удаление.
  - Документация и примеры: [docs/PLUGIN_SDK.md](docs/PLUGIN_SDK.md) и `docs/examples/plugins/*.json`.
- **Hooks Engine** (`src-tauri/src/extensions/hooks_engine.rs`):
  - Поддержка всех 15 событий: `SessionStart`, `SessionEnd`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `ToolError`, `FileChanged`, `AgentStart`, `AgentStop`, `SubagentStart`, `SubagentStop`, `TaskCompleted`, `TaskFailed`, `BeforeCommit`, `AfterCommit`.
  - Приоритеты, фильтры (`tool_pattern`, `path_pattern`, `mode_filter`, `agent_role_filter`), условия (`HookCondition`), тайм-ауты, защита от рекурсии (`MAX_HOOK_DEPTH = 4`) и бесконечных циклов (`max_fires_per_run`), журнал `hook_logs`.
  - Возможность блокировки запрещённых действий до выполнения (`HookOutcome.blocked`); активные Hooks структурно не могут обходить подтверждения пользователя.

### 5.2 Workflow Engine
- **DAG Workflow Engine** (`src-tauri/src/extensions/workflow_engine.rs`):
  - Валидация DAG (алгоритм Кана), параллельное выполнение независимых шагов (`tokio::task::JoinSet`), условные переходы (`Always`, `OnSuccess`, `OnFailure`, `OutputContains`), повторы (`max_retries`), политики ошибок (`FailWorkflow`, `Continue`, `Fallback`).
  - Пауза, отмена, подтверждение шагов пользователем (`requires_approval`), токенный бюджет, контрольные точки в SQLite (`workflow_runs`, `workflow_logs`) и возобновление после перезапуска.
  - 8 готовых сценариев (`builtin_workflows()`): `feature-dev`, `bug-fix`, `website-build`, `security-audit`, `project-refactor`, `release-prep`, `test-fix`, `repo-research`.

### 5.3 Subagent Runtime
- **Subagent Runtime** (`src-tauri/src/extensions/subagent_runtime.rs`):
  - Выполнение в одном процессе (без запуска тяжёлых копий приложения), изолированный контекст `Run`, строгая проверка полномочий (`min_profile` + пересечение флагов `allow_checks`, `allow_commands`, `allow_git_write`).
  - 11 встроенных профилей (`builtin_profiles()`): `architect`, `senior_developer`, `frontend_developer`, `backend_developer`, `ui_ux_designer`, `qa_engineer`, `security_auditor`, `researcher`, `performance_engineer`, `reviewer`, `documentation_writer`.

### 5.4 Giga Orchestrator, Collaboration & API Budget
- **Giga Orchestrator** (`src-tauri/src/extensions/orchestrator.rs`):
  - Режимы: `SingleAgent` (без накладных расходов), `Supervisor`, `SequentialTeam`, `ParallelTeam` (только при `allow_parallel = true`), `DeveloperReviewer`.
  - Декомпозиция задач, передача промежуточных результатов между зависимыми узлами, переназначение при сбое, пауза/отмена/журналирование (`orchestrator_sessions`, `orchestrator_logs`).
- **Safe Collaboration** (`src-tauri/src/extensions/collaboration.rs`):
  - `ResourceLockManager` предотвращает одновременное изменение одного файла разными субагентами.
  - `detect_changeset_conflicts` выявляет пересечения изменённых файлов.
  - `IsolatedWorkspace` поддерживает временные изолированные копии и Git worktree с откатом.
- **API & Budget Manager** (`src-tauri/src/extensions/api_budget.rs`):
  - Общая очередь (`Semaphore`), ограничение параллельности (по умолчанию `1` — последовательный экономный режим), скользящее окно RPM, общий бюджет и бюджеты субагентов, экспоненциальный backoff с jitter для HTTP 429 без обхода лимитов AI Studio ротацией ключей.

### 5.5 Giga Orchestrator UI
- Отдельный модуль [src/orchestrator.ts](src/orchestrator.ts), кнопка `#orchestrator-btn` и диалог `#orchestrator-dialog` в [index.html](index.html), стили в [src/style.css](src/style.css).
- IPC-команды `orch_*` в [src-tauri/src/main.rs](src-tauri/src/main.rs) (ленивая инициализация оркестратора только при вызове команд).

### 5.6 Интеграционные испытания
- [src-tauri/tests/phase5_integration.rs](src-tauri/tests/phase5_integration.rs): сценарии **A** (Developer + Reviewer), **B** (команда сайта), **C** (исправление сложной ошибки), **D** (Workflow с прерыванием и возобновлением с контрольной точки), **E** (конфликт агентов за один файл), **F** (изоляция исчерпания бюджета субагента).
- [tests/ui/orchestrator.spec.ts](tests/ui/orchestrator.spec.ts): Playwright-тест диалога и вкладок оркестратора.
- **Важно**: автоматические тесты используют `Source::Mock` и не являются реальной приёмкой модели GigaChat.

## 2. Изменения общих контрактов

1. `src-tauri/src/agent.rs`: добавлен `#[derive(Debug)]` для `pub enum Mode`.
2. `src-tauri/src/extensions.rs`: подключены модули `api_budget`, `collaboration`, `hooks_engine`, `orchestrator`, `plugin_runtime`, `subagent_runtime`, `workflow_engine` и их `init_tables` в `init_store`.
3. `src-tauri/src/main.rs`: добавлены поля `orch_cancel`, `orch_instance` в `Session` и команды `orch_list_sessions`, `orch_get_session`, `orch_list_logs`, `orch_list_profiles`, `orch_list_workflows`, `orch_start_session`, `orch_pause_session`, `orch_cancel_session`.
4. `index.html`, `src/main.ts`, `src/style.css`: добавлен вызов `initOrchestratorUi()` и диалог `#orchestrator-dialog` без изменения существующих компонентов Codex.

## 3. Независимый аудит Phase 4 (Giga Extensions & Frost Edition)

1. **`src-tauri/src/extensions/skills.rs` (`import_skill_from_git`, строка 450)**:
   - Проверка `sub.contains("..") || Path::new(sub).is_absolute()` на Windows не отсекает root-relative пути вида `\foo` (`Path::new("\\foo").is_absolute() == false`, но `Path::has_root() == true` и `join` заменяет базовый путь). Рекомендуется добавить `|| Path::new(sub).has_root()`.
2. **`src-tauri/src/extensions/mcp_manager.rs` (`finish_oauth_pkce`, строки 669–715)**:
   - `reqwest::Client::builder()` создаётся без `.https_only(true)` и `.redirect(reqwest::redirect::Policy::none())` (в отличие от `provider.rs`).
   - Параметр `state` возвращается в UI, но не сверяется на стороне Rust при завершении PKCE.
   - Срок действия `oauth_expires_at` сохраняется, но при сборке транспорта в `build_runtime_mcp` истечение токена не проверяется.
3. **`src/theme.ts` и `src/frost.ts`**:
   - `frost.ts` подписывается на изменение `prefers-reduced-motion`, останавливая canvas-снегопад, но `theme.ts` не обновляет `document.documentElement.dataset.festive` при смене `prefers-reduced-motion` без перезагрузки страницы.
   - Сохранение темы в `localStorage` и санитизация значений работают корректно, контраст `Frost Edition` соблюдён.

## 4. Инструкция по интеграции для Codex

1. Проверить дифф ветки `feature/hydrogen-agent-infrastructure` относительно `ce0b1cb`.
2. При необходимости выборочно применить исправления по результатам аудита Phase 4.
3. Выполнить `cargo test --manifest-path src-tauri/Cargo.toml`, `npm run build` и `npm test`.

## 5. Результаты проверок (после финальной правки)

- `cargo test --manifest-path src-tauri/Cargo.toml`: **91 пройдено** (75 unit `lib` + 2 `main` + 6 `phase5_integration` + 8 `runtime`), 2 проигнорировано (интерактивный рабочий стол Windows / внешний Microsoft Learn HTTPS endpoint), 0 ошибок.
- `npm run build` (`tsc --noEmit && vite build`): успешно, бандл `dist/assets/index-DAHXk6Ts.js` — 85.25 КБ (27.79 КБ gzip).
- `npm test` (Playwright): **14 пройдено** (11 `workspace.spec.ts` + 2 `extensions-frost.spec.ts` + 1 `orchestrator.spec.ts`), 0 ошибок.
