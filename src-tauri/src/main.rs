#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod startup;

use giga_harness::{
    agent::{self, ConfirmDecision, ConfirmRequest, ContextPreview, Mode},
    checks, computer,
    provider::{ModelInfo, Provider, Source},
    store::{self, PermissionProfile, Run, Settings, Store},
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
}

#[derive(Serialize)]
struct Boot {
    settings: Settings,
    runs: Vec<serde_json::Value>,
    connected: bool,
    models: Vec<String>,
}
#[derive(Serialize)]
struct Connected {
    models: Vec<String>,
    recommended: String,
}

#[tauri::command]
fn bootstrap(state: State<'_, Desktop>) -> Result<Boot, String> {
    let (settings, models, connected) = state.store.settings()?;
    Ok(Boot {
        settings,
        runs: state.store.recent()?.iter().map(Run::view).collect(),
        connected,
        models,
    })
}

#[tauri::command]
async fn connect(
    source: Source,
    key: String,
    scope: Option<String>,
    custom_base_url: Option<String>,
    state: State<'_, Desktop>,
) -> Result<Connected, String> {
    {
        let mut session = state.session.lock().map_err(|e| e.to_string())?;
        if session.connecting || session.active.is_some() {
            return Err("Дождитесь завершения текущей операции".into());
        }
        session.connecting = true;
    }
    let outcome = async {
        let (mut settings, _, _) = state.store.settings()?;
        let scope = scope.unwrap_or_else(|| settings.scope.clone());
        let custom_base = custom_base_url.or_else(|| settings.custom_base_url.clone());
        let provider = Provider::new_with_base(
            source,
            key.trim().to_owned(),
            Some(scope.clone()),
            custom_base.clone(),
        )?;
        let models = provider.models().await?;
        let recommended = [
            "GigaChat-4-708B-A41B",
            "GigaChat-4-37B-A4B",
            "GigaChat-Ultra",
            "GigaChat-Max",
            "GigaChat-Pro",
            "GigaChat",
        ]
        .iter()
        .find_map(|preferred| models.iter().find(|model| model == preferred))
        .or_else(|| models.first())
        .ok_or("Провайдер вернул пустой список моделей")?
        .clone();
        settings.source = source;
        settings.scope = scope;
        if source == Source::Custom {
            settings.custom_base_url = custom_base;
        }
        settings.model = recommended.clone();
        let secret = (!matches!(source, Source::Mock)).then_some(key.trim());
        state.store.save_connection(&settings, &models, secret)?;
        state.session.lock().map_err(|e| e.to_string())?.provider = Some(provider);
        Ok(Connected {
            models,
            recommended,
        })
    }
    .await;
    if let Ok(mut session) = state.session.lock() {
        session.connecting = false;
    }
    outcome
}

