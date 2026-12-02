use crate::{
    mcp::{Mcp, ProbeResult, RuntimeServer, Transport},
    store::{PermissionProfile, Store},
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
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

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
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
    pub oauth_access_token: Option<String>,
    pub oauth_refresh_token: Option<String>,
    pub oauth_expires_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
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

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OAuthStartResult {
    pub authorize_url: String,
    pub state: String,
    pub code_verifier: String,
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
        return Err("Псевдоним MCP-сервера должен содержать только латиницу, цифры, '-', '_' или '.'".into());
    }
    match input.transport_kind {
        McpTransportKind::Http => {
            let url = input.url.as_deref().unwrap_or("").trim();
            let parsed = reqwest::Url::parse(url)
                .map_err(|_| "Укажите корректный HTTPS-адрес MCP-сервера".to_owned())?;
            if parsed.scheme() != "https"
                || parsed.host_str().is_none()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
            {
                return Err("Для удалённого MCP требуется чистый HTTPS-адрес без учётных данных".into());
            }
        }
        McpTransportKind::Stdio => {
            let exe = input.executable.as_deref().unwrap_or("").trim();
            let path = PathBuf::from(exe);
            if !path.is_absolute() {
                return Err("Для локального MCP укажите абсолютный путь к исполняемому файлу".into());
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
                return Err("Запуск системных оболочек напрямую в качестве MCP-сервера запрещён".into());
            }
            if input.args.len() > 16 || input.args.iter().any(|a| a.len() > 1024 || a.contains('\0')) {
                return Err("Некорректные аргументы локального MCP-сервера".into());
            }
        }
    }
    Ok(())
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
    let args_json = serde_json::to_string(&input.args).map_err(|e| e.to_string())?;
    let allowed_json = serde_json::to_string(&input.allowed_tools).map_err(|e| e.to_string())?;

    let db = store.connection()?;
    let existing_secret: Option<Vec<u8>> = db
        .query_row(
            "SELECT secret_blob FROM mcp_servers WHERE id=?1",
            params![id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("Ошибка чтения MCP-сервера: {e}"))?
        .flatten();

    let secret_blob = if let Some(secret) = &input.secret {
        let json = serde_json::to_vec(secret).map_err(|e| e.to_string())?;
        Some(store.protect_bytes(&json)?)
    } else if input.auth_kind == McpAuthKind::None {
        None
    } else {
        existing_secret
    };

    db.execute(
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
            secret_blob=COALESCE(excluded.secret_blob, mcp_servers.secret_blob)",
        params![
            id,
            alias,
            kind_str,
            input.url.as_deref().map(str::trim),
            input.executable.as_deref().map(str::trim),
            args_json,
            allowed_json,
            if input.enabled { 1 } else { 0 },
            profile_str,
            auth_str,
            secret_blob
        ],
    )
    .map_err(|e| format!("Не удалось сохранить MCP-сервер: {e}"))?;

    get_mcp_server(store, &id)
}

pub fn list_mcp_servers(store: &Store) -> Result<Vec<McpServerView>, String> {
    let db = store.connection()?;
    let mut stmt = db
        .prepare(
            "SELECT id, alias, transport_kind, url, executable, args_json, allowed_tools_json, discovered_tools_json, enabled, permission_profile, auth_kind, secret_blob, last_status, last_error, last_checked_at, last_latency_ms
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
            let secret_blob: Option<Vec<u8>> = row.get(11)?;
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
                secret_blob,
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
            secret_blob,
            last_status,
            last_error,
            last_checked_at,
            last_latency_ms,
        ) = r.map_err(|e| e.to_string())?;

        let has_secret = secret_blob.is_some();
        let oauth_connected = if let Some(blob) = secret_blob {
            store
                .unprotect_bytes(&blob)
                .ok()
                .and_then(|b| serde_json::from_slice::<McpSecretPayload>(&b).ok())
                .is_some_and(|p| p.oauth_access_token.as_deref().is_some_and(|t| !t.is_empty()))
        } else {
            false
        };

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

fn load_secret(store: &Store, id: &str) -> Result<Option<McpSecretPayload>, String> {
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
    match blob {
        Some(bytes) => {
            let plain = store.unprotect_bytes(&bytes)?;
            let payload: McpSecretPayload =
                serde_json::from_slice(&plain).map_err(|e| format!("Ошибка чтения секрета MCP: {e}"))?;
            Ok(Some(payload))
        }
        None => Ok(None),
    }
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
            let url = view
                .url
                .clone()
                .ok_or("Не указан HTTPS-адрес MCP-сервера")?;
            let mut headers = BTreeMap::new();
            if let Some(secret) = load_secret(store, &view.id)? {
                match view.auth_kind {
                    McpAuthKind::Bearer => {
                        if let Some(tok) = secret.bearer_token.filter(|t| !t.trim().is_empty()) {
                            headers.insert("Authorization".into(), format!("Bearer {}", tok.trim()));
                        }
                    }
                    McpAuthKind::Header => {
                        if let (Some(k), Some(v)) = (secret.header_name, secret.header_value) {
                            if !k.trim().is_empty() && !v.trim().is_empty() {
                                headers.insert(k.trim().to_owned(), v.trim().to_owned());
                            }
                        }
                    }
                    McpAuthKind::OAuth2 => {
                        if let Some(tok) = secret.oauth_access_token.filter(|t| !t.trim().is_empty()) {
                            headers.insert("Authorization".into(), format!("Bearer {}", tok.trim()));
                        }
                    }
                    McpAuthKind::None => {}
                }
            }
            Ok(Transport::Http { url, headers })
        }
    }
}

