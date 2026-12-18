//! Small Win32 helpers shared by the app, tray and renderer.

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT, SYSTEMTIME};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::Shell::{
    QUERY_USER_NOTIFICATION_STATE, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN,
    SHQueryUserNotificationState,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IDC_ARROW, LoadCursorW, MB_ICONERROR, MB_OK, MB_TOPMOST,
    MONITORINFOF_PRIMARY, MessageBoxW,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl IRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn width(self) -> i32 {
        self.right - self.left
    }

    pub const fn height(self) -> i32 {
        self.bottom - self.top
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn from_win32(rect: RECT) -> Self {
        Self::new(rect.left, rect.top, rect.right, rect.bottom)
    }

    pub fn to_win32(self) -> RECT {
        RECT {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }

    /// Keep a window of `size` inside `outer`. If it is larger than the outer
    /// rectangle in either axis, align its top-left corner with the outer one.
    pub fn clamp_window(self, outer: IRect, size: (i32, i32)) -> Self {
        let max_x = (outer.left + (outer.width() - size.0).max(0)).max(outer.left);
        let max_y = (outer.top + (outer.height() - size.1).max(0)).max(outer.top);
        let x = self.left.clamp(outer.left, max_x);
        let y = self.top.clamp(outer.top, max_y);
        Self::new(x, y, x + size.0, y + size.1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    pub device: String,
    pub bounds: IRect,
    pub work: IRect,
    pub dpi: u32,
    pub primary: bool,
}

impl MonitorInfo {
    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }
}

pub fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(value: &[u16]) -> String {
    let end = value.iter().position(|&c| c == 0).unwrap_or(value.len());
    String::from_utf16_lossy(&value[..end])
}

fn query_monitor(hmon: HMONITOR) -> Option<MonitorInfo> {
    if hmon.is_null() {
        return None;
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let native_info: *mut windows_sys::Win32::Graphics::Gdi::MONITORINFO =
        &mut info.monitorInfo as *mut _;
    let ok = unsafe { GetMonitorInfoW(hmon, native_info) };
    if ok == 0 {
        return None;
    }
    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    let dpi_result = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    let dpi = if dpi_result >= 0 && dpi_x >= 96 {
        dpi_x
    } else {
        96
    };
    Some(MonitorInfo {
        device: from_wide(&info.szDevice),
        bounds: IRect::from_win32(info.monitorInfo.rcMonitor),
        work: IRect::from_win32(info.monitorInfo.rcWork),
        dpi,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
    })
}

unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> windows_sys::core::BOOL {
    if lparam == 0 {
        return 0;
    }
    if let Some(info) = query_monitor(hmon) {
        let monitors = unsafe { &mut *(lparam as *mut Vec<MonitorInfo>) };
        monitors.push(info);
    }
    1
}

pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(enum_monitor_proc),
            (&mut monitors as *mut Vec<MonitorInfo>) as LPARAM,
        );
    }
    monitors.sort_by_key(|monitor| monitor.device.clone());
    monitors
}

pub fn primary_monitor() -> Option<MonitorInfo> {
    let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    query_monitor(hmon).or_else(|| enumerate_monitors().into_iter().find(|m| m.primary))
}

pub fn monitor_for_window(hwnd: HWND) -> Option<MonitorInfo> {
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    query_monitor(hmon)
}

pub fn monitor_for_point(point: POINT) -> Option<MonitorInfo> {
    let hmon = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    query_monitor(hmon)
}

pub fn cursor_position() -> POINT {
    let mut point = POINT::default();
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point);
    }
    point
}

pub fn window_rect(hwnd: HWND) -> IRect {
    let mut rect = RECT::default();
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect);
    }
    IRect::from_win32(rect)
}

pub fn client_rect(hwnd: HWND) -> IRect {
    let mut rect = RECT::default();
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect);
    }
    IRect::from_win32(rect)
}

pub fn cursor_in_window(hwnd: HWND) -> bool {
    let cursor = cursor_position();
    window_rect(hwnd).contains(cursor.x, cursor.y)
}

pub fn request_mouse_leave(hwnd: HWND) {
    let mut track = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe {
        TrackMouseEvent(&mut track);
    }
}

pub fn apply_window_chrome(hwnd: HWND, dark_mode: bool) {
    let preference = DWMWCP_ROUND;
    let dark = i32::from(dark_mode);
    let preference_ptr: *const i32 = &preference;
    let dark_ptr: *const i32 = &dark;
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            preference_ptr.cast(),
            std::mem::size_of::<i32>() as u32,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            dark_ptr.cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// `AppsUseLightTheme` is a DWORD under the current user's Personalize key.
/// Missing or unreadable values fall back to the dark look.
pub fn system_prefers_light_theme() -> bool {
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = wide("AppsUseLightTheme");
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let mut kind = 0u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            &mut kind,
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    status == 0 && data != 0
}

/// Local calendar day encoded as YYYYMMDD. Used to reset daily totals at
/// midnight in the user's own time zone.
pub fn local_day_key() -> u32 {
    let mut time = SYSTEMTIME::default();
    unsafe {
        GetLocalTime(&mut time);
    }
    time.wYear as u32 * 10_000 + time.wMonth as u32 * 100 + time.wDay as u32
}

/// Detect a foreground full-screen app using the shell's notification state
/// and additionally require that its window covers the whole monitor. This
/// avoids hiding the bar for merely busy or maximized desktop windows.
pub fn fullscreen_app_active() -> bool {
    let mut state: QUERY_USER_NOTIFICATION_STATE = 0;
    let hr = unsafe { SHQueryUserNotificationState(&mut state) };
    if hr < 0 || (state != QUNS_BUSY && state != QUNS_RUNNING_D3D_FULL_SCREEN) {
        return false;
    }
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_null() {
        return false;
    }
    let Some(monitor) = monitor_for_window(foreground) else {
        return false;
    };
    let rect = window_rect(foreground);
    rect.left <= monitor.bounds.left
        && rect.top <= monitor.bounds.top
        && rect.right >= monitor.bounds.right
        && rect.bottom >= monitor.bounds.bottom
}

pub fn arrow_cursor() -> windows_sys::Win32::UI::WindowsAndMessaging::HCURSOR {
    unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) }
}

pub fn show_error(title: &str, message: &str) {
    let title = wide(title);
    let message = wide(message);
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR | MB_TOPMOST,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamping_keeps_window_inside_work_area() {
        let work = IRect::new(100, 50, 1100, 750);
        let inside = IRect::new(0, 0, 190, 26).clamp_window(work, (190, 26));
        assert_eq!(inside, IRect::new(100, 50, 290, 76));
        let off_right = IRect::new(1050, 800, 1240, 826).clamp_window(work, (190, 26));
        assert_eq!(off_right.right, 1100);
        assert_eq!(off_right.bottom, 750);
        let oversize = IRect::new(0, 0, 10, 10).clamp_window(IRect::new(0, 0, 100, 100), (190, 26));
        assert_eq!(oversize.left, 0);
        assert_eq!(oversize.top, 0);
    }
}
