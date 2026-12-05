use crate::{
    agent::{self, Execution, Mode},
    extensions::{
        api_budget::{ApiBudgetConfig, ApiBudgetManager, BudgetSnapshot},
        collaboration::{
            detect_changeset_conflicts, ConflictReport, IsolatedWorkspace, ResourceLockManager,
        },
        hooks_engine::{HookDispatchInput, HookEvent, HooksEngine},
        plugin_runtime::{min_profile, PluginRuntime},
        subagent_runtime::{
            get_builtin_profile, SubagentRuntime, SubagentServices, SubagentStatus,
            SubagentTaskRequest,
        },
    },
    provider::Provider,
    store::{PermissionProfile, Run, Settings, Store},
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OrchestrationMode {
    #[default]
    SingleAgent,
    Supervisor,
    SequentialTeam,
    ParallelTeam,
    DeveloperReviewer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OrchestratorNode {
    pub id: String,
    pub title: String,
    pub profile_id: String,
    pub prompt: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub target_files: Vec<String>,
    pub token_budget: u64,
    pub status: NodeStatus,
    pub retries: u32,
    pub tokens_used: u64,
    pub output: Option<String>,
    pub error: Option<String>,
    pub changed_files: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OrchestratorSession {
    pub session_id: String,
    #[serde(default)]
    pub managed_workspace: bool,
    pub task: String,
    pub mode: OrchestrationMode,
    pub status: String,
    pub allow_parallel: bool,
    pub nodes: Vec<OrchestratorNode>,
    pub conflicts: Vec<ConflictReport>,
    pub budget: BudgetSnapshot,
    pub final_summary: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OrchestratorLogEntry {
    pub id: i64,
    pub session_id: String,
    pub node_id: Option<String>,
    pub level: String,
    pub message: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OrchestratorConfig {
    pub mode: OrchestrationMode,
    #[serde(default)]
    pub allow_parallel: bool,
    #[serde(default = "default_max_parallel")]
    pub max_parallel: usize,
    #[serde(default = "default_total_tokens")]
    pub total_token_budget: u64,
    #[serde(default = "default_rpm")]
    pub rpm_limit: u32,
    #[serde(default = "default_review_rounds")]
    pub max_review_rounds: u32,
}

impl Default for OrchestratorConfig {
    fn default() -> Self {
        Self {
            mode: OrchestrationMode::SequentialTeam,
            allow_parallel: false,
            max_parallel: 2,
            total_token_budget: 200_000,
            rpm_limit: 20,
            max_review_rounds: 2,
        }
    }
}

fn default_max_parallel() -> usize {
    2
}
fn default_total_tokens() -> u64 {
    200_000
}
fn default_rpm() -> u32 {
    20
}
fn default_review_rounds() -> u32 {
    2
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn init_tables(store: &Store) -> Result<(), String> {
    store
        .connection()?
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS orchestrator_sessions (
                session_id TEXT PRIMARY KEY,
                mode TEXT NOT NULL,
                status TEXT NOT NULL,
                session_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS orchestrator_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                node_id TEXT,
                level TEXT NOT NULL,
                message TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );",
        )
        .map_err(|e| format!("Инициализация таблиц Giga Orchestrator: {e}"))
}

/// Decomposes a complex task into specialist nodes based on orchestration mode.
pub fn decompose_task(task: &str, mode: OrchestrationMode, total_budget: u64) -> Vec<OrchestratorNode> {
    let lower = task.to_lowercase();
    match mode {
        OrchestrationMode::SingleAgent => vec![OrchestratorNode {
            id: "main".into(),
            title: "Выполнение задачи".into(),
            profile_id: "senior_developer".into(),
            prompt: task.to_string(),
            depends_on: vec![],
            target_files: vec![],
            token_budget: total_budget,
            status: NodeStatus::Pending,
            retries: 0,
            tokens_used: 0,
            output: None,
            error: None,
            changed_files: vec![],
        }],
        OrchestrationMode::DeveloperReviewer => vec![
            OrchestratorNode {
                id: "dev".into(),
                title: "Реализация (Developer)".into(),
                profile_id: "senior_developer".into(),
                prompt: format!("Реализуй задачу:\n{task}"),
                depends_on: vec![],
                target_files: vec![],
                token_budget: (total_budget * 55) / 100,
                status: NodeStatus::Pending,
                retries: 0,
                tokens_used: 0,
                output: None,
                error: None,
                changed_files: vec![],
            },
            OrchestratorNode {
                id: "review".into(),
                title: "Независимое ревью (Reviewer)".into(),
                profile_id: "reviewer".into(),
                prompt: format!("Проверь реализацию задачи:\n{task}"),
                depends_on: vec!["dev".into()],
                target_files: vec![],
                token_budget: (total_budget * 25) / 100,
                status: NodeStatus::Pending,
                retries: 0,
                tokens_used: 0,
                output: None,
                error: None,
                changed_files: vec![],
            },
            OrchestratorNode {
                id: "fix".into(),
                title: "Исправление замечаний".into(),
                profile_id: "senior_developer".into(),
                prompt: format!("Устрани замечания ревьюера по задаче:\n{task}"),
                depends_on: vec!["review".into()],
                target_files: vec![],
                token_budget: (total_budget * 20) / 100,
                status: NodeStatus::Pending,
                retries: 0,
                tokens_used: 0,
                output: None,
                error: None,
                changed_files: vec![],
            },
        ],
        OrchestrationMode::SequentialTeam | OrchestrationMode::Supervisor | OrchestrationMode::ParallelTeam => {
            if lower.contains("сайт") || lower.contains("website") || lower.contains("frontend") || lower.contains("ui") {
                vec![
                    OrchestratorNode {
                        id: "architect".into(),
                        title: "План архитектуры".into(),
                        profile_id: "architect".into(),
                        prompt: format!("Спроектируй архитектуру для задачи:\n{task}"),
                        depends_on: vec![],
                        target_files: vec![],
                        token_budget: total_budget / 4,
                        status: NodeStatus::Pending,
                        retries: 0,
                        tokens_used: 0,
                        output: None,
                        error: None,
                        changed_files: vec![],
                    },
                    OrchestratorNode {
                        id: "frontend".into(),
                        title: "Создание интерфейса".into(),
                        profile_id: "frontend_developer".into(),
                        prompt: format!("Реализуй фронтенд для задачи:\n{task}"),
                        depends_on: vec!["architect".into()],
                        target_files: vec![],
                        token_budget: total_budget / 2,
                        status: NodeStatus::Pending,
                        retries: 0,
                        tokens_used: 0,
                        output: None,
                        error: None,
                        changed_files: vec![],
                    },
                    OrchestratorNode {
                        id: "qa".into(),
                        title: "QA-проверка".into(),
                        profile_id: "qa_engineer".into(),
                        prompt: format!("Проверь функциональность и тесты для задачи:\n{task}"),
                        depends_on: vec!["frontend".into()],
                        target_files: vec![],
                        token_budget: total_budget / 4,
                        status: NodeStatus::Pending,
                        retries: 0,
                        tokens_used: 0,
                        output: None,
                        error: None,
                        changed_files: vec![],
                    },
                ]
            } else {
                vec![
                    OrchestratorNode {
                        id: "research".into(),
                        title: "Исследование причины и контекста".into(),
                        profile_id: "researcher".into(),
                        prompt: format!("Исследуй репозиторий и найди причину/контекст:\n{task}"),
                        depends_on: vec![],
                        target_files: vec![],
                        token_budget: total_budget / 4,
                        status: NodeStatus::Pending,
                        retries: 0,
                        tokens_used: 0,
                        output: None,
                        error: None,
                        changed_files: vec![],
                    },
                    OrchestratorNode {
                        id: "implement".into(),
                        title: "Реализация / исправление".into(),
                        profile_id: "senior_developer".into(),
                        prompt: format!("Выполни изменения по задаче:\n{task}"),
                        depends_on: vec!["research".into()],
                        target_files: vec![],
                        token_budget: total_budget / 2,
                        status: NodeStatus::Pending,
                        retries: 0,
                        tokens_used: 0,
                        output: None,
                        error: None,
                        changed_files: vec![],
                    },
                    OrchestratorNode {
                        id: "qa".into(),
                        title: "Проверка и регрессионные тесты".into(),
                        profile_id: "qa_engineer".into(),
                        prompt: format!("Проверь изменения и тесты по задаче:\n{task}"),
                        depends_on: vec!["implement".into()],
                        target_files: vec![],
                        token_budget: total_budget / 4,
                        status: NodeStatus::Pending,
                        retries: 0,
                        tokens_used: 0,
                        output: None,
                        error: None,
                        changed_files: vec![],
                    },
                ]
            }
        }
    }
}

#[derive(Clone)]
pub struct GigaOrchestrator {
    store: Store,
    subagents: SubagentRuntime,
    hooks: HooksEngine,
    plugins: PluginRuntime,
    locks: ResourceLockManager,
    paused: Arc<Mutex<BTreeSet<String>>>,
}

impl GigaOrchestrator {
    pub fn new(store: Store) -> Result<Self, String> {
        init_tables(&store)?;
        let subagents = SubagentRuntime::new(store.clone())?;
        let hooks = HooksEngine::new(store.clone())?;
        let plugins = PluginRuntime::new(store.clone())?;
        Ok(Self {
            store,
            subagents,
            hooks,
            plugins,
            locks: ResourceLockManager::new(),
            paused: Arc::new(Mutex::new(BTreeSet::new())),
        })
    }

    pub async fn request_pause(&self, session_id: &str) {
        self.paused.lock().await.insert(session_id.to_string());
    }

    pub fn list_sessions(&self) -> Result<Vec<OrchestratorSession>, String> {
        let db = self.store.connection()?;
        let mut stmt = db
            .prepare("SELECT session_json FROM orchestrator_sessions ORDER BY updated_at DESC LIMIT 50")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            if let Ok(s) = serde_json::from_str::<OrchestratorSession>(&row) {
                out.push(s);
            }
        }
        Ok(out)
    }

    pub fn get_session(&self, session_id: &str) -> Result<Option<OrchestratorSession>, String> {
        let db = self.store.connection()?;
        let raw = db
            .query_row(
                "SELECT session_json FROM orchestrator_sessions WHERE session_id=?1",
                params![session_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn list_logs(&self, session_id: &str, limit: usize) -> Result<Vec<OrchestratorLogEntry>, String> {
        let db = self.store.connection()?;
        let cap = i64::try_from(limit.clamp(1, 500)).unwrap_or(100);
        let mut stmt = db
            .prepare("SELECT id, session_id, node_id, level, message, created_at FROM orchestrator_logs WHERE session_id=?1 ORDER BY id DESC LIMIT ?2")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![session_id, cap], |r| {
                Ok(OrchestratorLogEntry {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    node_id: r.get(2)?,
                    level: r.get(3)?,
                    message: r.get(4)?,
                    created_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        Ok(rows.flatten().collect())
    }

    fn save_session(&self, session: &OrchestratorSession) -> Result<(), String> {
        let json = serde_json::to_string(session).map_err(|e| e.to_string())?;
        let mode_str = serde_json::to_string(&session.mode).unwrap_or_default();
        self.store
            .connection()?
            .execute(
                "INSERT OR REPLACE INTO orchestrator_sessions (session_id, mode, status, session_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    session.session_id,
                    mode_str.trim_matches('"'),
                    session.status,
                    json,
                    now_epoch()
                ],
            )
            .map_err(|e| format!("Ошибка сохранения сессии оркестратора: {e}"))?;
        Ok(())
    }

    fn log(&self, session_id: &str, node_id: Option<&str>, level: &str, msg: &str) {
        if let Ok(db) = self.store.connection() {
            let _ = db.execute(
                "INSERT INTO orchestrator_logs (session_id, node_id, level, message, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![session_id, node_id, level, msg, now_epoch()],
            );
        }
    }

    /// Runs a task through Giga Orchestrator.
    /// In `SingleAgent` mode, executes directly via `agent::execute` with zero extra subagent overhead.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_task(
        &self,
        task: &str,
        config: OrchestratorConfig,
        custom_nodes: Option<Vec<OrchestratorNode>>,
        settings: &Settings,
        execution: &Execution,
        provider: Provider,
        cancel: CancellationToken,
    ) -> Result<OrchestratorSession, String> {
        let workspace_id = Uuid::new_v4().to_string();
        let session_id = format!("orch-{workspace_id}");
        let now = now_epoch();
        let mut settings = settings.clone();
        let mut scoped_execution = execution.clone();
        let managed = if settings.workspace.is_empty() {
            let area = self.store.managed_workspace(&workspace_id, true)?;
            settings.workspace = area.path.clone();
            settings.extra_dirs.clear();
            settings.project_memory_enabled = false;
            scoped_execution.allow_checks = false;
            scoped_execution.allow_commands = false;
            scoped_execution.allow_git_write = false;
            scoped_execution.hooks = None;
            scoped_execution.plugin_runtime = None;
            scoped_execution.computer = None;
            scoped_execution.browser = None;
            scoped_execution.mcp = None;
            let lease = crate::store::workspace_lease(&area.path)?;
            Some((area, lease))
        } else {
            None
        };
        let managed_workspace = managed.is_some();
        let execution = &scoped_execution;

        // SingleAgent fast-path: zero extra subagent overhead, with shared budget/hooks/plugins
        if config.mode == OrchestrationMode::SingleAgent {
            let budget_mgr = Arc::new(ApiBudgetManager::new(ApiBudgetConfig {
                total_token_budget: config.total_token_budget,
                max_concurrency: 1,
                rpm_limit: config.rpm_limit,
                ..ApiBudgetConfig::default()
            }));
            let mut exec = execution.clone();
            if exec.api_budget.is_none() {
                exec.api_budget = Some((budget_mgr.clone(), "main".into()));
            }
            if !managed_workspace && exec.hooks.is_none() {
                exec.hooks = Some(Arc::new(self.hooks.clone()));
            }
            if !managed_workspace && exec.plugin_runtime.is_none() {
                exec.plugin_runtime = Some(Arc::new(self.plugins.clone()));
            }

            let mut run = Run::new(task.to_string(), settings.mode_or_agent(), settings.workspace.clone());
            if managed_workspace {
                run.id = workspace_id;
                run.managed_workspace = true;
            }
            run.max_steps = settings.max_steps;
            run.token_limit = config.total_token_budget.min(settings.token_limit);
            run.allow_checks = exec.allow_checks;
            run.allow_commands = exec.allow_commands;
            run.allow_git_write = exec.allow_git_write;

            let finished = agent::execute(
                &self.store,
                run,
                &settings,
                provider,
                exec,
                cancel.clone(),
                &mut |_ev| {},
            )
            .await;

            let tokens = finished.tokens_used();

            let session = OrchestratorSession {
                session_id: session_id.clone(),
                managed_workspace,
                task: task.to_string(),
                mode: OrchestrationMode::SingleAgent,
                status: finished.status.clone(),
                allow_parallel: false,
                nodes: vec![OrchestratorNode {
                    id: "main".into(),
                    title: "Одиночный агент".into(),
                    profile_id: "senior_developer".into(),
                    prompt: task.to_string(),
                    depends_on: vec![],
                    target_files: vec![],
                    token_budget: config.total_token_budget,
                    status: if finished.status == "done" {
                        NodeStatus::Completed
                    } else {
                        NodeStatus::Failed
                    },
                    retries: 0,
                    tokens_used: tokens,
                    output: Some(finished.answer.clone()),
                    error: None,
                    changed_files: finished.changes.iter().map(|c| c.path.clone()).collect(),
                }],
                conflicts: vec![],
                budget: budget_mgr.snapshot(),
                final_summary: finished.answer,
                created_at: now,
                updated_at: now_epoch(),
            };
            self.save_session(&session)?;
            return Ok(session);
        }

        let effective_parallel = config.mode == OrchestrationMode::ParallelTeam && config.allow_parallel;
        let concurrency = if effective_parallel {
            config.max_parallel.clamp(1, 4)
        } else {
            1
        };

        let budget_mgr = Arc::new(ApiBudgetManager::new(ApiBudgetConfig {
            total_token_budget: config.total_token_budget,
            max_concurrency: concurrency,
            rpm_limit: config.rpm_limit,
            ..ApiBudgetConfig::default()
        }));

        let nodes = custom_nodes.unwrap_or_else(|| {
            decompose_task(task, config.mode, config.total_token_budget)
        });
        for n in &nodes {
            let _ = budget_mgr.allocate_subagent_budget(&n.id, n.token_budget);
        }

        let mut session = OrchestratorSession {
            session_id: session_id.clone(),
            managed_workspace,
            task: task.to_string(),
            mode: config.mode,
            status: "running".into(),
            allow_parallel: effective_parallel,
            nodes,
            conflicts: vec![],
            budget: budget_mgr.snapshot(),
            final_summary: String::new(),
            created_at: now,
            updated_at: now,
        };
        self.save_session(&session)?;
        self.log(&session_id, None, "info", "Сессия оркестратора запущена");

        loop {
            if cancel.is_cancelled() {
                session.status = "cancelled".into();
                session.updated_at = now_epoch();
                session.budget = budget_mgr.snapshot();
                self.save_session(&session)?;
                return Ok(session);
            }
            if self.paused.lock().await.remove(&session_id) {
                session.status = "paused".into();
                session.updated_at = now_epoch();
                session.budget = budget_mgr.snapshot();
                self.save_session(&session)?;
                return Ok(session);
            }

            let completed_ids: BTreeSet<String> = session
                .nodes
                .iter()
                .filter(|n| n.status == NodeStatus::Completed)
                .map(|n| n.id.clone())
                .collect();

            let ready_indices: Vec<usize> = session
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| {
                    n.status == NodeStatus::Pending
                        && n.depends_on.iter().all(|d| completed_ids.contains(d))
                })
                .map(|(idx, _)| idx)
                .take(concurrency)
                .collect();

            if ready_indices.is_empty() {
                let any_failed = session.nodes.iter().any(|n| n.status == NodeStatus::Failed);
                let any_pending = session.nodes.iter().any(|n| n.status == NodeStatus::Pending);
                if any_failed || any_pending {
                    session.status = "failed".into();
                } else {
                    session.status = "completed".into();
                }
                break;
            }

            // Acquire file locks for target_files before executing
            let mut locked_agents = Vec::new();
            let mut runnable = Vec::new();
            for idx in ready_indices {
                let node_id = session.nodes[idx].id.clone();
                let mut lock_err = None;
                for f in &session.nodes[idx].target_files {
                    if let Err(conflict) = self.locks.try_acquire(&node_id, f) {
                        lock_err = Some(conflict);
                        break;
                    }
                }
                if let Some(conflict) = lock_err {
                    self.locks.release_agent(&node_id);
                    session.conflicts.push(conflict.clone());
                    session.nodes[idx].status = NodeStatus::Failed;
                    session.nodes[idx].error = Some(conflict.reason.clone());
                    self.log(&session_id, Some(&node_id), "error", &conflict.reason);
                } else {
                    locked_agents.push(node_id);
                    session.nodes[idx].status = NodeStatus::Running;
                    runnable.push(idx);
                }
            }
            self.save_session(&session)?;

            let mut join_set = tokio::task::JoinSet::new();
            for idx in runnable {
                let node = session.nodes[idx].clone();
                let mut dep_context = String::new();
                for dep_id in &node.depends_on {
                    if let Some(dep_node) = session.nodes.iter().find(|n| &n.id == dep_id) {
                        if let Some(out) = &dep_node.output {
                            dep_context.push_str(&format!("[{}]: {}\n", dep_node.title, out));
                        }
                    }
                }

                let sub_rt = self.subagents.clone();
                let hooks = (!managed_workspace).then(|| self.hooks.clone());
                let plugins = (!managed_workspace).then(|| self.plugins.clone());
                let mgr = budget_mgr.clone();
                let locks = self.locks.clone();
                let sess_id = session_id.clone();
                let s_clone = settings.clone();
                let e_clone = execution.clone();
                let p_clone = provider.clone();
                let c_clone = cancel.child_token();

                join_set.spawn(async move {
                    if let Err(e) = mgr.can_request(&node.id) {
                        return (idx, Ok(Err(e)));
                    }

                    if let Some(hooks) = &hooks {
                        let hook_out = hooks
                            .dispatch(
                                HookEvent::SubagentStart,
                                &HookDispatchInput {
                                    run_id: sess_id.clone(),
                                    agent_role: Some(node.profile_id.clone()),
                                    payload: node.prompt.clone(),
                                    permission_profile: s_clone.permission_profile,
                                    ..HookDispatchInput::default()
                                },
                            )
                            .await;
                        match hook_out {
                            Ok(out) => {
                                if out.blocked {
                                    let reason = out.block_reason.unwrap_or_else(|| {
                                        "Запуск субагента заблокирован hook".into()
                                    });
                                    return (idx, Ok(Err(reason)));
                                }
                                for ctx in out.injected_contexts {
                                    dep_context.push_str(&format!("[Hook]: {ctx}\n"));
                                }
                            }
                            Err(e) => return (idx, Ok(Err(e))),
                        }
                    }

                    let profile = if managed_workspace {
                        get_builtin_profile(&node.profile_id)
                    } else {
                        sub_rt.resolve_profile(&node.profile_id)
                    }
                    .or_else(|| get_builtin_profile("senior_developer"))
                    .unwrap();
                    let effective_profile =
                        min_profile(profile.permission_profile, s_clone.permission_profile);
                    let needs_isolation = matches!(profile.mode, Mode::Agent | Mode::Worker)
                        && effective_profile != PermissionProfile::ReadOnly;

                    let iso = if needs_isolation {
                        match IsolatedWorkspace::create_temp_copy(Path::new(&s_clone.workspace)) {
                            Ok(iso) => Some(iso),
                            Err(e) => return (idx, Ok(Err(e))),
                        }
                    } else {
                        None
                    };
                    let run_workspace = iso
                        .as_ref()
                        .map(|i| i.path.to_string_lossy().to_string())
                        .unwrap_or_else(|| s_clone.workspace.clone());

                    let res = sub_rt
                        .execute_subagent_with_services(
                            &profile,
                            &SubagentTaskRequest {
                                parent_run_id: sess_id.clone(),
                                profile_id: profile.id.clone(),
                                task: node.prompt.clone(),
                                workspace: run_workspace,
                                context_notes: if dep_context.is_empty() {
                                    None
                                } else {
                                    Some(dep_context)
                                },
                                max_steps_override: None,
                                token_budget_override: Some(node.token_budget),
                            },
                            &s_clone,
                            &e_clone,
                            p_clone,
                            SubagentServices {
                                api_budget: Some((mgr, node.id.clone())),
                                hooks: hooks.clone().map(Arc::new),
                                plugin_runtime: plugins.map(Arc::new),
                            },
                            c_clone.clone(),
                        )
                        .await;

                    if let Some(hooks) = hooks {
                        let _ = hooks
                            .dispatch(
                                HookEvent::SubagentStop,
                                &HookDispatchInput {
                                    run_id: sess_id,
                                    agent_role: Some(node.profile_id.clone()),
                                    payload: node.id.clone(),
                                    permission_profile: s_clone.permission_profile,
                                    ..HookDispatchInput::default()
                                },
                            )
                            .await;
                    }

                    // Merge isolated workspace changes safely with lock & baseline hash check
                    if let (Some(mut iso_ws), Ok(ref sub_res)) = (iso, &res) {
                        if !c_clone.is_cancelled() && sub_res.status == SubagentStatus::Completed
                            && !sub_res.changed_files.is_empty()
                        {
                            if let Err(conflict) = iso_ws.merge_changes_back(
                                Path::new(&s_clone.workspace),
                                &sub_res.changed_files,
                                &locks,
                                &node.id,
                            ) {
                                let _ = iso_ws.rollback();
                                return (idx, Err(conflict));
                            }
                        }
                        let _ = iso_ws.rollback();
                    }

                    (idx, Ok(res))
                });
            }

            while let Some(joined) = join_set.join_next().await {
                let (idx, wrapped) = joined.map_err(|e| e.to_string())?;
                let node_id = session.nodes[idx].id.clone();
                self.locks.release_agent(&node_id);

                let res = match wrapped {
                    Ok(r) => r,
                    Err(conflict) => {
                        session.conflicts.push(conflict.clone());
                        session.nodes[idx].status = NodeStatus::Failed;
                        session.nodes[idx].error = Some(conflict.reason.clone());
                        self.log(&session_id, Some(&node_id), "error", &conflict.reason);
                        continue;
                    }
                };

                match res {
                    Ok(sub_res) if sub_res.status == SubagentStatus::Completed => {
                        session.nodes[idx].status = NodeStatus::Completed;
                        session.nodes[idx].tokens_used += sub_res.tokens_used;
                        session.nodes[idx].output = Some(sub_res.summary);
                        session.nodes[idx].changed_files = sub_res.changed_files;
                        self.log(&session_id, Some(&node_id), "info", "Подзадача завершена");
                    }
                    Ok(sub_res) => {
                        session.nodes[idx].tokens_used += sub_res.tokens_used;
                        if session.nodes[idx].retries == 0
                            && sub_res.status != SubagentStatus::BudgetExhausted
                            && sub_res.status != SubagentStatus::Cancelled
                        {
                            // Automatic reassignment / retry once
                            session.nodes[idx].retries += 1;
                            session.nodes[idx].status = NodeStatus::Pending;
                            self.log(
                                &session_id,
                                Some(&node_id),
                                "warn",
                                "Подзадача переназначена на повторное выполнение",
                            );
                        } else {
                            session.nodes[idx].status = NodeStatus::Failed;
                            session.nodes[idx].error = Some(
                                sub_res
                                    .stop_reason
                                    .unwrap_or_else(|| "Подзадача не выполнена".into()),
                            );
                            self.log(&session_id, Some(&node_id), "error", "Подзадача завершилась с ошибкой");
                        }
                    }
                    Err(err) => {
                        session.nodes[idx].status = NodeStatus::Failed;
                        session.nodes[idx].error = Some(err.clone());
                        self.log(&session_id, Some(&node_id), "error", &err);
                    }
                }
            }

            // Detect post-step changeset conflicts
            let pairs: Vec<(String, Vec<String>)> = session
                .nodes
                .iter()
                .filter(|n| !n.changed_files.is_empty())
                .map(|n| (n.id.clone(), n.changed_files.clone()))
                .collect();
            let refs: Vec<(&str, &[String])> = pairs
                .iter()
                .map(|(id, files)| (id.as_str(), files.as_slice()))
                .collect();
            let new_conflicts = detect_changeset_conflicts(&refs);
            for c in new_conflicts {
                if !session.conflicts.contains(&c) {
                    session.conflicts.push(c);
                }
            }

            session.budget = budget_mgr.snapshot();
            session.updated_at = now_epoch();
            self.save_session(&session)?;
        }

        session.final_summary = session
            .nodes
            .iter()
            .filter_map(|n| n.output.as_ref().map(|o| format!("### {}\n{}", n.title, o)))
            .collect::<Vec<_>>()
            .join("\n\n");
        session.budget = budget_mgr.snapshot();
        session.updated_at = now_epoch();
        self.save_session(&session)?;
        Ok(session)
    }
}

trait SettingsModeExt {
    fn mode_or_agent(&self) -> crate::agent::Mode;
}

impl SettingsModeExt for Settings {
    fn mode_or_agent(&self) -> crate::agent::Mode {
        crate::agent::Mode::Agent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Source;

    #[test]
    fn decomposes_modes_properly() {
        let dr = decompose_task("Add feature X", OrchestrationMode::DeveloperReviewer, 100_000);
        assert_eq!(dr.len(), 3);
        assert_eq!(dr[0].profile_id, "senior_developer");
        assert_eq!(dr[1].profile_id, "reviewer");

        let web = decompose_task("Создай сайт-визитку", OrchestrationMode::SequentialTeam, 100_000);
        assert_eq!(web.len(), 3);
        assert_eq!(web[1].profile_id, "frontend_developer");
    }

    #[tokio::test]
    async fn orchestrator_runs_single_agent_and_developer_reviewer_with_mock() {
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("main.rs"), "fn main() {}").unwrap();

        let store = Store::open(temp.path().join("giga.db")).unwrap();
        let orch = GigaOrchestrator::new(store).unwrap();

        let settings = Settings {
            source: Source::Mock,
            model: "giga-harness-mock".into(),
            workspace: ws.to_string_lossy().to_string(),
            ..Settings::default()
        };

        let exec = Execution::current_process(false).unwrap();
        let provider = Provider::new(Source::Mock, String::new(), None).unwrap();

        // SingleAgent mode
        let single = orch
            .run_task(
                "Прочитай main.rs",
                OrchestratorConfig {
                    mode: OrchestrationMode::SingleAgent,
                    ..OrchestratorConfig::default()
                },
                None,
                &settings,
                &exec,
                provider.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(single.status, "done");

        // DeveloperReviewer mode
        let dr = orch
            .run_task(
                "Проверь main.rs",
                OrchestratorConfig {
                    mode: OrchestrationMode::DeveloperReviewer,
                    total_token_budget: 60_000,
                    ..OrchestratorConfig::default()
                },
                None,
                &settings,
                &exec,
                provider,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(dr.status, "completed");
        assert_eq!(dr.nodes.len(), 3);
        assert!(dr.nodes.iter().all(|n| n.status == NodeStatus::Completed));
    }
}
