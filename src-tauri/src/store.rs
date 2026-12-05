use crate::{
    agent::Mode,
    provider::{
        custom_endpoint, model_capabilities, CustomCapabilities, ModelInfo, Options, Source,
        DEVELOPERS_BASE,
    },
    workspace::Change,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

mod connections;
pub use connections::ConnectionChoice;
mod studio;
pub use studio::StudioKeyProfile;
pub(crate) use studio::{StudioAccess, StudioAttempt, MAX_QUEUE_WAIT};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PermissionProfile {
    ReadOnly,
    #[default]
    Workspace,
    Extended,
    Trusted,
}

pub fn default_max_steps() -> u32 {
    40
}

pub fn default_token_limit() -> u64 {
    200_000
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub source: Source,
    pub model: String,
    pub workspace: String,
    pub theme: String,
    pub scope: String,
    pub options: Options,
    pub permission_profile: PermissionProfile,
    pub extra_dirs: Vec<String>,
    pub instructions: String,
    pub project_memory_enabled: bool,
    pub free_first: bool,
    pub free_only: bool,
    pub custom_base_url: Option<String>,
    pub custom_profile: String,
    pub custom_capabilities: CustomCapabilities,
    #[serde(default = "default_max_steps")]
    pub max_steps: u32,
    #[serde(default = "default_token_limit")]
    pub token_limit: u64,
    pub recent_workspaces: Vec<String>,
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
            permission_profile: PermissionProfile::Workspace,
            extra_dirs: Vec::new(),
            instructions: String::new(),
            project_memory_enabled: true,
            free_first: false,
            free_only: false,
            custom_base_url: None,
            custom_profile: String::new(),
            custom_capabilities: CustomCapabilities::default(),
            max_steps: default_max_steps(),
            token_limit: default_token_limit(),
            recent_workspaces: Vec::new(),
        }
    }
}

impl Settings {
    pub fn validate_generation_cost(&self) -> Result<(), String> {
        if !(self.free_first || self.free_only) || self.source == Source::Mock || self.is_openrouter_free_model(&self.model) {
            return Ok(());
        }
        let policy = if self.free_only { "Free Only" } else { "Free First" };
        Err(format!("{policy}: выберите бесплатный вариант OpenRouter или тестовый провайдер."))
    }

    pub fn is_openrouter_free_model(&self, id: &str) -> bool {
        // OpenRouter reserves the :free suffix for its free variants. Other endpoints can reuse those IDs.
        self.source == Source::Custom
            && self.custom_base_url.as_deref() == Some("https://openrouter.ai/api/v1")
            && id.strip_suffix(":free").and_then(|id| id.split_once('/')).is_some_and(|(publisher, model)| {
                [publisher, model].into_iter().all(|part| {
                    !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                })
            })
    }

    pub fn model_info(&self, id: &str) -> ModelInfo {
        if self.source == Source::Custom && self.custom_base_url.as_deref() == Some(crate::provider::gemini::BASE) {
            if let Some(model) = crate::provider::gemini::model_info(id, false) {
                return model;
            }
        }
        if self.source == Source::Custom && self.model == id {
            self.custom_capabilities.model(id)
        } else {
            model_capabilities(self.source, id, true)
        }
    }

