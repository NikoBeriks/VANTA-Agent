use std::{
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};
use tokio_util::sync::CancellationToken;

const FLAG: &str = "--giga-check-helper";
const LIMIT: usize = 32_000;
const CHECKS: &[&str] = &["python_test", "cargo_test", "npm_test"];
const TERMINAL_RECIPES: &[&str] = &[
    "python_version",
    "node_version",
    "rust_version",
    "python_test",
    "cargo_test",
    "npm_test",
    "cargo_build",
    "npm_build",
];

fn recipe(name: &str, workspace: &Path) -> Result<(PathBuf, Vec<std::ffi::OsString>), String> {
    let (binary, mut args): (&str, Vec<std::ffi::OsString>) = match name {
        "python_test" => (
            "python.exe",
            ["-m", "unittest", "discover"]
                .into_iter()
                .map(Into::into)
                .collect(),
        ),
        "cargo_test" => (
            "cargo.exe",
            ["test", "--offline", "--locked"]
                .into_iter()
                .map(Into::into)
                .collect(),
        ),
        "cargo_build" => (
            "cargo.exe",
            ["build", "--offline", "--locked"]
                .into_iter()
                .map(Into::into)
                .collect(),
        ),
        "npm_test" | "npm_build" => ("node.exe", Vec::new()),
        "python_version" => ("python.exe", vec!["--version".into()]),
        "node_version" => ("node.exe", vec!["--version".into()]),
        "rust_version" => ("rustc.exe", vec!["--version".into()]),
        _ => return Err("Неизвестная команда".into()),
    };
    let executable = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .filter(|p| p.is_absolute())
        .filter_map(|path| path.join(binary).canonicalize().ok())
        .find(|path| !path.starts_with(workspace) && path.is_file())
        .ok_or_else(|| format!("{binary} не найден вне рабочей папки"))?;
    if matches!(name, "npm_test" | "npm_build") {
        let npm_script = executable
            .parent()
            .unwrap()
            .join("node_modules/npm/bin/npm-cli.js");
        let npm_script = npm_script
            .canonicalize()
            .ok()
            .filter(|path| path.is_file() && !path.starts_with(workspace))
            .ok_or("npm-cli.js не найден вне рабочей папки рядом с Node.js")?;
        args.extend([npm_script.into_os_string(), "--offline".into()]);
        if name == "npm_test" {
            args.push("test".into());
        } else {
            args.extend(["run".into(), "build".into()]);
        }
    }
    Ok((executable, args))
}

pub(crate) fn environment() -> impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)> {
    let allowed = [
        "PATH",
        "PATHEXT",
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "WINDIR",
        "COMSPEC",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "HOME",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMDATA",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "LIB",
        "INCLUDE",
        "LIBPATH",
        "NUMBER_OF_PROCESSORS",
    ];
    std::env::vars_os().filter(move |(key, _)| {
        allowed
            .iter()
            .any(|name| key.to_string_lossy().eq_ignore_ascii_case(name))
    })
}

pub fn helper() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some(crate::browser::FLAG) => return Some(crate::browser::helper(args)),
        Some(FLAG) => {}
        _ => return None,
    }
    let result = (|| {
        let mut gate = [0];
        std::io::stdin().read_exact(&mut gate)?;
        if gate[0] != 1 {
            return Err(std::io::Error::other("Проверка не была разрешена"));
        }
        let name = args
            .next()
            .and_then(|name| name.into_string().ok())
            .ok_or(std::io::Error::other("Пустая проверка"))?;
        let root = std::env::current_dir()?.canonicalize()?;
        let (program, args) = recipe(&name, &root).map_err(std::io::Error::other)?;
        std::process::Command::new(program)
            .args(args)
            .env_clear()
            .envs(environment())
            .env("PYTHONUTF8", "1")
            .stdin(Stdio::null())
            .status()
    })();
    Some(match result {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("{error}");
            1
        }
    })
}

pub async fn run(
    name: &str,
    workspace: &Path,
    helper_exe: &Path,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(String) + Send),
) -> Result<String, String> {
    if !CHECKS.contains(&name) {
        return Err("Неизвестная проверка. Доступны python_test, cargo_test и npm_test".into());
    }
    let result = run_recipe(name, workspace, helper_exe, cancel, emit).await?;
    Ok(format!(
        "{name}: код выхода {}\n{}",
        result.exit_code, result.output
    ))
}

pub struct TerminalOutcome {
    pub exit_code: i32,
    pub output: String,
}

pub async fn run_terminal(
    name: &str,
    workspace: &Path,
    helper_exe: &Path,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(String) + Send),
) -> Result<TerminalOutcome, String> {
    if !TERMINAL_RECIPES.contains(&name) {
        return Err("Неизвестная команда терминала".into());
    }
    run_recipe(name, workspace, helper_exe, cancel, emit).await
}

async fn run_recipe(
    name: &str,
    workspace: &Path,
    helper_exe: &Path,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(String) + Send),
) -> Result<TerminalOutcome, String> {
    let workspace = workspace.canonicalize().map_err(|e| e.to_string())?;
    recipe(name, &workspace)?;
    let mut command = Command::new(helper_exe);
    command
        .arg(FLAG)
        .arg(name)
        .current_dir(&workspace)
        .env_clear()
        .envs(environment());
    let (code, tail) = run_managed(
        command,
        Some(&[1]),
        Duration::from_secs(90),
        "Проверка отменена",
        "Время проверки истекло",
        cancel,
        emit,
    )
    .await?;
    Ok(TerminalOutcome {
        exit_code: code,
        output: tail,
    })
}

