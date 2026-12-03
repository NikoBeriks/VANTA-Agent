use giga_harness::{
    agent::{self, Mode},
    checks,
    provider::{Provider, Source},
    store::{self, Run, Settings, Store},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    sync::Semaphore,
};
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    task: String,
    #[serde(default)]
    allow_checks: bool,
    #[serde(default)]
    studio_key_id: Option<String>,
    max_steps: Option<u32>,
    token_limit: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    id: String,
    extra_steps: Option<u32>,
    extra_tokens: Option<u64>,
    continuation_note: Option<String>,
}

#[derive(Clone)]
struct Worker {
    store: Store,
    settings: Settings,
    provider: Option<Provider>,
    allow_checks: bool,
}
impl Worker {
    fn open(
        store: Store,
        workspace: Option<String>,
        mock: bool,
        allow_checks: bool,
    ) -> Result<Self, String> {
        let (mut settings, _, connected) = store.settings()?;
        if let Some(workspace) = workspace {
            settings.workspace = workspace;
        }
        agent::validate_mode(Mode::Worker, &settings.workspace)?;
        if mock {
            settings.source = Source::Mock;
            settings.model = "giga-harness-mock".into();
        } else if !connected || matches!(settings.source, Source::Mock) {
            return Err(
                "Подключите или переподключите профиль API в настройках либо запустите Worker с --mock".into(),
            );
        }
        let provider = (settings.source != Source::Studio)
            .then(|| store.configured_provider(&settings, None))
            .transpose()?;
        Ok(Self {
            store,
            settings,
            provider,
            allow_checks,
        })
    }
    fn prepare(&self, task: &Task) -> Result<Run, String> {
        agent::validate_task(&task.task)?;
        agent::validate_budgets(task.max_steps, task.token_limit, None)?;
        let keys = self.store.redaction_keys()?;
        let mut run = Run::new(
            agent::scrub_with_keys(&task.task, &keys, 32_000),
            Mode::Worker,
            self.settings.workspace.clone(),
        );
        run.provider_identity = Some(self.settings.provider_identity());
        run.max_steps = task.max_steps.unwrap_or_default();
        run.token_limit = task.token_limit.unwrap_or_default();
        run.allow_checks = self.allow_checks && task.allow_checks;
        run.studio_key_id = task.studio_key_id.clone();
        if run.studio_key_id.is_some() && self.settings.source != Source::Studio {
            return Err("Профили ключей доступны при подключении AI Studio".into());
        }
        if run
            .studio_key_id
            .as_deref()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
        {
            return Err("Укажите идентификатор сохранённого профиля AI Studio".into());
        }
        run.status = "queued".into();
        self.store.save_run(&run)?;
        Ok(run)
    }
    fn prepare_resume(&self, resume: &Resume) -> Result<Run, String> {
        agent::validate_budgets(
            resume.extra_steps,
            resume.extra_tokens,
            resume.continuation_note.as_deref(),
        )?;
        let run = self.store.get_run(&resume.id)?;
        if run.mode != Mode::Worker
            || run.workspace != self.settings.workspace
            || !run.resumable()
            || run
                .provider_identity
                .as_ref()
                .is_some_and(|identity| identity != &self.settings.provider_identity())
        {
            return Err("Эту задачу нельзя продолжить в текущей рабочей папке Worker".into());
        }
        let mut queued = run.clone();
        queued.status = "queued".into();
        self.store.save_run(&queued)?;
        Ok(run)
    }

    async fn execute(&self, mut run: Run, resume: Option<Resume>, cancel: CancellationToken) {
        let lease = if cancel.is_cancelled() {
            Err("Задача отменена".into())
        } else {
            store::workspace_lease(&self.settings.workspace)
        };
        let _lease = match lease {
            Ok(lease) => lease,
            Err(error) => {
                run.status = if cancel.is_cancelled() {
                    "cancelled"
                } else {
                    "error"
                }
                .into();
                run.answer = error;
                let _ = self.store.save_run(&run);
                return;
            }
        };
        let mut execution =
            match agent::Execution::current_process(self.allow_checks && run.allow_checks)
                .and_then(|execution| execution.with_local_extensions(&self.store))
            {
                Ok(execution) => execution,
                Err(error) => {
                    run.status = "error".into();
                    run.answer = error;
                    let _ = self.store.save_run(&run);
                    return;
                }
            };
        if let Some(resume) = resume {
            execution.extra_steps = resume.extra_steps;
            execution.extra_tokens = resume.extra_tokens;
            execution.continuation_note = resume.continuation_note;
        }
        let provider = match (&self.provider, &run.studio_key_id) {
            (Some(provider), None) => Ok(provider.clone()),
            _ => self
                .store
                .configured_provider(&self.settings, run.studio_key_id.as_deref()),
        };
        let provider = match provider {
            Ok(provider) => provider,
            Err(error) => {
                run.status = "error".into();
                run.answer = error;
                let _ = self.store.save_run(&run);
                return;
            }
        };
        agent::execute(
            &self.store,
            run,
            &self.settings,
            provider,
            execution,
            cancel,
            &mut |_| {},
        )
        .await;
    }
}

