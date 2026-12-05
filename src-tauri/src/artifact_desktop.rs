use super::{Desktop, Workspace};
use serde::Deserialize;
use std::path::Path;
use tauri::State;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Open,
    Save,
    Reveal,
}

#[tauri::command]
pub async fn artifact_action(
    id: String,
    path: String,
    action: Action,
    state: State<'_, Desktop>,
) -> Result<String, String> {
    let store = &state.store;
    let run = store.get_run(&id)?;
    if run.status == "running" || !run.changes.iter().any(|change| change.path == path && change.produced_file()) {
        return Err("Файл отсутствует среди сохранённых результатов задачи".into());
    }
    let managed = run.managed_workspace.then(|| store.managed_workspace(&id, false)).transpose()?;
    let settings = store.settings()?.0;
    let authorized = managed.as_ref().map_or(settings.workspace.as_str(), |area| area.path.as_str());
    if authorized != run.workspace {
        return Err("Выберите рабочую папку этой задачи".into());
    }
    let workspace = Workspace::new(authorized)?;
    let mut artifact = workspace.open_artifact(&path)?;
    match action {
        Action::Reveal => {
            open_in_windows(artifact.path().parent().ok_or("Папка файла не найдена")?)?;
            Ok("Расположение файла открыто".into())
        }
        Action::Open => {
            let extension = artifact.path().extension().and_then(|part| part.to_str()).unwrap_or_default().to_ascii_lowercase();
            if !matches!(extension.as_str(), "txt" | "md" | "json" | "csv" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "pdf" | "docx" | "xlsx" | "pptx") {
                return Err("Для этого типа файла выберите расположение или сохраните копию".into());
            }
            open_in_windows(artifact.path())?;
            Ok("Файл открыт".into())
        }
        Action::Save => {
            let name = artifact.path().file_name().and_then(|part| part.to_str()).ok_or("Недопустимое имя файла")?;
            let destination = rfd::AsyncFileDialog::new().set_title("Сохранить копию результата").set_file_name(name).save_file().await;
            let Some(destination) = destination else { return Ok(String::new()) };
            artifact.save_copy(destination.path())?;
            Ok("Копия сохранена".into())
        }
    }
}

fn open_in_windows(path: &Path) -> Result<(), String> {
    use std::{os::windows::ffi::OsStrExt, ptr::null};
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let prefix: Vec<u16> = r"\\?\".encode_utf16().collect();
    let wide: Vec<u16> = wide.strip_prefix(prefix.as_slice()).unwrap_or(&wide).iter().copied().chain([0]).collect();
    let result = unsafe { ShellExecuteW(std::ptr::null_mut(), null(), wide.as_ptr(), null(), null(), SW_SHOWNORMAL) };
    if result as isize <= 32 {
        return Err("Windows не удалось открыть результат".into());
    }
    Ok(())
}
