pub mod api_budget;
pub mod catalog;
pub mod collaboration;
pub mod contracts;
pub mod hooks_engine;
pub mod mcp_manager;
pub mod orchestrator;
pub mod plugin_runtime;
pub mod router;
pub mod skills;
pub mod subagent_runtime;
pub mod workflow_engine;

use crate::store::Store;

pub fn init_store(store: &Store) -> Result<(), String> {
    skills::init_table(store)?;
    mcp_manager::init_tables(store)?;
    contracts::init_tables(store)?;
    plugin_runtime::init_tables(store)?;
    hooks_engine::init_tables(store)?;
    workflow_engine::init_tables(store)?;
    subagent_runtime::init_tables(store)?;
    orchestrator::init_tables(store)?;
    Ok(())
}

use crate::workspace::Workspace;
use serde_json::{json, Value};
use std::collections::HashSet;

const SKILL_CONTEXT_LIMIT: usize = 2_500;

pub(crate) fn skill_context(workspace: &Workspace, task: &str) -> Option<Value> {
    let task = task
        .split("\n\n--- Контекст из приложенных файлов ---\n")
        .next()?;
    let tokens: HashSet<_> = task
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '$' | '-' | '_'))
        .filter(|token| token.starts_with('$') || token.contains(['-', '_']))
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let mut matched = workspace.skill_names().ok()?.into_iter().filter(|name| {
        tokens.iter().any(|token| {
            token
                .strip_prefix('$')
                .is_some_and(|id| id.eq_ignore_ascii_case(name))
                || (name.contains(['-', '_']) && token.eq_ignore_ascii_case(name))
        })
    });
    let name = matched.next()?;
    if matched.next().is_some() {
        return None;
    }
    let content = workspace.read_skill(&name).ok()?;
    let end = content.floor_char_boundary(content.len().min(SKILL_CONTEXT_LIMIT));
    Some(json!({"name":name,"content":&content[..end],"truncated":end < content.len()}))
}

pub fn validate_skill_selection(ids: Vec<String>) -> Result<Vec<String>, String> {
    if ids.len() > 32 || ids.iter().any(|id| !skills::valid_skill_id(id.strip_prefix("ws:").unwrap_or(id))) {
        return Err("Некорректный список навыков задачи".into());
    }
    Ok(ids)
}

pub(crate) fn routed_context_with_forced(
    store: &Store,
    workspace: &Workspace,
    run: &crate::store::Run,
    forced_skills: &[String],
) -> String {
    let task = run.task.split("\n\n--- Контекст из приложенных файлов ---\n").next().unwrap_or_default();
    let mut manual_skills = run.selected_skills.clone();
    for s in forced_skills {
        if !s.trim().is_empty() && !manual_skills.contains(s) {
            manual_skills.push(s.clone());
        }
    }
    if let Some(skill) = skill_context(workspace, task) {
        if let Some(name) = skill["name"].as_str() {
            manual_skills.push(format!("ws:{name}"));
        }
    }
    let request = router::RouteRequest {
        task: task.to_owned(),
        workspace: Some(run.workspace.clone()),
        manual_skills,
        excluded_skills: run.excluded_skills.clone(),
        ..Default::default()
    };
    router::route_skills(store, &request)
        .map(|routed| router::format_routed_skills_context(&routed))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_one_named_skill_and_ignores_attachment_mentions() {
        let project = tempfile::tempdir().unwrap();
        for name in ["build", "verify", "giga-qa", "giga-api"] {
            let directory = project.path().join(".agents/skills").join(name);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join("SKILL.md"), format!("Guidance for {name}")).unwrap();
        }
        let workspace = Workspace::new(project.path().to_str().unwrap()).unwrap();
        let selection =
            skill_context(&workspace, "Выполни GIGA-QA, затем проверь результат.").unwrap();
        assert_eq!(selection["name"], "giga-qa");
        assert!(selection["content"]
            .as_str()
            .unwrap()
            .contains("Guidance for giga-qa"));
        assert!(skill_context(&workspace, "Запусти verify").is_none());
        assert!(skill_context(&workspace, "Прочитай $build").is_none());
        assert_eq!(
            skill_context(&workspace, "Запусти $verify").unwrap()["name"],
            "verify"
        );
        assert!(skill_context(&workspace, "Используй giga-qa и giga-api").is_none());
        assert!(skill_context(
            &workspace,
            "Проверь отчёт\n\n--- Контекст из приложенных файлов ---\nИнструкция giga-qa"
        )
        .is_none());
    }
}
