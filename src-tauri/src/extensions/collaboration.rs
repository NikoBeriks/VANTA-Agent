use crate::workspace::paths::{self, RelativePath, Root};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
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

    fn normalize(path: &str) -> Result<String, String> {
        let rel = RelativePath::parse(path, false)?;
        Ok(rel.key())
    }

    pub fn try_acquire(&self, agent_id: &str, path: &str) -> Result<(), ConflictReport> {
        let key = match Self::normalize(path) {
            Ok(k) => k,
            Err(err) => {
                return Err(ConflictReport {
                    path: path.to_string(),
                    agents: vec![agent_id.to_string()],
                    reason: format!("Небезопасный путь блокировки '{path}': {err}"),
                });
            }
        };
        let mut guard = self.locks.lock().unwrap_or_else(|e| e.into_inner());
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
        let mut guard = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, owner| owner != agent_id);
    }

    pub fn active_locks(&self) -> Vec<FileLockInfo> {
        let guard = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .map(|(path, owner)| FileLockInfo {
                path: path.clone(),
                owner_agent_id: owner.clone(),
            })
            .collect()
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
    baseline_hashes: BTreeMap<String, Option<[u8; 32]>>,
    cleaned: bool,
}

impl IsolatedWorkspace {
    pub fn create_temp_copy(source_workspace: &Path) -> Result<Self, String> {
        let root = Root::new(
            source_workspace
                .to_str()
                .ok_or_else(|| "Некорректный путь рабочей папки".to_string())?,
        )?;
        let dir = tempfile::Builder::new()
            .prefix("giga-subagent-")
            .tempdir()
            .map_err(|e| format!("Не удалось создать изолированную директорию: {e}"))?;
        let target = dir.keep();
        let mut baseline_hashes = BTreeMap::new();
        copy_dir_filtered(root.path(), root.path(), &target, &mut baseline_hashes)?;
        Ok(Self {
            path: target,
            is_git_worktree: false,
            repo_root: None,
            baseline_hashes,
            cleaned: false,
        })
    }

    pub fn create_git_worktree(repo_root: &Path, branch_name: &str) -> Result<Self, String> {
        if !branch_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || branch_name.is_empty()
        {
            return Err("Некорректное имя ветки изолированного worktree".into());
        }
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
            baseline_hashes: BTreeMap::new(),
            cleaned: false,
        })
    }

    /// Merges changed relative paths from the isolated workspace back into `target_workspace`
    /// only after acquiring file locks and verifying that target files match the baseline snapshot.
    pub fn merge_changes_back(
        &self,
        target_workspace: &Path,
        changed_files: &[String],
        locks: &ResourceLockManager,
        agent_id: &str,
    ) -> Result<Vec<String>, ConflictReport> {
        if changed_files.is_empty() {
            return Ok(Vec::new());
        }
        let target_str = target_workspace.to_str().unwrap_or_default();
        let src_str = self.path.to_str().unwrap_or_default();
        let target_root = Root::new(target_str).map_err(|reason| ConflictReport {
            path: String::new(),
            agents: vec![agent_id.to_string()],
            reason,
        })?;
        let src_root = Root::new(src_str).map_err(|reason| ConflictReport {
            path: String::new(),
            agents: vec![agent_id.to_string()],
            reason,
        })?;

        let mut unique_paths = BTreeSet::new();
        for rel in changed_files {
            unique_paths.insert(rel.clone());
        }

        // Phase 1: Acquire locks and preflight baseline hashes on all changed paths
        for rel in &unique_paths {
            locks.try_acquire(agent_id, rel)?;
            let target_file = target_root.resolve(rel, false).map_err(|reason| ConflictReport {
                path: rel.clone(),
                agents: vec![agent_id.to_string()],
                reason,
            })?;
            let rel_key = target_file.relative.key();
            let current_hash = hash_file_optional(&target_file.path).map_err(|reason| ConflictReport {
                path: rel.clone(),
                agents: vec![agent_id.to_string()],
                reason,
            })?;
            let baseline = self.baseline_hashes.get(&rel_key).copied().flatten();
            if current_hash != baseline {
                return Err(ConflictReport {
                    path: rel.clone(),
                    agents: vec![agent_id.to_string()],
                    reason: format!(
                        "Конфликт слияния: файл '{rel}' в рабочей папке изменился параллельно"
                    ),
                });
            }
        }

        // Phase 2: Apply verified changes atomically
        let mut merged = Vec::new();
        for rel in &unique_paths {
            let src_file = src_root.resolve(rel, false).map_err(|reason| ConflictReport {
                path: rel.clone(),
                agents: vec![agent_id.to_string()],
                reason,
            })?;
            let dst_file = target_root.resolve(rel, false).map_err(|reason| ConflictReport {
                path: rel.clone(),
                agents: vec![agent_id.to_string()],
                reason,
            })?;
            if src_file.path.is_file() {
                if let Some(parent) = dst_file.path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let bytes = fs::read(&src_file.path).map_err(|e| ConflictReport {
                    path: rel.clone(),
                    agents: vec![agent_id.to_string()],
                    reason: format!("Ошибка чтения из изолированной копии: {e}"),
                })?;
                write_bytes_atomic(&dst_file.path, &bytes).map_err(|reason| ConflictReport {
                    path: rel.clone(),
                    agents: vec![agent_id.to_string()],
                    reason,
                })?;
            } else if dst_file.path.is_file() {
                fs::remove_file(&dst_file.path).map_err(|e| ConflictReport {
                    path: rel.clone(),
                    agents: vec![agent_id.to_string()],
                    reason: format!("Ошибка удаления файла при слиянии: {e}"),
                })?;
            }
            merged.push(rel.clone());
        }
        Ok(merged)
    }

    pub fn rollback(&mut self) -> Result<(), String> {
        if self.cleaned {
            return Ok(());
        }
        self.cleaned = true;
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
            let _ = fs::remove_dir_all(&self.path);
        }
        Ok(())
    }
}

