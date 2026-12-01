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
}

#[derive(Clone)]
struct Worker {
    store: Store,
    settings: Settings,
    provider: Provider,
    key: Option<String>,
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
        let key = if mock {
            settings.source = Source::Mock;
            settings.model = "giga-harness-mock".into();
            None
        } else {
            if !connected || matches!(settings.source, Source::Mock) {
                return Err(
                    "Подключите GigaChat в настройках или явно запустите Worker с --mock".into(),
                );
            }
            store.key()?
        };
        let provider = Provider::new_with_base(
            settings.source,
            key.clone().unwrap_or_default(),
            Some(settings.scope.clone()),
            settings.custom_base_url.clone(),
        )?;
        Ok(Self {
            store,
            settings,
            provider,
            key,
            allow_checks,
        })
    }
    fn prepare(&self, task: &Task) -> Result<Run, String> {
        agent::validate_task(&task.task)?;
        let mut run = Run::new(
            agent::scrub(&task.task, self.key.as_deref(), 32_000),
            Mode::Worker,
            self.settings.workspace.clone(),
        );
        run.status = "queued".into();
        self.store.save_run(&run)?;
        Ok(run)
    }
    async fn execute(&self, mut run: Run, allow_checks: bool, cancel: CancellationToken) {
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
        run.status = "running".into();
        if self.store.save_run(&run).is_err() {
            return;
        }
        let execution = match agent::Execution::current_process(self.allow_checks && allow_checks) {
            Ok(execution) => execution,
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
            self.provider.clone(),
            execution,
            cancel,
            &mut |_| {},
        )
        .await;
    }
}

fn result(run: &Run) -> Value {
    let events = |kind: &str| {
        run.events
            .iter()
            .filter(|e| e.kind == kind)
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
    };
    json!({
        "id": run.id, "status": run.status, "report": run.answer, "tokens":run.tokens, "git_diff":run.git_diff,
        "changed_files":run.changes.iter().map(|change| &change.path).collect::<Vec<_>>(),
        "tools":events("tool"),"check_output":events("output"),"issues":events("error"),
        "events":run.events
    })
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
                "submit" => {
                    let task: Task = serde_json::from_value(request.params.clone())
                        .map_err(|_| "Некорректное задание")?;
                    let mut queue = active.lock().map_err(|e| e.to_string())?;
                    if queue.len() >= 8 {
                        return Err("Очередь заполнена".into());
                    }
                    let run = worker.prepare(&task)?;
                    let id = run.id.clone();
                    let cancel = CancellationToken::new();
                    queue.insert(id.clone(), cancel.clone());
                    let (worker, active, limit) = (worker.clone(), active.clone(), limit.clone());
                    jobs.spawn(async move {
                        let job_id = run.id.clone();
                        if let Ok(_permit) = limit.acquire().await {
                            worker.execute(run, task.allow_checks, cancel).await;
                        }
                        if let Ok(mut active) = active.lock() {
                            active.remove(&job_id);
                        }
                    });
                    Ok(json!({"id":id,"status":"queued"}))
                }
                "status" => {
                    let run = worker.store.get_run(run_id()?)?;
                    Ok(json!({"id":run.id,"status":run.status}))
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
                _ => Err("Доступны submit, status, result и cancel".into()),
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
        println!("giga-worker run task.json | serve | status ID | result ID\nПараметры run и serve: --workspace DIR --mock --allow-checks");
        return Ok(0);
    }
    let profile = store::default_dir()?;
    let store = Store::open(profile.join("state.sqlite3"))?;
    if command == "status" || command == "result" {
        let id = args.next().ok_or("Укажите идентификатор задачи")?;
        let run = store.get_run(&id)?;
        let output = if command == "status" {
            json!({"id":run.id,"status":run.status})
        } else {
            result(&run)
        };
        response(&output)?;
        return Ok(0);
    }
    let path = match command.as_str() {
        "run" => Some(PathBuf::from(
            args.next().ok_or("Укажите JSON-файл задания")?,
        )),
        "serve" => None,
        _ => return Err("Неизвестный режим. См. --help".into()),
    };
    let (mut workspace, mut mock, mut allow_checks) = (None, false, false);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--workspace" => workspace = Some(args.next().ok_or("Укажите рабочую папку")?),
            "--mock" => mock = true,
            "--allow-checks" => allow_checks = true,
            _ => return Err(format!("Неизвестный параметр {flag}")),
        }
    }
    let _worker_lease = store::lease_file(&profile.join("worker.lock"))?;
    store.mark_worker_interrupted()?;
    let worker = Worker::open(store, workspace, mock, allow_checks)?;
    if let Some(path) = path {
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
        let run = worker.prepare(&task)?;
        let id = run.id.clone();
        let cancel = CancellationToken::new();
        let interrupt = cancel.clone();
        let signal = tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                interrupt.cancel();
            }
        });
        worker.execute(run, task.allow_checks, cancel).await;
        signal.abort();
        let run = worker.store.get_run(&id)?;
        response(&result(&run))?;
        return Ok(if run.status == "done" { 0 } else { 1 });
    }
    serve(worker).await?;
    Ok(0)
}
