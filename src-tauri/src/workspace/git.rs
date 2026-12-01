use super::paths::{self, Kind, Root, BLOCKED_NAMES, BLOCKED_PATTERNS};
use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const MAX_DISPLAY: usize = 24 * 1024;
const MAX_CONFIG: usize = 48 * 1024;

pub(super) async fn inspect(root: &Root, action: &str) -> Result<String, String> {
    if !matches!(action, "status" | "diff" | "log") {
        return Err("Доступны только Git status, diff и log.".into());
    }
    let metadata = root.path().join(".git");
    let _guard = paths::guard_directory(&metadata)
        .map_err(|_| "Откройте корень обычного локального репозитория Git.")?;
    reject_git_redirects(&metadata)?;
    let executable = executable(root.path())?;
    let (keys, truncated) = run(
        root.path(),
        &executable,
        &[
            "config",
            "--file",
            ".git/config",
            "--no-includes",
            "--null",
            "--name-only",
            "--list",
        ],
        MAX_CONFIG,
        false,
    )
    .await?;
    if truncated || keys.split('\0').any(unsupported_config) {
        return Err("Локальная конфигурация Git использует внешние фильтры, включения или перенос метаданных.".into());
    }
    match action {
        "status" => {
            let options = [
                "status",
                "--porcelain=v1",
                "--untracked-files=normal",
                "--ignore-submodules=all",
            ];
            Ok(display(
                run_scoped(root.path(), &executable, &options, MAX_DISPLAY).await?,
            ))
        }
        "diff" => {
            let options = [
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--ignore-submodules=all",
            ];
            let working = diff_worktree(root, &executable, &options).await?;
            let mut staged_args = options.to_vec();
            staged_args.push("--cached");
            let staged =
                run_scoped(root.path(), &executable, &staged_args, MAX_DISPLAY / 2).await?;
            let mut output = String::new();
            if !working.0.is_empty() || working.1 {
                output.push_str("Рабочая копия\n");
                output.push_str(&display(working));
            }
            if !staged.0.is_empty() || staged.1 {
                if !output.is_empty() {
                    output.push_str("\n\n");
                }
                output.push_str("Индекс\n");
                output.push_str(&display(staged));
            }
            Ok(output)
        }
        "log" => Ok(display(
            run(
                root.path(),
                &executable,
                &[
                    "log",
                    "--no-show-signature",
                    "--max-count=25",
                    "--date=short",
                    "--format=%h %ad %s",
                ],
                MAX_DISPLAY,
                true,
            )
            .await?,
        )),
        _ => unreachable!(),
    }
}

fn display((text, truncated): (String, bool)) -> String {
    if paths::contains_private_key(&text) {
        return "[Git скрыт: вывод содержит закрытый ключ]".into();
    }
    if truncated {
        return format!("{text}\n[Вывод ограничен]");
    }
    text
}

fn reject_git_redirects(metadata: &Path) -> Result<(), String> {
    for name in [
        "config",
        "config.worktree",
        "HEAD",
        "index",
        "objects",
        "objects/info",
        "refs",
        "packed-refs",
    ] {
        let path = metadata.join(name);
        let kind = paths::kind(&path).map_err(|_| "В метаданных Git обнаружена ссылка.")?;
        if name == "config" && kind != Some(Kind::File) {
            return Err("Локальная конфигурация Git отсутствует.".into());
        }
    }
    for name in [
        "commondir",
        "gitdir",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        if paths::kind(&metadata.join(name))
            .unwrap_or(Some(Kind::File))
            .is_some()
        {
            return Err("Перенаправленные метаданные Git недоступны.".into());
        }
    }
    Ok(())
}

fn unsupported_config(name: &str) -> bool {
    name.starts_with("filter.")
        || name.starts_with("include.")
        || name.starts_with("includeif.")
        || matches!(name, "core.worktree" | "extensions.worktreeconfig")
}

fn executable(root: &Path) -> Result<PathBuf, String> {
    let binary = if cfg!(windows) { "git.exe" } else { "git" };
    let path = env::var_os("PATH").unwrap_or_default();
    for directory in env::split_paths(&path).filter(|path| path.is_absolute()) {
        if let Ok(candidate) = directory.join(binary).canonicalize() {
            if candidate.is_file() && !candidate.starts_with(root) {
                return Ok(candidate);
            }
        }
    }
    Err("Git не найден в PATH. Установите Git for Windows.".into())
}

