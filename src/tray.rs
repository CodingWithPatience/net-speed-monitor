//! Win32 notification-area icon, hidden tray window and native context menu.
//! The tray window is a hidden top-level window (not a message-only window) so
//! it receives the `TaskbarCreated` broadcast after an Explorer restart.

use crate::config::{InterfaceSelection, RateUnit, SAMPLE_INTERVAL_OPTIONS_MS, ThemeChoice};
use crate::events::{UserEvent, push};
use crate::platform::wide;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, FindWindowW, GetCursorPos, GetWindowThreadProcessId, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassExW, RegisterWindowMessageW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TPM_TOPALIGN, TrackPopupMenuEx, WM_APP, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_OVERLAPPED,
};

pub const TRAY_CLASS: &str = "NetSpeedMonitor.TrayWindow";
pub const WM_TRAYICON: u32 = WM_APP + 1;
pub const WM_SHOW_EXISTING: u32 = WM_APP + 2;
const TRAY_ICON_ID: u32 = 1;
const TRAY_RETRY_DELAYS_MS: [u64; 3] = [100, 200, 400];

static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

pub fn taskbar_created_message() -> u32 {
    *TASKBAR_CREATED
        .get_or_init(|| unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) })
}

pub fn register_tray_class() -> Result<(), String> {
    let class = wide(TRAY_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(tray_window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom != 0 {
        Ok(())
    } else {
        let error = unsafe { GetLastError() };
        // ERROR_CLASS_ALREADY_EXISTS: harmless if initialization is retried.
        if error == 1410 {
            Ok(())
        } else {
            Err(format!(
                "RegisterClassExW(tray) failed with Win32 error {error}"
            ))
        }
    }
}

pub fn create_tray_window() -> Result<HWND, String> {
    let class = wide(TRAY_CLASS);
    let title = wide("NetSpeedMonitor.TrayWindow");
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        Err(format!(
            "create hidden tray window failed with Win32 error {}",
            unsafe { GetLastError() }
        ))
    } else {
        Ok(hwnd)
    }
}

unsafe extern "system" fn tray_window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == taskbar_created_message() && msg != 0 {
        push(UserEvent::TaskbarCreated);
        return 0;
    }
    match msg {
        WM_TRAYICON => {
            let mouse_message = (lparam & 0xFFFF) as u32;
            match mouse_message {
                WM_LBUTTONUP => push(UserEvent::TrayLeftClick),
                WM_RBUTTONUP => push(UserEvent::TrayRightClick),
                _ => {}
            }
            0
        }
        WM_SHOW_EXISTING => {
            push(UserEvent::ShowExisting);
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// A second instance asks the already-running instance to show its bar.
pub fn notify_existing_instance() -> bool {
    let class = wide(TRAY_CLASS);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let hwnd = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
        if !hwnd.is_null() {
            let mut process_id = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut process_id);
            }
            if process_id != 0 {
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
                        process_id,
                    );
                }
            }
            if unsafe { PostMessageW(hwnd, WM_SHOW_EXISTING, 0, 0) } != 0 {
                return true;
            }
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

pub struct TrayIcon {
    hwnd: HWND,
    nid: NOTIFYICONDATAW,
    icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    registered: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Self {
        let icon = create_tray_icon();
        let nid = Self::make_nid(hwnd, icon);
        let mut tray = Self {
            hwnd,
            nid,
            icon,
            registered: false,
        };
        tray.register_with_retry();
        tray
    }

    fn make_nid(
        hwnd: HWND,
        icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    ) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;
        nid.hIcon = icon;
        set_tip_array(&mut nid.szTip, "NetSpeedMonitor");
        nid
    }

    fn register_with_retry(&mut self) -> bool {
        for (attempt, delay) in std::iter::once(0u64)
            .chain(TRAY_RETRY_DELAYS_MS)
            .enumerate()
        {
            if delay > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            if unsafe { Shell_NotifyIconW(NIM_ADD, &self.nid) } != 0 {
                self.registered = true;
                return true;
            }
            let _ = (attempt, unsafe { GetLastError() });
        }
        self.registered = false;
        false
    }

    /// Update the tooltip shown by the shell. Returns false if NIM_MODIFY failed;
    /// the bar itself remains live even if the shell temporarily rejects it.
    pub fn set_tooltip(&mut self, text: &str) -> bool {
        set_tip_array(&mut self.nid.szTip, text);
        if !self.registered {
            return false;
        }
        let mut modify: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        modify.cbSize = self.nid.cbSize;
        modify.hWnd = self.hwnd;
        modify.uID = TRAY_ICON_ID;
        modify.uFlags = NIF_TIP;
        modify.szTip = self.nid.szTip;
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &modify) != 0 }
    }

    pub fn reregister(&mut self) {
        self.registered = false;
        self.register_with_retry();
    }

    pub fn remove(&mut self) {
        if self.registered {
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &self.nid);
            }
            self.registered = false;
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
        if !self.icon.is_null() {
            unsafe {
                DestroyIcon(self.icon);
            }
        }
    }
}

