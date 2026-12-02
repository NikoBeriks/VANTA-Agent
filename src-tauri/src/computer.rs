use serde::Serialize;
use std::{
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows::{
    core::{BOOL, BSTR},
    Win32::{
        Foundation::{CloseHandle, FILETIME, HWND, LPARAM, RECT},
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
                COINIT_MULTITHREADED, SAFEARRAY,
            },
            Ole::{
                SafeArrayDestroy, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound,
                SafeArrayGetUBound, SafeArrayGetVartype,
            },
            Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
            Variant::VT_I4,
        },
        UI::{
            Accessibility::{
                CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationInvokePattern,
                IUIAutomationValuePattern, UIA_InvokePatternId, UIA_ValuePatternId,
            },
            WindowsAndMessaging::{
                EnumWindows, GetAncestor, GetShellWindow, GetWindowRect, GetWindowTextW,
                GetWindowThreadProcessId, IsWindow, IsWindowVisible, GA_ROOT,
            },
        },
    },
};

#[path = "computer/display.rs"]
pub mod display;
#[path = "computer/input.rs"]
pub mod input;

const MAX_WINDOWS: usize = 180;
const MAX_ELEMENTS: usize = 160;
const MAX_DEPTH: u8 = 8;
const WALK_TIME: Duration = Duration::from_secs(3);
const OPERATION_TIME: Duration = Duration::from_secs(8);
static UIA_BUSY: AtomicBool = AtomicBool::new(false);
const STALE_WINDOW: &str = "Выбранное окно больше недоступно. Выберите его заново";
const STALE_ELEMENT: &str = "Элемент не найден в выбранном окне. Обновите дерево";

#[derive(Debug, Serialize)]
pub struct Window {
    pub handle: String,
    pub pid: u32,
    pub title: String,
}

#[derive(Clone)]
pub struct Target {
    handle: usize,
    pid: u32,
    created: u64,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub elements: Vec<Element>,
    pub truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct Element {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub automation_id: String,
    pub depth: u8,
    pub enabled: bool,
    pub can_invoke: bool,
    pub can_set_value: bool,
    pub bounds: Option<[i32; 4]>,
    pub center: Option<[i32; 2]>,
}

pub fn list_windows() -> Result<Vec<Window>, String> {
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
        // EnumWindows calls back synchronously before the borrowed vector leaves scope.
        let windows = unsafe { &mut *(data.0 as *mut Vec<Window>) };
        if windows.len() < MAX_WINDOWS {
            if let Some(pid) = window_owner(hwnd) {
                let mut title = [0; 257];
                let copied = unsafe { GetWindowTextW(hwnd, &mut title) };
                if copied > 0 {
                    windows.push(Window {
                        handle: format!("{:x}", hwnd.0 as usize),
                        pid,
                        title: String::from_utf16_lossy(&title[..copied as usize]),
                    });
                }
            }
        }
        true.into()
    }

    let mut windows = Vec::new();
    unsafe {
        EnumWindows(
            Some(collect),
            LPARAM((&mut windows as *mut Vec<Window>) as isize),
        )
    }
    .map_err(|_| "Не удалось получить список окон Windows".to_string())?;
    Ok(windows)
}

pub fn select_window(handle: &str, pid: u32) -> Result<Target, String> {
    let handle = usize::from_str_radix(handle, 16).map_err(|_| STALE_WINDOW.to_string())?;
    let hwnd = HWND(handle as *mut c_void);
    if window_owner(hwnd) != Some(pid) {
        return Err(STALE_WINDOW.into());
    }
    let created = process_creation(pid).ok_or(STALE_WINDOW)?;
    Ok(Target {
        handle,
        pid,
        created,
    })
}

