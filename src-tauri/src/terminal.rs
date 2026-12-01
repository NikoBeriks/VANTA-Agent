use crate::checks;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

const MAX_COMMAND_BYTES: usize = 8_000;
const DEFAULT_TIMEOUT_SECS: u64 = 60;
const MAX_TIMEOUT_SECS: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShellKind {
    #[default]
    Powershell,
    Cmd,
}

#[derive(Clone, Debug, Serialize)]
pub struct TerminalOutcome {
    pub exit_code: i32,
    pub output: String,
    pub duration_ms: u64,
}

pub fn assess_risk(command: &str) -> Option<&'static str> {
    let lower = command.to_ascii_lowercase();
    let normalized = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.contains("git push")
        || normalized.contains("git remote set-url")
        || normalized.contains("git reset --hard")
        || normalized.contains("git clean -f")
    {
        return Some("Команда изменяет удалённый репозиторий или безвозвратно удаляет локальную историю/файлы Git.");
    }
    if normalized.contains("rm -rf")
        || normalized.contains("rm -r ")
        || (normalized.contains("remove-item")
            && (normalized.contains("-recurse") || normalized.contains(" -r ")))
        || normalized.contains("del /s")
        || normalized.contains("rd /s")
        || normalized.contains("rmdir /s")
    {
        return Some("Команда выполняет рекурсивное удаление файлов или каталогов.");
    }
    if normalized.contains("diskpart")
        || normalized.contains("bcdedit")
        || normalized.starts_with("format ")
        || normalized.contains(" format ")
        || normalized.contains("reg delete")
        || normalized.contains("cipher /w")
        || normalized.contains("shutdown ")
        || normalized.contains("set-executionpolicy")
    {
        return Some("Команда затрагивает системную конфигурацию Windows или диски.");
    }
    None
}

fn resolve_cwd(workspace: &Path, relative_cwd: Option<&str>) -> Result<PathBuf, String> {
    let root = workspace
        .canonicalize()
        .map_err(|_| "Рабочая папка не найдена".to_string())?;
    let Some(rel) = relative_cwd.map(str::trim).filter(|s| !s.is_empty() && *s != ".") else {
        return Ok(root);
    };
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel.contains('\0')
        || rel_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::Prefix(_)))
    {
        return Err("Подкаталог команды должен находиться внутри рабочей папки".into());
    }
    let joined = root.join(rel_path);
    let canonical = joined
        .canonicalize()
        .map_err(|_| "Указанный подкаталог команды не найден".to_string())?;
    if !canonical.starts_with(&root) || !canonical.is_dir() {
        return Err("Подкаталог команды должен находиться внутри рабочей папки".into());
    }
    Ok(canonical)
}

fn find_shell_exe(binary: &str, workspace: &Path) -> Result<PathBuf, String> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .filter(|p| p.is_absolute())
        .filter_map(|dir| dir.join(binary).canonicalize().ok())
        .find(|path| !path.starts_with(workspace) && path.is_file())
        .ok_or_else(|| format!("{binary} не найден вне рабочей папки"))
}