    pub fn provider_identity(&self) -> (Source, String) {
        let binding = match self.source {
            Source::Custom => {
                let mut endpoint = self.custom_base_url.clone().unwrap_or_default();
                if !self.custom_profile.is_empty() {
                    endpoint.push('\n');
                    endpoint.push_str(&self.custom_profile);
                }
                endpoint
            }
            Source::Developers => self.scope.clone(),
            Source::Studio | Source::Mock => String::new(),
        };
        (self.source, binding)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PlanStep {
    pub title: String,
    pub status: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CommandRecord {
    pub command: String,
    pub shell: String,
    pub exit_code: i32,
    pub summary: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_execution_mode: Option<Mode>,
    pub workspace: String,
    #[serde(default)]
    pub managed_workspace: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_parent: Option<String>,
    pub status: String,
    pub answer: String,
    pub tokens: Option<u64>,
    #[serde(default)]
    pub api_requests: u64,
    #[serde(default)]
    pub provider_identity: Option<(Source, String)>,
    #[serde(default)]
    pub estimated_tokens: u64,
    #[serde(default)]
    pub studio_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_skills: Vec<String>,
    #[serde(default)]
    pub(crate) continuation_note: Option<String>,
    pub events: Vec<Event>,
    #[serde(default)]
    pub(crate) context: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) text_protocol_for: Option<(Source, String)>,
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pending_changes: Vec<Change>,
    #[serde(default)]
    pub git_diff: Option<String>,
    #[serde(default)]
    pub plan: Vec<PlanStep>,
    #[serde(default)]
    pub commands_run: Vec<CommandRecord>,
    #[serde(default)]
    pub test_results: Vec<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default)]
    pub steps_used: u32,
    #[serde(default)]
    pub max_steps: u32,
    #[serde(default)]
    pub token_limit: u64,
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub allow_checks: bool,
    #[serde(default)]
    pub allow_commands: bool,
    #[serde(default)]
    pub allow_git_write: bool,
}
impl Run {
    pub fn new(task: String, mode: Mode, workspace: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            task,
            mode,
            auto_execution_mode: None,
            workspace,
            managed_workspace: false,
            chat_parent: None,
            status: "running".into(),
            answer: String::new(),
            tokens: None,
            api_requests: 0,
            provider_identity: None,
            estimated_tokens: 0,
            studio_key_id: None,
            selected_skills: Vec::new(),
            excluded_skills: Vec::new(),
            continuation_note: None,
            events: vec![],
            context: vec![],
            text_protocol_for: None,
            changes: vec![],
            pending_changes: vec![],
            git_diff: None,
            plan: vec![],
            commands_run: vec![],
            test_results: vec![],
            summary: String::new(),
            images: vec![],
            steps_used: 0,
            max_steps: 0,
            token_limit: 0,
            stop_reason: None,
            allow_checks: false,
            allow_commands: false,
            allow_git_write: false,
        }
    }
    pub fn recover_file_change(&mut self, store: &Store) -> Result<bool, String> {
        if self.pending_changes.is_empty() {
            return Ok(false);
        }
        let mut workspace = crate::workspace::Workspace::new(&self.workspace)?;
        let applied = workspace.recover_pending(&self.pending_changes)?;
        let previous_len = self.changes.len();
        let pending = std::mem::take(&mut self.pending_changes);
        self.changes.extend(workspace.changes());
        if let Err(error) = store.save_run(self) {
            self.changes.truncate(previous_len);
            self.pending_changes = pending;
            return Err(error);
        }
        Ok(applied)
    }

    pub fn view(&self) -> serde_json::Value {
        let mut view = self.progress();
        view.as_object_mut()
            .unwrap()
            .extend(serde_json::Map::from_iter([
                ("id".into(), serde_json::json!(self.id)),
                ("task".into(), serde_json::json!(self.task)),
                ("mode".into(), serde_json::json!(self.mode)),
                ("execution_mode".into(), serde_json::json!(self.execution_mode())),
                ("managed_workspace".into(), serde_json::json!(self.managed_workspace)),
                ("chat_parent".into(), serde_json::json!(self.chat_parent)),
                ("status".into(), serde_json::json!(self.status)),
                ("answer".into(), serde_json::json!(self.answer)),
                ("events".into(), serde_json::json!(self.events)),
                ("artifacts".into(), serde_json::json!(self.changes.iter()
                    .filter(|change| change.produced_file())
                    .map(|change| &change.path).collect::<Vec<_>>())),
                (
                    "changed_files".into(),
                    serde_json::json!(self
                        .changes
                        .iter()
                        .chain(&self.pending_changes)
                        .map(|change| &change.path)
                        .collect::<Vec<_>>()),
                ),
                ("plan".into(), serde_json::json!(self.plan)),
                ("commands_run".into(), serde_json::json!(self.commands_run)),
                ("test_results".into(), serde_json::json!(self.test_results)),
                ("summary".into(), serde_json::json!(self.summary)),
                ("allow_checks".into(), serde_json::json!(self.allow_checks)),
                (
                    "allow_commands".into(),
                    serde_json::json!(self.allow_commands),
                ),
                (
                    "allow_git_write".into(),
                    serde_json::json!(self.allow_git_write),
                ),
                (
                    "studio_key_id".into(),
                    serde_json::json!(self.studio_key_id),
                ),
            ]));
        view
    }

    pub fn tokens_used(&self) -> u64 {
        self.tokens
            .unwrap_or(0)
            .saturating_add(self.estimated_tokens)
    }

    pub fn execution_mode(&self) -> Mode {
        match self.mode {
            Mode::Auto if self.auto_execution_mode == Some(Mode::Agent) => Mode::Agent,
            Mode::Auto => Mode::Chat,
            mode => mode,
        }
    }

    pub fn resumable(&self) -> bool {
        matches!(
            self.status.as_str(),
            "interrupted" | "cancelled" | "error" | "paused"
        )
    }

    pub fn progress(&self) -> serde_json::Value {
        serde_json::json!({"tokens":self.tokens, "api_requests":self.api_requests,
            "estimated_tokens":self.estimated_tokens,
            "tokens_used":self.tokens_used(),
            "tokens_remaining":self.token_limit.saturating_sub(self.tokens_used()),
            "steps_used":self.steps_used,
            "max_steps":self.max_steps,
            "steps_remaining":self.max_steps.saturating_sub(self.steps_used),
            "token_limit":self.token_limit,
            "stop_reason":self.stop_reason})
    }
}

