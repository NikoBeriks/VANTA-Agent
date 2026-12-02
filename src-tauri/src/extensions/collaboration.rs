use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct FileLockInfo {
    pub path: String,
    pub owner_agent_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ConflictReport {
    pub path: String,
    pub agents: Vec<String>,
    pub reason: String,
}

/// Prevents simultaneous modification of the same file by multiple subagents.
#[derive(Clone, Default)]
pub struct ResourceLockManager {
    locks: Arc<Mutex<BTreeMap<String, String>>>,
}

impl ResourceLockManager {
    pub fn new() -> Self {
        Self::default()
    }

    fn normalize(path: &str) -> String {
        path.replace('\\', "/").trim().to_ascii_lowercase()
    }

    pub fn try_acquire(&self, agent_id: &str, path: &str) -> Result<(), ConflictReport> {
        let key = Self::normalize(path);
        let mut guard = self.locks.lock().expect("lock poisoned");
        if let Some(existing) = guard.get(&key) {
            if existing != agent_id {
                return Err(ConflictReport {
                    path: path.to_string(),
                    agents: vec![existing.clone(), agent_id.to_string()],
                    reason: format!(
                        "Конфликт ресурсов: файл '{path}' уже заблокирован агентом '{existing}'"
                    ),
                });
            }
            return Ok(());
        }
        guard.insert(key, agent_id.to_string());
        Ok(())
    }

    pub fn release_agent(&self, agent_id: &str) {
        if let Ok(mut guard) = self.locks.lock() {
            guard.retain(|_, owner| owner != agent_id);
        }
    }

    pub fn active_locks(&self) -> Vec<FileLockInfo> {
        self.locks
            .lock()
            .map(|g| {
                g.iter()
                    .map(|(path, owner)| FileLockInfo {
                        path: path.clone(),
                        owner_agent_id: owner.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Detects overlapping file modifications across completed subagent changesets.
pub fn detect_changeset_conflicts(changesets: &[(&str, &[String])]) -> Vec<ConflictReport> {
    let mut by_file: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (agent_id, files) in changesets {
        for f in *files {
            by_file
                .entry(f.replace('\\', "/").to_ascii_lowercase())
                .or_default()
                .insert((*agent_id).to_string());
        }
    }
    by_file
        .into_iter()
        .filter(|(_, owners)| owners.len() > 1)
        .map(|(path, owners)| ConflictReport {
            path,
            agents: owners.into_iter().collect(),
            reason: "Несколько субагентов изменили один и тот же файл".into(),
        })
        .collect()
}

/// Manages isolated temporary workspaces or git worktrees for safe parallel work.
pub struct IsolatedWorkspace {
    pub path: PathBuf,
    is_git_worktree: bool,
    repo_root: Option<PathBuf>,
}

impl IsolatedWorkspace {
    pub fn create_temp_copy(source_workspace: &Path) -> Result<Self, String> {
        let dir = tempfile::Builder::new()
            .prefix("giga-subagent-")
            .tempdir()
            .map_err(|e| format!("Не удалось создать изолированную директорию: {e}"))?;
        let target = dir.keep();
        copy_dir_filtered(source_workspace, &target)?;
        Ok(Self {
            path: target,
            is_git_worktree: false,
            repo_root: None,
        })
    }

    pub fn create_git_worktree(repo_root: &Path, branch_name: &str) -> Result<Self, String> {
        let parent = repo_root
            .parent()
            .ok_or_else(|| "Некорректный путь репозитория".to_string())?;
        let wt_path = parent.join(format!("giga-wt-{branch_name}"));
        let out = Command::new("git")
            .arg("-C")
            .arg(repo_root)
            .args(["worktree", "add", "-b", branch_name])
            .arg(&wt_path)
            .output()
            .map_err(|e| format!("Ошибка создания git worktree: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git worktree add завершился ошибкой: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(Self {
            path: wt_path,
            is_git_worktree: true,
            repo_root: Some(repo_root.to_path_buf()),
        })
    }

    pub fn rollback(&self) -> Result<(), String> {
        if self.is_git_worktree {
            if let Some(root) = &self.repo_root {
                let _ = Command::new("git")
                    .arg("-C")
                    .arg(root)
                    .args(["worktree", "remove", "--force"])
                    .arg(&self.path)
                    .output();
            }
        } else if self.path.exists() {
            let _ = std::fs::remove_dir_all(&self.path);
        }
        Ok(())
    }
}

fn copy_dir_filtered(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), ".git" | "target" | "node_modules") {
            continue;
        }
        let ty = entry.file_type().map_err(|e| e.to_string())?;
        if ty.is_symlink() {
            continue;
        }
        let target = dst.join(&name);
        if ty.is_dir() {
            copy_dir_filtered(&entry.path(), &target)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_locks_prevent_concurrent_file_modification() {
        let locks = ResourceLockManager::new();
        locks.try_acquire("agent-a", "src/main.rs").unwrap();
        let conflict = locks.try_acquire("agent-b", "src\\main.rs").unwrap_err();
        assert_eq!(conflict.agents, vec!["agent-a", "agent-b"]);

        locks.release_agent("agent-a");
        locks.try_acquire("agent-b", "src/main.rs").unwrap();
    }

    #[test]
    fn detects_overlapping_changesets() {
        let a_files = vec!["src/lib.rs".into(), "src/a.rs".into()];
        let b_files = vec!["src/lib.rs".into(), "src/b.rs".into()];
        let conflicts = detect_changeset_conflicts(&[("dev-1", &a_files), ("dev-2", &b_files)]);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].path, "src/lib.rs");
    }
}
