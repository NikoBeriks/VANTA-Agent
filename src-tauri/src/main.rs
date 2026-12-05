#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod provider_catalog_desktop;
mod artifact_desktop;
mod startup;

use giga_harness::{
    agent::{self, ConfirmDecision, ConfirmRequest, ContextPreview, Mode},
    checks, computer,
    extensions::{
        self,
        catalog::{self, CatalogEntry},
        contracts::{self, ContractsBundle, HookSpec, PluginManifest, SubagentSpec, WorkflowSpec},
        hooks_engine::{HookLogEntry, HookRule, HooksEngine},
        mcp_manager::{self, McpLogEntry, McpServerInput, McpServerView},
        orchestrator::{
            GigaOrchestrator, OrchestrationMode, OrchestratorConfig, OrchestratorLogEntry,
            OrchestratorSession,
        },
        plugin_runtime::{self, PluginLogEntry, PluginRecord, PluginRuntime, PluginRuntimeManifest},
        router::{self, RouteRequest, SkillRouteResult},
        skills::{self, ExtensionPermissions, SkillDetail, SkillRecord},
        subagent_runtime::{SubagentProfile, SubagentRuntime},
        workflow_engine::{self, WorkflowDefinition, WorkflowEngine, WorkflowLogEntry, WorkflowRunState},
    },
    provider::{
        custom_endpoint, validate_model_name, CustomCapabilities, ModelInfo, Provider, Source,
    },
    store::{self, PermissionProfile, Run, Settings, Store, StudioKeyProfile},
    vision::{ImageInput, Images},
    workspace::{GitFileDiff, Workspace},
};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tauri::{Emitter, Manager, State};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone)]
struct Desktop {
    store: Store,
    session: Arc<Mutex<Session>>,
    _instance: Arc<Mutex<Option<startup::InstanceGuard>>>,
}
#[derive(Default)]
struct Session {
    active: Option<(String, CancellationToken)>,
    provider: Option<Provider>,
    connecting: bool,
    target: Option<computer::Target>,
    pending_confirm: HashMap<String, oneshot::Sender<ConfirmDecision>>,
    orch_cancel: Option<CancellationToken>,
    orch_instance: Option<GigaOrchestrator>,
    wf_cancel: Option<CancellationToken>,
    wf_instance: Option<WorkflowEngine>,
}

#[derive(Serialize)]
struct Boot {
    settings: Settings,
    runs: Vec<serde_json::Value>,
    connected: bool,
    models: Vec<String>,
    vision_models: Vec<String>,
    tool_models: Vec<String>,
}
#[derive(Serialize)]
struct Connected {
    models: Vec<String>,
    recommended: String,
    settings: Settings,
    vision_models: Vec<String>,
    tool_models: Vec<String>,
}

struct ConnectionChange(Arc<Mutex<Session>>);

impl ConnectionChange {
    fn begin(desktop: &Desktop) -> Result<Self, String> {
        let mut session = desktop.session.lock().map_err(|e| e.to_string())?;
        if session.connecting
            || session.active.is_some()
            || session.orch_cancel.is_some()
            || session.wf_cancel.is_some()
        {
            return Err("Дождитесь завершения текущей операции".into());
        }
        session.connecting = true;
        Ok(Self(desktop.session.clone()))
    }
}

impl Drop for ConnectionChange {
    fn drop(&mut self) {
        if let Ok(mut session) = self.0.lock() {
            session.connecting = false;
        }
    }
}

#[tauri::command]
fn bootstrap(state: State<'_, Desktop>) -> Result<Boot, String> {
    let (settings, models, connected) = state.store.settings()?;
    let vision_models = vision_models(&settings, &models);
    let tool_models = tool_models(&settings, &models);
    Ok(Boot {
        settings,
        runs: state.store.recent_views()?,
        connected,
        models,
        vision_models,
        tool_models,
    })
}

#[tauri::command]
async fn search_history(query: String, state: State<'_, Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.search_history(&query, 250))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
fn open_history_run(id: String, state: State<'_, Desktop>) -> Result<serde_json::Value, String> {
    Ok(state.store.get_run(&id)?.view())
}

#[tauri::command]
async fn connect(
    source: Source,
    key: String,
    scope: Option<String>,
    custom_base_url: Option<String>,
    custom_model: Option<String>,
    custom_capabilities: Option<CustomCapabilities>,
    state: State<'_, Desktop>,
) -> Result<Connected, String> {
    let _change = ConnectionChange::begin(&state)?;
    let (mut settings, _, _) = state.store.settings()?;
    settings.source = source;
    if source == Source::Developers {
        if let Some(scope) = scope {
            settings.scope = scope;
        }
    }
    if source == Source::Custom {
        let endpoint = custom_endpoint(
            custom_base_url.as_deref().or(settings.custom_base_url.as_deref()),
        )?;
        if settings.custom_base_url.as_deref() != Some(&endpoint) {
            settings.custom_profile.clear();
        }
        settings.custom_base_url = Some(endpoint);
    }

    let key = key.trim();
    let (provider, models, recommended) = if key.is_empty() && source != Source::Mock {
        let models = state.store.activate_connection(&settings)?;
        let (saved, _, _) = state.store.settings()?;
        (None, models, saved.model)
    } else {
        if source == Source::Custom {
            settings.model =
                validate_model_name(custom_model.as_deref().unwrap_or_default())?.into();
            settings.custom_capabilities = custom_capabilities.unwrap_or_default();
        }
        state.store.validate_custom_key(&settings, key)?;
        let (provider, models) = if source == Source::Studio {
            let client = state.store.studio_key_provider(None, Some(key.to_owned()))?;
            (None, client.validated_studio_models().await?)
        } else {
            let client = Provider::new_with_base(
                source,
                key.to_owned(),
                Some(settings.scope.clone()),
                settings.custom_base_url.clone(),
            )?
            .with_custom_capabilities(settings.custom_capabilities);
            let models = if source == Source::Custom {
                settings.validate_generation_cost()?;
                client.validate_custom_model(&settings.model).await?;
                vec![settings.model.clone()]
            } else {
                client.models().await?
            };
            (Some(client), models)
        };
        let recommended = models.first().ok_or("Провайдер вернул пустой список моделей")?.clone();
        settings.model = recommended.clone();
        let secret = (source != Source::Mock).then_some(key);
        state.store.save_connection(&settings, &models, secret)?;
        (provider, models, recommended)
    };
    state.session.lock().map_err(|e| e.to_string())?.provider = provider;
    let (settings, _, _) = state.store.settings()?;
    Ok(Connected {
        vision_models: vision_models(&settings, &models),
        tool_models: tool_models(&settings, &models),
        settings,
        models,
        recommended,
    })
}

fn vision_models(settings: &Settings, models: &[String]) -> Vec<String> {
    models
        .iter()
        .filter(|model| settings.model_info(model).supports_vision)
        .cloned()
        .collect()
}

fn tool_models(settings: &Settings, models: &[String]) -> Vec<String> {
    models
        .iter()
        .filter(|model| settings.model_info(model).supports_tools)
        .cloned()
        .collect()
}

fn validate_image_model(
    settings: &Settings,
    models: &[String],
    connected: bool,
) -> Result<(), String> {
    if connected
        && models.contains(&settings.model)
        && settings.model_info(&settings.model).supports_vision
    {
        return Ok(());
    }
    Err("Выберите подключённую модель с поддержкой изображений".into())
}

fn confirm_image_transfer(
    window: &tauri::WebviewWindow,
    provider: &str,
    model: &str,
    count: usize,
    task: bool,
) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO,
    };

    let scope = if task { "в запросах этой задачи" } else { "в запросе анализа снимка" };
    let prompt = format!(
        "Отправить изображения ({count}) в {provider} — {model} {scope}?\n\nПроверьте предпросмотр. Все видимые на изображениях данные будут переданы внешнему API."
    );
    let text: Vec<_> = prompt.encode_utf16().chain([0]).collect();
    let title: Vec<_> = "Giga Harness · Передача изображений".encode_utf16().chain([0]).collect();
    let owner = window.hwnd().map_err(|_| "Окно подтверждения недоступно")?;
    // The UTF-16 buffers and owner HWND remain valid for the modal call.
    let result = unsafe {
        MessageBoxW(
            owner.0,
            text.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    };
    if result == IDYES {
        Ok(())
    } else {
        Err("Отправка изображений отменена".into())
    }
}

