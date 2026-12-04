use super::custom_endpoint;
use serde::Serialize;

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Route {
    Compatible { base: &'static str },
    Native { base: &'static str },
    Local { base: &'static str },
    Custom,
    GigaChat,
    Unavailable { requirements: &'static str },
}

#[derive(Clone, Copy, Serialize)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    pub docs: &'static str,
    pub route: Route,
}

const DIRECT: &str = "Прямой доступ";
const HOSTED: &str = "Агрегаторы и хостинг";
const ENTERPRISE: &str = "Корпоративные облака";
const LOCAL: &str = "Локальные и свои серверы";

macro_rules! preset {
    ($id:literal, $name:literal, $group:ident, $docs:literal, $route:expr) => {
        Preset {
            id: $id,
            name: $name,
            group: $group,
            docs: $docs,
            route: $route,
        }
    };
}

use Route::*;
pub const PRESETS: &[Preset] = &[
    preset!("openai", "OpenAI", DIRECT, "https://developers.openai.com/api/reference/resources/models/methods/list", Compatible { base: "https://api.openai.com/v1" }),
    preset!("anthropic", "Anthropic (Claude)", DIRECT, "https://platform.claude.com/docs/en/api/models/list", Native { base: super::anthropic::BASE }),
    preset!("gemini", "Google AI Studio (Gemini API)", DIRECT, "https://ai.google.dev/gemini-api/docs/openai", Compatible { base: "https://generativelanguage.googleapis.com/v1beta/openai" }),
    preset!("deepseek", "DeepSeek", DIRECT, "https://api-docs.deepseek.com/api/list-models/", Compatible { base: "https://api.deepseek.com/v1" }),
    preset!("xai", "xAI (Grok)", DIRECT, "https://docs.x.ai/developers/rest-api-reference/inference/chat", Compatible { base: "https://api.x.ai/v1" }),
    preset!("mistral", "Mistral AI", DIRECT, "https://docs.mistral.ai/api/endpoint/models", Compatible { base: "https://api.mistral.ai/v1" }),
    preset!("cohere", "Cohere", DIRECT, "https://docs.cohere.com/v2/reference/list-models", Unavailable { requirements: "Каталог Cohere использует отдельный адрес и контракт ответа." }),
    preset!("sonar", "Perplexity (Sonar)", DIRECT, "https://docs.perplexity.ai/docs/agent-api/migrate-from-sonar/overview", Unavailable { requirements: "Доступность каталога Sonar и адрес для новых подключений требуют проверки." }),
    preset!("gigachat", "GigaChat", DIRECT, "https://developers.sber.ru/docs/ru/gigachat", GigaChat),
    preset!("qwen", "Alibaba Cloud Model Studio (Qwen)", DIRECT, "https://www.alibabacloud.com/help/en/model-studio/compatibility-of-openai-with-dashscope", Unavailable { requirements: "Нужны регион и идентификатор рабочего пространства Model Studio." }),
    preset!("kimi", "Moonshot AI (Kimi)", DIRECT, "https://platform.kimi.com/docs/api/chat", Unavailable { requirements: "Сверяется адрес для региона ключа и контракт каталога моделей." }),
    preset!("zai", "Z.ai (GLM)", DIRECT, "https://docs.z.ai/api-reference/llm/chat-completion", Unavailable { requirements: "Требуется проверка каталога для универсального API и Coding Plan." }),
    preset!("minimax", "MiniMax", DIRECT, "https://platform.minimax.io/docs/api-reference/text-openai-api", Unavailable { requirements: "Требуется проверка регионального адреса и получения каталога." }),
    preset!("baidu", "Baidu AI Cloud (ERNIE)", DIRECT, "https://intl.cloud.baidu.com/en/doc/qianfan/s/7m95lyy43-intl-en", Unavailable { requirements: "Требуется проверка контракта каталога Qianfan и типа ключа." }),
    preset!("doubao", "BytePlus ModelArk / Volcengine Ark (Doubao)", DIRECT, "https://docs.byteplus.com/en/docs/modelark/models-api", Unavailable { requirements: "Нужен регион Ark и проверка соответствия ID каталога модели или точки инференса." }),
    preset!("yandex", "Yandex AI Studio (YandexGPT)", DIRECT, "https://yandex.cloud/en/docs/ai-studio/", Unavailable { requirements: "Нужны каталог ресурсов, подходящая роль и адрес поколения API для этого каталога." }),
    preset!("vk", "VK Cloud (AI API)", DIRECT, "https://cloud.vk.com/docs", Unavailable { requirements: "Требуется проверка идентификатора проекта, доступа и каталога AI API." }),
    preset!("openrouter", "OpenRouter", HOSTED, "https://openrouter.ai/docs/api/api-reference/models/list-all-models-and-their-properties", Compatible { base: "https://openrouter.ai/api/v1" }),
    preset!("huggingface", "Hugging Face Inference Providers", HOSTED, "https://huggingface.co/docs/inference-providers/en/providers", Unavailable { requirements: "Нужно закрепить маршрут инференса и проверить выдачу каталога для токена." }),
    preset!("vercel", "Vercel AI Gateway", HOSTED, "https://vercel.com/docs/ai-gateway/sdks-and-apis/openai-chat-completions", Compatible { base: "https://ai-gateway.vercel.sh/v1" }),
    preset!("together", "Together AI", HOSTED, "https://docs.together.ai/docs/serverless/models", Unavailable { requirements: "Требуется проверка формата каталога для серверных и выделенных моделей." }),
    preset!("fireworks", "Fireworks AI", HOSTED, "https://docs.fireworks.ai/api-reference/list-models", Unavailable { requirements: "Для каталога нужен идентификатор аккаунта Fireworks и отдельная обработка списка." }),
    preset!("groq", "Groq", HOSTED, "https://console.groq.com/docs/api-reference#models-list", Compatible { base: "https://api.groq.com/openai/v1" }),
    preset!("cerebras", "Cerebras", HOSTED, "https://inference-docs.cerebras.ai/api-reference/models/list-models", Compatible { base: "https://api.cerebras.ai/v1" }),
    preset!("deepinfra", "DeepInfra", HOSTED, "https://docs.deepinfra.com/chat/overview", Unavailable { requirements: "Нужно проверить официальный список чатовых моделей и его формат." }),
    preset!("sambanova", "SambaNova", HOSTED, "https://docs.sambanova.ai/docs/en/models/sambacloud-models", Unavailable { requirements: "Нужно проверить автоматическое получение доступных моделей." }),
    preset!("nebius", "Nebius Token Factory", HOSTED, "https://docs.tokenfactory.nebius.com/", Unavailable { requirements: "Требуется проверка адреса и списка моделей Token Factory для выбранного аккаунта." }),
    preset!("nvidia", "NVIDIA API Catalog (NIM)", HOSTED, "https://docs.api.nvidia.com/nim/", Unavailable { requirements: "Нужно проверить различия между размещённым API Catalog и своим сервером NIM." }),
    preset!("cloudflare", "Cloudflare Workers AI", HOSTED, "https://developers.cloudflare.com/workers-ai/configuration/open-ai-compatibility/", Unavailable { requirements: "Нужны ID аккаунта Cloudflare и токен Workers AI. Каталог использует отдельный маршрут." }),
    preset!("replicate", "Replicate", HOSTED, "https://replicate.com/docs/reference/http", Unavailable { requirements: "Нужен адаптер Predictions, версий моделей и асинхронных ответов." }),
    preset!("baseten", "Baseten", HOSTED, "https://docs.baseten.co/", Unavailable { requirements: "Нужно различать Model APIs и отдельное развёртывание Baseten." }),
    preset!("azure", "Azure AI Foundry / Azure OpenAI", ENTERPRISE, "https://learn.microsoft.com/en-us/azure/ai-foundry/openai/api-version-lifecycle", Unavailable { requirements: "Нужен адрес Azure, имя развёртывания и подходящий ключ или токен Entra." }),
    preset!("vertex", "Google Cloud Vertex AI", ENTERPRISE, "https://cloud.google.com/vertex-ai/generative-ai/docs/start/openai", Unavailable { requirements: "Нужны проект, регион Vertex AI и токен Google Cloud с доступом к моделям." }),
    preset!("bedrock", "Amazon Bedrock", ENTERPRISE, "https://docs.aws.amazon.com/bedrock/latest/userguide/inference-responses-api.html", Unavailable { requirements: "Нужны регион AWS, права на выбранные модели и поддерживаемая авторизация Bedrock." }),
    preset!("watsonx", "IBM watsonx.ai", ENTERPRISE, "https://www.ibm.com/watsonx/developer/capabilities/ai-models/", Unavailable { requirements: "Нужны регион, проект или пространство и авторизация IBM Cloud IAM." }),
    preset!("oracle", "Oracle Cloud Generative AI", ENTERPRISE, "https://docs.oracle.com/en-us/iaas/Content/generative-ai/home.htm", Unavailable { requirements: "Нужны регион OCI, compartment и подходящая авторизация OCI." }),
    preset!("databricks", "Databricks Model Serving", ENTERPRISE, "https://docs.databricks.com/aws/en/machine-learning/model-serving/score-foundation-models", Unavailable { requirements: "Нужны адрес рабочего пространства, имя serving endpoint и токен или OAuth Databricks." }),
    preset!("ollama", "Ollama", LOCAL, "https://docs.ollama.com/api/openai-compatibility", Local { base: "http://127.0.0.1:11434/v1" }),
    preset!("lmstudio", "LM Studio", LOCAL, "https://lmstudio.ai/docs/developer/openai-compat/models", Local { base: "http://127.0.0.1:1234/v1" }),
    preset!("llamacpp", "llama.cpp Server", LOCAL, "https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md", Local { base: "http://127.0.0.1:8080/v1" }),
    preset!("localai", "LocalAI", LOCAL, "https://localai.io/docs/getting-started/models/", Local { base: "http://127.0.0.1:8080/v1" }),
    preset!("vllm", "vLLM", LOCAL, "https://docs.vllm.ai/en/latest/serving/openai_compatible_server/", Local { base: "http://127.0.0.1:8000/v1" }),
    preset!("sglang", "SGLang", LOCAL, "https://docs.sglang.io/docs/basic_usage/openai_api", Local { base: "http://127.0.0.1:30000/v1" }),
    preset!("custom", "Свой OpenAI-совместимый API", LOCAL, "https://developers.openai.com/api/reference/resources/models/methods/list", Custom),
];

pub fn endpoint(id: &str, supplied: Option<&str>) -> Result<String, String> {
    let preset = PRESETS
        .iter()
        .find(|preset| preset.id == id)
        .ok_or("Неизвестный сервис")?;
    let supplied = supplied.map(str::trim).filter(|value| !value.is_empty());
    let endpoint = match preset.route {
        Compatible { base } | Native { base } => {
            if supplied.is_some_and(|url| url != base) {
                return Err(
                    "Для этого сервиса используется фиксированный официальный адрес API".into(),
                );
            }
            custom_endpoint(Some(base))?
        }
        Local { base } => {
            let endpoint = custom_endpoint(supplied.or(Some(base)))?;
            if !super::local_endpoint(&endpoint) {
                return Err("Для локального пресета укажите loopback-адрес".into());
            }
            endpoint
        }
        Custom => custom_endpoint(supplied)?,
        Unavailable { requirements } => return Err(requirements.into()),
        GigaChat => return Err("Выберите AI Studio или Developers".into()),
    };
    Ok(endpoint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn registered_endpoints_are_valid_and_fixed_service_cannot_rebind() {
        let mut ids = HashSet::new();
        for preset in PRESETS {
            assert!(ids.insert(preset.id));
            match preset.route {
                Compatible { base } | Native { base } => {
                    let url = reqwest::Url::parse(base).unwrap();
                    assert_eq!(url.scheme(), "https");
                    assert_eq!(endpoint(preset.id, None).unwrap(), base);
                    assert!(endpoint(preset.id, Some("https://elsewhere.test/v1")).is_err());
                }
                Local { base } => {
                    assert_eq!(endpoint(preset.id, None).unwrap(), base);
                    assert!(endpoint(preset.id, Some("https://elsewhere.test/v1")).is_err());
                }
                Unavailable { .. } => assert!(endpoint(preset.id, None).is_err()),
                _ => {}
            }
        }
        assert_eq!(
            endpoint("ollama", Some("http://localhost:11435/v1")).unwrap(),
            "http://127.0.0.1:11435/v1"
        );
    }
}
