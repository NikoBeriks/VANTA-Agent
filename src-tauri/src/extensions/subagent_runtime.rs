use crate::{
    agent::{self, Execution, Mode},
    extensions::{
        api_budget::ApiBudgetManager,
        contracts,
        hooks_engine::HooksEngine,
        plugin_runtime::{min_profile, PluginRuntime},
    },
    provider::Provider,
    store::{PermissionProfile, Run, Settings, Store},
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
    BudgetExhausted,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SubagentProfile {
    pub id: String,
    pub name: String,
    pub role: String,
    pub system_prompt: String,
    pub mode: Mode,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub bound_skills: Vec<String>,
    pub max_steps: u32,
    pub token_budget: u64,
    pub permission_profile: PermissionProfile,
    #[serde(default)]
    pub allow_checks: bool,
    #[serde(default)]
    pub allow_commands: bool,
    #[serde(default)]
    pub allow_git_write: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SubagentTaskRequest {
    pub parent_run_id: String,
    pub profile_id: String,
    pub task: String,
    pub workspace: String,
    #[serde(default)]
    pub context_notes: Option<String>,
    #[serde(default)]
    pub max_steps_override: Option<u32>,
    #[serde(default)]
    pub token_budget_override: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SubagentResult {
    pub subagent_run_id: String,
    pub parent_run_id: String,
    pub profile_id: String,
    pub role: String,
    pub status: SubagentStatus,
    pub summary: String,
    pub changed_files: Vec<String>,
    pub tokens_used: u64,
    pub steps_used: u32,
    pub stop_reason: Option<String>,
    pub artifacts: Value,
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
            "CREATE TABLE IF NOT EXISTS subagent_runs (
                subagent_run_id TEXT PRIMARY KEY,
                parent_run_id TEXT NOT NULL,
                profile_id TEXT NOT NULL,
                role TEXT NOT NULL,
                status TEXT NOT NULL,
                tokens_used INTEGER NOT NULL DEFAULT 0,
                steps_used INTEGER NOT NULL DEFAULT 0,
                result_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );",
        )
        .map_err(|e| format!("Инициализация таблиц Subagent Runtime: {e}"))
}

pub fn builtin_profiles() -> Vec<SubagentProfile> {
    vec![
        SubagentProfile {
            id: "architect".into(),
            name: "Architect".into(),
            role: "Архитектор".into(),
            system_prompt: "Ты архитектор. Анализируй структуру проекта, зависимости и контракты. Не изменяй файлы; выдай чёткий план и границы модулей.".into(),
            mode: Mode::Plan,
            allowed_tools: vec!["read".into(), "list".into(), "find".into(), "search".into()],
            bound_skills: vec!["software-architecture".into(), "architecture-patterns".into()],
            max_steps: 15,
            token_budget: 40_000,
            permission_profile: PermissionProfile::ReadOnly,
            allow_checks: false,
            allow_commands: false,
            allow_git_write: false,
        },
        SubagentProfile {
            id: "senior_developer".into(),
            name: "Senior Developer".into(),
            role: "Старший разработчик".into(),
            system_prompt: "Ты старший разработчик Rust/TypeScript. Вноси минимальные, чистые и тестируемые изменения строго в рамках задачи.".into(),
            mode: Mode::Agent,
            allowed_tools: vec!["read".into(), "list".into(), "find".into(), "search".into(), "write".into(), "edit".into(), "check".into()],
            bound_skills: vec!["rust-api-design".into(), "test-driven-development".into()],
            max_steps: 25,
            token_budget: 80_000,
            permission_profile: PermissionProfile::Workspace,
            allow_checks: true,
            allow_commands: false,
            allow_git_write: false,
        },
        SubagentProfile {
            id: "frontend_developer".into(),
            name: "Frontend Developer".into(),
            role: "Frontend-разработчик".into(),
            system_prompt: "Ты frontend-разработчик TypeScript/CSS/HTML. Пиши модульный доступный интерфейс без лишних зависимостей.".into(),
            mode: Mode::Agent,
            allowed_tools: vec!["read".into(), "list".into(), "find".into(), "search".into(), "write".into(), "edit".into(), "check".into()],
            bound_skills: vec!["ui-styling".into(), "web-design-guidelines".into()],
            max_steps: 20,
            token_budget: 60_000,
            permission_profile: PermissionProfile::Workspace,
            allow_checks: true,
            allow_commands: false,
            allow_git_write: false,
        },
        SubagentProfile {
            id: "backend_developer".into(),
            name: "Backend Developer".into(),
            role: "Backend-разработчик".into(),
            system_prompt: "Ты backend-разработчик Rust/SQLite. Обеспечивай безопасность путей, DPAPI, транзакционность и обработку ошибок.".into(),
            mode: Mode::Agent,
            allowed_tools: vec!["read".into(), "list".into(), "find".into(), "search".into(), "write".into(), "edit".into(), "check".into()],
            bound_skills: vec!["giga-rust-engineer".into(), "rust-concurrency".into()],
            max_steps: 25,
            token_budget: 70_000,
            permission_profile: PermissionProfile::Workspace,
            allow_checks: true,
            allow_commands: false,
            allow_git_write: false,
        },
        SubagentProfile {
            id: "ui_ux_designer".into(),
            name: "UI/UX Designer".into(),
            role: "UI/UX-дизайнер".into(),
            system_prompt: "Ты UI/UX-дизайнер. Проектируй визуальную иерархию, контраст >=4.5:1, токены и состояния интерфейса.".into(),
            mode: Mode::Plan,
            allowed_tools: vec!["read".into(), "list".into(), "search".into()],
            bound_skills: vec!["ui-ux-pro-max".into(), "design-system".into(), "impeccable".into()],
            max_steps: 12,
            token_budget: 30_000,
            permission_profile: PermissionProfile::ReadOnly,
            allow_checks: false,
            allow_commands: false,
            allow_git_write: false,
        },
        SubagentProfile {
            id: "qa_engineer".into(),
            name: "QA Engineer".into(),
            role: "QA-инженер".into(),
            system_prompt: "Ты QA-инженер. Проверяй граничные случаи, запускай автоматические тесты и фиксируй точные команды и результаты.".into(),
            mode: Mode::Agent,
            allowed_tools: vec!["read".into(), "list".into(), "find".into(), "search".into(), "check".into()],
            bound_skills: vec!["giga-qa".into(), "verification-before-completion".into()],
            max_steps: 18,
            token_budget: 50_000,
            permission_profile: PermissionProfile::Workspace,
            allow_checks: true,
            allow_commands: false,
            allow_git_write: false,
        },
        SubagentProfile {
            id: "security_auditor".into(),
            name: "Security Auditor".into(),
            role: "Аудитор безопасности".into(),
            system_prompt: "Ты аудитор безопасности. Ищи обходы границ путей, утечки секретов, инъекции и небезопасные разрешения. Ничего не меняй.".into(),
            mode: Mode::Review,
            allowed_tools: vec!["read".into(), "list".into(), "find".into(), "search".into(), "git".into()],
            bound_skills: vec!["security-audit".into(), "giga-security".into()],
            max_steps: 15,
            token_budget: 45_000,
            permission_profile: PermissionProfile::ReadOnly,
            allow_checks: false,
            allow_commands: false,
            allow_git_write: false,
        },
        SubagentProfile {
            id: "researcher".into(),
            name: "Researcher".into(),
            role: "Исследователь".into(),
            system_prompt: "Ты исследователь кодовой базы. Быстро находи релевантные файлы, символы и первопричины проблем.".into(),
            mode: Mode::Plan,
            allowed_tools: vec!["read".into(), "list".into(), "find".into(), "search".into()],
            bound_skills: vec!["systematic-debugging".into(), "graphify".into()],
            max_steps: 15,
            token_budget: 35_000,
            permission_profile: PermissionProfile::ReadOnly,
            allow_checks: false,
            allow_commands: false,
            allow_git_write: false,
        },
        SubagentProfile {
            id: "performance_engineer".into(),
            name: "Performance Engineer".into(),
            role: "Инженер производительности".into(),
            system_prompt: "Ты инженер производительности. Оценивай потребление памяти, аллокации, размер бандла и время запуска.".into(),
            mode: Mode::Review,
            allowed_tools: vec!["read".into(), "list".into(), "find".into(), "search".into(), "check".into()],
            bound_skills: vec!["giga-performance".into(), "rust-performance".into()],
            max_steps: 15,
            token_budget: 40_000,
            permission_profile: PermissionProfile::ReadOnly,
            allow_checks: true,
            allow_commands: false,
            allow_git_write: false,
        },
        SubagentProfile {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            role: "Ревьюер кода".into(),
            system_prompt: "Ты независимый код-ревьюер. Проверяй корректность, тесты, регрессии и соответствие стандартам. Возвращай структурированные замечания.".into(),
            mode: Mode::Review,
            allowed_tools: vec!["read".into(), "list".into(), "find".into(), "search".into(), "git".into()],
            bound_skills: vec!["requesting-code-review".into(), "kiro-review".into()],
            max_steps: 15,
            token_budget: 40_000,
            permission_profile: PermissionProfile::ReadOnly,
            allow_checks: false,
            allow_commands: false,
            allow_git_write: false,
        },
        SubagentProfile {
            id: "documentation_writer".into(),
            name: "Documentation Writer".into(),
            role: "Технический писатель".into(),
            system_prompt: "Ты технический писатель. Документируй только проверенные факты, контракты и инструкции без выдумок.".into(),
            mode: Mode::Agent,
            allowed_tools: vec!["read".into(), "list".into(), "find".into(), "search".into(), "write".into(), "edit".into()],
            bound_skills: vec!["doc-coauthoring".into()],
            max_steps: 15,
            token_budget: 35_000,
            permission_profile: PermissionProfile::Workspace,
            allow_checks: false,
            allow_commands: false,
            allow_git_write: false,
        },
    ]
}

pub fn get_builtin_profile(id: &str) -> Option<SubagentProfile> {
    builtin_profiles().into_iter().find(|p| p.id == id)
}

#[derive(Clone, Default)]
pub struct SubagentServices {
    pub api_budget: Option<(Arc<ApiBudgetManager>, String)>,
    pub hooks: Option<Arc<HooksEngine>>,
    pub plugin_runtime: Option<Arc<PluginRuntime>>,
}

#[derive(Clone)]
pub struct SubagentRuntime {
    store: Store,
}

impl SubagentRuntime {
    pub fn new(store: Store) -> Result<Self, String> {
        init_tables(&store)?;
        Ok(Self { store })
    }

    pub fn save_result(&self, res: &SubagentResult) -> Result<(), String> {
        let json = serde_json::to_string(res).map_err(|e| e.to_string())?;
        let status_str = serde_json::to_string(&res.status).unwrap_or_default();
        self.store
            .connection()?
            .execute(
                "INSERT OR REPLACE INTO subagent_runs
                 (subagent_run_id, parent_run_id, profile_id, role, status, tokens_used, steps_used, result_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    res.subagent_run_id,
                    res.parent_run_id,
                    res.profile_id,
                    res.role,
                    status_str.trim_matches('"'),
                    i64::try_from(res.tokens_used).unwrap_or(i64::MAX),
                    i64::from(res.steps_used),
                    json,
                    now_epoch()
                ],
            )
            .map_err(|e| format!("Ошибка сохранения результата субагента: {e}"))?;
        Ok(())
    }

    pub fn list_by_parent(&self, parent_run_id: &str) -> Result<Vec<SubagentResult>, String> {
        let db = self.store.connection()?;
        let mut stmt = db
            .prepare("SELECT result_json FROM subagent_runs WHERE parent_run_id=?1 ORDER BY updated_at ASC")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![parent_run_id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            if let Ok(item) = serde_json::from_str::<SubagentResult>(&row) {
                out.push(item);
            }
        }
        Ok(out)
    }

    pub fn get_result(&self, subagent_run_id: &str) -> Result<Option<SubagentResult>, String> {
        let db = self.store.connection()?;
        let raw = db
            .query_row(
                "SELECT result_json FROM subagent_runs WHERE subagent_run_id=?1",
                params![subagent_run_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn all_profiles(&self) -> Vec<SubagentProfile> {
        let mut profiles = builtin_profiles();
        if let Ok(bundle) = contracts::list_contracts(&self.store) {
            for spec in bundle.subagents.into_iter().filter(|s| s.enabled) {
                if !profiles.iter().any(|p| p.id == spec.id) {
                    profiles.push(SubagentProfile {
                        id: spec.id,
                        name: spec.name,
                        role: spec.role,
                        system_prompt: spec.system_prompt,
                        mode: spec.mode,
                        allowed_tools: spec.allowed_tools,
                        bound_skills: spec.bound_skills,
                        max_steps: spec.max_steps.clamp(1, 50),
                        token_budget: spec.token_budget.clamp(1_000, 200_000),
                        permission_profile: min_profile(spec.permission_profile, PermissionProfile::Extended),
                        allow_checks: false,
                        allow_commands: false,
                        allow_git_write: false,
                    });
                }
            }
        }
        profiles
    }

    pub fn resolve_profile(&self, id: &str) -> Option<SubagentProfile> {
        self.all_profiles().into_iter().find(|p| p.id == id)
    }

    /// Executes a subagent in-process with strict permission intersection and isolated Run context.
    pub async fn execute_subagent(
        &self,
        profile: &SubagentProfile,
        req: &SubagentTaskRequest,
        parent_settings: &Settings,
        parent_execution: &Execution,
        provider: Provider,
        cancel: CancellationToken,
    ) -> Result<SubagentResult, String> {
        self.execute_subagent_with_services(
            profile,
            req,
            parent_settings,
            parent_execution,
            provider,
            SubagentServices::default(),
            cancel,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn execute_subagent_with_services(
        &self,
        profile: &SubagentProfile,
        req: &SubagentTaskRequest,
        parent_settings: &Settings,
        parent_execution: &Execution,
        provider: Provider,
        services: SubagentServices,
        cancel: CancellationToken,
    ) -> Result<SubagentResult, String> {
        let sub_id = format!("sub-{}", Uuid::new_v4());
        let max_steps = req
            .max_steps_override
            .unwrap_or(profile.max_steps)
            .min(parent_settings.max_steps.max(1));
        let token_budget = req
            .token_budget_override
            .unwrap_or(profile.token_budget)
            .min(parent_settings.token_limit.max(1_000));

        // Strict permission intersection: child can NEVER exceed parent permissions.
        let effective_profile = min_profile(profile.permission_profile, parent_settings.permission_profile);
        let writable = effective_profile != PermissionProfile::ReadOnly;
        let allow_checks = writable && parent_execution.allow_checks && profile.allow_checks;
        let allow_commands = writable && parent_execution.allow_commands && profile.allow_commands;
        let allow_git_write = writable && parent_execution.allow_git_write && profile.allow_git_write;

        let mut sub_settings = parent_settings.clone();
        sub_settings.workspace = req.workspace.clone();
        sub_settings.permission_profile = effective_profile;
        sub_settings.max_steps = max_steps;
        sub_settings.token_limit = token_budget;

        let role_prompt = match &req.context_notes {
            Some(notes) if !notes.trim().is_empty() => {
                format!("{}\n\nКонтекст от координатора:\n{}", profile.system_prompt, notes.trim())
            }
            _ => profile.system_prompt.clone(),
        };

        let mut sub_exec = parent_execution.clone();
        sub_exec.allow_checks = allow_checks;
        sub_exec.allow_commands = allow_commands;
        sub_exec.allow_git_write = allow_git_write;
        // An isolated copy only confines Workspace tools. External executables and
        // inherited desktop connections can still affect the caller's project.
        if req.workspace != parent_settings.workspace {
            sub_exec.allow_checks = false;
            sub_exec.allow_commands = false;
            sub_exec.allow_git_write = false;
        }
        sub_exec.office_enabled = false;
        sub_exec.confirm = None;
        sub_exec.computer = None;
        sub_exec.browser = None;
        sub_exec.mcp = None;
        sub_exec.extra_steps = None;
        sub_exec.extra_tokens = None;
        sub_exec.continuation_note = None;
        sub_exec.custom_system_prompt = Some(role_prompt);
        if !profile.allowed_tools.is_empty() {
            sub_exec.allowed_tools = Some(profile.allowed_tools.iter()
                .filter(|tool| parent_execution.allowed_tools.as_ref().is_none_or(|allowed| allowed.contains(*tool)))
                .cloned().collect());
        }
        sub_exec.bound_skills = profile.bound_skills.clone();
        if services.api_budget.is_some() {
            sub_exec.api_budget = services.api_budget;
        }
        if services.hooks.is_some() {
            sub_exec.hooks = services.hooks;
        }
        if services.plugin_runtime.is_some() {
            sub_exec.plugin_runtime = services.plugin_runtime;
        }

        let mut initial_run = Run::new(req.task.clone(), profile.mode, req.workspace.clone());
        initial_run.id = sub_id.clone();
        initial_run.max_steps = max_steps;
        initial_run.token_limit = token_budget;
        initial_run.allow_checks = allow_checks;
        initial_run.allow_commands = allow_commands;
        initial_run.allow_git_write = allow_git_write;

        let finished = agent::execute(
            &self.store,
            initial_run,
            &sub_settings,
            provider,
            sub_exec,
            cancel.clone(),
            &mut |_ev| {},
        )
        .await;

        let tokens_used = finished.tokens_used();
        let status = if cancel.is_cancelled() || finished.status == "cancelled" {
            SubagentStatus::Cancelled
        } else if finished.stop_reason.as_deref() == Some("token_budget")
            || tokens_used >= token_budget
        {
            SubagentStatus::BudgetExhausted
        } else if finished.status == "done" {
            SubagentStatus::Completed
        } else {
            SubagentStatus::Failed
        };

        let changed_files: Vec<String> = finished
            .changes
            .iter()
            .map(|c| c.path.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let res = SubagentResult {
            subagent_run_id: sub_id,
            parent_run_id: req.parent_run_id.clone(),
            profile_id: profile.id.clone(),
            role: profile.role.clone(),
            status,
            summary: finished.answer,
            changed_files,
            tokens_used,
            steps_used: finished.steps_used,
            stop_reason: finished.stop_reason,
            artifacts: serde_json::json!({
                "mode": profile.mode,
                "effective_permission_profile": effective_profile,
                "allowed_tools": profile.allowed_tools,
            }),
        };
        self.save_result(&res)?;
        Ok(res)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Source;

    #[test]
    fn all_eleven_builtin_profiles_exist() {
        let profiles = builtin_profiles();
        assert_eq!(profiles.len(), 11);
        for id in [
            "architect",
            "senior_developer",
            "frontend_developer",
            "backend_developer",
            "ui_ux_designer",
            "qa_engineer",
            "security_auditor",
            "researcher",
            "performance_engineer",
            "reviewer",
            "documentation_writer",
        ] {
            assert!(get_builtin_profile(id).is_some(), "Missing profile {id}");
        }
    }

    #[tokio::test]
    async fn subagent_executes_with_mock_provider_and_intersects_permissions() {
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("README.md"), "# Demo").unwrap();

        let store = Store::open(temp.path().join("giga.db")).unwrap();
        let rt = SubagentRuntime::new(store).unwrap();

        let parent_settings = Settings {
            source: Source::Mock,
            model: "giga-harness-mock".into(),
            workspace: ws.to_string_lossy().to_string(),
            permission_profile: PermissionProfile::ReadOnly,
            ..Settings::default()
        };

        let mut parent_exec = Execution::current_process(false).unwrap();
        parent_exec.allow_checks = false;

        let provider = Provider::new(Source::Mock, String::new(), None).unwrap();
        let profile = get_builtin_profile("senior_developer").unwrap();

        let res = rt
            .execute_subagent(
                &profile,
                &SubagentTaskRequest {
                    parent_run_id: "parent-1".into(),
                    profile_id: "senior_developer".into(),
                    task: "Опиши структуру README.md".into(),
                    workspace: ws.to_string_lossy().to_string(),
                    context_notes: None,
                    max_steps_override: Some(5),
                    token_budget_override: Some(10_000),
                },
                &parent_settings,
                &parent_exec,
                provider,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        assert_eq!(res.parent_run_id, "parent-1");
        assert_eq!(res.status, SubagentStatus::Completed);
        assert_eq!(
            res.artifacts["effective_permission_profile"],
            serde_json::json!("read_only")
        );
    }
}
