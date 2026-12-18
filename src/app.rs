//! Application state machine for the native overlay, tray integration and
//! sampling timer. All state mutation happens on the main thread after the
//! window procedure has only queued plain events.

use crate::autostart;
use crate::config::{
    Config, Dock, InterfaceSelection, Placement, RateUnit, SAMPLE_INTERVAL_OPTIONS_MS, ThemeChoice,
    save as save_config_file,
};
use crate::events::{self, UserEvent};
use crate::history::RateHistory;
use crate::net::{
    InterfaceRow, RateCalculator, Rates, format_bytes, format_rate, menu_interfaces,
    read_interfaces, selection_label,
};
use crate::platform::{
    self, IRect, MonitorInfo, apply_window_chrome, cursor_in_window, cursor_position,
    fullscreen_app_active, local_day_key, monitor_for_point, monitor_for_window,
    request_mouse_leave, system_prefers_light_theme, wide, window_rect,
};
use crate::render::{
    BAR_H_DP, BAR_W_DP, CardButton, DETAIL_H_DP, DETAIL_W_DP, Fonts, PEEK_W_DP, RenderKind,
    RenderModel, WINDOW_MARGIN_DP, detail_button_at, detail_button_rect, paint_window, px,
};
use crate::traffic::{self, DailyTraffic};
use crate::tray::{
    MenuAction, MenuInterface, MenuState, TrayIcon, menu_point, register_tray_class,
    show_context_menu,
};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW,
    HWND_TOPMOST, IsWindow, KillTimer, PostQuitMessage, RegisterClassExW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WM_DPICHANGED, WM_SETTINGCHANGE, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

pub const BAR_CLASS: &str = "NetSpeedMonitor.BarWindow";

macro_rules! debug_log {
    ($($arg:tt)*) => {
        if cfg!(debug_assertions) && trace_enabled() {
            eprintln!($($arg)*);
        }
    };
}

fn trace_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NSM_TRACE").is_some())
}

pub const REVEAL_DELAY_MS: u32 = 150;
pub const HIDE_DELAY_MS: u32 = 550;
pub const SETTLE_DELAY_MS: u32 = 800;
pub const STARTUP_HOLD_MS: u32 = 2500;
const ANIMATION_FRAME_MS: u32 = 16;
const ANIMATION_DURATION_MS: u64 = 150;
const DRAG_THRESHOLD_DP: i32 = 4;
const SNAP_DP: i32 = 12;

const TIMER_SAMPLE: u32 = 1;
const TIMER_REVEAL: u32 = 2;
const TIMER_HIDE: u32 = 3;
const TIMER_ANIMATION: u32 = 4;
const TIMER_FULLSCREEN: u32 = 5;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const FULLSCREEN_POLL_MS: u32 = 1000;
const TRAFFIC_SAVE_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Compact,
    Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnimPurpose {
    Reveal,
    Hide,
}

#[derive(Debug, Clone, Copy)]
struct Animation {
    from_x: i32,
    from_y: i32,
    to_x: i32,
    to_y: i32,
    start: Instant,
    duration: Duration,
    purpose: AnimPurpose,
}

#[derive(Clone, Copy)]
struct DragState {
    press_cursor: POINT,
    offset_x: i32,
    offset_y: i32,
    active: bool,
    from_peek: bool,
}

fn loword_signed(lparam: LPARAM) -> i32 {
    (lparam & 0xFFFF) as u16 as i16 as i32
}

fn hiword_signed(lparam: LPARAM) -> i32 {
    ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32
}