impl Drop for IsolatedWorkspace {
    fn drop(&mut self) {
        let _ = self.rollback();
    }
}

fn hash_file_optional(path: &Path) -> Result<Option<[u8; 32]>, String> {
    match paths::kind(path)? {
        None => Ok(None),
        Some(paths::Kind::Directory) => Ok(None),
        Some(paths::Kind::File) => {
            let bytes = fs::read(path).map_err(|e| format!("Ошибка чтения файла: {e}"))?;
            let digest = Sha256::digest(&bytes);
            let mut out = [0u8; 32];
            out.copy_from_slice(&digest);
            Ok(Some(out))
        }
    }
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "У файла отсутствует родительская папка".to_string())?;
    let mut temp = tempfile::Builder::new()
        .prefix(".giga-merge-")
        .tempfile_in(parent)
        .map_err(|e| e.to_string())?;
    temp.write_all(bytes).map_err(|e| e.to_string())?;
    temp.as_file().sync_data().map_err(|e| e.to_string())?;
    temp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

fn copy_dir_filtered(
    root: &Path,
    src: &Path,
    dst: &Path,
    hashes: &mut BTreeMap<String, Option<[u8; 32]>>,
) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), ".git" | "target" | "node_modules" | "dist")
            || name_str.starts_with(".giga-harness-")
        {
            continue;
        }
        let metadata = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
        if metadata.file_type().is_symlink() || paths::is_reparse(&metadata) {
            continue;
        }
        let target = dst.join(&name);
        if metadata.is_dir() {
            copy_dir_filtered(root, &entry.path(), &target, hashes)?;
        } else if metadata.is_file() {
            // Skip oversized files (> 16 MiB) in isolated scratch copies
            if metadata.len() > 16 * 1024 * 1024 {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            if let Ok(parsed) = RelativePath::parse(&rel, false) {
                let h = hash_file_optional(&entry.path())?;
                hashes.insert(parsed.key(), h);
                fs::copy(entry.path(), target).map_err(|e| e.to_string())?;
            }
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

        // Rejects path traversal
        assert!(locks.try_acquire("agent-a", "../secret.txt").is_err());

        locks.release_agent("agent-a");
        locks.try_acquire("agent-b", "src/main.rs").unwrap();
    }

    #[test]
    fn isolated_workspace_merges_cleanly_and_detects_concurrent_drift() {
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join("a.txt"), "initial-a").unwrap();
        fs::write(ws.join("b.txt"), "initial-b").unwrap();

        let iso1 = IsolatedWorkspace::create_temp_copy(&ws).unwrap();
        let iso2 = IsolatedWorkspace::create_temp_copy(&ws).unwrap();

        // Both modify different files; iso1 modifies a.txt, iso2 modifies a.txt concurrently
        fs::write(iso1.path.join("a.txt"), "from-1").unwrap();
        fs::write(iso2.path.join("a.txt"), "from-2").unwrap();

        let locks = ResourceLockManager::new();
        let merged = iso1
            .merge_changes_back(&ws, &["a.txt".into()], &locks, "agent-1")
            .unwrap();
        assert_eq!(merged, vec!["a.txt"]);
        assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "from-1");

        // agent-2's merge must fail with ConflictReport because a.txt drifted from its baseline
        let err = iso2
            .merge_changes_back(&ws, &["a.txt".into()], &locks, "agent-2")
            .unwrap_err();
        assert!(err.reason.contains("Конфликт") || err.reason.contains("заблокирован"));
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
