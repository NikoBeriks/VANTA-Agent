use crate::store::Store;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path, process::Stdio};
use tokio::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogKind {
    Skill,
    Mcp,
    Plugin,
    Hybrid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilityStatus {
    Unverified,
    Compatible,
    RequiresSetup,
    Incompatible,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub kind: CatalogKind,
    pub description: String,
    pub source_url: String,
    pub install_hint: String,
    pub prerequisites: Vec<String>,
    pub permissions_required: Vec<String>,
    pub mcp_endpoint: Option<String>,
    pub mcp_command: Option<String>,
    pub mcp_args: Vec<String>,
    pub status: CompatibilityStatus,
    pub check_note: String,
}

pub fn builtin_catalog() -> Vec<CatalogEntry> {
    vec![
        CatalogEntry {
            id: "superpowers".into(),
            name: "Superpowers".into(),
            kind: CatalogKind::Plugin,
            description: "Набор навыков инженерного цикла: brainstorming, TDD, systematic-debugging и code review.".into(),
            source_url: "https://github.com/obra/superpowers".into(),
            install_hint: "Импорт SKILL.md из проверенного Git-репозитория или локальной папки.".into(),
            prerequisites: vec!["git".into()],
            permissions_required: vec!["read_only".into(), "workspace".into()],
            mcp_endpoint: None,
            mcp_command: None,
            mcp_args: vec![],
            status: CompatibilityStatus::Unverified,
            check_note: "Требуется проверка наличия git и совместимости SKILL.md.".into(),
        },
        CatalogEntry {
            id: "context7".into(),
            name: "Context7".into(),
            kind: CatalogKind::Mcp,
            description: "Актуальная документация библиотек и фреймворков через MCP.".into(),
            source_url: "https://github.com/upstash/context7".into(),
            install_hint: "Подключение через MCP Manager (HTTPS или локальный stdio с npx).".into(),
            prerequisites: vec!["node".into(), "npx".into()],
            permissions_required: vec!["network".into(), "mcp".into()],
            mcp_endpoint: Some("https://mcp.context7.com/mcp".into()),
            mcp_command: Some("npx".into()),
            mcp_args: vec!["-y".into(), "@upstash/context7-mcp".into()],
            status: CompatibilityStatus::Unverified,
            check_note: "Нажмите «Проверить» для проверки HTTPS-доступности или node/npx.".into(),
        },
        CatalogEntry {
            id: "graphify".into(),
            name: "Graphify".into(),
            kind: CatalogKind::Skill,
            description: "Граф знаний по кодовой базе, зависимостям и архитектуре проекта.".into(),
            source_url: "https://github.com/trending".into(),
            install_hint: "Подключается как SKILL.md для анализа архитектуры и графа вызовов.".into(),
            prerequisites: vec!["python".into()],
            permissions_required: vec!["read_only".into()],
            mcp_endpoint: None,
            mcp_command: None,
            mcp_args: vec![],
            status: CompatibilityStatus::Unverified,
            check_note: "Проверьте наличие Python и локального пакета перед запуском.".into(),
        },
        CatalogEntry {
            id: "context-mode".into(),
            name: "Context Mode".into(),
            kind: CatalogKind::Plugin,
            description: "Сжатие и управление контекстным бюджетом для крупных репозиториев.".into(),
            source_url: "https://github.com/mksglu/claude-context-mode".into(),
            install_hint: "Подключение через MCP или профильные инструкции SKILL.md.".into(),
            prerequisites: vec!["node".into()],
            permissions_required: vec!["read_only".into(), "mcp".into()],
            mcp_endpoint: None,
            mcp_command: Some("npx".into()),
            mcp_args: vec!["-y".into(), "context-mode".into()],
            status: CompatibilityStatus::Unverified,
            check_note: "Требуется проверка среды Node.js.".into(),
        },
        CatalogEntry {
            id: "cc-sdd".into(),
            name: "cc-sdd".into(),
            kind: CatalogKind::Skill,
            description: "Spec-Driven Development: спецификации требований, архитектуры и задач.".into(),
            source_url: "https://github.com/gotalab/cc-sdd".into(),
            install_hint: "Импорт набора SKILL.md для SDD-процесса.".into(),
            prerequisites: vec!["git".into()],
            permissions_required: vec!["workspace".into()],
            mcp_endpoint: None,
            mcp_command: None,
            mcp_args: vec![],
            status: CompatibilityStatus::Unverified,
            check_note: "Проверьте локальные или Git-шаблоны SKILL.md.".into(),
        },
        CatalogEntry {
            id: "ui-ux-pro-max".into(),
            name: "UI/UX Pro Max".into(),
            kind: CatalogKind::Skill,
            description: "Система дизайн-рекомендаций, типографики, палитр и UX-гайдлайнов.".into(),
            source_url: "https://github.com/nextlevelbuilder/ui-ux-pro-max-skill".into(),
            install_hint: "Импорт SKILL.md и справочных таблиц дизайна.".into(),
            prerequisites: vec![],
            permissions_required: vec!["read_only".into()],
            mcp_endpoint: None,
            mcp_command: None,
            mcp_args: vec![],
            status: CompatibilityStatus::Unverified,
            check_note: "Работает как декларативный SKILL.md без внешних бинарников.".into(),
        },
        CatalogEntry {
            id: "impeccable".into(),
            name: "Impeccable".into(),
            kind: CatalogKind::Skill,
            description: "Аудит, полировка и улучшение качества веб-интерфейсов и дизайн-систем.".into(),
            source_url: "https://github.com/pbakaus/impeccable".into(),
            install_hint: "Импорт SKILL.md из проверенного источника.".into(),
            prerequisites: vec![],
            permissions_required: vec!["read_only".into()],
            mcp_endpoint: None,
            mcp_command: None,
            mcp_args: vec![],
            status: CompatibilityStatus::Unverified,
            check_note: "Проверьте SKILL.md перед включением.".into(),
        },
        CatalogEntry {
            id: "unslop".into(),
            name: "Unslop".into(),
            kind: CatalogKind::Skill,
            description: "Устранение шаблонных AI-паттернов в UI: отступы, цвета, копирайтинг и иерархия.".into(),
            source_url: "https://github.com/pbakaus/unslop".into(),
            install_hint: "Импорт SKILL.md для ревью и доработки интерфейса.".into(),
            prerequisites: vec![],
            permissions_required: vec!["read_only".into()],
            mcp_endpoint: None,
            mcp_command: None,
            mcp_args: vec![],
            status: CompatibilityStatus::Unverified,
            check_note: "Проверьте SKILL.md перед включением.".into(),
        },
        CatalogEntry {
            id: "playwright".into(),
            name: "Playwright".into(),
            kind: CatalogKind::Hybrid,
            description: "Автоматизация браузера, визуальные проверки и E2E-тестирование.".into(),
            source_url: "https://github.com/microsoft/playwright-mcp".into(),
            install_hint: "Локальный Browser Use или Playwright MCP-сервер.".into(),
            prerequisites: vec!["node".into(), "npx".into()],
            permissions_required: vec!["browser".into(), "mcp".into()],
            mcp_endpoint: None,
            mcp_command: Some("npx".into()),
            mcp_args: vec!["-y".into(), "@playwright/mcp@latest".into()],
            status: CompatibilityStatus::Unverified,
            check_note: "Проверьте наличие Node.js / Playwright в проекте.".into(),
        },
        CatalogEntry {
            id: "chrome-devtools".into(),
            name: "Chrome DevTools".into(),
            kind: CatalogKind::Mcp,
            description: "Инспекция DOM, консоли, сети и производительности через Chrome DevTools MCP.".into(),
            source_url: "https://github.com/ChromeDevTools/chrome-devtools-mcp".into(),
            install_hint: "Подключение через MCP Manager после проверки локального Chrome/Node.".into(),
            prerequisites: vec!["node".into(), "npx".into()],
            permissions_required: vec!["mcp".into()],
            mcp_endpoint: None,
            mcp_command: Some("npx".into()),
            mcp_args: vec!["-y".into(), "chrome-devtools-mcp@latest".into()],
            status: CompatibilityStatus::Unverified,
            check_note: "Требуется проверка наличия Chrome и Node.js.".into(),
        },
        CatalogEntry {
            id: "microsoft-learn".into(),
            name: "Microsoft Learn".into(),
            kind: CatalogKind::Mcp,
            description: "Официальный поиск и чтение документации Microsoft Learn и Windows API.".into(),
            source_url: "https://learn.microsoft.com/en-us/training/support/mcp-developer-reference".into(),
            install_hint: "Публичный Streamable HTTPS MCP-сервер без локальных зависимостей.".into(),
            prerequisites: vec![],
            permissions_required: vec!["network".into(), "mcp".into()],
            mcp_endpoint: Some("https://learn.microsoft.com/api/mcp".into()),
            mcp_command: None,
            mcp_args: vec![],
            status: CompatibilityStatus::Unverified,
            check_note: "Нажмите «Проверить» для проверки HTTPS-подключения.".into(),
        },
        CatalogEntry {
            id: "github".into(),
            name: "GitHub".into(),
            kind: CatalogKind::Mcp,
            description: "Работа с репозиториями, PR, Issues и кодом GitHub через MCP с OAuth/PAT.".into(),
            source_url: "https://github.com/github/github-mcp-server".into(),
            install_hint: "Удалённый HTTPS MCP с DPAPI-токеном или локальный доверенный бинарник.".into(),
            prerequisites: vec![],
            permissions_required: vec!["network".into(), "mcp".into()],
            mcp_endpoint: Some("https://api.githubcopilot.com/mcp/".into()),
            mcp_command: None,
            mcp_args: vec![],
            status: CompatibilityStatus::Unverified,
            check_note: "Требуется токен или OAuth-авторизация в MCP Manager.".into(),
        },
        CatalogEntry {
            id: "blender-mcp".into(),
            name: "Blender MCP".into(),
            kind: CatalogKind::Mcp,
            description: "Управление сценами Blender, объектами и рендерингом через локальный MCP.".into(),
            source_url: "https://github.com/ahujasid/blender-mcp".into(),
            install_hint: "Требуется установленный Blender и аддон Blender MCP.".into(),
            prerequisites: vec!["uvx".into(), "blender".into()],
            permissions_required: vec!["mcp".into()],
            mcp_endpoint: None,
            mcp_command: Some("uvx".into()),
            mcp_args: vec!["blender-mcp".into()],
            status: CompatibilityStatus::Unverified,
            check_note: "Проверьте наличие Blender и uvx на устройстве.".into(),
        },
        CatalogEntry {
            id: "remotion-skills".into(),
            name: "Remotion Skills".into(),
            kind: CatalogKind::Skill,
            description: "Навыки создания программного видео и анимаций на React/Remotion.".into(),
            source_url: "https://github.com/remotion-dev/skills".into(),
            install_hint: "Импорт SKILL.md из репозитория Remotion Skills.".into(),
            prerequisites: vec!["node".into()],
            permissions_required: vec!["workspace".into()],
            mcp_endpoint: None,
            mcp_command: None,
            mcp_args: vec![],
            status: CompatibilityStatus::Unverified,
            check_note: "Проверьте наличие Node.js для рендеринга Remotion.".into(),
        },
    ]
}

pub fn load_catalog(store: &Store) -> Vec<CatalogEntry> {
    let mut entries = builtin_catalog();
    if let Some(parent) = store.db_path().parent() {
        let custom_path = parent.join("extensions").join("catalog.json");
        if custom_path.is_file() {
            if let Ok(raw) = fs::read_to_string(&custom_path) {
                if let Ok(extra) = serde_json::from_str::<Vec<CatalogEntry>>(&raw) {
                    for item in extra {
                        if !entries.iter().any(|e| e.id == item.id) {
                            entries.push(item);
                        }
                    }
                }
            }
        }
    }
    entries
}

async fn command_exists(bin: &str) -> bool {
    if !bin
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return false;
    }
    let mut cmd = Command::new("where.exe");
    cmd.arg(bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    tokio::time::timeout(std::time::Duration::from_secs(3), cmd.status())
        .await
        .ok()
        .and_then(|r| r.ok())
        .is_some_and(|s| s.success())
}

pub async fn verify_catalog_entry(store: &Store, id: &str) -> Result<CatalogEntry, String> {
    let mut entry = load_catalog(store)
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| format!("Запись каталога «{id}» не найдена"))?;

    let mut missing = Vec::new();
    for prereq in &entry.prerequisites {
        if !command_exists(prereq).await {
            missing.push(prereq.clone());
        }
    }

    if !missing.is_empty() {
        entry.status = CompatibilityStatus::RequiresSetup;
        entry.check_note = format!("Не найдены локальные зависимости: {}", missing.join(", "));
        return Ok(entry);
    }

    if let Some(url) = &entry.mcp_endpoint {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(6))
            .build()
            .map_err(|e| e.to_string())?;
        match client.head(url).send().await {
            Ok(resp) if resp.status().as_u16() < 500 => {
                entry.status = CompatibilityStatus::Compatible;
                entry.check_note = format!(
                    "HTTPS-точка доступна (HTTP {}). Готово к подключению с подтверждением пользователя.",
                    resp.status().as_u16()
                );
            }
            Ok(resp) => {
                entry.status = CompatibilityStatus::RequiresSetup;
                entry.check_note = format!("Сервер ответил HTTP {}", resp.status().as_u16());
            }
            Err(_) => {
                entry.status = CompatibilityStatus::RequiresSetup;
                entry.check_note = "Удалённая точка недоступна или нет сети.".into();
            }
        }
        return Ok(entry);
    }

    let skill_installed = Path::new(
        &store
            .db_path()
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("extensions")
            .join("skills")
            .join(&entry.id)
            .join("SKILL.md"),
    )
    .is_file();

    if skill_installed {
        entry.status = CompatibilityStatus::Compatible;
        entry.check_note = "Установлен локально и прошёл проверку зависимостей.".into();
    } else if entry.prerequisites.is_empty() {
        entry.status = CompatibilityStatus::Compatible;
        entry.check_note = "Совместимо с форматом SKILL.md. Готово к импорту.".into();
    } else {
        entry.status = CompatibilityStatus::Compatible;
        entry.check_note = format!(
            "Зависимости ({}) найдены на устройстве. Готово к настройке.",
            entry.prerequisites.join(", ")
        );
    }

    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_all_fourteen_requested_tools() {
        let catalog = builtin_catalog();
        let ids: Vec<&str> = catalog.iter().map(|e| e.id.as_str()).collect();
        for expected in [
            "superpowers",
            "context7",
            "graphify",
            "context-mode",
            "cc-sdd",
            "ui-ux-pro-max",
            "impeccable",
            "unslop",
            "playwright",
            "chrome-devtools",
            "microsoft-learn",
            "github",
            "blender-mcp",
            "remotion-skills",
        ] {
            assert!(ids.contains(&expected), "Missing catalog entry: {expected}");
        }
        assert!(catalog
            .iter()
            .all(|e| e.status == CompatibilityStatus::Unverified));
    }
}