unsafe extern "system" fn bar_window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        windows_sys::Win32::UI::WindowsAndMessaging::WM_PAINT => {
            unsafe {
                ValidateRect(hwnd, std::ptr::null());
            }
            events::push(UserEvent::Paint);
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_ERASEBKGND => 1,
        windows_sys::Win32::UI::WindowsAndMessaging::WM_TIMER => {
            events::push(UserEvent::Timer(wparam as u32));
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE => {
            events::push(UserEvent::MouseMove {
                x: loword_signed(lparam),
                y: hiword_signed(lparam),
            });
            0
        }
        WM_MOUSELEAVE_MSG => {
            events::push(UserEvent::MouseLeave);
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN => {
            events::push(UserEvent::LeftButtonDown {
                x: loword_signed(lparam),
                y: hiword_signed(lparam),
            });
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP => {
            events::push(UserEvent::LeftButtonUp {
                x: loword_signed(lparam),
                y: hiword_signed(lparam),
            });
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP => {
            events::push(UserEvent::RightButtonUp);
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_CAPTURECHANGED => {
            events::push(UserEvent::CaptureChanged);
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_KILLFOCUS => {
            events::push(UserEvent::FocusLost);
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_KEYDOWN => {
            events::push(UserEvent::KeyDown(wparam as u32));
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE => {
            events::push(UserEvent::CloseRequested);
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_DISPLAYCHANGE => {
            events::push(UserEvent::DisplayChanged);
            0
        }
        WM_SETTINGCHANGE => {
            events::push(UserEvent::SettingsChanged);
            0
        }
        WM_DPICHANGED => {
            events::push(UserEvent::DpiChanged(((wparam >> 16) & 0xFFFF) as u32));
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn register_window_classes() -> Result<(), String> {
    register_tray_class()?;
    let class = wide(BAR_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(bar_window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
        hIcon: std::ptr::null_mut(),
        hCursor: platform::arrow_cursor(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom != 0 {
        return Ok(());
    }
    let error = unsafe { GetLastError() };
    if error == 1410 {
        Ok(())
    } else {
        Err(format!(
            "RegisterClassExW(bar) failed with Win32 error {error}"
        ))
    }
}

pub fn create_bar_window() -> Result<HWND, String> {
    let class = wide(BAR_CLASS);
    let title = wide("NetSpeedMonitor");
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        Err(format!(
            "create overlay window failed with Win32 error {}",
            unsafe { GetLastError() }
        ))
    } else {
        Ok(hwnd)
    }
}

fn synthetic_monitor() -> MonitorInfo {
    MonitorInfo {
        device: String::new(),
        bounds: IRect::new(0, 0, 1024, 768),
        work: IRect::new(0, 0, 1024, 768),
        dpi: 96,
        primary: true,
    }
}

fn choose_initial_monitor(config: &Config, monitors: &[MonitorInfo]) -> MonitorInfo {
    if let Some(placement) = &config.bar.placement
        && let Some(monitor) = monitors.iter().find(|m| m.device == placement.monitor)
    {
        return monitor.clone();
    }
    if let Some(monitor) = monitors.iter().find(|m| m.primary) {
        return monitor.clone();
    }
    if let Some(monitor) = monitors.first() {
        return monitor.clone();
    }
    platform::primary_monitor().unwrap_or_else(synthetic_monitor)
}

fn expanded_rect_from_placement(monitor: &MonitorInfo, placement: &Placement) -> IRect {
    let dpi = monitor.dpi;
    let (w, h) = (px(BAR_W_DP, dpi), px(BAR_H_DP, dpi));
    let margin = px(WINDOW_MARGIN_DP, dpi);
    let work = monitor.work;
    let mut x = work.left + px(placement.x_dp, dpi);
    let mut y = work.top + px(placement.y_dp, dpi);
    match placement.dock {
        Dock::Left => x = work.left + margin,
        Dock::Right => x = work.right - w - margin,
        Dock::Top => y = work.top + margin,
        Dock::Bottom => y = work.bottom - h - margin,
        Dock::None => {}
    }
    IRect::new(x, y, x + w, y + h).clamp_window(work, (w, h))
}

fn default_placement(monitor: &MonitorInfo) -> Placement {
    let (w, h) = (px(BAR_W_DP, monitor.dpi), px(BAR_H_DP, monitor.dpi));
    let margin = px(WINDOW_MARGIN_DP, monitor.dpi);
    let x = monitor.work.right - w - margin;
    let y = monitor.work.bottom - h - margin;
    Placement {
        monitor: monitor.device.clone(),
        dock: Dock::Right,
        x_dp: ((x - monitor.work.left) as f32 / monitor.scale()).round() as i32,
        y_dp: ((y - monitor.work.top) as f32 / monitor.scale()).round() as i32,
    }
}

/// Snap to the closest work-area edge within `snap` px. Side edges win over
/// top/bottom edges so that a drop in a corner remains foldable. The returned
/// rectangle is always clamped inside the work area.
fn snap_rect(
    rect: IRect,
    work: IRect,
    width: i32,
    height: i32,
    margin: i32,
    snap: i32,
) -> (IRect, Dock) {
    let side_choice = [
        (Dock::Left, (rect.left - work.left).abs()),
        (Dock::Right, (rect.right - work.right).abs()),
    ]
    .into_iter()
    .filter(|(_, distance)| *distance <= snap)
    .min_by_key(|(_, distance)| *distance)
    .map(|(dock, _)| dock);

    let top_bottom_choice = [
        (Dock::Top, (rect.top - work.top).abs()),
        (Dock::Bottom, (rect.bottom - work.bottom).abs()),
    ]
    .into_iter()
    .filter(|(_, distance)| *distance <= snap)
    .min_by_key(|(_, distance)| *distance)
    .map(|(dock, _)| dock);

    let dock = side_choice.or(top_bottom_choice).unwrap_or(Dock::None);
    let mut x = rect.left;
    let mut y = rect.top;
    match dock {
        Dock::Left => x = work.left + margin,
        Dock::Right => x = work.right - width - margin,
        Dock::Top => y = work.top + margin,
        Dock::Bottom => y = work.bottom - height - margin,
        Dock::None => {}
    }
    let clamped = IRect::new(x, y, x + width, y + height).clamp_window(work, (width, height));
    (clamped, dock)
}

fn theme_is_dark(theme: ThemeChoice, system_prefers_light: bool) -> bool {
    match theme {
        ThemeChoice::Dark => true,
        ThemeChoice::Light => false,
        ThemeChoice::System => !system_prefers_light,
    }
}

pub struct App {
    hwnd: HWND,
    tray_hwnd: HWND,
    tray: TrayIcon,
    config: Config,
    config_path: Option<PathBuf>,
    rows: Vec<InterfaceRow>,
    calculator: RateCalculator,
    rates: Rates,
    started_at: Instant,
    paused: bool,
    bar_shown: bool,
    monitor: MonitorInfo,
    dpi: u32,
    fonts: Fonts,
    mode: Mode,
    collapsed: bool,
    anim: Option<Animation>,
    drag: Option<DragState>,
    hovered: bool,
    reveal_scheduled: bool,
    hover_button: Option<CardButton>,
    pressed_button: Option<CardButton>,
    hold_until: Option<Instant>,
    suppress_hover_reveal: bool,
    zone_poll_active: bool,
    history: RateHistory,
    daily: DailyTraffic,
    traffic_path: Option<PathBuf>,
    last_traffic_save: Instant,
    traffic_dirty: bool,
    dark: bool,
    fullscreen_hidden: bool,
    previous_foreground: HWND,
    exiting: bool,
}

impl App {
    pub fn new(
        hwnd: HWND,
        tray_hwnd: HWND,
        tray: TrayIcon,
        mut config: Config,
        config_path: Option<PathBuf>,
    ) -> Self {
        config.normalize();
        // Keep the Run value pointed at the executable even if the user moved
        // or renamed the portable exe since the setting was enabled.
        if config.startup && autostart::set_enabled(true).is_err() {
            config.startup = false;
        }
        let traffic_path = config_path
            .as_ref()
            .map(|path| path.with_file_name(traffic::TRAFFIC_FILE_NAME));
        let today = local_day_key();
        let daily = traffic_path
            .as_deref()
            .map(|path| traffic::load(path, today))
            .unwrap_or_else(|| DailyTraffic::for_day(today));
        let dark = theme_is_dark(config.theme, system_prefers_light_theme());
        let sample_interval_ms = config.sample_interval_ms;
        let monitors = platform::enumerate_monitors();
        let monitor = choose_initial_monitor(&config, &monitors);
        let dpi = monitor.dpi.max(96);
        let mut monitor = monitor;
        monitor.dpi = dpi;

        let (dock, rect) = match &config.bar.placement {
            Some(placement) => (
                placement.dock,
                expanded_rect_from_placement(&monitor, placement),
            ),
            None => {
                let placement = default_placement(&monitor);
                let rect = expanded_rect_from_placement(&monitor, &placement);
                (placement.dock, rect)
            }
        };

        let mut app = Self {
            hwnd,
            tray_hwnd,
            tray,
            config,
            config_path,
            rows: Vec::new(),
            calculator: RateCalculator::default(),
            rates: Rates::default(),
            started_at: Instant::now(),
            paused: false,
            bar_shown: true,
            monitor,
            dpi,
            fonts: Fonts::new(dpi),
            mode: Mode::Compact,
            collapsed: false,
            anim: None,
            drag: None,
            hovered: false,
            reveal_scheduled: false,
            hover_button: None,
            pressed_button: None,
            hold_until: None,
            suppress_hover_reveal: false,
            zone_poll_active: false,
            history: RateHistory::default(),
            daily,
            traffic_path,
            last_traffic_save: Instant::now(),
            traffic_dirty: false,
            dark,
            fullscreen_hidden: false,
            previous_foreground: std::ptr::null_mut(),
            exiting: false,
        };

        apply_window_chrome(hwnd, app.dark);
        let placement = app.placement_for_rect(rect, dock, &app.monitor);
        app.config.bar.placement = Some(placement);
        app.config.version = crate::config::CONFIG_VERSION;
        app.set_window_rect(rect, SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED);
        app.sample_now();
        app.set_timer(TIMER_SAMPLE, sample_interval_ms);
        if app.config.fullscreen_hide {
            app.set_timer(TIMER_FULLSCREEN, FULLSCREEN_POLL_MS);
        }
        if app.auto_hide_active() {
            app.hold_until = Some(Instant::now() + Duration::from_millis(STARTUP_HOLD_MS as u64));
            app.set_timer(TIMER_HIDE, STARTUP_HOLD_MS);
        }
        app.hovered = cursor_in_window(app.hwnd);
        if app.hovered {
            request_mouse_leave(app.hwnd);
        }
        app
    }

    pub fn exiting(&self) -> bool {
        self.exiting
    }

    pub fn process_events(&mut self) {
        for event in events::drain() {
            if self.exiting {
                break;
            }
            self.handle_event(event);
        }
    }

    fn handle_event(&mut self, event: UserEvent) {
        match event {
            UserEvent::Timer(id) => self.on_timer(id),
            UserEvent::Paint => self.paint(),
            UserEvent::MouseMove { x, y } => self.on_mouse_move(x, y),
            UserEvent::MouseLeave => self.on_mouse_leave(),
            UserEvent::LeftButtonDown { x, y } => self.on_left_button_down(x, y),
            UserEvent::LeftButtonUp { x, y } => self.on_left_button_up(x, y),
            UserEvent::RightButtonUp => self.on_right_button_up(),
            UserEvent::CaptureChanged => self.on_capture_changed(),
            UserEvent::FocusLost => self.on_focus_lost(),
            UserEvent::KeyDown(key) => self.on_key_down(key),
            UserEvent::CloseRequested => self.on_close_requested(),
            UserEvent::DisplayChanged => self.on_display_changed(),
            UserEvent::SettingsChanged => self.on_settings_changed(),
            UserEvent::DpiChanged(dpi) => self.on_dpi_changed(dpi),
            UserEvent::TrayLeftClick | UserEvent::ShowExisting => self.reveal_from_tray(),
            UserEvent::TrayRightClick => self.open_menu(self.tray_hwnd, menu_point(), false),
            UserEvent::TaskbarCreated => self.tray.reregister(),
        }
    }

    // ---- Geometry / window placement ------------------------------------------------

    fn compact_size(&self) -> (i32, i32) {
        (px(BAR_W_DP, self.dpi), px(BAR_H_DP, self.dpi))
    }

    fn detail_size(&self) -> (i32, i32) {
        (px(DETAIL_W_DP, self.dpi), px(DETAIL_H_DP, self.dpi))
    }

    fn current_dock(&self) -> Dock {
        self.config
            .bar
            .placement
            .as_ref()
            .map(|placement| placement.dock)
            .unwrap_or(Dock::Right)
    }

    fn peek_supported(&self, dock: Dock) -> bool {
        match dock {
            Dock::Right => self.monitor.work.right == self.monitor.bounds.right,
            Dock::Left => self.monitor.work.left == self.monitor.bounds.left,
            _ => false,
        }
    }

    fn auto_hide_active(&self) -> bool {
        self.config.bar.auto_hide
            && self.current_dock().is_side()
            && self.peek_supported(self.current_dock())
    }

    /// The 8 dp strip between the revealed bar and the screen edge belongs to
    /// the hover target too. Otherwise hovering the outer part of the tab could
    /// reveal the bar and immediately be outside the slightly inset bar.
    fn pointer_in_gap_zone(&self) -> bool {
        if self.mode != Mode::Compact
            || self.collapsed
            || !self.bar_shown
            || !self.auto_hide_active()
        {
            return false;
        }
        let cursor = cursor_position();
        let expanded = self.expanded_rect();
        let work = self.monitor.work;
        match self.current_dock() {
            Dock::Right => {
                cursor.x >= expanded.right
                    && cursor.x < work.right
                    && cursor.y >= expanded.top
                    && cursor.y < expanded.bottom
            }
            Dock::Left => {
                cursor.x >= work.left
                    && cursor.x < expanded.left
                    && cursor.y >= expanded.top
                    && cursor.y < expanded.bottom
            }
            _ => false,
        }
    }

    fn pointer_over_widget(&self) -> bool {
        cursor_in_window(self.hwnd) || self.pointer_in_gap_zone()
    }

    fn expanded_rect(&self) -> IRect {
        let Some(placement) = &self.config.bar.placement else {
            return expanded_rect_from_placement(&self.monitor, &default_placement(&self.monitor));
        };
        expanded_rect_from_placement(&self.monitor, placement)
    }

    fn peek_rect(&self, dock: Dock, expanded: IRect) -> IRect {
        let (w, h) = self.compact_size();
        let peek = px(PEEK_W_DP, self.dpi);
        let work = self.monitor.work;
        match dock {
            Dock::Right => IRect::new(
                work.right - peek,
                expanded.top,
                work.right - peek + w,
                expanded.top + h,
            ),
            Dock::Left => IRect::new(
                work.left - (w - peek),
                expanded.top,
                work.left - (w - peek) + w,
                expanded.top + h,
            ),
            _ => expanded,
        }
    }

    fn placement_for_rect(&self, rect: IRect, dock: Dock, monitor: &MonitorInfo) -> Placement {
        let scale = monitor.scale();
        Placement {
            monitor: monitor.device.clone(),
            dock,
            x_dp: ((rect.left - monitor.work.left) as f32 / scale).round() as i32,
            y_dp: ((rect.top - monitor.work.top) as f32 / scale).round() as i32,
        }
    }

    fn detail_rect_for(&self, bar: IRect) -> IRect {
        let (w, h) = self.detail_size();
        let gap = px(6, self.dpi);
        let edge = px(WINDOW_MARGIN_DP, self.dpi);
        let work = self.monitor.work;
        let min_x = work.left + edge;
        let max_x = (work.right - w - edge).max(min_x);
        let x = (bar.right - w).clamp(min_x, max_x);
        let above = bar.top - h - gap;
        let below = bar.bottom + gap;
        let min_y = work.top + edge;
        let max_y = (work.bottom - h - edge).max(min_y);
        let y = if above >= min_y {
            above
        } else if below <= work.bottom - edge {
            below
        } else {
            above.clamp(min_y, max_y)
        };
        IRect::new(x, y, x + w, y + h)
    }

    fn set_window_rect(&self, rect: IRect, flags: u32) {
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                rect.left,
                rect.top,
                rect.width(),
                rect.height(),
                flags | SWP_NOACTIVATE,
            );
        }
    }

    fn move_window_top_left(&self, x: i32, y: i32) {
        unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn set_activatable(&self, activatable: bool) {
        unsafe {
            let current = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let noactivate = WS_EX_NOACTIVATE as isize;
            let next = if activatable {
                current & !noactivate
            } else {
                current | noactivate
            };
            if next != current {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
            }
        }
    }

    /// Return to the non-activating compact state after a press/drag that did
    /// not turn into a detail card, giving focus back to the previous window.
    fn restore_after_pointer(&mut self) {
        self.set_activatable(false);
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        let previous = self.previous_foreground;
        self.previous_foreground = std::ptr::null_mut();
        if !previous.is_null() && previous != self.hwnd && unsafe { IsWindow(previous) } != 0 {
            unsafe {
                SetForegroundWindow(previous);
            }
        } else {
            unsafe {
                SetFocus(std::ptr::null_mut());
            }
        }
    }

    fn invalidate(&self) {
        if self.bar_shown && !self.fullscreen_hidden {
            unsafe {
                InvalidateRect(self.hwnd, std::ptr::null(), 0);
            }
        }
    }

    // ---- Timers ---------------------------------------------------------------------

    fn set_timer(&self, id: u32, ms: u32) {
        unsafe {
            let result = SetTimer(self.hwnd, id as usize, ms.max(1), None);
            debug_log!("set_timer id={id} ms={ms} result={result}");
        }
    }

    fn kill_timer(&self, id: u32) {
        unsafe {
            KillTimer(self.hwnd, id as usize);
        }
    }

    fn on_timer(&mut self, id: u32) {
        debug_log!(
            "timer id={id} mode={:?} collapsed={} anim={} drag={}",
            self.mode,
            self.collapsed,
            self.anim.is_some(),
            self.drag.is_some()
        );
        match id {
            TIMER_SAMPLE => self.sample_now(),
            TIMER_REVEAL => self.on_reveal_timer(),
            TIMER_HIDE => self.on_hide_timer(),
            TIMER_ANIMATION => self.animate_step(),
            TIMER_FULLSCREEN => self.on_fullscreen_timer(),
            _ => {}
        }
    }

    // ---- Sampling and formatting ----------------------------------------------------

    fn sample_now(&mut self) {
        let today = local_day_key();
        if self.paused {
            if self.daily.roll_to_day(today) {
                self.traffic_dirty = true;
                self.save_traffic_if_due(false, false);
                self.invalidate();
            }
            self.update_tooltip();
            return;
        }
        match read_interfaces() {
            Ok(rows) => {
                self.rows = rows;
                let now = self.started_at.elapsed();
                let result = self
                    .calculator
                    .update(&self.rows, &self.config.interface, now);
                self.rates = result.rates;
                self.history.push(now, result.rates);
                let rolled = self.daily.add(today, result.up_bytes, result.down_bytes);
                if rolled || result.up_bytes > 0 || result.down_bytes > 0 {
                    self.traffic_dirty = true;
                }
                self.save_traffic_if_due(false, false);
                self.update_tooltip();
                if self.mode == Mode::Detail || (self.mode == Mode::Compact && !self.collapsed) {
                    self.invalidate();
                }
            }
            Err(_) => {
                self.update_tooltip();
            }
        }
    }

    fn save_traffic_if_due(&mut self, force: bool, report_error: bool) {
        if !self.traffic_dirty && !force {
            return;
        }
        if !force && self.last_traffic_save.elapsed() < TRAFFIC_SAVE_INTERVAL {
            return;
        }
        let Some(path) = self.traffic_path.clone() else {
            self.traffic_dirty = false;
            return;
        };
        match traffic::save(&path, &self.daily) {
            Ok(()) => {
                self.traffic_dirty = false;
                self.last_traffic_save = Instant::now();
            }
            Err(error) => {
                if report_error {
                    platform::show_error(
                        "NetSpeedMonitor",
                        &format!("无法保存今日流量：\n{error}"),
                    );
                }
            }
        }
    }

    fn update_tooltip(&mut self) {
        let up = format_rate(self.rates.up, self.config.unit);
        let down = format_rate(self.rates.down, self.config.unit);
        let text = if self.paused {
            format!("已暂停 · ↑ {up} · ↓ {down}")
        } else {
            format!("NetSpeedMonitor · ↑ {up} · ↓ {down}")
        };
        self.tray.set_tooltip(&text);
    }

    fn adapter_label(&self) -> String {
        selection_label(&self.config.interface, &self.rows)
    }

    fn paint(&mut self) {
        if !self.bar_shown || self.fullscreen_hidden {
            return;
        }
        let up = format_rate(self.rates.up, self.config.unit);
        let down = format_rate(self.rates.down, self.config.unit);
        let today_up = format_bytes(self.daily.up_bytes);
        let today_down = format_bytes(self.daily.down_bytes);
        let adapter_label = self.adapter_label();
        let kind = if self.mode == Mode::Detail {
            RenderKind::Detail
        } else if self.collapsed {
            RenderKind::PeekTab
        } else {
            RenderKind::Compact
        };
        let model = RenderModel {
            kind,
            paused: self.paused,
            hovered: self.hovered,
            dragging: self.drag.is_some_and(|drag| drag.active),
            tab_on_left: self.current_dock() == Dock::Right,
            up_text: &up,
            down_text: &down,
            adapter_label: &adapter_label,
            hover_button: self.hover_button,
            dark: self.dark,
            unit: self.config.unit,
            history: &self.history,
            history_end: self.history.end().unwrap_or_default(),
            today_up_text: &today_up,
            today_down_text: &today_down,
        };
        paint_window(self.hwnd, &self.fonts, self.dpi, &model);
    }

    // ---- Pointer handling -----------------------------------------------------------

    fn on_mouse_move(&mut self, x: i32, y: i32) {
        debug_log!(
            "mouse move x={x} y={y} mode={:?} collapsed={} anim={} reveal_scheduled={} suppress={} hovered={}",
            self.mode,
            self.collapsed,
            self.anim.is_some(),
            self.reveal_scheduled,
            self.suppress_hover_reveal,
            self.hovered
        );
        if self.mode == Mode::Detail {
            let hover = detail_button_at(x, y, self.dpi);
            if hover != self.hover_button {
                self.hover_button = hover;
                self.invalidate();
            }
            return;
        }
        if self.drag.is_some() {
            let cursor = cursor_position();
            let threshold = px(DRAG_THRESHOLD_DP, self.dpi);
            let mut activate = false;
            let mut new_position = None;
            if let Some(drag) = self.drag.as_mut() {
                if !drag.active
                    && (cursor.x - drag.press_cursor.x)
                        .abs()
                        .max((cursor.y - drag.press_cursor.y).abs())
                        > threshold
                {
                    drag.active = true;
                    activate = true;
                }
                if drag.active {
                    new_position = Some((cursor.x - drag.offset_x, cursor.y - drag.offset_y));
                }
            }
            if activate {
                self.on_drag_activated();
            }
            if let Some((nx, ny)) = new_position {
                self.move_window_top_left(nx, ny);
            }
            return;
        }
        if self.anim.is_some() {
            request_mouse_leave(self.hwnd);
            return;
        }
        request_mouse_leave(self.hwnd);
        if self.collapsed {
            self.kill_timer(TIMER_HIDE);
            if !self.hovered {
                self.hovered = true;
                self.invalidate();
            }
            if !self.suppress_hover_reveal && !self.reveal_scheduled {
                self.reveal_scheduled = true;
                self.set_timer(TIMER_REVEAL, REVEAL_DELAY_MS);
            }
        } else {
            self.kill_timer(TIMER_HIDE);
            self.zone_poll_active = false;
            self.reveal_scheduled = false;
            self.hold_until = None;
            if !self.hovered {
                self.hovered = true;
                self.invalidate();
            }
        }
    }

    fn on_mouse_leave(&mut self) {
        debug_log!(
            "mouse leave mode={:?} collapsed={} anim={} reveal_scheduled={} suppress={} in_window={}",
            self.mode,
            self.collapsed,
            self.anim.is_some(),
            self.reveal_scheduled,
            self.suppress_hover_reveal,
            cursor_in_window(self.hwnd)
        );
        if self.mode == Mode::Detail {
            if self.hover_button.is_some() {
                self.hover_button = None;
                self.invalidate();
            }
            return;
        }
        if self.drag.is_some() || self.anim.is_some() {
            return;
        }
        self.reveal_scheduled = false;
        if self.collapsed {
            self.suppress_hover_reveal = false;
        }
        self.kill_timer(TIMER_REVEAL);
        let changed = self.hovered;
        self.hovered = false;
        if changed {
            self.invalidate();
        }
        if !self.collapsed && self.auto_hide_active() && self.bar_shown {
            self.hold_until = None;
            self.set_timer(TIMER_HIDE, HIDE_DELAY_MS);
        }
    }

    fn on_left_button_down(&mut self, x: i32, y: i32) {
        debug_log!(
            "left down x={x} y={y} mode={:?} anim={} collapse={} in_window={}",
            self.mode,
            self.anim.is_some(),
            self.collapsed,
            cursor_in_window(self.hwnd)
        );
        if self.mode == Mode::Detail {
            self.pressed_button = detail_button_at(x, y, self.dpi);
            return;
        }
        if !self.bar_shown || self.anim.is_some() || !cursor_in_window(self.hwnd) {
            return;
        }
        let cursor = cursor_position();
        let rect = window_rect(self.hwnd);
        self.reveal_scheduled = false;
        self.kill_timer(TIMER_REVEAL);
        self.kill_timer(TIMER_HIDE);
        self.zone_poll_active = false;
        self.hold_until = None;
        self.hovered = true;
        let foreground = unsafe { GetForegroundWindow() };
        if !foreground.is_null() && foreground != self.hwnd {
            self.previous_foreground = foreground;
        }
        // A WS_EX_NOACTIVATE window cannot reliably own mouse capture. Activate
        // it only for the duration of an explicit press; on release it either
        // opens the detail card (which stays active) or returns focus.
        self.set_activatable(true);
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
            SetForegroundWindow(self.hwnd);
            SetFocus(self.hwnd);
        }
        self.drag = Some(DragState {
            press_cursor: cursor,
            offset_x: cursor.x - rect.left,
            offset_y: cursor.y - rect.top,
            active: false,
            from_peek: self.collapsed,
        });
        unsafe {
            SetCapture(self.hwnd);
        }
        debug_log!(
            "capture acquired={} foreground_is_window={}",
            unsafe { GetCapture() == self.hwnd },
            unsafe { GetForegroundWindow() == self.hwnd }
        );
        self.invalidate();
    }

    fn on_left_button_up(&mut self, x: i32, y: i32) {
        debug_log!(
            "left up x={x} y={y} mode={:?} drag={}",
            self.mode,
            self.drag.is_some()
        );
        if self.mode == Mode::Detail {
            let pressed = self.pressed_button.take();
            let released = detail_button_at(x, y, self.dpi);
            if pressed.is_some() && pressed == released {
                match pressed {
                    Some(CardButton::Close) => self.close_detail_card(true),
                    Some(CardButton::Pause) => self.toggle_pause(),
                    Some(CardButton::Menu) => {
                        if let Some(button) = pressed {
                            self.open_menu_from_detail(button);
                        }
                    }
                    None => {}
                }
            }
            return;
        }

        let Some(drag) = self.drag.take() else {
            return;
        };
        unsafe {
            ReleaseCapture();
        }
        self.finish_pointer_up_impl(drag.active, drag.from_peek);
    }

    fn on_drag_activated(&mut self) {
        self.reveal_scheduled = false;
        self.zone_poll_active = false;
        self.suppress_hover_reveal = false;
        self.kill_timer(TIMER_REVEAL);
        self.kill_timer(TIMER_HIDE);
        self.kill_timer(TIMER_ANIMATION);
        self.anim = None;
        self.collapsed = false;
        self.hovered = true;
        if let Some(drag) = self.drag.as_mut() {
            drag.from_peek = false;
        }
        self.invalidate();
    }

    fn on_capture_changed(&mut self) {
        if self.drag.take().is_some() {
            self.hovered = cursor_in_window(self.hwnd);
            self.restore_after_pointer();
            if self.auto_hide_active() && !self.collapsed {
                self.set_timer(TIMER_HIDE, SETTLE_DELAY_MS);
            }
        }
    }

    fn on_right_button_up(&mut self) {
        if self.mode == Mode::Detail || !self.bar_shown {
            return;
        }
        self.open_menu(self.hwnd, menu_point(), false);
    }

    fn on_focus_lost(&mut self) {
        if self.mode == Mode::Detail {
            self.close_detail_card(false);
        }
    }

    fn on_key_down(&mut self, key: u32) {
        if self.mode == Mode::Detail && key == VK_ESCAPE as u32 {
            self.close_detail_card(true);
        }
    }

    fn on_close_requested(&mut self) {
        if self.mode == Mode::Detail {
            self.close_detail_card(true);
        }
    }

    // ---- Reveal / hide state machine ------------------------------------------------

    fn on_reveal_timer(&mut self) {
        debug_log!(
            "reveal timer collapsed={} in_window={} anim={} suppress={}",
            self.collapsed,
            cursor_in_window(self.hwnd),
            self.anim.is_some(),
            self.suppress_hover_reveal
        );
        self.reveal_scheduled = false;
        if self.mode != Mode::Compact
            || !self.bar_shown
            || !self.collapsed
            || self.drag.is_some()
            || !cursor_in_window(self.hwnd)
        {
            return;
        }
        self.start_reveal_animation();
    }

    fn start_reveal_animation(&mut self) {
        debug_log!(
            "start_reveal_animation mode={:?} shown={} collapsed={} anim={}",
            self.mode,
            self.bar_shown,
            self.collapsed,
            self.anim.is_some()
        );
        if self.mode != Mode::Compact || !self.bar_shown {
            return;
        }
        self.kill_timer(TIMER_HIDE);
        self.kill_timer(TIMER_REVEAL);
        self.reveal_scheduled = false;
        self.zone_poll_active = false;
        self.suppress_hover_reveal = false;
        let target = self.expanded_rect();
        let current = window_rect(self.hwnd);
        self.collapsed = false;
        if current.left == target.left && current.top == target.top {
            self.anim = None;
            self.kill_timer(TIMER_ANIMATION);
            self.hovered = cursor_in_window(self.hwnd);
            self.zone_poll_active = false;
            if self.hovered {
                self.hold_until = None;
                request_mouse_leave(self.hwnd);
            } else if self.auto_hide_active() {
                if self.pointer_in_gap_zone() {
                    self.zone_poll_active = true;
                    self.set_timer(TIMER_HIDE, 120);
                } else {
                    self.set_timer(TIMER_HIDE, self.hide_delay_with_hold(HIDE_DELAY_MS));
                }
            }
            self.invalidate();
            return;
        }
        self.anim = Some(Animation {
            from_x: current.left,
            from_y: current.top,
            to_x: target.left,
            to_y: target.top,
            start: Instant::now(),
            duration: Duration::from_millis(ANIMATION_DURATION_MS),
            purpose: AnimPurpose::Reveal,
        });
        self.set_timer(TIMER_ANIMATION, ANIMATION_FRAME_MS);
        self.invalidate();
    }

    fn start_hide_animation(&mut self) {
        if self.mode != Mode::Compact
            || !self.bar_shown
            || self.drag.is_some()
            || self.anim.is_some()
        {
            return;
        }
        let dock = self.current_dock();
        if !self.auto_hide_active() || !dock.is_side() {
            return;
        }
        let expanded = self.expanded_rect();
        let target = self.peek_rect(dock, expanded);
        let current = window_rect(self.hwnd);
        self.kill_timer(TIMER_HIDE);
        self.kill_timer(TIMER_REVEAL);
        self.zone_poll_active = false;
        self.hovered = false;
        if current.left == target.left && current.top == target.top {
            self.collapsed = true;
            self.invalidate();
            return;
        }
        self.anim = Some(Animation {
            from_x: current.left,
            from_y: current.top,
            to_x: target.left,
            to_y: target.top,
            start: Instant::now(),
            duration: Duration::from_millis(ANIMATION_DURATION_MS),
            purpose: AnimPurpose::Hide,
        });
        self.set_timer(TIMER_ANIMATION, ANIMATION_FRAME_MS);
        self.invalidate();
    }

    fn on_hide_timer(&mut self) {
        if self.mode != Mode::Compact
            || !self.bar_shown
            || self.drag.is_some()
            || self.anim.is_some()
        {
            return;
        }
        if !self.auto_hide_active() {
            return;
        }
        if self.pointer_over_widget() {
            if cursor_in_window(self.hwnd) {
                let changed = !self.hovered;
                self.hovered = true;
                self.zone_poll_active = false;
                request_mouse_leave(self.hwnd);
                if changed {
                    self.invalidate();
                }
            } else {
                // The pointer is in the narrow strip between the inset bar and
                // the screen edge. Poll only while it stays in that strip.
                self.hovered = false;
                self.zone_poll_active = true;
                self.set_timer(TIMER_HIDE, 120);
            }
            return;
        }
        if self.zone_poll_active {
            // It has just left the widget/gap. Give it the normal leave grace
            // period before starting the slide back out.
            self.zone_poll_active = false;
            self.set_timer(TIMER_HIDE, HIDE_DELAY_MS);
            return;
        }
        if !self.collapsed {
            self.hold_until = None;
            self.start_hide_animation();
        }
    }

    fn animate_step(&mut self) {
        let Some(anim) = self.anim else {
            self.kill_timer(TIMER_ANIMATION);
            return;
        };
        let elapsed = anim.start.elapsed().as_secs_f64();
        let duration = anim.duration.as_secs_f64().max(0.001);
        let t = (elapsed / duration).clamp(0.0, 1.0);
        debug_log!("animate t={t:.3} purpose={:?}", anim.purpose);
        let eased = 1.0 - (1.0 - t).powi(3);
        let x = anim.from_x + ((anim.to_x - anim.from_x) as f64 * eased).round() as i32;
        let y = anim.from_y + ((anim.to_y - anim.from_y) as f64 * eased).round() as i32;
        if t < 1.0 {
            self.move_window_top_left(x, y);
            return;
        }
        self.move_window_top_left(anim.to_x, anim.to_y);
        self.anim = None;
        self.kill_timer(TIMER_ANIMATION);
        match anim.purpose {
            AnimPurpose::Reveal => {
                self.collapsed = false;
                let inside = cursor_in_window(self.hwnd);
                self.hovered = inside;
                if inside {
                    self.hold_until = None;
                    self.zone_poll_active = false;
                    request_mouse_leave(self.hwnd);
                } else if self.auto_hide_active() {
                    if self.pointer_in_gap_zone() {
                        self.zone_poll_active = true;
                        self.set_timer(TIMER_HIDE, 120);
                    } else {
                        self.zone_poll_active = false;
                        self.set_timer(TIMER_HIDE, self.hide_delay_with_hold(HIDE_DELAY_MS));
                    }
                }
                self.invalidate();
            }
            AnimPurpose::Hide => {
                self.collapsed = true;
                self.zone_poll_active = false;
                let inside = cursor_in_window(self.hwnd);
                self.hovered = inside;
                if inside {
                    // The pointer lies over the small tab after the window
                    // shrank away from it. Require leaving and re-entering (or
                    // a click) before revealing again, so it cannot bounce.
                    self.suppress_hover_reveal = true;
                    request_mouse_leave(self.hwnd);
                }
                self.invalidate();
            }
        }
    }

    fn hide_delay_with_hold(&self, base: u32) -> u32 {
        match self.hold_until {
            Some(until) => {
                let remaining = until.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    base
                } else {
                    remaining.as_millis().min(u32::MAX as u128) as u32
                }
            }
            None => base,
        }
    }

    // ---- Detail card ----------------------------------------------------------------

    fn open_detail_card(&mut self) {
        if self.mode == Mode::Detail || !self.bar_shown || self.collapsed || self.anim.is_some() {
            return;
        }
        self.kill_timer(TIMER_HIDE);
        self.kill_timer(TIMER_REVEAL);
        self.reveal_scheduled = false;
        self.zone_poll_active = false;
        self.hold_until = None;
        let bar = self.expanded_rect();
        let detail = self.detail_rect_for(bar);
        let foreground = unsafe { GetForegroundWindow() };
        if !foreground.is_null() && foreground != self.hwnd {
            self.previous_foreground = foreground;
        }
        self.mode = Mode::Detail;
        self.hover_button = None;
        self.pressed_button = None;
        self.hovered = false;
        self.set_activatable(true);
        self.set_window_rect(detail, SWP_FRAMECHANGED | SWP_NOACTIVATE);
        unsafe {
            SetForegroundWindow(self.hwnd);
            SetFocus(self.hwnd);
        }
        self.invalidate();
    }

    fn close_detail_card(&mut self, restore_focus: bool) {
        if self.mode != Mode::Detail {
            return;
        }
        self.mode = Mode::Compact;
        self.hover_button = None;
        self.pressed_button = None;
        self.zone_poll_active = false;
        self.set_activatable(false);
        let bar = self.expanded_rect();
        self.collapsed = false;
        self.set_window_rect(bar, SWP_FRAMECHANGED | SWP_NOACTIVATE);
        if restore_focus {
            let previous = self.previous_foreground;
            self.previous_foreground = std::ptr::null_mut();
            if !previous.is_null() && previous != self.hwnd && unsafe { IsWindow(previous) } != 0 {
                unsafe {
                    SetForegroundWindow(previous);
                }
            }
        } else {
            self.previous_foreground = std::ptr::null_mut();
        }
        self.hovered = cursor_in_window(self.hwnd);
        if self.hovered {
            request_mouse_leave(self.hwnd);
            self.hold_until = None;
        } else if self.auto_hide_active() {
            self.set_timer(TIMER_HIDE, SETTLE_DELAY_MS);
        }
        self.invalidate();
    }

    fn open_menu_from_detail(&mut self, button: CardButton) {
        let rect = detail_button_rect(button, self.dpi);
        let window = window_rect(self.hwnd);
        let point = POINT {
            x: window.left + rect.left,
            y: window.top + rect.bottom + px(2, self.dpi),
        };
        self.open_menu(self.hwnd, point, true);
        // A native menu can temporarily take foreground activation. Those
        // focus-loss notifications are an implementation detail of the menu,
        // not a request to close the detail card.
        events::discard(|event| matches!(event, UserEvent::FocusLost));
    }

    // ---- Menu and settings ----------------------------------------------------------

    fn open_menu(&mut self, owner: HWND, point: POINT, below: bool) {
        let interfaces: Vec<MenuInterface> = menu_interfaces(&self.rows)
            .into_iter()
            .map(|row| MenuInterface {
                guid: row.guid.clone(),
                label: row.display_name(),
            })
            .collect();
        let state = MenuState {
            paused: self.paused,
            bar_visible: self.bar_shown,
            auto_hide: self.config.bar.auto_hide,
            startup: self.config.startup,
            fullscreen_hide: self.config.fullscreen_hide,
            sample_interval_ms: self.config.sample_interval_ms,
            unit: self.config.unit,
            theme: self.config.theme,
            selection: &self.config.interface,
            interfaces: &interfaces,
        };
        let action = show_context_menu(owner, point, below, &state);
        self.apply_menu_action(action);
    }

    fn apply_menu_action(&mut self, action: MenuAction) {
        match action {
            MenuAction::TogglePause => self.toggle_pause(),
            MenuAction::ShowHideBar => self.toggle_bar_visibility(),
            MenuAction::ToggleAutoHide => self.toggle_auto_hide(),
            MenuAction::ToggleStartup => self.toggle_startup(),
            MenuAction::ToggleFullscreenHide => self.toggle_fullscreen_hide(),
            MenuAction::SetSampleInterval(ms) => self.set_sample_interval(ms),
            MenuAction::SetUnit(unit) => self.set_unit(unit),
            MenuAction::SetTheme(theme) => self.set_theme(theme),
            MenuAction::Exit => self.exit(),
            MenuAction::SelectAuto => {
                if !matches!(self.config.interface, InterfaceSelection::Auto) {
                    self.config.interface = InterfaceSelection::Auto;
                    self.interface_changed();
                }
            }
            MenuAction::SelectManual(guid) => {
                let changed = !matches!(
                    &self.config.interface,
                    InterfaceSelection::Manual { guid: current } if current == &guid
                );
                if changed {
                    self.config.interface = InterfaceSelection::Manual { guid };
                    self.interface_changed();
                }
            }
            MenuAction::None => {}
        }
    }

    fn interface_changed(&mut self) {
        self.calculator.reset_baseline();
        self.history.clear();
        if self.paused {
            self.update_tooltip();
            self.invalidate();
        } else {
            self.sample_now();
        }
        self.save_config(true);
    }

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        if self.paused {
            self.update_tooltip();
        } else {
            self.calculator.reset_baseline();
            self.history.clear();
            self.sample_now();
        }
        self.invalidate();
    }

    fn toggle_auto_hide(&mut self) {
        self.config.bar.auto_hide = !self.config.bar.auto_hide;
        if !self.config.bar.auto_hide {
            self.hold_until = None;
            self.kill_timer(TIMER_HIDE);
            self.kill_timer(TIMER_REVEAL);
            self.reveal_scheduled = false;
            self.zone_poll_active = false;
            if self.collapsed && self.mode == Mode::Compact {
                self.start_reveal_animation();
            }
        } else if self.auto_hide_active()
            && self.bar_shown
            && self.mode == Mode::Compact
            && !self.collapsed
            && !cursor_in_window(self.hwnd)
        {
            self.set_timer(TIMER_HIDE, HIDE_DELAY_MS);
        }
        self.save_config(true);
    }

    fn toggle_startup(&mut self) {
        let desired = !self.config.startup;
        match autostart::set_enabled(desired) {
            Ok(()) => {
                self.config.startup = desired;
                self.save_config(true);
            }
            Err(error) => {
                platform::show_error(
                    "NetSpeedMonitor",
                    &format!("无法修改开机启动设置：\n{error}"),
                );
            }
        }
    }

    fn apply_theme(&mut self) {
        let dark = theme_is_dark(self.config.theme, system_prefers_light_theme());
        if dark != self.dark {
            self.dark = dark;
            apply_window_chrome(self.hwnd, dark);
        }
        self.invalidate();
    }

    fn on_settings_changed(&mut self) {
        if self.config.theme == ThemeChoice::System {
            self.apply_theme();
        }
    }

    fn set_theme(&mut self, theme: ThemeChoice) {
        if self.config.theme == theme {
            return;
        }
        self.config.theme = theme;
        self.apply_theme();
        self.save_config(true);
    }

    fn set_unit(&mut self, unit: RateUnit) {
        if self.config.unit == unit {
            return;
        }
        self.config.unit = unit;
        self.update_tooltip();
        self.invalidate();
        self.save_config(true);
    }

    fn set_sample_interval(&mut self, ms: u32) {
        if self.config.sample_interval_ms == ms || !SAMPLE_INTERVAL_OPTIONS_MS.contains(&ms) {
            return;
        }
        self.config.sample_interval_ms = ms;
        self.set_timer(TIMER_SAMPLE, ms);
        self.calculator.reset_baseline();
        self.history.clear();
        if self.paused {
            self.update_tooltip();
            self.invalidate();
        } else {
            self.sample_now();
        }
        self.save_config(true);
    }

    fn toggle_fullscreen_hide(&mut self) {
        self.config.fullscreen_hide = !self.config.fullscreen_hide;
        if self.config.fullscreen_hide {
            self.set_timer(TIMER_FULLSCREEN, FULLSCREEN_POLL_MS);
            self.on_fullscreen_timer();
        } else {
            self.kill_timer(TIMER_FULLSCREEN);
            if self.fullscreen_hidden {
                self.restore_after_fullscreen();
            }
        }
        self.save_config(true);
    }

    fn on_fullscreen_timer(&mut self) {
        if !self.config.fullscreen_hide {
            self.kill_timer(TIMER_FULLSCREEN);
            return;
        }
        if self.mode == Mode::Detail
            || self.drag.is_some()
            || self.anim.is_some()
            || !self.bar_shown
        {
            return;
        }
        let active = fullscreen_app_active();
        debug_log!(
            "fullscreen tick active={active} already_hidden={}",
            self.fullscreen_hidden
        );
        if active {
            if unsafe { GetForegroundWindow() } == self.hwnd {
                return;
            }
            if !self.fullscreen_hidden {
                self.fullscreen_hidden = true;
                self.cancel_all_pointer_state();
                self.anim = None;
                self.mode = Mode::Compact;
                self.collapsed = false;
                self.kill_timer(TIMER_REVEAL);
                self.kill_timer(TIMER_HIDE);
                self.kill_timer(TIMER_ANIMATION);
                self.set_activatable(false);
                unsafe {
                    ShowWindow(self.hwnd, SW_HIDE);
                }
            }
        } else if self.fullscreen_hidden {
            self.restore_after_fullscreen();
        }
    }

    fn restore_after_fullscreen(&mut self) {
        self.fullscreen_hidden = false;
        if !self.bar_shown || self.exiting {
            return;
        }
        self.mode = Mode::Compact;
        self.collapsed = false;
        self.anim = None;
        self.cancel_all_pointer_state();
        self.set_activatable(false);
        let rect = self.expanded_rect();
        self.set_window_rect(rect, SWP_FRAMECHANGED | SWP_SHOWWINDOW);
        unsafe {
            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        self.hovered = cursor_in_window(self.hwnd);
        if self.hovered {
            request_mouse_leave(self.hwnd);
        }
        if self.auto_hide_active() {
            self.hold_until = Some(Instant::now() + Duration::from_millis(STARTUP_HOLD_MS as u64));
            self.set_timer(TIMER_HIDE, STARTUP_HOLD_MS);
        }
        self.invalidate();
    }

    fn save_config(&mut self, report_error: bool) {
        self.config.version = crate::config::CONFIG_VERSION;
        if let Some(path) = &self.config_path
            && let Err(error) = save_config_file(path, &self.config)
            && report_error
        {
            platform::show_error("NetSpeedMonitor", &format!("无法保存设置：\n{error}"));
        }
    }

    fn toggle_bar_visibility(&mut self) {
        if self.bar_shown {
            self.bar_shown = false;
            self.fullscreen_hidden = false;
            self.cancel_all_pointer_state();
            self.mode = Mode::Compact;
            self.anim = None;
            self.kill_timer(TIMER_REVEAL);
            self.kill_timer(TIMER_HIDE);
            self.kill_timer(TIMER_ANIMATION);
            self.set_activatable(false);
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        } else {
            self.bar_shown = true;
            self.mode = Mode::Compact;
            self.collapsed = false;
            self.anim = None;
            self.cancel_all_pointer_state();
            self.set_activatable(false);
            let rect = self.expanded_rect();
            self.set_window_rect(rect, SWP_FRAMECHANGED | SWP_SHOWWINDOW);
            unsafe {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.hovered = cursor_in_window(self.hwnd);
            if self.hovered {
                request_mouse_leave(self.hwnd);
            }
            if self.auto_hide_active() {
                self.hold_until =
                    Some(Instant::now() + Duration::from_millis(STARTUP_HOLD_MS as u64));
                self.set_timer(TIMER_HIDE, STARTUP_HOLD_MS);
            }
            self.invalidate();
        }
    }

    fn reveal_from_tray(&mut self) {
        if self.fullscreen_hidden {
            return;
        }
        if !self.bar_shown {
            self.toggle_bar_visibility();
            return;
        }
        if self.mode == Mode::Detail {
            unsafe {
                SetForegroundWindow(self.hwnd);
                SetFocus(self.hwnd);
            }
            return;
        }
        self.hold_until = Some(Instant::now() + Duration::from_millis(STARTUP_HOLD_MS as u64));
        self.suppress_hover_reveal = false;
        self.zone_poll_active = false;
        if self.collapsed || matches!(self.anim.map(|a| a.purpose), Some(AnimPurpose::Hide)) {
            self.start_reveal_animation();
        } else if self.auto_hide_active() {
            self.set_timer(TIMER_HIDE, STARTUP_HOLD_MS);
        }
        self.invalidate();
    }

    fn cancel_all_pointer_state(&mut self) {
        if self.drag.take().is_some() {
            unsafe {
                ReleaseCapture();
            }
        }
        self.hovered = false;
        self.zone_poll_active = false;
        self.reveal_scheduled = false;
        self.suppress_hover_reveal = false;
        self.hover_button = None;
        self.pressed_button = None;
        self.hold_until = None;
        self.previous_foreground = std::ptr::null_mut();
    }

    fn exit(&mut self) {
        if self.exiting {
            return;
        }
        self.exiting = true;
        self.kill_timer(TIMER_SAMPLE);
        self.kill_timer(TIMER_REVEAL);
        self.kill_timer(TIMER_HIDE);
        self.kill_timer(TIMER_ANIMATION);
        self.kill_timer(TIMER_FULLSCREEN);
        self.tray.remove();
        self.save_config(false);
        self.save_traffic_if_due(true, false);
        unsafe {
            PostQuitMessage(0);
        }
    }

    // ---- Drag finishing --------------------------------------------------------------

    fn finish_pointer_up_impl(&mut self, active: bool, from_peek: bool) {
        if active {
            self.finish_drag();
            self.restore_after_pointer();
            return;
        }
        if !cursor_in_window(self.hwnd) {
            self.restore_after_pointer();
            if self.auto_hide_active() && !self.collapsed {
                self.set_timer(TIMER_HIDE, HIDE_DELAY_MS);
            }
            return;
        }
        if from_peek || self.collapsed {
            self.start_reveal_animation();
            self.restore_after_pointer();
        } else {
            self.open_detail_card();
        }
    }

    fn finish_drag(&mut self) {
        self.kill_timer(TIMER_REVEAL);
        self.kill_timer(TIMER_HIDE);
        self.kill_timer(TIMER_ANIMATION);
        self.anim = None;
        self.hold_until = None;
        self.reveal_scheduled = false;
        self.zone_poll_active = false;
        self.suppress_hover_reveal = false;
        let cursor = cursor_position();
        let mut monitor = monitor_for_point(cursor)
            .or_else(|| monitor_for_window(self.hwnd))
            .unwrap_or_else(|| self.monitor.clone());
        let (w, h) = (px(BAR_W_DP, monitor.dpi), px(BAR_H_DP, monitor.dpi));
        if monitor.dpi != self.dpi {
            self.dpi = monitor.dpi;
            self.fonts = Fonts::new(self.dpi);
        }
        monitor.dpi = self.dpi;
        self.monitor = monitor.clone();

        let (w, h) = (w.max(1), h.max(1));
        let current = window_rect(self.hwnd);
        let rect = IRect::new(current.left, current.top, current.left + w, current.top + h);
        let margin = px(WINDOW_MARGIN_DP, self.dpi);
        let snap = px(SNAP_DP, self.dpi);
        let (rect, dock) = snap_rect(rect, monitor.work, w, h, margin, snap);

        self.collapsed = false;
        self.config.bar.placement = Some(self.placement_for_rect(rect, dock, &monitor));
        self.set_window_rect(rect, SWP_NOACTIVATE | SWP_FRAMECHANGED);
        self.save_config(true);

        self.hovered = cursor_in_window(self.hwnd);
        if self.hovered {
            request_mouse_leave(self.hwnd);
        }
        if self.auto_hide_active() {
            self.set_timer(TIMER_HIDE, SETTLE_DELAY_MS);
        }
        self.invalidate();
    }

    // ---- DPI / display changes --------------------------------------------------------

    fn on_dpi_changed(&mut self, new_dpi: u32) {
        let new_dpi = new_dpi.max(96);
        if new_dpi == self.dpi {
            return;
        }
        self.dpi = new_dpi;
        self.fonts = Fonts::new(new_dpi);
        let mut monitor = monitor_for_window(self.hwnd).unwrap_or_else(|| self.monitor.clone());
        monitor.dpi = new_dpi;
        self.monitor = monitor;

        if self.drag.is_some() {
            if self.mode == Mode::Compact && self.bar_shown {
                let (w, h) = self.compact_size();
                let current = window_rect(self.hwnd);
                self.set_window_rect(
                    IRect::new(current.left, current.top, current.left + w, current.top + h),
                    SWP_NOACTIVATE,
                );
                self.invalidate();
            }
            return;
        }

        self.kill_timer(TIMER_REVEAL);
        self.kill_timer(TIMER_HIDE);
        self.kill_timer(TIMER_ANIMATION);
        self.anim = None;
        self.reveal_scheduled = false;
        if self.mode == Mode::Detail {
            let bar = self.expanded_rect();
            let detail = self.detail_rect_for(bar);
            self.set_window_rect(detail, SWP_NOACTIVATE);
        } else if self.collapsed && self.auto_hide_active() {
            let dock = self.current_dock();
            let expanded = self.expanded_rect();
            let peek = self.peek_rect(dock, expanded);
            self.set_window_rect(peek, SWP_NOACTIVATE);
        } else {
            self.collapsed = false;
            let rect = self.expanded_rect();
            self.set_window_rect(rect, SWP_NOACTIVATE);
        }
        self.hovered = cursor_in_window(self.hwnd);
        if self.hovered && self.mode == Mode::Compact {
            request_mouse_leave(self.hwnd);
        }
        self.invalidate();
    }

    fn on_display_changed(&mut self) {
        let Some(monitor) = monitor_for_window(self.hwnd) else {
            return;
        };
        if monitor.dpi != self.dpi {
            let dpi = monitor.dpi;
            self.monitor = monitor;
            self.on_dpi_changed(dpi);
            return;
        }
        self.monitor = monitor;
        if self.mode == Mode::Detail {
            let detail = self.detail_rect_for(self.expanded_rect());
            self.set_window_rect(detail, SWP_NOACTIVATE);
        } else if self.collapsed && self.auto_hide_active() {
            let dock = self.current_dock();
            let peek = self.peek_rect(dock, self.expanded_rect());
            self.set_window_rect(peek, SWP_NOACTIVATE);
        } else if self.drag.is_none() {
            self.collapsed = false;
            let (w, h) = self.compact_size();
            let rect = window_rect(self.hwnd);
            let rect = IRect::new(rect.left, rect.top, rect.left + w, rect.top + h)
                .clamp_window(self.monitor.work, (w, h));
            self.set_window_rect(rect, SWP_NOACTIVATE);
            let dock = self.current_dock();
            self.config.bar.placement = Some(self.placement_for_rect(rect, dock, &self.monitor));
        }
        self.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(dpi: u32) -> MonitorInfo {
        MonitorInfo {
            device: "DISPLAY1".into(),
            bounds: IRect::new(0, 0, 1920, 1080),
            work: IRect::new(0, 0, 1920, 1032),
            dpi,
            primary: true,
        }
    }

    #[test]
    fn default_placement_is_bottom_right_above_the_taskbar() {
        let m = monitor(96);
        let placement = default_placement(&m);
        assert_eq!(placement.dock, Dock::Right);
        let rect = expanded_rect_from_placement(&m, &placement);
        assert_eq!(rect, IRect::new(1722, 998, 1912, 1024));
        assert_eq!(m.work.bottom - rect.bottom, 8);
        assert_eq!(m.work.right - rect.right, 8);
    }

    #[test]
    fn restoring_placement_normalizes_docked_axes_and_clamps() {
        let m = monitor(96);
        let placement = Placement {
            monitor: "DISPLAY1".into(),
            dock: Dock::Right,
            x_dp: -5000,
            y_dp: 5000,
        };
        let rect = expanded_rect_from_placement(&m, &placement);
        assert_eq!(rect, IRect::new(1722, 1006, 1912, 1032));
    }

    #[test]
    fn snap_prefers_a_side_edge_when_dropped_in_a_corner() {
        let work = monitor(96).work;
        let dropped = IRect::new(1725, 1001, 1915, 1027);
        let (snapped, dock) = snap_rect(dropped, work, 190, 26, 8, 12);
        assert_eq!(dock, Dock::Right);
        assert_eq!(snapped, IRect::new(1722, 1001, 1912, 1027));
    }

    #[test]
    fn snap_supports_top_and_bottom_but_only_within_threshold() {
        let work = monitor(96).work;
        let top = IRect::new(800, 5, 990, 31);
        let (snapped, dock) = snap_rect(top, work, 190, 26, 8, 12);
        assert_eq!(dock, Dock::Top);
        assert_eq!(snapped.top, 8);
        let bottom = IRect::new(800, 999, 990, 1025);
        let (_, dock) = snap_rect(bottom, work, 190, 26, 8, 12);
        assert_eq!(dock, Dock::Bottom);
        let center = IRect::new(500, 400, 690, 426);
        let (snapped, dock) = snap_rect(center, work, 190, 26, 8, 12);
        assert_eq!(dock, Dock::None);
        assert_eq!(snapped, center);
    }

    #[test]
    fn dropping_offscreen_without_snap_is_clamped_into_work_area() {
        let work = monitor(96).work;
        let outside = IRect::new(1900, 400, 2090, 426);
        let (snapped, dock) = snap_rect(outside, work, 190, 26, 8, 12);
        assert_eq!(dock, Dock::None);
        assert_eq!(snapped.right, 1920);
        assert_eq!(snapped.left, 1730);
    }

    #[test]
    fn dark_light_and_system_theme_choices_resolve_as_expected() {
        assert!(theme_is_dark(ThemeChoice::Dark, true));
        assert!(!theme_is_dark(ThemeChoice::Light, false));
        assert!(!theme_is_dark(ThemeChoice::System, true));
        assert!(theme_is_dark(ThemeChoice::System, false));
    }
}