fn set_tip_array(target: &mut [u16; 128], text: &str) {
    target.fill(0);
    let units: Vec<u16> = text
        .encode_utf16()
        .take(target.len().saturating_sub(1))
        .collect();
    target[..units.len()].copy_from_slice(&units);
}

fn create_tray_icon() -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    const SIZE: usize = 16;
    const ROW_BYTES: usize = 4;
    let mut and_mask = vec![0xFFu8; ROW_BYTES * SIZE];
    let mut xor_mask = vec![0u8; SIZE * SIZE * 4];

    let set_opaque =
        |x: usize, y: usize, r: u8, g: u8, b: u8, and_mask: &mut [u8], xor_mask: &mut [u8]| {
            let and_index = y * ROW_BYTES + x / 8;
            and_mask[and_index] &= !(1u8 << (7 - (x % 8)));
            let p = (y * SIZE + x) * 4;
            xor_mask[p] = b;
            xor_mask[p + 1] = g;
            xor_mask[p + 2] = r;
            xor_mask[p + 3] = 0;
        };

    for y in 1..=14usize {
        for x in 1..=14usize {
            let corner = (x <= 2 || x >= 13)
                && (y <= 2 || y >= 13)
                && (x == 1 || x == 14 || y == 1 || y == 14);
            if corner {
                continue;
            }
            set_opaque(x, y, 27, 32, 40, &mut and_mask, &mut xor_mask);
        }
    }

    // Up arrow (amber), right half.
    set_opaque(11, 3, 255, 181, 84, &mut and_mask, &mut xor_mask);
    for y in 4..=5usize {
        let half = y - 2;
        for x in (11 - half)..=(11 + half) {
            set_opaque(x, y, 255, 181, 84, &mut and_mask, &mut xor_mask);
        }
    }
    for y in 6..=12usize {
        for x in 10..=12usize {
            set_opaque(x, y, 255, 181, 84, &mut and_mask, &mut xor_mask);
        }
    }

    // Down arrow (cyan), left half.
    for y in 3..=9usize {
        for x in 4..=6usize {
            set_opaque(x, y, 111, 214, 255, &mut and_mask, &mut xor_mask);
        }
    }
    for y in 10..=11usize {
        let half = 12 - y;
        for x in (5 - half)..=(5 + half) {
            set_opaque(x, y, 111, 214, 255, &mut and_mask, &mut xor_mask);
        }
    }
    set_opaque(5, 12, 111, 214, 255, &mut and_mask, &mut xor_mask);

    unsafe {
        CreateIcon(
            GetModuleHandleW(std::ptr::null()),
            SIZE as i32,
            SIZE as i32,
            1,
            32,
            and_mask.as_ptr(),
            xor_mask.as_ptr(),
        )
    }
}

pub struct MenuInterface {
    pub guid: String,
    pub label: String,
}

pub struct MenuState<'a> {
    pub paused: bool,
    pub bar_visible: bool,
    pub auto_hide: bool,
    pub startup: bool,
    pub fullscreen_hide: bool,
    pub sample_interval_ms: u32,
    pub unit: RateUnit,
    pub theme: ThemeChoice,
    pub selection: &'a InterfaceSelection,
    pub interfaces: &'a [MenuInterface],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    TogglePause,
    ShowHideBar,
    ToggleAutoHide,
    ToggleStartup,
    ToggleFullscreenHide,
    SetSampleInterval(u32),
    SetUnit(RateUnit),
    SetTheme(ThemeChoice),
    Exit,
    SelectAuto,
    SelectManual(String),
    None,
}

const ID_PAUSE: u32 = 101;
const ID_SHOW_BAR: u32 = 102;
const ID_AUTO_HIDE: u32 = 103;
const ID_STARTUP: u32 = 104;
const ID_EXIT: u32 = 105;
const ID_FULLSCREEN_HIDE: u32 = 106;
const ID_INTERVAL_BASE: u32 = 110;
const ID_UNIT_BYTES: u32 = 120;
const ID_UNIT_BITS: u32 = 121;
const ID_THEME_DARK: u32 = 130;
const ID_THEME_LIGHT: u32 = 131;
const ID_THEME_SYSTEM: u32 = 132;
const ID_AUTO_INTERFACE: u32 = 200;
const ID_INTERFACE_BASE: u32 = 1000;

fn escape_menu_label(label: &str) -> String {
    label.replace('&', "&&")
}

