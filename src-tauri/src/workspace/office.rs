use super::{apply, paths, safe_io, snapshot, Call, Change, Checkpoint, Entry, Workspace};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io::Read, path::Path};
use tokio_util::sync::CancellationToken;

const MAX_ARTIFACT: usize = 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(tag = "format", rename_all = "lowercase", deny_unknown_fields)]
enum Content {
    Docx {
        #[serde(default)]
        paragraphs: Vec<String>,
        #[serde(default)]
        table: Vec<Vec<String>>,
    },
    Xlsx {
        cells: Vec<Cell>,
    },
    Pptx {
        slides: Vec<Slide>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cell {
    address: String,
    value: Option<Value>,
    formula: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Slide {
    title: String,
    body: String,
}

fn bounded_text(text: &str, max_bytes: usize) -> bool {
    text.len() <= max_bytes
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
        && !paths::contains_private_key(text)
}

impl Content {
    fn validate(&self, extension: &str) -> Result<(), String> {
        let valid = match self {
            Self::Docx { paragraphs, table } => {
                let columns = table.first().map_or(0, Vec::len);
                extension == "docx"
                    && !(paragraphs.is_empty() && table.is_empty())
                    && paragraphs.len() <= 80
                    && paragraphs.iter().all(|text| bounded_text(text, 16_000))
                    && table.len() <= 80
                    && columns <= 12
                    && table.iter().all(|row| {
                        columns != 0
                            && row.len() == columns
                            && row.iter().all(|text| bounded_text(text, 2048))
                    })
            }
            Self::Xlsx { cells } => {
                extension == "xlsx"
                    && (1..=250).contains(&cells.len())
                    && cells.iter().all(Cell::valid)
            }
            Self::Pptx { slides } => {
                extension == "pptx"
                    && (1..=24).contains(&slides.len())
                    && slides.iter().all(|slide| {
                        !slide.title.trim().is_empty()
                            && bounded_text(&slide.title, 180)
                            && bounded_text(&slide.body, 1600)
                    })
            }
        };
        valid.then_some(()).ok_or_else(|| {
            "Проверьте соответствие content формату файла, типы полей и лимиты Office.".into()
        })
    }
}

impl Cell {
    fn valid(&self) -> bool {
        let letters = self
            .address
            .bytes()
            .take_while(u8::is_ascii_uppercase)
            .count();
        let (column, row) = self.address.split_at(letters);
        let column = column.bytes().fold(0u32, |acc, ch| {
            acc.saturating_mul(26)
                .saturating_add(u32::from(ch - b'A' + 1))
        });
        (1..=16_384).contains(&column)
            && !row.starts_with('0')
            && row.bytes().all(|byte| byte.is_ascii_digit())
            && row
                .parse::<u32>()
                .is_ok_and(|idx| (1..=1_048_576).contains(&idx))
            && match (&self.value, &self.formula) {
                (Some(Value::String(text)), None) => bounded_text(text, 4096),
                (Some(Value::Number(_) | Value::Bool(_)), None) => true,
                (None, Some(formula)) => formula.starts_with('=') && bounded_text(formula, 512),
                _ => false,
            }
    }
}

pub(super) fn binary_extension(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "docx" => Some("docx"),
        "xlsx" => Some("xlsx"),
        "pptx" => Some("pptx"),
        "pdf" => Some("pdf"),
        _ => None,
    }
}

fn artifact_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let file = paths::open_regular_file(path, MAX_ARTIFACT)?;
    #[cfg(windows)]
    {
        paths::verify_open_path(&file, path)?;
        // Staging must not remove Office's Internet-zone protection.
        let mut zone = path.as_os_str().to_os_string();
        zone.push(":Zone.Identifier");
        match std::fs::File::open(zone) {
            Ok(_) => return Err("Office не обрабатывает файлы с меткой зоны Windows.".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(safe_io(error)),
        }
    }
    let mut buffer = Vec::new();
    file.take((MAX_ARTIFACT + 1) as u64)
        .read_to_end(&mut buffer)
        .map_err(safe_io)?;
    validate_artifact(path, &buffer)?;
    Ok(buffer)
}

fn validate_artifact(path: &Path, data: &[u8]) -> Result<(), String> {
    let signature: &[u8] = match binary_extension(path) {
        Some("pdf") => b"%PDF-",
        Some(_) => b"PK\x03\x04",
        None => return Err("Неизвестный тип файла Office.".into()),
    };
    if data.len() > MAX_ARTIFACT || !data.starts_with(signature) {
        return Err("Недопустимый формат или размер файла Office. Лимит 1 МиБ.".into());
    }
    Ok(())
}

pub(super) fn snapshot_file(path: &Path) -> Result<String, String> {
    artifact_bytes(path).map(|data| STANDARD.encode(data))
}

pub(super) fn decode_artifact(path: &Path, data: &str) -> Result<Vec<u8>, String> {
    if data.len() > MAX_ARTIFACT.div_ceil(3) * 4 {
        return Err("Офисный файл превышает лимит журнала.".into());
    }
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| "Повреждён офисный файл в журнале.")?;
    validate_artifact(path, &bytes)?;
    Ok(bytes)
}

impl Workspace {
    pub(super) async fn office(
        &mut self,
        call: &Call,
        checkpoint: &mut Checkpoint<'_>,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let action = call.text("action")?;
        let source = self.inner.resolve(call.text("path")?, false)?;
        let format = binary_extension(&source.path)
            .filter(|ext| *ext != "pdf")
            .ok_or("Укажите файл DOCX, XLSX или PPTX.")?;
        let (target, before, input, content) = match action {
            "create" | "edit" => {
                if call.args.contains_key("output") {
                    return Err("Параметр output доступен только для PDF.".into());
                }
                let content = serde_json::from_value::<Content>(
                    call.args
                        .get("content")
                        .cloned()
                        .ok_or("Укажите content для Office.")?,
                )
                .map_err(|_| "Недопустимая структура content для Office.")?;
                content.validate(format)?;
                let before = snapshot(&source.path)?;
                let input = match (&before, action) {
                    (None, "create") => None,
                    (Some(Entry::Office(data)), "edit") => {
                        Some(decode_artifact(&source.path, data)?)
                    }
                    (_, "create") => {
                        return Err("Файл уже существует. Используйте edit или новое имя.".into())
                    }
                    _ => return Err("Файл для редактирования не найден.".into()),
                };
                (source, before, input, Some(content))
            }
            "export_pdf" => {
                if call.args.contains_key("content") {
                    return Err("Экспорт использует сохранённый исходник.".into());
                }
                let target = self.inner.resolve(call.text("output")?, false)?;
                if binary_extension(&target.path) != Some("pdf") || target.kind()?.is_some() {
                    return Err("Укажите новое имя файла .pdf.".into());
                }
                let input = artifact_bytes(&source.path)?;
                (target, None, Some(input), None)
            }
            _ => return Err("Для Office доступны create, edit и export_pdf.".into()),
        };
        let request = serde_json::json!({"action":action,"format":format,"content":content});
        let data = convert(format, action, input.as_deref(), request, cancel).await?;
        validate_artifact(&target.path, &data)?;
        if cancel.is_cancelled() {
            return Err("Операция Office отменена.".into());
        }
        let change = Change {
            path: target.relative.name().into(),
            before,
            after: Some(Entry::Office(STANDARD.encode(data))),
        };
        self.check_budget(std::slice::from_ref(&change))?;
        checkpoint(std::slice::from_ref(&change))?;
        apply(&target.path, &change.before, &change.after)?;
        let message = format!("Office сохранил {}", change.path);
        self.changes.push(change);
        Ok(message)
    }
}

#[cfg(windows)]
async fn convert(
    format: &str,
    action: &str,
    input: Option<&[u8]>,
    request: Value,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, String> {
    use std::{
        ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, process::Stdio, time::Duration,
    };
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

    static OFFICE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _slot = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err("Операция Office отменена.".into()),
        lock = OFFICE.lock() => lock,
    };
    let mut system = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut system)) } as usize;
    if !(1..system.len()).contains(&len) {
        return Err("Не найден Windows PowerShell.".into());
    }
    let powershell = PathBuf::from(OsString::from_wide(&system[..len]))
        .join("WindowsPowerShell/v1.0/powershell.exe");
    let temp = tempfile::tempdir().map_err(safe_io)?;
    if let Some(data) = input {
        std::fs::write(temp.path().join(format!("input.{format}")), data).map_err(safe_io)?;
    }
    // JavaScript and model inputs are never interpolated into the command.
    let script = include_str!("office.ps1");
    let encoded = STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let json = serde_json::to_vec(&request).map_err(|_| "Некорректный запрос Office.")?;
    std::fs::write(temp.path().join("request.json"), json).map_err(safe_io)?;
    let child = tokio::process::Command::new(powershell)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Sta",
            "-EncodedCommand",
            &encoded,
        ])
        .current_dir(temp.path())
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "Не удалось запустить локальный адаптер Microsoft Office.")?;
    let _job = crate::checks::Job::attach(&child)?;
    let status = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err("Операция Office отменена.".into()),
        result = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output()) => {
            result.map_err(|_| "Microsoft Office не ответил за 60 секунд. Проверьте запуск Office и открытые диалоги.")?
                .map_err(safe_io)?.status
        }
    };
    if !status.success() {
        let result = std::fs::read_to_string(temp.path().join("error.txt")).unwrap_or_default();
        let result = result.trim();
        return Err(format!("Операция Microsoft Office не выполнена ({result}). Проверьте установку Office и формат исходника."));
    }
    let extension = if action == "export_pdf" {
        "pdf"
    } else {
        format
    };
    artifact_bytes(
        &std::fs::canonicalize(temp.path().join(format!("output.{extension}"))).map_err(safe_io)?,
    )
}

#[cfg(not(windows))]
async fn convert(
    _format: &str,
    _action: &str,
    _input: Option<&[u8]>,
    _request: Value,
    _cancel: &CancellationToken,
) -> Result<Vec<u8>, String> {
    Err("Office требует Microsoft Office для Windows.".into())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn office_snapshot_respects_the_windows_zone_marker() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("document.docx");
        std::fs::write(&file, b"PK\x03\x04 fixture").unwrap();
        let file = std::fs::canonicalize(file).unwrap();
        assert!(snapshot_file(&file).is_ok());

        let mut zone = file.as_os_str().to_os_string();
        zone.push(":Zone.Identifier");
        std::fs::write(zone, "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        assert!(snapshot_file(&file)
            .unwrap_err()
            .contains("меткой зоны Windows"));
    }
}
