use crate::{
    mcp::{self, Mcp, RuntimeServer, Transport},
    store::{PermissionProfile, Store},
};
mod oauth;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransportKind {
    Stdio,
    Http,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpAuthKind {
    None,
    Bearer,
    Header,
    OAuth2,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct McpSecretPayload {
    pub bearer_token: Option<String>,
    pub header_name: Option<String>,
    pub header_value: Option<String>,
    pub oauth_client_id: Option<String>,
    pub oauth_client_secret: Option<String>,
    pub oauth_auth_url: Option<String>,
    pub oauth_token_url: Option<String>,
    pub oauth_scopes: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct McpServerInput {
    pub id: Option<String>,
    pub alias: String,
    pub transport_kind: McpTransportKind,
    pub url: Option<String>,
    pub executable: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub permission_profile: PermissionProfile,
    #[serde(default = "default_auth_none")]
    pub auth_kind: McpAuthKind,
    #[serde(default)]
    pub secret: Option<McpSecretPayload>,
}

fn default_true() -> bool {
    true
}

fn default_auth_none() -> McpAuthKind {
    McpAuthKind::None
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct McpDiscoveredTool {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct McpServerView {
    pub id: String,
    pub alias: String,
    pub transport_kind: McpTransportKind,
    pub url: Option<String>,
    pub executable: Option<String>,
    pub args: Vec<String>,
    pub allowed_tools: Vec<String>,
    pub discovered_tools: Vec<McpDiscoveredTool>,
    pub enabled: bool,
    pub permission_profile: PermissionProfile,
    pub auth_kind: McpAuthKind,
    pub has_secret: bool,
    pub oauth_connected: bool,
    pub oauth_redirect_uri: Option<String>,
    pub last_status: String,
    pub last_error: Option<String>,
    pub last_checked_at: Option<i64>,
    pub last_latency_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct McpLogEntry {
    pub id: i64,
    pub server_id: String,
    pub alias: String,
    pub level: String,
    pub message: String,
    pub created_at: i64,
}

#[derive(Deserialize, Serialize)]
struct BoundCredential {
    endpoint: String,
    auth_kind: McpAuthKind,
    name: String,
    value: String,
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    oauth: Option<oauth::Config>,
    #[serde(default)]
    expires_at: Option<i64>,
}

impl BoundCredential {
    fn matches(&self, id: &str, endpoint: &str, auth_kind: McpAuthKind) -> bool {
        self.endpoint == endpoint
            && self.auth_kind == auth_kind
            && self
                .server_id
                .as_deref()
                .map_or(auth_kind != McpAuthKind::OAuth2, |owner| owner == id)
    }

    fn is_active(&self) -> bool {
        !self.value.is_empty() && self.expires_at.is_none_or(|expires| expires > now_epoch())
    }
}

struct StoredTransport {
    kind: String,
    endpoint: Option<String>,
    executable: Option<String>,
    args: String,
    auth: String,
    secret: Option<Vec<u8>>,
}

pub fn init_tables(store: &Store) -> Result<(), String> {
    store
        .connection()?
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS mcp_servers (
                id TEXT PRIMARY KEY,
                alias TEXT UNIQUE NOT NULL,
                transport_kind TEXT NOT NULL,
                url TEXT,
                executable TEXT,
                args_json TEXT NOT NULL,
                allowed_tools_json TEXT NOT NULL,
                discovered_tools_json TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                permission_profile TEXT NOT NULL DEFAULT 'workspace',
                auth_kind TEXT NOT NULL DEFAULT 'none',
                secret_blob BLOB,
                last_status TEXT NOT NULL DEFAULT 'untested',
                last_error TEXT,
                last_checked_at INTEGER,
                last_latency_ms INTEGER
            );
            CREATE TABLE IF NOT EXISTS mcp_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                server_id TEXT NOT NULL,
                alias TEXT NOT NULL,
                level TEXT NOT NULL,
                message TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );",
        )
        .map_err(|e| format!("Хранилище MCP: {e}"))
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn valid_alias(alias: &str) -> bool {
    !alias.is_empty()
        && alias.len() <= 64
        && alias
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
}

fn validate_input(input: &McpServerInput) -> Result<(), String> {
    if !valid_alias(input.alias.trim()) {
        return Err(
            "Псевдоним MCP-сервера должен содержать только латиницу, цифры, '-', '_' или '.'"
                .into(),
        );
    }
    validate_tools(&input.allowed_tools)?;
    match input.transport_kind {
        McpTransportKind::Http => {
            mcp::endpoint(input.url.as_deref().unwrap_or("").trim())?;
        }
        McpTransportKind::Stdio => {
            if input.auth_kind != McpAuthKind::None || input.secret.is_some() {
                return Err("HTTP-авторизация недоступна для локального MCP-процесса".into());
            }
            let exe = input.executable.as_deref().unwrap_or("").trim();
            let path = PathBuf::from(exe);
            if !path.is_absolute() {
                return Err(
                    "Для локального MCP укажите абсолютный путь к исполняемому файлу".into(),
                );
            }
            let file_name = path
                .file_name()
                .and_then(|f| f.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let forbidden = [
                "cmd.exe",
                "powershell.exe",
                "pwsh.exe",
                "wscript.exe",
                "cscript.exe",
                "mshta.exe",
            ];
            if forbidden.iter().any(|s| *s == file_name) {
                return Err(
                    "Запуск системных оболочек напрямую в качестве MCP-сервера запрещён".into(),
                );
            }
            if input.args.len() > 16
                || input
                    .args
                    .iter()
                    .any(|a| a.len() > 1024 || a.contains('\0'))
            {
                return Err("Некорректные аргументы локального MCP-сервера".into());
            }
        }
    }
    Ok(())
}

fn validate_tools(tools: &[String]) -> Result<(), String> {
    if tools.len() > 40 || !tools.iter().all(|tool| mcp::name(tool)) {
        return Err("Некорректный список разрешённых MCP-инструментов".into());
    }
    Ok(())
}

fn credential_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), String> {
    let name =
        HeaderName::from_bytes(name.as_bytes()).map_err(|_| "Некорректное имя заголовка MCP")?;
    if matches!(
        name.as_str(),
        "accept"
            | "connection"
            | "content-encoding"
            | "content-length"
            | "content-type"
            | "expect"
            | "forwarded"
            | "host"
            | "mcp-protocol-version"
            | "mcp-session-id"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "via"
    ) || name.as_str().starts_with("proxy-")
        || name.as_str().starts_with("x-forwarded-")
    {
        return Err("Служебный HTTP-заголовок нельзя использовать для авторизации MCP".into());
    }
    let mut value =
        HeaderValue::from_str(value).map_err(|_| "Некорректное значение заголовка MCP")?;
    value.set_sensitive(true);
    Ok((name, value))
}

fn protect_credential(
    store: &Store,
    id: &str,
    auth_kind: McpAuthKind,
    endpoint: &str,
    payload: &McpSecretPayload,
) -> Result<Vec<u8>, String> {
    let (name, value) = match auth_kind {
        McpAuthKind::Bearer => {
            let token = payload
                .bearer_token
                .as_deref()
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .ok_or("Укажите Bearer-токен MCP")?;
            (AUTHORIZATION.as_str(), format!("Bearer {token}"))
        }
        McpAuthKind::Header => {
            let name = payload
                .header_name
                .as_deref()
                .map(str::trim)
                .unwrap_or_default();
            let value = payload
                .header_value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or("Укажите значение заголовка авторизации MCP")?;
            (name, value.to_owned())
        }
        McpAuthKind::OAuth2 => (AUTHORIZATION.as_str(), String::new()),
        McpAuthKind::None => return Err("Выберите способ HTTP-авторизации MCP".into()),
    };
    let oauth = if auth_kind == McpAuthKind::OAuth2 {
        Some(oauth::Config::from_payload(payload)?)
    } else {
        credential_header(name, &value)?;
        None
    };
    let credential = BoundCredential {
        endpoint: endpoint.to_owned(),
        auth_kind,
        name: name.to_owned(),
        value,
        server_id: Some(id.to_owned()),
        oauth,
        expires_at: None,
    };
    encode_credential(store, &credential)
}

fn encode_credential(store: &Store, credential: &BoundCredential) -> Result<Vec<u8>, String> {
    store.protect_bytes(
        &serde_json::to_vec(credential).map_err(|_| "Не удалось подготовить секрет MCP")?,
    )
}

pub fn save_mcp_server(store: &Store, input: McpServerInput) -> Result<McpServerView, String> {
    validate_input(&input)?;
    let id = input
        .id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let alias = input.alias.trim().to_owned();
    let kind_str = match input.transport_kind {
        McpTransportKind::Stdio => "stdio",
        McpTransportKind::Http => "http",
    };
    let auth_str = match input.auth_kind {
        McpAuthKind::None => "none",
        McpAuthKind::Bearer => "bearer",
        McpAuthKind::Header => "header",
        McpAuthKind::OAuth2 => "oauth2",
    };
    let profile_str = serde_json::to_string(&input.permission_profile)
        .map_err(|e| e.to_string())?
        .trim_matches('"')
        .to_owned();
    let endpoint = input
        .url
        .as_deref()
        .filter(|_| input.transport_kind == McpTransportKind::Http)
        .map(|url| mcp::endpoint(url.trim()).map(String::from))
        .transpose()?;
    let executable = input
        .executable
        .as_deref()
        .filter(|_| input.transport_kind == McpTransportKind::Stdio)
        .map(str::trim);
    let args_json = serde_json::to_string(&input.args).map_err(|e| e.to_string())?;
    let mut db = store.connection()?;
    let transaction = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let previous = transaction
        .query_row(
            "SELECT transport_kind, url, executable, args_json, auth_kind, secret_blob FROM mcp_servers WHERE id=?1",
            params![id],
            |r| Ok(StoredTransport {
                kind: r.get(0)?,
                endpoint: r.get(1)?,
                executable: r.get(2)?,
                args: r.get(3)?,
                auth: r.get(4)?,
                secret: r.get(5)?,
            }),
        )
        .optional()
        .map_err(|e| format!("Ошибка чтения MCP-сервера: {e}"))?;
    let changed = previous.as_ref().is_some_and(|previous| {
        previous.kind != kind_str
            || previous.endpoint != endpoint
            || previous.executable.as_deref() != executable
            || previous.args != args_json
            || previous.auth != auth_str
    });
    let allowed_json = if changed {
        "[]".to_owned()
    } else {
        serde_json::to_string(&input.allowed_tools).map_err(|e| e.to_string())?
    };
    let secret_blob = match (input.auth_kind, &input.secret, endpoint.as_deref()) {
        (
            McpAuthKind::Bearer | McpAuthKind::Header | McpAuthKind::OAuth2,
            Some(secret),
            Some(endpoint),
        ) => Some(protect_credential(
            store,
            &id,
            input.auth_kind,
            endpoint,
            secret,
        )?),
        (McpAuthKind::Bearer | McpAuthKind::Header | McpAuthKind::OAuth2, None, _) if !changed => {
            previous.and_then(|previous| previous.secret)
        }
        _ => None,
    };

    transaction.execute(
        "INSERT INTO mcp_servers (id, alias, transport_kind, url, executable, args_json, allowed_tools_json, discovered_tools_json, enabled, permission_profile, auth_kind, secret_blob)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '[]', ?8, ?9, ?10, ?11)
         ON CONFLICT(id) DO UPDATE SET
            alias=excluded.alias,
            transport_kind=excluded.transport_kind,
            url=excluded.url,
            executable=excluded.executable,
            args_json=excluded.args_json,
            allowed_tools_json=excluded.allowed_tools_json,
            enabled=excluded.enabled,
            permission_profile=excluded.permission_profile,
            auth_kind=excluded.auth_kind,
            secret_blob=excluded.secret_blob,
            discovered_tools_json=CASE WHEN ?12 THEN '[]' ELSE mcp_servers.discovered_tools_json END,
            last_status=CASE WHEN ?12 THEN 'untested' ELSE mcp_servers.last_status END,
            last_error=CASE WHEN ?12 THEN NULL ELSE mcp_servers.last_error END,
            last_checked_at=CASE WHEN ?12 THEN NULL ELSE mcp_servers.last_checked_at END,
            last_latency_ms=CASE WHEN ?12 THEN NULL ELSE mcp_servers.last_latency_ms END",
        params![
            id,
            alias,
            kind_str,
            endpoint,
            executable,
            args_json,
            allowed_json,
            if input.enabled { 1 } else { 0 },
            profile_str,
            auth_str,
            secret_blob,
            changed,
        ],
    )
    .map_err(|e| format!("Не удалось сохранить MCP-сервер: {e}"))?;
    transaction.commit().map_err(|e| e.to_string())?;

    get_mcp_server(store, &id)
}

pub fn list_mcp_servers(store: &Store) -> Result<Vec<McpServerView>, String> {
    let db = store.connection()?;
    let mut stmt = db
        .prepare(
            "SELECT id, alias, transport_kind, url, executable, args_json, allowed_tools_json, discovered_tools_json, enabled, permission_profile, auth_kind, secret_blob IS NOT NULL, last_status, last_error, last_checked_at, last_latency_ms
             FROM mcp_servers ORDER BY alias ASC",
        )
        .map_err(|e| format!("Ошибка чтения MCP-серверов: {e}"))?;

    let rows = stmt
        .query_map([], |row| {
            let kind_str: String = row.get(2)?;
            let args_json: String = row.get(5)?;
            let allowed_json: String = row.get(6)?;
            let discovered_json: String = row.get(7)?;
            let enabled: i64 = row.get(8)?;
            let profile_str: String = row.get(9)?;
            let auth_str: String = row.get(10)?;
            let has_secret: bool = row.get(11)?;
            let latency: Option<i64> = row.get(15)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                kind_str,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                args_json,
                allowed_json,
                discovered_json,
                enabled != 0,
                profile_str,
                auth_str,
                has_secret,
                row.get::<_, String>(12)?,
                row.get::<_, Option<String>>(13)?,
                row.get::<_, Option<i64>>(14)?,
                latency.map(|v| v.max(0) as u64),
            ))
        })
        .map_err(|e| format!("Ошибка запроса MCP-серверов: {e}"))?;

    let mut out = Vec::new();
    for r in rows {
        let (
            id,
            alias,
            kind_str,
            url,
            executable,
            args_json,
            allowed_json,
            discovered_json,
            enabled,
            profile_str,
            auth_str,
            has_secret,
            last_status,
            last_error,
            last_checked_at,
            last_latency_ms,
        ) = r.map_err(|e| e.to_string())?;

        let oauth = if auth_str == "oauth2" && has_secret {
            load_secret(store, &id)
                .ok()
                .map(|(_, credential)| credential)
                .filter(|credential| {
                    url.as_deref().is_some_and(|endpoint| {
                        credential.matches(&id, endpoint, McpAuthKind::OAuth2)
                    })
                })
        } else {
            None
        };
        let oauth_connected = oauth.as_ref().is_some_and(BoundCredential::is_active);
        let oauth_redirect_uri = oauth
            .and_then(|credential| credential.oauth)
            .map(|config| config.registration_uri());
        out.push(McpServerView {
            id,
            alias,
            transport_kind: if kind_str == "stdio" {
                McpTransportKind::Stdio
            } else {
                McpTransportKind::Http
            },
            url,
            executable,
            args: serde_json::from_str(&args_json).unwrap_or_default(),
            allowed_tools: serde_json::from_str(&allowed_json).unwrap_or_default(),
            discovered_tools: serde_json::from_str(&discovered_json).unwrap_or_default(),
            enabled,
            permission_profile: serde_json::from_str(&format!("\"{profile_str}\""))
                .unwrap_or_default(),
            auth_kind: match auth_str.as_str() {
                "bearer" => McpAuthKind::Bearer,
                "header" => McpAuthKind::Header,
                "oauth2" => McpAuthKind::OAuth2,
                _ => McpAuthKind::None,
            },
            has_secret,
            oauth_connected,
            oauth_redirect_uri,
            last_status,
            last_error,
            last_checked_at,
            last_latency_ms,
        });
    }
    Ok(out)
}

pub fn get_mcp_server(store: &Store, id: &str) -> Result<McpServerView, String> {
    list_mcp_servers(store)?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| "MCP-сервер не найден".into())
}

pub fn set_mcp_enabled(store: &Store, id: &str, enabled: bool) -> Result<(), String> {
    let changed = store
        .connection()?
        .execute(
            "UPDATE mcp_servers SET enabled=?1 WHERE id=?2",
            params![if enabled { 1 } else { 0 }, id],
        )
        .map_err(|e| format!("Ошибка обновления MCP-сервера: {e}"))?;
    if changed == 0 {
        return Err("MCP-сервер не найден".into());
    }
    Ok(())
}

pub fn set_mcp_allowed_tools(
    store: &Store,
    id: &str,
    allowed_tools: Vec<String>,
    permission_profile: PermissionProfile,
) -> Result<(), String> {
    validate_tools(&allowed_tools)?;
    let json = serde_json::to_string(&allowed_tools).map_err(|e| e.to_string())?;
    let profile_str = serde_json::to_string(&permission_profile)
        .map_err(|e| e.to_string())?
        .trim_matches('"')
        .to_owned();
    let changed = store
        .connection()?
        .execute(
            "UPDATE mcp_servers SET allowed_tools_json=?1, permission_profile=?2 WHERE id=?3",
            params![json, profile_str, id],
        )
        .map_err(|e| format!("Ошибка обновления прав MCP: {e}"))?;
    if changed == 0 {
        return Err("MCP-сервер не найден".into());
    }
    Ok(())
}

pub fn remove_mcp_server(store: &Store, id: &str) -> Result<(), String> {
    let changed = store
        .connection()?
        .execute("DELETE FROM mcp_servers WHERE id=?1", params![id])
        .map_err(|e| format!("Ошибка удаления MCP-сервера: {e}"))?;
    if changed == 0 {
        return Err("MCP-сервер не найден".into());
    }
    Ok(())
}

pub fn append_mcp_log(store: &Store, server_id: &str, alias: &str, level: &str, message: &str) {
    if let Ok(db) = store.connection() {
        let _ = db.execute(
            "INSERT INTO mcp_logs (server_id, alias, level, message, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![server_id, alias, level, message, now_epoch()],
        );
    }
}

pub fn list_mcp_logs(store: &Store, limit: usize) -> Result<Vec<McpLogEntry>, String> {
    let db = store.connection()?;
    let mut stmt = db
        .prepare(
            "SELECT id, server_id, alias, level, message, created_at FROM mcp_logs ORDER BY id DESC LIMIT ?1",
        )
        .map_err(|e| format!("Ошибка чтения журнала MCP: {e}"))?;
    let rows = stmt
        .query_map(params![limit.clamp(1, 200) as i64], |r| {
            Ok(McpLogEntry {
                id: r.get(0)?,
                server_id: r.get(1)?,
                alias: r.get(2)?,
                level: r.get(3)?,
                message: r.get(4)?,
                created_at: r.get(5)?,
            })
        })
        .map_err(|e| format!("Ошибка запроса журнала MCP: {e}"))?;
    Ok(rows.filter_map(Result::ok).collect())
}

fn load_secret(store: &Store, id: &str) -> Result<(Vec<u8>, BoundCredential), String> {
    let blob: Option<Vec<u8>> = store
        .connection()?
        .query_row(
            "SELECT secret_blob FROM mcp_servers WHERE id=?1",
            params![id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    let bytes = blob.ok_or("Настройте секрет авторизации MCP для этого адреса")?;
    let plain = store.unprotect_bytes(&bytes)?;
    let secret = serde_json::from_slice(&plain)
        .map_err(|_| "Пересохраните секрет MCP для текущего адреса")?;
    Ok((bytes, secret))
}

fn build_transport(store: &Store, view: &McpServerView) -> Result<Transport, String> {
    match view.transport_kind {
        McpTransportKind::Stdio => {
            let exe = view
                .executable
                .as_deref()
                .ok_or("Не указан путь к локальному MCP-серверу")?;
            Ok(Transport::Stdio {
                executable: PathBuf::from(exe),
                args: view.args.clone(),
            })
        }
        McpTransportKind::Http => {
            let endpoint = view
                .url
                .as_deref()
                .ok_or("Не указан HTTPS-адрес MCP-сервера")?;
            let url = String::from(mcp::endpoint(endpoint)?);
            let mut headers = HeaderMap::new();
            match view.auth_kind {
                McpAuthKind::Bearer | McpAuthKind::Header | McpAuthKind::OAuth2 => {
                    let (_, secret) = load_secret(store, &view.id)?;
                    if !secret.matches(&view.id, &url, view.auth_kind) {
                        return Err(
                            "Секрет MCP не соответствует адресу и способу авторизации".into()
                        );
                    }
                    if !secret.is_active() {
                        return Err("Выполните вход OAuth для текущего MCP-сервера".into());
                    }
                    let (name, value) = credential_header(&secret.name, &secret.value)?;
                    headers.insert(name, value);
                }
                McpAuthKind::None => {}
            }
            Ok(Transport::Http { url, headers })
        }
    }
}

pub async fn test_mcp_server(
    store: &Store,
    id: &str,
    workspace: &str,
) -> Result<McpServerView, String> {
    let view = get_mcp_server(store, id)?;
    let args = serde_json::to_string(&view.args).map_err(|error| error.to_string())?;
    let transport_kind = match view.transport_kind {
        McpTransportKind::Http => "http",
        McpTransportKind::Stdio => "stdio",
    };
    let auth_kind = match view.auth_kind {
        McpAuthKind::None => "none",
        McpAuthKind::Bearer => "bearer",
        McpAuthKind::Header => "header",
        McpAuthKind::OAuth2 => "oauth2",
    };
    let secret: Option<Vec<u8>> = store
        .connection()?
        .query_row(
            "SELECT secret_blob FROM mcp_servers WHERE id=?1 AND url IS ?2 AND executable IS ?3
         AND args_json=?4 AND transport_kind=?5 AND auth_kind=?6",
            params![
                id,
                view.url,
                view.executable,
                args,
                transport_kind,
                auth_kind
            ],
            |row| row.get(0),
        )
        .map_err(|_| "Настройки MCP изменились. Повторите проверку подключения")?;
    let started = Instant::now();
    let result = match build_transport(store, &view) {
        Ok(transport) => Mcp::probe_transport(transport, Path::new(workspace)).await,
        Err(error) => Err(error),
    };
    let latency_ms = started.elapsed().as_millis() as i64;
    let now = now_epoch();

    let (tools, error, level, message) = match result {
        Ok(probe) => {
            let discovered: Vec<McpDiscoveredTool> = probe
                .tools
                .into_iter()
                .map(|t| McpDiscoveredTool {
                    name: t.name,
                    description: t.description,
                })
                .collect();
            let message = format!(
                "Подключение успешно ({} мс, инструментов: {})",
                latency_ms,
                discovered.len()
            );
            let tools = serde_json::to_string(&discovered).map_err(|e| e.to_string())?;
            (Some(tools), None, "info", message)
        }
        Err(err) => (None, Some(err.clone()), "error", err),
    };
    let updated = store
        .connection()?
        .execute(
            "UPDATE mcp_servers SET discovered_tools_json=coalesce(?1, discovered_tools_json),
         last_status=CASE WHEN ?2 IS NULL THEN 'ok' ELSE 'error' END,
         last_error=?2, last_checked_at=?3, last_latency_ms=?4
         WHERE id=?5 AND url IS ?6 AND executable IS ?7 AND args_json=?8
         AND transport_kind=?9 AND auth_kind=?10 AND secret_blob IS ?11",
            params![
                tools,
                error,
                now,
                latency_ms,
                id,
                view.url,
                view.executable,
                args,
                transport_kind,
                auth_kind,
                secret
            ],
        )
        .map_err(|error| error.to_string())?;
    if updated != 1 {
        return Err("Настройки MCP изменились. Повторите проверку подключения".into());
    }
    append_mcp_log(store, id, &view.alias, level, &message);
    get_mcp_server(store, id)
}

pub fn build_runtime_mcp(store: &Store, workspace: &str) -> Result<Option<Mcp>, String> {
    let servers = list_mcp_servers(store)?;
    if servers.is_empty() {
        return Ok(None);
    }
    let mut runtime = BTreeMap::new();
    for server in servers {
        if !server.enabled || server.allowed_tools.is_empty() {
            continue;
        }
        let transport = build_transport(store, &server)
            .map_err(|error| format!("MCP {}: {error}", server.alias))?;
        runtime.insert(
            server.alias,
            RuntimeServer {
                transport,
                tools: server.allowed_tools,
            },
        );
    }
    if runtime.is_empty() {
        Err("В MCP Manager нет включённых серверов с разрешёнными инструментами".into())
    } else {
        Mcp::from_runtime(runtime, Path::new(workspace)).map(Some)
    }
}

pub async fn authorize_oauth(
    store: &Store,
    id: &str,
    open_browser: impl FnOnce(&reqwest::Url) -> Result<(), String>,
) -> Result<McpServerView, String> {
    let view = get_mcp_server(store, id)?;
    let endpoint = view
        .url
        .as_deref()
        .filter(|_| {
            view.enabled
                && view.transport_kind == McpTransportKind::Http
                && view.auth_kind == McpAuthKind::OAuth2
        })
        .ok_or("Включите HTTPS MCP-сервер с авторизацией OAuth 2.0")?;
    let (previous, mut credential) = load_secret(store, id)?;
    if !credential.matches(id, endpoint, McpAuthKind::OAuth2) {
        return Err("Настройки OAuth относятся к другому MCP-серверу".into());
    }
    let config = credential
        .oauth
        .as_ref()
        .ok_or("Укажите параметры OAuth для MCP-сервера")?;
    let token = config.authorize(open_browser).await?;
    credential.value = format!("Bearer {}", token.access_token);
    credential.expires_at = token
        .expires_in
        .map(|seconds| now_epoch().saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX)));
    commit_oauth_token(store, id, endpoint, &previous, &credential)?;
    get_mcp_server(store, id)
}

fn commit_oauth_token(
    store: &Store,
    id: &str,
    endpoint: &str,
    previous: &[u8],
    credential: &BoundCredential,
) -> Result<(), String> {
    credential_header(&credential.name, &credential.value)?;
    let encrypted = encode_credential(store, credential)?;
    let changed = store
        .connection()?
        .execute(
            "UPDATE mcp_servers SET secret_blob=?1
         WHERE id=?2 AND url=?3 AND secret_blob=?4 AND transport_kind='http'
         AND auth_kind='oauth2' AND enabled=1",
            params![encrypted, id, endpoint, previous],
        )
        .map_err(|_| "Не удалось сохранить токен OAuth")?;
    if changed != 1 {
        return Err("Настройки MCP изменились. Начните вход OAuth заново".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn oauth_completion_requires_the_original_server_configuration() {
        let profile = tempfile::tempdir().unwrap();
        let store = Store::open(profile.path().join("profile.sqlite")).unwrap();
        let mut input = http_server();
        input.auth_kind = McpAuthKind::OAuth2;
        input.secret = Some(McpSecretPayload {
            oauth_client_id: Some("desktop".into()),
            oauth_auth_url: Some("https://example.com/authorize".into()),
            oauth_token_url: Some("https://example.com/token".into()),
            ..Default::default()
        });
        let saved = save_mcp_server(&store, input.clone()).unwrap();
        let id = saved.id;
        let endpoint = saved.url.unwrap();
        assert!(saved
            .oauth_redirect_uri
            .unwrap()
            .starts_with("http://127.0.0.1/oauth/callback/"));
        assert!(!saved.oauth_connected);
        let (original, mut credential) = load_secret(&store, &id).unwrap();
        credential.value = "Bearer synthetic-test-secret".into();

        assert!(
            commit_oauth_token(&store, "other-server", &endpoint, &original, &credential).is_err()
        );
        commit_oauth_token(&store, &id, &endpoint, &original, &credential).unwrap();
        assert!(get_mcp_server(&store, &id).unwrap().oauth_connected);
        assert!(commit_oauth_token(&store, &id, &endpoint, &original, &credential).is_err());

        let (connected, credential) = load_secret(&store, &id).unwrap();
        input.id = Some(id.clone());
        input.url = Some("https://example.com/other-mcp".into());
        input.secret = None;
        let changed = save_mcp_server(&store, input).unwrap();
        assert!(!changed.has_secret);
        assert!(!changed.oauth_connected);
        assert!(commit_oauth_token(&store, &id, &endpoint, &connected, &credential).is_err());
        assert!(build_transport(&store, &changed).is_err());
    }

    fn http_server() -> McpServerInput {
        McpServerInput {
            id: None,
            alias: "remote".into(),
            transport_kind: McpTransportKind::Http,
            url: Some("https://example.com/mcp".into()),
            executable: None,
            args: vec![],
            allowed_tools: vec!["lookup".into()],
            enabled: true,
            permission_profile: PermissionProfile::Workspace,
            auth_kind: McpAuthKind::None,
            secret: None,
        }
    }

    #[cfg(windows)]
    #[test]
    fn changing_mcp_endpoint_clears_previous_credentials_and_permissions() {
        let profile = tempfile::tempdir().unwrap();
        let store = Store::open(profile.path().join("profile.sqlite")).unwrap();
        let mut input = http_server();
        input.auth_kind = McpAuthKind::Bearer;
        input.secret = Some(McpSecretPayload {
            bearer_token: Some("synthetic-test-secret".into()),
            ..Default::default()
        });
        let saved = save_mcp_server(&store, input.clone()).unwrap();
        assert!(saved.has_secret);

        input.id = Some(saved.id);
        input.secret = None;
        let saved = save_mcp_server(&store, input.clone()).unwrap();
        assert!(saved.has_secret);
        assert_eq!(saved.allowed_tools, ["lookup"]);

        input.url = Some("https://example.com/other-mcp".into());
        let saved = save_mcp_server(&store, input).unwrap();
        assert!(!saved.has_secret);
        assert!(saved.allowed_tools.is_empty());
    }

    #[test]
    fn disabled_managed_server_does_not_fall_back_to_legacy_config() {
        let profile = tempfile::tempdir().unwrap();
        let store = Store::open(profile.path().join("profile.sqlite")).unwrap();
        assert!(build_runtime_mcp(&store, profile.path().to_str().unwrap())
            .unwrap()
            .is_none());
        let mut input = http_server();
        input.enabled = false;
        save_mcp_server(&store, input).unwrap();
        assert!(build_runtime_mcp(&store, profile.path().to_str().unwrap()).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn bound_credential_cannot_be_loaded_for_another_endpoint() {
        let profile = tempfile::tempdir().unwrap();
        let store = Store::open(profile.path().join("profile.sqlite")).unwrap();
        let mut input = http_server();
        input.auth_kind = McpAuthKind::Header;
        input.secret = Some(McpSecretPayload {
            header_name: Some("X-Service-Token".into()),
            header_value: Some("synthetic-test-secret".into()),
            ..Default::default()
        });
        let saved = save_mcp_server(&store, input).unwrap();
        let Transport::Http { headers, .. } = build_transport(&store, &saved).unwrap() else {
            panic!("expected a remote MCP transport");
        };
        assert!(headers["x-service-token"].is_sensitive());

        store
            .connection()
            .unwrap()
            .execute(
                "UPDATE mcp_servers SET url = ?1 WHERE id = ?2",
                params!["https://example.com/other-mcp", saved.id],
            )
            .unwrap();
        assert!(build_runtime_mcp(&store, profile.path().to_str().unwrap()).is_err());
    }

    #[tokio::test]
    async fn manager_rejects_an_executable_inside_the_workspace_at_probe_and_runtime() {
        let profile = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let store = Store::open(profile.path().join("profile.sqlite")).unwrap();
        let executable = workspace.path().join("trusted-server.exe");
        std::fs::write(&executable, b"test placeholder that must never launch").unwrap();
        let mut input = http_server();
        input.transport_kind = McpTransportKind::Stdio;
        input.url = None;
        input.executable = Some(executable.to_str().unwrap().into());
        let saved = save_mcp_server(&store, input).unwrap();
        let root = workspace.path().to_str().unwrap();
        let probed = test_mcp_server(&store, &saved.id, root).await.unwrap();
        assert!(probed.last_error.unwrap().contains("вне проекта"));
        assert!(build_runtime_mcp(&store, root)
            .unwrap_err()
            .contains("вне проекта"));
    }

    #[test]
    fn rejects_shell_as_stdio_mcp() {
        let input = McpServerInput {
            id: None,
            alias: "bad".into(),
            transport_kind: McpTransportKind::Stdio,
            url: None,
            executable: Some("C:\\Windows\\System32\\cmd.exe".into()),
            args: vec![],
            allowed_tools: vec![],
            enabled: true,
            permission_profile: PermissionProfile::Workspace,
            auth_kind: McpAuthKind::None,
            secret: None,
        };
        assert!(validate_input(&input).is_err());
    }
}
