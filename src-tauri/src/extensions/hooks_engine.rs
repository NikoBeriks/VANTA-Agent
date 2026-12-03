use crate::{
    agent::Mode,
    extensions::contracts::{HookActionKind, HookEvent as LegacyHookEvent, HookSpec},
    store::{PermissionProfile, Store},
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_HOOK_DEPTH: u8 = 4;
const DEFAULT_HOOK_TIMEOUT_MS: u64 = 2_000;
const MAX_HOOK_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_MAX_FIRES_PER_RUN: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    SessionStart,
    SessionEnd,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    ToolError,
    FileChanged,
    AgentStart,
    AgentStop,
    SubagentStart,
    SubagentStop,
    TaskCompleted,
    TaskFailed,
    BeforeCommit,
    AfterCommit,
}

impl From<LegacyHookEvent> for HookEvent {
    fn from(ev: LegacyHookEvent) -> Self {
        match ev {
            LegacyHookEvent::PreTask => HookEvent::AgentStart,
            LegacyHookEvent::PostTask => HookEvent::AgentStop,
            LegacyHookEvent::PreTool => HookEvent::PreToolUse,
            LegacyHookEvent::PostTool => HookEvent::PostToolUse,
            LegacyHookEvent::OnError => HookEvent::TaskFailed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HookCondition {
    Always,
    PayloadContains { text: String },
    PathMatches { suffix: String },
    ToolEquals { name: String },
    ExitCodeNonZero,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HookAction {
    InjectContext { text: String },
    BlockAction { reason: String },
    ValidatePolicy { forbidden_patterns: Vec<String> },
    Notify { message: String },
    RunNamedCheck { check: String },
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct HookFilters {
    pub tool_pattern: Option<String>,
    pub path_pattern: Option<String>,
    pub mode_filter: Option<Mode>,
    pub agent_role_filter: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HookRule {
    pub id: String,
    pub name: String,
    pub event: HookEvent,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub filters: HookFilters,
    #[serde(default = "default_condition")]
    pub condition: HookCondition,
    pub action: HookAction,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_profile")]
    pub min_permission_profile: PermissionProfile,
    #[serde(default = "default_true")]
    pub requires_approval: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl From<HookSpec> for HookRule {
    fn from(spec: HookSpec) -> Self {
        let action = match spec.action {
            HookActionKind::InjectContext => HookAction::InjectContext { text: spec.payload },
            HookActionKind::ValidatePolicy => HookAction::ValidatePolicy {
                forbidden_patterns: spec
                    .payload
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
            },
            HookActionKind::Notify => HookAction::Notify { message: spec.payload },
            HookActionKind::RunNamedCheck => HookAction::RunNamedCheck { check: spec.payload },
        };
        Self {
            id: spec.id,
            name: spec.name,
            event: spec.event.into(),
            priority: 0,
            filters: HookFilters {
                tool_pattern: spec.matcher,
                ..HookFilters::default()
            },
            condition: HookCondition::Always,
            action,
            timeout_ms: DEFAULT_HOOK_TIMEOUT_MS,
            min_permission_profile: PermissionProfile::ReadOnly,
            requires_approval: spec.requires_approval,
            enabled: spec.enabled,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct HookDispatchInput {
    pub run_id: String,
    pub event: Option<HookEvent>,
    pub tool_name: Option<String>,
    pub file_path: Option<String>,
    pub output_path: Option<String>,
    pub mode: Option<Mode>,
    pub agent_role: Option<String>,
    pub payload: String,
    pub exit_code: Option<i32>,
    pub permission_profile: PermissionProfile,
    pub approval_granted: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct HookDispatchOutcome {
    pub blocked: bool,
    pub block_reason: Option<String>,
    pub injected_contexts: Vec<String>,
    pub notifications: Vec<String>,
    pub pending_checks: Vec<String>,
    /// Hooks NEVER bypass user confirmation; callers must still run normal approval gates.
    pub requires_user_confirmation_preserved: bool,
    pub executed_hooks: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HookLogEntry {
    pub id: i64,
    pub run_id: String,
    pub hook_id: String,
    pub event: String,
    pub status: String,
    pub blocked: bool,
    pub duration_ms: u64,
    pub message: String,
    pub created_at: i64,
}

fn default_condition() -> HookCondition {
    HookCondition::Always
}
fn default_timeout_ms() -> u64 {
    DEFAULT_HOOK_TIMEOUT_MS
}
fn default_profile() -> PermissionProfile {
    PermissionProfile::ReadOnly
}
fn default_true() -> bool {
    true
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

fn pattern_matches(pattern: &str, value: &str) -> bool {
    let p = pattern.trim();
    if p == "*" || p.is_empty() {
        return true;
    }
    if let Some(prefix) = p.strip_suffix('*') {
        return value.starts_with(prefix);
    }
    if let Some(suffix) = p.strip_prefix('*') {
        return value.ends_with(suffix);
    }
    value == p
}

fn profile_rank(p: PermissionProfile) -> u8 {
    match p {
        PermissionProfile::ReadOnly => 0,
        PermissionProfile::Workspace => 1,
        PermissionProfile::Extended => 2,
        PermissionProfile::Trusted => 3,
    }
}

pub fn init_tables(store: &Store) -> Result<(), String> {
    store
        .connection()?
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS hooks_rules (
                id TEXT PRIMARY KEY,
                event TEXT NOT NULL,
                priority INTEGER NOT NULL DEFAULT 0,
                rule_json TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS hook_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id TEXT NOT NULL,
                hook_id TEXT NOT NULL,
                event TEXT NOT NULL,
                status TEXT NOT NULL,
                blocked INTEGER NOT NULL DEFAULT 0,
                duration_ms INTEGER NOT NULL DEFAULT 0,
                message TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );",
        )
        .map_err(|e| format!("Инициализация таблиц Hooks Engine: {e}"))
}

pub fn validate_rule(rule: &HookRule) -> Result<(), String> {
    if !valid_id(&rule.id) {
        return Err("Некорректный ID hook".into());
    }
    if rule.name.trim().is_empty() || rule.name.len() > 120 {
        return Err("Некорректное имя hook".into());
    }
    if rule.timeout_ms == 0 || rule.timeout_ms > MAX_HOOK_TIMEOUT_MS {
        return Err(format!(
            "Тайм-аут hook должен быть в диапазоне 1..={MAX_HOOK_TIMEOUT_MS} мс"
        ));
    }
    if matches!(rule.action, HookAction::RunNamedCheck { .. }) && !rule.requires_approval {
        return Err("Hook RunNamedCheck обязан требовать подтверждения пользователя".into());
    }
    Ok(())
}

#[derive(Default)]
struct GuardState {
    fires_by_run: HashMap<String, u32>,
}

#[derive(Clone)]
pub struct HooksEngine {
    store: Store,
    guard: Arc<Mutex<GuardState>>,
    max_fires_per_run: u32,
}

impl HooksEngine {
    pub fn new(store: Store) -> Result<Self, String> {
        init_tables(&store)?;
        Ok(Self {
            store,
            guard: Arc::new(Mutex::new(GuardState::default())),
            max_fires_per_run: DEFAULT_MAX_FIRES_PER_RUN,
        })
    }

    pub fn with_max_fires(mut self, max_fires: u32) -> Self {
        self.max_fires_per_run = max_fires.max(1);
        self
    }

    pub fn save_rule(&self, rule: &HookRule) -> Result<(), String> {
        validate_rule(rule)?;
        let json = serde_json::to_string(rule).map_err(|e| e.to_string())?;
        let event_str = serde_json::to_string(&rule.event).unwrap_or_default();
        self.store
            .connection()?
            .execute(
                "INSERT OR REPLACE INTO hooks_rules (id, event, priority, rule_json, enabled, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    rule.id,
                    event_str.trim_matches('"'),
                    rule.priority,
                    json,
                    if rule.enabled { 1 } else { 0 },
                    now_epoch()
                ],
            )
            .map_err(|e| format!("Ошибка сохранения hook: {e}"))?;
        Ok(())
    }

    pub fn remove_rule(&self, id: &str) -> Result<(), String> {
        self.store
            .connection()?
            .execute("DELETE FROM hooks_rules WHERE id=?1", params![id])
            .map_err(|e| format!("Ошибка удаления hook: {e}"))?;
        Ok(())
    }

    pub fn list_rules(&self) -> Result<Vec<HookRule>, String> {
        let db = self.store.connection()?;
        let mut stmt = db
            .prepare("SELECT rule_json FROM hooks_rules ORDER BY priority DESC, id ASC")
            .map_err(|e| format!("Ошибка чтения hooks: {e}"))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| format!("Ошибка запроса hooks: {e}"))?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            if let Ok(rule) = serde_json::from_str::<HookRule>(&row) {
                out.push(rule);
            }
        }
        Ok(out)
    }

    pub fn list_logs(&self, run_id: Option<&str>, limit: usize) -> Result<Vec<HookLogEntry>, String> {
        let db = self.store.connection()?;
        let cap = i64::try_from(limit.clamp(1, 500)).unwrap_or(100);
        let mut out = Vec::new();
        if let Some(rid) = run_id {
            let mut stmt = db
                .prepare("SELECT id, run_id, hook_id, event, status, blocked, duration_ms, message, created_at FROM hook_logs WHERE run_id=?1 ORDER BY id DESC LIMIT ?2")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![rid, cap], |r| {
                    Ok(HookLogEntry {
                        id: r.get(0)?,
                        run_id: r.get(1)?,
                        hook_id: r.get(2)?,
                        event: r.get(3)?,
                        status: r.get(4)?,
                        blocked: r.get::<_, i64>(5)? != 0,
                        duration_ms: r.get(6)?,
                        message: r.get(7)?,
                        created_at: r.get(8)?,
                    })
                })
                .map_err(|e| e.to_string())?;
            for row in rows.flatten() {
                out.push(row);
            }
        } else {
            let mut stmt = db
                .prepare("SELECT id, run_id, hook_id, event, status, blocked, duration_ms, message, created_at FROM hook_logs ORDER BY id DESC LIMIT ?1")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![cap], |r| {
                    Ok(HookLogEntry {
                        id: r.get(0)?,
                        run_id: r.get(1)?,
                        hook_id: r.get(2)?,
                        event: r.get(3)?,
                        status: r.get(4)?,
                        blocked: r.get::<_, i64>(5)? != 0,
                        duration_ms: r.get(6)?,
                        message: r.get(7)?,
                        created_at: r.get(8)?,
                    })
                })
                .map_err(|e| e.to_string())?;
            for row in rows.flatten() {
                out.push(row);
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn log_execution(
        &self,
        run_id: &str,
        hook_id: &str,
        event: HookEvent,
        status: &str,
        blocked: bool,
        duration_ms: u64,
        message: &str,
    ) {
        let ev = serde_json::to_string(&event).unwrap_or_default();
        if let Ok(db) = self.store.connection() {
            let _ = db.execute(
                "INSERT INTO hook_logs (run_id, hook_id, event, status, blocked, duration_ms, message, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    run_id,
                    hook_id,
                    ev.trim_matches('"'),
                    status,
                    if blocked { 1 } else { 0 },
                    duration_ms,
                    message,
                    now_epoch()
                ],
            );
        }
    }

    pub async fn dispatch(
        &self,
        event: HookEvent,
        input: &HookDispatchInput,
    ) -> Result<HookDispatchOutcome, String> {
        let mut visited = HashSet::new();
        self.dispatch_with_depth(event, input, 0, &mut visited).await
    }

    pub async fn dispatch_with_depth(
        &self,
        event: HookEvent,
        input: &HookDispatchInput,
        depth: u8,
        visited: &mut HashSet<String>,
    ) -> Result<HookDispatchOutcome, String> {
        if depth >= MAX_HOOK_DEPTH {
            return Err(format!(
                "Превышена максимальная глубина рекурсии hooks ({MAX_HOOK_DEPTH})"
            ));
        }

        let mut rules: Vec<HookRule> = self
            .list_rules()?
            .into_iter()
            .filter(|r| r.enabled && r.event == event)
            .collect();
        rules.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));

        let mut outcome = HookDispatchOutcome {
            blocked: false,
            block_reason: None,
            injected_contexts: Vec::new(),
            notifications: Vec::new(),
            pending_checks: Vec::new(),
            requires_user_confirmation_preserved: true,
            executed_hooks: 0,
        };

        for rule in rules {
            if !visited.insert(rule.id.clone()) {
                self.log_execution(
                    &input.run_id,
                    &rule.id,
                    event,
                    "skipped_recursion",
                    false,
                    0,
                    "Предотвращена рекурсия hook",
                );
                continue;
            }

            if !self.matches_filters(&rule, input) || !self.matches_condition(&rule, input) {
                continue;
            }

            if profile_rank(input.permission_profile) < profile_rank(rule.min_permission_profile) {
                self.log_execution(
                    &input.run_id,
                    &rule.id,
                    event,
                    "skipped_permission",
                    false,
                    0,
                    "Недостаточный профиль разрешений для hook",
                );
                continue;
            }

            // Infinite loop protection per run
            {
                let mut guard = self.guard.lock().map_err(|_| "Hook guard poisoned")?;
                let count = guard.fires_by_run.entry(input.run_id.clone()).or_insert(0);
                if *count >= self.max_fires_per_run {
                    self.log_execution(
                        &input.run_id,
                        &rule.id,
                        event,
                        "loop_guard_tripped",
                        false,
                        0,
                        "Достигнут лимит срабатываний hooks за задачу",
                    );
                    return Err("Сработала защита от бесконечного цикла hooks".into());
                }
                *count += 1;
            }

            let started = Instant::now();
            let timeout = Duration::from_millis(rule.timeout_ms.clamp(1, MAX_HOOK_TIMEOUT_MS));
            let eval_res = tokio::time::timeout(timeout, async {
                self.evaluate_action(&rule, input)
            })
            .await;

            let duration_ms = started.elapsed().as_millis() as u64;
            outcome.executed_hooks += 1;

            match eval_res {
                Err(_) => {
                    self.log_execution(
                        &input.run_id,
                        &rule.id,
                        event,
                        "timeout",
                        false,
                        duration_ms,
                        "Превышен тайм-аут hook",
                    );
                }
                Ok(ActionEval::Allow) => {
                    self.log_execution(
                        &input.run_id,
                        &rule.id,
                        event,
                        "ok",
                        false,
                        duration_ms,
                        "Проверка hook пройдена",
                    );
                }
                Ok(ActionEval::Inject(txt)) => {
                    outcome.injected_contexts.push(txt);
                    self.log_execution(
                        &input.run_id,
                        &rule.id,
                        event,
                        "injected",
                        false,
                        duration_ms,
                        "Контекст добавлен",
                    );
                }
                Ok(ActionEval::Notify(msg)) => {
                    outcome.notifications.push(msg);
                    self.log_execution(
                        &input.run_id,
                        &rule.id,
                        event,
                        "notified",
                        false,
                        duration_ms,
                        "Уведомление сформировано",
                    );
                }
                Ok(ActionEval::PendingCheck(chk)) => {
                    outcome.pending_checks.push(chk);
                    self.log_execution(
                        &input.run_id,
                        &rule.id,
                        event,
                        "pending_approval",
                        false,
                        duration_ms,
                        "Требуется подтверждение пользователя для запуска проверки",
                    );
                }
                Ok(ActionEval::Block(reason)) => {
                    outcome.blocked = true;
                    outcome.block_reason = Some(reason.clone());
                    self.log_execution(
                        &input.run_id,
                        &rule.id,
                        event,
                        "blocked",
                        true,
                        duration_ms,
                        &reason,
                    );
                    break;
                }
            }
        }

        Ok(outcome)
    }

    fn matches_filters(&self, rule: &HookRule, input: &HookDispatchInput) -> bool {
        if let Some(pat) = &rule.filters.tool_pattern {
            let tool = input.tool_name.as_deref().unwrap_or("");
            if !pattern_matches(pat, tool) {
                return false;
            }
        }
        if let Some(pat) = &rule.filters.path_pattern {
            let path = input.file_path.as_deref().unwrap_or("");
            if !pattern_matches(pat, path)
                && !input.output_path.as_deref().is_some_and(|output| pattern_matches(pat, output))
            {
                return false;
            }
        }
        if let Some(mode) = rule.filters.mode_filter {
            if input.mode != Some(mode) {
                return false;
            }
        }
        if let Some(role) = &rule.filters.agent_role_filter {
            if input.agent_role.as_deref() != Some(role.as_str()) {
                return false;
            }
        }
        true
    }

    fn matches_condition(&self, rule: &HookRule, input: &HookDispatchInput) -> bool {
        match &rule.condition {
            HookCondition::Always => true,
            HookCondition::PayloadContains { text } => {
                input.payload.to_lowercase().contains(&text.to_lowercase())
            }
            HookCondition::PathMatches { suffix } => input
                .file_path
                .iter()
                .chain(input.output_path.iter())
                .any(|path| path.ends_with(suffix)),
            HookCondition::ToolEquals { name } => input.tool_name.as_deref() == Some(name.as_str()),
            HookCondition::ExitCodeNonZero => input.exit_code.map(|c| c != 0).unwrap_or(false),
        }
    }

    fn evaluate_action(&self, rule: &HookRule, input: &HookDispatchInput) -> ActionEval {
        match &rule.action {
            HookAction::InjectContext { text } => ActionEval::Inject(text.clone()),
            HookAction::Notify { message } => ActionEval::Notify(message.clone()),
            HookAction::BlockAction { reason } => ActionEval::Block(reason.clone()),
            HookAction::ValidatePolicy { forbidden_patterns } => {
                let hay = format!(
                    "{}\n{}",
                    input.file_path.as_deref().unwrap_or(""),
                    input.payload
                )
                .to_lowercase();
                for pat in forbidden_patterns {
                    let p = pat.trim().to_lowercase();
                    if !p.is_empty() && hay.contains(&p) {
                        return ActionEval::Block(format!(
                            "Заблокировано политикой безопасности ({}): обнаружено '{}'",
                            rule.name, pat
                        ));
                    }
                }
                ActionEval::Allow
            }
            HookAction::RunNamedCheck { check } => {
                if rule.requires_approval && !input.approval_granted {
                    ActionEval::PendingCheck(check.clone())
                } else {
                    ActionEval::Notify(format!("Разрешён запуск проверки: {check}"))
                }
            }
        }
    }
}

enum ActionEval {
    Allow,
    Inject(String),
    Notify(String),
    PendingCheck(String),
    Block(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hooks_priority_blocking_recursion_and_loop_protection() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("giga.db")).unwrap();
        let engine = HooksEngine::new(store.clone()).unwrap().with_max_fires(5);

        // Low-priority context injection
        engine
            .save_rule(&HookRule {
                id: "ctx-low".into(),
                name: "Inject note".into(),
                event: HookEvent::BeforeCommit,
                priority: 10,
                filters: HookFilters::default(),
                condition: HookCondition::Always,
                action: HookAction::InjectContext {
                    text: "Check CHANGELOG".into(),
                },
                timeout_ms: 1000,
                min_permission_profile: PermissionProfile::ReadOnly,
                requires_approval: false,
                enabled: true,
            })
            .unwrap();

        // High-priority security block on .env
        engine
            .save_rule(&HookRule {
                id: "block-env".into(),
                name: "Block .env commit".into(),
                event: HookEvent::BeforeCommit,
                priority: 100,
                filters: HookFilters::default(),
                condition: HookCondition::Always,
                action: HookAction::ValidatePolicy {
                    forbidden_patterns: vec![".env".into(), "id_rsa".into()],
                },
                timeout_ms: 1000,
                min_permission_profile: PermissionProfile::ReadOnly,
                requires_approval: false,
                enabled: true,
            })
            .unwrap();

        let input = HookDispatchInput {
            run_id: "run-1".into(),
            file_path: Some("config/.env".into()),
            payload: "git commit config/.env".into(),
            ..HookDispatchInput::default()
        };

        let out = engine.dispatch(HookEvent::BeforeCommit, &input).await.unwrap();
        assert!(out.blocked);
        assert!(out.requires_user_confirmation_preserved);
        // High priority blocked before low priority ran
        assert!(out.injected_contexts.is_empty());

        // Recursion depth guard
        let mut visited = HashSet::new();
        let err = engine
            .dispatch_with_depth(HookEvent::BeforeCommit, &input, MAX_HOOK_DEPTH, &mut visited)
            .await
            .unwrap_err();
        assert!(err.contains("глубина рекурсии"));

        // Infinite loop guard
        let safe_input = HookDispatchInput {
            run_id: "run-loop".into(),
            payload: "git commit README.md".into(),
            ..HookDispatchInput::default()
        };
        for _ in 0..2 {
            engine.dispatch(HookEvent::BeforeCommit, &safe_input).await.unwrap();
        }
        let loop_err = engine
            .dispatch(HookEvent::BeforeCommit, &safe_input)
            .await
            .unwrap_err();
        assert!(loop_err.contains("бесконечного цикла"));
    }

    #[tokio::test]
    async fn run_named_check_never_bypasses_approval() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("giga.db")).unwrap();
        let engine = HooksEngine::new(store).unwrap();

        let bad = HookRule {
            id: "bad-check".into(),
            name: "Bad".into(),
            event: HookEvent::PostToolUse,
            priority: 1,
            filters: HookFilters::default(),
            condition: HookCondition::Always,
            action: HookAction::RunNamedCheck {
                check: "test".into(),
            },
            timeout_ms: 1000,
            min_permission_profile: PermissionProfile::Workspace,
            requires_approval: false,
            enabled: true,
        };
        assert!(validate_rule(&bad).is_err());

        let mut good = bad;
        good.requires_approval = true;
        engine.save_rule(&good).unwrap();

        let out = engine
            .dispatch(
                HookEvent::PostToolUse,
                &HookDispatchInput {
                    run_id: "run-2".into(),
                    permission_profile: PermissionProfile::Workspace,
                    approval_granted: false,
                    ..HookDispatchInput::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(out.pending_checks, vec!["test"]);
        assert!(out.requires_user_confirmation_preserved);
    }
}
