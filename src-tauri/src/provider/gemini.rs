use super::{check_status, model_capabilities, read_json, secret_header, send_with_retry, ModelInfo, Provider, RequestKind, Source};
use serde::Serialize;
use std::collections::HashSet;

pub const BASE: &str = "https://generativelanguage.googleapis.com/v1beta/openai";

#[derive(Clone, Copy, Serialize)]
pub struct Metadata {
    pub id: &'static str,
    pub name: &'static str,
    pub tools: bool,
    pub vision: bool,
    pub reasoning: bool,
    pub free_tier: bool,
    pub checked_at: &'static str,
}

const fn documented(id: &'static str, name: &'static str, free_tier: bool) -> Metadata {
    Metadata { id, name, tools: true, vision: true, reasoning: true, free_tier, checked_at: "2026-12-05" }
}

// Published Standard tier. An API key's entitlement and quota are separate.
pub const MODELS: &[Metadata] = &[
    documented("gemini-4-hydrogen", "Gemini 4 Hydrogen", true),
    documented("gemini-3.8-flash", "Gemini 3.8 Flash", true),
    documented("gemini-3.1-flash-lite", "Gemini 3.1 Flash-Lite", true),
    documented("gemini-3.1-pro-preview", "Gemini 3.1 Pro Preview", false),
];

pub fn metadata(id: &str) -> Option<Metadata> {
    MODELS.iter().find(|item| item.id == id).copied()
}

pub fn model_info(id: &str, listed: bool) -> Option<ModelInfo> {
    let item = metadata(id)?;
    Some(ModelInfo { supports_tools: item.tools, supports_vision: item.vision, supports_reasoning: item.reasoning, ..model_capabilities(Source::Custom, id, listed) })
}

impl Provider {
    pub(super) async fn gemini_catalog(&self) -> Result<Vec<ModelInfo>, String> {
        let base = self.base.strip_suffix("/openai").ok_or("Адрес Google AI Studio некорректен")?;
        let key = self.authorization.as_ref()
            .and_then(|header| header.to_str().ok())
            .and_then(|header| header.strip_prefix("Bearer "))
            .ok_or("Введите ключ Google AI Studio")?;
        let key = secret_header("", key)?;
        let mut seen = HashSet::new();
        let mut tokens = HashSet::new();
        let mut catalog = Vec::new();
        let mut next: Option<String> = None;
        for _ in 0..16 {
            let mut url = reqwest::Url::parse(&format!("{base}/models")).map_err(|_| "Адрес каталога Google некорректен")?;
            url.query_pairs_mut().append_pair("pageSize", "1000");
            if let Some(cursor) = &next {
                url.query_pairs_mut().append_pair("pageToken", cursor);
            }
            let (response, _) = send_with_retry(|| self.client.get(url.clone()).header("x-goog-api-key", key.clone()), None, RequestKind::Inference).await?;
            let payload = read_json(check_status(response)?).await?;
            let models = payload["models"].as_array().ok_or("Google вернул неизвестный формат каталога")?;
            for model in models {
                let Some(id) = model["name"].as_str().and_then(|name| name.strip_prefix("models/")) else { continue };
                if id.is_empty() || id.len() > 256 || !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')) {
                    continue;
                }
                if model["supportedGenerationMethods"].as_array().is_some_and(|methods| methods.iter().any(|method| method == "generateContent"))
                    && seen.insert(id.to_owned()) {
                    catalog.push(model_info(id, true).unwrap_or_else(|| model_capabilities(Source::Custom, id, true)));
                }
            }
            let Some(cursor) = payload["nextPageToken"].as_str().filter(|token| !token.is_empty()) else {
                return if catalog.is_empty() { Err("У этого ключа нет доступных чатовых моделей".into()) } else { Ok(catalog) };
            };
            if cursor.len() > 4096 || !tokens.insert(cursor.to_owned()) {
                return Err("Google вернул некорректный курсор каталога".into());
            }
            next = Some(cursor.to_owned());
        }
        Err("Каталог Google превысил допустимое число страниц".into())
    }
}
