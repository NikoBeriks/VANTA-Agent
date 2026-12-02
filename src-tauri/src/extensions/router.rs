use crate::{
    extensions::skills::{list_skills, read_skill_body, ExtensionStatus, SkillRecord},
    store::Store,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const DEFAULT_MAX_SKILLS: usize = 4;
pub const DEFAULT_BUDGET_BYTES: usize = 10_000;
pub const DEFAULT_PER_SKILL_BYTES: usize = 3_500;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct RouteRequest {
    pub task: String,
    pub workspace: Option<String>,
    pub manual_skills: Vec<String>,
    pub excluded_skills: Vec<String>,
    pub max_skills: usize,
    pub budget_bytes: usize,
    pub load_bodies: bool,
}

impl Default for RouteRequest {
    fn default() -> Self {
        Self {
            task: String::new(),
            workspace: None,
            manual_skills: Vec::new(),
            excluded_skills: Vec::new(),
            max_skills: DEFAULT_MAX_SKILLS,
            budget_bytes: DEFAULT_BUDGET_BYTES,
            load_bodies: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RoutedSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub score: u32,
    pub manual: bool,
    pub reason: String,
    pub body_excerpt: Option<String>,
    pub bytes_used: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SkippedSkill {
    pub id: String,
    pub name: String,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SkillRouteResult {
    pub selected: Vec<RoutedSkill>,
    pub skipped: Vec<SkippedSkill>,
    pub total_bytes: usize,
    pub budget_bytes: usize,
}

fn tokenize(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .filter(|w| w.chars().count() >= 2)
        .flat_map(|w| {
            let mut parts = vec![w.to_owned()];
            if w.contains('-') || w.contains('_') {
                for sub in w.split(['-', '_']) {
                    if sub.chars().count() >= 2 {
                        parts.push(sub.to_owned());
                    }
                }
            }
            parts
        })
        .collect()
}

fn score_skill(task_tokens: &BTreeSet<String>, task_lower: &str, skill: &SkillRecord) -> (u32, String) {
    let mut score = 0u32;
    let mut reasons = Vec::new();

    let name_lower = skill.name.to_lowercase();
    if task_lower.contains(&name_lower) && !name_lower.is_empty() {
        score += 50;
        reasons.push("точное совпадение имени".to_owned());
    }

    let name_tokens = tokenize(&skill.name);
    let name_hits = name_tokens.intersection(task_tokens).count() as u32;
    if name_hits > 0 {
        score += name_hits * 20;
        reasons.push(format!("совпадения в имени ({name_hits})"));
    }

    let tag_tokens: BTreeSet<String> = skill
        .tags
        .iter()
        .flat_map(|t| tokenize(t))
        .collect();
    let tag_hits = tag_tokens.intersection(task_tokens).count() as u32;
    if tag_hits > 0 {
        score += tag_hits * 15;
        reasons.push(format!("теги ({tag_hits})"));
    }

    let desc_tokens = tokenize(&skill.description);
    let desc_hits = desc_tokens.intersection(task_tokens).count() as u32;
    if desc_hits > 0 {
        score += desc_hits * 8;
        reasons.push(format!("описание ({desc_hits})"));
    }

    (score, reasons.join(", "))
}

pub fn route_skills(store: &Store, req: &RouteRequest) -> Result<SkillRouteResult, String> {
    let max_skills = req.max_skills.clamp(1, DEFAULT_MAX_SKILLS);
    let budget_bytes = req.budget_bytes.clamp(1024, DEFAULT_BUDGET_BYTES);
    let all = list_skills(store, req.workspace.as_deref())?;

    let manual_set: BTreeSet<String> = req.manual_skills.iter().cloned().collect();
    let excluded_set: BTreeSet<String> = req.excluded_skills.iter().cloned().collect();
    let task_tokens = tokenize(&req.task);
    let task_lower = req.task.to_lowercase();

    let mut candidates: Vec<(bool, u32, String, SkillRecord)> = Vec::new();
    let mut skipped = Vec::new();

    for skill in all {
        if excluded_set.contains(&skill.id) || excluded_set.contains(&skill.name) {
            skipped.push(SkippedSkill {
                id: skill.id,
                name: skill.name,
                reason: "Исключён пользователем".into(),
            });
            continue;
        }
        if !skill.enabled || skill.status != ExtensionStatus::Ready {
            if manual_set.contains(&skill.id) || manual_set.contains(&skill.name) {
                skipped.push(SkippedSkill {
                    id: skill.id,
                    name: skill.name,
                    reason: skill
                        .status_message
                        .unwrap_or_else(|| "Навык отключён или несовместим".into()),
                });
            }
            continue;
        }
        let is_manual = manual_set.contains(&skill.id) || manual_set.contains(&skill.name);
        let (score, reason) = score_skill(&task_tokens, &task_lower, &skill);
        if is_manual || score >= 15 {
            candidates.push((
                is_manual,
                if is_manual { score.saturating_add(100) } else { score },
                if is_manual && reason.is_empty() {
                    "Выбран вручную".into()
                } else {
                    reason
                },
                skill,
            ));
        }
    }

    candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.3.name.cmp(&b.3.name))
    });

    let mut selected: Vec<RoutedSkill> = Vec::new();
    let mut selected_names: BTreeSet<String> = BTreeSet::new();
    let mut selected_conflicts: BTreeMap<String, String> = BTreeMap::new();
    let mut total_bytes = 0usize;

    for (manual, score, reason, skill) in candidates {
        if selected.len() >= max_skills {
            skipped.push(SkippedSkill {
                id: skill.id,
                name: skill.name,
                reason: format!("Превышен лимит навыков ({max_skills})"),
            });
            continue;
        }
        let norm_name = skill.name.to_lowercase();
        if selected_names.contains(&norm_name) {
            skipped.push(SkippedSkill {
                id: skill.id,
                name: skill.name,
                reason: "Дубликат более приоритетного навыка".into(),
            });
            continue;
        }
        if let Some(conflict_owner) = selected_conflicts.get(&norm_name) {
            skipped.push(SkippedSkill {
                id: skill.id,
                name: skill.name,
                reason: format!("Конфликт инструкций с «{conflict_owner}»"),
            });
            continue;
        }
        let reverse_conflict = skill
            .conflicts_with
            .iter()
            .find(|c| selected_names.contains(&c.to_lowercase()));
        if let Some(conflict_with) = reverse_conflict {
            skipped.push(SkippedSkill {
                id: skill.id,
                name: skill.name,
                reason: format!("Конфликт инструкций с «{conflict_with}»"),
            });
            continue;
        }

        let remaining = budget_bytes.saturating_sub(total_bytes);
        let overhead = skill.name.len() + skill.description.len() + 128;
        if remaining <= overhead || (req.load_bodies && remaining - overhead < 256) {
            skipped.push(SkippedSkill {
                id: skill.id,
                name: skill.name,
                reason: "Исчерпан бюджет контекста навыков".into(),
            });
            continue;
        }
        let body_excerpt = if req.load_bodies {
            match read_skill_body(store, &skill, req.workspace.as_deref()) {
                Ok(body) => {
                    let cap = (remaining - overhead).min(DEFAULT_PER_SKILL_BYTES);
                    let end = body.floor_char_boundary(body.len().min(cap));
                    Some(body[..end].to_owned())
                }
                Err(_) => {
                    skipped.push(SkippedSkill {
                        id: skill.id,
                        name: skill.name,
                        reason: "Не удалось безопасно прочитать навык".into(),
                    });
                    continue;
                }
            }
        } else {
            None
        };
        let bytes_used = overhead + body_excerpt.as_ref().map_or(0, String::len);

        total_bytes += bytes_used;
        selected_names.insert(norm_name);
        for c in &skill.conflicts_with {
            selected_conflicts.insert(c.to_lowercase(), skill.name.clone());
        }
        selected.push(RoutedSkill {
            id: skill.id,
            name: skill.name,
            description: skill.description,
            score,
            manual,
            reason,
            body_excerpt,
            bytes_used,
        });
    }

    Ok(SkillRouteResult {
        selected,
        skipped,
        total_bytes,
        budget_bytes,
    })
}

pub fn format_routed_skills_context(result: &SkillRouteResult) -> String {
    if result.selected.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n\n[Giga Skill Router — активные навыки для задачи (не меняют права инструментов)]:\n");
    for skill in &result.selected {
        out.push_str(&format!("### Навык: {} ({})\n", skill.name, skill.reason));
        if let Some(body) = &skill.body_excerpt {
            out.push_str(body);
            out.push('\n');
        } else {
            out.push_str(&skill.description);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::skills::{import_skill_from_folder, init_table};
    use std::fs;

    #[test]
    fn routes_relevant_skills_and_prevents_conflicts() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("giga.db")).unwrap();
        init_table(&store).unwrap();

        let s1 = temp.path().join("s1");
        fs::create_dir_all(&s1).unwrap();
        fs::write(
            s1.join("SKILL.md"),
            "---\nname: rust-testing\ndescription: Unit and integration tests in Rust\ntags: [rust, cargo, test]\nconflicts_with: [legacy-test]\n---\nRun cargo test carefully.",
        )
        .unwrap();

        let s2 = temp.path().join("s2");
        fs::create_dir_all(&s2).unwrap();
        fs::write(
            s2.join("SKILL.md"),
            "---\nname: legacy-test\ndescription: Legacy Rust testing workflow\ntags: [rust, test]\n---\nOld instructions.",
        )
        .unwrap();

        import_skill_from_folder(&store, &s1.display().to_string()).unwrap();
        import_skill_from_folder(&store, &s2.display().to_string()).unwrap();

        let res = route_skills(
            &store,
            &RouteRequest {
                task: "Напиши cargo test для rust-testing модуля".into(),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(res.selected.len(), 1);
        assert_eq!(res.selected[0].name, "rust-testing");
        assert!(res.skipped.iter().any(|s| s.name == "legacy-test"));
    }
}