pub async fn inspect(target: &Target) -> Result<Snapshot, String> {
    with_uia(target, |session| {
        let mut elements = Vec::new();
        let truncated = session.walk(|control, depth| {
            let Some(id) = runtime_id(control) else {
                return Ok(false);
            };
            let enabled = interactive(control);
            let name = label(unsafe { control.CurrentName() });
            let kind = label(unsafe { control.CurrentLocalizedControlType() });
            let automation_id = label(unsafe { control.CurrentAutomationId() });
            let can_invoke = enabled && depth != 0 && invoke_pattern(control).is_some();
            let can_set_value = enabled && depth != 0 && value_pattern(control).is_some();
            let bounds = enabled
                .then(|| unsafe { control.CurrentBoundingRectangle() }.ok())
                .flatten()
                .filter(|rect| rect.left < rect.right && rect.top < rect.bottom)
                .map(|rect| [rect.left, rect.top, rect.right, rect.bottom]);
            let center = bounds.map(|[l, t, r, b]| [(l + r) / 2, (t + b) / 2]);
            elements.push(Element {
                id,
                name,
                kind,
                automation_id,
                depth,
                enabled,
                can_invoke,
                can_set_value,
                bounds,
                center,
            });
            Ok(false)
        })?;
        Ok(Snapshot {
            elements,
            truncated,
        })
    })
    .await
}

pub async fn find_controls(target: &Target, query: &str) -> Result<Snapshot, String> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() || needle.len() > 200 {
        return Err("Укажите непустой текст поиска элемента (до 200 байт)".into());
    }
    let full = inspect(target).await?;
    let elements = full
        .elements
        .into_iter()
        .filter(|el| {
            el.name.to_lowercase().contains(&needle)
                || el.kind.to_lowercase().contains(&needle)
                || el.automation_id.to_lowercase().contains(&needle)
        })
        .collect();
    Ok(Snapshot {
        elements,
        truncated: full.truncated,
    })
}

pub async fn invoke(target: &Target, id: &str) -> Result<(), String> {
    act(target, id, |control| {
        let pattern =
            invoke_pattern(control).ok_or("Элемент не поддерживает нажатие через UI Automation")?;
        unsafe { pattern.Invoke() }
            .map_err(|_| "Windows не подтвердила нажатие. Обновите дерево перед повтором".into())
    })
    .await
}

pub async fn set_value(target: &Target, id: &str, value: String) -> Result<(), String> {
    if value.len() > 8192 || value.contains('\0') {
        return Err("Поле принимает до 8192 байт текста без нулевых символов".into());
    }
    act(target, id, move |control| {
        let pattern = value_pattern(control)
            .ok_or("Поле недоступно для редактирования через UI Automation")?;
        unsafe { pattern.SetValue(&BSTR::from(value.as_str())) }
            .map_err(|_| "Windows не подтвердила ввод. Обновите дерево перед повтором".into())
    })
    .await
}

async fn act(
    target: &Target,
    id: &str,
    action: impl Fn(&IUIAutomationElement) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 256
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'-' | b'.'))
    {
        return Err(STALE_ELEMENT.into());
    }
    let id = id.to_owned();
    with_uia(target, move |session| {
        let mut found = false;
        session.walk(|control, depth| {
            if depth == 0 || runtime_id(control).as_deref() != Some(&id) {
                return Ok(false);
            }
            session.target.validate()?;
            if !session.owns(control) || !interactive(control) {
                return Err(
                    "Элемент скрыт, недоступен или больше не принадлежит выбранному окну".into(),
                );
            }
            if Instant::now() >= session.deadline {
                return Err(STALE_ELEMENT.into());
            }
            action(control)?;
            found = true;
            Ok(true)
        })?;
        if !found {
            return Err(STALE_ELEMENT.into());
        }
        Ok(())
    })
    .await
}