pub async fn run(
    shell: ShellKind,
    command: &str,
    workspace: &Path,
    relative_cwd: Option<&str>,
    timeout_secs: Option<u64>,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(String) + Send),
) -> Result<TerminalOutcome, String> {
    let trimmed = command.trim();
    if trimmed.is_empty() || command.len() > MAX_COMMAND_BYTES || command.contains('\0') {
        return Err("Команда должна содержать от 1 до 8 000 байт без нулевых символов".into());
    }
    let root = workspace
        .canonicalize()
        .map_err(|_| "Рабочая папка не найдена".to_string())?;
    let cwd = resolve_cwd(&root, relative_cwd)?;
    let timeout = Duration::from_secs(
        timeout_secs
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(1, MAX_TIMEOUT_SECS),
    );
    let (binary, args): (&str, Vec<String>) = match shell {
        ShellKind::Powershell => (
            "powershell.exe",
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-Command".into(),
                format!(
                    "[Console]::OutputEncoding=[Text.Encoding]::UTF8; [Console]::InputEncoding=[Text.Encoding]::UTF8; $OutputEncoding=[Text.Encoding]::UTF8; {trimmed}"
                ),
            ],
        ),
        ShellKind::Cmd => ("cmd.exe", vec!["/D".into(), "/C".into(), trimmed.to_owned()]),
    };
    let program = find_shell_exe(binary, &root)?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(&cwd)
        .env_clear()
        .envs(checks::environment())
        .env("PYTHONUTF8", "1");

    let started = Instant::now();
    let (exit_code, output) = checks::run_managed(
        cmd,
        None,
        timeout,
        "Команда отменена",
        "Время выполнения команды истекло",
        cancel,
        emit,
    )
    .await?;
    Ok(TerminalOutcome {
        exit_code,
        output,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_powershell_and_cmd_with_stdout_stderr_and_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let mut streamed = Vec::new();
        let ok = run(
            ShellKind::Cmd,
            "echo giga-cmd-ok",
            dir.path(),
            None,
            Some(15),
            &CancellationToken::new(),
            &mut |chunk| streamed.push(chunk),
        )
        .await
        .unwrap();
        assert_eq!(ok.exit_code, 0);
        assert!(ok.output.contains("giga-cmd-ok"));
        assert!(!streamed.is_empty());

        let mut err_streamed = Vec::new();
        let nonzero = run(
            ShellKind::Powershell,
            "[Console]::Error.WriteLine('ps-err-marker'); exit 7",
            dir.path(),
            None,
            Some(15),
            &CancellationToken::new(),
            &mut |chunk| err_streamed.push(chunk),
        )
        .await
        .unwrap();
        assert_eq!(nonzero.exit_code, 7);
        assert!(nonzero.output.contains("ps-err-marker"));
    }

    #[tokio::test]
    async fn rejects_empty_oversized_or_escaping_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let empty_err = run(
            ShellKind::Powershell,
            "   ",
            dir.path(),
            None,
            None,
            &cancel,
            &mut |_| {},
        )
        .await
        .unwrap_err();
        assert!(empty_err.contains("Команда должна"));
        let esc_err = run(
            ShellKind::Cmd,
            "echo hi",
            dir.path(),
            Some("..\\outside"),
            None,
            &cancel,
            &mut |_| {},
        )
        .await
        .unwrap_err();
        assert!(esc_err.contains("внутри рабочей папки"));
    }

    #[tokio::test]
    async fn cancellation_kills_terminal_process_tree() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let signal = cancel.clone();
        let started = dir.path().join("term_started");
        let started_probe = started.clone();
        let watcher = tokio::spawn(async move {
            for _ in 0..120 {
                if started_probe.exists() {
                    signal.cancel();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            signal.cancel();
        });
        let outcome = run(
            ShellKind::Powershell,
            "python -c \"import time; from pathlib import Path; Path('term_started').touch(); time.sleep(3); Path('term_survived').touch()\"",
            dir.path(),
            None,
            Some(30),
            &cancel,
            &mut |_| {},
        )
        .await;
        watcher.await.unwrap();
        assert!(started.exists(), "{outcome:?}");
        assert!(outcome.unwrap_err().contains("отменена"));
        tokio::time::sleep(Duration::from_millis(3200)).await;
        assert!(!dir.path().join("term_survived").exists());
    }

    #[test]
    fn flags_destructive_and_remote_commands() {
        assert!(assess_risk("git status").is_none());
        assert!(assess_risk("cargo test").is_none());
        assert!(assess_risk("git push origin main").is_some());
        assert!(assess_risk("git reset --hard HEAD~1").is_some());
        assert!(assess_risk("Remove-Item -Recurse -Force C:\\temp").is_some());
        assert!(assess_risk("rm -rf /tmp/foo").is_some());
    }
}