async fn diff_worktree(
    root: &Root,
    executable: &Path,
    options: &[&str],
) -> Result<(String, bool), String> {
    let mut discovery = options.to_vec();
    discovery.extend(["--name-only", "-z"]);
    let (names, names_truncated) =
        run_scoped(root.path(), executable, &discovery, MAX_DISPLAY).await?;
    let mut args: Vec<OsString> = options.iter().map(OsString::from).collect();
    args.push("--".into());
    let mut guards = Vec::new();
    let mut path_bytes = 0;
    let mut paths_skipped = names_truncated;

    // split_terminator would treat a truncated final record as a file name.
    let mut names = names.split('\0').peekable();
    while let Some(name) = names.next() {
        if names.peek().is_none() {
            break;
        }
        if guards.len() >= 96 || path_bytes + name.len() > 8 * 1024 {
            paths_skipped = true;
            break;
        }
        let guard = root.resolve(name, false).and_then(|path| {
            let file = match path.kind()? {
                Some(Kind::File) => {
                    let file = paths::open_text_file(&path.path)?;
                    paths::read_open_text(&file)?;
                    Some(file)
                }
                None => None,
                Some(Kind::Directory) => return Err("Папка в списке файлов Git.".into()),
            };
            Ok((path, file))
        });
        if let Ok(guard) = guard {
            guards.push(guard);
            args.push(OsString::from(format!(":(literal){name}")));
            path_bytes += name.len();
        } else {
            paths_skipped = true;
        }
    }

    let (mut output, truncated) = if guards.is_empty() {
        (String::new(), false)
    } else {
        run(root.path(), executable, &args, MAX_DISPLAY / 2, true).await?
    };
    drop(guards);
    if paths_skipped {
        output.push_str("\n[Часть путей недоступна или превышен лимит просмотра]\n");
    }
    Ok((output, truncated))
}

async fn run_scoped(
    root: &Path,
    binary: &Path,
    options: &[&str],
    max: usize,
) -> Result<(String, bool), String> {
    let mut args = options
        .iter()
        .map(|&item| OsString::from(item))
        .collect::<Vec<_>>();
    args.push("--".into());
    args.extend(
        BLOCKED_NAMES
            .iter()
            .chain(BLOCKED_PATTERNS)
            .map(|name| OsString::from(format!(":(exclude,icase,glob)**/{name}"))),
    );
    args.extend(
        BLOCKED_NAMES
            .iter()
            .chain(BLOCKED_PATTERNS)
            .map(|name| OsString::from(format!(":(exclude,icase,glob)**/{name}/**"))),
    );
    let args = args.iter().map(OsString::as_os_str).collect::<Vec<_>>();
    run(root, binary, &args, max, true).await
}

async fn run(
    root: &Path,
    executable: &Path,
    args: &[impl AsRef<std::ffi::OsStr>],
    max: usize,
    inspect: bool,
) -> Result<(String, bool), String> {
    let duration = Duration::from_secs(8);
    tokio::time::timeout(duration, async move {
        let null = "/dev/null";
        let mut command = Command::new(executable);
        command.current_dir(root).kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        for (key, _) in env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                command.env_remove(key);
            }
        }
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null)
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .arg("--no-pager");
        if inspect {
            command.args([
                "--git-dir=.git",
                "--work-tree=.",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "color.ui=false",
                "-c",
                "status.submoduleSummary=false",
                "-c",
                "core.quotePath=false",
                "-c",
                &format!("core.attributesFile={null}"),
                "-c",
                &format!("core.excludesFile={null}"),
            ]);
        }
        let mut child = command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Не удалось запустить Git.")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("Git не предоставил поток вывода.")?;
        let mut output = Vec::new();
        stdout
            .take((max + 1) as u64)
            .read_to_end(&mut output)
            .await
            .map_err(|_| "Не удалось прочитать вывод Git.")?;
        let truncated = output.len() > max;
        if truncated {
            let _ = child.kill().await;
            output.truncate(max);
        } else {
            let status = child
                .wait()
                .await
                .map_err(|_| "Не удалось дождаться Git.")?;
            if !status.success() {
                return Err(format!(
                    "Git завершился с кодом {}.",
                    status.code().unwrap_or(-1)
                ));
            }
        }
        Ok((String::from_utf8_lossy(&output).into_owned(), truncated))
    })
    .await
    .map_err(|_| "Git превысил лимит времени.".to_owned())?
}
