use crate::{
    agent::{Execution, Mode},
    extensions::{
        api_budget::{ApiBudgetConfig, ApiBudgetManager},
        collaboration::{IsolatedWorkspace, ResourceLockManager},
        contracts,
        hooks_engine::HooksEngine,
        plugin_runtime::{min_profile, PluginRuntime},
        subagent_runtime::{
            get_builtin_profile, SubagentRuntime, SubagentServices, SubagentStatus,
            SubagentTaskRequest,
        },
    },
    provider::{Provider, Source},
    store::{PermissionProfile, Settings, Store},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    future::Future,
    path::Path,
    pin::Pin,
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepCondition {
    Always,
    OnSuccess { step_id: String },
    OnFailure { step_id: String },
    OutputContains { step_id: String, text: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FailurePolicy {
    FailWorkflow,
    Continue,
    Fallback { step_id: String },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkflowStep {
    pub id: String,
    pub title: String,
    pub prompt: String,
    #[serde(default)]
    pub mode: Option<Mode>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default = "default_step_condition")]
    pub condition: StepCondition,
    #[serde(default)]
    pub max_retries: u32,
    #[serde(default = "default_failure_policy")]
    pub on_failure: FailurePolicy,
    #[serde(default)]
    pub requires_approval: bool,
    #[serde(default)]
    pub token_budget: Option<u64>,
    #[serde(default)]
    pub tool_hints: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkflowDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub mode: Mode,
    #[serde(default)]
    pub permission_profile: PermissionProfile,
    #[serde(default = "default_workflow_budget")]
    pub max_tokens: u64,
    #[serde(default = "default_parallelism")]
    pub max_parallel: usize,
    pub steps: Vec<WorkflowStep>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStatus {
    Pending,
    Running,
    Paused,
    WaitingApproval,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Skipped,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StepCheckpoint {
    pub step_id: String,
    pub status: StepStatus,
    pub attempts: u32,
    pub tokens_used: u64,
    pub output: Option<String>,
    pub error: Option<String>,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkflowRunState {
    pub instance_id: String,
    pub workflow_id: String,
    pub task: String,
    pub status: WorkflowStatus,
    pub tokens_used: u64,
    pub max_tokens: u64,
    pub checkpoints: BTreeMap<String, StepCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context_binding: Option<String>,
    #[serde(default)]
    pub approved_steps: BTreeSet<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkflowLogEntry {
    pub id: i64,
    pub instance_id: String,
    pub step_id: Option<String>,
    pub level: String,
    pub message: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StepExecutionInput {
    pub instance_id: String,
    pub workflow_id: String,
    pub task: String,
    pub step: WorkflowStep,
    pub dependency_outputs: BTreeMap<String, String>,
    pub remaining_tokens: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StepExecutionOutput {
    pub ok: bool,
    pub summary: String,
    pub tokens_used: u64,
    #[serde(default)]
    pub artifacts: Value,
}

pub type StepExecutor = Arc<
    dyn Fn(
            StepExecutionInput,
            CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<StepExecutionOutput, String>> + Send>>
        + Send
        + Sync,
>;

pub type ApprovalCallback = Arc<
    dyn Fn(String, WorkflowStep) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync,
>;

fn default_step_condition() -> StepCondition {
    StepCondition::Always
}
fn default_failure_policy() -> FailurePolicy {
    FailurePolicy::FailWorkflow
}
fn default_workflow_budget() -> u64 {
    200_000
}
fn default_parallelism() -> usize {
    2
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn init_tables(store: &Store) -> Result<(), String> {
    store
        .connection()?
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS workflow_runs (
                instance_id TEXT PRIMARY KEY,
                workflow_id TEXT NOT NULL,
                task TEXT NOT NULL,
                definition_json TEXT NOT NULL,
                state_json TEXT NOT NULL,
                status TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS workflow_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                instance_id TEXT NOT NULL,
                step_id TEXT,
                level TEXT NOT NULL,
                message TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );",
        )
        .map_err(|e| format!("Инициализация таблиц Workflow Engine: {e}"))
}

pub fn validate_workflow_dag(def: &WorkflowDefinition) -> Result<(), String> {
    if !valid_id(&def.id) {
        return Err("Некорректный ID workflow".into());
    }
    if def.steps.is_empty() || def.steps.len() > 32 {
        return Err("Workflow должен содержать от 1 до 32 шагов".into());
    }
    let mut ids = BTreeSet::new();
    for s in &def.steps {
        if !valid_id(&s.id) {
            return Err(format!("Некорректный ID шага workflow: {}", s.id));
        }
        if !ids.insert(s.id.as_str()) {
            return Err(format!("Дублирующийся шаг workflow: {}", s.id));
        }
    }
    for s in &def.steps {
        for dep in &s.depends_on {
            if !ids.contains(dep.as_str()) {
                return Err(format!("Шаг {} зависит от несуществующего шага {}", s.id, dep));
            }
            if dep == &s.id {
                return Err(format!("Шаг {} не может зависеть сам от себя", s.id));
            }
        }
    }
    // Kahn's algorithm for cycle detection
    let mut in_deg: HashMap<&str, usize> = def.steps.iter().map(|s| (s.id.as_str(), s.depends_on.len())).collect();
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for s in &def.steps {
        for dep in &s.depends_on {
            adj.entry(dep.as_str()).or_default().push(s.id.as_str());
        }
    }
    let mut queue: Vec<&str> = in_deg
        .iter()
        .filter_map(|(k, v)| if *v == 0 { Some(*k) } else { None })
        .collect();
    let mut visited = 0usize;
    while let Some(node) = queue.pop() {
        visited += 1;
        if let Some(children) = adj.get(node) {
            for ch in children {
                if let Some(deg) = in_deg.get_mut(ch) {
                    *deg -= 1;
                    if *deg == 0 {
                        queue.push(ch);
                    }
                }
            }
        }
    }
    if visited != def.steps.len() {
        return Err("Обнаружен цикл в DAG зависимостях workflow".into());
    }
    Ok(())
}

pub fn builtin_workflows() -> Vec<WorkflowDefinition> {
    vec![
        WorkflowDefinition {
            id: "feature-dev".into(),
            name: "Разработка новой функции".into(),
            description: "Архитектура, параллельная реализация backend/frontend, ревью и тесты".into(),
            mode: Mode::Agent,
            permission_profile: PermissionProfile::Workspace,
            max_tokens: 180_000,
            max_parallel: 2,
            steps: vec![
                WorkflowStep {
                    id: "design".into(),
                    title: "Проектирование".into(),
                    prompt: "Проанализируй требования и сформируй план изменений".into(),
                    mode: Some(Mode::Plan),
                    role: Some("architect".into()),
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(30_000),
                    tool_hints: vec!["read".into(), "search".into()],
                },
                WorkflowStep {
                    id: "implement".into(),
                    title: "Реализация".into(),
                    prompt: "Реализуй новую функцию согласно плану".into(),
                    mode: Some(Mode::Agent),
                    role: Some("senior_developer".into()),
                    depends_on: vec!["design".into()],
                    condition: StepCondition::OnSuccess { step_id: "design".into() },
                    max_retries: 1,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(80_000),
                    tool_hints: vec!["edit".into(), "write".into()],
                },
                WorkflowStep {
                    id: "review".into(),
                    title: "Код-ревью".into(),
                    prompt: "Проверь дифф на дефекты и соответствие контрактам".into(),
                    mode: Some(Mode::Review),
                    role: Some("reviewer".into()),
                    depends_on: vec!["implement".into()],
                    condition: StepCondition::OnSuccess { step_id: "implement".into() },
                    max_retries: 0,
                    on_failure: FailurePolicy::Continue,
                    requires_approval: false,
                    token_budget: Some(30_000),
                    tool_hints: vec!["read".into(), "git".into()],
                },
                WorkflowStep {
                    id: "verify".into(),
                    title: "Проверка и тесты".into(),
                    prompt: "Запусти тесты и проверь сборку".into(),
                    mode: Some(Mode::Agent),
                    role: Some("qa_engineer".into()),
                    depends_on: vec!["implement".into()],
                    condition: StepCondition::OnSuccess { step_id: "implement".into() },
                    max_retries: 1,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: true,
                    token_budget: Some(40_000),
                    tool_hints: vec!["check".into()],
                },
            ],
        },
        WorkflowDefinition {
            id: "bug-fix".into(),
            name: "Исправление ошибки".into(),
            description: "Поиск первопричины, исправление и регрессионное тестирование".into(),
            mode: Mode::Agent,
            permission_profile: PermissionProfile::Workspace,
            max_tokens: 120_000,
            max_parallel: 1,
            steps: vec![
                WorkflowStep {
                    id: "investigate".into(),
                    title: "Диагностика".into(),
                    prompt: "Найди первопричину ошибки и воспроизведи её".into(),
                    mode: Some(Mode::Plan),
                    role: Some("researcher".into()),
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(30_000),
                    tool_hints: vec!["search".into(), "read".into()],
                },
                WorkflowStep {
                    id: "fix".into(),
                    title: "Исправление".into(),
                    prompt: "Внеси минимальное надёжное исправление".into(),
                    mode: Some(Mode::Agent),
                    role: Some("senior_developer".into()),
                    depends_on: vec!["investigate".into()],
                    condition: StepCondition::OnSuccess { step_id: "investigate".into() },
                    max_retries: 1,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(50_000),
                    tool_hints: vec!["edit".into()],
                },
                WorkflowStep {
                    id: "regression".into(),
                    title: "Регрессионные тесты".into(),
                    prompt: "Запусти тесты для подтверждения исправления".into(),
                    mode: Some(Mode::Agent),
                    role: Some("qa_engineer".into()),
                    depends_on: vec!["fix".into()],
                    condition: StepCondition::OnSuccess { step_id: "fix".into() },
                    max_retries: 1,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: true,
                    token_budget: Some(40_000),
                    tool_hints: vec!["check".into()],
                },
            ],
        },
        WorkflowDefinition {
            id: "website-build".into(),
            name: "Создание сайта".into(),
            description: "Архитектура, UI/UX-система, верстка и функциональная проверка".into(),
            mode: Mode::Agent,
            permission_profile: PermissionProfile::Workspace,
            max_tokens: 160_000,
            max_parallel: 2,
            steps: vec![
                WorkflowStep {
                    id: "plan".into(),
                    title: "Архитектура и структура".into(),
                    prompt: "Спроектируй структуру страниц и компонентов".into(),
                    mode: Some(Mode::Plan),
                    role: Some("architect".into()),
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(25_000),
                    tool_hints: vec!["list".into(), "read".into()],
                },
                WorkflowStep {
                    id: "design_tokens".into(),
                    title: "UI/UX и дизайн-система".into(),
                    prompt: "Определи палитру, типографику и сетку".into(),
                    mode: Some(Mode::Agent),
                    role: Some("ui_ux_designer".into()),
                    depends_on: vec!["plan".into()],
                    condition: StepCondition::OnSuccess { step_id: "plan".into() },
                    max_retries: 0,
                    on_failure: FailurePolicy::Continue,
                    requires_approval: false,
                    token_budget: Some(25_000),
                    tool_hints: vec!["write".into()],
                },
                WorkflowStep {
                    id: "frontend".into(),
                    title: "Разработка фронтенда".into(),
                    prompt: "Создай HTML/CSS/TS компоненты сайта".into(),
                    mode: Some(Mode::Agent),
                    role: Some("frontend_developer".into()),
                    depends_on: vec!["design_tokens".into()],
                    condition: StepCondition::Always,
                    max_retries: 1,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(70_000),
                    tool_hints: vec!["write".into(), "edit".into()],
                },
                WorkflowStep {
                    id: "qa".into(),
                    title: "Проверка сайта".into(),
                    prompt: "Проверь сборку, ссылки и UI-тесты".into(),
                    mode: Some(Mode::Agent),
                    role: Some("qa_engineer".into()),
                    depends_on: vec!["frontend".into()],
                    condition: StepCondition::OnSuccess { step_id: "frontend".into() },
                    max_retries: 1,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: true,
                    token_budget: Some(40_000),
                    tool_hints: vec!["check".into(), "browser".into()],
                },
            ],
        },
        WorkflowDefinition {
            id: "security-audit".into(),
            name: "Аудит безопасности".into(),
            description: "Проверка границ путей, секретов, зависимостей и отчёт".into(),
            mode: Mode::Review,
            permission_profile: PermissionProfile::ReadOnly,
            max_tokens: 100_000,
            max_parallel: 2,
            steps: vec![
                WorkflowStep {
                    id: "scan_paths".into(),
                    title: "Анализ путей и секретов".into(),
                    prompt: "Проверь обработку путей, DPAPI и отсутствие секретов в коде".into(),
                    mode: Some(Mode::Review),
                    role: Some("security_auditor".into()),
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::Continue,
                    requires_approval: false,
                    token_budget: Some(40_000),
                    tool_hints: vec!["search".into(), "read".into()],
                },
                WorkflowStep {
                    id: "scan_deps".into(),
                    title: "Аудит зависимостей и прав".into(),
                    prompt: "Проверь манифесты, разрешения и внешние вызовы".into(),
                    mode: Some(Mode::Review),
                    role: Some("security_auditor".into()),
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::Continue,
                    requires_approval: false,
                    token_budget: Some(30_000),
                    tool_hints: vec!["read".into()],
                },
                WorkflowStep {
                    id: "report".into(),
                    title: "Итоговый отчёт".into(),
                    prompt: "Собери список находок и приоритетов исправления".into(),
                    mode: Some(Mode::Review),
                    role: Some("documentation_writer".into()),
                    depends_on: vec!["scan_paths".into(), "scan_deps".into()],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(30_000),
                    tool_hints: vec![],
                },
            ],
        },
        WorkflowDefinition {
            id: "project-refactor".into(),
            name: "Рефакторинг проекта".into(),
            description: "Анализ архитектуры, поэтапное выделение модулей и проверка".into(),
            mode: Mode::Agent,
            permission_profile: PermissionProfile::Workspace,
            max_tokens: 150_000,
            max_parallel: 1,
            steps: vec![
                WorkflowStep {
                    id: "map".into(),
                    title: "Карта модулей".into(),
                    prompt: "Определи связность и границы рефакторинга".into(),
                    mode: Some(Mode::Plan),
                    role: Some("architect".into()),
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(30_000),
                    tool_hints: vec!["search".into()],
                },
                WorkflowStep {
                    id: "refactor".into(),
                    title: "Применение рефакторинга".into(),
                    prompt: "Раздели модули без изменения внешнего поведения".into(),
                    mode: Some(Mode::Agent),
                    role: Some("senior_developer".into()),
                    depends_on: vec!["map".into()],
                    condition: StepCondition::OnSuccess { step_id: "map".into() },
                    max_retries: 1,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(80_000),
                    tool_hints: vec!["edit".into()],
                },
                WorkflowStep {
                    id: "verify".into(),
                    title: "Регрессионная проверка".into(),
                    prompt: "Убедись, что все тесты и сборка проходят".into(),
                    mode: Some(Mode::Agent),
                    role: Some("qa_engineer".into()),
                    depends_on: vec!["refactor".into()],
                    condition: StepCondition::OnSuccess { step_id: "refactor".into() },
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: true,
                    token_budget: Some(40_000),
                    tool_hints: vec!["check".into()],
                },
            ],
        },
        WorkflowDefinition {
            id: "release-prep".into(),
            name: "Подготовка релиза".into(),
            description: "Проверка тестов, аудит безопасности, документация и чеклист релиза".into(),
            mode: Mode::Review,
            permission_profile: PermissionProfile::Workspace,
            max_tokens: 120_000,
            max_parallel: 2,
            steps: vec![
                WorkflowStep {
                    id: "tests".into(),
                    title: "Прогон тестов".into(),
                    prompt: "Выполни все автоматические тесты и сборку".into(),
                    mode: Some(Mode::Agent),
                    role: Some("qa_engineer".into()),
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: true,
                    token_budget: Some(40_000),
                    tool_hints: vec!["check".into()],
                },
                WorkflowStep {
                    id: "sec".into(),
                    title: "Проверка безопасности".into(),
                    prompt: "Проверь отсутствие секретов и корректность манифестов".into(),
                    mode: Some(Mode::Review),
                    role: Some("security_auditor".into()),
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(40_000),
                    tool_hints: vec!["search".into()],
                },
                WorkflowStep {
                    id: "notes".into(),
                    title: "Release Notes".into(),
                    prompt: "Подготовь описание релиза и список изменений".into(),
                    mode: Some(Mode::Agent),
                    role: Some("documentation_writer".into()),
                    depends_on: vec!["tests".into(), "sec".into()],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::Continue,
                    requires_approval: false,
                    token_budget: Some(40_000),
                    tool_hints: vec!["git".into()],
                },
            ],
        },
        WorkflowDefinition {
            id: "test-fix".into(),
            name: "Проверка и исправление тестов".into(),
            description: "Запуск набора тестов, диагностика падений и исправление".into(),
            mode: Mode::Agent,
            permission_profile: PermissionProfile::Workspace,
            max_tokens: 120_000,
            max_parallel: 1,
            steps: vec![
                WorkflowStep {
                    id: "run_tests".into(),
                    title: "Запуск тестов".into(),
                    prompt: "Запусти тесты и зафиксируй упавшие сценарии".into(),
                    mode: Some(Mode::Agent),
                    role: Some("qa_engineer".into()),
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::Continue,
                    requires_approval: true,
                    token_budget: Some(30_000),
                    tool_hints: vec!["check".into()],
                },
                WorkflowStep {
                    id: "fix_tests".into(),
                    title: "Исправление".into(),
                    prompt: "Исправь код или тесты при обнаружении сбоев".into(),
                    mode: Some(Mode::Agent),
                    role: Some("senior_developer".into()),
                    depends_on: vec!["run_tests".into()],
                    condition: StepCondition::OnFailure { step_id: "run_tests".into() },
                    max_retries: 1,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(60_000),
                    tool_hints: vec!["edit".into()],
                },
                WorkflowStep {
                    id: "reverify".into(),
                    title: "Повторная проверка".into(),
                    prompt: "Подтверди прохождение всех тестов".into(),
                    mode: Some(Mode::Agent),
                    role: Some("qa_engineer".into()),
                    depends_on: vec!["fix_tests".into()],
                    condition: StepCondition::OnSuccess { step_id: "fix_tests".into() },
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: true,
                    token_budget: Some(30_000),
                    tool_hints: vec!["check".into()],
                },
            ],
        },
        WorkflowDefinition {
            id: "repo-research".into(),
            name: "Исследование репозитория".into(),
            description: "Обзор структуры, ключевых модулей и документации архитектуры".into(),
            mode: Mode::Plan,
            permission_profile: PermissionProfile::ReadOnly,
            max_tokens: 90_000,
            max_parallel: 2,
            steps: vec![
                WorkflowStep {
                    id: "tree".into(),
                    title: "Структура проекта".into(),
                    prompt: "Изучи дерево файлов и точки входа".into(),
                    mode: Some(Mode::Plan),
                    role: Some("researcher".into()),
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(30_000),
                    tool_hints: vec!["list".into(), "find".into()],
                },
                WorkflowStep {
                    id: "arch".into(),
                    title: "Архитектурный анализ".into(),
                    prompt: "Изучи ключевые контракты и зависимости".into(),
                    mode: Some(Mode::Plan),
                    role: Some("architect".into()),
                    depends_on: vec!["tree".into()],
                    condition: StepCondition::OnSuccess { step_id: "tree".into() },
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(30_000),
                    tool_hints: vec!["read".into()],
                },
                WorkflowStep {
                    id: "summary".into(),
                    title: "Сводка исследования".into(),
                    prompt: "Подготовь структурированное описание архитектуры".into(),
                    mode: Some(Mode::Plan),
                    role: Some("documentation_writer".into()),
                    depends_on: vec!["arch".into()],
                    condition: StepCondition::OnSuccess { step_id: "arch".into() },
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: Some(30_000),
                    tool_hints: vec![],
                },
            ],
        },
    ]
}

#[derive(Clone)]
pub struct WorkflowEngine {
    store: Store,
    paused_instances: Arc<Mutex<BTreeSet<String>>>,
}

impl WorkflowEngine {
    pub fn new(store: Store) -> Result<Self, String> {
        init_tables(&store)?;
        Ok(Self {
            store,
            paused_instances: Arc::new(Mutex::new(BTreeSet::new())),
        })
    }

    pub async fn request_pause(&self, instance_id: &str) {
        let mut guard = self.paused_instances.lock().await;
        guard.insert(instance_id.to_string());
    }

    pub fn list_runs(&self) -> Result<Vec<WorkflowRunState>, String> {
        let db = self.store.connection()?;
        let mut stmt = db
            .prepare("SELECT state_json FROM workflow_runs ORDER BY updated_at DESC LIMIT 50")
            .map_err(|e| format!("Ошибка чтения списка workflow: {e}"))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            if let Ok(state) = serde_json::from_str::<WorkflowRunState>(&row) {
                out.push(state);
            }
        }
        Ok(out)
    }

    pub fn list_logs(&self, instance_id: &str, limit: usize) -> Result<Vec<WorkflowLogEntry>, String> {
        let db = self.store.connection()?;
        let cap = i64::try_from(limit.clamp(1, 500)).unwrap_or(100);
        let mut stmt = db
            .prepare("SELECT id, instance_id, step_id, level, message, created_at FROM workflow_logs WHERE instance_id=?1 ORDER BY id DESC LIMIT ?2")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![instance_id, cap], |r| {
                Ok(WorkflowLogEntry {
                    id: r.get(0)?,
                    instance_id: r.get(1)?,
                    step_id: r.get(2)?,
                    level: r.get(3)?,
                    message: r.get(4)?,
                    created_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        Ok(rows.flatten().collect())
    }

    pub fn approve_step(&self, instance_id: &str, step_id: &str) -> Result<WorkflowRunState, String> {
        let Some((def, mut state)) = self.load_run(instance_id)? else {
            return Err("Запуск workflow не найден".into());
        };
        if !def.steps.iter().any(|s| s.id == step_id) {
            return Err(format!("Шаг '{step_id}' не найден в workflow"));
        }
        state.approved_steps.insert(step_id.to_string());
        state.updated_at = now_epoch();
        self.save_run(&def, &state)?;
        self.log(instance_id, Some(step_id), "info", "Шаг подтверждён оператором");
        Ok(state)
    }

    pub fn resolve_definition(&self, workflow_id: &str) -> Option<WorkflowDefinition> {
        if let Some(def) = builtin_workflows().into_iter().find(|w| w.id == workflow_id) {
            return Some(def);
        }
        if let Ok(bundle) = contracts::list_contracts(&self.store) {
            if let Some(spec) = bundle
                .workflows
                .into_iter()
                .find(|w| w.enabled && w.id == workflow_id)
            {
                let mut prev: Option<String> = None;
                let steps = spec
                    .steps
                    .into_iter()
                    .enumerate()
                    .map(|(idx, s)| {
                        let id = format!("step_{}", idx + 1);
                        let depends_on = prev.iter().cloned().collect();
                        prev = Some(id.clone());
                        WorkflowStep {
                            id,
                            title: s.title,
                            prompt: s.prompt,
                            mode: s.mode.or(Some(spec.mode)),
                            role: None,
                            depends_on,
                            condition: StepCondition::Always,
                            max_retries: 0,
                            on_failure: FailurePolicy::FailWorkflow,
                            requires_approval: false,
                            token_budget: None,
                            tool_hints: vec![],
                        }
                    })
                    .collect();
                return Some(WorkflowDefinition {
                    id: spec.id,
                    name: spec.name,
                    description: spec.description,
                    mode: spec.mode,
                    permission_profile: spec.permission_profile,
                    max_tokens: default_workflow_budget(),
                    max_parallel: 1,
                    steps,
                });
            }
        }
        None
    }

    pub fn load_run(&self, instance_id: &str) -> Result<Option<(WorkflowDefinition, WorkflowRunState)>, String> {
        let db = self.store.connection()?;
        let row = db
            .query_row(
                "SELECT definition_json, state_json FROM workflow_runs WHERE instance_id=?1",
                params![instance_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|e| format!("Ошибка чтения workflow: {e}"))?;
        let Some((def_json, state_json)) = row else {
            return Ok(None);
        };
        let def = serde_json::from_str(&def_json).map_err(|e| e.to_string())?;
        let state = serde_json::from_str(&state_json).map_err(|e| e.to_string())?;
        Ok(Some((def, state)))
    }

    fn save_run(&self, def: &WorkflowDefinition, state: &WorkflowRunState) -> Result<(), String> {
        let def_json = serde_json::to_string(def).map_err(|e| e.to_string())?;
        let state_json = serde_json::to_string(state).map_err(|e| e.to_string())?;
        let status_str = serde_json::to_string(&state.status).unwrap_or_default();
        self.store
            .connection()?
            .execute(
                "INSERT OR REPLACE INTO workflow_runs (instance_id, workflow_id, task, definition_json, state_json, status, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    state.instance_id,
                    state.workflow_id,
                    state.task,
                    def_json,
                    state_json,
                    status_str.trim_matches('"'),
                    now_epoch()
                ],
            )
            .map_err(|e| format!("Ошибка сохранения состояния workflow: {e}"))?;
        Ok(())
    }

    fn log(&self, instance_id: &str, step_id: Option<&str>, level: &str, msg: &str) {
        if let Ok(db) = self.store.connection() {
            let _ = db.execute(
                "INSERT INTO workflow_logs (instance_id, step_id, level, message, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![instance_id, step_id, level, msg, now_epoch()],
            );
        }
    }

    pub fn start_or_resume(
        &self,
        instance_id: &str,
        def: &WorkflowDefinition,
        task: &str,
    ) -> Result<WorkflowRunState, String> {
        self.start_or_resume_bound(instance_id, def, task, None)
    }

    fn start_or_resume_bound(
        &self,
        instance_id: &str,
        def: &WorkflowDefinition,
        task: &str,
        context_binding: Option<String>,
    ) -> Result<WorkflowRunState, String> {
        validate_workflow_dag(def)?;
        if let Some((_existing_def, mut existing_state)) = self.load_run(instance_id)? {
            if existing_state.context_binding != context_binding {
                return Err("Подключение, модель или проект workflow изменились либо отсутствуют в контрольной точке. Продолжите с исходными настройками или начните новый запуск.".into());
            }
            if existing_state.checkpoints.values().any(|cp| cp.status == StepStatus::Running) {
                return Err("У незавершённых шагов нет контрольной точки. Сверьте изменения в рабочей папке перед новым запуском.".into());
            }
            existing_state.status = WorkflowStatus::Running;
            existing_state.updated_at = now_epoch();
            self.save_run(def, &existing_state)?;
            self.log(instance_id, None, "info", "Возобновление workflow с контрольной точки");
            return Ok(existing_state);
        }

        let now = now_epoch();
        let mut checkpoints = BTreeMap::new();
        for s in &def.steps {
            checkpoints.insert(
                s.id.clone(),
                StepCheckpoint {
                    step_id: s.id.clone(),
                    status: StepStatus::Pending,
                    attempts: 0,
                    tokens_used: 0,
                    output: None,
                    error: None,
                    updated_at: now,
                },
            );
        }
        let state = WorkflowRunState {
            instance_id: instance_id.to_string(),
            workflow_id: def.id.clone(),
            task: task.to_string(),
            status: WorkflowStatus::Running,
            tokens_used: 0,
            max_tokens: def.max_tokens,
            checkpoints,
            context_binding,
            approved_steps: BTreeSet::new(),
            created_at: now,
            updated_at: now,
        };
        self.save_run(def, &state)?;
        self.log(instance_id, None, "info", "Workflow запущен");
        Ok(state)
    }

    pub async fn run(
        &self,
        instance_id: &str,
        def: &WorkflowDefinition,
        task: &str,
        executor: StepExecutor,
        approval: Option<ApprovalCallback>,
        cancel: CancellationToken,
    ) -> Result<WorkflowRunState, String> {
        let state = self.start_or_resume(instance_id, def, task)?;
        self.drive(state, def, executor, approval, cancel).await
    }

    async fn drive(
        &self,
        mut state: WorkflowRunState,
        def: &WorkflowDefinition,
        executor: StepExecutor,
        approval: Option<ApprovalCallback>,
        cancel: CancellationToken,
    ) -> Result<WorkflowRunState, String> {
        let instance_id = state.instance_id.clone();
        let instance_id = instance_id.as_str();
        let step_map: BTreeMap<String, WorkflowStep> =
            def.steps.iter().map(|s| (s.id.clone(), s.clone())).collect();
        let max_parallel = def.max_parallel.clamp(1, 8);

        loop {
            if cancel.is_cancelled() {
                state.status = WorkflowStatus::Cancelled;
                state.updated_at = now_epoch();
                self.save_run(def, &state)?;
                self.log(instance_id, None, "warn", "Workflow отменён");
                return Ok(state);
            }

            {
                let mut paused = self.paused_instances.lock().await;
                if paused.remove(instance_id) {
                    state.status = WorkflowStatus::Paused;
                    state.updated_at = now_epoch();
                    self.save_run(def, &state)?;
                    self.log(instance_id, None, "info", "Workflow приостановлен по запросу");
                    return Ok(state);
                }
            }

            // Determine ready steps
            let mut ready: Vec<WorkflowStep> = Vec::new();
            let mut any_pending = false;
            for step in &def.steps {
                let cp = state.checkpoints.get(&step.id).unwrap();
                if cp.status != StepStatus::Pending {
                    continue;
                }
                any_pending = true;
                let deps_done = step.depends_on.iter().all(|d| {
                    matches!(
                        state.checkpoints.get(d).map(|c| c.status),
                        Some(StepStatus::Completed | StepStatus::Skipped | StepStatus::Failed)
                    )
                });
                if !deps_done {
                    continue;
                }

                // Evaluate condition
                if !self.condition_met(&step.condition, &state) {
                    let cp_mut = state.checkpoints.get_mut(&step.id).unwrap();
                    cp_mut.status = StepStatus::Skipped;
                    cp_mut.updated_at = now_epoch();
                    self.log(instance_id, Some(&step.id), "info", "Шаг пропущен по условию");
                    self.save_run(def, &state)?;
                    continue;
                }

                ready.push(step.clone());
            }

            if !any_pending {
                state.status = WorkflowStatus::Completed;
                state.updated_at = now_epoch();
                self.save_run(def, &state)?;
                self.log(instance_id, None, "info", "Workflow успешно завершён");
                return Ok(state);
            }

            if ready.is_empty() {
                // Re-check if any pending remain (some may have just been skipped above)
                let still_pending = state
                    .checkpoints
                    .values()
                    .any(|c| c.status == StepStatus::Pending);
                if !still_pending {
                    state.status = WorkflowStatus::Completed;
                    state.updated_at = now_epoch();
                    self.save_run(def, &state)?;
                    return Ok(state);
                }
                state.status = WorkflowStatus::Failed;
                state.updated_at = now_epoch();
                self.save_run(def, &state)?;
                return Err("Workflow заблокирован: нет готовых шагов".into());
            }

            // Check budget before launching batch
            if state.tokens_used >= state.max_tokens {
                state.status = WorkflowStatus::Failed;
                state.updated_at = now_epoch();
                self.save_run(def, &state)?;
                self.log(instance_id, None, "error", "Исчерпан токенный бюджет workflow");
                return Ok(state);
            }

            let batch: Vec<WorkflowStep> = ready.into_iter().take(max_parallel).collect();

            // User approval gate for steps that require approval
            for step in &batch {
                if step.requires_approval && !state.approved_steps.contains(&step.id) {
                    let approved = if let Some(cb) = &approval {
                        cb(instance_id.to_string(), step.clone()).await
                    } else {
                        false
                    };
                    if approved {
                        state.approved_steps.insert(step.id.clone());
                    } else {
                        state.status = WorkflowStatus::WaitingApproval;
                        state.updated_at = now_epoch();
                        self.save_run(def, &state)?;
                        self.log(
                            instance_id,
                            Some(&step.id),
                            "warn",
                            "Ожидание подтверждения пользователя",
                        );
                        return Ok(state);
                    }
                }
            }

            // Mark batch running and save checkpoint
            for step in &batch {
                if let Some(cp) = state.checkpoints.get_mut(&step.id) {
                    cp.status = StepStatus::Running;
                    cp.updated_at = now_epoch();
                }
            }
            self.save_run(def, &state)?;

            // Execute batch in parallel
            let mut join_set = tokio::task::JoinSet::new();
            let remaining = state.max_tokens.saturating_sub(state.tokens_used);
            for step in batch {
                let mut dep_outputs = BTreeMap::new();
                for d in &step.depends_on {
                    if let Some(out) = state.checkpoints.get(d).and_then(|c| c.output.clone()) {
                        dep_outputs.insert(d.clone(), out);
                    }
                }
                let exec = executor.clone();
                let child_cancel = cancel.child_token();
                let step_budget = step.token_budget.unwrap_or(remaining).min(remaining);
                let input = StepExecutionInput {
                    instance_id: instance_id.to_string(),
                    workflow_id: def.id.clone(),
                    task: state.task.clone(),
                    step: step.clone(),
                    dependency_outputs: dep_outputs,
                    remaining_tokens: step_budget,
                };
                join_set.spawn(async move {
                    let started = Instant::now();
                    let mut attempts = 0u32;
                    let max_attempts = step.max_retries.saturating_add(1);
                    let mut last_err = None;
                    let mut tokens_used = 0u64;
                    while attempts < max_attempts && !child_cancel.is_cancelled() {
                        attempts += 1;
                        match exec(input.clone(), child_cancel.clone()).await {
                            Ok(out) if out.ok => {
                                tokens_used = tokens_used.saturating_add(out.tokens_used);
                                return (step, attempts, tokens_used, Ok(out), started.elapsed().as_millis() as u64);
                            }
                            Ok(out) => {
                                tokens_used = tokens_used.saturating_add(out.tokens_used);
                                last_err = Some(out.summary);
                            }
                            Err(e) => {
                                last_err = Some(e);
                            }
                        }
                    }
                    (
                        step,
                        attempts,
                        tokens_used,
                        Err(last_err.unwrap_or_else(|| "Неизвестная ошибка шага".into())),
                        started.elapsed().as_millis() as u64,
                    )
                });
            }

            let mut fatal_failure = false;
            while let Some(joined) = join_set.join_next().await {
                let (step, attempts, tokens_used, res, elapsed_ms) = joined.map_err(|e| e.to_string())?;
                let cp = state.checkpoints.get_mut(&step.id).unwrap();
                cp.attempts += attempts;
                cp.tokens_used = cp.tokens_used.saturating_add(tokens_used);
                state.tokens_used = state.tokens_used.saturating_add(tokens_used);
                cp.updated_at = now_epoch();
                match res {
                    Ok(out) => {
                        cp.status = StepStatus::Completed;
                        cp.output = Some(out.summary.clone());
                        self.log(
                            instance_id,
                            Some(&step.id),
                            "info",
                            &format!("Шаг завершён за {elapsed_ms} мс ({} токенов)", out.tokens_used),
                        );
                    }
                    Err(_) if cancel.is_cancelled() => cp.status = StepStatus::Pending,
                    Err(err) => {
                        cp.status = StepStatus::Failed;
                        cp.error = Some(err.clone());
                        self.log(instance_id, Some(&step.id), "error", &err);
                        match &step.on_failure {
                            FailurePolicy::FailWorkflow => fatal_failure = true,
                            FailurePolicy::Continue => {}
                            FailurePolicy::Fallback { step_id } => {
                                if !step_map.contains_key(step_id) {
                                    fatal_failure = true;
                                }
                            }
                        }
                    }
                }
                state.updated_at = now_epoch();
                self.save_run(def, &state)?;
            }

            if fatal_failure && !cancel.is_cancelled() {
                state.status = WorkflowStatus::Failed;
                self.save_run(def, &state)?;
                return Ok(state);
            }
            self.save_run(def, &state)?;
        }
    }

    fn condition_met(&self, cond: &StepCondition, state: &WorkflowRunState) -> bool {
        let cond_met = match cond {
            StepCondition::Always => true,
            StepCondition::OnSuccess { step_id } => state
                .checkpoints
                .get(step_id)
                .map(|c| c.status == StepStatus::Completed)
                .unwrap_or(false),
            StepCondition::OnFailure { step_id } => state
                .checkpoints
                .get(step_id)
                .map(|c| c.status == StepStatus::Failed)
                .unwrap_or(false),
            StepCondition::OutputContains { step_id, text } => state
                .checkpoints
                .get(step_id)
                .and_then(|c| c.output.as_deref())
                .map(|out| out.to_lowercase().contains(&text.to_lowercase()))
                .unwrap_or(false),
        };
        cond_met
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn run_with_subagents(
        &self,
        instance_id: &str,
        def: &WorkflowDefinition,
        task: &str,
        settings: &Settings,
        execution: &Execution,
        provider: Provider,
        approval: Option<ApprovalCallback>,
        cancel: CancellationToken,
    ) -> Result<WorkflowRunState, String> {
        settings.validate_generation_cost()?;
        let key_id = (settings.source == Source::Studio)
            .then(|| self.store.studio_primary_key_id())
            .transpose()?;
        let scope = serde_json::to_vec(&(
            settings.provider_identity(), &settings.model, &settings.workspace, key_id,
        )).map_err(|error| error.to_string())?;
        let binding = STANDARD.encode(Sha256::digest(scope));
        let subagents = Arc::new(SubagentRuntime::new(self.store.clone())?);
        let hooks = Arc::new(HooksEngine::new(self.store.clone())?);
        let plugins = Arc::new(PluginRuntime::new(self.store.clone())?);
        let locks = Arc::new(ResourceLockManager::new());

        let mut wf_settings = settings.clone();
        wf_settings.permission_profile = min_profile(def.permission_profile, settings.permission_profile);
        let parallel = def.max_parallel > 1;
        let previous = self.load_run(instance_id)?.map(|(_, state)| state);
        let spent = previous.as_ref().map_or(0, |state| state.tokens_used);
        let budget_mgr = Arc::new(ApiBudgetManager::new(ApiBudgetConfig {
            total_token_budget: def.max_tokens.min(settings.token_limit).saturating_sub(spent),
            max_concurrency: if parallel { def.max_parallel.clamp(1, 4) } else { 1 },
            rpm_limit: 20,
            ..ApiBudgetConfig::default()
        }));
        for step in &def.steps {
            let spent = previous.as_ref().and_then(|state| state.checkpoints.get(&step.id))
                .map_or(0, |checkpoint| checkpoint.tokens_used);
            let limit = step.token_budget.unwrap_or(def.max_tokens).saturating_sub(spent);
            let _ = budget_mgr.allocate_subagent_budget(&step.id, limit);
        }

        let base_execution = execution.clone();
        let base_provider = provider.clone();
        let executor: StepExecutor = Arc::new(move |input, step_cancel| {
            let subagents = subagents.clone();
            let hooks = hooks.clone();
            let plugins = plugins.clone();
            let locks = locks.clone();
            let budget_mgr = budget_mgr.clone();
            let s_clone = wf_settings.clone();
            let e_clone = base_execution.clone();
            let p_clone = base_provider.clone();

            Box::pin(async move {
                let role_id = input.step.role.as_deref().unwrap_or("senior_developer");
                let mut profile = subagents
                    .resolve_profile(role_id)
                    .or_else(|| get_builtin_profile("senior_developer"))
                    .ok_or_else(|| "Профиль субагента не найден".to_string())?;
                if let Some(m) = input.step.mode {
                    profile.mode = m;
                }
                let effective_profile =
                    min_profile(profile.permission_profile, s_clone.permission_profile);
                let isolate = matches!(profile.mode, Mode::Agent | Mode::Worker)
                    && effective_profile != PermissionProfile::ReadOnly;
                let iso = if isolate {
                    Some(IsolatedWorkspace::create_temp_copy(Path::new(&s_clone.workspace))?)
                } else {
                    None
                };
                let run_ws = iso
                    .as_ref()
                    .map(|i| i.path.to_string_lossy().to_string())
                    .unwrap_or_else(|| s_clone.workspace.clone());

                let mut notes = String::new();
                for (dep, out) in &input.dependency_outputs {
                    notes.push_str(&format!("[Шаг {dep}]: {out}\n"));
                }
                let prompt = format!(
                    "{}\n\nЗадача workflow: {}",
                    input.step.prompt, input.task
                );
                let res = subagents
                    .execute_subagent_with_services(
                        &profile,
                        &SubagentTaskRequest {
                            parent_run_id: input.instance_id.clone(),
                            profile_id: profile.id.clone(),
                            task: prompt,
                            workspace: run_ws,
                            context_notes: (!notes.is_empty()).then_some(notes),
                            max_steps_override: None,
                            token_budget_override: Some(input.remaining_tokens.max(1_000)),
                        },
                        &s_clone,
                        &e_clone,
                        p_clone,
                        SubagentServices {
                            api_budget: Some((budget_mgr, input.step.id.clone())),
                            hooks: Some(hooks),
                            plugin_runtime: Some(plugins),
                        },
                        step_cancel.clone(),
                    )
                    .await?;

                if let Some(mut iso_ws) = iso {
                    if !step_cancel.is_cancelled() && res.status == SubagentStatus::Completed && !res.changed_files.is_empty() {
                        let merge_res = iso_ws.merge_changes_back(
                            Path::new(&s_clone.workspace),
                            &res.changed_files,
                            &locks,
                            &input.step.id,
                        );
                        locks.release_agent(&input.step.id);
                        if let Err(conflict) = merge_res {
                            let _ = iso_ws.rollback();
                            return Err(conflict.reason);
                        }
                    }
                    let _ = iso_ws.rollback();
                }

                Ok(StepExecutionOutput {
                    ok: res.status == SubagentStatus::Completed,
                    summary: if res.summary.is_empty() {
                        res.stop_reason.unwrap_or_else(|| "Шаг не завершён".into())
                    } else {
                        res.summary
                    },
                    tokens_used: res.tokens_used,
                    artifacts: serde_json::json!({
                        "changed_files": res.changed_files,
                        "subagent_run_id": res.subagent_run_id,
                    }),
                })
            })
        });

        let state = self.start_or_resume_bound(instance_id, def, task, Some(binding))?;
        self.drive(state, def, executor, approval, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn all_builtin_workflows_have_valid_dags() {
        let builtins = builtin_workflows();
        assert_eq!(builtins.len(), 8);
        for wf in &builtins {
            validate_workflow_dag(wf).unwrap();
        }
    }

    #[tokio::test]
    async fn workflow_resume_rejects_context_with_no_matching_provider_binding() {
        use crate::provider::Source;

        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("giga.db")).unwrap();
        let engine = WorkflowEngine::new(store).unwrap();
        let mut def = builtin_workflows().remove(0);
        def.steps.truncate(1);
        let settings = Settings {
            source: Source::Mock,
            model: "giga-harness-mock".into(),
            workspace: temp.path().display().to_string(),
            ..Settings::default()
        };
        let exec = Execution::current_process(false).unwrap();
        let mock = Provider::new(Source::Mock, String::new(), None).unwrap();
        engine.start_or_resume("legacy", &def, "Synthetic legacy checkpoint").unwrap();
        let result = engine.run_with_subagents("legacy", &def, "ignored", &settings, &exec,
            mock.clone(), None, CancellationToken::new()).await;
        assert!(result.is_err());

        let mut settings = settings;
        let cancel = CancellationToken::new();
        cancel.cancel();
        engine.run_with_subagents("bound", &def, "Synthetic checkpoint", &settings, &exec,
            mock.clone(), None, cancel).await.unwrap();
        settings.source = Source::Custom;
        settings.custom_base_url = Some("https://example.test/v1".into());
        let result = engine.run_with_subagents("bound", &def, "ignored", &settings, &exec,
            mock, None, CancellationToken::new()).await;
        assert!(result.is_err());
        assert_eq!(engine.load_run("bound").unwrap().unwrap().1.status, WorkflowStatus::Cancelled);
    }

    #[tokio::test]
    async fn parallel_dag_retries_and_checkpoint_resume_work() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("giga.db")).unwrap();
        let engine = WorkflowEngine::new(store).unwrap();

        let def = WorkflowDefinition {
            id: "dag-test".into(),
            name: "DAG Test".into(),
            description: "Parallel + Retry + Resume".into(),
            mode: Mode::Agent,
            permission_profile: PermissionProfile::Workspace,
            max_tokens: 50_000,
            max_parallel: 2,
            steps: vec![
                WorkflowStep {
                    id: "a".into(),
                    title: "A".into(),
                    prompt: "Run A".into(),
                    mode: None,
                    role: None,
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: None,
                    tool_hints: vec![],
                },
                WorkflowStep {
                    id: "b".into(),
                    title: "B".into(),
                    prompt: "Run B".into(),
                    mode: None,
                    role: None,
                    depends_on: vec![],
                    condition: StepCondition::Always,
                    max_retries: 1,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: None,
                    tool_hints: vec![],
                },
                WorkflowStep {
                    id: "c".into(),
                    title: "C".into(),
                    prompt: "Merge A and B".into(),
                    mode: None,
                    role: None,
                    depends_on: vec!["a".into(), "b".into()],
                    condition: StepCondition::Always,
                    max_retries: 0,
                    on_failure: FailurePolicy::FailWorkflow,
                    requires_approval: false,
                    token_budget: None,
                    tool_hints: vec![],
                },
            ],
        };

        let b_calls = Arc::new(AtomicUsize::new(0));
        let b_calls_clone = b_calls.clone();
        let executor: StepExecutor = Arc::new(move |input, _cancel| {
            let b_calls_inner = b_calls_clone.clone();
            Box::pin(async move {
                if input.step.id == "b" && b_calls_inner.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Ok(StepExecutionOutput {
                        ok: false,
                        summary: "Transient error in B".into(),
                        tokens_used: 40,
                        artifacts: Value::Null,
                    });
                }
                Ok(StepExecutionOutput {
                    ok: true,
                    summary: format!("done:{}", input.step.id),
                    tokens_used: 500,
                    artifacts: Value::Null,
                })
            })
        });

        let state = engine
            .run("inst-1", &def, "Test DAG", executor, None, CancellationToken::new())
            .await
            .unwrap();

        assert_eq!(state.status, WorkflowStatus::Completed);
        assert_eq!(state.tokens_used, 1540);
        assert_eq!(state.checkpoints["b"].tokens_used, 540);
        assert_eq!(state.checkpoints["b"].attempts, 2);
        assert_eq!(state.checkpoints["c"].status, StepStatus::Completed);

        let mut interrupted = state;
        interrupted.checkpoints.get_mut("c").unwrap().status = StepStatus::Running;
        engine.save_run(&def, &interrupted).unwrap();
        assert!(engine.start_or_resume("inst-1", &def, "Test DAG").is_err());
        let (_, persisted) = engine.load_run("inst-1").unwrap().unwrap();
        assert_eq!(persisted.checkpoints["a"].status, StepStatus::Completed);
        assert_eq!(persisted.checkpoints["c"].status, StepStatus::Running);

    }
}