async fn with_uia<T: Send + 'static>(
    target: &Target,
    operation: impl FnOnce(&Session) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let target = target.clone();
    let deadline = Instant::now() + OPERATION_TIME;
    let operation = tokio::task::spawn_blocking(move || {
        let _busy = BusyGuard::acquire()?;
        if Instant::now() >= deadline {
            return Err("Истекло время операции Windows".into());
        }
        target.validate()?;
        // UI Automation's apartment never runs on the Tauri window-owning thread.
        let _com = ComGuard::initialize()?;
        let api = connect_uia().map_err(|_| "Windows UI Automation недоступна".to_string())?;
        operation(&Session {
            target,
            api,
            deadline,
        })
    });
    tokio::time::timeout(OPERATION_TIME, operation)
        .await
        .map_err(|_| "Windows не успела ответить. Обновите дерево перед повтором".to_string())?
        .map_err(|_| "Поток Windows UI Automation завершился с ошибкой".to_string())?
}

fn connect_uia() -> windows::core::Result<IUIAutomation2> {
    unsafe {
        let api: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        api.SetAutoSetFocus(false)?;
        api.SetConnectionTimeout(1500)?;
        api.SetTransactionTimeout(1200)?;
        Ok(api)
    }
}
struct Session {
    target: Target,
    api: IUIAutomation2,
    deadline: Instant,
}

impl Session {
    fn walk(
        &self,
        mut visitor: impl FnMut(&IUIAutomationElement, u8) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let hwnd = self.target.hwnd();
        let (root, walker) = unsafe {
            (
                self.api.ElementFromHandle(hwnd),
                self.api.ControlViewWalker(),
            )
        };
        let root = root.map_err(|_| STALE_WINDOW)?;
        if !self.owns(&root) {
            return Err(STALE_WINDOW.into());
        }
        let walker = walker.map_err(|_| "Дерево Windows UI Automation недоступно".to_string())?;
        let deadline = (Instant::now() + WALK_TIME).min(self.deadline);
        let mut stack = vec![(root, 0)];
        let mut inspected = 0;
        let mut truncated = false;
        while let Some((element, depth)) = stack.pop() {
            if inspected >= MAX_ELEMENTS || Instant::now() >= deadline {
                return Ok(true);
            }
            inspected += 1;
            if depth > 0 {
                // UI Automation returns a null pointer at the end of a sibling chain.
                if let Ok(sibling) = unsafe { walker.GetNextSiblingElement(&element) } {
                    stack.push((sibling, depth));
                }
            }
            if !self.owns(&element) {
                continue;
            }
            if visitor(&element, depth)? {
                return Ok(truncated);
            }
            if let Ok(child) = unsafe { walker.GetFirstChildElement(&element) } {
                if depth < MAX_DEPTH {
                    stack.push((child, depth + 1));
                } else {
                    truncated = true;
                }
            }
        }
        Ok(truncated)
    }

    fn owns(&self, control: &IUIAutomationElement) -> bool {
        unsafe {
            control
                .CurrentProcessId()
                .ok()
                .and_then(|pid| u32::try_from(pid).ok())
                == Some(self.target.pid)
                && control
                    .CurrentIsPassword()
                    .is_ok_and(|password| !password.as_bool())
                && control.CurrentNativeWindowHandle().is_ok_and(|handle| {
                    handle.0.is_null() || GetAncestor(handle, GA_ROOT) == self.target.hwnd()
                })
        }
    }
}

impl Target {
    pub fn title(&self) -> Result<String, String> {
        self.validate()?;
        let mut title = [0; 257];
        let length = unsafe { GetWindowTextW(self.hwnd(), &mut title) };
        Ok(String::from_utf16_lossy(&title[..length.max(0) as usize]))
    }

    pub fn bounds(&self) -> Result<[i32; 4], String> {
        self.validate()?;
        let mut rect = RECT::default();
        unsafe { GetWindowRect(self.hwnd(), &mut rect) }
            .map_err(|_| "Не удалось получить границы выбранного окна".to_string())?;
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return Err("Выбранное окно свёрнуто или не имеет видимых границ".into());
        }
        Ok([rect.left, rect.top, rect.right, rect.bottom])
    }

    fn hwnd(&self) -> HWND {
        HWND(self.handle as *mut c_void)
    }

    fn validate(&self) -> Result<(), String> {
        if window_owner(self.hwnd()) != Some(self.pid)
            || process_creation(self.pid) != Some(self.created)
        {
            return Err(STALE_WINDOW.into());
        }
        Ok(())
    }
}

