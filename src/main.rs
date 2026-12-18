#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod autostart;
mod config;
mod events;
mod history;
mod net;
mod platform;
mod render;
mod traffic;
mod tray;

use app::{App, create_bar_window, register_window_classes};
use config::{config_path, load as load_config};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, TranslateMessage,
};

const SINGLE_INSTANCE_MUTEX: &str = r"Local\NetSpeedMonitor.SingleInstance";

struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn acquire_single_instance() -> Result<Option<SingleInstanceGuard>, String> {
    let name = platform::wide(SINGLE_INSTANCE_MUTEX);
    let attrs: Option<SECURITY_ATTRIBUTES> = None;
    let attrs_ptr = attrs.as_ref().map_or(std::ptr::null(), |value| {
        value as *const SECURITY_ATTRIBUTES
    });
    let handle = unsafe { CreateMutexW(attrs_ptr, 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(format!("CreateMutexW failed with Win32 error {}", unsafe {
            GetLastError()
        }));
    }
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_exists {
        unsafe {
            CloseHandle(handle);
        }
        Ok(None)
    } else {
        Ok(Some(SingleInstanceGuard(handle)))
    }
}

fn run() -> Result<(), String> {
    // Per-monitor v2 awareness must be set before any window is created.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let Some(_instance_guard) = acquire_single_instance()? else {
        // Another instance owns the mutex. Ask it to show/reveal its bar.
        if !tray::notify_existing_instance() {
            return Err("NetSpeedMonitor 已在运行，但未能通知已有实例。".to_string());
        }
        return Ok(());
    };

    let path = config_path();
    let config = path.as_deref().map(load_config).unwrap_or_default();

    register_window_classes()?;
    let tray_hwnd = tray::create_tray_window()?;
    let bar_hwnd = create_bar_window()?;
    let tray_icon = tray::TrayIcon::new(tray_hwnd);
    let mut app = App::new(bar_hwnd, tray_hwnd, tray_icon, config, path);

    let mut message: MSG = unsafe { std::mem::zeroed() };
    loop {
        let result = unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) };
        if result == 0 {
            break;
        }
        if result == -1 {
            return Err(format!("GetMessageW failed with Win32 error {}", unsafe {
                GetLastError()
            }));
        }
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        app.process_events();
        if app.exiting() {
            break;
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        platform::show_error("NetSpeedMonitor 启动失败", &error);
        std::process::exit(1);
    }
}