#[derive(Clone)]
pub struct Store(PathBuf);

pub struct ManagedWorkspace {
    pub path: String,
    _root: crate::workspace::Workspace,
    _sessions: crate::workspace::Workspace,
    _session: crate::workspace::Workspace,
}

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
             CREATE TABLE IF NOT EXISTS runs (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL, status TEXT NOT NULL, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS project_memory (workspace TEXT PRIMARY KEY, content TEXT NOT NULL, updated_at INTEGER NOT NULL);",
        ).map_err(local_error)?;
        studio::init(&store)?;
        connections::init(&store)?;
        crate::extensions::init_store(&store)?;
        Ok(store)
    }

    pub fn db_path(&self) -> &Path {
        &self.0
    }

    pub fn managed_workspace(&self, id: &str, create: bool) -> Result<ManagedWorkspace, String> {
        use crate::workspace::{paths, Workspace};

        let id = uuid::Uuid::parse_str(id).map_err(|_| "Недопустимый ID задачи")?;
        let root = self.0.parent().ok_or("Отсутствует папка профиля VANTA")?;
        let root_guard = Workspace::new(root.to_str().ok_or("Недопустимый путь профиля")?)?;
        let sessions = root.join("session-workspaces");
        if create && paths::kind(&sessions)?.is_none() {
            match std::fs::create_dir(&sessions) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(local_error(error)),
            }
        }
        let sessions_guard = Workspace::new(sessions.to_str().ok_or("Недопустимый путь сессий")?)?;
        let path = sessions.join(id.to_string());
        if create {
            std::fs::create_dir(&path).map_err(local_error)?;
        }
        let path = path.into_os_string().into_string().map_err(|_| "Недопустимый путь сессии")?;
        let session_guard = Workspace::new(&path)?;
        Ok(ManagedWorkspace { path, _root: root_guard, _sessions: sessions_guard, _session: session_guard })
    }

    pub(crate) fn protect_bytes(&self, input: &[u8]) -> Result<Vec<u8>, String> {
        crypt(input, true)
    }

    pub(crate) fn unprotect_bytes(&self, input: &[u8]) -> Result<Vec<u8>, String> {
        crypt(input, false)
    }

    pub(crate) fn connection(&self) -> Result<Connection, String> {
        let db = Connection::open(&self.0).map_err(local_error)?;
        db.busy_timeout(Duration::from_secs(3))
            .map_err(local_error)?;
        Ok(db)
    }

    pub fn save_run(&self, run: &Run) -> Result<(), String> {
        let value = serde_json::to_string(run).map_err(local_error)?;
        let db = self.connection()?;
        if !run.pending_changes.is_empty() {
            db.pragma_update(None, "synchronous", "FULL")
                .map_err(local_error)?;
        }
        db.execute(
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

    pub fn chat_history(&self, run: &Run, settings: &Settings) -> Result<Vec<Run>, String> {
        let mut next = run.chat_parent.clone();
        let mut history = Vec::new();
        let identity = settings.provider_identity();
        while let Some(id) = next {
            let turn = self.get_run(&id)?;
            if turn.execution_mode() != Mode::Chat || turn.status != "done" {
                return Err("Продолжить можно завершённый чат".into());
            }
            if turn.provider_identity.as_ref() != Some(&identity) || turn.studio_key_id != run.studio_key_id {
                return Err("Для продолжения выберите исходное подключение. С другим подключением начните новый чат".into());
            }
            next = turn.chat_parent.clone();
            history.push(turn);
            if history.len() == 8 {
                break;
            }
        }
        history.reverse();
        Ok(history)
    }

    pub fn recent_views(&self) -> Result<Vec<serde_json::Value>, String> {
        let db = self.connection()?;
        let mut stmt = db
            .prepare("SELECT value FROM runs ORDER BY seq DESC LIMIT 50")
            .map_err(local_error)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(local_error)?;
        rows.map(|row| {
            let run: Run = serde_json::from_str(&row.map_err(local_error)?).map_err(local_error)?;
            Ok(run.view())
        })
        .collect()
    }

    pub fn search_history(&self, query: &str, limit: usize) -> Result<Vec<serde_json::Value>, String> {
        let query = query.trim().to_lowercase();
        if query.is_empty() || query.len() > 512 {
            return Ok(Vec::new());
        }
        let db = self.connection()?;
        let mut stmt = db.prepare(
            "SELECT id, status, json_extract(value, '$.task'), json_extract(value, '$.answer'),
                    json_extract(value, '$.events') FROM runs ORDER BY seq DESC",
        ).map_err(local_error)?;
        let mut rows = stmt.query([]).map_err(local_error)?;
        let mut matches = Vec::new();
        let limit = limit.clamp(1, 250);
        let contains = |text: &str| text.to_lowercase().contains(&query);
        while let Some(row) = rows.next().map_err(local_error)? {
            let task: String = row.get(2).map_err(local_error)?;
            let answer: Option<String> = row.get(3).map_err(local_error)?;
            if contains(&task) || answer.as_deref().is_some_and(contains) || {
                let events: Option<String> = row.get(4).map_err(local_error)?;
                events.and_then(|json| serde_json::from_str::<Vec<Event>>(&json).ok())
                    .is_some_and(|events| events.iter().any(|event| contains(&event.text)))
            } {
                let id: String = row.get(0).map_err(local_error)?;
                let status: String = row.get(1).map_err(local_error)?;
                let title: String = task.lines().next().unwrap_or_default().chars().take(512).collect();
                matches.push(serde_json::json!({ "id": id, "status": status, "task": title }));
                if matches.len() == limit {
                    break;
                }
            }
        }
        Ok(matches)
    }

    pub fn mark_interrupted(&self) -> Result<(), String> {
        let db = self.connection()?;
        db.execute(
            "UPDATE runs SET status='interrupted', value=json_set(value, '$.status', 'interrupted') WHERE status='running' AND json_extract(value, '$.mode') <> 'worker'", [],
        ).map_err(local_error)?;
        let _ = db.execute(
            "UPDATE orchestrator_sessions SET status='interrupted', session_json=json_set(session_json, '$.status', 'interrupted') WHERE status='running'", [],
        );
        let _ = db.execute(
            "UPDATE workflow_runs SET status='interrupted', state_json=json_set(state_json, '$.status', 'interrupted') WHERE status='running'", [],
        );
        Ok(())
    }

    pub fn mark_worker_interrupted(&self) -> Result<(), String> {
        self.connection()?.execute(
            "UPDATE runs SET status='interrupted', value=json_set(value, '$.status', 'interrupted') WHERE status IN ('queued','running') AND json_extract(value, '$.mode') = 'worker'", [],
        ).map_err(local_error)?;
        Ok(())
    }

    pub fn get_memory(&self, workspace: &str) -> Result<String, String> {
        let key = memory_key(workspace);
        if key.is_empty() {
            return Ok(String::new());
        }
        let content: Option<String> = self
            .connection()?
            .query_row(
                "SELECT content FROM project_memory WHERE workspace=?1",
                [key],
                |r| r.get(0),
            )
            .optional()
            .map_err(local_error)?;
        Ok(content.unwrap_or_default())
    }

    pub fn save_memory(&self, workspace: &str, content: &str) -> Result<(), String> {
        let key = memory_key(workspace);
        if key.is_empty() {
            return Err("Выберите рабочую папку для сохранения памяти проекта".into());
        }
        if content.len() > 32_000 {
            return Err("Память проекта не должна превышать 32 000 байт".into());
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        self.connection()?.execute(
            "INSERT INTO project_memory (workspace, content, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(workspace) DO UPDATE SET content=excluded.content, updated_at=excluded.updated_at",
            params![key, content, now],
        ).map_err(local_error)?;
        Ok(())
    }

    pub fn delete_project_memory(&self, workspace: &str) -> Result<(), String> {
        let key = memory_key(workspace);
        if key.is_empty() {
            return Err("Выберите проект".into());
        }
        self.connection()?.execute("DELETE FROM project_memory WHERE workspace=?1", [key]).map_err(local_error)?;
        Ok(())
    }
}

fn memory_key(workspace: &str) -> String {
    let trimmed = workspace.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let resolved = std::fs::canonicalize(trimmed)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| trimmed.to_owned());
    if cfg!(windows) {
        resolved.to_lowercase()
    } else {
        resolved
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_search_finds_saved_answers_outside_the_recent_window() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path().join("db.sqlite3")).unwrap();
        let mut old = Run::new("Старый диалог".into(), Mode::Chat, String::new());
        old.answer = "Ответ содержит Жёлтый отчёт".into();
        store.save_run(&old).unwrap();
        for index in 0..50 {
            let recent = Run::new(format!("Задача {index}"), Mode::Chat, String::new());
            store.save_run(&recent).unwrap();
        }
        let matches = store.search_history("жЁЛТЫЙ", 50).unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["id"], old.id);
        assert_eq!(matches[0]["task"], old.task);
        assert!(matches[0].get("answer").is_none());
    }

    #[test]
    fn free_only_requires_a_verified_free_generation_route() {
        let legacy = serde_json::from_str::<Settings>(r#"{"free_first":true}"#).unwrap();
        assert!(legacy.validate_generation_cost().is_err());
        let ordinary = serde_json::from_str::<Settings>("{}").unwrap();
        assert!(ordinary.validate_generation_cost().is_ok());

        let mut settings = serde_json::from_str::<Settings>(
            r#"{"free_only":true,"source":"custom","model":"author/model:free","custom_base_url":"https://example.com/v1"}"#,
        ).unwrap();
        assert!(settings.validate_generation_cost().is_err());
        settings.custom_base_url = Some("https://openrouter.ai/api/v1".into());
        assert!(settings.validate_generation_cost().is_ok());
        settings.model = "author/model".into();
        assert!(settings.validate_generation_cost().is_err());
        settings.source = Source::Mock;
        assert!(settings.validate_generation_cost().is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn catalog_connections_keep_distinct_credentials_and_reject_invalid_activation() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("db.sqlite3");
        let store = Store::open(&db_path).unwrap();
        let profile = |endpoint: &str| Settings {
            source: Source::Custom,
            model: "fixture-model".into(),
            custom_base_url: Some(endpoint.into()),
            ..Settings::default()
        };
        let local = profile("http://127.0.0.1:1234/v1");
        let remote = profile("https://first.example/v1");
        let unrelated = profile("https://second.example/v1");
        let models = ["fixture-model".into()];
        store.save_connection(&local, &models, Some("")).unwrap();
        store.save_connection(&remote, &models, Some("fixture-remote-key")).unwrap();
        assert_eq!(store.redaction_keys().unwrap(), ["fixture-remote-key"]);
        assert!(store.validate_custom_key(&unrelated, "fixture-remote-key").is_err());
        let invalid = Settings { model: "unknown-model".into(), ..local.clone() };
        assert!(store.activate_saved_connection(&invalid, true).is_err());
        assert_eq!(store.settings().unwrap().0.custom_base_url, remote.custom_base_url);
        assert!(store.connection_key(&unrelated).is_err());
        store.activate_saved_connection(&local, true).unwrap();
        assert_eq!(store.key().unwrap().as_deref(), Some(""));
        assert_eq!(store.connection_choices().unwrap().len(), 2);
        let db_bytes = std::fs::read(&db_path).unwrap();
        assert!(!db_bytes.windows("fixture-remote-key".len()).any(|bytes| bytes == b"fixture-remote-key"));
    }

    #[cfg(windows)]
    #[test]
    fn provider_keys_survive_switching_and_settings_cannot_rebind_them() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("db.sqlite3");
        let store = Store::open(&db_path).unwrap();
        let models = [String::from("fixture-model")];
        let developers = Settings {
            source: Source::Developers,
            model: models[0].clone(),
            ..Settings::default()
        };
        let custom = Settings {
            source: Source::Custom,
            model: models[0].clone(),
            custom_base_url: Some("https://first.example/v1".into()),
            ..Settings::default()
        };
        store
            .save_connection(&developers, &models, Some("fixture-developers"))
            .unwrap();
        store
            .save_connection(&custom, &models, Some("fixture-custom"))
            .unwrap();
        let mut edited = custom.clone();
        edited.custom_base_url = Some("https://second.example/v1".into());
        edited.theme = "fixture-theme".into();
        store.save_settings(&edited).unwrap();

        let reopened = Store::open(db_path).unwrap();
        let (saved, _, connected) = reopened.settings().unwrap();
        assert_eq!(saved.custom_base_url, custom.custom_base_url);
        assert_eq!(saved.theme, edited.theme);
        assert!(connected);
        assert!(reopened.configured_provider(&edited, None).is_err());
        assert_eq!(reopened.key().unwrap().as_deref(), Some("fixture-custom"));
        assert!(reopened
            .redaction_keys()
            .unwrap()
            .contains(&"fixture-developers".into()));

        reopened
            .save_connection(&developers, &models, None)
            .unwrap();
        assert_eq!(
            reopened.key().unwrap().as_deref(),
            Some("fixture-developers")
        );
        reopened.save_connection(&custom, &models, None).unwrap();
        assert_eq!(reopened.key().unwrap().as_deref(), Some("fixture-custom"));
    }

    #[cfg(windows)]
    #[test]
    fn legacy_custom_key_requires_reconnect_after_opening() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("db.sqlite3");
        let store = Store::open(&db_path).unwrap();
        let settings = Settings {
            source: Source::Custom,
            model: "fixture-model".into(),
            custom_base_url: Some("https://legacy.example/v1".into()),
            ..Settings::default()
        };
        store
            .connection()
            .unwrap()
            .execute(
                "INSERT INTO prefs VALUES (1,?1,?2,?3)",
                params![
                    serde_json::to_string(&settings).unwrap(),
                    "[\"fixture-model\"]",
                    crypt(b"fixture-unverified", true).unwrap()
                ],
            )
            .unwrap();

        let reopened = Store::open(db_path).unwrap();
        let (saved, _, connected) = reopened.settings().unwrap();
        assert_eq!(saved.model, settings.model);
        assert!(!connected);
        assert!(reopened.configured_provider(&saved, None).is_err());
    }

    #[test]
    fn settings_deserialize_legacy_json_with_new_defaults() {
        let legacy = r#"{"source":"studio","model":"GigaChat-4-708B-A41B","workspace":"C:\\Work","theme":"Obsidian","scope":"GIGACHAT_API_PERS","options":{"streaming":true}}"#;
        let parsed: Settings = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.permission_profile, PermissionProfile::Workspace);
        assert_eq!(parsed.max_steps, 40);
        assert_eq!(parsed.token_limit, 200_000);
        assert!(parsed.extra_dirs.is_empty());
        assert!(parsed.instructions.is_empty());
        assert!(parsed.custom_base_url.is_none());
    }

    #[test]
    fn run_deserializes_legacy_json_with_limit_defaults() {
        let legacy = r#"{"id":"r1","task":"fix","mode":"agent","workspace":"C:\\Work","status":"error","answer":"","tokens":1200,"events":[]}"#;
        let parsed: Run = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.steps_used, 0);
        assert_eq!(parsed.max_steps, 0);
        assert_eq!(parsed.token_limit, 0);
        assert!(parsed.stop_reason.is_none());
        let view = parsed.view();
        assert_eq!(view["steps_used"], 0);
        assert_eq!(view["steps_remaining"], 0);
    }

    #[test]
    fn managed_workspaces_are_distinct_and_can_be_reopened_by_run_id() {
        let fixture = tempfile::tempdir().unwrap();
        let store = Store::open(fixture.path().join("db.sqlite3")).unwrap();
        let first = uuid::Uuid::new_v4().to_string();
        let second = uuid::Uuid::new_v4().to_string();
        let a = store.managed_workspace(&first, true).unwrap();
        let b = store.managed_workspace(&second, true).unwrap();
        std::fs::write(Path::new(&a.path).join("artifact.txt"), b"fixture").unwrap();
        assert!(!Path::new(&b.path).join("artifact.txt").exists());
        assert_eq!(store.managed_workspace(&first, false).unwrap().path, a.path);
        assert!(store.managed_workspace(&first, true).is_err());
        assert!(store.managed_workspace("../other-project", true).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn named_profiles_keep_separate_keys_and_chat_history_at_the_same_endpoint() {
        let fixture = tempfile::tempdir().unwrap();
        let store = Store::open(fixture.path().join("db.sqlite3")).unwrap();
        let mut settings = Settings {
            source: Source::Custom,
            model: "fixture-model".into(),
            custom_base_url: Some("https://models.example/v1".into()),
            custom_profile: "Main".into(),
            ..Settings::default()
        };
        let models = [settings.model.clone()];
        store.save_connection(&settings, &models, Some("fixture-main")).unwrap();
        let mut turn = Run::new("First turn".into(), Mode::Chat, String::new());
        turn.provider_identity = Some(settings.provider_identity());
        turn.status = "done".into();
        store.save_run(&turn).unwrap();
        let mut next = Run::new("Follow-up".into(), Mode::Chat, String::new());
        next.chat_parent = Some(turn.id.clone());
        assert_eq!(store.chat_history(&next, &settings).unwrap()[0].id, turn.id);

        settings.custom_profile = "Reserve".into();
        store.save_connection(&settings, &models, Some("fixture-reserve")).unwrap();
        assert!(store.chat_history(&next, &settings).is_err());
        assert_eq!(store.connection_key(&settings).unwrap().as_deref(), Some("fixture-reserve"));
        settings.custom_profile = "Main".into();
        store.activate_saved_connection(&settings, true).unwrap();
        assert_eq!(store.key().unwrap().as_deref(), Some("fixture-main"));
    }

    #[test]
    fn project_memory_persists_per_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("db.sqlite3")).unwrap();
        assert_eq!(store.get_memory("C:\\RepoA").unwrap(), "");
        store
            .save_memory("C:\\RepoA", "Uses cargo nextest")
            .unwrap();
        store.save_memory("C:\\RepoB", "Python unittest").unwrap();
        assert_eq!(store.get_memory("C:\\RepoA").unwrap(), "Uses cargo nextest");
        assert_eq!(store.get_memory("C:\\RepoB").unwrap(), "Python unittest");
        store.delete_project_memory("C:\\RepoA").unwrap();
        assert_eq!(store.get_memory("C:\\RepoA").unwrap(), "");
        assert_eq!(store.get_memory("C:\\RepoB").unwrap(), "Python unittest");
    }
}