fn append_string_menu(
    menu: windows_sys::Win32::UI::WindowsAndMessaging::HMENU,
    flags: u32,
    id: usize,
    label: &str,
) {
    let label = wide(&escape_menu_label(label));
    unsafe {
        AppendMenuW(menu, flags, id, label.as_ptr());
    }
}

fn checked_flag(checked: bool) -> u32 {
    if checked {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING
    }
}

fn interval_label(ms: u32) -> String {
    if ms.is_multiple_of(1000) {
        format!("{} 秒", ms / 1000)
    } else {
        format!("{:.1} 秒", ms as f64 / 1000.0)
    }
}

/// Show the native context menu and return the selected action.
/// When `below` is true the menu opens below the point (detail-card button);
/// otherwise it opens above-left of the cursor like a notification-area menu.
pub fn show_context_menu(
    owner: HWND,
    point: POINT,
    below: bool,
    state: &MenuState<'_>,
) -> MenuAction {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return MenuAction::None;
        }
        let submenu = CreatePopupMenu();
        let auto_flags = if matches!(state.selection, InterfaceSelection::Auto) {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        append_string_menu(
            submenu,
            auto_flags,
            ID_AUTO_INTERFACE as usize,
            "自动选择（物理网卡）",
        );
        append_string_menu(submenu, MF_SEPARATOR, 0, "");
        if state.interfaces.is_empty() {
            append_string_menu(submenu, MF_STRING | MF_GRAYED, 0, "（无可用接口）");
        } else {
            for (index, interface) in state.interfaces.iter().enumerate() {
                let checked = matches!(
                    state.selection,
                    InterfaceSelection::Manual { guid } if guid == &interface.guid
                );
                append_string_menu(
                    submenu,
                    if checked {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    },
                    ID_INTERFACE_BASE as usize + index,
                    &interface.label,
                );
            }
        }

        append_string_menu(
            menu,
            MF_STRING,
            ID_PAUSE as usize,
            if state.paused { "继续" } else { "暂停" },
        );
        append_string_menu(menu, MF_SEPARATOR, 0, "");
        append_string_menu(menu, MF_POPUP, submenu as usize, "选择网卡");

        let interval_menu = CreatePopupMenu();
        for (index, ms) in SAMPLE_INTERVAL_OPTIONS_MS.iter().copied().enumerate() {
            append_string_menu(
                interval_menu,
                checked_flag(state.sample_interval_ms == ms),
                ID_INTERVAL_BASE as usize + index,
                &interval_label(ms),
            );
        }
        append_string_menu(menu, MF_POPUP, interval_menu as usize, "刷新间隔");

        let unit_menu = CreatePopupMenu();
        append_string_menu(
            unit_menu,
            checked_flag(state.unit == RateUnit::BytesPerSecond),
            ID_UNIT_BYTES as usize,
            RateUnit::BytesPerSecond.label(),
        );
        append_string_menu(
            unit_menu,
            checked_flag(state.unit == RateUnit::BitsPerSecond),
            ID_UNIT_BITS as usize,
            RateUnit::BitsPerSecond.label(),
        );
        append_string_menu(menu, MF_POPUP, unit_menu as usize, "速率单位");

        let theme_menu = CreatePopupMenu();
        for (choice, id) in [
            (ThemeChoice::Dark, ID_THEME_DARK),
            (ThemeChoice::Light, ID_THEME_LIGHT),
            (ThemeChoice::System, ID_THEME_SYSTEM),
        ] {
            append_string_menu(
                theme_menu,
                checked_flag(state.theme == choice),
                id as usize,
                choice.label(),
            );
        }
        append_string_menu(menu, MF_POPUP, theme_menu as usize, "主题");

        append_string_menu(
            menu,
            checked_flag(state.bar_visible),
            ID_SHOW_BAR as usize,
            "显示悬浮条",
        );
        append_string_menu(
            menu,
            checked_flag(state.auto_hide),
            ID_AUTO_HIDE as usize,
            "贴边自动收起",
        );
        append_string_menu(
            menu,
            checked_flag(state.fullscreen_hide),
            ID_FULLSCREEN_HIDE as usize,
            "全屏时自动隐藏",
        );
        append_string_menu(
            menu,
            checked_flag(state.startup),
            ID_STARTUP as usize,
            "开机启动",
        );
        append_string_menu(menu, MF_SEPARATOR, 0, "");
        append_string_menu(menu, MF_STRING, ID_EXIT as usize, "退出");

        SetForegroundWindow(owner);
        let flags = TPM_RETURNCMD
            | TPM_RIGHTBUTTON
            | TPM_LEFTALIGN
            | if below { TPM_TOPALIGN } else { TPM_BOTTOMALIGN };
        let command = TrackPopupMenuEx(menu, flags, point.x, point.y, owner, std::ptr::null());
        PostMessageW(owner, WM_NULL, 0, 0);
        DestroyMenu(menu);

        decode_menu_command(command, state.interfaces)
    }
}