#[tauri::command]
fn studio_keys(state: State<'_, Desktop>) -> Result<Vec<StudioKeyProfile>, String> {
    state.store.studio_keys()
}

#[tauri::command]
async fn studio_key_add(
    name: String,
    key: String,
    state: State<'_, Desktop>,
) -> Result<Vec<StudioKeyProfile>, String> {
    let _change = ConnectionChange::begin(&state)?;
    let models = state
        .store
        .studio_key_provider(None, Some(key.trim().to_owned()))?
        .validated_studio_models()
        .await?;
    state.store.add_studio_key(&name, &key, &models)?;
    state.store.studio_keys()
}

#[tauri::command]
async fn studio_key_check(
    id: String,
    state: State<'_, Desktop>,
) -> Result<Vec<StudioKeyProfile>, String> {
    let _change = ConnectionChange::begin(&state)?;
    let models = state
        .store
        .studio_key_provider(Some(&id), None)?
        .validated_studio_models()
        .await?;
    state.store.update_checked_studio_key(&id, &models)?;
    state.store.studio_keys()
}

#[tauri::command]
fn studio_key_rename(
    id: String,
    name: String,
    state: State<'_, Desktop>,
) -> Result<Vec<StudioKeyProfile>, String> {
    let _change = ConnectionChange::begin(&state)?;
    state.store.rename_studio_key(&id, &name)?;
    state.store.studio_keys()
}

#[tauri::command]
fn studio_key_primary(
    id: String,
    state: State<'_, Desktop>,
) -> Result<Vec<StudioKeyProfile>, String> {
    let _change = ConnectionChange::begin(&state)?;
    state.store.make_studio_key_primary(&id)?;
    state.store.studio_keys()
}

#[tauri::command]
fn studio_key_remove(
    id: String,
    state: State<'_, Desktop>,
) -> Result<Vec<StudioKeyProfile>, String> {
    let _change = ConnectionChange::begin(&state)?;
    state.store.remove_studio_key(&id)?;
    state.store.studio_keys()
}

#[tauri::command]
async fn model_catalog(state: State<'_, Desktop>) -> Result<Vec<ModelInfo>, String> {
    let (settings, models, connected) = state.store.settings()?;
    if !connected {
        return Err("Подключите провайдер и модель в настройках".into());
    }
    if settings.source == Source::Studio {
        return state
            .store
            .studio_key_provider(None, None)?
            .model_catalog()
            .await;
    }
    if settings.source == Source::Custom {
        return Ok(models
            .iter()
            .map(|model| settings.model_info(model))
            .collect());
    }
    let provider = {
        let session = state.session.lock().map_err(|e| e.to_string())?;
        session.provider.clone()
    };
    let provider = match provider {
        Some(provider) => provider,
        None => {
            let client = state.store.configured_provider(&settings, None)?;
            state.session.lock().map_err(|e| e.to_string())?.provider = Some(client.clone());
            client
        }
    };
    provider.model_catalog().await
}

#[tauri::command]
fn save_settings(mut settings: Settings, state: State<'_, Desktop>) -> Result<(), String> {
    let session = state.session.lock().map_err(|e| e.to_string())?;
    if session.connecting {
        return Err("Подключение ещё выполняется".into());
    }
    let (old, models, connected) = state.store.settings()?;
    if (settings.project_memory_enabled != old.project_memory_enabled || settings.free_first != old.free_first
        || settings.free_only != old.free_only)
        && (session.active.is_some() || session.orch_cancel.is_some() || session.wf_cancel.is_some())
    {
        return Err("Дождитесь завершения активной задачи".into());
    }
    settings.source = old.source;
    settings.scope = old.scope;
    settings.custom_base_url = old.custom_base_url;
    settings.custom_capabilities = old.custom_capabilities;
    if settings.max_steps == 0 {
        settings.max_steps = store::default_max_steps();
    }
    if settings.token_limit == 0 {
        settings.token_limit = store::default_token_limit();
    }
    agent::validate_budgets(Some(settings.max_steps), Some(settings.token_limit), None)?;
    if connected && !models.contains(&settings.model) {
        return Err("Модель отсутствует в каталоге подключения".into());
    }
    if !settings.workspace.is_empty() {
        Workspace::new(&settings.workspace)?;
        settings
            .recent_workspaces
            .retain(|w| w != &settings.workspace);
        settings
            .recent_workspaces
            .insert(0, settings.workspace.clone());
        settings.recent_workspaces.truncate(10);
    }
    if settings
        .options
        .temperature
        .is_some_and(|x| !(0.0..=2.0).contains(&x))
        || settings
            .options
            .top_p
            .is_some_and(|x| !(0.0..=1.0).contains(&x))
        || settings
            .options
            .max_tokens
            .is_some_and(|x| !(1..=16_384).contains(&x))
    {
        return Err("Проверьте параметры генерации".into());
    }
    state.store.save_settings(&settings)
}

