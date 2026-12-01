use giga_harness::store;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const OWNER_FILE: &str = "desktop.owner.json";
const LOG_FILE: &str = "startup.log";
const MAX_LOG_BYTES: u64 = 256 * 1024;
const LOCK_RETRY_WINDOW: Duration = Duration::from_millis(1600);
const LOCK_RETRY_STEP: Duration = Duration::from_millis(80);

static WINDOW_READY: AtomicBool = AtomicBool::new(false);
static LOG_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OwnerMeta {
    pub pid: u32,
    pub desktop: String,
    pub exe: String,
    pub workspace: String,
    pub hwnd: Option<isize>,
    pub started_ms: u128,
}

pub struct InstanceGuard {
    _lock: File,
    meta_path: PathBuf,
    meta: OwnerMeta,
}

impl InstanceGuard {
    pub fn set_hwnd(&mut self, hwnd: isize) {
        self.meta.hwnd = Some(hwnd);
        if let Ok(json) = serde_json::to_vec_pretty(&self.meta) {
            let _ = fs::write(&self.meta_path, json);
        }
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if let Ok(raw) = fs::read(&self.meta_path) {
            if let Ok(meta) = serde_json::from_slice::<OwnerMeta>(&raw) {
                if meta.pid == std::process::id() {
                    let _ = fs::remove_file(&self.meta_path);
                }
            }
        }
    }
}

pub enum InstanceOutcome {
    Acquired(InstanceGuard),
    ExistingHandled,
}

pub fn init_diagnostics(root: &Path) {
    let path = root.join(LOG_FILE);
    if let Ok(mut guard) = LOG_PATH.lock() {
        *guard = Some(path.clone());
    }
    install_panic_hook(path);
}

pub fn mark_window_ready() {
    WINDOW_READY.store(true, Ordering::SeqCst);
}

pub fn log_message(message: &str) {
    let path = LOG_PATH
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .or_else(|| store::default_dir().ok().map(|d| d.join(LOG_FILE)))
        .unwrap_or_else(|| std::env::temp_dir().join("giga-harness-startup.log"));
    write_log(&path, message);
}

fn write_log(path: &Path, message: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() > MAX_LOG_BYTES {
            let _ = fs::remove_file(path);
        }
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let desktop = current_desktop_name();
        let _ = writeln!(
            file,
            "[{secs}] pid={} desktop={desktop}: {message}",
            std::process::id()
        );
    }
}

fn install_panic_hook(log_path: PathBuf) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Неизвестная паника".into()
        };
        let msg = format!("PANIC at {location}: {payload}");
        write_log(&log_path, &msg);
        if !WINDOW_READY.load(Ordering::SeqCst) {
            show_error_dialog(
                "Giga Harness — ошибка запуска",
                &format!(
                    "Не удалось открыть окно Giga Harness:\n{payload}\n\nЖурнал: {}",
                    log_path.display()
                ),
            );
        }
        prev(info);
    }));
}

pub fn dialogs_enabled() -> bool {
    std::env::var_os("GIGA_HARNESS_NO_DIALOG")
        .and_then(|v| v.into_string().ok())
        .as_deref()
        != Some("1")
}

