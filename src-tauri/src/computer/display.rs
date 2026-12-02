use serde::{Deserialize, Serialize};
use std::{mem::size_of, ptr, slice};
use windows::{
    core::BOOL,
    Win32::{
        Foundation::{LPARAM, RECT},
        Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
            GdiFlush, GetDC, GetMonitorInfoW, ReleaseDC, SelectObject, SetStretchBltMode,
            StretchBlt, BITMAPINFO, BITMAPINFOHEADER, CAPTUREBLT, DIB_RGB_COLORS, HALFTONE, HDC,
            HGDIOBJ, HMONITOR, MONITORINFOEXW, SRCCOPY,
        },
        UI::HiDpi::{
            SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        },
    },
};

const CAPTURE_ERROR: &str = "Не удалось получить снимок монитора";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureRegion {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl CaptureRegion {
    pub fn from_monitor(monitor: &Monitor) -> Self {
        Self {
            x: monitor.x,
            y: monitor.y,
            width: monitor.width,
            height: monitor.height,
        }
    }

    /// Maps image-space coordinates `(u, v)` in `0..img_w` x `0..img_h` to physical screen coordinates.
    pub fn image_to_physical(&self, u: i32, v: i32, img_w: u32, img_h: u32) -> Result<(i32, i32), String> {
        if img_w == 0 || img_h == 0 || self.width <= 0 || self.height <= 0 {
            return Err("Некорректные размеры области снимка".into());
        }
        if !(0..img_w as i32).contains(&u) || !(0..img_h as i32).contains(&v) {
            return Err("Координаты выходят за пределы снимка".into());
        }
        let px = self.x + ((i64::from(u) * i64::from(self.width) + i64::from(img_w) / 2) / i64::from(img_w)) as i32;
        let py = self.y + ((i64::from(v) * i64::from(self.height) + i64::from(img_h) / 2) / i64::from(img_h)) as i32;
        Ok((px.clamp(self.x, self.x + self.width - 1), py.clamp(self.y, self.y + self.height - 1)))
    }

    /// Maps normalized 0..=1000 coordinates to physical screen coordinates.
    pub fn normalized_to_physical(&self, nx: i32, ny: i32) -> Result<(i32, i32), String> {
        if !(0..=1000).contains(&nx) || !(0..=1000).contains(&ny) {
            return Err("Нормализованные координаты должны быть в диапазоне 0..1000".into());
        }
        let px = self.x + ((i64::from(nx) * i64::from(self.width) + 500) / 1000) as i32;
        let py = self.y + ((i64::from(ny) * i64::from(self.height) + 500) / 1000) as i32;
        Ok((px.clamp(self.x, self.x + self.width - 1), py.clamp(self.y, self.y + self.height - 1)))
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Monitor {
    pub id: String,
    pub primary: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Monitor {
    pub(super) fn point(&self, x: i32, y: i32) -> Result<(i32, i32), String> {
        if !(0..self.width).contains(&x) || !(0..self.height).contains(&y) {
            return Err("Точка находится за пределами выбранного монитора".into());
        }
        Ok((self.x + x, self.y + y))
    }

    pub(super) fn resolve(&self) -> Result<Self, String> {
        monitors()?
            .into_iter()
            .find(|current| current == self)
            .ok_or_else(|| "Конфигурация экранов изменилась. Выберите монитор снова".into())
    }

    pub fn physical_point(&self, x: i32, y: i32) -> Result<(i32, i32), String> {
        self.resolve()?.point(x, y)
    }
}

struct DpiScope(DPI_AWARENESS_CONTEXT);

impl DpiScope {
    fn enter() -> Result<Self, String> {
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.0.is_null() {
            return Err("Windows не предоставила физические координаты мониторов".into());
        }
        Ok(Self(previous))
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

pub fn monitors() -> Result<Vec<Monitor>, String> {
    unsafe extern "system" fn collect(
        handle: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let monitors = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo) }.as_bool() {
            let rect = info.monitorInfo.rcMonitor;
            let end = info
                .szDevice
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(32);
            monitors.push(Monitor {
                id: String::from_utf16_lossy(&info.szDevice[..end]),
                primary: info.monitorInfo.dwFlags & 1 != 0,
                x: rect.left,
                y: rect.top,
                width: rect.right - rect.left,
                height: rect.bottom - rect.top,
            });
        }
        true.into()
    }

    let _dpi = DpiScope::enter()?;
    let mut monitors = Vec::<Monitor>::new();
    if !unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM((&mut monitors as *mut Vec<Monitor>) as isize),
        )
    }
    .as_bool()
    {
        return Err("Не удалось получить список мониторов Windows".into());
    }
    monitors.retain(|monitor| monitor.width > 0 && monitor.height > 0);
    monitors.sort_by(|a, b| b.primary.cmp(&a.primary).then(a.id.cmp(&b.id)));
    Ok(monitors)
}

pub fn capture(monitor: &Monitor) -> Result<Vec<u8>, String> {
    let _dpi = DpiScope::enter()?;
    let monitor = monitor.resolve()?;
    let source = unsafe { GetDC(None) };
    if source.is_invalid() {
        return Err(CAPTURE_ERROR.into());
    }
    let result = capture_bitmap(source, &CaptureRegion::from_monitor(&monitor));
    unsafe { ReleaseDC(None, source) };
    result
}

pub fn capture_window_region(monitor: &Monitor, bounds: [i32; 4]) -> Result<(Vec<u8>, CaptureRegion), String> {
    let _dpi = DpiScope::enter()?;
    let monitor = monitor.resolve()?;
    let left = bounds[0].max(monitor.x);
    let top = bounds[1].max(monitor.y);
    let right = bounds[2].min(monitor.x + monitor.width);
    let bottom = bounds[3].min(monitor.y + monitor.height);
    if right <= left || bottom <= top {
        return Err("Выбранное окно не пересекается с выбранным монитором".into());
    }
    let region = CaptureRegion {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    };
    let source = unsafe { GetDC(None) };
    if source.is_invalid() {
        return Err(CAPTURE_ERROR.into());
    }
    let bytes = capture_bitmap(source, &region);
    unsafe { ReleaseDC(None, source) };
    bytes.map(|b| (b, region))
}

fn capture_bitmap(source: HDC, region: &CaptureRegion) -> Result<Vec<u8>, String> {
    let destination = unsafe { CreateCompatibleDC(Some(source)) };
    if destination.is_invalid() {
        return Err(CAPTURE_ERROR.into());
    }
    let result = copy_pixels(source, destination, region);
    let _ = unsafe { DeleteDC(destination) };
    result
}

fn copy_pixels(source: HDC, destination: HDC, region: &CaptureRegion) -> Result<Vec<u8>, String> {
    let longest = i64::from(region.width.max(region.height));
    let scale = longest.min(1536);
    let width = (i64::from(region.width) * scale / longest).max(1) as i32;
    let height = (i64::from(region.height) * scale / longest).max(1) as i32;
    let byte_count = (width * height * 4) as u32;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: 40,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biSizeImage: byte_count,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = ptr::null_mut();
    let bitmap =
        unsafe { CreateDIBSection(Some(destination), &info, DIB_RGB_COLORS, &mut bits, None, 0) }
            .map_err(|_| CAPTURE_ERROR)?;
    let object = HGDIOBJ(bitmap.0);
    let old = unsafe { SelectObject(destination, object) };
    let result = if old.is_invalid() || bits.is_null() {
        Err(CAPTURE_ERROR.into())
    } else {
        unsafe { SetStretchBltMode(destination, HALFTONE) };
        let copied = unsafe {
            StretchBlt(
                destination,
                0,
                0,
                width,
                height,
                Some(source),
                region.x,
                region.y,
                region.width,
                region.height,
                SRCCOPY | CAPTUREBLT,
            )
        };
        if copied.as_bool() && unsafe { GdiFlush() }.as_bool() {
            // The DIB section owns these initialized pixels until DeleteObject.
            let pixels = unsafe { slice::from_raw_parts(bits.cast::<u8>(), byte_count as usize) };
            Ok(bmp(width, height, pixels))
        } else {
            Err(CAPTURE_ERROR.into())
        }
    };
    if !old.is_invalid() {
        unsafe { SelectObject(destination, old) };
    }
    let _ = unsafe { DeleteObject(object) };
    result
}

fn bmp(width: i32, height: i32, pixels: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 54];
    bytes[..2].copy_from_slice(b"BM");
    bytes[2..6].copy_from_slice(&(54 + pixels.len() as u32).to_le_bytes());
    bytes[10..14].copy_from_slice(&54_u32.to_le_bytes());
    bytes[14..18].copy_from_slice(&40_u32.to_le_bytes());
    bytes[18..22].copy_from_slice(&width.to_le_bytes());
    bytes[22..26].copy_from_slice(&(-height).to_le_bytes());
    bytes[26..28].copy_from_slice(&1_u16.to_le_bytes());
    bytes[28..30].copy_from_slice(&32_u16.to_le_bytes());
    bytes.extend_from_slice(pixels);
    bytes
}