#[tauri::command]
async fn choose_workspace() -> Result<Option<String>, String> {
    Ok(rfd::AsyncFileDialog::new()
        .set_title("Выберите рабочую папку")
        .pick_folder()
        .await
        .map(|folder| folder.path().to_string_lossy().into_owned()))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn start_task(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    task: String,
    attachment_context: Option<String>,
    mode: Mode,
    allow_checks: bool,
    resume_id: Option<String>,
    chat_parent: Option<String>,
    allow_commands: Option<bool>,
    allow_git_write: Option<bool>,
    confirm_interactive: Option<bool>,
    extra_steps: Option<u32>,
    extra_tokens: Option<u64>,
    continuation_note: Option<String>,
    allow_computer: Option<bool>,
    allow_browser: Option<bool>,
    browser_origin: Option<String>,
    allow_mcp: Option<bool>,
    studio_key_id: Option<String>,
    selected_skills: Option<Vec<String>>,
    excluded_skills: Option<Vec<String>>,
    images: Option<Vec<ImageInput>>,
    state: State<'_, Desktop>,
) -> Result<String, String> {
    let store = state.store.clone();
    let input = images.unwrap_or_default();
    let (images, consented_model) = if input.is_empty() {
        (Images::default(), None)
    } else {
        if resume_id.is_some() || matches!(mode, Mode::Worker | Mode::Computer) {
            return Err(
                "Изображения можно передать только при запуске новой задачи в Desktop".into(),
            );
        }
        let _consent = ConnectionChange::begin(&state)?;
        let (settings, models, connected) = store.settings()?;
        settings.validate_generation_cost()?;
        validate_image_model(&settings, &models, connected)?;
        let images = Images::prepare(input)?;
        let provider = settings
            .custom_base_url
            .as_deref()
            .filter(|_| settings.source == Source::Custom)
            .unwrap_or("AI Studio");
        confirm_image_transfer(&window, provider, &settings.model, images.len(), true)?;
        (images, Some((settings.provider_identity(), settings.model)))
    };
    let mut session = state.session.lock().map_err(|e| e.to_string())?;
    if session.connecting
        || session.active.is_some()
        || session.orch_cancel.is_some()
        || session.wf_cancel.is_some()
    {
        return Err("Дождитесь завершения текущей операции".into());
    }
    let (settings, models, connected) = store.settings()?;
    if let Some((provider, model)) = consented_model {
        validate_image_model(&settings, &models, connected)?;
        if settings.model != model || settings.provider_identity() != provider {
            return Err("Модель изменилась. Подтвердите отправку для новой модели".into());
        }
    }
    if !connected {
        return Err("Подключите провайдер и модель в настройках".into());
    }
    settings.validate_generation_cost()?;
    if mode == Mode::Worker {
        return Err("Используйте giga-worker.exe для внешних задач".into());
    }
    if mode == Mode::Computer {
        return Err("Откройте панель управления Windows".into());
    }
    let resuming = resume_id.is_some();
    if !resuming {
        agent::validate_task(&task)?;
    }
    if resuming && studio_key_id.is_some() {
        return Err("При продолжении используется профиль исходной задачи".into());
    }
    let allow_computer = allow_computer.unwrap_or(false);
    let allow_browser = allow_browser.unwrap_or(false);
    let allow_mcp = allow_mcp.unwrap_or(false);
    let has_external_tools = allow_computer || allow_browser || allow_mcp;
    let previous = resume_id.as_deref().map(|id| store.get_run(id)).transpose()?;
    let execution_mode = match previous.as_ref() {
        Some(previous) => previous.execution_mode(),
        None if mode == Mode::Auto => agent::automatic_mode(&settings, &task, has_external_tools)?,
        None => mode,
    };
    let chat_parent = if mode == Mode::Auto && execution_mode == Mode::Agent && !resuming {
        None
    } else {
        chat_parent
    };
    if chat_parent.is_some() && (execution_mode != Mode::Chat || resuming) {
        return Err("Предыдущий ответ относится только к новому сообщению в чате".into());
    }
    if settings.source == Source::Custom
        && !settings.model_info(&settings.model).supports_tools
        && (allow_computer || allow_browser || allow_mcp || allow_checks
            || allow_commands.unwrap_or(false) || allow_git_write.unwrap_or(false))
    {
        return Err("Инструменты выключены в профиле совместимого API".into());
    }
    if has_external_tools
        && (execution_mode != Mode::Agent || settings.permission_profile == PermissionProfile::ReadOnly)
    {
        return Err(
            "Внешние инструменты доступны в режиме агента с разрешениями на действия".into(),
        );
    }
    if !resuming && (extra_steps.is_some() || extra_tokens.is_some() || continuation_note.is_some())
    {
        return Err("Дополнительный бюджет и уточнение относятся к продолжению задачи".into());
    }
    agent::validate_budgets(extra_steps, extra_tokens, continuation_note.as_deref())?;
    let mut run = if let Some(previous) = previous {
        if previous.mode != mode
            || (!previous.managed_workspace && execution_mode != Mode::Chat && previous.workspace != settings.workspace)
            || !previous.resumable()
            || previous
                .provider_identity
                .as_ref()
                .is_some_and(|identity| identity != &settings.provider_identity())
        {
            return Err("Эту задачу нельзя продолжить с текущими настройками".into());
        }
        previous
    } else {
        let task = match attachment_context {
            Some(context) if !context.is_empty() => format!("{task}\n\n--- Контекст из приложенных файлов ---\n{context}"),
            _ => task,
        };
        agent::validate_task(&task)?;
        let keys = store.redaction_keys()?;
        let mut run = Run::new(
            agent::scrub_with_keys(&task, &keys, 32_000),
            mode,
            if execution_mode == Mode::Chat { String::new() } else { settings.workspace.clone() },
        );
        run.auto_execution_mode = (mode == Mode::Auto).then_some(execution_mode);
        run.studio_key_id = if settings.source == Source::Studio && studio_key_id.is_none() {
            Some(store.studio_primary_key_id()?)
        } else {
            studio_key_id
        };
        run.chat_parent = chat_parent;
        run.selected_skills =
            extensions::validate_skill_selection(selected_skills.unwrap_or_default())?;
        run.excluded_skills =
            extensions::validate_skill_selection(excluded_skills.unwrap_or_default())?;
        run
    };
    if run.chat_parent.is_some() {
        store.chat_history(&run, &settings)?;
    }
    let managed = if execution_mode != Mode::Chat && (run.managed_workspace || (!resuming && run.workspace.is_empty())) {
        let area = store.managed_workspace(&run.id, !resuming)?;
        if resuming && area.path != run.workspace {
            return Err("Путь изолированной рабочей папки изменился".into());
        }
        run.workspace.clone_from(&area.path);
        run.managed_workspace = true;
        Some(area)
    } else {
        None
    };
    agent::validate_mode(execution_mode, &run.workspace)?;
    let lease = if execution_mode == Mode::Chat { None } else { Some(store::workspace_lease(&run.workspace)?) };
    let provider = if settings.source == Source::Studio || run.studio_key_id.is_some() {
        store.configured_provider(&settings, run.studio_key_id.as_deref())?
    } else {
        match session.provider.clone() {
            Some(provider) => provider,
            None => {
                let client = store.configured_provider(&settings, None)?;
                session.provider = Some(client.clone());
                client
            }
        }
    };
    let mut execution = agent::Execution::current_process(
        allow_checks && !run.managed_workspace && settings.permission_profile != PermissionProfile::ReadOnly,
    )?;
    if mode == Mode::Agent && !run.managed_workspace {
        execution = execution.with_local_extensions(&store)?;
    }
    execution.extra_steps = extra_steps;
    execution.extra_tokens = extra_tokens;
    execution.continuation_note = continuation_note;
    execution.images = images;
    if allow_computer {
        execution.computer = Some(
            session
                .target
                .clone()
                .ok_or("Сначала выберите окно Windows")?,
        );
    }
    if allow_browser {
        execution.browser = Some(giga_harness::browser::Browser::from_environment(
            &run.workspace,
            browser_origin.as_deref(),
            app.path()
                .resource_dir()
                .ok()
                .map(|directory| directory.join("browser/browser-test.mjs")),
        )?);
    }
    if allow_mcp {
        execution.mcp = match mcp_manager::build_runtime_mcp(&store, &run.workspace)? {
            Some(mcp) => Some(mcp),
            None => Some(giga_harness::mcp::Mcp::from_environment(
                &run.workspace,
            )?),
        };
    }
    match settings.permission_profile {
        PermissionProfile::ReadOnly => {
            execution.allow_checks = false;
            execution.allow_commands = false;
            execution.allow_git_write = false;
        }
        PermissionProfile::Workspace => {
            execution.allow_commands = allow_commands.unwrap_or(false);
            execution.allow_git_write = allow_git_write.unwrap_or(false);
        }
        PermissionProfile::Extended | PermissionProfile::Trusted => {
            execution.allow_commands = allow_commands.unwrap_or(mode != Mode::Auto);
            execution.allow_git_write = allow_git_write.unwrap_or(mode != Mode::Auto);
        }
    }
    if run.managed_workspace {
        execution.allow_commands = false;
        execution.allow_git_write = false;
    }
    let desktop = state.inner().clone();
    if allow_computer
        || allow_browser
        || allow_mcp
        || (confirm_interactive.unwrap_or(false)
            && settings.permission_profile != PermissionProfile::Trusted)
    {
        let app_confirm = app.clone();
        let desktop_confirm = desktop.clone();
        execution.confirm = Some(Arc::new(move |request: ConfirmRequest| {
            let app_emit = app_confirm.clone();
            let desktop_ref = desktop_confirm.clone();
            Box::pin(async move {
                let request_id = Uuid::new_v4().to_string();
                let (tx, rx) = oneshot::channel();
                {
                    let Ok(mut guard) = desktop_ref.session.lock() else {
                        return ConfirmDecision::Deny("Ошибка блокировки сессии".into());
                    };
                    guard.pending_confirm.insert(request_id.clone(), tx);
                }
                #[derive(Serialize, Clone)]
                struct ConfirmPayload {
                    id: String,
                    request: ConfirmRequest,
                }
                if app_emit
                    .emit(
                        "giga:confirm",
                        ConfirmPayload {
                            id: request_id.clone(),
                            request,
                        },
                    )
                    .is_err()
                {
                    if let Ok(mut guard) = desktop_ref.session.lock() {
                        guard.pending_confirm.remove(&request_id);
                    }
                    return ConfirmDecision::Deny("Не удалось запросить подтверждение".into());
                }
                let result = rx.await.unwrap_or_else(|_| {
                    ConfirmDecision::Deny("Запрос подтверждения отменён".into())
                });
                if let Ok(mut guard) = desktop_ref.session.lock() {
                    guard.pending_confirm.remove(&request_id);
                }
                result
            })
        }));
    }
    let mut pending = run.clone();
    pending.status = "running".into();
    store.save_run(&pending)?;
    let id = run.id.clone();
    let cancel = CancellationToken::new();
    session.active = Some((id.clone(), cancel.clone()));
    tauri::async_runtime::spawn(async move {
        if run.mode == Mode::Auto {
            let _ = app.emit("giga:event", store::Event {
                id: run.id.clone(),
                kind: "task_policy".into(),
                text: serde_json::json!({
                    "execution_mode": execution_mode,
                    "managed_workspace": run.managed_workspace,
                    "chat_parent": run.chat_parent,
                }).to_string(),
            });
        }
        let mut terminal_event = None;
        {
            let _managed = managed;
            let _lease = lease;
            let mut notify = |event: store::Event| {
                if matches!(
                    event.kind.as_str(),
                    "final" | "paused" | "cancelled" | "error"
                ) {
                    terminal_event = Some(event);
                } else {
                    let _ = app.emit("giga:event", event);
                }
            };
            agent::execute(
                &store,
                run,
                &settings,
                provider,
                execution,
                cancel,
                &mut notify,
            )
            .await;
        }
        if let Ok(mut session) = desktop.session.lock() {
            session.active = None;
            session.pending_confirm.clear();
        }
        if let Some(event) = terminal_event {
            let _ = app.emit("giga:event", event);
        }
    });
    Ok(id)
}

#[tauri::command]
fn confirm_action(
    request_id: String,
    decision: ConfirmDecision,
    state: State<'_, Desktop>,
) -> Result<(), String> {
    let mut session = state.session.lock().map_err(|e| e.to_string())?;
    let tx = session
        .pending_confirm
        .remove(&request_id)
        .ok_or("Запрос подтверждения не найден или уже завершён")?;
    let _ = tx.send(decision);
    Ok(())
}

#[tauri::command]
fn cancel_task(id: String, state: State<'_, Desktop>) -> Result<(), String> {
    let mut session = state.session.lock().map_err(|e| e.to_string())?;
    if let Some((active, token)) = &session.active {
        if active == &id {
            token.cancel();
            for (_, tx) in session.pending_confirm.drain() {
                let _ = tx.send(ConfirmDecision::Deny("Задача остановлена".into()));
            }
        }
    }
    Ok(())
}

#[tauri::command]
async fn git_view(action: String, state: State<'_, Desktop>) -> Result<String, String> {
    let (settings, _, _) = state.store.settings()?;
    let result = Workspace::git(&settings.workspace, &action).await?;
    let keys = state.store.redaction_keys()?;
    Ok(agent::scrub_with_keys(&result, &keys, 64_000))
}

#[tauri::command]
async fn git_diff_files(state: State<'_, Desktop>) -> Result<Vec<GitFileDiff>, String> {
    let (settings, _, _) = state.store.settings()?;
    let mut diffs = Workspace::git_diff_files(&settings.workspace).await?;
    let keys = state.store.redaction_keys()?;
    for item in &mut diffs {
        item.diff = agent::scrub_with_keys(&item.diff, &keys, 48_000);
    }
    Ok(diffs)
}

#[tauri::command]
fn get_memory(workspace: Option<String>, state: State<'_, Desktop>) -> Result<String, String> {
    let target = match workspace {
        Some(path) => path,
        None => state.store.settings()?.0.workspace,
    };
    state.store.get_memory(&target)
}

#[tauri::command]
fn delete_project_memory(state: State<'_, Desktop>) -> Result<(), String> {
    let session = state.session.lock().map_err(|error| error.to_string())?;
    if session.active.is_some() || session.orch_cancel.is_some() || session.wf_cancel.is_some() {
        return Err("Дождитесь завершения активной задачи".into());
    }
    let settings = state.store.settings()?.0;
    state.store.delete_project_memory(&settings.workspace)
}

#[tauri::command]
fn save_memory(
    content: String,
    workspace: Option<String>,
    state: State<'_, Desktop>,
) -> Result<(), String> {
    let target = match workspace {
        Some(path) => path,
        None => state.store.settings()?.0.workspace,
    };
    state.store.save_memory(&target, &content)
}

#[tauri::command]
fn context_preview(
    run_id: Option<String>,
    state: State<'_, Desktop>,
) -> Result<ContextPreview, String> {
    let (settings, _, _) = state.store.settings()?;
    let run = match run_id {
        Some(id) => Some(state.store.get_run(&id)?),
        None => None,
    };
    Ok(agent::preview_context(
        &state.store,
        &settings,
        run.as_ref(),
    ))
}

#[tauri::command]
fn undo_task(id: String, state: State<'_, Desktop>) -> Result<String, String> {
    let session = state.session.lock().map_err(|e| e.to_string())?;
    if session.active.is_some() {
        return Err("Остановите текущую задачу перед откатом".into());
    }
    let mut run = state.store.get_run(&id)?;
    let (settings, _, _) = state.store.settings()?;
    let managed = run.managed_workspace.then(|| state.store.managed_workspace(&run.id, false)).transpose()?;
    let authorized_workspace = managed.as_ref().map_or(settings.workspace.as_str(), |area| area.path.as_str());
    if run.workspace != authorized_workspace {
        return Err("Откройте рабочую папку этой задачи".into());
    }
    let _lease = store::workspace_lease(authorized_workspace)?;
    run.recover_file_change(&state.store)?;
    if run.changes.is_empty() {
        return Err("В журнале задачи нет правок для восстановления".into());
    }
    let result = Workspace::undo(&run.workspace, &run.changes)?;
    run.changes.clear();
    state.store.save_run(&run)?;
    Ok(result)
}

fn main() {
    if let Some(code) = checks::helper() {
        std::process::exit(code);
    }

    let root = match store::default_dir() {
        Ok(dir) => dir,
        Err(err) => {
            startup::report_fatal("Giga Harness — ошибка запуска", &err);
            std::process::exit(1);
        }
    };
    startup::init_diagnostics(&root);

    let workspace_arg = std::env::args()
        .skip(1)
        .find_map(|arg| arg.strip_prefix("--workspace=").map(str::to_owned));

    let instance_guard = match startup::acquire_instance(&root, workspace_arg.as_deref()) {
        Ok(startup::InstanceOutcome::Acquired(guard)) => Arc::new(Mutex::new(Some(guard))),
        Ok(startup::InstanceOutcome::ExistingHandled) => return,
        Err(err) => {
            startup::report_fatal("Giga Harness — запуск заблокирован", &err);
            std::process::exit(1);
        }
    };

    let setup_root = root.clone();
    let setup_guard = instance_guard.clone();
    let setup_workspace = workspace_arg.clone();

    let exit_guard = instance_guard.clone();
    let build_result = tauri::Builder::default()
        .setup(move |app| {
            let store = Store::open(setup_root.join("state.sqlite3"))?;
            if let Some(workspace) = setup_workspace.as_deref() {
                Workspace::new(workspace)?;
                let (mut settings, _, _) = store.settings()?;
                settings.workspace = workspace.to_owned();
                store.save_settings(&settings)?;
            }
            store.mark_interrupted()?;
            app.manage(Desktop {
                store,
                session: Arc::default(),
                _instance: setup_guard.clone(),
            });
            let config = app
                .config()
                .app
                .windows
                .first()
                .ok_or("Не настроено главное окно")?;
            let window = tauri::WebviewWindowBuilder::from_config(app, config)?
                .visible(true)
                .data_directory(setup_root.join("WebView"))
                .build()
                .map_err(|err| {
                    format!(
                        "Не удалось создать окно интерфейса WebView2: {err}\n\nПроверьте наличие Microsoft Edge WebView2 Runtime и доступ к папке {}",
                        setup_root.join("WebView").display()
                    )
                })?;
            if let Some(hwnd) = startup::ensure_window_visible(&window) {
                if let Ok(mut guard) = setup_guard.lock() {
                    if let Some(inner) = guard.as_mut() {
                        inner.set_hwnd(hwnd);
                    }
                }
            }
            startup::mark_window_ready();
            startup::log_message("Главное окно создано и показано");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            provider_catalog_desktop::provider_presets,
            provider_catalog_desktop::gemini_model_metadata,
            provider_catalog_desktop::provider_profiles,
            provider_catalog_desktop::connect_catalog,
            provider_catalog_desktop::select_provider_profile,
            bootstrap,
            search_history,
            open_history_run,
            connect,
            model_catalog,
            studio_keys,
            studio_key_add,
            studio_key_check,
            studio_key_rename,
            studio_key_primary,
            studio_key_remove,
            save_settings,
            choose_workspace,
            start_task,
            confirm_action,
            cancel_task,
            git_view,
            git_diff_files,
            undo_task,
            artifact_desktop::artifact_action,
            get_memory,
            delete_project_memory,
            save_memory,
            context_preview,
            computer_windows,
            computer_select,
            computer_clear,
            computer_monitors,
            computer_capture,
            computer_capture_window,
            computer_analyze_snapshot,
            computer_input,
            computer_point,
            computer_launch,
            computer_inspect,
            computer_invoke,
            computer_set_value,
            ext_skills_list,
            ext_skill_detail,
            ext_skill_import_folder,
            ext_skill_import_git,
            ext_skill_set_enabled,
            ext_skill_set_permissions,
            ext_skill_remove,
            ext_route_skills,
            ext_catalog_list,
            ext_catalog_verify,
            ext_mcp_list,
            ext_mcp_save,
            ext_mcp_set_enabled,
            ext_mcp_set_tools,
            ext_mcp_remove,
            ext_mcp_test,
            ext_mcp_logs,
            ext_mcp_oauth_connect,
            ext_contracts_list,
            ext_contract_save,
            ext_contract_remove,
            orch_list_sessions,
            orch_get_session,
            orch_list_logs,
            orch_list_profiles,
            orch_list_workflows,
            orch_start_session,
            orch_pause_session,
            orch_cancel_session,
            ext_plugins_list,
            ext_plugin_install,
            ext_plugin_approve,
            ext_plugin_disable,
            ext_plugin_enable,
            ext_plugin_uninstall,
            ext_plugin_logs,
            ext_hooks_list,
            ext_hook_save,
            ext_hook_remove,
            ext_hook_logs,
            wf_list_runs,
            wf_get_run,
            wf_list_logs,
            wf_start_run,
            wf_resume_run,
            wf_pause_run,
            wf_cancel_run,
            wf_approve_step
        ])
        .build(tauri::generate_context!());

    match build_result {
        Ok(app) => {
            app.run(move |_app, event| {
                if let tauri::RunEvent::Exit = event {
                    if let Ok(mut guard) = exit_guard.lock() {
                        guard.take();
                    }
                }
            });
        }
        Err(err) => {
            startup::report_fatal(
                "Giga Harness — ошибка запуска",
                &format!(
                    "Не удалось запустить Giga Harness:\n{err}\n\nЖурнал: {}",
                    root.join("startup.log").display()
                ),
            );
            std::process::exit(1);
        }
    }
}

#[tauri::command]
fn computer_windows() -> Result<Vec<computer::Window>, String> {
    computer::list_windows()
}

#[tauri::command]
fn computer_select(handle: String, pid: u32, state: State<'_, Desktop>) -> Result<(), String> {
    let target = computer::select_window(&handle, pid)?;
    state.session.lock().map_err(|e| e.to_string())?.target = Some(target);
    Ok(())
}

#[tauri::command]
fn computer_clear(state: State<'_, Desktop>) -> Result<(), String> {
    state.session.lock().map_err(|e| e.to_string())?.target = None;
    Ok(())
}

#[tauri::command]
fn computer_monitors() -> Result<Vec<computer::display::Monitor>, String> {
    computer::display::monitors()
}

#[tauri::command]
async fn computer_capture(
    monitor: computer::display::Monitor,
) -> Result<tauri::ipc::Response, String> {
    tokio::task::spawn_blocking(move || computer::display::capture(&monitor))
        .await
        .map_err(|_| "Поток захвата монитора завершился с ошибкой")?
        .map(tauri::ipc::Response::new)
}

#[derive(Serialize)]
struct WindowCapture {
    data_base64: String,
    region: computer::display::CaptureRegion,
}

#[tauri::command]
async fn computer_capture_window(
    monitor: computer::display::Monitor,
    state: State<'_, Desktop>,
) -> Result<WindowCapture, String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let bounds = target(state.inner())?.bounds()?;
    let (bytes, region) = tokio::task::spawn_blocking(move || {
        computer::display::capture_window_region(&monitor, bounds)
    })
    .await
    .map_err(|_| "Поток захвата окна завершился с ошибкой")??;
    Ok(WindowCapture {
        data_base64: STANDARD.encode(bytes),
        region,
    })
}

