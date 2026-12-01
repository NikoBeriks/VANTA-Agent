# Подключение инструментов MCP

Giga Harness может обнаруживать разрешённые инструменты локальных серверов через stdio и публичных серверов через Streamable HTTPS. Worker также доступен MCP-клиентам через отдельный адаптер. [Worker как MCP-сервер](mcp-worker.md)

Создайте JSON вне редактируемого проекта. Имена верхнего уровня используются как псевдонимы, а списки `tools` определяют доступные инструменты.

```json
{
  "learn": {
    "transport": { "type": "http", "url": "https://learn.microsoft.com/api/mcp" },
    "tools": ["microsoft_docs_search"]
  },
  "local": {
    "transport": {
      "type": "stdio",
      "executable": "C:\\Tools\\trusted-mcp.exe",
      "args": []
    },
    "tools": ["lookup"]
  }
}
```

Задайте абсолютный путь в `GIGA_HARNESS_MCP_CONFIG` при запуске приложения и включите MCP для нового задания в режиме **Агент**. Агент получает список разрешённых схем. Для вызова инструмента приложение просит отдельное подтверждение и показывает сервер и название операции.

Локальный EXE работает с правами текущего пользователя. Используйте только доверенные серверы и аргументы. Для HTTPS поддерживаются JSON и ответы SSE, привязанные к POST-запросу. Каждый вызов открывает отдельную сессию. Этот вариант подходит для публичных серверов с handshake MCP. OAuth, пользовательские заголовки авторизации, уведомления в фоне, MCP resources и prompts пока вне реализации. [Транспорты MCP](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) · [Microsoft Learn MCP Server](https://learn.microsoft.com/en-us/training/support/mcp-developer-reference)
