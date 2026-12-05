mod anthropic;
pub mod gemini;
pub mod catalog;
use crate::{
    agent::estimate_tokens,
    extensions::api_budget::{ApiBudgetManager, BudgetLease},
    store::{StudioAccess, StudioAttempt, MAX_QUEUE_WAIT},
};
use reqwest::{
    header::{HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER},
    Client, Method, RequestBuilder, Response, StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime},
};
use tokio::{sync::Mutex, time::sleep};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(all(debug_assertions, feature = "local-api-fixture"))]
mod local_fixture;

const STUDIO_BASE: &str = "https://api.aistudio.giga.chat/v1";
pub(crate) const DEVELOPERS_BASE: &str = "https://api.giga.chat/v1";
const DEVELOPERS_OAUTH: &str = "https://ngw.devices.sberbank.ru:9443/api/v2/oauth";
const MOCK_MODEL: &str = "giga-harness-mock";
const MAX_ATTEMPTS: u32 = 3;
const MAX_RETRY_WAIT: Duration = Duration::from_secs(60);
const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_STREAM_BYTES: usize = 8 * 1024 * 1024;
const MAX_EVENT_BYTES: usize = 1024 * 1024;
const OAUTH_TTL: Duration = Duration::from_secs(30 * 60);
const OAUTH_REFRESH_EARLY: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Studio,
    Developers,
    Mock,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomCapabilities {
    pub tools: bool,
    pub vision: bool,
}

impl CustomCapabilities {
    pub fn model(self, id: &str) -> ModelInfo {
        ModelInfo {
            supports_tools: self.tools,
            supports_vision: self.vision,
            ..model_capabilities(Source::Custom, id, false)
        }
    }
}

pub fn validate_model_name(model: &str) -> Result<&str, String> {
    let model = model.trim();
    if model.is_empty() || model.len() > 256 || model.chars().any(|c| c.is_control()) {
        return Err("Укажите имя модели длиной до 256 байт".into());
    }
    Ok(model)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub supports_tools: bool,
    pub supports_vision: bool,
    pub supports_reasoning: bool,
    pub verified_from_catalog: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Options {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_tokens: Option<u32>,
    pub reasoning_effort: Option<String>,
    pub streaming: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            temperature: None,
            top_p: None,
            max_tokens: None,
            reasoning_effort: None,
            streaming: true,
        }
    }
}

#[derive(Debug, Default)]
pub struct Reply {
    pub text: String,
    pub tokens: Option<u64>,
    pub native_call: Option<NativeCall>,
}

#[derive(Debug, Default)]
pub struct NativeCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl Reply {
    pub(crate) fn estimated_output_tokens(&self) -> u64 {
        estimate_tokens(&self.text)
            + self
                .native_call
                .as_ref()
                .map_or(0, |call| estimate_tokens(&call.arguments))
    }
}

#[derive(Clone, Copy)]
enum RequestKind {
    Inference,
    Authorization,
}

/// Accounting for the model attempts made by one completion, including HTTP retries.
pub(crate) struct CompletionBudget<'a> {
    manager: &'a ApiBudgetManager,
    actor: &'a str,
    prompt_tokens: u64,
    cancel: &'a CancellationToken,
    sent: AtomicU64,
    auth_sent: AtomicU64,
    rejected: AtomicBool,
}

impl<'a> CompletionBudget<'a> {
    pub(crate) fn new(
        manager: &'a ApiBudgetManager,
        actor: &'a str,
        prompt_tokens: u64,
        cancel: &'a CancellationToken,
    ) -> Self {
        Self {
            manager,
            actor,
            prompt_tokens,
            cancel,
            sent: AtomicU64::new(0),
            auth_sent: AtomicU64::new(0),
            rejected: AtomicBool::new(false),
        }
    }