#[tauri::command]
async fn computer_analyze_snapshot(
    window: tauri::WebviewWindow,
    image: String,
    question: String,
    state: State<'_, Desktop>,
) -> Result<String, String> {
    let _change = ConnectionChange::begin(&state)?;
    let (settings, models, connected) = state.store.settings()?;
    settings.validate_generation_cost()?;
    validate_image_model(&settings, &models, connected)?;
    let question = question.trim();
    if question.is_empty() || question.len() > 2048 {
        return Err("Введите вопрос к снимку длиной до 2048 байт".into());
    }
    let images = Images::prepare(vec![ImageInput {
        data_url: image,
        monitor: None,
        region: None,
    }])?;
    let (confirm, decision) = oneshot::channel();
    let owner = window.clone();
    let model = settings.model.clone();
    let provider = if settings.source == Source::Custom {
        settings.custom_base_url.clone().unwrap_or_default()
    } else {
        "AI Studio".into()
    };
    window
        .run_on_main_thread(move || {
            let _ = confirm.send(confirm_image_transfer(&owner, &provider, &model, 1, false));
        })
        .map_err(|_| "Окно подтверждения недоступно")?;
    decision.await.map_err(|_| "Окно подтверждения закрыто")??;
    let keys = state.store.redaction_keys()?;
    let question = agent::scrub_with_keys(question, &keys, 2048);
    let provider = state.store.configured_provider(&settings, None)?;
    let options = giga_harness::provider::Options {
        streaming: false,
        max_tokens: Some(1024),
        ..Default::default()
    };
    let messages = [images.message(&question, false)];
    let reply = provider
        .complete(&settings.model, &messages, &options, &mut |_| {})
        .await?;
    Ok(agent::scrub_with_keys(&reply.text, &keys, 8000))
}

