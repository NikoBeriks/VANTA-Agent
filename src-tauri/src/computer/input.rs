use super::{with_uia, Target, STALE_WINDOW};
use serde::Deserialize;
use std::{mem::size_of, os::windows::ffi::OsStringExt, path::PathBuf, process::Command};
use windows::Win32::{
    Foundation::POINT,
    System::SystemInformation::GetSystemDirectoryW,
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
            KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
            MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN,
            MOUSEEVENTF_RIGHTUP, MOUSEINPUT, VIRTUAL_KEY, VK_A, VK_BACK, VK_C, VK_CONTROL,
            VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LBUTTON, VK_LEFT, VK_LWIN,
            VK_MBUTTON, VK_MENU, VK_NEXT, VK_PRIOR, VK_RBUTTON, VK_RETURN, VK_RIGHT, VK_RWIN,
            VK_S, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP, VK_V, VK_Z,
        },
        WindowsAndMessaging::{
            GetAncestor, GetForegroundWindow, GetGUIThreadInfo, GetPhysicalCursorPos, IsIconic,
            SetForegroundWindow, SetPhysicalCursorPos, ShowWindowAsync, WindowFromPhysicalPoint,
            GA_ROOT, GUITHREADINFO, SW_RESTORE,
        },
    },
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    Tab,
    Enter,
    Escape,
    Backspace,
    Delete,
    Space,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