    pub(crate) fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }

    pub(crate) fn total_requests(&self) -> u64 {
        self.sent()
            .saturating_add(self.auth_sent.load(Ordering::Relaxed))
    }

    pub(crate) fn rejected(&self) -> bool {
        self.rejected.load(Ordering::Relaxed)
    }

    fn check(&self) -> Result<(), String> {
        self.track_rejection(self.manager.can_reserve(self.actor, self.prompt_tokens))
    }

    fn track_rejection<T>(&self, result: Result<T, String>) -> Result<T, String> {
        result.inspect_err(|_| self.rejected.store(true, Ordering::Relaxed))
    }

    async fn reserve(
        budget: Option<&Self>,
        kind: RequestKind,
    ) -> Result<Option<BudgetLease>, String> {
        let Some(budget) = budget else {
            return Ok(None);
        };
        let tokens = match kind {
            RequestKind::Inference => budget.prompt_tokens,
            RequestKind::Authorization => 0,
        };
        let lease = budget
            .manager
            .acquire_request_slot(budget.actor, tokens, budget.cancel)
            .await;
        budget.track_rejection(lease).map(Some)
    }

    fn mark_sent(budget: Option<&Self>, lease: &mut Option<BudgetLease>, kind: RequestKind) {
        if let (Some(budget), Some(lease)) = (budget, lease) {
            lease.mark_sent();
            let counter = match kind {
                RequestKind::Inference => &budget.sent,
                RequestKind::Authorization => &budget.auth_sent,
            };
            counter.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn record_rate_limit(budget: Option<&Self>) {
        if let Some(budget) = budget {
            budget.manager.record_rate_limit();
        }
    }

    fn finish(budget: Option<&Self>, lease: Option<BudgetLease>, reply: &Reply) {
        if let (Some(budget), Some(lease)) = (budget, lease) {
            lease.commit(reply.tokens.unwrap_or_else(|| {
                budget
                    .prompt_tokens
                    .saturating_add(reply.estimated_output_tokens())
            }));
        }
    }
}

#[derive(Clone)]
pub struct Provider {
    source: Source,
    client: Client,
    authorization: Option<HeaderValue>,
    scope: Option<String>,
    base: String,
    oauth: String,
    token: Arc<Mutex<Option<Token>>>,
    studio: Option<StudioAccess>,
    custom: CustomCapabilities,
    anthropic: bool,
    gemini: bool,
}

struct Token {
    authorization: HeaderValue,
    valid_until: Instant,
}

impl Provider {
    pub fn new(source: Source, key: String, scope: Option<String>) -> Result<Self, String> {
        Self::new_with_base(source, key, scope, None)
    }

    pub fn new_with_base(
        source: Source,
        key: String,
        scope: Option<String>,
        custom_base: Option<String>,
    ) -> Result<Self, String> {
        let (base, scheme) = match source {
            Source::Studio => (STUDIO_BASE.to_string(), Some("Bearer")),
            Source::Developers => (DEVELOPERS_BASE.to_string(), Some("Basic")),
            Source::Mock => (String::new(), None),
            Source::Custom => {
                let base = custom_endpoint(custom_base.as_deref())?;
                let scheme = if base == anthropic::BASE { "" } else { "Bearer" };
                (base, Some(scheme))
            }
        };
        let local = source == Source::Custom && local_endpoint(&base);
        let gemini = source == Source::Custom && base == gemini::BASE;
        let client = Client::builder()
            .https_only(!local)
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(12))
            .read_timeout(Duration::from_secs(60))
            .timeout(Duration::from_secs(180));
        let client = if local { client.no_proxy() } else { client };
        #[cfg(all(debug_assertions, feature = "local-api-fixture"))]
        let (client, base, oauth) = local_fixture::configure(client, source, &key, base)?;
        #[cfg(not(all(debug_assertions, feature = "local-api-fixture")))]
        let oauth = DEVELOPERS_OAUTH.into();
        let client = client
            .build()
            .map_err(|_| "Не удалось создать защищённый HTTP-клиент".to_string())?;
        let authorization = scheme
            .filter(|_| !local || !key.trim().is_empty())
            .map(|scheme| {
                let key = key.trim();
                if key.is_empty() {
                    return Err("Введите API-ключ выбранного провайдера".into());
                }
                secret_header(scheme, key)
            })
            .transpose()?;
        let scope = if source == Source::Developers {
            let scope = scope.unwrap_or_else(|| "GIGACHAT_API_PERS".to_string());
            if !matches!(
                scope.as_str(),
                "GIGACHAT_API_PERS" | "GIGACHAT_API_B2B" | "GIGACHAT_API_CORP"
            ) {
                return Err("Неизвестный тип доступа GigaChat Developers".into());
            }
            Some(scope)
        } else {
            None
        };

        let anthropic = source == Source::Custom && base == anthropic::BASE;
        Ok(Self {
            source,
            client,
            authorization,
            scope,
            base,
            oauth,
            token: Arc::new(Mutex::new(None)),
            studio: None,
            custom: CustomCapabilities::default(),
            anthropic,
            gemini,
        })
    }

    pub fn with_custom_capabilities(mut self, capabilities: CustomCapabilities) -> Self {
        self.custom = capabilities;
        self
    }

    pub async fn validate_custom_model(&self, model: &str) -> Result<(), String> {
        let options = Options {
            streaming: true,
            max_tokens: Some(32),
            ..Options::default()
        };
        let messages = [json!({"role":"user","content":"Reply with OK."})];
        self.complete(model, &messages, &options, &mut |_| {})
            .await
            .map(|_| ())
    }

    pub(crate) fn with_studio_access(access: StudioAccess) -> Result<Self, String> {
        #[cfg(all(debug_assertions, feature = "local-api-fixture"))]
        local_fixture::validate_studio_credentials(&access)?;
        let secret = access
            .credentials
            .first()
            .ok_or("Нет профиля AI Studio")?
            .secret
            .clone();
        let mut provider = Self::new(Source::Studio, secret, None)?;
        provider.studio = Some(access);
        provider.authorization = None;
        Ok(provider)
    }

    pub async fn validated_studio_models(&self) -> Result<Vec<String>, String> {
        let models = self.model_catalog().await?;
        if models.iter().any(|entry| !entry.verified_from_catalog) {
            return Err("AI Studio не подтвердил доступ к каталогу моделей".into());
        }
        Ok(models.into_iter().map(|entry| entry.id).collect())
    }

    pub async fn models(&self) -> Result<Vec<String>, String> {
        Ok(self
            .model_catalog()
            .await?
            .into_iter()
            .map(|item| item.id)
            .collect())
    }

    pub async fn model_catalog(&self) -> Result<Vec<ModelInfo>, String> {
        if self.source == Source::Mock {
            return Ok(vec![model_capabilities(Source::Mock, MOCK_MODEL, true)]);
        }
        if self.anthropic {
            return self.anthropic_catalog().await;
        }
        if self.gemini {
            return self.gemini_catalog().await;
        }

        let deadline = Instant::now() + MAX_QUEUE_WAIT;
        let _lease = self.acquire_studio_queue(deadline).await?;
        let (response, attempt, _) = match self
            .request(Method::GET, "models", None, false, deadline, None)
            .await
        {
            Ok(response) => response,
            Err(error)
                if matches!(self.source, Source::Studio | Source::Developers)
                    && (error.starts_with("HTTP 404")
                        || error.starts_with("HTTP 405")
                        || error.starts_with("HTTP 501")) =>
            {
                return Ok(preset_models(self.source));
            }
            Err(error) => return Err(error),
        };
        let result = read_json(response).await?;
        let models = result["data"]
            .as_array()
            .ok_or("API модели вернуло неизвестный формат каталога")?;
        let mut seen = HashSet::new();
        let mut models: Vec<_> = models
            .iter()
            .filter_map(|record| {
                let id = record["id"].as_str()?;
                let kind = record["type"].as_str();
                let normalized = id.to_ascii_lowercase();
                if id.trim().is_empty()
                    || id.len() > 256
                    || id.chars().any(|character| character.is_control())
                    || matches!(kind, Some("embedding" | "embeddings" | "audio"))
                    || normalized.contains("embedding")
                    || normalized.contains("rerank")
                    || !seen.insert(id)
                {
                    return None;
                }
                Some(id.to_string())
            })
            .collect();
        if models.is_empty() {
            return Err("У этого ключа нет доступных чатовых моделей".into());
        }

        models.sort_by_key(|name| model_priority(self.source, name));
        if let Some(attempt) = attempt {
            attempt.finish(None)?;
        }
        Ok(models
            .into_iter()
            .map(|id| model_capabilities(self.source, &id, true))
            .collect())
    }

    async fn anthropic_catalog(&self) -> Result<Vec<ModelInfo>, String> {
        let deadline = Instant::now() + MAX_QUEUE_WAIT;
        let mut endpoint = "models".to_owned();
        let mut seen = HashSet::new();
        let mut catalog = Vec::new();
        for _ in 0..32 {
            let (response, _, _) = self.request(Method::GET, &endpoint, None, false, deadline, None).await?;
            let payload = read_json(response).await?;
            let models = payload["data"].as_array().ok_or("Claude вернул неизвестный формат каталога")?;
            for model in models {
                if let Some(id) = model["id"].as_str().and_then(|id| validate_model_name(id).ok()) {
                    if seen.insert(id.to_owned()) {
                        catalog.push(model_capabilities(Source::Custom, id, true));
                    }
                }
            }
            if payload["has_more"].as_bool() != Some(true) {
                if catalog.is_empty() { return Err("Claude вернул пустой каталог моделей".into()); }
                return Ok(catalog);
            }
            let cursor = payload["last_id"].as_str().ok_or("В каталоге Claude отсутствует курсор")?;
            let mut query = reqwest::Url::parse("https://api.anthropic.com/v1/models").map_err(|_| "Адрес каталога Claude некорректен")?;
            query.query_pairs_mut().append_pair("after_id", cursor);
            let next = format!("models?{}", query.query().unwrap_or_default());
            if endpoint == next { return Err("Claude повторил курсор каталога".into()); }
            endpoint = next;
        }
        Err("Каталог Claude превысил допустимое число страниц".into())
    }

    pub async fn complete(
        &self,
        model: &str,
        messages: &[Value],
        options: &Options,
        emit: &mut (dyn FnMut(String) + Send),
    ) -> Result<Reply, String> {
        self.complete_with_mode(model, messages, options, &[], emit, None)
            .await
    }

    pub async fn complete_agent(
        &self,
        model: &str,
        messages: &[Value],
        options: &Options,
        tools: &[Value],
        emit: &mut (dyn FnMut(String) + Send),
    ) -> Result<Reply, String> {
        self.complete_with_mode(model, messages, options, tools, emit, None)
            .await
    }

    pub(crate) async fn complete_with_mode(
        &self,
        model: &str,
        messages: &[Value],
        options: &Options,
        tools: &[Value],
        emit: &mut (dyn FnMut(String) + Send),
        budget: Option<&CompletionBudget<'_>>,
    ) -> Result<Reply, String> {
        if model.trim().is_empty() || messages.is_empty() {
            return Err("Выберите модель и добавьте сообщение".into());
        }
        let metadata = self.gemini.then(|| gemini::metadata(model)).flatten();
        let capabilities = metadata.map_or(self.custom, |item| CustomCapabilities { tools: item.tools, vision: item.vision });
        let mut body = completion_body(model, messages, self.source, options, capabilities)?;
        if self.gemini && metadata.is_some_and(|item| item.reasoning) {
            if let Some(level @ ("minimal" | "low" | "medium" | "high")) = options.reasoning_effort.as_deref() {
                body["reasoning_effort"] = json!(level);
            }
        }
        if self.source == Source::Custom && !capabilities.tools && !tools.is_empty() {
            return Err("У этого профиля выключены вызовы инструментов".into());
        }
        if self.source == Source::Mock {
            let mut lease = CompletionBudget::reserve(budget, RequestKind::Inference).await?;
            CompletionBudget::mark_sent(budget, &mut lease, RequestKind::Inference);
            let result = mock_complete(model, messages, options.streaming, emit).await;
            if let Ok(reply) = &result {
                CompletionBudget::finish(budget, lease, reply);
            } else if result
                .as_ref()
                .is_err_and(|error| error.starts_with("HTTP 429"))
            {
                CompletionBudget::record_rate_limit(budget);
            }
            return result;
        }
        let completion_endpoint = if self.anthropic {
            body = anthropic::body(model, messages, tools, options)?;
            "messages"
        } else {
            "chat/completions"
        };
        if !self.anthropic && !tools.is_empty() {
            body["tools"] = json!(tools);
            body["tool_choice"] = json!("auto");
            if matches!(self.source, Source::Studio | Source::Custom) {
                body["parallel_tool_calls"] = json!(false);
            }
        }

        let deadline = Instant::now() + MAX_QUEUE_WAIT;
        let _lease = self.acquire_studio_queue(deadline).await?;
        let (response, attempt, model_lease) = self
            .request(
                Method::POST,
                completion_endpoint,
                Some(&body),
                options.streaming,
                deadline,
                budget,
            )
            .await?;
        let event_stream = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"));
        let reply = if event_stream {
            read_stream(response, emit, self.anthropic).await?
        } else if self.anthropic {
            anthropic::reply(&read_json(response).await?, emit)?
        } else {
            let value = read_json(response).await?;
            let mut reply = Reply::default();
            apply_completion(&value, false, &mut reply, emit)?;
            reply
        };
        if reply.text.is_empty() && reply.native_call.is_none() {
            return Err("API модели не вернуло текст ответа".into());
        }
        if let Some(attempt) = attempt {
            attempt.finish(reply.tokens)?;
        }
        CompletionBudget::finish(budget, model_lease, &reply);
        Ok(reply)
    }

    async fn acquire_studio_queue(
        &self,
        deadline: Instant,
    ) -> Result<Option<std::fs::File>, String> {
        match &self.studio {
            Some(access) => Ok(Some(access.store.studio_queue(deadline).await?)),
            None => Ok(None),
        }
    }

    async fn request(
        &self,
        method: Method,
        endpoint: &str,
        body: Option<&Value>,
        streaming: bool,
        deadline: Instant,
        budget: Option<&CompletionBudget<'_>>,
    ) -> Result<(Response, Option<StudioAttempt>, Option<BudgetLease>), String> {
        let endpoint = format!("{}/{}", self.base, endpoint);
        let send = |authorization: &HeaderValue| {
            let mut request = self
                .client
                .request(method.clone(), &endpoint)
                .header(
                    ACCEPT,
                    if streaming {
                        "text/event-stream, application/json"
                    } else {
                        "application/json"
                    },
                );
            if self.anthropic {
                request = request.header("x-api-key", authorization.clone())
                    .header("anthropic-version", anthropic::VERSION);
            } else if !authorization.is_empty() {
                request = request.header(AUTHORIZATION, authorization.clone());
            }
            if let Some(body) = body {
                request = request.json(body);
            }
            request
        };

        if let Some(budget) = budget {
            budget.check()?;
        }
        if let Some(access) = &self.studio {
            return Self::request_studio(access, send, deadline, budget).await;
        }

        let mut authorization = self.active_authorization(budget).await?;
        let (mut response, mut lease) =
            send_with_retry(|| send(&authorization), budget, RequestKind::Inference).await?;
        if self.source == Source::Developers && response.status() == StatusCode::UNAUTHORIZED {
            drop(response);
            drop(lease);
            self.invalidate(&authorization).await;
            if let Some(budget) = budget {
                budget.check()?;
            }
            authorization = self.active_authorization(budget).await?;
            (response, lease) =
                send_with_retry(|| send(&authorization), budget, RequestKind::Inference).await?;
            if response.status() == StatusCode::UNAUTHORIZED {
                self.invalidate(&authorization).await;
            }
        }

        Ok((check_status(response)?, None, lease))
    }

    async fn request_studio(
        access: &StudioAccess,
        send: impl Fn(&HeaderValue) -> RequestBuilder,
        deadline: Instant,
        budget: Option<&CompletionBudget<'_>>,
    ) -> Result<(Response, Option<StudioAttempt>, Option<BudgetLease>), String> {
        let mut rejected = 0;
        for credential in &access.credentials {
            if !access.ignore_auth_cooldown
                && !access.store.studio_credential_available(credential)?
            {
                continue;
            }
            let authorization = secret_header("Bearer", &credential.secret)?;
            for attempt_index in 0..MAX_ATTEMPTS {
                let mut lease = CompletionBudget::reserve(budget, RequestKind::Inference).await?;
                let attempt = access.store.studio_attempt(credential, deadline).await?;
                let fallback = Duration::from_millis(450 * 2u64.pow(attempt_index));
                CompletionBudget::mark_sent(budget, &mut lease, RequestKind::Inference);
                let response = match send(&authorization).send().await {
                    Ok(response) => response,
                    Err(error) if error.is_connect() && attempt_index + 1 < MAX_ATTEMPTS => {
                        drop(lease);
                        drop(attempt);
                        sleep(fallback).await;
                        continue;
                    }
                    Err(error) => return Err(network_error(&error)),
                };
                let status = response.status();
                if status == StatusCode::UNAUTHORIZED {
                    access.store.set_studio_auth_cooldown(credential)?;
                    rejected += 1;
                    break;
                }
                let requested = response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| retry_after(value, SystemTime::now()));
                if status == StatusCode::SERVICE_UNAVAILABLE {
                    if let Some(delay) = requested {
                        access.store.set_studio_rate_cooldown(delay)?;
                    }
                }
                if status == StatusCode::TOO_MANY_REQUESTS {
                    CompletionBudget::record_rate_limit(budget);
                    let delay = requested.unwrap_or(Duration::from_secs(60));
                    access.store.set_studio_rate_cooldown(delay)?;
                    if attempt_index + 1 < MAX_ATTEMPTS
                        && delay < deadline.saturating_duration_since(Instant::now())
                    {
                        drop(attempt);
                        continue;
                    }
                }
                if matches!(status.as_u16(), 500 | 502 | 503 | 504)
                    && attempt_index + 1 < MAX_ATTEMPTS
                {
                    let delay = requested.unwrap_or(fallback);
                    if delay < deadline.saturating_duration_since(Instant::now()) {
                        drop(lease);
                        drop(attempt);
                        sleep(delay).await;
                        continue;
                    }
                }
                return Ok((check_status(response)?, Some(attempt), lease));
            }
            // A failed credential may use one reserve. Quota and administrative
            // failures never reach another credential.
            if rejected >= 2 {
                break;
            }
        }
        Err(if rejected > 0 {
            "HTTP 401. Проверьте ключ AI Studio".into()
        } else {
            "Профили AI Studio ожидают повторной проверки ключа".into()
        })
    }

    async fn active_authorization(
        &self,
        budget: Option<&CompletionBudget<'_>>,
    ) -> Result<HeaderValue, String> {
        if self.source == Source::Custom && self.authorization.is_none() && local_endpoint(&self.base) {
            return Ok(HeaderValue::from_static(""));
        }
        let authorization = self
            .authorization
            .as_ref()
            .ok_or("Для этого источника нет сетевой авторизации")?;
        if self.source == Source::Studio || self.source == Source::Custom {
            return Ok(authorization.clone());
        }

        let mut token = self.token.lock().await;
        if let Some(valid) = token
            .as_ref()
            .filter(|value| Instant::now() < value.valid_until)
        {
            return Ok(valid.authorization.clone());
        }
        let scope = self
            .scope
            .as_deref()
            .ok_or("Для Developers не настроен тип доступа")?;
        let (response, lease) = send_with_retry(
            || {
                self.client
                    .post(&self.oauth)
                    .header(AUTHORIZATION, authorization.clone())
                    .header(ACCEPT, "application/json")
                    .header("RqUID", Uuid::new_v4().to_string())
                    .form(&[("scope", scope)])
            },
            budget,
            RequestKind::Authorization,
        )
        .await?;
        if let Some(lease) = lease {
            lease.commit(0);
        }
        let response = check_status(response)
            .map_err(|error| format!("Авторизация GigaChat Developers. {error}"))?;
        let value = read_json(response).await?;
        let access_token = value["access_token"]
            .as_str()
            .ok_or("Сервер авторизации не вернул токен доступа")?;
        let authorization = secret_header("Bearer", access_token)
            .map_err(|_| "Сервер авторизации вернул некорректный токен доступа".to_string())?;
        let expiration = value["expires_at"]
            .as_u64()
            .ok_or("Сервер авторизации не вернул срок действия токена")?;
        let now = SystemTime::now();
        let since_epoch = if expiration >= 100_000_000_000 {
            Duration::from_millis(expiration)
        } else {
            Duration::from_secs(expiration)
        };
        let expiration = SystemTime::UNIX_EPOCH
            .checked_add(since_epoch)
            .ok_or("Сервер авторизации вернул некорректный срок токена")?;
        let ttl = expiration
            .duration_since(now)
            .ok()
            .filter(|remaining| !remaining.is_zero())
            .ok_or("Сервер авторизации вернул просроченный токен")?;
        let renewal = ttl.min(OAUTH_TTL).saturating_sub(OAUTH_REFRESH_EARLY);

        *token = Some(Token {
            authorization: authorization.clone(),
            valid_until: Instant::now() + renewal,
        });
        Ok(authorization)
    }

    async fn invalidate(&self, rejected: &HeaderValue) {
        let mut token = self.token.lock().await;
        if token
            .as_ref()
            .is_some_and(|cached| cached.authorization == rejected)
        {
            *token = None;
        }
    }
}