#[tauri::command]
async fn computer_input(
    input: computer::input::DesktopInput,
    state: State<'_, Desktop>,
) -> Result<(), String> {
    computer::input::perform(&target(state.inner())?, input).await
}

#[tauri::command]
async fn computer_point(
    monitor: computer::display::Monitor,
    x: i32,
    y: i32,
    click: bool,
    state: State<'_, Desktop>,
) -> Result<(), String> {
    use computer::input::{CoordSpace, DesktopInput};
    let (x, y) = monitor.physical_point(x, y)?;
    let input = if click {
        DesktopInput::Click {
            x,
            y,
            coord_space: CoordSpace::Physical,
        }
    } else {
        DesktopInput::Move {
            x,
            y,
            coord_space: CoordSpace::Physical,
        }
    };
    computer::input::perform(&target(state.inner())?, input).await
}

#[tauri::command]
fn computer_launch(app: computer::input::App) -> Result<(), String> {
    computer::input::launch(app)
}

fn target(state: &Desktop) -> Result<computer::Target, String> {
    state
        .session
        .lock()
        .map_err(|e| e.to_string())?
        .target
        .clone()
        .ok_or("Сначала выберите окно Windows".into())
}

#[tauri::command]
async fn computer_inspect(state: State<'_, Desktop>) -> Result<computer::Snapshot, String> {
    computer::inspect(&target(state.inner())?).await
}

