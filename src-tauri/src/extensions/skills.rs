use crate::store::{PermissionProfile, Store};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::process::Command;

const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_SKILL_FILES: usize = 32;
const MAX_TOTAL_SKILL_BYTES: usize = 512 * 1024;
const WORKSPACE_SKILL_DIRS: &[&str] = &[".agents/skills", ".codex/skills", ".giga/skills"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSourceKind {
    GlobalLocal,
    GlobalGit,
    Workspace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionStatus {
    Ready,
    Disabled,
    Incompatible,
    Error,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ExtensionPermissions {
    pub profile: PermissionProfile,
    pub allow_network: bool,
    pub allow_mcp: bool,
    pub allowed_tools: Vec<String>,
}

impl Default for ExtensionPermissions {
    fn default() -> Self {
        Self {
            profile: PermissionProfile::Workspace,
            allow_network: false,
            allow_mcp: false,
            allowed_tools: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SkillManifest {
    pub name: String,
    pub description: String,
    pub version: String,
    pub compatibility: Option<String>,
    pub author: Option<String>,
    pub license: Option<String>,
    pub tags: Vec<String>,
    pub permissions: Vec<String>,
    pub conflicts_with: Vec<String>,
    pub requires_tools: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SkillRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub source_kind: SkillSourceKind,
    pub source_ref: String,
    pub enabled: bool,
    pub status: ExtensionStatus,
    pub status_message: Option<String>,
    pub permissions: ExtensionPermissions,
    pub tags: Vec<String>,
    pub conflicts_with: Vec<String>,
    pub compatibility: Option<String>,
    pub installed_at: i64,
    pub updated_at: i64,
    pub body_bytes: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SkillDetail {
    pub record: SkillRecord,
    pub body: String,
    pub extra_files: Vec<String>,
}

pub fn init_table(store: &Store) -> Result<(), String> {
    store
        .connection()?
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS extension_skills (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT NOT NULL,
                version TEXT NOT NULL,
                source_kind TEXT NOT NULL,
                source_ref TEXT NOT NULL,
                install_dir TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                status TEXT NOT NULL DEFAULT 'ready',
                status_message TEXT,
                permissions_json TEXT NOT NULL,
                tags_json TEXT NOT NULL,
                conflicts_json TEXT NOT NULL,
                compatibility TEXT,
                installed_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                body_bytes INTEGER NOT NULL DEFAULT 0
            );",
        )
        .map_err(|e| format!("Хранилище расширений: {e}"))
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn valid_skill_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn skills_root(store: &Store) -> Result<PathBuf, String> {
    let base = store
        .db_path()
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or("Не определена папка профиля")?;
    Ok(base.join("extensions").join("skills"))
}

pub fn parse_skill_frontmatter(raw: &str, fallback_name: &str) -> Result<(SkillManifest, usize), String> {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let mut body_offset = 0usize;

    if let Some(after_open) = trimmed.strip_prefix("---") {
        if let Some(rest) = after_open.strip_prefix("\r\n").or_else(|| after_open.strip_prefix('\n')) {
            if let Some(end_idx) = rest.find("\n---") {
                let yaml_block = &rest[..end_idx];
                body_offset = (trimmed.len() - rest.len()) + end_idx + 4;
                for line in yaml_block.lines() {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        let key = k.trim().to_ascii_lowercase();
                        let val = v.trim().trim_matches('"').trim_matches('\'').to_owned();
                        if !key.is_empty() && !val.is_empty() {
                            fields.insert(key, val);
                        }
                    }
                }
            }
        }
    }

    let name = fields
        .get("name")
        .cloned()
        .unwrap_or_else(|| fallback_name.to_owned());
    let description = fields
        .get("description")
        .cloned()
        .unwrap_or_else(|| "Навык агента из SKILL.md".to_owned());
    let version = fields
        .get("version")
        .cloned()
        .unwrap_or_else(|| "0.1.0".to_owned());

    let parse_list = |key: &str| -> Vec<String> {
        fields
            .get(key)
            .map(|v| {
                v.trim_matches(|c| c == '[' || c == ']')
                    .split(',')
                    .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };

    Ok((
        SkillManifest {
            name,
            description,
            version,
            compatibility: fields.get("compatibility").cloned(),
            author: fields.get("author").cloned(),
            license: fields.get("license").cloned(),
            tags: parse_list("tags"),
            permissions: parse_list("permissions"),
            conflicts_with: parse_list("conflicts_with"),
            requires_tools: parse_list("requires_tools"),
        },
        body_offset,
    ))
}

pub fn check_compatibility(manifest: &SkillManifest) -> (ExtensionStatus, Option<String>) {
    if let Some(compat) = &manifest.compatibility {
        let lower = compat.to_ascii_lowercase();
        if (lower.contains("linux-only") || lower.contains("macos-only"))
            && !lower.contains("windows")
        {
            return (
                ExtensionStatus::Incompatible,
                Some(format!("Требуется платформа: {compat}")),
            );
        }
    }
    for tool in &manifest.requires_tools {
        if !is_safe_tool_name(tool) {
            return (
                ExtensionStatus::Incompatible,
                Some(format!("Недопустимое имя инструмента в requires_tools: {tool}")),
            );
        }
    }
    (ExtensionStatus::Ready, None)
}

fn is_safe_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn read_skill_header_only(path: &Path) -> Result<(String, usize), String> {
    let meta = fs::metadata(path).map_err(|e| format!("Не удалось прочитать метаданные SKILL.md: {e}"))?;
    let total_len = meta.len() as usize;
    let mut file = fs::File::open(path).map_err(|e| format!("Не удалось открыть SKILL.md: {e}"))?;
    let mut buf = Vec::with_capacity(total_len.min(MAX_HEADER_BYTES));
    file.by_ref()
        .take(MAX_HEADER_BYTES as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Ошибка чтения SKILL.md: {e}"))?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    Ok((text, total_len))
}

fn is_symlink_or_reparse(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
}

fn copy_safe_skill_dir(src: &Path, dst: &Path) -> Result<usize, String> {
    if is_symlink_or_reparse(src) || !src.is_dir() {
        return Err("Источник навыка должен быть обычной папкой без символических ссылок".into());
    }
    let skill_md = src.join("SKILL.md");
    if !skill_md.is_file() || is_symlink_or_reparse(&skill_md) {
        return Err("В выбранной папке отсутствует безопасный файл SKILL.md".into());
    }
    if dst.exists() {
        fs::remove_dir_all(dst).map_err(|e| format!("Не удалось очистить папку навыка: {e}"))?;
    }
    fs::create_dir_all(dst).map_err(|e| format!("Не удалось создать папку навыка: {e}"))?;

    let mut file_count = 0usize;
    let mut total_bytes = 0usize;
    copy_dir_filtered(src, src, dst, &mut file_count, &mut total_bytes, 0)?;
    Ok(fs::metadata(dst.join("SKILL.md")).map(|m| m.len() as usize).unwrap_or(0))
}

fn is_allowed_skill_asset(rel: &Path) -> bool {
    let Some(name) = rel.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.eq_ignore_ascii_case("SKILL.md") {
        return true;
    }
    let allowed_ext = ["md", "txt", "json", "yaml", "yml", "toml"];
    rel.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| allowed_ext.iter().any(|ext| e.eq_ignore_ascii_case(ext)))
}

fn copy_dir_filtered(
    root: &Path,
    cur: &Path,
    dst_root: &Path,
    file_count: &mut usize,
    total_bytes: &mut usize,
    depth: usize,
) -> Result<(), String> {
    if depth > 4 {
        return Ok(());
    }
    let entries = fs::read_dir(cur).map_err(|e| format!("Ошибка чтения папки навыка: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Ошибка обхода папки навыка: {e}"))?;
        let path = entry.path();
        if is_symlink_or_reparse(&path) {
            continue;
        }
        let rel = path.strip_prefix(root).map_err(|_| "Недопустимый путь файла")?;
        if let Some(first) = rel.components().next() {
            let s = first.as_os_str().to_string_lossy();
            if s.starts_with('.') || s == "node_modules" || s == "target" {
                continue;
            }
        }
        if path.is_dir() {
            copy_dir_filtered(root, &path, dst_root, file_count, total_bytes, depth + 1)?;
        } else if path.is_file() && is_allowed_skill_asset(rel) {
            *file_count += 1;
            if *file_count > MAX_SKILL_FILES {
                return Err("Навык содержит слишком много файлов (лимит 32)".into());
            }
            let len = fs::metadata(&path).map(|m| m.len() as usize).unwrap_or(0);
            *total_bytes += len;
            if *total_bytes > MAX_TOTAL_SKILL_BYTES {
                return Err("Общий размер файлов навыка превышает 512 КБ".into());
            }
            let target = dst_root.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("Ошибка создания подпапки: {e}"))?;
            }
            fs::copy(&path, &target).map_err(|e| format!("Ошибка копирования файла навыка: {e}"))?;
        }
    }
    Ok(())
}

pub fn import_skill_from_folder(store: &Store, folder: &str) -> Result<SkillRecord, String> {
    let src = Path::new(folder.trim());
    if !src.is_absolute() || !src.is_dir() {
        return Err("Укажите существующую локальную папку с SKILL.md".into());
    }
    let canon = src
        .canonicalize()
        .map_err(|e| format!("Не удалось открыть папку навыка: {e}"))?;
    let skill_md = canon.join("SKILL.md");
    if !skill_md.is_file() {
        return Err("В выбранной папке отсутствует файл SKILL.md".into());
    }
    let (header, _) = read_skill_header_only(&skill_md)?;
    let fallback = canon
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("custom-skill");
    let (manifest, _) = parse_skill_frontmatter(&header, fallback)?;
    let id = sanitize_id(&manifest.name);
    if !valid_skill_id(&id) {
        return Err("Недопустимое имя навыка в SKILL.md".into());
    }
    let dst = skills_root(store)?.join(&id);
    let body_bytes = copy_safe_skill_dir(&canon, &dst)?;
    save_skill_record(
        store,
        &id,
        &manifest,
        SkillSourceKind::GlobalLocal,
        &canon.display().to_string(),
        &dst,
        body_bytes,
    )
}

pub fn valid_git_https_url(url: &str) -> Result<reqwest::Url, String> {
    let parsed = reqwest::Url::parse(url.trim())
        .map_err(|_| "Укажите корректный HTTPS-адрес Git-репозитория".to_owned())?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("Разрешены только чистые HTTPS-адреса Git без учётных данных и параметров".into());
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let trusted_hosts = ["github.com", "gitlab.com", "gitverse.ru", "codeberg.org"];
    if !trusted_hosts.iter().any(|h| host == *h) {
        return Err(format!(
            "Хост {host} не входит в список проверенных Git-источников (github.com, gitlab.com, gitverse.ru, codeberg.org)"
        ));
    }
    Ok(parsed)
}

pub async fn import_skill_from_git(
    store: &Store,
    repo_url: &str,
    subpath: Option<&str>,
    confirmed: bool,
) -> Result<SkillRecord, String> {
    if !confirmed {
        return Err("Импорт из внешнего Git-репозитория требует явного подтверждения пользователя".into());
    }
    let parsed = valid_git_https_url(repo_url)?;
    let temp = tempfile::tempdir().map_err(|e| format!("Не удалось создать временную папку: {e}"))?;
    let clone_dir = temp.path().join("repo");

    let mut cmd = Command::new("git");
    cmd.args([
        "clone",
        "--depth",
        "1",
        "--config",
        "core.symlinks=false",
        parsed.as_str(),
    ])
    .arg(&clone_dir)
    .env("GIT_TERMINAL_PROMPT", "0")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);

    let output = tokio::time::timeout(std::time::Duration::from_secs(45), cmd.output())
        .await
        .map_err(|_| "Превышено время ожидания клонирования Git-репозитория")?
        .map_err(|e| format!("Не удалось запустить git: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Ошибка клонирования Git-репозитория: {}",
            stderr.lines().next().unwrap_or("неизвестная ошибка")
        ));
    }

    let skill_root = match subpath.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sub) => {
            if sub.contains("..") || Path::new(sub).is_absolute() {
                return Err("Недопустимый относительный путь внутри репозитория".into());
            }
            clone_dir.join(sub)
        }
        None => clone_dir.clone(),
    };

    let skill_md = skill_root.join("SKILL.md");
    if !skill_md.is_file() {
        return Err("В указанном репозитории/подпапке не найден файл SKILL.md".into());
    }

    let (header, _) = read_skill_header_only(&skill_md)?;
    let fallback = skill_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("git-skill");
    let (manifest, _) = parse_skill_frontmatter(&header, fallback)?;
    let id = sanitize_id(&manifest.name);
    if !valid_skill_id(&id) {
        return Err("Недопустимое имя навыка в SKILL.md".into());
    }

    let dst = skills_root(store)?.join(&id);
    let body_bytes = copy_safe_skill_dir(&skill_root, &dst)?;
    let source_ref = match subpath.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sub) => format!("{}#{}", parsed.as_str(), sub),
        None => parsed.as_str().to_owned(),
    };

    save_skill_record(
        store,
        &id,
        &manifest,
        SkillSourceKind::GlobalGit,
        &source_ref,
        &dst,
        body_bytes,
    )
}