pub fn report_fatal(title: &str, message: &str) {
    log_message(message);
    show_error_dialog(title, message);
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

pub fn acquire_instance(
    root: &Path,
    workspace_arg: Option<&str>,
) -> Result<InstanceOutcome, String> {
    fs::create_dir_all(root).map_err(|e| format!("Не удалось создать папку профиля: {e}"))?;
    let lock_path = root.join("desktop.lock");
    let meta_path = root.join(OWNER_FILE);
    let current_desktop = current_desktop_name();
    let current_exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let started = Instant::now();
    let deadline = started + LOCK_RETRY_WINDOW;
    loop {
        match store::lease_file(&lock_path) {
            Ok(lock_file) => {
                let meta = OwnerMeta {
                    pid: std::process::id(),
                    desktop: current_desktop,
                    exe: current_exe,
                    workspace: workspace_arg.unwrap_or_default().to_owned(),
                    hwnd: None,
                    started_ms: now_ms(),
                };
                if let Ok(bytes) = serde_json::to_vec_pretty(&meta) {
                    let _ = fs::write(&meta_path, bytes);
                }
                write_log(&root.join(LOG_FILE), "Запуск: блокировка профиля получена");
                return Ok(InstanceOutcome::Acquired(InstanceGuard {
                    _lock: lock_file,
                    meta_path,
                    meta,
                }));
            }
            Err(err) => {
                if let Some(meta) = read_owner_meta(&meta_path) {
                    if meta.pid != std::process::id() && is_giga_harness_pid(meta.pid) {
                        if meta.desktop.eq_ignore_ascii_case(&current_desktop) {
                            if let Some(hwnd) = find_window_for_pid(meta.pid, meta.hwnd) {
                                activate_window(hwnd, meta.pid);
                                write_log(
                                    &root.join(LOG_FILE),
                                    &format!("Активировано уже открытое окно (PID={})", meta.pid),
                                );
                                if let Some(requested) = workspace_arg {
                                    if !requested.is_empty()
                                        && !meta.workspace.is_empty()
                                        && !requested.eq_ignore_ascii_case(&meta.workspace)
                                    {
                                        show_info_dialog(
                                            "Giga Harness уже открыт",
                                            &format!(
                                                "Приложение уже запущено (PID {}, папка: {}).\nЗакройте текущее окно или переключите рабочую папку в настройках.",
                                                meta.pid, meta.workspace
                                            ),
                                        );
                                    }
                                }
                                return Ok(InstanceOutcome::ExistingHandled);
                            }
                            if Instant::now() >= deadline {
                                return handle_stuck_same_desktop(
                                    &lock_path,
                                    &meta_path,
                                    &meta,
                                    &current_desktop,
                                    &current_exe,
                                    workspace_arg,
                                );
                            }
                        } else if started.elapsed() >= Duration::from_millis(250) {
                            // Cross-desktop instance (e.g. background agent desktop holding the shared lock).
                            return handle_cross_desktop_conflict(
                                &lock_path,
                                &meta_path,
                                &meta,
                                &current_desktop,
                                &current_exe,
                                workspace_arg,
                            );
                        }
                    }
                } else if let Some((pid, hwnd)) = find_any_giga_window_on_current_desktop() {
                    if pid != std::process::id() {
                        activate_window(hwnd, pid);
                        write_log(
                            &root.join(LOG_FILE),
                            &format!("Активировано окно без файла владельца (PID={pid})"),
                        );
                        return Ok(InstanceOutcome::ExistingHandled);
                    }
                }

                if Instant::now() >= deadline {
                    return Err(format!(
                        "Не удалось получить блокировку профиля ({}): {err}\n\nПроверьте, что нет фонового процесса giga-harness.exe или другой программы, удерживающей файл.",
                        lock_path.display()
                    ));
                }
                std::thread::sleep(LOCK_RETRY_STEP);
            }
        }
    }
}

fn read_owner_meta(path: &Path) -> Option<OwnerMeta> {
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn handle_stuck_same_desktop(
    lock_path: &Path,
    meta_path: &Path,
    meta: &OwnerMeta,
    current_desktop: &str,
    current_exe: &str,
    workspace_arg: Option<&str>,
) -> Result<InstanceOutcome, String> {
    if let Some(hwnd) = find_window_for_pid(meta.pid, meta.hwnd) {
        activate_window(hwnd, meta.pid);
        return Ok(InstanceOutcome::ExistingHandled);
    }
    if !dialogs_enabled() {
        return Err(format!(
            "Процесс Giga Harness (PID {}) удерживает desktop.lock на рабочем столе {}, но главное окно не найдено.",
            meta.pid, meta.desktop
        ));
    }
    let question = format!(
        "Фоновый процесс Giga Harness (PID {}) уже удерживает профиль, но его окно не отвечает или не было создано.\n\nЗавершить зависший процесс и открыть Giga Harness заново?",
        meta.pid
    );
    if ask_yes_no_dialog("Giga Harness уже запущен без окна", &question) {
        terminate_and_reacquire(
            lock_path,
            meta_path,
            meta.pid,
            current_desktop,
            current_exe,
            workspace_arg,
        )
    } else {
        Ok(InstanceOutcome::ExistingHandled)
    }
}

fn handle_cross_desktop_conflict(
    lock_path: &Path,
    meta_path: &Path,
    meta: &OwnerMeta,
    current_desktop: &str,
    current_exe: &str,
    workspace_arg: Option<&str>,
) -> Result<InstanceOutcome, String> {
    if !dialogs_enabled() {
        return Err(format!(
            "Другой экземпляр Giga Harness (PID {}) запущен на другом рабочем столе ({}) и удерживает {}.",
            meta.pid,
            meta.desktop,
            lock_path.display()
        ));
    }
    let question = format!(
        "Другой экземпляр Giga Harness (PID {}) уже запущен на другом рабочем столе ({}) и блокирует запуск в текущем рабочем столе ({}).\n\nЗавершить фоновый экземпляр и открыть окно здесь?",
        meta.pid, meta.desktop, current_desktop
    );
    if ask_yes_no_dialog("Giga Harness запущен в другом рабочем столе", &question) {
        terminate_and_reacquire(
            lock_path,
            meta_path,
            meta.pid,
            current_desktop,
            current_exe,
            workspace_arg,
        )
    } else {
        Ok(InstanceOutcome::ExistingHandled)
    }
}

fn terminate_and_reacquire(
    lock_path: &Path,
    meta_path: &Path,
    old_pid: u32,
    current_desktop: &str,
    current_exe: &str,
    workspace_arg: Option<&str>,
) -> Result<InstanceOutcome, String> {
    terminate_giga_harness_pid(old_pid)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match store::lease_file(lock_path) {
            Ok(lock_file) => {
                let meta = OwnerMeta {
                    pid: std::process::id(),
                    desktop: current_desktop.to_owned(),
                    exe: current_exe.to_owned(),
                    workspace: workspace_arg.unwrap_or_default().to_owned(),
                    hwnd: None,
                    started_ms: now_ms(),
                };
                if let Ok(bytes) = serde_json::to_vec_pretty(&meta) {
                    let _ = fs::write(meta_path, bytes);
                }
                log_message(&format!(
                    "Фоновый экземпляр PID={old_pid} завершён; запуск продолжен"
                ));
                return Ok(InstanceOutcome::Acquired(InstanceGuard {
                    _lock: lock_file,
                    meta_path: meta_path.to_path_buf(),
                    meta,
                }));
            }
            Err(err) if Instant::now() >= deadline => {
                return Err(format!(
                    "Не удалось освободить блокировку после завершения PID {old_pid}: {err}"
                ));
            }
            Err(_) => std::thread::sleep(LOCK_RETRY_STEP),
        }
    }
}

#[cfg(windows)]
pub fn ensure_window_visible(window: &tauri::WebviewWindow) -> Option<isize> {
    use windows::Win32::{
        Foundation::{HWND, RECT},
        Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, MONITORINFO,
            MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY,
        },
        UI::WindowsAndMessaging::{
            GetWindowRect, IsIconic, IsWindowVisible, SetForegroundWindow, SetWindowPos,
            ShowWindow, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_RESTORE, SW_SHOWNORMAL,
        },
    };

    let hwnd_raw = window.hwnd().ok()?;
    let hwnd = HWND(hwnd_raw.0);
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
            let target_monitor = if monitor.is_invalid() {
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY)
            } else {
                monitor
            };
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(target_monitor, &mut info).as_bool() {
                let work = info.rcWork;
                let width = rect.right - rect.left;
                let height = rect.bottom - rect.top;
                let work_w = (work.right - work.left).max(400);
                let work_h = (work.bottom - work.top).max(300);
                let out_of_bounds = monitor.is_invalid()
                    || width < 200
                    || height < 200
                    || rect.left < work.left
                    || rect.top < work.top
                    || rect.right > work.right
                    || rect.bottom > work.bottom;
                if out_of_bounds {
                    let clamped_w = width.clamp(820.min(work_w), work_w);
                    let clamped_h = height.clamp(600.min(work_h), work_h);
                    let x = work.left + ((work_w - clamped_w) / 2).max(0);
                    let y = work.top + ((work_h - clamped_h) / 2).max(0);
                    let flags = if clamped_w != width || clamped_h != height {
                        SWP_NOZORDER | SWP_NOACTIVATE
                    } else {
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
                    };
                    let _ = SetWindowPos(hwnd, None, x, y, clamped_w, clamped_h, flags);
                }
            }
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        }
        let _ = SetForegroundWindow(hwnd);
    }
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    Some(hwnd_raw.0 as isize)
}

