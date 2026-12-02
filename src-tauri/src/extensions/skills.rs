use crate::{
    store::{PermissionProfile, Store},
    workspace::Workspace,
};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{io::AsyncReadExt, process::Command};

const MAX_HEADER_BYTES: usize = 8 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_SKILL_FILES: usize = 32;
const MAX_TOTAL_SKILL_BYTES: usize = 512 * 1024;
const MAX_ASSET_BYTES: usize = 128 * 1024;
const MAX_SCAN_ENTRIES: usize = 2048;
const MAX_ASSET_DEPTH: usize = 4;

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
    #[serde(default)]
    pub git_revision: Option<String>,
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
            );
            CREATE TABLE IF NOT EXISTS extension_skill_snapshots (
                skill_id TEXT PRIMARY KEY,
                git_revision TEXT
            );
            CREATE TABLE IF NOT EXISTS extension_skill_assets (
                skill_id TEXT NOT NULL,
                path TEXT NOT NULL,
                content BLOB NOT NULL,
                PRIMARY KEY (skill_id, path)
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

pub fn parse_skill_frontmatter(
    raw: &str,
    fallback_name: &str,
) -> Result<(SkillManifest, usize), String> {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let mut body_offset = 0usize;

    if let Some(after_open) = trimmed.strip_prefix("---") {
        if let Some(rest) = after_open
            .strip_prefix("\r\n")
            .or_else(|| after_open.strip_prefix('\n'))
        {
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
                Some(format!(
                    "Недопустимое имя инструмента в requires_tools: {tool}"
                )),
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

fn read_header(mut file: fs::File) -> Result<(String, usize), String> {
    let total_len = file.metadata().map_err(|e| e.to_string())?.len() as usize;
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
        .map(|metadata| crate::workspace::paths::is_reparse(&metadata))
        .unwrap_or(true)
}

type SkillAssets = BTreeMap<String, Vec<u8>>;

fn is_allowed_skill_asset(rel: &Path) -> bool {
    if rel.components().count() > MAX_ASSET_DEPTH + 1 {
        return false;
    }
    rel.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["md", "txt", "json", "yaml", "yml", "toml"]
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        })
}

fn is_asset_path(path: &Path) -> bool {
    path.components().all(|component| {
        let Component::Normal(segment) = component else {
            return false;
        };
        let Some(segment) = segment.to_str() else {
            return false;
        };
        !segment.starts_with('.')
            && !segment
                .chars()
                .any(|character| character.is_control() || matches!(character, ':' | '\\'))
            && !matches!(
                segment.to_ascii_lowercase().as_str(),
                "node_modules" | "target" | "secrets" | "credentials"
            )
    })
}

fn validate_asset(content: &[u8]) -> Result<&str, String> {
    let text = std::str::from_utf8(content).map_err(|_| "Файлы навыка должны быть в UTF-8")?;
    if text.contains('\0')
        || text
            .lines()
            .any(|line| line.contains("-----BEGIN ") && line.contains("PRIVATE KEY-----"))
    {
        return Err("Файл навыка содержит двоичные данные или закрытый ключ".into());
    }
    Ok(text)
}

#[derive(Default)]
struct SkillImport {
    assets: SkillAssets,
    total_bytes: usize,
    scanned_entries: usize,
}

impl SkillImport {
    fn record_entry(&mut self) -> Result<(), String> {
        self.scanned_entries += 1;
        if self.scanned_entries > MAX_SCAN_ENTRIES {
            return Err("Папка навыка содержит слишком много записей".into());
        }
        Ok(())
    }

    fn max_asset_bytes(&self) -> Result<usize, String> {
        if self.assets.len() >= MAX_SKILL_FILES {
            return Err("Навык содержит слишком много файлов (лимит 32)".into());
        }
        Ok(MAX_ASSET_BYTES.min(MAX_TOTAL_SKILL_BYTES - self.total_bytes))
    }

    fn add(&mut self, path: String, data: Vec<u8>) -> Result<(), String> {
        if data.len() > self.max_asset_bytes()? {
            return Err("Превышен допустимый размер файлов навыка".into());
        }
        validate_asset(&data)?;
        self.total_bytes += data.len();
        self.assets.insert(path, data);
        Ok(())
    }

    fn read_folder(
        &mut self,
        root: &Path,
        workspace: &Workspace,
        relative: &Path,
    ) -> Result<(), String> {
        let directory = root.join(relative);
        let _guard = crate::workspace::paths::guard_directory(&directory)?;
        let entries = fs::read_dir(directory)
            .map_err(|error| format!("Ошибка чтения папки навыка: {error}"))?;
        for entry in entries {
            self.record_entry()?;
            let entry = entry.map_err(|error| format!("Ошибка обхода папки навыка: {error}"))?;
            let path = relative.join(entry.file_name());
            if !is_asset_path(&path) || is_symlink_or_reparse(&entry.path()) {
                continue;
            }
            if entry.path().is_dir() && path.components().count() <= MAX_ASSET_DEPTH {
                self.read_folder(root, workspace, &path)?;
            } else if entry.path().is_file() && is_allowed_skill_asset(&path) {
                let name = path.to_str().ok_or("Недопустимый путь файла навыка")?;
                let mut data = Vec::new();
                workspace
                    .skill_file(name)?
                    .take(self.max_asset_bytes()? as u64 + 1)
                    .read_to_end(&mut data)
                    .map_err(|error| format!("Ошибка чтения файла навыка: {error}"))?;
                self.add(name.replace('\\', "/"), data)?;
            }
        }
        Ok(())
    }
}

fn guard_skill_root(source: &Path) -> Result<Vec<Option<fs::File>>, String> {
    if !source.is_absolute()
        || source
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err("Укажите существующую локальную папку без ссылок".into());
    }
    #[cfg(windows)]
    if !matches!(
        source.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
    ) {
        return Err("Выберите папку на локальном диске Windows".into());
    }
    let ancestors: Vec<_> = source.ancestors().collect();
    ancestors
        .into_iter()
        .rev()
        .map(crate::workspace::paths::guard_directory)
        .collect()
}

pub fn import_skill_from_folder(store: &Store, folder: &str) -> Result<SkillRecord, String> {
    let source = Path::new(folder.trim());
    let _guards = guard_skill_root(source)?;
    let source = source
        .canonicalize()
        .map_err(|error| format!("Не удалось открыть папку навыка: {error}"))?;
    let origin = source.to_str().ok_or("Недопустимый путь папки навыка")?;
    let workspace = Workspace::new(origin)?;
    let mut import = SkillImport::default();
    import.read_folder(&source, &workspace, Path::new(""))?;
    let fallback_name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("custom-skill");
    save_skill(
        store,
        SkillSourceKind::GlobalLocal,
        origin,
        None,
        fallback_name,
        import.assets,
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
        || parsed.port().is_some()
        || parsed
            .path_segments()
            .is_none_or(|parts| parts.filter(|segment| !segment.is_empty()).count() < 2)
    {
        return Err(
            "Разрешены только HTTPS-адреса Git-репозиториев без учётных данных и параметров".into(),
        );
    }
    let host = parsed.host_str().unwrap_or_default();
    if !["github.com", "gitlab.com", "gitverse.ru", "codeberg.org"].contains(&host) {
        return Err(format!(
            "Хост {host} не входит в список разрешённых Git-источников"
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
        return Err("Импорт из Git требует явного подтверждения пользователя".into());
    }
    let url = valid_git_https_url(repo_url)?;
    let subpath = subpath.unwrap_or_default().trim().replace('\\', "/");
    if !subpath.is_empty()
        && (subpath.len() > 512
            || subpath
                .split('/')
                .any(|segment| segment.is_empty() || segment == "." || segment == "..")
            || !is_asset_path(Path::new(&subpath)))
    {
        return Err("Недопустимый относительный путь внутри репозитория".into());
    }
    let temp = tempfile::tempdir().map_err(|error| format!("Временная папка Git: {error}"))?;
    let (revision, assets) = tokio::time::timeout(
        Duration::from_secs(90),
        read_git_skill(temp.path(), url.as_str(), &subpath),
    )
    .await
    .map_err(|_| "Превышено время ожидания импорта из Git")??;
    let origin = if subpath.is_empty() {
        url.to_string()
    } else {
        format!("{url}#{subpath}")
    };
    let fallback_name = if subpath.is_empty() {
        url.path()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("git-skill")
            .trim_end_matches(".git")
    } else {
        subpath.rsplit('/').next().unwrap_or("git-skill")
    };
    save_skill(
        store,
        SkillSourceKind::GlobalGit,
        &origin,
        Some(&revision),
        fallback_name,
        assets,
    )
}

async fn read_git_skill(
    temp: &Path,
    url: &str,
    subpath: &str,
) -> Result<(String, SkillAssets), String> {
    let executable = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|directory| directory.is_absolute())
        .filter_map(|directory| {
            directory
                .join(if cfg!(windows) { "git.exe" } else { "git" })
                .canonicalize()
                .ok()
        })
        .find(|candidate| candidate.is_file())
        .ok_or("Git не найден в PATH")?;
    git_output(
        &executable,
        temp,
        &[
            "clone",
            "--no-checkout",
            "--no-tags",
            "--single-branch",
            "--depth=1",
            "--filter=blob:none",
            "--template=",
            "--",
            url,
            "repo",
        ],
        0,
    )
    .await?;
    let repo = temp.join("repo");
    let revision = git_output(&executable, &repo, &["rev-parse", "--verify", "HEAD"], 80).await?;
    let revision = std::str::from_utf8(&revision)
        .map_err(|_| "Некорректный ID Git-коммита")?
        .trim();
    if !valid_object_id(revision) {
        return Err("Некорректный ID Git-коммита".into());
    }
    let mut args = vec!["ls-tree", "-r", "-z", revision, "--"];
    if !subpath.is_empty() {
        args.push(subpath);
    }
    let tree = git_output(&executable, &repo, &args, MAX_TOTAL_SKILL_BYTES).await?;
    let mut import = SkillImport::default();
    for record in tree
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        import.record_entry()?;
        let Ok(record) = std::str::from_utf8(record) else {
            continue;
        };
        let Some((metadata, name)) = record.split_once('\t') else {
            continue;
        };
        let Some(name) = (if subpath.is_empty() {
            Some(name)
        } else {
            name.strip_prefix(subpath)
                .and_then(|name| name.strip_prefix('/'))
        }) else {
            continue;
        };
        if !is_asset_path(Path::new(name)) || !is_allowed_skill_asset(Path::new(name)) {
            continue;
        }
        let Some(object) = metadata
            .strip_prefix("100644 blob ")
            .or_else(|| metadata.strip_prefix("100755 blob "))
        else {
            continue;
        };
        if !valid_object_id(object) {
            return Err("Некорректный ID Git-объекта".into());
        }
        let content = git_output(
            &executable,
            &repo,
            &["cat-file", "blob", object],
            import.max_asset_bytes()?,
        )
        .await?;
        import.add(name.to_owned(), content)?;
    }
    Ok((revision.to_owned(), import.assets))
}

fn valid_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

async fn git_output(
    executable: &Path,
    directory: &Path,
    args: &[&str],
    max: usize,
) -> Result<Vec<u8>, String> {
    let mut command = Command::new(executable);
    for (name, _) in std::env::vars_os() {
        let normalized = name.to_string_lossy().to_ascii_uppercase();
        if normalized.starts_with("GIT_")
            || matches!(
                normalized.as_str(),
                "HTTP_PROXY" | "HTTPS_PROXY" | "ALL_PROXY"
            )
        {
            command.env_remove(name);
        }
    }
    command
        .current_dir(directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "http.followRedirects=false",
            "-c",
            "http.sslVerify=true",
            "-c",
            "http.lowSpeedLimit=64",
            "-c",
            "http.lowSpeedTime=8",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command
        .spawn()
        .map_err(|error| format!("Запуск Git: {error}"))?;
    #[cfg(windows)]
    let _job = match crate::checks::Job::attach(&child) {
        Ok(job) => Some(job),
        Err(_) if child.try_wait().ok().flatten().is_some() => None,
        Err(error) => return Err(error),
    };
    let mut output = Vec::new();
    child
        .stdout
        .take()
        .ok_or("Недоступен вывод Git")?
        .take(max as u64 + 1)
        .read_to_end(&mut output)
        .await
        .map_err(|error| format!("Чтение вывода Git: {error}"))?;
    if output.len() > max {
        return Err("Превышен лимит размера данных Git для навыка".into());
    }
    if !child
        .wait()
        .await
        .map_err(|error| format!("Ожидание Git: {error}"))?
        .success()
    {
        return Err(format!("Операция Git {} завершилась ошибкой", args[0]));
    }
    Ok(output)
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

fn save_skill(
    store: &Store,
    source_kind: SkillSourceKind,
    source_ref: &str,
    git_revision: Option<&str>,
    fallback_name: &str,
    assets: SkillAssets,
) -> Result<SkillRecord, String> {
    let body = assets
        .get("SKILL.md")
        .ok_or("В источнике отсутствует SKILL.md")?;
    let text = validate_asset(body)?;
    let header = &text[..text.floor_char_boundary(text.len().min(MAX_HEADER_BYTES))];
    let (manifest, _) = parse_skill_frontmatter(header, fallback_name)?;
    let new_id = sanitize_id(&manifest.name);
    if !valid_skill_id(&new_id) {
        return Err("Недопустимое имя навыка в SKILL.md".into());
    }
    let body_bytes = body.len();
    let now = now_epoch();
    let (status, status_message) = check_compatibility(&manifest);
    let kind_str = serde_json::to_string(&source_kind).map_err(|error| error.to_string())?;
    let kind_str = kind_str.trim_matches('"');
    let status_str = serde_json::to_string(&status).map_err(|error| error.to_string())?;
    let tags_json = serde_json::to_string(&manifest.tags).map_err(|error| error.to_string())?;
    let conflicts_json =
        serde_json::to_string(&manifest.conflicts_with).map_err(|error| error.to_string())?;
    let defaults = serde_json::to_string(&ExtensionPermissions::default())
        .map_err(|error| error.to_string())?;

    let mut db = store.connection()?;
    let transaction = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| format!("Хранилище расширений: {error}"))?;
    let origin_conflict: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM extension_skills WHERE id=?1 AND (source_kind<>?2 OR source_ref<>?3))",
        params![new_id, kind_str, source_ref],
        |row| row.get(0),
    ).map_err(|error| format!("Хранилище расширений: {error}"))?;
    if origin_conflict {
        return Err(format!(
            "Навык «{new_id}» уже установлен из другого источника"
        ));
    }
    let existing = transaction
        .query_row(
            "SELECT id, enabled, permissions_json, installed_at FROM extension_skills
         WHERE source_kind=?1 AND source_ref=?2 ORDER BY (id=?3) DESC, installed_at, id LIMIT 1",
            params![kind_str, source_ref, new_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|error| format!("Хранилище расширений: {error}"))?;
    let enabled_by_default = source_kind == SkillSourceKind::GlobalLocal;
    let (id, enabled, perms_json, installed_at) =
        existing.unwrap_or((new_id, enabled_by_default, defaults, now));
    transaction.execute(
        "INSERT INTO extension_skills
         (id, name, description, version, source_kind, source_ref, install_dir, enabled, status, status_message, permissions_json, tags_json, conflicts_json, compatibility, installed_at, updated_at, body_bytes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, description=excluded.description,
         version=excluded.version, install_dir='', status=excluded.status, status_message=excluded.status_message,
         tags_json=excluded.tags_json, conflicts_json=excluded.conflicts_json,
         compatibility=excluded.compatibility, updated_at=excluded.updated_at, body_bytes=excluded.body_bytes",
        params![
            id, manifest.name, manifest.description, manifest.version, kind_str, source_ref,
            enabled, status_str.trim_matches('"'), status_message, perms_json, tags_json,
            conflicts_json, manifest.compatibility, installed_at, now, body_bytes as i64,
        ],
    ).map_err(|error| format!("Не удалось сохранить навык: {error}"))?;
    transaction
        .execute(
            "INSERT INTO extension_skill_snapshots (skill_id, git_revision) VALUES (?1, ?2)
         ON CONFLICT(skill_id) DO UPDATE SET git_revision=excluded.git_revision",
            params![id, git_revision],
        )
        .map_err(|error| format!("Снимок навыка: {error}"))?;
    transaction
        .execute(
            "DELETE FROM extension_skill_assets WHERE skill_id=?1",
            params![id],
        )
        .map_err(|error| format!("Удаление предыдущих файлов навыка: {error}"))?;
    for (path, content) in assets {
        transaction
            .execute(
                "INSERT INTO extension_skill_assets (skill_id, path, content) VALUES (?1, ?2, ?3)",
                params![id, path, content],
            )
            .map_err(|error| format!("Сохранение файлов навыка: {error}"))?;
    }
    transaction
        .commit()
        .map_err(|error| format!("Хранилище расширений: {error}"))?;
    let permissions = serde_json::from_str(&perms_json).unwrap_or_default();
    Ok(SkillRecord {
        id,
        name: manifest.name,
        description: manifest.description,
        version: manifest.version,
        source_kind,
        source_ref: source_ref.to_owned(),
        git_revision: git_revision.map(str::to_owned),
        enabled,
        status: if enabled {
            status
        } else {
            ExtensionStatus::Disabled
        },
        status_message,
        permissions,
        tags: manifest.tags,
        conflicts_with: manifest.conflicts_with,
        compatibility: manifest.compatibility,
        installed_at,
        updated_at: now,
        body_bytes,
    })
}

pub fn list_skills(store: &Store, workspace: Option<&str>) -> Result<Vec<SkillRecord>, String> {
    let mut records = Vec::new();
    if let Some(workspace) = workspace.and_then(|path| Workspace::new(path).ok()) {
        for name in workspace.skill_names()? {
            for directory in Workspace::SKILL_DIRECTORIES {
                let relative = format!("{directory}/{name}/SKILL.md");
                let Ok(file) = workspace.skill_file(&relative) else {
                    continue;
                };
                let (header, total_len) = read_header(file)?;
                let (manifest, _) = parse_skill_frontmatter(&header, &name)?;
                let (status, status_message) = check_compatibility(&manifest);
                records.push(SkillRecord {
                    id: format!("ws:{name}"),
                    name: manifest.name,
                    description: manifest.description,
                    version: manifest.version,
                    source_kind: SkillSourceKind::Workspace,
                    source_ref: relative,
                    git_revision: None,
                    enabled: true,
                    status,
                    status_message,
                    permissions: ExtensionPermissions::default(),
                    tags: manifest.tags,
                    conflicts_with: manifest.conflicts_with,
                    compatibility: manifest.compatibility,
                    installed_at: 0,
                    updated_at: 0,
                    body_bytes: total_len,
                });
                break;
            }
        }
    }

    let db = store.connection()?;
    let mut stmt = db
        .prepare(
            "SELECT s.id, s.name, s.description, s.version, s.source_kind, s.source_ref, s.enabled, s.status, s.status_message, s.permissions_json, s.tags_json, s.conflicts_json, s.compatibility, s.installed_at, s.updated_at, s.body_bytes, snapshot.git_revision
             FROM extension_skills AS s
             LEFT JOIN extension_skill_snapshots AS snapshot ON snapshot.skill_id=s.id
             ORDER BY s.updated_at DESC, s.name ASC",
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
                git_revision: row.get(16)?,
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

    records.extend(
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("Ошибка чтения навыков: {error}"))?,
    );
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

    let body = read_skill_body(store, &record, workspace)?;
    let db = store.connection()?;
    let mut stmt = db.prepare(
        "SELECT path FROM extension_skill_assets WHERE skill_id=?1 AND path<>'SKILL.md' ORDER BY path LIMIT 32",
    ).map_err(|error| format!("Список файлов навыка: {error}"))?;
    let extra_files = stmt
        .query_map(params![id], |row| row.get(0))
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|error| format!("Список файлов навыка: {error}"))?;

    Ok(SkillDetail {
        record,
        body,
        extra_files,
    })
}

pub(super) fn read_skill_body(
    store: &Store,
    record: &SkillRecord,
    workspace: Option<&str>,
) -> Result<String, String> {
    let file = if record.source_kind == SkillSourceKind::Workspace {
        let root = Workspace::new(workspace.ok_or("Рабочая папка не задана")?)?;
        root.skill_file(&record.source_ref)?
    } else {
        if !valid_skill_id(&record.id) {
            return Err("Недопустимый идентификатор навыка".into());
        }
        let db = store.connection()?;
        let stored: Option<Vec<u8>> = db.query_row(
            "SELECT substr(content, 1, ?2) FROM extension_skill_assets WHERE skill_id=?1 AND path='SKILL.md'",
            params![record.id, MAX_BODY_BYTES],
            |row| row.get(0),
        ).optional().map_err(|error| format!("Чтение навыка: {error}"))?;
        if let Some(content) = stored {
            return Ok(String::from_utf8_lossy(&content).into_owned());
        }
        let legacy: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM extension_skills WHERE id=?1 AND install_dir<>'')",
                params![record.id],
                |row| row.get(0),
            )
            .map_err(|error| format!("Чтение навыка: {error}"))?;
        if !legacy {
            return Err("Установленный файл навыка отсутствует".into());
        }
        let root = skills_root(store)?;
        let _guards = guard_skill_root(&root)?;
        Workspace::new(root.to_str().ok_or("Недопустимый путь профиля")?)?
            .skill_file(&format!("{}/SKILL.md", record.id))?
    };
    let mut buf = Vec::new();
    file.take(MAX_BODY_BYTES as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Не удалось прочитать SKILL.md: {e}"))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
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
    let mut db = store.connection()?;
    let transaction = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| format!("Ошибка удаления навыка: {error}"))?;
    let changed = transaction
        .execute("DELETE FROM extension_skills WHERE id=?1", params![id])
        .map_err(|e| format!("Ошибка удаления навыка: {e}"))?;
    if changed == 0 {
        return Err("Навык не найден".into());
    }
    transaction
        .execute(
            "DELETE FROM extension_skill_assets WHERE skill_id=?1",
            params![id],
        )
        .map_err(|error| format!("Ошибка удаления файлов навыка: {error}"))?;
    transaction
        .execute(
            "DELETE FROM extension_skill_snapshots WHERE skill_id=?1",
            params![id],
        )
        .map_err(|error| format!("Ошибка удаления снимка навыка: {error}"))?;
    transaction
        .commit()
        .map_err(|error| format!("Ошибка удаления навыка: {error}"))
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
    fn reimport_preserves_enabled_permissions_and_rejects_another_origin() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("profile/giga.db")).unwrap();
        let source = temp.path().join("source");
        let other = temp.path().join("other");
        for dir in [&source, &other] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("SKILL.md"), "---\nname: routing\n---\noriginal").unwrap();
        }
        let installed = import_skill_from_folder(&store, source.to_str().unwrap()).unwrap();
        assert!(import_skill_from_folder(&store, other.to_str().unwrap()).is_err());
        set_skill_enabled(&store, &installed.id, false).unwrap();
        set_skill_permissions(
            &store,
            &installed.id,
            ExtensionPermissions {
                profile: PermissionProfile::ReadOnly,
                ..Default::default()
            },
        )
        .unwrap();
        fs::write(source.join("SKILL.md"), "---\nname: routing\n---\nupdated").unwrap();
        let updated = import_skill_from_folder(&store, source.to_str().unwrap()).unwrap();
        assert_eq!(updated.status, ExtensionStatus::Disabled);
        assert_eq!(updated.permissions.profile, PermissionProfile::ReadOnly);
        assert!(read_skill_detail(&store, &installed.id, None)
            .unwrap()
            .body
            .contains("updated"));
    }

    #[test]
    fn failed_reimport_preserves_the_installed_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("profile/giga.db")).unwrap();
        let source = temp.path().join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("SKILL.md"), "---\nname: routing\n---\noriginal").unwrap();
        let installed = import_skill_from_folder(&store, source.to_str().unwrap()).unwrap();
        fs::write(source.join("SKILL.md"), "---\nname: routing\n---\nupdated").unwrap();
        for index in 0..MAX_SKILL_FILES {
            fs::write(source.join(format!("{index}.txt")), "extra").unwrap();
        }
        assert!(import_skill_from_folder(&store, source.to_str().unwrap()).is_err());
        assert!(read_skill_detail(&store, &installed.id, None)
            .unwrap()
            .body
            .contains("original"));
    }

    #[test]
    fn rejects_untrusted_git_urls() {
        assert!(valid_git_https_url("http://github.com/org/repo").is_err());
        assert!(valid_git_https_url("https://user:pass@github.com/org/repo").is_err());
        assert!(valid_git_https_url("https://evil.example.com/org/repo").is_err());
        assert!(valid_git_https_url("https://github.com:8443/org/repo").is_err());
        assert!(valid_git_https_url("https://github.com/org").is_err());
        assert!(valid_git_https_url("https://github.com/org/repo").is_ok());
    }

    #[tokio::test]
    #[ignore = "требуется доступ к публичному GitHub и установленный Git"]
    async fn imports_pinned_public_git_skill() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("profile/giga.db")).unwrap();
        let skill = import_skill_from_git(
            &store,
            "https://github.com/obra/superpowers.git",
            Some("skills/systematic-debugging"),
            true,
        )
        .await
        .unwrap();
        assert_eq!(skill.id, "systematic-debugging");
        assert_eq!(skill.status, ExtensionStatus::Disabled);
        assert!(skill.git_revision.as_deref().is_some_and(valid_object_id));
        let detail = read_skill_detail(&store, &skill.id, None).unwrap();
        assert!(detail.body.contains("systematic-debugging"));
        assert_eq!(detail.record.git_revision, skill.git_revision);
    }
    #[test]
    fn import_rejects_parent_components_and_hardlinked_assets() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("profile").join("state.sqlite3")).unwrap();
        let skill = temp.path().join("source");
        fs::create_dir(&skill).unwrap();
        fs::create_dir(skill.join("child")).unwrap();
        fs::write(skill.join("SKILL.md"), "# Safe skill").unwrap();
        assert!(
            import_skill_from_folder(&store, skill.join("child/..").to_str().unwrap()).is_err()
        );
        let outside = temp.path().join("private.txt");
        fs::write(&outside, "outside").unwrap();
        fs::hard_link(outside, skill.join("linked.txt")).unwrap();
        assert!(import_skill_from_folder(&store, skill.to_str().unwrap()).is_err());
        assert!(list_skills(&store, None).unwrap().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn import_excludes_junctions_from_selected_folder_and_its_ancestors() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("profile/state.sqlite3")).unwrap();
        let skill = temp.path().join("skill");
        let outside = temp.path().join("outside");
        fs::create_dir(&skill).unwrap();
        fs::create_dir_all(outside.join("nested")).unwrap();
        fs::write(skill.join("SKILL.md"), "# Safe skill").unwrap();
        fs::write(outside.join("nested/SKILL.md"), "# Outside").unwrap();
        let junction = skill.join("junction");
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(status.status.success());
        let record = import_skill_from_folder(&store, skill.to_str().unwrap()).unwrap();
        let assets: i64 = store
            .connection()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM extension_skill_assets WHERE skill_id=?1",
                [&record.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(assets, 1);
        assert!(import_skill_from_folder(&store, junction.to_str().unwrap()).is_err());
        assert!(
            import_skill_from_folder(&store, junction.join("nested").to_str().unwrap()).is_err()
        );
    }

    #[cfg(windows)]
    #[test]
    fn legacy_skill_does_not_read_through_a_profile_junction() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().join("profile");
        let store = Store::open(profile.join("state.sqlite3")).unwrap();
        let skill = temp.path().join("skill");
        fs::create_dir(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "# Safe skill").unwrap();
        let record = import_skill_from_folder(&store, skill.to_str().unwrap()).unwrap();

        let external = temp.path().join("external");
        let external_skill = external.join("skills").join(&record.id);
        fs::create_dir_all(&external_skill).unwrap();
        fs::write(external_skill.join("SKILL.md"), "Outside the profile").unwrap();
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(profile.join("extensions"))
            .arg(&external)
            .output()
            .unwrap();
        assert!(status.status.success());
        store
            .connection()
            .unwrap()
            .execute_batch(
                "DELETE FROM extension_skill_assets;
             UPDATE extension_skills SET install_dir='legacy';",
            )
            .unwrap();
        assert!(read_skill_detail(&store, &record.id, None).is_err());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "требуется возможность создания NTFS symlink"]
    fn import_excludes_a_symbolic_skill_file() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("profile/state.sqlite3")).unwrap();
        let folder = temp.path().join("skill");
        fs::create_dir(&folder).unwrap();
        let outside = temp.path().join("outside.md");
        fs::write(&outside, "# Outside").unwrap();
        std::os::windows::fs::symlink_file(outside, folder.join("SKILL.md")).unwrap();
        assert!(import_skill_from_folder(&store, folder.to_str().unwrap()).is_err());
        assert!(list_skills(&store, None).unwrap().is_empty());
    }
}
