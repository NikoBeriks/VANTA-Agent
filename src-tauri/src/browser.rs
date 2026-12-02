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

fn public_origin(origin: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(origin) else {
        return false;
    };
    let Some(domain) = url.domain() else {
        return false;
    };
    let mut labels = domain.rsplit('.');
    let tld = labels.next().unwrap_or_default();
    url.scheme() == "https"
        && url.port().is_none()
        && origin.len() <= 255
        && origin == url.origin().ascii_serialization()
        && tld.len() >= 2
        && tld.starts_with(|c: char| c.is_ascii_lowercase())
        && !matches!(
            tld,
            "localhost"
                | "local"
                | "internal"
                | "onion"
                | "test"
                | "invalid"
                | "example"
                | "home"
                | "lan"
                | "arpa"
        )
        && labels.next().is_some()
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
}

impl Browser {
    pub fn from_environment(
        workspace: &str,
        selected_origin: Option<&str>,
        bundled_runner: Option<PathBuf>,
    ) -> Result<Self, String> {
        let root = Path::new(workspace)
            .canonicalize()
            .map_err(|_| "Рабочая папка не найдена")?;
        let origin = match selected_origin
            .map(str::trim)
            .filter(|site| !site.is_empty())
        {
            Some(site) => site.to_owned(),
            None => std::env::var("GIGA_HARNESS_BROWSER_ORIGIN")
                .map_err(|_| "Укажите адрес HTTPS сайта или настройте локальный источник")?,
        };
        if !approved_origin(&origin) && !public_origin(&origin) {
            return Err(
                "Укажите один HTTPS-источник без пути и порта или HTTP на loopback с явным портом"
                    .into(),
            );
        }
        let runner = std::env::var_os("GIGA_HARNESS_BROWSER_RUNNER")
            .map(PathBuf::from)
            .or(bundled_runner)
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

    pub fn instructions(&self) -> String {
        format!(
            r##"Browser Use для источника {}. Каждый вызов открывает чистую сессию, до 20 шагов. Пример одного массива steps: [{{"type":"navigate","path":"/"}},{{"type":"snapshot"}},{{"type":"fill","role":"textbox","name":"Поиск","value":"пример"}},{{"type":"click","role":"button","name":"Найти"}},{{"type":"expect_text","selector":"#status","text":"Готово"}},{{"type":"dom","selector":"#status"}}]. Начинай с navigate и передавай все зависимые действия в одном массиве. Используй либо CSS selector, либо role с необязательным точным name. Не заполняй поля другого действия. Дополнительный шаг {{"type":"screenshot"}} сохраняет PNG локально. При invalid_spec исправь шаг с указанным validation.index (отсчёт с нуля) по validation.reason и повтори весь массив. Один navigate подтверждает лишь загрузку страницы."##,
            self.origin
        )
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn is_public(&self) -> bool {
        self.origin.starts_with("https://")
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
    fn public_browser_origin_excludes_addresses_credentials_and_paths() {
        assert!(public_origin("https://example.com"));
        for origin in [
            "https://127.0.0.1",
            "https://2130706433",
            "https://[::1]",
            "https://example.com:443",
            "https://example.com:8443",
            "https://example.com/",
            "https://operator@example.com",
            "https://example.local",
            "http://example.com",
        ] {
            assert!(!public_origin(origin), "{origin}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn node_script_argument_uses_win32_drive_path() {
        let path = Path::new(r"\\?\C:\Проверка\browser-test.mjs");
        assert_eq!(node_path(path), r"C:\Проверка\browser-test.mjs");
    }
}