#[cfg(not(windows))]
pub fn ensure_window_visible(window: &tauri::WebviewWindow) -> Option<isize> {
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    None
}

#[cfg(windows)]
fn current_desktop_name() -> String {
    use windows::Win32::{
        Foundation::HANDLE,
        System::{
            StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_NAME},
            Threading::GetCurrentThreadId,
        },
    };
    unsafe {
        let Ok(hdesk) = GetThreadDesktop(GetCurrentThreadId()) else {
            return "unknown".into();
        };
        let mut buf = [0u16; 256];
        let mut needed = 0u32;
        if GetUserObjectInformationW(
            HANDLE(hdesk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        )
        .is_ok()
        {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let name = String::from_utf16_lossy(&buf[..len]);
            if !name.is_empty() {
                return name;
            }
        }
    }
    "unknown".into()
}

#[cfg(not(windows))]
fn current_desktop_name() -> String {
    "default".into()
}

#[cfg(windows)]
fn is_giga_harness_pid(pid: u32) -> bool {
    use windows::core::PWSTR;
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    };
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        Path::new(&path)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("giga-harness.exe"))
    }
}

#[cfg(not(windows))]
fn is_giga_harness_pid(_: u32) -> bool {
    false
}

#[cfg(windows)]
fn terminate_giga_harness_pid(pid: u32) -> Result<(), String> {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE,
        },
    };
    if !is_giga_harness_pid(pid) {
        return Err(format!("Процесс PID {pid} не является giga-harness.exe"));
    }
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid)
            .map_err(|e| format!("Не удалось открыть процесс PID {pid}: {e}"))?;
        let term = TerminateProcess(handle, 1);
        if term.is_ok() {
            let _ = WaitForSingleObject(handle, 3000);
        }
        let _ = CloseHandle(handle);
        term.map_err(|e| format!("Не удалось завершить процесс PID {pid}: {e}"))
    }
}