fn decode_menu_command(command: i32, interfaces: &[MenuInterface]) -> MenuAction {
    let command = command as u32;
    match command {
        ID_PAUSE => MenuAction::TogglePause,
        ID_SHOW_BAR => MenuAction::ShowHideBar,
        ID_AUTO_HIDE => MenuAction::ToggleAutoHide,
        ID_STARTUP => MenuAction::ToggleStartup,
        ID_FULLSCREEN_HIDE => MenuAction::ToggleFullscreenHide,
        ID_EXIT => MenuAction::Exit,
        ID_AUTO_INTERFACE => MenuAction::SelectAuto,
        ID_UNIT_BYTES => MenuAction::SetUnit(RateUnit::BytesPerSecond),
        ID_UNIT_BITS => MenuAction::SetUnit(RateUnit::BitsPerSecond),
        ID_THEME_DARK => MenuAction::SetTheme(ThemeChoice::Dark),
        ID_THEME_LIGHT => MenuAction::SetTheme(ThemeChoice::Light),
        ID_THEME_SYSTEM => MenuAction::SetTheme(ThemeChoice::System),
        id if (ID_INTERVAL_BASE..ID_INTERVAL_BASE + SAMPLE_INTERVAL_OPTIONS_MS.len() as u32)
            .contains(&id) =>
        {
            MenuAction::SetSampleInterval(
                SAMPLE_INTERVAL_OPTIONS_MS[(id - ID_INTERVAL_BASE) as usize],
            )
        }
        id if id >= ID_INTERFACE_BASE => interfaces
            .get((id - ID_INTERFACE_BASE) as usize)
            .map(|interface| MenuAction::SelectManual(interface.guid.clone()))
            .unwrap_or(MenuAction::None),
        _ => MenuAction::None,
    }
}

pub fn menu_point() -> POINT {
    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point);
    }
    point
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interfaces() -> Vec<MenuInterface> {
        vec![
            MenuInterface {
                guid: "a".into(),
                label: "WLAN".into(),
            },
            MenuInterface {
                guid: "b".into(),
                label: "Ethernet".into(),
            },
        ]
    }

    #[test]
    fn menu_commands_map_to_actions_and_interface_guids() {
        let interfaces = interfaces();
        assert_eq!(
            decode_menu_command(ID_PAUSE as i32, &interfaces),
            MenuAction::TogglePause
        );
        assert_eq!(
            decode_menu_command(ID_SHOW_BAR as i32, &interfaces),
            MenuAction::ShowHideBar
        );
        assert_eq!(
            decode_menu_command(ID_AUTO_HIDE as i32, &interfaces),
            MenuAction::ToggleAutoHide
        );
        assert_eq!(
            decode_menu_command(ID_STARTUP as i32, &interfaces),
            MenuAction::ToggleStartup
        );
        assert_eq!(
            decode_menu_command(ID_EXIT as i32, &interfaces),
            MenuAction::Exit
        );
        assert_eq!(
            decode_menu_command(ID_AUTO_INTERFACE as i32, &interfaces),
            MenuAction::SelectAuto
        );
        assert_eq!(
            decode_menu_command((ID_INTERFACE_BASE + 1) as i32, &interfaces),
            MenuAction::SelectManual("b".into())
        );
        assert_eq!(decode_menu_command(0, &interfaces), MenuAction::None);
        assert_eq!(
            decode_menu_command((ID_INTERFACE_BASE + 20) as i32, &interfaces),
            MenuAction::None
        );
        assert_eq!(
            decode_menu_command(ID_INTERVAL_BASE as i32, &interfaces),
            MenuAction::SetSampleInterval(500)
        );
        assert_eq!(
            decode_menu_command((ID_INTERVAL_BASE + 3) as i32, &interfaces),
            MenuAction::SetSampleInterval(5000)
        );
        assert_eq!(
            decode_menu_command(ID_UNIT_BITS as i32, &interfaces),
            MenuAction::SetUnit(RateUnit::BitsPerSecond)
        );
        assert_eq!(
            decode_menu_command(ID_THEME_SYSTEM as i32, &interfaces),
            MenuAction::SetTheme(ThemeChoice::System)
        );
        assert_eq!(
            decode_menu_command(ID_FULLSCREEN_HIDE as i32, &interfaces),
            MenuAction::ToggleFullscreenHide
        );
        assert_eq!(interval_label(500), "0.5 秒");
        assert_eq!(interval_label(1000), "1 秒");
    }

    #[test]
    fn menu_labels_escape_native_accelerator_markers() {
        assert_eq!(escape_menu_label("R&D adapter"), "R&&D adapter");
        assert_eq!(escape_menu_label("WLAN"), "WLAN");
    }
}