pub fn studio_snapshot_model(id: &str) -> bool {
    matches!(
        id,
        "GigaChat-4-708B-A41B" | "GigaChat-4-37B-A4B" | "GigaChat-3.5-Omni-435B-A28B"
    )
}

pub fn model_capabilities(source: Source, id: &str, verified_from_catalog: bool) -> ModelInfo {
    if source == Source::Custom {
        return ModelInfo {
            id: id.into(),
            supports_tools: false,
            supports_vision: false,
            supports_reasoning: false,
            verified_from_catalog,
        };
    }
    let lower = id.to_ascii_lowercase();
    let supports_reasoning = lower.contains("gigachat-4") || lower.contains("reasoning");
    let supports_vision = source == Source::Studio && studio_snapshot_model(id);
    let supports_tools = match source {
        Source::Mock => true,
        Source::Custom => false,
        Source::Studio => {
            lower.contains("gigachat-4")
                || lower.contains("gigachat-3.5")
                || lower.contains("gigachat-3")
        }
        Source::Developers => {
            lower.contains("ultra")
                || lower.contains("max")
                || lower.contains("pro")
                || lower == "gigachat-2"
        }
    };
    ModelInfo {
        id: id.to_owned(),
        supports_tools,
        supports_vision,
        supports_reasoning,
        verified_from_catalog,
    }
}