#[cfg(not(windows))]
fn terminate_giga_harness_pid(_: u32) -> Result<(), String> {
    Err("Не поддерживается вне Windows".into())
}

#[cfg(windows)]
fn find_window_for_pid(target_pid: u32, hint_hwnd: Option<isize>) -> Option<isize> {
    use std::ffi::c_void;
    use windows::core::BOOL;
    use windows::Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
        },
    };

    if let Some(raw) = hint_hwnd {
        let hwnd = HWND(raw as *mut c_void);
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == target_pid {
                    return Some(raw);
                }
            }
        }
    }

    struct Search {
        pid: u32,
        found: Option<isize>,
    }
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = &mut *(lparam.0 as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == state.pid {
            let mut cls = [0u16; 128];
            let cls_len = GetClassNameW(hwnd, &mut cls);
            let cls_name = String::from_utf16_lossy(&cls[..cls_len.max(0) as usize]);
            let mut title = [0u16; 128];
            let title_len = GetWindowTextW(hwnd, &mut title);
            let title_str = String::from_utf16_lossy(&title[..title_len.max(0) as usize]);
            if cls_name == "Tauri Window" || title_str == "Giga Harness" {
                state.found = Some(hwnd.0 as isize);
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let mut search = Search {
        pid: target_pid,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut search as *mut _ as isize));
    }
    search.found
}

#[cfg(not(windows))]
fn find_window_for_pid(_: u32, _: Option<isize>) -> Option<isize> {
    None
}