pub(crate) async fn run_managed(
    mut command: Command,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    cancel_message: &str,
    timeout_message: &str,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(String) + Send),
) -> Result<(i32, String), String> {
    command
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command
        .spawn()
        .map_err(|e| format!("Запуск процесса: {e}"))?;
    let job = Job::attach(&child)?;
    if let Some(bytes) = stdin_bytes {
        let mut stdin = child
            .stdin
            .take()
            .ok_or("Недоступен канал запуска процесса")?;
        stdin.write_all(bytes).await.map_err(|e| e.to_string())?;
        drop(stdin);
    }

    let mut stdout = child.stdout.take().ok_or("Недоступен stdout")?;
    let mut stderr = child.stderr.take().ok_or("Недоступен stderr")?;
    let timer = tokio::time::sleep(timeout);
    tokio::pin!(timer);
    let mut out_buf = [0; 4096];
    let mut err_buf = [0; 4096];
    let mut has_out = true;
    let mut has_err = true;
    let mut delivered = 0;
    let mut tail = String::new();
    let mut job = Some(job);
    let mut exit = None;
    let mut stop = None;

    while exit.is_none() || has_out || has_err {
        tokio::select! {
            _ = cancel.cancelled(), if stop.is_none() => {
                drop(job.take()); stop = Some(cancel_message);
            }
            _ = &mut timer, if stop.is_none() => {
                drop(job.take()); stop = Some(timeout_message);
            }
            result = child.wait(), if exit.is_none() => {
                exit = Some(result.map_err(|e| e.to_string())?); drop(job.take());
            }
            result = stdout.read(&mut out_buf), if has_out => {
                let read = result.map_err(|e| e.to_string())?;
                has_out = read != 0;
                append("stdout", &out_buf[..read], &mut delivered, &mut tail, emit);
            }
            result = stderr.read(&mut err_buf), if has_err => {
                let read = result.map_err(|e| e.to_string())?;
                has_err = read != 0;
                append("stderr", &err_buf[..read], &mut delivered, &mut tail, emit);
            }
        }
        if stop.is_some() && exit.is_some() {
            break;
        }
    }
    let status = exit.unwrap();
    if let Some(reason) = stop {
        return Err(reason.into());
    }
    Ok((status.code().unwrap_or(1), tail))
}

fn append(
    stream: &str,
    bytes: &[u8],
    delivered: &mut usize,
    tail: &mut String,
    emit: &mut (dyn FnMut(String) + Send),
) {
    if bytes.is_empty() {
        return;
    }
    let text = String::from_utf8_lossy(bytes);
    tail.push_str(&format!("{stream}: {text}"));
    if tail.len() > LIMIT {
        let start = tail.ceil_char_boundary(tail.len() - LIMIT);
        tail.drain(..start);
    }
    if *delivered < LIMIT {
        emit(format!("{stream}: {text}"));
        *delivered += bytes.len();
    }
}

#[cfg(windows)]
pub(crate) struct Job(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
unsafe impl Send for Job {}
#[cfg(windows)]
impl Job {
    pub(crate) fn attach(child: &tokio::process::Child) -> Result<Self, String> {
        Self::attach_internal(child, None)
    }

    pub(crate) fn attach_with_memory_limit(
        child: &tokio::process::Child,
        max_memory_mb: u64,
    ) -> Result<Self, String> {
        Self::attach_internal(child, Some(max_memory_mb))
    }

    fn attach_internal(
        child: &tokio::process::Child,
        max_memory_mb: Option<u64>,
    ) -> Result<Self, String> {
        use windows_sys::Win32::System::JobObjects::*;
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let job = Self(raw);
        let mut limit = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if let Some(mb) = max_memory_mb.filter(|&m| m > 0) {
            limit.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            limit.ProcessMemoryLimit = usize::try_from(mb)
                .unwrap_or(1024)
                .saturating_mul(1024 * 1024);
        }
        let configured = unsafe {
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&limit as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limit) as u32,
            )
        };
        let process = child.raw_handle().ok_or("Дескриптор процесса недоступен")?;
        if configured == 0 || unsafe { AssignProcessToJobObject(raw, process.cast()) } == 0 {
            return Err(format!(
                "Не удалось привязать проверку к Job Object: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(job)
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}
#[cfg(not(windows))]
pub(crate) struct Job;
#[cfg(not(windows))]
impl Job {
    pub(crate) fn attach(_: &tokio::process::Child) -> Result<Self, String> {
        Err("Управление деревом процессов требует Windows".into())
    }

    pub(crate) fn attach_with_memory_limit(
        _: &tokio::process::Child,
        _: u64,
    ) -> Result<Self, String> {
        Err("Управление деревом процессов требует Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_recipes_use_fixed_argv() {
        let dir = tempfile::tempdir().unwrap();
        let (executable, args) = recipe("node_version", dir.path()).unwrap();
        assert_eq!(executable.file_name().unwrap(), "node.exe");
        assert_eq!(args, ["--version"]);
        assert!(recipe("node_version & whoami", dir.path()).is_err());
    }

    #[tokio::test]
    async fn check_permission_cannot_call_terminal_only_recipes() {
        let dir = tempfile::tempdir().unwrap();
        let result = run(
            "node_version",
            dir.path(),
            Path::new("unused.exe"),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await;
        assert!(result.unwrap_err().contains("Неизвестная проверка"));
    }
}