fn preset_models(source: Source) -> Vec<ModelInfo> {
    let ids: &[&str] = match source {
        Source::Studio => &[
            "GigaChat-4-708B-A41B",
            "GigaChat-4-37B-A4B",
            "GigaChat-3.5-Ultra-Reasoning",
            "GigaChat-3.5-Omni-435B-A28B",
            "GigaChat-3.5-432B-A28B",
        ],
        Source::Developers => &[
            "GigaChat-3-Ultra",
            "GigaChat-2-Max",
            "GigaChat-2-Pro",
            "GigaChat-2",
        ],
        Source::Mock => &[MOCK_MODEL],
        Source::Custom => &[],
    };
    ids.iter()
        .map(|id| model_capabilities(source, id, false))
        .collect()
}

fn model_priority(source: Source, name: &str) -> u8 {
    let name = name.to_ascii_lowercase();
    match source {
        Source::Studio => match name.as_str() {
            "gigachat-4-708b-a41b" => 0,
            "gigachat-4-37b-a4b" => 1,
            "gigachat-3.5-ultra-reasoning" => 2,
            "gigachat-3.5-432b-a28b" => 3,
            "gigachat-3-ultra" => 4,
            _ => 5,
        },
        Source::Developers => {
            if name.contains("ultra") {
                0
            } else if name.contains("max") {
                1
            } else if name.contains("pro") {
                2
            } else {
                3
            }
        }
        Source::Mock | Source::Custom => 0,
    }
}