struct ComGuard;

impl ComGuard {
    fn initialize() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|_| "Не удалось инициализировать Windows UI Automation".to_string())?;
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct BusyGuard;

impl BusyGuard {
    fn acquire() -> Result<Self, String> {
        UIA_BUSY
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| Self)
            .map_err(|_| "Предыдущая операция Windows ещё выполняется".to_string())
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        UIA_BUSY.store(false, Ordering::Release);
    }
}

fn window_owner(hwnd: HWND) -> Option<u32> {
    let mut pid = 0;
    unsafe {
        if hwnd.0.is_null()
            || !IsWindow(Some(hwnd)).as_bool()
            || !IsWindowVisible(hwnd).as_bool()
            || GetAncestor(hwnd, GA_ROOT) != hwnd
            || GetShellWindow() == hwnd
            || GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0
            || pid == std::process::id()
        {
            return None;
        }
    }
    (pid != 0).then_some(pid)
}

fn process_creation(pid: u32) -> Option<u64> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let result = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
        let _ = CloseHandle(process);
        result.ok()?;
        Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

fn label(value: windows::core::Result<BSTR>) -> String {
    value.ok().map_or_else(String::new, |value| {
        value.to_string().chars().take(240).collect()
    })
}

fn interactive(control: &IUIAutomationElement) -> bool {
    unsafe {
        control
            .CurrentIsEnabled()
            .is_ok_and(|enabled| enabled.as_bool())
            && control
                .CurrentIsOffscreen()
                .is_ok_and(|offscreen| !offscreen.as_bool())
    }
}

fn invoke_pattern(control: &IUIAutomationElement) -> Option<IUIAutomationInvokePattern> {
    unsafe { control.GetCurrentPatternAs(UIA_InvokePatternId).ok() }
}

fn value_pattern(control: &IUIAutomationElement) -> Option<IUIAutomationValuePattern> {
    unsafe {
        let pattern: IUIAutomationValuePattern =
            control.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
        if pattern.CurrentIsReadOnly().ok()?.as_bool() {
            return None;
        }
        Some(pattern)
    }
}

struct RuntimeArray(*mut SAFEARRAY);

impl Drop for RuntimeArray {
    fn drop(&mut self) {
        let _ = unsafe { SafeArrayDestroy(self.0) };
    }
}

fn runtime_id(control: &IUIAutomationElement) -> Option<String> {
    // UI Automation exposes element identity as a one-dimensional array of 32-bit integers.
    unsafe {
        let pointer = control.GetRuntimeId().ok()?;
        if pointer.is_null() {
            return None;
        }
        let array = RuntimeArray(pointer);
        if SafeArrayGetDim(array.0) != 1
            || SafeArrayGetVartype(array.0).ok()? != VT_I4
            || (*array.0).cbElements as usize != std::mem::size_of::<i32>()
        {
            return None;
        }
        let begin = SafeArrayGetLBound(array.0, 1).ok()?;
        let end = SafeArrayGetUBound(array.0, 1).ok()?;
        if !(0..22).contains(&end.checked_sub(begin)?) {
            return None;
        }
        let mut id = String::new();
        for index in begin..=end {
            let mut value = 0i32;
            SafeArrayGetElement(array.0, &index, (&mut value as *mut i32).cast()).ok()?;
            if !id.is_empty() {
                id.push('.');
            }
            id.push_str(&value.to_string());
        }
        Some(id)
    }
}

#[cfg(test)]
#[path = "computer/tests.rs"]
mod tests;