pub async fn test_mcp_server(store: &Store, id: &str) -> Result<McpServerView, String> {
    let view = get_mcp_server(store, id)?;
    let transport = build_transport(store, &view)?;
    let started = Instant::now();
    let result: Result<ProbeResult, String> = Mcp::probe_transport(&transport).await;
    let latency_ms = started.elapsed().as_millis() as i64;
    let now = now_epoch();

    match result {
        Ok(probe) => {
            let discovered: Vec<McpDiscoveredTool> = probe
                .tools
                .into_iter()
                .map(|t| McpDiscoveredTool {
                    name: t.name,
                    description: t.description,
                })
                .collect();
            let discovered_json = serde_json::to_string(&discovered).map_err(|e| e.to_string())?;
            store
                .connection()?
                .execute(
                    "UPDATE mcp_servers SET discovered_tools_json=?1, last_status='ok', last_error=NULL, last_checked_at=?2, last_latency_ms=?3 WHERE id=?4",
                    params![discovered_json, now, latency_ms, id],
                )
                .map_err(|e| e.to_string())?;
            append_mcp_log(
                store,
                id,
                &view.alias,
                "info",
                &format!("Подключение успешно ({} мс, инструментов: {})", latency_ms, discovered.len()),
            );
        }
        Err(err) => {
            store
                .connection()?
                .execute(
                    "UPDATE mcp_servers SET last_status='error', last_error=?1, last_checked_at=?2, last_latency_ms=?3 WHERE id=?4",
                    params![err, now, latency_ms, id],
                )
                .map_err(|e| e.to_string())?;
            append_mcp_log(store, id, &view.alias, "error", &err);
        }
    }

    get_mcp_server(store, id)
}

pub fn build_runtime_mcp(store: &Store) -> Result<Option<Mcp>, String> {
    let servers = list_mcp_servers(store)?;
    let mut runtime = BTreeMap::new();
    for server in servers {
        if !server.enabled || server.allowed_tools.is_empty() {
            continue;
        }
        if let Ok(transport) = build_transport(store, &server) {
            runtime.insert(
                server.alias,
                RuntimeServer {
                    transport,
                    tools: server.allowed_tools,
                },
            );
        }
    }
    if runtime.is_empty() {
        Ok(None)
    } else {
        Ok(Some(Mcp::from_runtime(runtime)))
    }
}