fn sanitize_id(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(64)
        .collect()
}

fn default_permissions_from_manifest(manifest: &SkillManifest) -> ExtensionPermissions {
    let mut perms = ExtensionPermissions::default();
    for item in &manifest.permissions {
        match item.trim().to_ascii_lowercase().as_str() {
            "read_only" => perms.profile = PermissionProfile::ReadOnly,
            "workspace" => perms.profile = PermissionProfile::Workspace,
            "extended" => perms.profile = PermissionProfile::Extended,
            "network" => perms.allow_network = true,
            "mcp" => perms.allow_mcp = true,
            other if !other.is_empty() => perms.allowed_tools.push(other.to_owned()),
            _ => {}
        }
    }
    perms
}

fn save_skill_record(
    store: &Store,
    id: &str,
    manifest: &SkillManifest,
    source_kind: SkillSourceKind,
    source_ref: &str,
    install_dir: &Path,
    body_bytes: usize,
) -> Result<SkillRecord, String> {
    let now = now_epoch();
    let (status, status_message) = check_compatibility(manifest);
    let permissions = default_permissions_from_manifest(manifest);
    let perms_json = serde_json::to_string(&permissions).map_err(|e| e.to_string())?;
    let tags_json = serde_json::to_string(&manifest.tags).map_err(|e| e.to_string())?;
    let conflicts_json = serde_json::to_string(&manifest.conflicts_with).map_err(|e| e.to_string())?;
    let kind_str = serde_json::to_string(&source_kind).map_err(|e| e.to_string())?;
    let status_str = serde_json::to_string(&status).map_err(|e| e.to_string())?;

    let db = store.connection()?;
    let existing_installed: Option<i64> = db
        .query_row(
            "SELECT installed_at FROM extension_skills WHERE id=?1",
            params![id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("Ошибка БД расширений: {e}"))?;
    let installed_at = existing_installed.unwrap_or(now);

    db.execute(
        "INSERT OR REPLACE INTO extension_skills
         (id, name, description, version, source_kind, source_ref, install_dir, enabled, status, status_message, permissions_json, tags_json, conflicts_json, compatibility, installed_at, updated_at, body_bytes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            id,
            manifest.name,
            manifest.description,
            manifest.version,
            kind_str.trim_matches('"'),
            source_ref,
            install_dir.display().to_string(),
            status_str.trim_matches('"'),
            status_message,
            perms_json,
            tags_json,
            conflicts_json,
            manifest.compatibility,
            installed_at,
            now,
            body_bytes as i64
        ],
    )
    .map_err(|e| format!("Не удалось сохранить навык: {e}"))?;

    Ok(SkillRecord {
        id: id.to_owned(),
        name: manifest.name.clone(),
        description: manifest.description.clone(),
        version: manifest.version.clone(),
        source_kind,
        source_ref: source_ref.to_owned(),
        enabled: true,
        status,
        status_message,
        permissions,
        tags: manifest.tags.clone(),
        conflicts_with: manifest.conflicts_with.clone(),
        compatibility: manifest.compatibility.clone(),
        installed_at,
        updated_at: now,
        body_bytes,
    })
}

pub fn list_skills(store: &Store, workspace: Option<&str>) -> Result<Vec<SkillRecord>, String> {
    let mut records = Vec::new();
    let mut seen_ids = BTreeSet::new();

    if let Some(ws) = workspace.map(str::trim).filter(|s| !s.is_empty()) {
        let ws_root = Path::new(ws);
        if ws_root.is_dir() {
            for dir in WORKSPACE_SKILL_DIRS {
                let parent = ws_root.join(dir);
                if !parent.is_dir() || is_symlink_or_reparse(&parent) {
                    continue;
                }
                if let Ok(entries) = fs::read_dir(&parent) {
                    for entry in entries.flatten().take(100) {
                        let name = entry.file_name();
                        let Some(name_str) = name.to_str() else { continue };
                        if !valid_skill_id(name_str) {
                            continue;
                        }
                        let skill_md = entry.path().join("SKILL.md");
                        if !skill_md.is_file() || is_symlink_or_reparse(&skill_md) {
                            continue;
                        }
                        if let Ok((header, total_len)) = read_skill_header_only(&skill_md) {
                            if let Ok((manifest, _)) = parse_skill_frontmatter(&header, name_str) {
                                let (status, status_message) = check_compatibility(&manifest);
                                let permissions = default_permissions_from_manifest(&manifest);
                                let id = format!("ws:{name_str}");
                                seen_ids.insert(name_str.to_owned());
                                records.push(SkillRecord {
                                    id,
                                    name: manifest.name,
                                    description: manifest.description,
                                    version: manifest.version,
                                    source_kind: SkillSourceKind::Workspace,
                                    source_ref: format!("{dir}/{name_str}/SKILL.md"),
                                    enabled: true,
                                    status,
                                    status_message,
                                    permissions,
                                    tags: manifest.tags,
                                    conflicts_with: manifest.conflicts_with,
                                    compatibility: manifest.compatibility,
                                    installed_at: 0,
                                    updated_at: 0,
                                    body_bytes: total_len,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    let db = store.connection()?;
    let mut stmt = db
        .prepare(
            "SELECT id, name, description, version, source_kind, source_ref, enabled, status, status_message, permissions_json, tags_json, conflicts_json, compatibility, installed_at, updated_at, body_bytes
             FROM extension_skills ORDER BY updated_at DESC, name ASC",
        )
        .map_err(|e| format!("Ошибка чтения списка навыков: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            let kind_str: String = row.get(4)?;
            let status_str: String = row.get(7)?;
            let perms_json: String = row.get(9)?;
            let tags_json: String = row.get(10)?;
            let conflicts_json: String = row.get(11)?;
            let enabled: i64 = row.get(6)?;
            let body_bytes: i64 = row.get(15)?;
            Ok(SkillRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                version: row.get(3)?,
                source_kind: serde_json::from_str(&format!("\"{kind_str}\""))
                    .unwrap_or(SkillSourceKind::GlobalLocal),
                source_ref: row.get(5)?,
                enabled: enabled != 0,
                status: if enabled == 0 {
                    ExtensionStatus::Disabled
                } else {
                    serde_json::from_str(&format!("\"{status_str}\""))
                        .unwrap_or(ExtensionStatus::Ready)
                },
                status_message: row.get(8)?,
                permissions: serde_json::from_str(&perms_json).unwrap_or_default(),
                tags: serde_json::from_str(&tags_json).unwrap_or_default(),
                conflicts_with: serde_json::from_str(&conflicts_json).unwrap_or_default(),
                compatibility: row.get(12)?,
                installed_at: row.get(13)?,
                updated_at: row.get(14)?,
                body_bytes: body_bytes.max(0) as usize,
            })
        })
        .map_err(|e| format!("Ошибка запроса навыков: {e}"))?;

    for row in rows {
        if let Ok(rec) = row {
            records.push(rec);
        }
    }
    let _ = seen_ids;
    Ok(records)
}

pub fn read_skill_detail(
    store: &Store,
    id: &str,
    workspace: Option<&str>,
) -> Result<SkillDetail, String> {
    let all = list_skills(store, workspace)?;
    let record = all
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| format!("Навык «{id}» не найден"))?;

    let dir_path = if let Some(ws_name) = id.strip_prefix("ws:") {
        let ws = workspace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("Не задана рабочая папка для чтения локального навыка")?;
        let mut found = None;
        for dir in WORKSPACE_SKILL_DIRS {
            let candidate = Path::new(ws).join(dir).join(ws_name);
            if candidate.join("SKILL.md").is_file() {
                found = Some(candidate);
                break;
            }
        }
        found.ok_or("Файл SKILL.md в рабочей папке не найден")?
    } else {
        skills_root(store)?.join(id)
    };

    let skill_md = dir_path.join("SKILL.md");
    let raw = fs::read_to_string(&skill_md)
        .map_err(|e| format!("Не удалось прочитать SKILL.md: {e}"))?;
    let body = if raw.len() > MAX_BODY_BYTES {
        let end = raw.floor_char_boundary(MAX_BODY_BYTES);
        format!("{}\n[Инструкция сокращена до 64 КБ]", &raw[..end])
    } else {
        raw
    };

    let mut extra_files = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir_path) {
        for entry in entries.flatten().take(32) {
            if let Some(name) = entry.file_name().to_str() {
                if name != "SKILL.md" {
                    extra_files.push(name.to_owned());
                }
            }
        }
    }

    Ok(SkillDetail {
        record,
        body,
        extra_files,
    })
}

pub fn set_skill_enabled(store: &Store, id: &str, enabled: bool) -> Result<(), String> {
    if id.starts_with("ws:") {
        return Err("Локальные навыки из папки проекта управляются файлами в репозитории".into());
    }
    let changed = store
        .connection()?
        .execute(
            "UPDATE extension_skills SET enabled=?1, updated_at=?2 WHERE id=?3",
            params![if enabled { 1 } else { 0 }, now_epoch(), id],
        )
        .map_err(|e| format!("Ошибка обновления состояния навыка: {e}"))?;
    if changed == 0 {
        return Err("Навык не найден".into());
    }
    Ok(())
}

pub fn set_skill_permissions(
    store: &Store,
    id: &str,
    permissions: ExtensionPermissions,
) -> Result<(), String> {
    if id.starts_with("ws:") {
        return Err("Права локального навыка проекта определяются правами текущей задачи".into());
    }
    let json = serde_json::to_string(&permissions).map_err(|e| e.to_string())?;
    let changed = store
        .connection()?
        .execute(
            "UPDATE extension_skills SET permissions_json=?1, updated_at=?2 WHERE id=?3",
            params![json, now_epoch(), id],
        )
        .map_err(|e| format!("Ошибка сохранения прав навыка: {e}"))?;
    if changed == 0 {
        return Err("Навык не найден".into());
    }
    Ok(())
}

pub fn remove_skill(store: &Store, id: &str) -> Result<(), String> {
    if id.starts_with("ws:") {
        return Err("Удалите папку навыка из проекта вручную".into());
    }
    if !valid_skill_id(id) {
        return Err("Недопустимый идентификатор навыка".into());
    }
    let changed = store
        .connection()?
        .execute("DELETE FROM extension_skills WHERE id=?1", params![id])
        .map_err(|e| format!("Ошибка удаления навыка: {e}"))?;
    if changed == 0 {
        return Err("Навык не найден".into());
    }
    let dir = skills_root(store)?.join(id);
    if dir.exists() {
        let _ = fs::remove_dir_all(dir);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_skill_md_frontmatter_and_imports_local_folder() {
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("profile").join("giga.db");
        let store = Store::open(&db_path).unwrap();
        init_table(&store).unwrap();

        let skill_dir = temp.path().join("my-rust-skill");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: rust-audit\ndescription: Audits Rust safety and Clippy lints\nversion: 1.2.0\ntags: [rust, clippy, audit]\npermissions: [read_only]\n---\n\n# Rust Audit\nCheck unsafe blocks carefully.\n",
        )
        .unwrap();

        let rec = import_skill_from_folder(&store, &skill_dir.display().to_string()).unwrap();
        assert_eq!(rec.id, "rust-audit");
        assert_eq!(rec.version, "1.2.0");
        assert_eq!(rec.tags, vec!["rust", "clippy", "audit"]);
        assert_eq!(rec.status, ExtensionStatus::Ready);

        let listed = list_skills(&store, None).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "rust-audit");

        let detail = read_skill_detail(&store, "rust-audit", None).unwrap();
        assert!(detail.body.contains("Check unsafe blocks carefully."));

        set_skill_enabled(&store, "rust-audit", false).unwrap();
        let listed_disabled = list_skills(&store, None).unwrap();
        assert!(!listed_disabled[0].enabled);
        assert_eq!(listed_disabled[0].status, ExtensionStatus::Disabled);

        remove_skill(&store, "rust-audit").unwrap();
        assert!(list_skills(&store, None).unwrap().is_empty());
    }

    #[test]
    fn rejects_untrusted_git_urls() {
        assert!(valid_git_https_url("http://github.com/org/repo").is_err());
        assert!(valid_git_https_url("https://user:pass@github.com/org/repo").is_err());
        assert!(valid_git_https_url("https://evil.example.com/org/repo").is_err());
        assert!(valid_git_https_url("https://github.com/org/repo").is_ok());
    }
}
