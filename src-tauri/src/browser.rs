use crate::checks;
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub(crate) const FLAG: &str = "--giga-browser-helper";

#[derive(Clone, Debug)]
pub struct Browser {
    runner: PathBuf,
    node: PathBuf,
    origin: String,
}

fn approved_origin(origin: &str) -> bool {
    ["http://127.0.0.1:", "http://localhost:"]
        .iter()
        .any(|prefix| {
            origin.strip_prefix(prefix).is_some_and(|port| {
                !port.starts_with('0')
                    && !port.is_empty()
                    && port.len() <= 5
                    && port.bytes().all(|byte| byte.is_ascii_digit())
                    && port.parse::<u16>().is_ok_and(|number| number > 0)
            })
        })
}

impl Browser {
    pub fn from_environment(workspace: &str) -> Result<Self, String> {
        let root = Path::new(workspace)
            .canonicalize()
            .map_err(|_| "Рабочая папка не найдена")?;
        let origin = std::env::var("GIGA_HARNESS_BROWSER_ORIGIN")
            .map_err(|_| "Укажите GIGA_HARNESS_BROWSER_ORIGIN при запуске Giga Harness")?;
        if !approved_origin(&origin) {
            return Err(
                "Для Browser Use разрешён только один HTTP-источник на localhost с явным портом"
                    .into(),
            );
        }
        let runner = std::env::var_os("GIGA_HARNESS_BROWSER_RUNNER")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .and_then(|path| path.canonicalize().ok())
            .filter(|path| !path.starts_with(&root) && path.is_file()
                && path.file_name().is_some_and(|name| name == "browser-test.mjs"))
            .ok_or("Укажите абсолютный путь к доверенному browser-test.mjs в GIGA_HARNESS_BROWSER_RUNNER")?;
        let node = node_for(&root, &runner)?;
        Ok(Self {
            runner,
            node,
            origin,
        })
    }

    pub fn instructions(&self) -> &'static str {
        r#"Browser Use для выбранного локального сайта: {"tool":"browser","steps":[{"type":"navigate","path":"/"},{"type":"expect_text","selector":"main","text":"..."},{"type":"dom","selector":"main"}]}. Доступны также click (selector), fill (selector,value), screenshot. Каждый сценарий начинай с navigate, абсолютный адрес не передавай. Используй до 20 действий."#
    }

    pub async fn run(
        &self,
        steps: &Value,
        helper: &Path,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        if !steps
            .as_array()
            .is_some_and(|steps| (1..=20).contains(&steps.len()))
        {
            return Err("Передайте от 1 до 20 действий браузера".into());
        }
        let payload = serde_json::to_vec(&json!({"origin": self.origin, "steps": steps}))
            .map_err(|_| "Не удалось записать сценарий браузера")?;
        if payload.len() > 32_000 {
            return Err("Сценарий браузера превышает 32 000 байт".into());
        }
        let mut file = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
        file.write_all(&payload)
            .map_err(|error| error.to_string())?;
        let mut command = Command::new(helper);
        let directory = self
            .runner
            .parent()
            .ok_or("Не найдена папка браузерного инструмента")?;
        command
            .arg(FLAG)
            .arg(&self.node)
            .arg(node_path(&self.runner))
            .arg(node_path(file.path()))
            .current_dir(node_path(directory))
            .env_clear()
            .envs(checks::environment());
        let (exit, output) = checks::run_managed(
            command,
            Some(&[1]),
            Duration::from_secs(120),
            "Проверка браузера отменена",
            "Время проверки браузера истекло",
            cancel,
            &mut |_| {},
        )
        .await?;
        Ok(format!("Browser Use: код выхода {exit}\n{output}"))
    }
}

fn node_for(workspace: &Path, runner: &Path) -> Result<PathBuf, String> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| path.is_absolute())
        .filter_map(|path| path.join("node.exe").canonicalize().ok())
        .find(|path| {
            path.is_file()
                && !path.starts_with(workspace)
                && !runner.parent().is_some_and(|dir| path.starts_with(dir))
        })
        .ok_or_else(|| "Node.js не найден в PATH".into())
}

fn node_path(path: &Path) -> std::ffi::OsString {
    // Node's entry point resolver does not accept a verbatim drive path.
    #[cfg(windows)]
    if matches!(path.components().next(), Some(std::path::Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::VerbatimDisk(_)))
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let units: Vec<_> = path.as_os_str().encode_wide().skip(4).collect();
        return std::ffi::OsString::from_wide(&units);
    }
    path.as_os_str().to_owned()
}

pub(crate) fn helper(mut args: impl Iterator<Item = std::ffi::OsString>) -> i32 {
    let result = (|| {
        let mut gate = [0];
        std::io::stdin().read_exact(&mut gate)?;
        if gate[0] != 1 {
            return Err(std::io::Error::other("Проверка браузера не разрешена"));
        }
        let node = args
            .next()
            .ok_or_else(|| std::io::Error::other("Не найден Node.js"))?;
        let runner = args
            .next()
            .ok_or_else(|| std::io::Error::other("Не найден инструмент браузера"))?;
        let scenario = args
            .next()
            .ok_or_else(|| std::io::Error::other("Не найден сценарий браузера"))?;
        std::process::Command::new(node)
            .arg(runner)
            .arg(scenario)
            .stdin(Stdio::null())
            .status()
    })();
    match result {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_browser_to_an_explicit_loopback_port() {
        assert!(approved_origin("http://127.0.0.1:1420"));
        assert!(approved_origin("http://localhost:9000"));
        for value in [
            "https://localhost:9000",
            "http://localhost",
            "http://127.0.0.1:0",
            "http://localhost:1420/x",
            "http://localhost:1420@external.invalid",
            "http://127.0.0.2:1420",
            "http://localhost:65536",
        ] {
            assert!(!approved_origin(value), "{value}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn node_script_argument_uses_win32_drive_path() {
        let path = Path::new(r"\\?\C:\Проверка\browser-test.mjs");
        assert_eq!(node_path(path), r"C:\Проверка\browser-test.mjs");
    }
}
