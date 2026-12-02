use crate::{
    agent::Mode,
    store::{PermissionProfile, Store},
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    PreTask,
    PostTask,
    PreTool,
    PostTool,
    OnError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookActionKind {
    InjectContext,
    ValidatePolicy,
    Notify,
    RunNamedCheck,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HookSpec {
    pub id: String,
    pub name: String,
    pub event: HookEvent,
    #[serde(default)]
    pub matcher: Option<String>,
    pub action: HookActionKind,
    pub payload: String,
    #[serde(default = "default_true")]
    pub requires_approval: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct WorkflowStepSpec {
    pub title: String,
    pub prompt: String,
    #[serde(default)]
    pub mode: Option<Mode>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct WorkflowSpec {
    pub id: String,
    pub name: String,
    pub description: String,
    pub mode: Mode,
    #[serde(default)]
    pub bound_skills: Vec<String>,
    #[serde(default)]
    pub permission_profile: PermissionProfile,
    pub steps: Vec<WorkflowStepSpec>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct SubagentSpec {
    pub id: String,
    pub name: String,
    pub role: String,
    pub system_prompt: String,
    pub mode: Mode,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub bound_skills: Vec<String>,
    #[serde(default = "default_subagent_steps")]
    pub max_steps: u32,
    #[serde(default = "default_subagent_tokens")]
    pub token_budget: u64,
    #[serde(default)]
    pub permission_profile: PermissionProfile,
    #[serde(default = "default_true")]
    pub sandbox_isolated: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<HookSpec>,
    #[serde(default)]
    pub workflows: Vec<WorkflowSpec>,
    #[serde(default)]
    pub subagents: Vec<SubagentSpec>,
    #[serde(default)]
    pub permission_profile: PermissionProfile,
    #[serde(default = "default_true")]
    pub sandbox_enforced: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ContractsBundle {
    pub plugins: Vec<PluginManifest>,
    pub hooks: Vec<HookSpec>,
    pub workflows: Vec<WorkflowSpec>,
    pub subagents: Vec<SubagentSpec>,
}

fn default_true() -> bool {
    true
}

fn default_subagent_steps() -> u32 {
    20
}

fn default_subagent_tokens() -> u64 {
    60_000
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

pub fn validate_hook(hook: &HookSpec) -> Result<(), String> {
    if !valid_id(&hook.id) {
        return Err("Некорректный ID hook".into());
    }
    if hook.payload.len() > 4096 {
        return Err("Payload hook превышает 4 КБ".into());
    }
    if hook.action == HookActionKind::RunNamedCheck && !hook.requires_approval {
        return Err("Hook запуска проверки обязан требовать явного подтверждения".into());
    }
    Ok(())
}

pub fn validate_workflow(wf: &WorkflowSpec) -> Result<(), String> {
    if !valid_id(&wf.id) {
        return Err("Некорректный ID workflow".into());
    }
    if wf.steps.is_empty() || wf.steps.len() > 20 {
        return Err("Workflow должен содержать от 1 до 20 шагов".into());
    }
    Ok(())
}

pub fn validate_subagent(sub: &SubagentSpec) -> Result<(), String> {
    if !valid_id(&sub.id) {
        return Err("Некорректный ID субагента".into());
    }
    if sub.system_prompt.len() > 8192 {
        return Err("Системный промпт субагента превышает 8 КБ".into());
    }
    if !sub.sandbox_isolated && sub.permission_profile == PermissionProfile::Trusted {
        return Err("Сторонний субагент без изоляции не может иметь профиль Trusted".into());
    }
    Ok(())
}

pub fn validate_plugin(plugin: &PluginManifest) -> Result<(), String> {
    if !valid_id(&plugin.id) {
        return Err("Некорректный ID плагина".into());
    }
    if !plugin.sandbox_enforced {
        return Err("Плагин обязан соблюдать политику песочницы Giga Harness".into());
    }
    for h in &plugin.hooks {
        validate_hook(h)?;
    }
    for w in &plugin.workflows {
        validate_workflow(w)?;
    }
    for s in &plugin.subagents {
        validate_subagent(s)?;
    }
    Ok(())
}

pub fn init_tables(store: &Store) -> Result<(), String> {
    store
        .connection()?
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS extension_contracts (
                kind TEXT NOT NULL,
                id TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (kind, id)
            );",
        )
        .map_err(|e| format!("Хранилище контрактов: {e}"))
}

pub fn save_contract(store: &Store, kind: &str, id: &str, json: &str, enabled: bool) -> Result<(), String> {
    store
        .connection()?
        .execute(
            "INSERT OR REPLACE INTO extension_contracts (kind, id, payload_json, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![kind, id, json, if enabled { 1 } else { 0 }, now_epoch()],
        )
        .map_err(|e| format!("Ошибка сохранения контракта: {e}"))?;
    Ok(())
}

pub fn remove_contract(store: &Store, kind: &str, id: &str) -> Result<(), String> {
    store
        .connection()?
        .execute(
            "DELETE FROM extension_contracts WHERE kind=?1 AND id=?2",
            params![kind, id],
        )
        .map_err(|e| format!("Ошибка удаления контракта: {e}"))?;
    Ok(())
}

pub fn list_contracts(store: &Store) -> Result<ContractsBundle, String> {
    let db = store.connection()?;
    let mut stmt = db
        .prepare("SELECT kind, payload_json FROM extension_contracts ORDER BY updated_at DESC")
        .map_err(|e| format!("Ошибка чтения контрактов: {e}"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| format!("Ошибка запроса контрактов: {e}"))?;

    let mut bundle = ContractsBundle {
        plugins: Vec::new(),
        hooks: Vec::new(),
        workflows: Vec::new(),
        subagents: Vec::new(),
    };
    for row in rows.flatten() {
        match row.0.as_str() {
            "plugin" => {
                if let Ok(item) = serde_json::from_str::<PluginManifest>(&row.1) {
                    bundle.plugins.push(item);
                }
            }
            "hook" => {
                if let Ok(item) = serde_json::from_str::<HookSpec>(&row.1) {
                    bundle.hooks.push(item);
                }
            }
            "workflow" => {
                if let Ok(item) = serde_json::from_str::<WorkflowSpec>(&row.1) {
                    bundle.workflows.push(item);
                }
            }
            "subagent" => {
                if let Ok(item) = serde_json::from_str::<SubagentSpec>(&row.1) {
                    bundle.subagents.push(item);
                }
            }
            _ => {}
        }
    }
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_persists_contracts_safely() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("giga.db")).unwrap();
        init_tables(&store).unwrap();

        let bad_hook = HookSpec {
            id: "check-hook".into(),
            name: "Run check".into(),
            event: HookEvent::PostTask,
            matcher: None,
            action: HookActionKind::RunNamedCheck,
            payload: "test".into(),
            requires_approval: false,
            enabled: true,
        };
        assert!(validate_hook(&bad_hook).is_err());

        let wf = WorkflowSpec {
            id: "sdd-review".into(),
            name: "SDD Review".into(),
            description: "Review spec and diff".into(),
            mode: Mode::Review,
            bound_skills: vec!["kiro-review".into()],
            permission_profile: PermissionProfile::ReadOnly,
            steps: vec![WorkflowStepSpec {
                title: "Check diff".into(),
                prompt: "Inspect git diff".into(),
                mode: Some(Mode::Review),
            }],
            enabled: true,
        };
        validate_workflow(&wf).unwrap();
        save_contract(
            &store,
            "workflow",
            &wf.id,
            &serde_json::to_string(&wf).unwrap(),
            true,
        )
        .unwrap();

        let bundle = list_contracts(&store).unwrap();
        assert_eq!(bundle.workflows.len(), 1);
        assert_eq!(bundle.workflows[0].id, "sdd-review");
    }
}
