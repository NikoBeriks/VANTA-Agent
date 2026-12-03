use crate::store::{PermissionProfile, Store};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

pub const PLUGIN_PROTOCOL_VERSION: u32 = 1;
const DEFAULT_TIMEOUT_MS: u64 = 10_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const DEFAULT_MAX_MEMORY_MB: u64 = 128;
const MAX_MEMORY_MB_CAP: u64 = 1024;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_CONSECUTIVE_CRASHES: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim().trim_start_matches('v');
        let core = trimmed.split(['-', '+']).next().unwrap_or("");
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() != 3 {
            return Err(format!("Некорректная SemVer версия: {raw}"));
        }
        let major = parts[0]
            .parse::<u64>()
            .map_err(|_| format!("Некорректный major в версии: {raw}"))?;
        let minor = parts[1]
            .parse::<u64>()
            .map_err(|_| format!("Некорректный minor в версии: {raw}"))?;
        let patch = parts[2]
            .parse::<u64>()
            .map_err(|_| format!("Некорректный patch в версии: {raw}"))?;
        Ok(Self {
            major,
            minor,
            patch,
        })
    }

    pub fn satisfies(&self, constraint: &str) -> Result<bool, String> {
        let c = constraint.trim();
        if c.is_empty() || c == "*" {
            return Ok(true);
        }
        if let Some(rest) = c.strip_prefix("^") {
            let req = Self::parse(rest)?;
            if req.major > 0 {
                return Ok(self.major == req.major && *self >= req);
            }
            if req.minor > 0 {
                return Ok(self.major == 0 && self.minor == req.minor && *self >= req);
            }
            return Ok(self.major == 0 && self.minor == 0 && self.patch == req.patch);
        }
        if let Some(rest) = c.strip_prefix(">=") {
            let req = Self::parse(rest)?;
            return Ok(*self >= req);
        }
        if let Some(rest) = c.strip_prefix('=') {
            let req = Self::parse(rest)?;
            return Ok(*self == req);
        }
        let req = Self::parse(c)?;
        Ok(*self == req)
    }
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginDependency {
    pub id: String,
    pub version_req: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginEntryPoint {
    /// Declarative in-process plugin (hooks, workflows, templates, static tools).
    Declarative,
    /// Isolated external stdio JSON-RPC/line process; requires explicit operator approval.
    StdioProcess {
        executable: String,
        #[serde(default)]
        args: Vec<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginToolDef {
    pub name: String,
    pub description: String,
    #[serde(default = "default_tool_schema")]
    pub parameters_schema: Value,
    #[serde(default = "default_true")]
    pub requires_approval: bool,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub static_response: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginRuntimePermissions {
    #[serde(default)]
    pub profile: PermissionProfile,
    #[serde(default)]
    pub allow_network: bool,
    #[serde(default)]
    pub allow_fs_read: bool,
    #[serde(default)]
    pub allow_fs_write: bool,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
}

impl Default for PluginRuntimePermissions {
    fn default() -> Self {
        Self {
            profile: PermissionProfile::ReadOnly,
            allow_network: false,
            allow_fs_read: false,
            allow_fs_write: false,
            allowed_tools: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginResourceLimits {
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_max_memory_mb")]
    pub max_memory_mb: u64,
    #[serde(default = "default_output_bytes")]
    pub max_output_bytes: usize,
}

impl Default for PluginResourceLimits {
    fn default() -> Self {
        Self {
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_memory_mb: DEFAULT_MAX_MEMORY_MB,
            max_output_bytes: MAX_OUTPUT_BYTES,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginRuntimeManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<PluginDependency>,
    #[serde(default)]
    pub entry_point: Option<PluginEntryPoint>,
    #[serde(default)]
    pub tools: Vec<PluginToolDef>,
    #[serde(default)]
    pub permissions: PluginRuntimePermissions,
    #[serde(default)]
    pub limits: PluginResourceLimits,
    #[serde(default = "default_true")]
    pub lazy_activation: bool,
    #[serde(default = "default_true")]
    pub sandbox_enforced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginLifecycleState {
    Installed,
    Dormant,
    Active,
    Disabled,
    Crashed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginRecord {
    pub manifest: PluginRuntimeManifest,
    pub state: PluginLifecycleState,
    pub operator_approved: bool,
    pub crash_count: u32,
    pub last_error: Option<String>,
    pub installed_at: i64,
    pub updated_at: i64,
    pub activated_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RegisteredPluginTool {
    pub full_name: String,
    pub plugin_id: String,
    pub tool_name: String,
    pub description: String,
    pub parameters_schema: Value,
    pub requires_approval: bool,
    pub effective_profile: PermissionProfile,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginLogEntry {
    pub id: i64,
    pub plugin_id: String,
    pub level: String,
    pub message: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginToolOutput {
    pub plugin_id: String,
    pub tool_name: String,
    pub ok: bool,
    pub output: Value,
    pub duration_ms: u64,
}

fn default_true() -> bool {
    true
}
fn default_protocol_version() -> u32 {
    PLUGIN_PROTOCOL_VERSION
}
fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}
fn default_max_memory_mb() -> u64 {
    DEFAULT_MAX_MEMORY_MB
}
fn default_output_bytes() -> usize {
    MAX_OUTPUT_BYTES
}
fn default_tool_schema() -> Value {
    json!({ "type": "object", "properties": {} })
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn min_profile(a: PermissionProfile, b: PermissionProfile) -> PermissionProfile {
    let rank = |p: PermissionProfile| match p {
        PermissionProfile::ReadOnly => 0,
        PermissionProfile::Workspace => 1,
        PermissionProfile::Extended => 2,
        PermissionProfile::Trusted => 3,
    };
    if rank(a) <= rank(b) {
        a
    } else {
        b
    }
}

pub fn init_tables(store: &Store) -> Result<(), String> {
    store
        .connection()?
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS plugins_runtime (
                id TEXT PRIMARY KEY,
                version TEXT NOT NULL,
                manifest_json TEXT NOT NULL,
                state TEXT NOT NULL,
                operator_approved INTEGER NOT NULL DEFAULT 0,
                crash_count INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                installed_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                activated_at INTEGER
            );
            CREATE TABLE IF NOT EXISTS plugin_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                plugin_id TEXT NOT NULL,
                level TEXT NOT NULL,
                message TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );",
        )
        .map_err(|e| format!("Инициализация таблиц Plugin Runtime: {e}"))
}

pub fn validate_manifest(m: &PluginRuntimeManifest) -> Result<(), String> {
    if !valid_id(&m.id) {
        return Err("Некорректный ID плагина".into());
    }
    if m.name.trim().is_empty() || m.name.len() > 120 {
        return Err("Некорректное имя плагина".into());
    }
    SemVer::parse(&m.version)?;
    if m.protocol_version != PLUGIN_PROTOCOL_VERSION {
        return Err(format!(
            "Неподдерживаемая версия протокола плагина: {} (ожидается {})",
            m.protocol_version, PLUGIN_PROTOCOL_VERSION
        ));
    }
    if !m.sandbox_enforced {
        return Err("Плагин обязан работать в песочнице (sandbox_enforced = true)".into());
    }
    if m.limits.timeout_ms == 0 || m.limits.timeout_ms > MAX_TIMEOUT_MS {
        return Err(format!(
            "Тайм-аут плагина должен быть в диапазоне 1..={MAX_TIMEOUT_MS} мс"
        ));
    }
    if m.limits.max_memory_mb == 0 || m.limits.max_memory_mb > MAX_MEMORY_MB_CAP {
        return Err(format!(
            "Лимит памяти плагина должен быть в диапазоне 1..={MAX_MEMORY_MB_CAP} МБ"
        ));
    }
    if let Some(PluginEntryPoint::StdioProcess { executable, .. }) = &m.entry_point {
        let trimmed = executable.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.is_empty() {
            return Err("Путь к исполняемому файлу плагина пуст".into());
        }
        if lower.ends_with(".dll") {
            return Err("Загрузка произвольных DLL запрещена политикой безопасности".into());
        }
        if trimmed.contains("..") || lower.ends_with(".bat") || lower.ends_with(".cmd") || lower.ends_with(".ps1") {
            return Err("Исполняемый файл плагина не должен содержать '..' или оболочку сценариев".into());
        }
    }
    let mut seen_tools = BTreeSet::new();
    for t in &m.tools {
        if !valid_id(&t.name) {
            return Err(format!("Некорректное имя инструмента плагина: {}", t.name));
        }
        if !seen_tools.insert(t.name.as_str()) {
            return Err(format!("Дублирующийся инструмент плагина: {}", t.name));
        }
        if t.timeout_ms == 0 || t.timeout_ms > MAX_TIMEOUT_MS {
            return Err(format!("Некорректный тайм-аут инструмента {}", t.name));
        }
    }
    Ok(())
}

fn state_to_str(s: PluginLifecycleState) -> &'static str {
    match s {
        PluginLifecycleState::Installed => "installed",
        PluginLifecycleState::Dormant => "dormant",
        PluginLifecycleState::Active => "active",
        PluginLifecycleState::Disabled => "disabled",
        PluginLifecycleState::Crashed => "crashed",
    }
}

fn str_to_state(s: &str) -> PluginLifecycleState {
    match s {
        "installed" => PluginLifecycleState::Installed,
        "dormant" => PluginLifecycleState::Dormant,
        "active" => PluginLifecycleState::Active,
        "disabled" => PluginLifecycleState::Disabled,
        "crashed" => PluginLifecycleState::Crashed,
        _ => PluginLifecycleState::Disabled,
    }
}

pub fn log_plugin(store: &Store, plugin_id: &str, level: &str, message: &str) {
    if let Ok(db) = store.connection() {
        let _ = db.execute(
            "INSERT INTO plugin_logs (plugin_id, level, message, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![plugin_id, level, message, now_epoch()],
        );
    }
}

pub fn list_plugin_logs(store: &Store, plugin_id: Option<&str>, limit: usize) -> Result<Vec<PluginLogEntry>, String> {
    let db = store.connection()?;
    let cap = i64::try_from(limit.clamp(1, 500)).unwrap_or(100);
    let mut out = Vec::new();
    if let Some(pid) = plugin_id {
        let mut stmt = db
            .prepare("SELECT id, plugin_id, level, message, created_at FROM plugin_logs WHERE plugin_id=?1 ORDER BY id DESC LIMIT ?2")
            .map_err(|e| format!("Ошибка чтения журнала плагинов: {e}"))?;
        let rows = stmt
            .query_map(params![pid, cap], |r| {
                Ok(PluginLogEntry {
                    id: r.get(0)?,
                    plugin_id: r.get(1)?,
                    level: r.get(2)?,
                    message: r.get(3)?,
                    created_at: r.get(4)?,
                })
            })
            .map_err(|e| format!("Ошибка запроса журнала плагинов: {e}"))?;
        for row in rows.flatten() {
            out.push(row);
        }
    } else {
        let mut stmt = db
            .prepare("SELECT id, plugin_id, level, message, created_at FROM plugin_logs ORDER BY id DESC LIMIT ?1")
            .map_err(|e| format!("Ошибка чтения журнала плагинов: {e}"))?;
        let rows = stmt
            .query_map(params![cap], |r| {
                Ok(PluginLogEntry {
                    id: r.get(0)?,
                    plugin_id: r.get(1)?,
                    level: r.get(2)?,
                    message: r.get(3)?,
                    created_at: r.get(4)?,
                })
            })
            .map_err(|e| format!("Ошибка запроса журнала плагинов: {e}"))?;
        for row in rows.flatten() {
            out.push(row);
        }
    }
    Ok(out)
}

#[derive(Clone)]
pub struct PluginRuntime {
    store: Store,
    active_calls: Arc<Mutex<HashMap<String, u32>>>,
}

impl PluginRuntime {
    pub fn new(store: Store) -> Result<Self, String> {
        init_tables(&store)?;
        Ok(Self {
            store,
            active_calls: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn install(&self, manifest: PluginRuntimeManifest, operator_approved: bool) -> Result<PluginRecord, String> {
        validate_manifest(&manifest)?;
        let now = now_epoch();
        let initial_state = if manifest.lazy_activation {
            PluginLifecycleState::Dormant
        } else {
            PluginLifecycleState::Installed
        };
        let requires_exec_approval = matches!(
            manifest.entry_point,
            Some(PluginEntryPoint::StdioProcess { .. })
        );
        let approved = if requires_exec_approval {
            operator_approved
        } else {
            true
        };

        let existing = self.get(&manifest.id)?;
        let installed_at = existing.as_ref().map(|r| r.installed_at).unwrap_or(now);

        let json = serde_json::to_string(&manifest).map_err(|e| e.to_string())?;
        self.store
            .connection()?
            .execute(
                "INSERT OR REPLACE INTO plugins_runtime
                 (id, version, manifest_json, state, operator_approved, crash_count, last_error, installed_at, updated_at, activated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, NULL, ?6, ?7, NULL)",
                params![
                    manifest.id,
                    manifest.version,
                    json,
                    state_to_str(initial_state),
                    if approved { 1 } else { 0 },
                    installed_at,
                    now
                ],
            )
            .map_err(|e| format!("Ошибка установки плагина: {e}"))?;

        log_plugin(
            &self.store,
            &manifest.id,
            "info",
            &format!("Плагин {} v{} установлен (state={:?})", manifest.id, manifest.version, initial_state),
        );
        self.get(&manifest.id)?
            .ok_or_else(|| "Плагин не найден после установки".into())
    }

    pub fn update(&self, manifest: PluginRuntimeManifest, operator_approved: bool) -> Result<PluginRecord, String> {
        let current = self
            .get(&manifest.id)?
            .ok_or_else(|| format!("Плагин {} не установлен", manifest.id))?;
        validate_manifest(&manifest)?;
        let old_ver = SemVer::parse(&current.manifest.version)?;
        let new_ver = SemVer::parse(&manifest.version)?;
        if new_ver < old_ver {
            return Err(format!(
                "Понижение версии запрещено ({new_ver} < {old_ver}); используйте удаление и повторную установку"
            ));
        }

        // Revoke previous approval if permissions escalated or executable changed
        let escalated = manifest.permissions.allow_network && !current.manifest.permissions.allow_network
            || manifest.permissions.allow_fs_write && !current.manifest.permissions.allow_fs_write
            || manifest.entry_point != current.manifest.entry_point;

        let approved = if matches!(manifest.entry_point, Some(PluginEntryPoint::StdioProcess { .. })) {
            if escalated {
                operator_approved
            } else {
                current.operator_approved || operator_approved
            }
        } else {
            true
        };

        let now = now_epoch();
        let next_state = if current.state == PluginLifecycleState::Disabled {
            PluginLifecycleState::Disabled
        } else if manifest.lazy_activation {
            PluginLifecycleState::Dormant
        } else {
            PluginLifecycleState::Installed
        };
        let json = serde_json::to_string(&manifest).map_err(|e| e.to_string())?;
        self.store
            .connection()?
            .execute(
                "UPDATE plugins_runtime
                 SET version=?2, manifest_json=?3, state=?4, operator_approved=?5, crash_count=0, last_error=NULL, updated_at=?6
                 WHERE id=?1",
                params![
                    manifest.id,
                    manifest.version,
                    json,
                    state_to_str(next_state),
                    if approved { 1 } else { 0 },
                    now
                ],
            )
            .map_err(|e| format!("Ошибка обновления плагина: {e}"))?;

        log_plugin(
            &self.store,
            &manifest.id,
            "info",
            &format!("Плагин обновлён до v{}", manifest.version),
        );
        self.get(&manifest.id)?
            .ok_or_else(|| "Плагин не найден после обновления".into())
    }

    pub fn set_approval(&self, plugin_id: &str, approved: bool) -> Result<(), String> {
        let updated = self
            .store
            .connection()?
            .execute(
                "UPDATE plugins_runtime SET operator_approved=?2, updated_at=?3 WHERE id=?1",
                params![plugin_id, if approved { 1 } else { 0 }, now_epoch()],
            )
            .map_err(|e| format!("Ошибка изменения разрешения плагина: {e}"))?;
        if updated == 0 {
            return Err(format!("Плагин {plugin_id} не найден"));
        }
        log_plugin(
            &self.store,
            plugin_id,
            "info",
            if approved { "Оператор разрешил запуск плагина" } else { "Разрешение на запуск отозвано" },
        );
        Ok(())
    }

    pub fn get(&self, plugin_id: &str) -> Result<Option<PluginRecord>, String> {
        let db = self.store.connection()?;
        let row = db
            .query_row(
                "SELECT manifest_json, state, operator_approved, crash_count, last_error, installed_at, updated_at, activated_at
                 FROM plugins_runtime WHERE id=?1",
                params![plugin_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, u32>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, Option<i64>>(7)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| format!("Ошибка чтения плагина: {e}"))?;

        let Some((manifest_json, state, approved, crash_count, last_error, installed_at, updated_at, activated_at)) = row else {
            return Ok(None);
        };
        let manifest: PluginRuntimeManifest = serde_json::from_str(&manifest_json)
            .map_err(|e| format!("Повреждённый манифест плагина {plugin_id}: {e}"))?;
        Ok(Some(PluginRecord {
            manifest,
            state: str_to_state(&state),
            operator_approved: approved != 0,
            crash_count,
            last_error,
            installed_at,
            updated_at,
            activated_at,
        }))
    }

    pub fn list(&self) -> Result<Vec<PluginRecord>, String> {
        let db = self.store.connection()?;
        let mut stmt = db
            .prepare(
                "SELECT manifest_json, state, operator_approved, crash_count, last_error, installed_at, updated_at, activated_at
                 FROM plugins_runtime ORDER BY id ASC",
            )
            .map_err(|e| format!("Ошибка списка плагинов: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, u32>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                ))
            })
            .map_err(|e| format!("Ошибка запроса плагинов: {e}"))?;

        let mut out = Vec::new();
        for row in rows.flatten() {
            if let Ok(manifest) = serde_json::from_str::<PluginRuntimeManifest>(&row.0) {
                out.push(PluginRecord {
                    manifest,
                    state: str_to_state(&row.1),
                    operator_approved: row.2 != 0,
                    crash_count: row.3,
                    last_error: row.4,
                    installed_at: row.5,
                    updated_at: row.6,
                    activated_at: row.7,
                });
            }
        }
        Ok(out)
    }

    pub fn resolve_dependencies(&self, plugin_id: &str) -> Result<Vec<String>, String> {
        let all: BTreeMap<String, PluginRecord> = self
            .list()?
            .into_iter()
            .map(|r| (r.manifest.id.clone(), r))
            .collect();
        let mut visiting = BTreeSet::new();
        let mut visited = BTreeSet::new();
        let mut order = Vec::new();
        Self::dfs_deps(plugin_id, &all, &mut visiting, &mut visited, &mut order)?;
        Ok(order)
    }

    fn dfs_deps(
        id: &str,
        all: &BTreeMap<String, PluginRecord>,
        visiting: &mut BTreeSet<String>,
        visited: &mut BTreeSet<String>,
        order: &mut Vec<String>,
    ) -> Result<(), String> {
        if visited.contains(id) {
            return Ok(());
        }
        if !visiting.insert(id.to_string()) {
            return Err(format!("Обнаружена циклическая зависимость плагина: {id}"));
        }
        let rec = all
            .get(id)
            .ok_or_else(|| format!("Зависимость не найдена: плагин {id}"))?;
        if rec.state == PluginLifecycleState::Disabled {
            return Err(format!("Зависимый плагин {id} отключён"));
        }
        for dep in &rec.manifest.dependencies {
            let dep_rec = all
                .get(&dep.id)
                .ok_or_else(|| format!("Отсутствует зависимость {} для плагина {}", dep.id, id))?;
            let dep_ver = SemVer::parse(&dep_rec.manifest.version)?;
            if !dep_ver.satisfies(&dep.version_req)? {
                return Err(format!(
                    "Несовместимая версия зависимости {}: установлена {}, требуется {}",
                    dep.id, dep_ver, dep.version_req
                ));
            }
            Self::dfs_deps(&dep.id, all, visiting, visited, order)?;
        }
        visiting.remove(id);
        visited.insert(id.to_string());
        order.push(id.to_string());
        Ok(())
    }

    /// Lazy activation: activates dependencies and transitions plugin to Active.
    pub fn activate(&self, plugin_id: &str) -> Result<PluginRecord, String> {
        let order = self.resolve_dependencies(plugin_id)?;
        let now = now_epoch();
        for dep_id in order {
            let rec = self
                .get(&dep_id)?
                .ok_or_else(|| format!("Плагин {dep_id} не найден"))?;
            if rec.state == PluginLifecycleState::Disabled {
                return Err(format!("Плагин {dep_id} отключён"));
            }
            if rec.state == PluginLifecycleState::Crashed {
                return Err(format!("Плагин {dep_id} находится в состоянии сбоя; требуется сброс или обновление"));
            }
            if matches!(
                rec.manifest.entry_point,
                Some(PluginEntryPoint::StdioProcess { .. })
            ) && !rec.operator_approved
            {
                return Err(format!(
                    "Плагин {dep_id} требует явного разрешения оператора перед активацией"
                ));
            }
            if rec.state != PluginLifecycleState::Active {
                self.store
                    .connection()?
                    .execute(
                        "UPDATE plugins_runtime SET state='active', activated_at=?2, updated_at=?2 WHERE id=?1",
                        params![dep_id, now],
                    )
                    .map_err(|e| format!("Ошибка активации плагина {dep_id}: {e}"))?;
                log_plugin(&self.store, &dep_id, "info", "Плагин активирован");
            }
        }
        self.get(plugin_id)?
            .ok_or_else(|| format!("Плагин {plugin_id} не найден"))
    }

    pub fn safe_disable(&self, plugin_id: &str) -> Result<(), String> {
        let active = self
            .active_calls
            .lock()
            .map(|m| m.get(plugin_id).copied().unwrap_or(0))
            .unwrap_or(0);
        if active > 0 {
            return Err(format!(
                "Нельзя безопасно отключить плагин {plugin_id}: выполняется {active} активных вызовов"
            ));
        }
        let updated = self
            .store
            .connection()?
            .execute(
                "UPDATE plugins_runtime SET state='disabled', updated_at=?2 WHERE id=?1",
                params![plugin_id, now_epoch()],
            )
            .map_err(|e| format!("Ошибка отключения плагина: {e}"))?;
        if updated == 0 {
            return Err(format!("Плагин {plugin_id} не найден"));
        }
        log_plugin(&self.store, plugin_id, "info", "Плагин безопасно отключён");
        Ok(())
    }

    pub fn uninstall(&self, plugin_id: &str) -> Result<(), String> {
        let active = self
            .active_calls
            .lock()
            .map(|m| m.get(plugin_id).copied().unwrap_or(0))
            .unwrap_or(0);
        if active > 0 {
            return Err(format!("Нельзя удалить плагин {plugin_id} во время выполнения"));
        }
        let db = self.store.connection()?;
        db.execute("DELETE FROM plugins_runtime WHERE id=?1", params![plugin_id])
            .map_err(|e| format!("Ошибка удаления плагина: {e}"))?;
        db.execute("DELETE FROM plugin_logs WHERE plugin_id=?1", params![plugin_id])
            .map_err(|e| format!("Ошибка очистки журнала плагина: {e}"))?;
        Ok(())
    }

    pub fn registered_tools(&self, task_profile: PermissionProfile) -> Result<Vec<RegisteredPluginTool>, String> {
        self.tools_for_execution(task_profile, true)
    }

    pub(crate) fn tools_for_execution(
        &self,
        task_profile: PermissionProfile,
        allow_process: bool,
    ) -> Result<Vec<RegisteredPluginTool>, String> {
        let mut out = Vec::new();
        for rec in self.list()? {
            if matches!(
                rec.state,
                PluginLifecycleState::Disabled | PluginLifecycleState::Crashed
            ) {
                continue;
            }
            let process = matches!(rec.manifest.entry_point, Some(PluginEntryPoint::StdioProcess { .. }));
            let permissions = &rec.manifest.permissions;
            let effective_profile = min_profile(permissions.profile, task_profile);
            if (process && (!allow_process || !rec.operator_approved || task_profile == PermissionProfile::ReadOnly))
                || (effective_profile == PermissionProfile::ReadOnly
                    && (permissions.allow_fs_write || permissions.allow_network))
            {
                continue;
            }
            for tool in &rec.manifest.tools {
                if !permissions.allowed_tools.is_empty() && !permissions.allowed_tools.contains(&tool.name) {
                    continue;
                }
                out.push(RegisteredPluginTool {
                    full_name: format!("plugin.{}.{}", rec.manifest.id, tool.name),
                    plugin_id: rec.manifest.id.clone(),
                    tool_name: tool.name.clone(),
                    description: tool.description.clone(),
                    parameters_schema: tool.parameters_schema.clone(),
                    requires_approval: process || tool.requires_approval,
                    effective_profile,
                });
            }
        }
        Ok(out)
    }

    pub async fn invoke_tool(
        &self,
        plugin_id: &str,
        tool_name: &str,
        args: Value,
        task_profile: PermissionProfile,
        workspace: Option<PathBuf>,
    ) -> Result<PluginToolOutput, String> {
        self.invoke_agent_tool(plugin_id, tool_name, args, task_profile, workspace, true, None).await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn invoke_agent_tool(
        &self,
        plugin_id: &str,
        tool_name: &str,
        args: Value,
        task_profile: PermissionProfile,
        workspace: Option<PathBuf>,
        allow_process: bool,
        cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<PluginToolOutput, String> {
        let rec = self.activate(plugin_id)?;
        if matches!(rec.manifest.entry_point, Some(PluginEntryPoint::StdioProcess { .. }))
            && (!allow_process || task_profile == PermissionProfile::ReadOnly)
        {
            return Err("Внешние процессы плагинов недоступны для этой задачи".into());
        }
        let effective_profile = min_profile(rec.manifest.permissions.profile, task_profile);
        if effective_profile == PermissionProfile::ReadOnly
            && (rec.manifest.permissions.allow_fs_write || rec.manifest.permissions.allow_network)
        {
            return Err(format!(
                "Плагин {plugin_id} требует прав записи/сети, недоступных при профиле ReadOnly"
            ));
        }
        if !rec.manifest.permissions.allowed_tools.is_empty()
            && !rec.manifest.permissions.allowed_tools.iter().any(|t| t == tool_name)
        {
            return Err(format!(
                "Инструмент {tool_name} не входит в allowed_tools плагина {plugin_id}"
            ));
        }
        let tool = rec
            .manifest
            .tools
            .iter()
            .find(|t| t.name == tool_name)
            .ok_or_else(|| format!("Инструмент {tool_name} не найден в плагине {plugin_id}"))?
            .clone();

        {
            let mut guard = self.active_calls.lock().map_err(|_| "Lock poisoned")?;
            *guard.entry(plugin_id.to_string()).or_insert(0) += 1;
        }

        let started = Instant::now();
        let invocation = self.execute_tool_inner(&rec, &tool, args, workspace);
        let result = if let Some(cancel) = cancel {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                result = invocation => Some(result),
            }
        } else {
            Some(invocation.await)
        };
        let duration_ms = started.elapsed().as_millis() as u64;

        {
            if let Ok(mut guard) = self.active_calls.lock() {
                if let Some(cnt) = guard.get_mut(plugin_id) {
                    *cnt = cnt.saturating_sub(1);
                }
            }
        }

        match result.ok_or("Вызов плагина отменён")? {
            Ok(output) => {
                let _ = self.store.connection().map(|db| {
                    db.execute(
                        "UPDATE plugins_runtime SET crash_count=0, last_error=NULL WHERE id=?1",
                        params![plugin_id],
                    )
                });
                log_plugin(
                    &self.store,
                    plugin_id,
                    "info",
                    &format!("Инструмент {tool_name} выполнен за {duration_ms} мс"),
                );
                Ok(PluginToolOutput {
                    plugin_id: plugin_id.to_string(),
                    tool_name: tool_name.to_string(),
                    ok: true,
                    output,
                    duration_ms,
                })
            }
            Err(err) => {
                self.record_crash(plugin_id, &err);
                Err(err)
            }
        }
    }

    fn record_crash(&self, plugin_id: &str, err: &str) {
        log_plugin(&self.store, plugin_id, "error", err);
        if let Ok(db) = self.store.connection() {
            let next_crashes: u32 = db
                .query_row(
                    "SELECT crash_count FROM plugins_runtime WHERE id=?1",
                    params![plugin_id],
                    |r| r.get::<_, u32>(0),
                )
                .unwrap_or(0)
                .saturating_add(1);
            let next_state = if next_crashes >= MAX_CONSECUTIVE_CRASHES {
                "crashed"
            } else {
                "active"
            };
            let _ = db.execute(
                "UPDATE plugins_runtime SET crash_count=?2, last_error=?3, state=?4, updated_at=?5 WHERE id=?1",
                params![plugin_id, next_crashes, err, next_state, now_epoch()],
            );
        }
    }

    async fn execute_tool_inner(
        &self,
        rec: &PluginRecord,
        tool: &PluginToolDef,
        args: Value,
        workspace: Option<PathBuf>,
    ) -> Result<Value, String> {
        let timeout_ms = tool
            .timeout_ms
            .min(rec.manifest.limits.timeout_ms)
            .clamp(1, MAX_TIMEOUT_MS);

        match &rec.manifest.entry_point {
            None | Some(PluginEntryPoint::Declarative) => {
                if let Some(resp) = &tool.static_response {
                    Ok(json!({ "text": resp, "args": args }))
                } else {
                    Ok(json!({
                        "plugin": rec.manifest.id,
                        "tool": tool.name,
                        "args": args,
                        "status": "ok"
                    }))
                }
            }
            Some(PluginEntryPoint::StdioProcess { executable, args: proc_args }) => {
                if !rec.operator_approved {
                    return Err("Запуск внешнего процесса плагина не подтверждён оператором".into());
                }
                if let Some(ws) = workspace.as_ref() {
                    if let (Ok(ws_canon), Ok(exe_canon)) =
                        (ws.canonicalize(), PathBuf::from(executable).canonicalize())
                    {
                        if exe_canon.starts_with(&ws_canon) {
                            return Err("Исполняемый файл плагина не может находиться внутри рабочей папки".into());
                        }
                    }
                }
                let mut cmd = Command::new(executable);
                cmd.args(proc_args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true)
                    .env_clear();
                if let Some(sys_root) = std::env::var_os("SystemRoot") {
                    cmd.env("SystemRoot", sys_root);
                }
                if let Some(path) = std::env::var_os("PATH") {
                    cmd.env("PATH", path);
                }
                if let Some(ws) = workspace {
                    cmd.current_dir(ws);
                }
                #[cfg(windows)]
                {
                    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
                }

                let mut child = cmd
                    .spawn()
                    .map_err(|e| format!("Не удалось запустить процесс плагина: {e}"))?;
                #[cfg(windows)]
                let _job = crate::checks::Job::attach_with_memory_limit(
                    &child,
                    rec.manifest.limits.max_memory_mb,
                )?;

                let req_payload = serde_json::to_vec(&json!({
                    "protocol": PLUGIN_PROTOCOL_VERSION,
                    "tool": tool.name,
                    "args": args
                }))
                .map_err(|e| e.to_string())?;

                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(&req_payload).await;
                    let _ = stdin.write_all(b"\n").await;
                    let _ = stdin.shutdown().await;
                }

                let max_bytes = rec.manifest.limits.max_output_bytes.min(MAX_OUTPUT_BYTES);
                let mut stdout_pipe = child.stdout.take().ok_or("Нет stdout у процесса плагина")?;
                let stderr_pipe = child.stderr.take().ok_or("Нет stderr у процесса плагина")?;

                let fut = async {
                    let mut out_buf = Vec::new();
                    let mut err_buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let n = stdout_pipe
                            .read(&mut chunk)
                            .await
                            .map_err(|e| format!("Ошибка чтения stdout плагина: {e}"))?;
                        if n == 0 {
                            break;
                        }
                        if out_buf.len() + n > max_bytes {
                            let _ = child.kill().await;
                            return Err("Превышен лимит вывода stdout плагина".into());
                        }
                        out_buf.extend_from_slice(&chunk[..n]);
                    }
                    let _ = stderr_pipe.take(8192).read_to_end(&mut err_buf).await;
                    let status = child
                        .wait()
                        .await
                        .map_err(|e| format!("Ошибка ожидания процесса плагина: {e}"))?;
                    if !status.success() {
                        let stderr_str = String::from_utf8_lossy(&err_buf);
                        return Err(format!(
                            "Процесс плагина завершился с кодом {:?}: {}",
                            status.code(),
                            stderr_str.trim()
                        ));
                    }
                    let text = String::from_utf8_lossy(&out_buf).trim().to_string();
                    if text.is_empty() {
                        return Err("Плагин вернул пустой ответ".into());
                    }
                    serde_json::from_str::<Value>(&text)
                        .map_err(|e| format!("Некорректный JSON от плагина: {e}"))
                };

                tokio::time::timeout(Duration::from_millis(timeout_ms), fut)
                    .await
                    .map_err(|_| format!("Тайм-аут выполнения инструмента плагина ({timeout_ms} мс)"))?
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest(id: &str, version: &str) -> PluginRuntimeManifest {
        PluginRuntimeManifest {
            id: id.into(),
            name: format!("Plugin {id}"),
            version: version.into(),
            protocol_version: PLUGIN_PROTOCOL_VERSION,
            description: "Test plugin".into(),
            author: Some("Giga".into()),
            license: Some("MIT".into()),
            dependencies: vec![],
            entry_point: Some(PluginEntryPoint::Declarative),
            tools: vec![PluginToolDef {
                name: "ping".into(),
                description: "Ping tool".into(),
                parameters_schema: default_tool_schema(),
                requires_approval: false,
                timeout_ms: 2000,
                static_response: Some("pong".into()),
            }],
            permissions: PluginRuntimePermissions::default(),
            limits: PluginResourceLimits::default(),
            lazy_activation: true,
            sandbox_enforced: true,
        }
    }

    #[test]
    fn semver_and_validation_enforce_security() {
        let v = SemVer::parse("1.4.2").unwrap();
        assert!(v.satisfies("^1.2.0").unwrap());
        assert!(!v.satisfies("^2.0.0").unwrap());
        assert!(v.satisfies(">=1.4.2").unwrap());

        let mut dll_plugin = sample_manifest("bad-dll", "1.0.0");
        dll_plugin.entry_point = Some(PluginEntryPoint::StdioProcess {
            executable: "evil.dll".into(),
            args: vec![],
        });
        assert!(validate_manifest(&dll_plugin).is_err());

        let mut no_sandbox = sample_manifest("no-sandbox", "1.0.0");
        no_sandbox.sandbox_enforced = false;
        assert!(validate_manifest(&no_sandbox).is_err());
    }

    #[tokio::test]
    async fn lifecycle_lazy_activation_dependencies_and_update() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("giga.db")).unwrap();
        let rt = PluginRuntime::new(store.clone()).unwrap();

        let base = sample_manifest("base-lib", "1.2.0");
        rt.install(base, true).unwrap();

        let mut app = sample_manifest("app-ext", "1.0.0");
        app.dependencies.push(PluginDependency {
            id: "base-lib".into(),
            version_req: "^1.0.0".into(),
        });
        let rec = rt.install(app.clone(), true).unwrap();
        assert_eq!(rec.state, PluginLifecycleState::Dormant);

        // Registered tools are visible before activation, with least-privilege intersection
        let tools = rt.registered_tools(PermissionProfile::ReadOnly).unwrap();
        assert_eq!(tools.len(), 2);
        assert!(tools.iter().any(|t| t.full_name == "plugin.app-ext.ping"));

        // Invoking tool triggers lazy activation of both app-ext and base-lib
        let out = rt
            .invoke_tool("app-ext", "ping", json!({"x": 1}), PermissionProfile::Workspace, None)
            .await
            .unwrap();
        assert!(out.ok);
        assert_eq!(rt.get("base-lib").unwrap().unwrap().state, PluginLifecycleState::Active);
        assert_eq!(rt.get("app-ext").unwrap().unwrap().state, PluginLifecycleState::Active);

        // Update version
        app.version = "1.1.0".into();
        let updated = rt.update(app, true).unwrap();
        assert_eq!(updated.manifest.version, "1.1.0");

        // Safe disable & uninstall
        rt.safe_disable("app-ext").unwrap();
        assert_eq!(rt.get("app-ext").unwrap().unwrap().state, PluginLifecycleState::Disabled);
        rt.uninstall("app-ext").unwrap();
        assert!(rt.get("app-ext").unwrap().is_none());
    }

    #[tokio::test]
    async fn stdio_plugin_requires_approval_and_handles_timeout_crash() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("giga.db")).unwrap();
        let rt = PluginRuntime::new(store.clone()).unwrap();

        let mut exec = sample_manifest("exec-demo", "1.0.0");
        exec.entry_point = Some(PluginEntryPoint::StdioProcess {
            executable: "nonexistent-plugin-binary-xyz".into(),
            args: vec![],
        });
        rt.install(exec, false).unwrap();

        // Cannot invoke without operator approval
        let err = rt
            .invoke_tool("exec-demo", "ping", json!({}), PermissionProfile::Workspace, None)
            .await
            .unwrap_err();
        assert!(err.contains("разрешения оператора"));

        // Grant approval; crashing 3 times trips circuit breaker into Crashed
        rt.set_approval("exec-demo", true).unwrap();
        for _ in 0..3 {
            let _ = rt
                .invoke_tool("exec-demo", "ping", json!({}), PermissionProfile::Workspace, None)
                .await;
        }
        let rec = rt.get("exec-demo").unwrap().unwrap();
        assert_eq!(rec.state, PluginLifecycleState::Crashed);
        assert_eq!(rec.crash_count, 3);
        let logs = list_plugin_logs(&store, Some("exec-demo"), 10).unwrap();
        assert!(!logs.is_empty());
    }
}
