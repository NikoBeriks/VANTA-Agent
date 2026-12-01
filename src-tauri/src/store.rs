use crate::{
    agent::Mode,
    provider::{Options, Source},
    workspace::Change,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub source: Source,
    pub model: String,
    pub workspace: String,
    pub theme: String,
    pub scope: String,
    pub options: Options,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            source: Source::Studio,
            model: String::new(),
            workspace: String::new(),
            theme: "Obsidian".into(),
            scope: "GIGACHAT_API_PERS".into(),
            options: Options {
                streaming: true,
                ..Options::default()
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub kind: String,
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub task: String,
    pub mode: Mode,
    pub workspace: String,
    pub status: String,
    pub answer: String,
    pub tokens: Option<u64>,
    pub events: Vec<Event>,
    #[serde(default)]
    pub(crate) context: Vec<serde_json::Value>,
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default)]
    pub git_diff: Option<String>,
}
impl Run {
    pub fn new(task: String, mode: Mode, workspace: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            task,
            mode,
            workspace,
            status: "running".into(),
            answer: String::new(),
            tokens: None,
            events: vec![],
            context: vec![],
            changes: vec![],
            git_diff: None,
        }
    }
    pub fn view(&self) -> serde_json::Value {
        serde_json::json!({"id":self.id,"task":self.task,"mode":self.mode,"status":self.status,
            "answer":self.answer,"tokens":self.tokens,"events":self.events,
            "changed_files":self.changes.iter().map(|change| &change.path).collect::<Vec<_>>()})
    }
}

#[derive(Clone)]
pub struct Store(PathBuf);

fn local_error(e: impl std::fmt::Display) -> String {
    format!("Локальное хранилище: {e}")
}

