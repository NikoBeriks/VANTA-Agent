#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use giga_harness::{
    agent::{self, Mode},
    checks, computer,
    provider::{Provider, Source},
    store::{self, Run, Settings, Store},
    workspace::Workspace,
};
use serde::Serialize;
use std::{
    fs::File,
    sync::{Arc, Mutex},
};
use tauri::{Emitter, Manager, State};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct Desktop {
    store: Store,
    session: Arc<Mutex<Session>>,
    _instance: Arc<File>,
}
#[derive(Default)]
struct Session {
    active: Option<(String, CancellationToken)>,
    provider: Option<Provider>,
    connecting: bool,
    target: Option<computer::Target>,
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
        let provider = Provider::new(source, key.trim().to_owned(), Some(scope.clone()))?;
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
fn save_settings(mut settings: Settings, state: State<'_, Desktop>) -> Result<(), String> {
    let session = state.session.lock().map_err(|e| e.to_string())?;
    if session.connecting {
        return Err("Подключение ещё выполняется".into());
    }
    let (old, models, connected) = state.store.settings()?;
    settings.source = old.source;
    settings.scope = old.scope;
    if connected && !models.contains(&settings.model) {
        return Err("Модель отсутствует в каталоге подключения".into());
    }
    if !settings.workspace.is_empty() {
        Workspace::new(&settings.workspace)?;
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
fn start_task(
    app: tauri::AppHandle,
    task: String,
    mode: Mode,
    allow_checks: bool,
    resume_id: Option<String>,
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
            let client = Provider::new(
                settings.source,
                store.key()?.unwrap_or_default(),
                Some(settings.scope.clone()),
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
    let execution = agent::Execution::current_process(allow_checks)?;
    store.save_run(&run)?;
    let id = run.id.clone();
    let cancel = CancellationToken::new();
    session.active = Some((id.clone(), cancel.clone()));
    let desktop = state.inner().clone();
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
        }
    });
    Ok(id)
}

#[tauri::command]
fn cancel_task(id: String, state: State<'_, Desktop>) -> Result<(), String> {
    let session = state.session.lock().map_err(|e| e.to_string())?;
    if let Some((active, token)) = &session.active {
        if active == &id {
            token.cancel();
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
    tauri::Builder::default()
        .setup(|app| {
            let root = store::default_dir()?;
            std::fs::create_dir_all(&root)?;
            let instance = store::lease_file(&root.join("desktop.lock"))?;
            let store = Store::open(root.join("state.sqlite3"))?;
            if let Some(workspace) = std::env::args()
                .skip(1)
                .find_map(|arg| arg.strip_prefix("--workspace=").map(str::to_owned))
            {
                Workspace::new(&workspace)?;
                let (mut settings, _, _) = store.settings()?;
                settings.workspace = workspace;
                store.save_settings(&settings)?;
            }
            store.mark_interrupted()?;
            app.manage(Desktop {
                store,
                session: Arc::default(),
                _instance: Arc::new(instance),
            });
            let config = app
                .config()
                .app
                .windows
                .first()
                .ok_or("Не настроено главное окно")?;
            tauri::WebviewWindowBuilder::from_config(app, config)?
                .data_directory(root.join("WebView"))
                .build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            connect,
            save_settings,
            choose_workspace,
            start_task,
            cancel_task,
            git_view,
            undo_task,
            computer_windows,
            computer_select,
            computer_clear,
            computer_inspect,
            computer_invoke,
            computer_set_value
        ])
        .run(tauri::generate_context!())
        .expect("Не удалось запустить Giga Harness");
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