impl Key {
    fn virtual_key(self) -> (VIRTUAL_KEY, KEYBD_EVENT_FLAGS) {
        let vk = match self {
            Self::Tab => VK_TAB,
            Self::Enter => VK_RETURN,
            Self::Escape => VK_ESCAPE,
            Self::Backspace => VK_BACK,
            Self::Delete => VK_DELETE,
            Self::Space => VK_SPACE,
            Self::Left => VK_LEFT,
            Self::Right => VK_RIGHT,
            Self::Up => VK_UP,
            Self::Down => VK_DOWN,
            Self::Home => VK_HOME,
            Self::End => VK_END,
            Self::PageUp => VK_PRIOR,
            Self::PageDown => VK_NEXT,
        };
        let flags = match self {
            Self::Delete
            | Self::Left
            | Self::Right
            | Self::Up
            | Self::Down
            | Self::Home
            | Self::End
            | Self::PageUp
            | Self::PageDown => KEYEVENTF_EXTENDEDKEY,
            _ => KEYBD_EVENT_FLAGS::default(),
        };
        (vk, flags)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoordSpace {
    #[default]
    Physical,
    Image,
    Normalized,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyCombo {
    CtrlA,
    CtrlC,
    CtrlV,
    CtrlZ,
    CtrlS,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesktopInput {
    Focus,
    Move {
        x: i32,
        y: i32,
        #[serde(default)]
        coord_space: CoordSpace,
    },
    Click {
        x: i32,
        y: i32,
        #[serde(default)]
        coord_space: CoordSpace,
    },
    DoubleClick {
        x: i32,
        y: i32,
        #[serde(default)]
        coord_space: CoordSpace,
    },
    RightClick {
        x: i32,
        y: i32,
        #[serde(default)]
        coord_space: CoordSpace,
    },
    Key { key: Key },
    Text { text: String },
    Hotkey { combo: HotkeyCombo },
}

impl DesktopInput {
    pub fn validate(&self) -> Result<(), String> {
        if let Self::Text { text } = self {
            if text.is_empty()
                || text.encode_utf16().count() > 1024
                || text.chars().any(char::is_control)
            {
                return Err("Введите до 1024 единиц UTF-16 без управляющих символов".into());
            }
        }
        Ok(())
    }

    pub fn resolve_coordinates(self, images: &crate::vision::Images) -> Result<Self, String> {
        match self {
            Self::Move { x, y, coord_space } => {
                let (px, py) = images.resolve_snapshot_point(coord_space, x, y)?;
                Ok(Self::Move {
                    x: px,
                    y: py,
                    coord_space: CoordSpace::Physical,
                })
            }
            Self::Click { x, y, coord_space } => {
                let (px, py) = images.resolve_snapshot_point(coord_space, x, y)?;
                Ok(Self::Click {
                    x: px,
                    y: py,
                    coord_space: CoordSpace::Physical,
                })
            }
            Self::DoubleClick { x, y, coord_space } => {
                let (px, py) = images.resolve_snapshot_point(coord_space, x, y)?;
                Ok(Self::DoubleClick {
                    x: px,
                    y: py,
                    coord_space: CoordSpace::Physical,
                })
            }
            Self::RightClick { x, y, coord_space } => {
                let (px, py) = images.resolve_snapshot_point(coord_space, x, y)?;
                Ok(Self::RightClick {
                    x: px,
                    y: py,
                    coord_space: CoordSpace::Physical,
                })
            }
            other => Ok(other),
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum App {
    Notepad,
    Calculator,
}

impl App {
    pub fn label(self) -> &'static str {
        match self {
            Self::Notepad => "Блокнот",
            Self::Calculator => "Калькулятор",
        }
    }
}

pub fn launch(app: App) -> Result<(), String> {
    let mut system = [0; 1024];
    let size = unsafe { GetSystemDirectoryW(Some(&mut system)) } as usize;
    if size == 0 || size >= system.len() {
        return Err("Системная папка Windows недоступна".into());
    }
    let directory = PathBuf::from(std::ffi::OsString::from_wide(&system[..size]));
    let executable = match app {
        App::Notepad => "notepad.exe",
        App::Calculator => "calc.exe",
    };
    Command::new(directory.join(executable))
        .current_dir(directory)
        .spawn()
        .map(|_| ())
        .map_err(|_| format!("Не удалось запустить «{}»", app.label()))
}

pub async fn perform(target: &Target, input: DesktopInput) -> Result<(), String> {
    input.validate()?;
    with_uia(target, move |session| {
        if matches!(input, DesktopInput::Focus) {
            return focus(&session.target);
        }
        let is_keyboard = matches!(
            input,
            DesktopInput::Key { .. } | DesktopInput::Text { .. } | DesktopInput::Hotkey { .. }
        );
        if is_keyboard {
            focus(&session.target)?;
        }
        let events = match input {
            DesktopInput::Focus => unreachable!(),
            DesktopInput::Move { x, y, .. }
            | DesktopInput::Click { x, y, .. }
            | DesktopInput::DoubleClick { x, y, .. }
            | DesktopInput::RightClick { x, y, .. } => {
                let point = POINT { x, y };
                validate_point(session, point)?;
                ensure_idle_input()?;
                unsafe { SetPhysicalCursorPos(x, y) }
                    .map_err(|_| "Не удалось переместить указатель Windows")?;
                if matches!(input, DesktopInput::Move { .. }) {
                    return Ok(());
                }
                validate_point(session, point)?;
                let mut current = POINT::default();
                unsafe { GetPhysicalCursorPos(&mut current) }
                    .map_err(|_| "Не удалось сверить позицию указателя Windows")?;
                if current != point {
                    return Err("Положение указателя изменилось. Повторите действие".into());
                }
                let flags_list: &[windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS] =
                    match input {
                        DesktopInput::Click { .. } => {
                            &[MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP]
                        }
                        DesktopInput::DoubleClick { .. } => &[
                            MOUSEEVENTF_LEFTDOWN,
                            MOUSEEVENTF_LEFTUP,
                            MOUSEEVENTF_LEFTDOWN,
                            MOUSEEVENTF_LEFTUP,
                        ],
                        DesktopInput::RightClick { .. } => {
                            &[MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP]
                        }
                        _ => unreachable!(),
                    };
                flags_list
                    .iter()
                    .map(|&flags| INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dwFlags: flags,
                                ..Default::default()
                            },
                        },
                    })
                    .collect::<Vec<_>>()
            }
            DesktopInput::Key { key } => {
                validate_focused_control(session)?;
                let (vk, flags) = key.virtual_key();
                key_pair(vk, 0, flags).to_vec()
            }
            DesktopInput::Text { text } => {
                validate_focused_control(session)?;
                text.encode_utf16()
                    .flat_map(|unit| key_pair(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE))
                    .collect()
            }
            DesktopInput::Hotkey { combo } => {
                validate_focused_control(session)?;
                let vk = match combo {
                    HotkeyCombo::CtrlA => VK_A,
                    HotkeyCombo::CtrlC => VK_C,
                    HotkeyCombo::CtrlV => VK_V,
                    HotkeyCombo::CtrlZ => VK_Z,
                    HotkeyCombo::CtrlS => VK_S,
                };
                vec![
                    key_event(VK_CONTROL, 0, KEYBD_EVENT_FLAGS::default()),
                    key_event(vk, 0, KEYBD_EVENT_FLAGS::default()),
                    key_event(vk, 0, KEYEVENTF_KEYUP),
                    key_event(VK_CONTROL, 0, KEYEVENTF_KEYUP),
                ]
            }
        };
        if is_keyboard {
            require_foreground(&session.target)?;
        } else {
            session.target.validate()?;
        }
        ensure_idle_input()?;
        if unsafe { SendInput(&events, size_of::<INPUT>() as i32) } as usize != events.len() {
            return Err("Windows не подтвердила весь ввод. Проверьте окно перед повтором".into());
        }
        Ok(())
    })
    .await
}

fn focus(target: &Target) -> Result<(), String> {
    target.validate()?;
    let window = target.hwnd();
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindowAsync(window, SW_RESTORE);
        }
        if GetForegroundWindow() != window {
            let _ = SetForegroundWindow(window);
        }
    }
    require_foreground(target)
}

fn require_foreground(target: &Target) -> Result<(), String> {
    target.validate()?;
    if unsafe { GetForegroundWindow() } != target.hwnd() {
        return Err("Windows не активировала выбранное окно. Выведите его на передний план".into());
    }
    Ok(())
}

fn validate_point(session: &super::Session, point: POINT) -> Result<(), String> {
    let window = unsafe { WindowFromPhysicalPoint(point) };
    if window.0.is_null() || unsafe { GetAncestor(window, GA_ROOT) } != session.target.hwnd() {
        return Err("Точка находится вне видимой области выбранного окна".into());
    }
    let control = unsafe { session.api.ElementFromPoint(point) }.map_err(|_| STALE_WINDOW)?;
    if !session.owns(&control) || !super::interactive(&control) {
        return Err("Элемент под указателем недоступен для этого действия".into());
    }
    Ok(())
}

fn validate_focused_control(session: &super::Session) -> Result<(), String> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetGUIThreadInfo(0, &mut info) }.map_err(|_| STALE_WINDOW)?;
    if info.hwndFocus.0.is_null()
        || unsafe { GetAncestor(info.hwndFocus, GA_ROOT) } != session.target.hwnd()
    {
        return Err("Фокус ввода находится вне выбранного окна".into());
    }
    let control = unsafe { session.api.GetFocusedElement() }.map_err(|_| STALE_WINDOW)?;
    if !session.owns(&control) || !super::interactive(&control) {
        return Err("Выбранное поле недоступно для клавиатурного ввода".into());
    }
    Ok(())
}

fn ensure_idle_input() -> Result<(), String> {
    if [
        VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
    ]
    .iter()
    .any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0)
    {
        return Err("Отпустите нажатые модификаторы и кнопки мыши".into());
    }
    Ok(())
}

fn key_event(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

fn key_pair(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> [INPUT; 2] {
    [flags, flags | KEYEVENTF_KEYUP].map(|flags| key_event(vk, scan, flags))
}