impl Store {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, String> {
        let path = path.into();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(local_error)?;
        }
        let store = Self(path);
        store.connection()?.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS prefs (id INTEGER PRIMARY KEY CHECK(id=1), settings TEXT NOT NULL, models TEXT NOT NULL, secret BLOB);
             CREATE TABLE IF NOT EXISTS runs (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL, status TEXT NOT NULL, value TEXT NOT NULL);",
        ).map_err(local_error)?;
        Ok(store)
    }

    fn connection(&self) -> Result<Connection, String> {
        let db = Connection::open(&self.0).map_err(local_error)?;
        db.busy_timeout(Duration::from_secs(3))
            .map_err(local_error)?;
        Ok(db)
    }

    pub fn settings(&self) -> Result<(Settings, Vec<String>, bool), String> {
        let row: Option<(String, String, bool)> = self
            .connection()?
            .query_row(
                "SELECT settings, models, secret IS NOT NULL FROM prefs WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(local_error)?;
        match row {
            Some((settings, models, secret)) => {
                let settings: Settings = serde_json::from_str(&settings).map_err(local_error)?;
                let models: Vec<String> = serde_json::from_str(&models).map_err(local_error)?;
                let connected =
                    !models.is_empty() && (matches!(settings.source, Source::Mock) || secret);
                Ok((settings, models, connected))
            }
            None => Ok((Settings::default(), vec![], false)),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), String> {
        let settings = serde_json::to_string(settings).map_err(local_error)?;
        self.connection()?.execute(
            "INSERT INTO prefs VALUES (1,?1,'[]',NULL) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings",
            [settings],
        ).map_err(local_error)?;
        Ok(())
    }

    pub fn save_connection(
        &self,
        settings: &Settings,
        models: &[String],
        key: Option<&str>,
    ) -> Result<(), String> {
        let settings = serde_json::to_string(settings).map_err(local_error)?;
        let models = serde_json::to_string(models).map_err(local_error)?;
        let secret = key.map(|value| crypt(value.as_bytes(), true)).transpose()?;
        self.connection()?.execute(
            "INSERT INTO prefs VALUES (1,?1,?2,?3) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings, models=excluded.models, secret=excluded.secret",
            params![settings, models, secret],
        ).map_err(local_error)?;
        Ok(())
    }

    pub fn key(&self) -> Result<Option<String>, String> {
        let value: Option<Vec<u8>> = self
            .connection()?
            .query_row("SELECT secret FROM prefs WHERE id=1", [], |r| r.get(0))
            .optional()
            .map_err(local_error)?
            .flatten();
        value
            .map(|bytes| String::from_utf8(crypt(&bytes, false)?).map_err(local_error))
            .transpose()
    }

    pub fn save_run(&self, run: &Run) -> Result<(), String> {
        let value = serde_json::to_string(run).map_err(local_error)?;
        self.connection()?.execute(
            "INSERT INTO runs (id,status,value) VALUES (?1,?2,?3) ON CONFLICT(id) DO UPDATE SET status=excluded.status,value=excluded.value",
            params![run.id, run.status, value],
        ).map_err(local_error)?;
        Ok(())
    }

    pub fn get_run(&self, id: &str) -> Result<Run, String> {
        let value: Option<String> = self
            .connection()?
            .query_row("SELECT value FROM runs WHERE id=?1", [id], |r| r.get(0))
            .optional()
            .map_err(local_error)?;
        serde_json::from_str(&value.ok_or("Задача не найдена")?).map_err(local_error)
    }

    pub fn recent(&self) -> Result<Vec<Run>, String> {
        let db = self.connection()?;
        let mut stmt = db
            .prepare("SELECT value FROM runs ORDER BY seq DESC LIMIT 50")
            .map_err(local_error)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(local_error)?;
        rows.map(|row| serde_json::from_str(&row.map_err(local_error)?).map_err(local_error))
            .collect()
    }

    pub fn mark_interrupted(&self) -> Result<(), String> {
        let db = self.connection()?;
        db.execute(
            "UPDATE runs SET status='interrupted', value=json_set(value, '$.status', 'interrupted') WHERE status='running' AND json_extract(value, '$.mode') <> 'worker'", [],
        ).map_err(local_error)?;
        Ok(())
    }

    pub fn mark_worker_interrupted(&self) -> Result<(), String> {
        self.connection()?.execute(
            "UPDATE runs SET status='interrupted', value=json_set(value, '$.status', 'interrupted') WHERE status IN ('queued','running') AND json_extract(value, '$.mode') = 'worker'", [],
        ).map_err(local_error)?;
        Ok(())
    }
}

pub fn default_dir() -> Result<PathBuf, String> {
    if let Some(profile) = std::env::var_os("GIGA_HARNESS_PROFILE") {
        let profile = PathBuf::from(profile);
        if profile.is_absolute() {
            return Ok(profile);
        }
        return Err("GIGA_HARNESS_PROFILE должен быть абсолютным путём".into());
    }
    let base = std::env::var_os("LOCALAPPDATA").ok_or("Windows не предоставила LOCALAPPDATA")?;
    Ok(Path::new(&base).join("Giga Harness"))
}

#[cfg(windows)]
fn crypt(input: &[u8], protect: bool) -> Result<Vec<u8>, String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let len = u32::try_from(input.len()).map_err(local_error)?;
    let source = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &source,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &source,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
    };
    if ok == 0 {
        return Err(local_error(std::io::Error::last_os_error()));
    }
    if out.cbData == 0 || out.pbData.is_null() {
        if !out.pbData.is_null() {
            unsafe {
                LocalFree(out.pbData.cast());
            }
        }
        return Err("DPAPI вернула пустой результат".into());
    }
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe {
        std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
        LocalFree(out.pbData.cast());
    }
    Ok(bytes)
}
#[cfg(not(windows))]
fn crypt(_: &[u8], _: bool) -> Result<Vec<u8>, String> {
    Err("Хранилище ключей требует Windows".into())
}

pub fn lease_file(path: &Path) -> Result<std::fs::File, String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    options.open(path).map_err(|error| {
        if error.raw_os_error() == Some(32) {
            return "Ресурс занят другой задачей Giga Harness".into();
        }
        local_error(error)
    })
}

pub fn workspace_lease(path: &str) -> Result<std::fs::File, String> {
    use std::{
        collections::hash_map::DefaultHasher,
        hash::{Hash, Hasher},
    };
    let canonical = std::fs::canonicalize(path).map_err(local_error)?;
    let mut hash = DefaultHasher::new();
    canonical.to_string_lossy().to_lowercase().hash(&mut hash);
    let directory =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Недоступен LOCALAPPDATA")?)
            .join("Giga Harness")
            .join("locks");
    std::fs::create_dir_all(&directory).map_err(local_error)?;
    lease_file(&directory.join(format!("{:016x}.lock", hash.finish())))
}