fn status(run: &Run) -> Value {
    let mut value = run.progress();
    value["id"] = json!(run.id);
    value["status"] = json!(run.status);
    value
}

fn result(run: &Run) -> Value {
    let events = |kind: &str| {
        run.events
            .iter()
            .filter(|e| e.kind == kind)
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
    };
    let mut result = status(run);
    result.as_object_mut().unwrap().extend(
        json!({
            "report": run.answer, "git_diff":run.git_diff,
            "changed_files":run.changes.iter().map(|change| &change.path).collect::<Vec<_>>(),
            "tools":events("tool"),"check_output":events("output"),"issues":events("error"),
            "events":run.events,"studio_key_id":run.studio_key_id
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    result
}
fn response(value: &Value) -> Result<(), String> {
    let mut output = std::io::stdout().lock();
    writeln!(output, "{value}")
        .and_then(|_| output.flush())
        .map_err(|e| e.to_string())
}

#[derive(Deserialize)]
struct Request {
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

async fn serve(worker: Worker) -> Result<(), String> {
    let mut input = BufReader::new(tokio::io::stdin());
    let limit = Arc::new(Semaphore::new(1));
    let active = Arc::new(Mutex::new(HashMap::<String, CancellationToken>::new()));
    let mut jobs = tokio::task::JoinSet::new();
    loop {
        while jobs.try_join_next().is_some() {}
        let mut line = Vec::new();
        let size = (&mut input)
            .take(131_073)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|e| e.to_string())?;
        if size == 0 {
            break;
        }
        if size > 131_072 {
            return Err("Сообщение IPC слишком большое".into());
        }
        let request = match serde_json::from_slice::<Request>(&line) {
            Ok(request) => request,
            Err(_) => {
                response(&json!({"id":null,"error":"Некорректный JSON запроса"}))?;
                continue;
            }
        };
        let reply = (|| -> Result<Value, String> {
            let run_id = || {
                request
                    .params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or("Нужен params.id".to_owned())
            };
            match request.method.as_str() {
                "submit" | "resume" => {
                    let mut queue = active.lock().map_err(|e| e.to_string())?;
                    if queue.len() >= 8 {
                        return Err("Очередь заполнена".into());
                    }
                    let (run, resume) = if request.method == "resume" {
                        let resume: Resume = serde_json::from_value(request.params.clone())
                            .map_err(|_| "Некорректные параметры продолжения")?;
                        if queue.contains_key(&resume.id) {
                            return Err("Задача уже выполняется или ожидает запуска".into());
                        }
                        (worker.prepare_resume(&resume)?, Some(resume))
                    } else {
                        let task: Task = serde_json::from_value(request.params.clone())
                            .map_err(|_| "Некорректное задание")?;
                        (worker.prepare(&task)?, None)
                    };
                    let id = run.id.clone();
                    let cancel = CancellationToken::new();
                    queue.insert(id.clone(), cancel.clone());
                    let (worker, active, limit) = (worker.clone(), active.clone(), limit.clone());
                    jobs.spawn(async move {
                        let job_id = run.id.clone();
                        if let Ok(_permit) = limit.acquire().await {
                            worker.execute(run, resume, cancel).await;
                        }
                        if let Ok(mut active) = active.lock() {
                            active.remove(&job_id);
                        }
                    });
                    Ok(json!({"id":id,"status":"queued"}))
                }
                "status" => {
                    let run = worker.store.get_run(run_id()?)?;
                    Ok(status(&run))
                }
                "result" => Ok(result(&worker.store.get_run(run_id()?)?)),
                "cancel" => {
                    let queue = active.lock().map_err(|e| e.to_string())?;
                    let cancel = queue
                        .get(run_id()?)
                        .ok_or("Нет активной задачи с таким идентификатором")?;
                    cancel.cancel();
                    Ok(json!({"cancellation_requested":true}))
                }
                _ => Err("Доступны submit, resume, status, result и cancel".into()),
            }
        })();
        response(&match reply {
            Ok(result) => json!({"id":request.id,"result":result}),
            Err(error) => json!({"id":request.id,"error":error}),
        })?;
    }
    if let Ok(active) = active.lock() {
        for task in active.values() {
            task.cancel();
        }
    }
    while jobs.join_next().await.is_some() {}
    Ok(())
}

#[tokio::main]
async fn main() {
    if let Some(code) = checks::helper() {
        std::process::exit(code);
    }
    match cli().await {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            let _ = response(&json!({"status":"error","error":error}));
            std::process::exit(2);
        }
    }
}

async fn cli() -> Result<i32, String> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "--help".into());
    if ["--help", "-h"].contains(&command.as_str()) {
        println!("giga-worker run task.json | resume ID | serve | status ID | result ID\nПараметры run, resume и serve: --workspace DIR --mock --allow-checks\nПараметры resume: --extra-steps N --extra-tokens N --note ТЕКСТ");
        return Ok(0);
    }
    let profile = store::default_dir()?;
    let store = Store::open(profile.join("state.sqlite3"))?;
    if command == "status" || command == "result" {
        let id = args.next().ok_or("Укажите идентификатор задачи")?;
        let run = store.get_run(&id)?;
        let output = if command == "status" {
            status(&run)
        } else {
            result(&run)
        };
        response(&output)?;
        return Ok(0);
    }
    let mut resume = None;
    let path = match command.as_str() {
        "run" => Some(PathBuf::from(
            args.next().ok_or("Укажите JSON-файл задания")?,
        )),
        "serve" => None,
        "resume" => {
            resume = Some(Resume {
                id: args.next().ok_or("Укажите идентификатор задачи")?,
                extra_steps: None,
                extra_tokens: None,
                continuation_note: None,
            });
            None
        }
        _ => return Err("Неизвестный режим. См. --help".into()),
    };
    let (mut workspace, mut mock, mut allow_checks) = (None, false, false);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--workspace" => workspace = Some(args.next().ok_or("Укажите рабочую папку")?),
            "--mock" => mock = true,
            "--allow-checks" => allow_checks = true,
            "--extra-steps" if resume.is_some() => {
                resume.as_mut().unwrap().extra_steps = Some(
                    args.next()
                        .and_then(|value| value.parse().ok())
                        .ok_or("Укажите число дополнительных шагов")?,
                );
            }
            "--extra-tokens" if resume.is_some() => {
                resume.as_mut().unwrap().extra_tokens = Some(
                    args.next()
                        .and_then(|value| value.parse().ok())
                        .ok_or("Укажите число дополнительных токенов")?,
                );
            }
            "--note" if resume.is_some() => {
                resume.as_mut().unwrap().continuation_note =
                    Some(args.next().ok_or("Укажите уточнение к задаче")?);
            }
            _ => return Err(format!("Неизвестный параметр {flag}")),
        }
    }
    let _worker_lease = store::lease_file(&profile.join("worker.lock"))?;
    store.mark_worker_interrupted()?;
    let worker = Worker::open(store, workspace, mock, allow_checks)?;
    let run = if let Some(path) = path {
        let mut text = Vec::new();
        tokio::fs::File::open(path)
            .await
            .map_err(|e| e.to_string())?
            .take(131_073)
            .read_to_end(&mut text)
            .await
            .map_err(|e| e.to_string())?;
        if text.len() > 131_072 {
            return Err("Файл задания слишком большой".into());
        }
        let task: Task = serde_json::from_slice(&text).map_err(|_| "Некорректный JSON задания")?;
        Some(worker.prepare(&task)?)
    } else {
        resume
            .as_ref()
            .map(|options| worker.prepare_resume(options))
            .transpose()?
    };
    if let Some(run) = run {
        let id = run.id.clone();
        let cancel = CancellationToken::new();
        let interrupt = cancel.clone();
        let signal = tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                interrupt.cancel();
            }
        });
        worker.execute(run, resume, cancel).await;
        signal.abort();
        let run = worker.store.get_run(&id)?;
        response(&result(&run))?;
        return Ok(if run.status == "done" { 0 } else { 1 });
    }
    serve(worker).await?;
    Ok(0)
}