fn loopback_host(host: Option<&str>) -> bool {
    matches!(host, Some("127.0.0.1" | "[::1]" | "localhost"))
}

pub(crate) fn local_endpoint(endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint).is_ok_and(|url| loopback_host(url.host_str()))
}

pub fn custom_endpoint(raw: Option<&str>) -> Result<String, String> {
    let raw = raw.unwrap_or_default().trim();
    let error = "Укажите адрес HTTPS или локальный HTTP без логина, пароля, параметров и фрагмента";
    let (scheme, address) = raw.split_once("://").ok_or(error)?;
    if raw.len() > 256 || raw.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\') {
        return Err(error.into());
    }
    let mut url = reqwest::Url::parse(raw).map_err(|_| error)?;
    if url.host_str().is_none()
        || (scheme != "https" && !(scheme == "http" && loopback_host(url.host_str())))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || address.split('/').next().is_some_and(|authority| authority.contains('@'))
    {
        return Err(error.into());
    }
    if scheme == "http" && url.host_str() == Some("localhost") {
        url.set_host(Some("127.0.0.1")).map_err(|_| error)?;
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn secret_header(scheme: &str, value: &str) -> Result<HeaderValue, String> {
    if value.is_empty() || value.len() > 8192 || !value.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err("Ключ имеет некорректный формат".into());
    }
    let value = if scheme.is_empty() { value.to_owned() } else { format!("{scheme} {value}") };
    let mut header = HeaderValue::from_str(&value)
        .map_err(|_| "Ключ имеет некорректный формат".to_string())?;
    header.set_sensitive(true);
    Ok(header)
}

