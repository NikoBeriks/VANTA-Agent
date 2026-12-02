# HYDROGEN_STATE — Extensions, Skill Router, MCP Manager & Frost Edition

Состояние интеграционной ветки и результаты её проверок ведутся в [PROJECT_STATE.md](PROJECT_STATE.md). Ниже зафиксирован исходный состав ветки Hydrogen.

- **Ветка**: `feature/hydrogen-extensions` (изолированный Git worktree: `Giga-Harness-hydrogen-extensions`)
- **Базовый коммит**: `252c554` (`Record installed 0.2.1 checkpoint acceptance`)
- **Статус**: Готово к ревью и интеграции Codex. Слияние с `main` не выполнялось. Интеграция с 1С не добавлялась.

## 1. Реализованные подсистемы

### Giga Extensions (`src-tauri/src/extensions/skills.rs`)
- Поддержка открытого стандарта `SKILL.md` (парсер YAML frontmatter + Markdown).
- Обнаружение навыков как в профиле приложения (`<profile_dir>/extensions/skills/<id>/SKILL.md`), так и в активной рабочей папке (`.agents/skills`, `.codex/skills`, `.giga/skills`).
- Импорт из локальной папки (`ext_skill_import_folder`) с проверкой симлинков/junction, фильтрацией расширений и лимитами размера (до 32 файлов, 512 КБ).
- Импорт из проверенных HTTPS Git-репозиториев (`ext_skill_import_git`) с `core.symlinks=false`, `GIT_TERMINAL_PROMPT=0` и обязательным подтверждением пользователя.
- Ленивая загрузка: `ext_skills_list` читает только заголовок `SKILL.md` (до 8 КБ), полный текст загружается только по запросу (`ext_skill_detail`) или при маршрутизации.
- Включение/отключение, управление версиями, настройка прав (`read_only`, `workspace`, `extended`), проверка совместимости и удаление.

### Giga Skill Router (`src-tauri/src/extensions/router.rs`)
- Анализ текста задачи, ранжирование включённых навыков по имени, тегам и описанию.
- Поддержка ручного выбора (`manual_skills`) и исключения (`excluded_skills`), панель предпросмотра в композере (`#skill-router-btn`).
- Строгий лимит контекстного бюджета (до 4 навыков, до 10 000 байт суммарно, до 3 500 байт на навык).
- Предотвращение конфликтов инструкций (`conflicts_with` и дедупликация по имени).

### Каталог расширений (`src-tauri/src/extensions/catalog.rs`)
- Подготовлены проверяемые записи для 14 инструментов: `Superpowers`, `Context7`, `Graphify`, `Context Mode`, `cc-sdd`, `UI/UX Pro Max`, `Impeccable`, `Unslop`, `Playwright`, `Chrome DevTools`, `Microsoft Learn`, `GitHub`, `Blender MCP`, `Remotion Skills`.
- По умолчанию статус — `unverified`; совместимость подтверждается только после реальной проверки (`ext_catalog_verify`: наличие локальных зависимостей через `where.exe` или HTTPS HEAD). Неизвестный код автоматически не устанавливается и не запускается.
- Поддерживается расширение каталога через `<profile_dir>/extensions/catalog.json`.

### MCP Manager (`src-tauri/src/extensions/mcp_manager.rs`, `src-tauri/src/mcp.rs`)
- Управление локальными `stdio` и удалёнными `https` MCP-серверами (`ext_mcp_list`, `ext_mcp_save`, `ext_mcp_set_enabled`, `ext_mcp_set_tools`, `ext_mcp_remove`).
- Проверка подключения (`ext_mcp_test`) с реальным handshake `initialize` + `tools/list`, замером задержки и сохранением обнаруженных инструментов.
- Журнал ошибок и событий (`ext_mcp_logs`).
- Шифрование Bearer-токенов, пользовательских заголовков и OAuth-токенов через Windows DPAPI (`Store::protect_bytes` / `Store::unprotect_bytes`).
- Поддержка OAuth 2.0 Authorization Code + PKCE (`S256`) через `ext_mcp_oauth_start` и `ext_mcp_oauth_finish`.