#[tauri::command]
async fn model_catalog(state: State<'_, Desktop>) -> Result<Vec<ModelInfo>, String> {
    let provider = {
        let session = state.session.lock().map_err(|e| e.to_string())?;
        session.provider.clone()
    };
    let provider = match provider {
        Some(provider) => provider,
        None => {
            let (settings, _, connected) = state.store.settings()?;
            if !connected {
                return Err("Подключите провайдер и модель в настройках".into());
            }
            let client = Provider::new_with_base(
                settings.source,
                state.store.key()?.unwrap_or_default(),
                Some(settings.scope.clone()),
                settings.custom_base_url.clone(),
            )?;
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
    settings.source = old.source;
    settings.scope = old.scope;
    if settings.custom_base_url.is_none() && old.source == Source::Custom {
        settings.custom_base_url = old.custom_base_url;
    }
    if settings.max_steps == 0 {
        settings.max_steps = 24;
    }
    if settings.token_limit == 0 {
        settings.token_limit = 64_000;
    }
    if !(1..=200).contains(&settings.max_steps) || !(1_000..=500_000).contains(&settings.token_limit)
    {
        return Err("Проверьте ограничения шагов и токенов".into());
    }
    if connected && !models.contains(&settings.model) {
        return Err("Модель отсутствует в каталоге подключения".into());
    }
    if !settings.workspace.is_empty() {
        Workspace::new(&settings.workspace)?;
        settings.recent_workspaces.retain(|w| w != &settings.workspace);
        settings.recent_workspaces.insert(0, settings.workspace.clone());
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
    task: String,
    mode: Mode,
    allow_checks: bool,
    resume_id: Option<String>,
    allow_commands: Option<bool>,
    allow_git_write: Option<bool>,
    confirm_interactive: Option<bool>,
    state: State<'_, Desktop>,
) -> Result<String, String> {
    let store = state.store.clone();
    let mut session = state.session.lock().map_err(|e| e.to_string())?;
    if session.connecting || session.active.is_some() {
        return Err("Дождитесь завершения текущей операции".into());
    }
    let (settings, _, connected) = store.settings()?;
    if !connected {
        return Err("Подключите провайдер и модель в настройках".into());
    }
    if mode == Mode::Worker {
        return Err("Используйте giga-worker.exe для внешних задач".into());
    }
    agent::validate_mode(mode, &settings.workspace)?;
    let lease = if mode == Mode::Chat {
        None
    } else {
        Some(store::workspace_lease(&settings.workspace)?)
    };
    let provider = match session.provider.clone() {
        Some(provider) => provider,
        None => {
            let client = Provider::new_with_base(
                settings.source,
                store.key()?.unwrap_or_default(),
                Some(settings.scope.clone()),
                settings.custom_base_url.clone(),
            )?;
            session.provider = Some(client.clone());
            client
        }
    };
    let mut run = if let Some(resume_id) = resume_id {
        let previous = store.get_run(&resume_id)?;
        if previous.mode != mode
            || previous.workspace != settings.workspace
            || !matches!(
                previous.status.as_str(),
                "interrupted" | "cancelled" | "error"
            )
        {
            return Err("Эту задачу нельзя продолжить с текущими настройками".into());
        }
        previous
    } else {
        agent::validate_task(&task)?;
        let key = store.key()?;
        Run::new(
            agent::scrub(&task, key.as_deref(), 32_000),
            mode,
            settings.workspace.clone(),
        )
    };
    run.status = "running".into();
    let mut execution = agent::Execution::current_process(
        allow_checks && settings.permission_profile != PermissionProfile::ReadOnly,
    )?;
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
            execution.allow_commands = allow_commands.unwrap_or(true);
            execution.allow_git_write = allow_git_write.unwrap_or(true);
        }
    }
    let desktop = state.inner().clone();
    if confirm_interactive.unwrap_or(false)
        && settings.permission_profile != PermissionProfile::Trusted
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
                let result = rx
                    .await
                    .unwrap_or_else(|_| ConfirmDecision::Deny("Запрос подтверждения отменён".into()));
                if let Ok(mut guard) = desktop_ref.session.lock() {
                    guard.pending_confirm.remove(&request_id);
                }
                result
            })
        }));
    }
    store.save_run(&run)?;
    let id = run.id.clone();
    let cancel = CancellationToken::new();
    session.active = Some((id.clone(), cancel.clone()));
    tauri::async_runtime::spawn(async move {
        let _lease = lease;
        let mut notify = |event| {
            let _ = app.emit("giga:event", event);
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
        if let Ok(mut session) = desktop.session.lock() {
            session.active = None;
            session.pending_confirm.clear();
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
    let key = state.store.key()?;
    Ok(agent::scrub(&result, key.as_deref(), 64_000))
}

#[tauri::command]
async fn git_diff_files(state: State<'_, Desktop>) -> Result<Vec<GitFileDiff>, String> {
    let (settings, _, _) = state.store.settings()?;
    let mut diffs = Workspace::git_diff_files(&settings.workspace).await?;
    let key = state.store.key()?;
    for item in &mut diffs {
        item.diff = agent::scrub(&item.diff, key.as_deref(), 48_000);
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
    if run.workspace != settings.workspace {
        return Err("Откройте рабочую папку этой задачи".into());
    }
    if run.changes.is_empty() {
        return Err("В журнале задачи нет правок для восстановления".into());
    }
    let _lease = store::workspace_lease(&settings.workspace)?;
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
            bootstrap,
            connect,
            model_catalog,
            save_settings,
            choose_workspace,
            start_task,
            confirm_action,
            cancel_task,
            git_view,
            git_diff_files,
            undo_task,
            get_memory,
            save_memory,
            context_preview,
            computer_windows,
            computer_select,
            computer_clear,
            computer_inspect,
            computer_invoke,
            computer_set_value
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
