# Giga Worker через MCP

Адаптер `tools/worker-mcp.mjs` соединяет локальный MCP-клиент с `giga-worker.exe` по stdio. Для запуска нужны Node.js 22 или новее, EXE Worker и папка проекта. Адаптер поддерживает обмен `initialize` в протоколах MCP до редакции 2025-11-25 включительно. У клиента с новым stateless-протоколом должен быть включён переход на handshake-редакцию. [Спецификация MCP](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle)

## Подключение к Codex CLI

Запустите из папки исходников и подставьте путь к проекту. Вы можете указать абсолютный путь к адаптеру и EXE напрямую.

```powershell
$adapter = (Resolve-Path .\tools\worker-mcp.mjs).Path
$worker = (Resolve-Path .\src-tauri\target\release\giga-worker.exe).Path
codex mcp add giga-harness-worker -- node $adapter --worker $worker --workspace 'C:\Projects\Example'
```

Перезапустите сессию Codex, чтобы она перечитала инструменты. Worker использует подключение GigaChat, сохранённое через форму Giga Harness. Для проверки с тестовым провайдером добавьте `--mock` в конец команды. Для запуска тестовых программ выбранного проекта добавьте `--allow-checks` и передайте `allow_checks: true` в заявке. EXE запускается с правами текущего пользователя.

## Инструменты

| Инструмент | Вход | Результат |
| --- | --- | --- |
| `worker_submit` | `task`, необязательный `allow_checks` | UUID и начальный статус |
| `worker_status` | `id` | Текущий статус |
| `worker_result` | `id` | Отчёт, список файлов, вывод проверок и журнал |
| `worker_cancel` | `id` | Подтверждение отправки запроса отмены |

Используйте UUID из `worker_submit` в той же MCP-сессии. Подключение закреплено за абсолютными путями к EXE и папке, которые выбрал оператор при запуске. Выбрать другой проект можно при регистрации отдельного сервера. Завершение MCP-сессии закрывает stdin Worker и отменяет оставшиеся задания. Сохранённые результаты доступны по UUID через [CLI Worker](WORKER.md).

## Проверка

```powershell
node --test .\tools\worker-mcp.test.mjs
$env:GIGA_WORKER_EXE = (Resolve-Path .\src-tauri\target\release\giga-worker.exe).Path
node --test .\tools\worker-mcp.test.mjs
Remove-Item Env:GIGA_WORKER_EXE
```

Первый запуск проверяет протокол и изоляцию аргументов с дочерним процессом. Второй дополнительно поднимает собранный Windows Worker с отдельным профилем и тестовым проектом, проверяет правку файла, повтор теста и отмену.