#[tauri::command]
async fn computer_invoke(id: String, state: State<'_, Desktop>) -> Result<(), String> {
    computer::invoke(&target(state.inner())?, &id).await
}

#[tauri::command]
async fn computer_set_value(
    id: String,
    value: String,
    state: State<'_, Desktop>,
) -> Result<(), String> {
    computer::set_value(&target(state.inner())?, &id, value).await
}

#[tauri::command]
fn ext_skills_list(state: State<'_, Desktop>) -> Result<Vec<SkillRecord>, String> {
    let workspace = state.store.settings()?.0.workspace;
    skills::list_skills(&state.store, Some(&workspace))
}

#[tauri::command]
fn ext_skill_detail(id: String, state: State<'_, Desktop>) -> Result<SkillDetail, String> {
    let workspace = state.store.settings()?.0.workspace;
    skills::read_skill_detail(&state.store, &id, Some(&workspace))
}

#[tauri::command]
fn ext_skill_import_folder(state: State<'_, Desktop>) -> Result<SkillRecord, String> {
    let target = rfd::FileDialog::new()
        .set_title("Выберите папку с SKILL.md")
        .pick_folder()
        .ok_or("Выбор папки отменён")?;
    skills::import_skill_from_folder(
        &state.store,
        target.to_str().ok_or("Недопустимый путь папки навыка")?,
    )
}

#[tauri::command]
async fn ext_skill_import_git(
    repo_url: String,
    subpath: Option<String>,
    confirmed: bool,
    state: State<'_, Desktop>,
) -> Result<SkillRecord, String> {
    skills::import_skill_from_git(&state.store, &repo_url, subpath.as_deref(), confirmed).await
}

#[tauri::command]
fn ext_skill_set_enabled(
    id: String,
    enabled: bool,
    state: State<'_, Desktop>,
) -> Result<(), String> {
    skills::set_skill_enabled(&state.store, &id, enabled)
}

#[tauri::command]
fn ext_skill_set_permissions(
    id: String,
    permissions: ExtensionPermissions,
    state: State<'_, Desktop>,
) -> Result<(), String> {
    skills::set_skill_permissions(&state.store, &id, permissions)
}

#[tauri::command]
fn ext_skill_remove(id: String, state: State<'_, Desktop>) -> Result<(), String> {
    skills::remove_skill(&state.store, &id)
}

#[tauri::command]
fn ext_route_skills(
    request: RouteRequest,
    state: State<'_, Desktop>,
) -> Result<SkillRouteResult, String> {
    let mut req = request;
    let workspace = state.store.settings()?.0.workspace;
    req.workspace = (!workspace.trim().is_empty()).then_some(workspace);
    router::route_skills(&state.store, &req)
}

#[tauri::command]
fn ext_catalog_list(state: State<'_, Desktop>) -> Result<Vec<CatalogEntry>, String> {
    Ok(catalog::load_catalog(&state.store))
}

#[tauri::command]
async fn ext_catalog_verify(id: String, state: State<'_, Desktop>) -> Result<CatalogEntry, String> {
    catalog::verify_catalog_entry(&state.store, &id).await
}

#[tauri::command]
fn ext_mcp_list(state: State<'_, Desktop>) -> Result<Vec<McpServerView>, String> {
    mcp_manager::list_mcp_servers(&state.store)
}

#[tauri::command]
fn ext_mcp_save(input: McpServerInput, state: State<'_, Desktop>) -> Result<McpServerView, String> {
    let _change = ConnectionChange::begin(&state)?;
    mcp_manager::save_mcp_server(&state.store, input)
}

#[tauri::command]
fn ext_mcp_set_enabled(id: String, enabled: bool, state: State<'_, Desktop>) -> Result<(), String> {
    let _change = ConnectionChange::begin(&state)?;
    mcp_manager::set_mcp_enabled(&state.store, &id, enabled)
}

#[tauri::command]
fn ext_mcp_set_tools(
    id: String,
    allowed_tools: Vec<String>,
    permission_profile: PermissionProfile,
    state: State<'_, Desktop>,
) -> Result<(), String> {
    let _change = ConnectionChange::begin(&state)?;
    mcp_manager::set_mcp_allowed_tools(&state.store, &id, allowed_tools, permission_profile)
}

#[tauri::command]
fn ext_mcp_remove(id: String, state: State<'_, Desktop>) -> Result<(), String> {
    let _change = ConnectionChange::begin(&state)?;
    mcp_manager::remove_mcp_server(&state.store, &id)
}

#[tauri::command]
async fn ext_mcp_test(id: String, state: State<'_, Desktop>) -> Result<McpServerView, String> {
    let _change = ConnectionChange::begin(&state)?;
    let (settings, _, _) = state.store.settings()?;
    mcp_manager::test_mcp_server(&state.store, &id, &settings.workspace).await
}

#[tauri::command]
fn ext_mcp_logs(
    limit: Option<usize>,
    state: State<'_, Desktop>,
) -> Result<Vec<McpLogEntry>, String> {
    mcp_manager::list_mcp_logs(&state.store, limit.unwrap_or(50))
}