pub fn start_oauth_pkce(store: &Store, id: &str) -> Result<OAuthStartResult, String> {
    let view = get_mcp_server(store, id)?;
    if view.auth_kind != McpAuthKind::OAuth2 {
        return Err("Для этого сервера не выбран режим OAuth 2.0".into());
    }
    let secret = load_secret(store, id)?.ok_or("Заполните параметры OAuth 2.0 (Client ID и URL)")?;
    let auth_url = secret
        .oauth_auth_url
        .as_deref()
        .map(str::trim)
        .filter(|s| s.starts_with("https://"))
        .ok_or("Укажите HTTPS Authorization URL для OAuth 2.0")?;
    let client_id = secret
        .oauth_client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Укажите OAuth Client ID")?;

    let verifier = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let challenge = base64_url_encode(&sha256(verifier.as_bytes()));
    let state = uuid::Uuid::new_v4().simple().to_string();

    let mut parsed = reqwest::Url::parse(auth_url).map_err(|_| "Некорректный Authorization URL")?;
    {
        let mut q = parsed.query_pairs_mut();
        q.append_pair("response_type", "code");
        q.append_pair("client_id", client_id);
        q.append_pair("redirect_uri", "http://127.0.0.1:1420/oauth/callback");
        q.append_pair("code_challenge", &challenge);
        q.append_pair("code_challenge_method", "S256");
        q.append_pair("state", &state);
        if let Some(scopes) = secret.oauth_scopes.as_deref().filter(|s| !s.trim().is_empty()) {
            q.append_pair("scope", scopes.trim());
        }
    }

    Ok(OAuthStartResult {
        authorize_url: parsed.to_string(),
        state,
        code_verifier: verifier,
    })
}

pub async fn finish_oauth_pkce(
    store: &Store,
    id: &str,
    code: &str,
    code_verifier: &str,
) -> Result<McpServerView, String> {
    let view = get_mcp_server(store, id)?;
    let mut secret = load_secret(store, id)?.ok_or("Секреты OAuth не найдены")?;
    let token_url = secret
        .oauth_token_url
        .as_deref()
        .map(str::trim)
        .filter(|s| s.starts_with("https://"))
        .ok_or("Укажите HTTPS Token URL для OAuth 2.0")?;
    let client_id = secret
        .oauth_client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Укажите OAuth Client ID")?;

    let mut form = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("code", code.trim().to_owned()),
        ("client_id", client_id.to_owned()),
        ("redirect_uri", "http://127.0.0.1:1420/oauth/callback".to_owned()),
        ("code_verifier", code_verifier.to_owned()),
    ];
    if let Some(cs) = secret.oauth_client_secret.as_deref().filter(|s| !s.trim().is_empty()) {
        form.push(("client_secret", cs.trim().to_owned()));
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(token_url)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("Ошибка запроса токена OAuth: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        append_mcp_log(store, id, &view.alias, "error", &format!("OAuth HTTP {status}"));
        return Err(format!("Сервер OAuth вернул ошибку HTTP {status}"));
    }
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|_| "Некорректный JSON-ответ от OAuth Token URL")?;
    let access_token = body
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or("В ответе OAuth отсутствует access_token")?;
    secret.oauth_access_token = Some(access_token.to_owned());
    if let Some(refresh) = body.get("refresh_token").and_then(|v| v.as_str()) {
        secret.oauth_refresh_token = Some(refresh.to_owned());
    }
    if let Some(exp) = body.get("expires_in").and_then(|v| v.as_i64()) {
        secret.oauth_expires_at = Some(now_epoch() + exp);
    }

    let protected = store.protect_bytes(&serde_json::to_vec(&secret).map_err(|e| e.to_string())?)?;
    store
        .connection()?
        .execute(
            "UPDATE mcp_servers SET secret_blob=?1 WHERE id=?2",
            params![protected, id],
        )
        .map_err(|e| e.to_string())?;
    append_mcp_log(store, id, &view.alias, "info", "OAuth 2.0 токен сохранён в DPAPI");
    get_mcp_server(store, id)
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut padded = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (idx, val) in [a, b, c, d, e, f, g, hh].iter().enumerate() {
            h[idx] = h[idx].wrapping_add(*val);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64_url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_sha256_and_base64url_work() {
        let digest = sha256(b"abc");
        assert_eq!(
            digest.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(base64_url_encode(b"f"), "Zg");
        assert_eq!(base64_url_encode(b"fo"), "Zm8");
        assert_eq!(base64_url_encode(b"foo"), "Zm9v");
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