fn completion_body(
    model: &str,
    messages: &[Value],
    source: Source,
    options: &Options,
    custom: CustomCapabilities,
) -> Result<Value, String> {
    let has_image = messages.iter().any(|message| {
        message["content"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|part| part["type"] == "image_url"))
    });
    let supports_vision = match source {
        Source::Studio => studio_snapshot_model(model),
        Source::Custom => custom.vision,
        _ => false,
    };
    if has_image && !supports_vision {
        return Err("Выбранная модель не поддерживает передачу изображений".into());
    }
    let mut body = json!({"model":model, "messages":messages, "stream":options.streaming});
    if matches!(source, Source::Studio | Source::Custom) && options.streaming {
        body["stream_options"] = json!({"include_usage":true});
    }
    if let Some(value) = options.temperature {
        if !(0.0..=2.0).contains(&value) {
            return Err("Temperature должна быть от 0 до 2".into());
        }
        body["temperature"] = json!(value);
    }
    if let Some(value) = options.top_p {
        if !(0.0..=1.0).contains(&value) {
            return Err("Top P должен быть от 0 до 1".into());
        }
        body["top_p"] = json!(value);
    }
    if let Some(value) = options.max_tokens {
        if value == 0 {
            return Err("Лимит токенов ответа должен быть положительным".into());
        }
        body["max_tokens"] = json!(value);
    }
    if let Some(value) = options
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if value.len() > 32
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        {
            return Err(
                "Уровень рассуждений должен быть коротким текстовым параметром модели".into(),
            );
        }
        if matches!(source, Source::Studio | Source::Developers) {
            body["reasoning_effort"] = json!(value);
        }
    }
    Ok(body)
}

async fn send_with_retry(
    make: impl Fn() -> RequestBuilder,
    budget: Option<&CompletionBudget<'_>>,
    kind: RequestKind,
) -> Result<(Response, Option<BudgetLease>), String> {
    for attempt in 0..MAX_ATTEMPTS {
        let mut lease = CompletionBudget::reserve(budget, kind).await?;
        let fallback = Duration::from_millis(450 * 2u64.pow(attempt));
        CompletionBudget::mark_sent(budget, &mut lease, kind);
        let delay = match make().send().await {
            Ok(response) => {
                let status = response.status().as_u16();
                if status == 429 {
                    CompletionBudget::record_rate_limit(budget);
                }
                if attempt + 1 == MAX_ATTEMPTS || !matches!(status, 429 | 500 | 502 | 503 | 504) {
                    return Ok((response, lease));
                }
                let requested = response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| retry_after(value, SystemTime::now()));
                if requested.is_some_and(|wait| wait > MAX_RETRY_WAIT) {
                    return Ok((response, lease));
                }
                requested.unwrap_or(fallback)
            }
            Err(error) if error.is_connect() && attempt + 1 < MAX_ATTEMPTS => fallback,
            Err(error) => return Err(network_error(&error)),
        };
        drop(lease);
        sleep(delay).await;
    }
    unreachable!("каждая последняя попытка возвращает ответ или ошибку")
}

fn retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    value
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
        .or_else(|| {
            let time = httpdate::parse_http_date(value).ok()?;
            Some(time.duration_since(now).unwrap_or_default())
        })
}

fn check_status(response: Response) -> Result<Response, String> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status().as_u16();
    let message = match status {
        400 | 422 => "Провайдер отклонил параметры запроса",
        401 => "Проверьте ключ и выбранный тип доступа",
        403 => "Ключу недоступна модель или операция",
        404 => "Провайдер не нашёл модель или операцию",
        413 => "Провайдер отклонил слишком большой запрос",
        429 => "Лимит запросов исчерпан. Повторите позже",
        500 | 502 | 503 | 504 => "Провайдер временно недоступен",
        _ => "Провайдер отклонил запрос",
    };
    Err(format!("HTTP {status}. {message}"))
}

fn network_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "Время ожидания ответа модели истекло".into()
    } else if error.is_connect() {
        "Не удалось подключиться к API. Проверьте сеть и системные сертификаты".into()
    } else {
        "Соединение с моделью прервано".into()
    }
}