### Контракты Plugins, Hooks, Workflows и Subagents (`src-tauri/src/extensions/contracts.rs`)
- Типизированные контракты `PluginManifest`, `HookSpec`, `WorkflowSpec`, `SubagentSpec` с валидацией политики песочницы и сохранением в SQLite (`extension_contracts`).
- Запрещено отключение песочницы плагина; hook типа `RunNamedCheck` обязан требовать явного подтверждения.

### Frost Edition (`src/theme.ts`, `src/frost.ts`, `src/style.css`, `index.html`)
- Новый пресет `Frost Edition` в системе персонализации (`#0c1320`, `#121c2e`, `#8cd3ff`, `#eaf2fb`, `#9fb4cc`, контраст > 4,5:1).
- Ледяные полупрозрачные панели (`backdrop-filter: blur(12px)`), мягкая голубая подсветка, новогодняя шапка (`.frost-hat`) поверх оригинального логотипа `/mark.svg`.
- Оптимизированный `<canvas id="frost-snow">` для плавного мелкого снегопада с паузой при скрытии окна.
- Настройка интенсивности снегопада (`snowIntensity`), переключатель `festiveEffects` и полная поддержка `prefers-reduced-motion`.

## 2. Изменения общих контрактов для интеграции Codex

1. `src-tauri/src/store.rs`:
   - В `Store::open` добавлен вызов `crate::extensions::init_store(&store)?;`.
   - Добавлены методы `Store::db_path`, `Store::protect_bytes`, `Store::unprotect_bytes`, `Store::connection` (`pub(crate)`).
2. `src-tauri/src/mcp.rs`:
   - `Transport::Http` получил опциональное поле `headers: BTreeMap<String, String>` (`#[serde(default, skip_deserializing)]`).
   - Добавлены `Mcp::from_runtime` и `Mcp::probe_transport` для MCP Manager. Обратная совместимость с `GIGA_HARNESS_MCP_CONFIG` сохранена.
3. `src-tauri/src/agent.rs` и `src-tauri/tests/runtime.rs`:
   - В `agent::Execution` добавлено поле `pub routed_skills_context: Option<String>` (по умолчанию `None`), которое добавляется к системному промпту в `execute` без изменения прав инструментов.
4. `src-tauri/src/main.rs`:
   - В `start_task` добавлен опциональный параметр `selected_skills: Option<Vec<String>>`.
   - При `allow_mcp = true` сначала используется `mcp_manager::build_runtime_mcp(&store)`, а при его отсутствии — `Mcp::from_environment(&settings.workspace)`.
   - Зарегистрированы IPC-команды `ext_*`.

## 3. Инструкция по интеграции для Codex

1. Проверить дифф в ветке `feature/hydrogen-extensions` относительно `main`.
2. При необходимости разрешить возможные пересечения в `src-tauri/src/main.rs`, `src-tauri/src/store.rs` и `src-tauri/tests/runtime.rs` (добавление `routed_skills_context: None` в `Execution`).
3. Выполнить `cargo test --manifest-path src-tauri/Cargo.toml` и `npm test`.

## 4. Результаты проверок

- `cargo test --manifest-path src-tauri/Cargo.toml`: 70 пройдено (60 unit `lib` + 2 `main` + 8 `runtime`), 2 проигнорировано (требуют интерактивный рабочий стол Windows / внешний Microsoft Learn HTTPS endpoint), 0 ошибок.
- `npm run build` (`tsc --noEmit && vite build`): успешно, бандл `dist/assets/index-*.js` — 79.49 КБ (26.10 КБ gzip).
- `npm test` (Playwright): 13 пройдено (11 базовых `tests/ui/workspace.spec.ts` + 2 новых `tests/ui/extensions-frost.spec.ts`).
