# Каталог подключений VANTA Agent 0.8 RC.1

Изменения RC.2, в том числе раздельные именованные профили и каталог Google Models API, описаны в [приёмке RC.2](VANTA_080_RC2_ACCEPTANCE.md). Ниже — результаты исходной ветки каталога.

Каталог находится в **Настройки → Подключения → Сервис**. Он содержит 44 позиции. Рабочие формы включены у 18. Остальные позиции показывают требования и пометку о недоступности.

## Доступные формы и протоколы

| Подключение | Получение моделей и авторизация |
| --- | --- |
| OpenAI, Google AI Studio (Gemini API), DeepSeek, xAI, Mistral AI | Фиксированный официальный базовый адрес, GET `/models`, отдельный Bearer-ключ |
| OpenRouter, Vercel AI Gateway, Groq, Cerebras | Фиксированный адрес и Bearer-ключ через совместимый каталог |
| Anthropic (Claude) | Нативные `GET /v1/models` с постраничной выдачей и `POST /v1/messages`, заголовки `x-api-key` и `anthropic-version` |
| GigaChat AI Studio и Developers | Существующие формы, OAuth и профили ключей 0.8 |
| Ollama, LM Studio, llama.cpp Server, LocalAI, vLLM, SGLang | Подставляется локальный адрес. Поле ключа появляется при включении авторизации. Ключ можно использовать на loopback |
| Свой OpenAI-совместимый API | Принимается HTTPS или HTTP на loopback, выбранный пользователем. Для HTTPS нужен ключ |

Настроенные подключения и полученные идентификаторы появляются в селекторе заголовка. В настройках можно искать по сохранённым моделям и обновлять каталог. При отсутствии каталога провайдеру можно явно задать ID модели. Появление ID подтверждает наличие записи в каталоге или ручной ввод. Возможность генерации зависит от ключа, региона, тарифа и баланса.

Подключение и обновление используют запрос списка моделей без тестовой генерации. Ключи сохраняются через Windows DPAPI с привязкой к нормализованному адресу. HTTP для локальных серверов ограничен loopback. Переадресации отключены. При ошибке выбранное подключение сохраняется. В каталоге можно добавить своё развёртывание совместимого API через отдельный адрес.

## Моки и живые API

- Rust-моки проверяют зарегистрированные пути каталогов, раздельные Bearer-ключи и отсутствие генерации при загрузке списка. Для Claude дополнительно проверены постраничная выдача, заголовки, формат Messages, фрагментированные SSE, стоп-событие и фактический расход токенов. Отдельно проверены профили SQLite/DPAPI, запрет смены адреса для сохранённого ключа и запуск локального каталога без передачи заголовка авторизации.
- Нативный Desktop прошёл проверку с двумя локальными HTTP-стендами. Проверены получение списка без генерации, авторизованный и анонимный профили, HTTP 401 без смены подключения, ручной ID при HTTP 404, обновление, поиск, переключение профилей, реальная отправка чатового запроса на локальный стенд и восстановление профиля после перезапуска. Worker из той же сборки прошёл CLI и JSON IPC.
- Живых обращений к провайдерам не выполнялось. Условия живого API требуют отдельной приёмки.

Переносимая сборка каталога, снимок Desktop, SHA-256 и журналы находятся в `release/provider-catalog/` отдельной ветки `feature/vanta-provider-catalog`.

## Позиции с отдельными требованиями

Cohere, Perplexity Sonar, Alibaba Cloud Model Studio, Kimi, Z.ai, MiniMax, Baidu, Ark, Yandex AI Studio, VK Cloud, Hugging Face Inference Providers, Together AI, Fireworks, DeepInfra, SambaNova, Nebius, NVIDIA NIM, Cloudflare Workers AI, Replicate и Baseten показаны без формы подключения. Корпоративным Azure, Vertex AI, Bedrock, watsonx.ai, Oracle и Databricks также нужна самостоятельная проверка авторизации, адресов развёртывания и выдачи моделей. Каталог показывает конкретное требование для выбранной позиции.

Здесь сохранены спецификации ключевых маршрутов для повторной сверки. [OpenAI Models](https://developers.openai.com/api/reference/resources/models/methods/list) · [Claude Models и Messages](https://platform.claude.com/docs/en/api/models/list) · [Gemini API](https://ai.google.dev/gemini-api/docs/openai) · [Vercel AI Gateway](https://vercel.com/docs/ai-gateway/sdks-and-apis/openai-chat-completions) · [Ollama](https://docs.ollama.com/api/openai-compatibility) · [AWS Bedrock](https://docs.aws.amazon.com/bedrock/latest/userguide/inference-responses-api.html)