async fn read_json(mut response: Response) -> Result<Value, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| network_error(&error))?
    {
        if bytes.len() + chunk.len() > MAX_JSON_BYTES {
            return Err("Ответ API модели превысил допустимый размер".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "API модели вернуло некорректный JSON".into())
}

async fn read_stream(
    mut response: Response,
    emit: &mut (dyn FnMut(String) + Send),
    anthropic: bool,
) -> Result<Reply, String> {
    let mut parser = SseParser { anthropic: anthropic.then(anthropic::StreamState::default), ..SseParser::default() };
    let mut transferred = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| network_error(&error))?
    {
        transferred += chunk.len();
        if transferred > MAX_STREAM_BYTES {
            return Err("Поток API модели превысил допустимый размер".into());
        }
        if parser.push(&chunk, emit)? {
            return Ok(parser.reply);
        }
    }
    parser.flush_event(emit)?;
    if !parser.finished {
        return Err("Поток модели прерван до завершения генерации".into());
    }
    Ok(parser.reply)
}

#[derive(Default)]
struct SseParser {
    line: Vec<u8>,
    event: Vec<u8>,
    reply: Reply,
    finished: bool,
    anthropic: Option<anthropic::StreamState>,
}

impl SseParser {
    fn push(
        &mut self,
        bytes: &[u8],
        emit: &mut (dyn FnMut(String) + Send),
    ) -> Result<bool, String> {
        for segment in bytes.split_inclusive(|byte| *byte == b'\n') {
            if self.line.len() + segment.len() > MAX_EVENT_BYTES {
                return Err("Событие потока API модели слишком велико".into());
            }
            self.line.extend_from_slice(segment);
            if segment.last() != Some(&b'\n') {
                continue;
            }

            let line = self.line.strip_suffix(b"\n").unwrap_or(&self.line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() {
                if self.flush_event(emit)? {
                    return Ok(true);
                }
            } else if let Some(data) = line.strip_prefix(b"data:") {
                if self.event.len() + data.len() + 1 > MAX_EVENT_BYTES {
                    return Err("Событие потока API модели слишком велико".into());
                }
                if !self.event.is_empty() {
                    self.event.push(b'\n');
                }
                self.event
                    .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
            }
            self.line.clear();
        }
        Ok(false)
    }

    fn flush_event(&mut self, emit: &mut (dyn FnMut(String) + Send)) -> Result<bool, String> {
        if self.event.is_empty() {
            return Ok(false);
        }
        if self.anthropic.is_none() && self.event.eq(b"[DONE]") {
            self.finished = true;
            return Ok(true);
        }
        let value = serde_json::from_slice(&self.event)
            .map_err(|_| "Поток API модели содержит некорректное событие".to_string())?;
        self.event.clear();
        if let Some(anthropic) = &mut self.anthropic {
            self.finished |= anthropic.event(&value, &mut self.reply, emit)?;
            return Ok(self.finished);
        }
        self.finished |= apply_completion(&value, true, &mut self.reply, emit)?;
        Ok(false)
    }
}

fn apply_completion(
    value: &Value,
    streaming: bool,
    reply: &mut Reply,
    emit: &mut (dyn FnMut(String) + Send),
) -> Result<bool, String> {
    if value.get("error").is_some_and(|error| !error.is_null())
        || value
            .get("error_details")
            .is_some_and(|error| !error.is_null())
    {
        return Err("Провайдер сообщил об ошибке генерации".into());
    }
    if let Some(tokens) = value.pointer("/usage/total_tokens").and_then(Value::as_u64) {
        reply.tokens = Some(tokens);
    }

    let choice = &value["choices"][0];
    let reason = choice["finish_reason"].as_str();
    if matches!(reason, Some("length" | "content_filter" | "blacklist")) {
        return Err("Модель остановила генерацию до полного ответа".into());
    }
    let message = if streaming {
        &choice["delta"]
    } else {
        &choice["message"]
    };
    if let Some(text) = message["content"].as_str().filter(|text| !text.is_empty()) {
        reply.text.push_str(text);
        emit(text.to_string());
    }
    if let Some(calls) = message["tool_calls"].as_array() {
        if calls.len() > 1
            || calls
                .first()
                .is_some_and(|call| call["index"].as_u64().unwrap_or(0) != 0)
        {
            return Err("Модель вернула несколько инструментов за шаг".into());
        }
        if let Some(call) = calls.first() {
            let native = reply.native_call.get_or_insert_with(NativeCall::default);
            if let Some(id) = call["id"].as_str() {
                native.id.push_str(id);
            }
            if let Some(name) = call["function"]["name"].as_str() {
                native.name.push_str(name);
            }
            if let Some(arguments) = call["function"]["arguments"].as_str() {
                native.arguments.push_str(arguments);
            }
            if native.id.len() > 256 || native.name.len() > 128 || native.arguments.len() > 48_000 {
                return Err("Вызов инструмента модели слишком велик".into());
            }
        }
    }
    Ok(reason.is_some_and(|reason| !reason.is_empty()))
}

fn office_fixture(format: &str, step: usize) -> String {
    let (format, create, edit) = match format {
        "DOCX" => ("docx",
            json!({"format":"docx","paragraphs":["Office acceptance document"],"table":[["Item","Quantity"],["Notebook","12"]]}),
            json!({"format":"docx","paragraphs":["Revision confirmed"]})),
        "XLSX" => ("xlsx",
            json!({"format":"xlsx","cells":[{"address":"A1","value":"Budget total"},{"address":"A2","value":2},{"address":"A3","value":3},{"address":"B1","formula":"=SUM(A2:A3)"}]}),
            json!({"format":"xlsx","cells":[{"address":"A3","value":7}]})),
        "PPTX" => ("pptx",
            json!({"format":"pptx","slides":[{"title":"Office acceptance","body":"First slide"},{"title":"Findings","body":"Second slide"}]}),
            json!({"format":"pptx","slides":[{"title":"Revision confirmed","body":"Third slide"}]})),
        _ => return json!({"final":"Неизвестный тестовый формат Office"}).to_string(),
    };
    let path = format!("{format}.{format}");
    match step {
        0 => json!({"tool":"office","action":"create","path":path,"content":create}),
        1 => json!({"tool":"office","action":"edit","path":path,"content":edit}),
        2 => json!({"tool":"office","action":"export_pdf","path":path,"output":format!("{format}.pdf")}),
        _ => json!({"final":"Контрольный сценарий Office завершён. Откройте файлы и результаты инструментов."}),
    }.to_string()
}

async fn mock_complete(
    model: &str,
    messages: &[Value],
    streaming: bool,
    emit: &mut (dyn FnMut(String) + Send),
) -> Result<Reply, String> {
    if model != MOCK_MODEL {
        return Err("HTTP 404. Тестовая модель не найдена".into());
    }
    let mut requests = messages
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| {
            message["content"].as_str().map(str::to_owned).or_else(|| {
                message["content"].as_array().and_then(|parts| {
                    parts
                        .iter()
                        .find_map(|p| p["text"].as_str().map(str::to_owned))
                })
            })
        });
    let first_task = requests.next().unwrap_or_default();
    let task = first_task.trim_start();
    let office_format = task.split_whitespace().next()
        .and_then(|word| word.strip_prefix("GIGA_OFFICE_FIXTURE_"))
        .or_else(|| task.rsplit_once(" [GIGA_OFFICE_FIXTURE_").and_then(|(_, tail)| tail.strip_suffix(']')));
    let text = if let Some(format) = office_format {
        office_fixture(format, requests.count())
    } else if task.starts_with("GIGA_FIXTURE_TEST") || task.ends_with("[GIGA_FIXTURE_TEST]") {
        match requests.count() {
            0 => r#"{"tool":"read","path":"answer.txt"}"#.into(),
            1 => r#"{"tool":"replace","path":"answer.txt","old":"bad","new":"good"}"#.into(),
            2 => r#"{"tool":"check","name":"python_test"}"#.into(),
            _ => r#"{"final":"Тестовый сценарий обработан. Откройте журнал для проверки результата команды."}"#.into(),
        }
    } else if task.starts_with("GIGA_RETRY_FIXTURE") {
        match requests.count() {
            0 | 3 => r#"{"tool":"check","name":"python_test"}"#.into(),
            1 => r#"{"tool":"read","path":"answer.txt"}"#.into(),
            2 => r#"{"tool":"replace","path":"answer.txt","old":"bad","new":"good"}"#.into(),
            _ => r#"{"final":"В журнале доступны исходная ошибка и результат повторной проверки"}"#
                .into(),
        }
    } else if task.starts_with("GIGA_PHASE3_FIXTURE") || task.ends_with("[GIGA_PHASE3_FIXTURE]") {
        match requests.count() {
            0 => r#"{"tool":"plan","title":"Проверить и исправить данные","status":"in_progress"}"#.into(),
            1 | 4 => r#"{"tool":"check","name":"python_test"}"#.into(),
            2 => r#"{"tool":"move","from":"answer.txt","to":"original.txt"}"#.into(),
            3 => r#"{"tool":"write","path":"answer.txt","text":"good\n"}"#.into(),
            5 => r#"{"tool":"browser","steps":[{"type":"navigate","path":"/"},{"type":"snapshot"},{"type":"click","role":"button","name":"Apply"},{"type":"expect_text","role":"heading","text":"Applied"}]}"#.into(),
            _ => r#"{"final":"Сценарий третьего этапа завершён"}"#.into(),
        }
    } else if task.starts_with("GIGA_TERMINAL_FIXTURE") {
        match requests.count() {
            0 => r#"{"tool":"terminal","name":"node_version"}"#.into(),
            _ => r#"{"final":"Команда терминала выполнена"}"#.into(),
        }
    } else if task.starts_with("GIGA_LOOP_FIXTURE") {
        if requests.count() % 2 == 0 {
            r#"{"tool":"read","path":"answer.txt"}"#.into()
        } else {
            r#"{"tool":"list","path":"."}"#.into()
        }
    } else if task.starts_with("GIGA_CANCEL_TEST") {
        sleep(Duration::from_secs(30)).await;
        r#"{"final":"Тест ожидания завершён"}"#.into()
    } else if task.starts_with("GIGA_RATE_TEST") {
        return Err("HTTP 429. Тестовый лимит запросов исчерпан".into());
    } else if task.starts_with("GIGA_ERROR_TEST") {
        return Err("HTTP 503. Тестовый провайдер временно недоступен".into());
    } else {
        let message = "Локальный тестовый провайдер ответил без обращения к сети.";
        if messages.iter().any(|entry| {
            entry["role"] == "system"
                && entry["content"].as_str().is_some_and(|content| {
                    content.contains("\"tool\"") && content.contains("\"final\"")
                })
        }) {
            json!({"final":message}).to_string()
        } else {
            message.to_string()
        }
    };
    if streaming {
        let mut start = 0;
        for (index, (position, _)) in text.char_indices().enumerate() {
            if index != 0 && index % 16 == 0 {
                emit(text[start..position].to_string());
                start = position;
                sleep(Duration::from_millis(18)).await;
            }
        }
        emit(text[start..].to_string());
    } else {
        emit(text.clone());
    }
    Ok(Reply {
        text,
        ..Reply::default()
    })
}

#[cfg(test)]
#[path = "provider/tests.rs"]
mod tests;
