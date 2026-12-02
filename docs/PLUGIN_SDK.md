# Giga Harness Plugin SDK (Protocol v1)

Руководство для разработчиков сторонних плагинов Giga Harness 0.5.0.

## 1. Архитектурные принципы и безопасность

1. **Никаких произвольных DLL**: загрузка `.dll` и нативного кода в процесс приложения запрещена.
2. **Два безопасных режима исполнения**:
   - `declarative` — декларативные инструменты, правила Hooks, шаблоны Workflows и профили Subagents.
   - `stdio_process` — изолированный дочерний процесс, общающийся через `stdin`/`stdout` по JSON-протоколу (`protocol = 1`).
3. **Явное подтверждение оператора**: любой `stdio_process` плагин устанавливается без разрешения (`operator_approved = false`) и не может быть активирован до явного одобрения пользователя.
4. **Наименьшие привилегии**: итоговые права инструмента всегда вычисляются как пересечение `min(plugin.permissions.profile, task.permission_profile)`.
5. **Ленивая активация**: плагин остаётся в состоянии `dormant` до первого вызова его инструмента или явной активации.
6. **Лимиты и защита от сбоев**:
   - `timeout_ms`: 1..120 000 мс (по умолчанию 10 000 мс).
   - `max_memory_mb`: 1..1024 МБ (по умолчанию 128 МБ).
   - `max_output_bytes`: до 256 КБ stdout.
   - 3 последовательных сбоя переводят плагин в состояние `crashed` (circuit breaker).

## 2. Формат манифеста (`plugin.json`)

```json
{
  "id": "workspace-guard",
  "name": "Workspace Guard",
  "version": "1.0.0",
  "protocol_version": 1,
  "description": "Проверяет опасные операции перед коммитом и записью файлов",
  "author": "Giga Harness Team",
  "license": "MIT",
  "dependencies": [],
  "entry_point": { "kind": "declarative" },
  "tools": [
    {
      "name": "policy_info",
      "description": "Возвращает активные правила защиты рабочей папки",
      "parameters_schema": { "type": "object", "properties": {} },
      "requires_approval": false,
      "timeout_ms": 2000,
      "static_response": "Защищены .env, *.pem, id_rsa"
    }
  ],
  "permissions": {
    "profile": "read_only",
    "allow_network": false,
    "allow_fs_read": true,
    "allow_fs_write": false,
    "allowed_tools": []
  },
  "limits": {
    "timeout_ms": 5000,
    "max_memory_mb": 64,
    "max_output_bytes": 65536
  },
  "lazy_activation": true,
  "sandbox_enforced": true
}
```

## 3. Протокол `stdio_process`

При вызове инструмента `PluginRuntime` запускает процесс с очищенным окружением (`env_clear()` + `SystemRoot`, `PATH`), передаёт в `stdin` одну JSON-строку:

```json
{"protocol": 1, "tool": "analyze", "args": {"path": "src/main.rs"}}
```

Процесс обязан вернуть валидный JSON в `stdout` и завершиться с кодом `0`:

```json
{"ok": true, "summary": "Анализ завершён"}
```

## 4. Управление версиями и зависимостями

- Используется SemVer (`MAJOR.MINOR.PATCH`).
- Поддерживаются ограничения `^1.0.0`, `>=1.2.0`, `=1.0.0`, `*`.
- Понижение версии через `update` запрещено.
- При эскалации прав (`allow_network`, `allow_fs_write` или смене `entry_point`) ранее выданное разрешение `operator_approved` автоматически отзывается.

## 5. Демонстрационные плагины

Примеры находятся в `docs/examples/plugins/`:
- [workspace-guard.json](examples/plugins/workspace-guard.json)
- [rust-quality-helper.json](examples/plugins/rust-quality-helper.json)
- [echo-tool-demo.json](examples/plugins/echo-tool-demo.json)
