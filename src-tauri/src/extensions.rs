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