#[cfg(windows)]
fn find_any_giga_window_on_current_desktop() -> Option<(u32, isize)> {
    use windows::core::BOOL;
    use windows::Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId,
        },
    };
    struct Search {
        found: Option<(u32, isize)>,
    }
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = &mut *(lparam.0 as *mut Search);
        let mut cls = [0u16; 128];
        let cls_len = GetClassNameW(hwnd, &mut cls);
        let cls_name = String::from_utf16_lossy(&cls[..cls_len.max(0) as usize]);
        let mut title = [0u16; 128];
        let title_len = GetWindowTextW(hwnd, &mut title);
        let title_str = String::from_utf16_lossy(&title[..title_len.max(0) as usize]);
        if cls_name == "Tauri Window" && title_str == "Giga Harness" {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if is_giga_harness_pid(pid) {
                state.found = Some((pid, hwnd.0 as isize));
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut search = Search { found: None };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut search as *mut _ as isize));
    }
    search.found
}

#[cfg(not(windows))]
fn find_any_giga_window_on_current_desktop() -> Option<(u32, isize)> {
    None
}

#[cfg(windows)]
fn activate_window(hwnd_raw: isize, target_pid: u32) {
    use std::ffi::c_void;
    use windows::Win32::{
        Foundation::HWND,
        System::Threading::{AttachThreadInput, GetCurrentThreadId},
        UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, BringWindowToTop, GetForegroundWindow,
            GetWindowThreadProcessId, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE,
            SW_SHOW,
        },
    };
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut c_void);
        let _ = AllowSetForegroundWindow(target_pid);
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let cur_tid = GetCurrentThreadId();
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
}

#[cfg(not(windows))]
fn activate_window(_: isize, _: u32) {}

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn show_error_dialog(title: &str, message: &str) {
    if !dialogs_enabled() {
        return;
    }
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    };
    let w_title = to_wide(title);
    let w_msg = to_wide(message);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(w_msg.as_ptr()),
            PCWSTR(w_title.as_ptr()),
            MB_OK | MB_ICONERROR | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

#[cfg(not(windows))]
fn show_error_dialog(_: &str, _: &str) {}

#[cfg(windows)]
fn show_info_dialog(title: &str, message: &str) {
    if !dialogs_enabled() {
        return;
    }
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    };
    let w_title = to_wide(title);
    let w_msg = to_wide(message);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(w_msg.as_ptr()),
            PCWSTR(w_title.as_ptr()),
            MB_OK | MB_ICONINFORMATION | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

#[cfg(not(windows))]
fn show_info_dialog(_: &str, _: &str) {}

#[cfg(windows)]
fn ask_yes_no_dialog(title: &str, message: &str) -> bool {
    if !dialogs_enabled() {
        return false;
    }
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON1, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
    };
    let w_title = to_wide(title);
    let w_msg = to_wide(message);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(w_msg.as_ptr()),
            PCWSTR(w_title.as_ptr()),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON1 | MB_TOPMOST | MB_SETFOREGROUND,
        ) == IDYES
    }
}

#[cfg(not(windows))]
fn ask_yes_no_dialog(_: &str, _: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquires_and_cleans_up_owner_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = acquire_instance(dir.path(), Some("C:\\Work")).unwrap();
        let guard = match outcome {
            InstanceOutcome::Acquired(g) => g,
            InstanceOutcome::ExistingHandled => panic!("expected lock acquisition"),
        };
        let meta = read_owner_meta(&dir.path().join(OWNER_FILE)).expect("owner meta exists");
        assert_eq!(meta.pid, std::process::id());
        assert_eq!(meta.workspace, "C:\\Work");
        assert!(!meta.desktop.is_empty());
        drop(guard);
        assert!(!dir.path().join(OWNER_FILE).exists());
    }

    #[test]
    fn writes_startup_log_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join(LOG_FILE);
        write_log(&log, "test line");
        let text = fs::read_to_string(&log).unwrap();
        assert!(text.contains("test line"));
    }
}