#[tauri::command]
async fn ext_mcp_oauth_connect(
    id: String,
    state: State<'_, Desktop>,
) -> Result<McpServerView, String> {
    mcp_manager::authorize_oauth(&state.store, &id, open_oauth_browser).await
}

#[cfg(windows)]
fn open_oauth_browser(url: &reqwest::Url) -> Result<(), String> {
    use std::ptr::null;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let wide: Vec<_> = url.as_str().encode_utf16().chain([0]).collect();
    // The URL is built in Rust from a validated HTTPS authorization endpoint.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            null(),
            wide.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err("Не удалось открыть системный браузер для OAuth".into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn open_oauth_browser(_: &reqwest::Url) -> Result<(), String> {
    Err("Вход OAuth через системный браузер доступен в Windows".into())
}

#[tauri::command]
fn ext_contracts_list(state: State<'_, Desktop>) -> Result<ContractsBundle, String> {
    contracts::list_contracts(&state.store)
}

#[tauri::command]
fn ext_contract_save(
    kind: String,
    payload: serde_json::Value,
    state: State<'_, Desktop>,
) -> Result<(), String> {
    let (id, enabled) = match kind.as_str() {
        "plugin" => {
            let item: PluginManifest = serde_json::from_value(payload.clone())
                .map_err(|e| format!("Некорректный манифест плагина: {e}"))?;
            contracts::validate_plugin(&item)?;
            (item.id, item.enabled)
        }
        "hook" => {
            let item: HookSpec = serde_json::from_value(payload.clone())
                .map_err(|e| format!("Некорректный hook: {e}"))?;
            contracts::validate_hook(&item)?;
            (item.id, item.enabled)
        }
        "workflow" => {
            let item: WorkflowSpec = serde_json::from_value(payload.clone())
                .map_err(|e| format!("Некорректный workflow: {e}"))?;
            contracts::validate_workflow(&item)?;
            (item.id, item.enabled)
        }
        "subagent" => {
            let item: SubagentSpec = serde_json::from_value(payload.clone())
                .map_err(|e| format!("Некорректный субагент: {e}"))?;
            contracts::validate_subagent(&item)?;
            (item.id, item.enabled)
        }
        _ => return Err("Неизвестный тип контракта".into()),
    };
    let json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    contracts::save_contract(&state.store, &kind, &id, &json, enabled)
}

#[tauri::command]
fn ext_contract_remove(kind: String, id: String, state: State<'_, Desktop>) -> Result<(), String> {
    contracts::remove_contract(&state.store, &kind, &id)
}

#[tauri::command]
fn orch_list_sessions(state: State<'_, Desktop>) -> Result<Vec<OrchestratorSession>, String> {
    GigaOrchestrator::new(state.store.clone())?.list_sessions()
}

#[tauri::command]
fn orch_get_session(
    session_id: String,
    state: State<'_, Desktop>,
) -> Result<Option<OrchestratorSession>, String> {
    GigaOrchestrator::new(state.store.clone())?.get_session(&session_id)
}

#[tauri::command]
fn orch_list_logs(
    session_id: String,
    limit: Option<usize>,
    state: State<'_, Desktop>,
) -> Result<Vec<OrchestratorLogEntry>, String> {
    GigaOrchestrator::new(state.store.clone())?.list_logs(&session_id, limit.unwrap_or(100))
}

#[tauri::command]
fn orch_list_profiles(state: State<'_, Desktop>) -> Result<Vec<SubagentProfile>, String> {
    Ok(SubagentRuntime::new(state.store.clone())?.all_profiles())
}

#[tauri::command]
fn orch_list_workflows(state: State<'_, Desktop>) -> Result<Vec<WorkflowDefinition>, String> {
    let mut list = workflow_engine::builtin_workflows();
    if let Ok(bundle) = contracts::list_contracts(&state.store) {
        let engine = WorkflowEngine::new(state.store.clone())?;
        for w in bundle.workflows.into_iter().filter(|w| w.enabled) {
            if !list.iter().any(|existing| existing.id == w.id) {
                if let Some(def) = engine.resolve_definition(&w.id) {
                    list.push(def);
                }
            }
        }
    }
    Ok(list)
}

fn resolve_desktop_provider(desktop: &Desktop, settings: &Settings) -> Result<Provider, String> {
    desktop.store.configured_provider(settings, None)
}

struct SessionSlotClear {
    session: Arc<Mutex<Session>>,
    is_workflow: bool,
}

impl Drop for SessionSlotClear {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.session.lock() {
            if self.is_workflow {
                guard.wf_cancel = None;
            } else {
                guard.orch_cancel = None;
            }
        }
    }
}

#[tauri::command]
async fn orch_start_session(
    task: String,
    mode: OrchestrationMode,
    allow_parallel: Option<bool>,
    allow_checks: Option<bool>,
    total_token_budget: Option<u64>,
    state: State<'_, Desktop>,
) -> Result<OrchestratorSession, String> {
    agent::validate_task(&task)?;
    let orch = GigaOrchestrator::new(state.store.clone())?;
    let cancel = CancellationToken::new();
    {
        let mut guard = state.session.lock().map_err(|_| "Session lock poisoned")?;
        if guard.connecting
            || guard.active.is_some()
            || guard.orch_cancel.is_some()
            || guard.wf_cancel.is_some()
        {
            return Err("Дождитесь завершения текущей операции".into());
        }
        guard.orch_cancel = Some(cancel.clone());
        guard.orch_instance = Some(orch.clone());
    }
    let _clear = SessionSlotClear {
        session: state.session.clone(),
        is_workflow: false,
    };
    let (settings, _, connected) = state.store.settings()?;
    if !connected {
        return Err("Подключите провайдер и модель в настройках".into());
    }
    settings.validate_generation_cost()?;
    let _lease = if settings.workspace.is_empty() {
        None
    } else {
        Workspace::new(&settings.workspace)?;
        Some(store::workspace_lease(&settings.workspace)?)
    };
    let provider = resolve_desktop_provider(&state, &settings)?;
    let checks_ok = allow_checks.unwrap_or(false)
        && settings.permission_profile != PermissionProfile::ReadOnly;
    let exec = agent::Execution::current_process(checks_ok)?;
    let cfg = OrchestratorConfig {
        mode,
        allow_parallel: allow_parallel.unwrap_or(false),
        total_token_budget: total_token_budget.unwrap_or(settings.token_limit.max(10_000)),
        ..OrchestratorConfig::default()
    };
    orch.run_task(&task, cfg, None, &settings, &exec, provider, cancel)
        .await
}

#[tauri::command]
async fn orch_pause_session(session_id: String, state: State<'_, Desktop>) -> Result<(), String> {
    let orch = {
        let guard = state.session.lock().map_err(|_| "Session lock poisoned")?;
        guard.orch_instance.clone()
    };
    if let Some(o) = orch {
        o.request_pause(&session_id).await;
    }
    Ok(())
}

#[tauri::command]
fn orch_cancel_session(state: State<'_, Desktop>) -> Result<(), String> {
    let guard = state.session.lock().map_err(|_| "Session lock poisoned")?;
    if let Some(tok) = &guard.orch_cancel {
        tok.cancel();
    }
    Ok(())
}

#[tauri::command]
fn ext_plugins_list(state: State<'_, Desktop>) -> Result<Vec<PluginRecord>, String> {
    PluginRuntime::new(state.store.clone())?.list()
}

#[tauri::command]
fn ext_plugin_install(
    manifest: PluginRuntimeManifest,
    operator_approved: bool,
    state: State<'_, Desktop>,
) -> Result<PluginRecord, String> {
    let _change = ConnectionChange::begin(&state)?;
    PluginRuntime::new(state.store.clone())?.install(manifest, operator_approved)
}

#[tauri::command]
fn ext_plugin_approve(
    plugin_id: String,
    approved: bool,
    state: State<'_, Desktop>,
) -> Result<(), String> {
    let _change = ConnectionChange::begin(&state)?;
    PluginRuntime::new(state.store.clone())?.set_approval(&plugin_id, approved)
}

#[tauri::command]
fn ext_plugin_disable(plugin_id: String, state: State<'_, Desktop>) -> Result<(), String> {
    PluginRuntime::new(state.store.clone())?.safe_disable(&plugin_id)
}

#[tauri::command]
fn ext_plugin_enable(plugin_id: String, state: State<'_, Desktop>) -> Result<PluginRecord, String> {
    PluginRuntime::new(state.store.clone())?.activate(&plugin_id)
}

#[tauri::command]
fn ext_plugin_uninstall(plugin_id: String, state: State<'_, Desktop>) -> Result<(), String> {
    PluginRuntime::new(state.store.clone())?.uninstall(&plugin_id)
}

#[tauri::command]
fn ext_plugin_logs(
    plugin_id: Option<String>,
    limit: Option<usize>,
    state: State<'_, Desktop>,
) -> Result<Vec<PluginLogEntry>, String> {
    plugin_runtime::list_plugin_logs(&state.store, plugin_id.as_deref(), limit.unwrap_or(50))
}

#[tauri::command]
fn ext_hooks_list(state: State<'_, Desktop>) -> Result<Vec<HookRule>, String> {
    HooksEngine::new(state.store.clone())?.list_rules()
}

#[tauri::command]
fn ext_hook_save(rule: HookRule, state: State<'_, Desktop>) -> Result<(), String> {
    let _change = ConnectionChange::begin(&state)?;
    HooksEngine::new(state.store.clone())?.save_rule(&rule)
}

#[tauri::command]
fn ext_hook_remove(id: String, state: State<'_, Desktop>) -> Result<(), String> {
    let _change = ConnectionChange::begin(&state)?;
    HooksEngine::new(state.store.clone())?.remove_rule(&id)
}

#[tauri::command]
fn ext_hook_logs(
    run_id: Option<String>,
    limit: Option<usize>,
    state: State<'_, Desktop>,
) -> Result<Vec<HookLogEntry>, String> {
    HooksEngine::new(state.store.clone())?.list_logs(run_id.as_deref(), limit.unwrap_or(50))
}

#[tauri::command]
fn wf_list_runs(state: State<'_, Desktop>) -> Result<Vec<WorkflowRunState>, String> {
    WorkflowEngine::new(state.store.clone())?.list_runs()
}

#[tauri::command]
fn wf_get_run(
    instance_id: String,
    state: State<'_, Desktop>,
) -> Result<Option<(WorkflowDefinition, WorkflowRunState)>, String> {
    WorkflowEngine::new(state.store.clone())?.load_run(&instance_id)
}

#[tauri::command]
fn wf_list_logs(
    instance_id: String,
    limit: Option<usize>,
    state: State<'_, Desktop>,
) -> Result<Vec<WorkflowLogEntry>, String> {
    WorkflowEngine::new(state.store.clone())?.list_logs(&instance_id, limit.unwrap_or(100))
}

#[tauri::command]
fn wf_approve_step(
    instance_id: String,
    step_id: String,
    state: State<'_, Desktop>,
) -> Result<WorkflowRunState, String> {
    WorkflowEngine::new(state.store.clone())?.approve_step(&instance_id, &step_id)
}

fn reserve_workflow(desktop: &Desktop, engine: &WorkflowEngine) -> Result<(CancellationToken, SessionSlotClear), String> {
    let mut guard = desktop.session.lock().map_err(|_| "Session lock poisoned")?;
    if guard.connecting || guard.active.is_some() || guard.orch_cancel.is_some() || guard.wf_cancel.is_some() {
        return Err("Дождитесь завершения текущей операции".into());
    }
    let cancel = CancellationToken::new();
    guard.wf_cancel = Some(cancel.clone());
    guard.wf_instance = Some(engine.clone());
    Ok((cancel, SessionSlotClear { session: desktop.session.clone(), is_workflow: true }))
}

#[tauri::command]
async fn wf_start_run(
    workflow_id: String,
    task: String,
    instance_id: Option<String>,
    allow_checks: Option<bool>,
    state: State<'_, Desktop>,
) -> Result<WorkflowRunState, String> {
    agent::validate_task(&task)?;
    let engine = WorkflowEngine::new(state.store.clone())?;
    let (cancel, _clear) = reserve_workflow(&state, &engine)?;
    let (settings, _, connected) = state.store.settings()?;
    if !connected {
        return Err("Подключите провайдер и модель в настройках".into());
    }
    Workspace::new(&settings.workspace)?;
    let _lease = store::workspace_lease(&settings.workspace)?;
    let def = engine
        .resolve_definition(&workflow_id)
        .ok_or_else(|| format!("Workflow '{workflow_id}' не найден"))?;
    let provider = resolve_desktop_provider(&state, &settings)?;
    let checks_ok = allow_checks.unwrap_or(false)
        && settings.permission_profile != PermissionProfile::ReadOnly;
    let exec = agent::Execution::current_process(checks_ok)?;
    let id = instance_id.unwrap_or_else(|| format!("wf-{}", Uuid::new_v4()));
    engine
        .run_with_subagents(&id, &def, &task, &settings, &exec, provider, None, cancel)
        .await
}

#[tauri::command]
async fn wf_resume_run(
    instance_id: String,
    allow_checks: Option<bool>,
    state: State<'_, Desktop>,
) -> Result<WorkflowRunState, String> {
    let engine = WorkflowEngine::new(state.store.clone())?;
    let (cancel, _clear) = reserve_workflow(&state, &engine)?;
    let (settings, _, connected) = state.store.settings()?;
    if !connected {
        return Err("Подключите провайдер и модель в настройках".into());
    }
    Workspace::new(&settings.workspace)?;
    let _lease = store::workspace_lease(&settings.workspace)?;
    let (def, run_state) = engine
        .load_run(&instance_id)?
        .ok_or("Запуск workflow не найден")?;
    let provider = resolve_desktop_provider(&state, &settings)?;
    let checks_ok = allow_checks.unwrap_or(false)
        && settings.permission_profile != PermissionProfile::ReadOnly;
    let exec = agent::Execution::current_process(checks_ok)?;
    engine
        .run_with_subagents(
            &instance_id,
            &def,
            &run_state.task,
            &settings,
            &exec,
            provider,
            None,
            cancel,
        )
        .await
}

#[tauri::command]
async fn wf_pause_run(instance_id: String, state: State<'_, Desktop>) -> Result<(), String> {
    let eng = {
        let guard = state.session.lock().map_err(|_| "Session lock poisoned")?;
        guard.wf_instance.clone()
    };
    if let Some(e) = eng {
        e.request_pause(&instance_id).await;
    }
    Ok(())
}

#[tauri::command]
fn wf_cancel_run(state: State<'_, Desktop>) -> Result<(), String> {
    let guard = state.session.lock().map_err(|_| "Session lock poisoned")?;
    if let Some(tok) = &guard.wf_cancel {
        tok.cancel();
    }
    Ok(())
}
