use std::ffi::c_void;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, GetTextExtentPoint32W,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, DT_WORDBREAK, FF_SWISS, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow,
    DispatchMessageW, GetClientRect, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    IsWindowVisible, KillTimer, LoadCursorW, LoadImageW, PostQuitMessage, RegisterClassExW,
    SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, TranslateMessage, CW_USEDEFAULT,
    GWLP_USERDATA, HCURSOR, HICON, HWND_TOPMOST, ICONINFO, IDC_ARROW, IDC_HAND, IMAGE_ICON,
    LR_DEFAULTCOLOR, MINMAXINFO, MSG, SIZE_MINIMIZED, SM_CXICON, SM_CXSMICON, SM_CYICON,
    SM_CYSMICON, SWP_NOACTIVATE, SWP_NOZORDER, WM_APP, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSEXW,
    WS_CAPTION, WS_EX_TOPMOST, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

use battery_monitor::icon::{render_app_tile_rgba, sdf_round_box, sdf_segment};
use battery_monitor::model::{
    cmp_ignore_case, BatteryLevel, BatteryProvider, BatterySmoother, DeviceBattery,
    LowBatteryAlertTracker,
};
use battery_monitor::providers::{default_providers, poll_all_providers};

use crate::autostart;
use crate::config::{self, AppConfig, PollInterval, POLL_INTERVAL_OPTIONS};
use crate::taskbar::{draw_device_icon, TaskbarOverlay};
use crate::tray::{
    clear_tray_handlers, hide_window_hwnd, init_tray, post_to_main, show_window_near_tray,
    TrayHandle,
};

pub const WM_APP_TOGGLE_MAIN: u32 = WM_APP + 10;
pub const WM_APP_SHOW_MAIN: u32 = WM_APP + 11;
pub const WM_APP_STATE_CHANGED: u32 = WM_APP + 12;
pub const WM_APP_SYNC_MENU: u32 = WM_APP + 13;
pub const WM_APP_QUIT: u32 = WM_APP + 14;

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const TIMER_ELAPSED_ID: usize = 2;
const ELAPSED_REFRESH_MS: u32 = 5_000;

const MAIN_CLASS_NAME: windows::core::PCWSTR = w!("BatteryMonitorMainWindow");
const OWNER_CLASS_NAME: windows::core::PCWSTR = w!("BatteryMonitorHiddenOwner");

const BG_MAIN: [u8; 3] = [18, 20, 26];
const BG_CARD: [u8; 3] = [27, 31, 41];
const BORDER_CARD: [u8; 3] = [45, 52, 68];
const BG_BADGE: [u8; 3] = [38, 45, 61];
const BG_BTN: [u8; 3] = [36, 42, 56];
const BG_BTN_HOVER: [u8; 3] = [51, 60, 79];
const BG_BTN_DISABLED: [u8; 3] = [26, 30, 40];
const BG_PILL_SELECTED: [u8; 3] = [14, 99, 156];
const BG_PILL_HOVER: [u8; 3] = [38, 46, 62];
const TEXT_PRIMARY: [u8; 3] = [241, 245, 249];
const TEXT_MUTED: [u8; 3] = [148, 163, 184];
const TEXT_SUBTLE: [u8; 3] = [203, 213, 225];
const COLOR_BLUE: [u8; 3] = [96, 165, 250];
const COLOR_GREEN: [u8; 3] = [52, 211, 153];
const COLOR_AMBER: [u8; 3] = [251, 191, 36];
const COLOR_RED: [u8; 3] = [248, 113, 113];
const COLOR_SLATE: [u8; 3] = [100, 116, 139];

pub enum PollCommand {
    PollNow,
    SetInterval(PollInterval),
    Stop,
}

struct SharedState {
    devices: Arc<[DeviceBattery]>,
    last_updated: Option<Instant>,
    polling: bool,
    poll_interval: PollInterval,
    low_battery_alert: Option<String>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            devices: Arc::from([]),
            last_updated: None,
            polling: false,
            poll_interval: PollInterval::DEFAULT,
            low_battery_alert: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowEvent {
    TrayLeftClick,
    ShowRequested,
    HideRequested,
    CloseRequested,
    QuitRequested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowAction {
    None,
    ShowWindow,
    HideWindow,
    ExitApp,
}

/// Pure, provable state machine governing window visibility, close-to-tray,
/// and anti-stranding invariants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowTrayMachine {
    pub visible: bool,
    pub has_tray: bool,
    pub exiting: bool,
}

impl WindowTrayMachine {
    pub const fn new(has_tray: bool) -> Self {
        Self {
            visible: !has_tray,
            has_tray,
            exiting: false,
        }
    }

    pub fn transition(&mut self, ev: WindowEvent) -> WindowAction {
        if self.exiting {
            return WindowAction::None;
        }
        match ev {
            WindowEvent::QuitRequested => {
                self.exiting = true;
                self.visible = false;
                WindowAction::ExitApp
            }
            WindowEvent::CloseRequested => {
                if self.has_tray {
                    self.visible = false;
                    WindowAction::HideWindow
                } else {
                    self.exiting = true;
                    self.visible = false;
                    WindowAction::ExitApp
                }
            }
            WindowEvent::TrayLeftClick => {
                if self.visible && self.has_tray {
                    self.visible = false;
                    WindowAction::HideWindow
                } else {
                    self.visible = true;
                    WindowAction::ShowWindow
                }
            }
            WindowEvent::ShowRequested => {
                self.visible = true;
                WindowAction::ShowWindow
            }
            WindowEvent::HideRequested => {
                if self.has_tray {
                    self.visible = false;
                    WindowAction::HideWindow
                } else {
                    WindowAction::None
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlId {
    Refresh,
    Interval(u64),
    OverlayCheckbox,
    AutostartCheckbox,
    Hide,
    Quit,
}

struct FontSet {
    dpi: u32,
    card_title: HFONT,
    level: HFONT,
    body: HFONT,
    small: HFONT,
}

impl FontSet {
    unsafe fn new(dpi: u32) -> Self {
        let scale = (dpi as f32 / 96.0).max(1.0);
        Self {
            dpi,
            card_title: create_font(-(14.0 * scale).round() as i32, 600),
            level: create_font(-(15.5 * scale).round() as i32, 700),
            body: create_font(-(13.0 * scale).round() as i32, 400),
            small: create_font(-(11.5 * scale).round() as i32, 400),
        }
    }
}

impl Drop for FontSet {
    fn drop(&mut self) {
        unsafe {
            for f in [self.card_title, self.level, self.body, self.small] {
                if !f.0.is_null() {
                    let _ = DeleteObject(f);
                }
            }
        }
    }
}

struct PaintSurface {
    hdc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
    byte_len: usize,
}

impl PaintSurface {
    unsafe fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let byte_len = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        let hdc = CreateCompatibleDC(None);
        if hdc.0.is_null() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        else {
            let _ = DeleteDC(hdc);
            return None;
        };
        if bits_ptr.is_null() {
            let _ = DeleteObject(bitmap);
            let _ = DeleteDC(hdc);
            return None;
        }
        let old_bitmap = SelectObject(hdc, bitmap);
        Some(Self {
            hdc,
            bitmap,
            old_bitmap,
            bits: bits_ptr as *mut u8,
            width,
            height,
            byte_len,
        })
    }

    unsafe fn slice_mut(&mut self) -> &mut [u8] {
        std::slice::from_raw_parts_mut(self.bits, self.byte_len)
    }
}

impl Drop for PaintSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_bitmap);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.hdc);
        }
    }
}

struct MainWinState {
    lifecycle: WindowTrayMachine,
    timer_active: bool,
    tracking_mouse: bool,
    cached_dpi: u32,
    scroll_y: i32,
    max_scroll_y: i32,
    hovered: Option<ControlId>,
    pressed: Option<ControlId>,
    controls: Vec<(RECT, ControlId, bool)>,
    fonts: Option<FontSet>,
    paint_surface: Option<PaintSurface>,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
    state: Arc<Mutex<SharedState>>,
    cmd_tx: Sender<PollCommand>,
    poller_handle: Option<JoinHandle<()>>,
    tray: Option<TrayHandle>,
    overlay: Arc<TaskbarOverlay>,
    app_config: Arc<Mutex<AppConfig>>,
    autostart_flag: Arc<AtomicBool>,
    autostart_error: Arc<Mutex<Option<String>>>,
    last_tooltip: String,
}

impl MainWinState {
    fn shutdown(&mut self) {
        clear_tray_handlers();
        self.tray.take();
        let _ = self.cmd_tx.send(PollCommand::Stop);
        if let Some(handle) = self.poller_handle.take() {
            let _ = handle.join();
        }
        self.overlay.shutdown();
    }

    fn sync_tooltip(&mut self) {
        let tooltip = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            build_tooltip(&guard.devices)
        };
        if tooltip != self.last_tooltip {
            if let Some(tray) = &self.tray {
                tray.set_tooltip(&tooltip);
            }
            self.last_tooltip = tooltip;
        }
    }

    fn sync_tray_checks(&self) {
        if let Some(tray) = &self.tray {
            let show_overlay = self
                .app_config
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .show_taskbar_overlay;
            let autostart_on = self.autostart_flag.load(Ordering::SeqCst);
            tray.set_overlay_checked(show_overlay);
            tray.set_autostart_checked(autostart_on);
        }
    }
}

pub fn run_native_app() {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let hinstance = HINSTANCE(module.0);

        let bg_brush = CreateSolidBrush(COLORREF(
            (BG_MAIN[0] as u32) | ((BG_MAIN[1] as u32) << 8) | ((BG_MAIN[2] as u32) << 16),
        ));
        let app_icon_big = load_win32_app_icon(hinstance, false).unwrap_or_default();
        let app_icon_sm = load_win32_app_icon(hinstance, true).unwrap_or_default();
        let cursor_arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let cursor_hand = LoadCursorW(None, IDC_HAND).unwrap_or_default();

        // Hidden unowned popup acts as owner so the main window has full Windows 11
        // caption/rounded frame without appearing as a button on the taskbar.
        let owner_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(owner_wnd_proc),
            hInstance: hinstance,
            lpszClassName: OWNER_CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassExW(&owner_wc);

        let owner_hwnd = CreateWindowExW(
            Default::default(),
            OWNER_CLASS_NAME,
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();

        let main_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinstance,
            hIcon: app_icon_big,
            hIconSm: app_icon_sm,
            hCursor: cursor_arrow,
            hbrBackground: bg_brush,
            lpszClassName: MAIN_CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassExW(&main_wc);

        let win_style =
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_THICKFRAME;
        let win_ex_style = WS_EX_TOPMOST;

        let mut initial_rect = RECT {
            left: 0,
            top: 0,
            right: 360,
            bottom: 440,
        };
        let _ = AdjustWindowRectExForDpi(&mut initial_rect, win_style, false, win_ex_style, 96);

        let Ok(main_hwnd) = CreateWindowExW(
            win_ex_style,
            MAIN_CLASS_NAME,
            w!("Monitor de Baterías"),
            win_style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            initial_rect.right - initial_rect.left,
            initial_rect.bottom - initial_rect.top,
            owner_hwnd,
            None,
            hinstance,
            None,
        ) else {
            cleanup_window_resources(owner_hwnd, bg_brush, app_icon_big, app_icon_sm);
            return;
        };

        apply_dark_titlebar_and_corners(main_hwnd);
        resize_for_window_dpi(main_hwnd, win_style, win_ex_style);

        let hwnd_raw = main_hwnd.0 as isize;
        let loaded_cfg = config::load();
        let initial_interval = loaded_cfg.poll_interval;
        let initial_overlay = loaded_cfg.show_taskbar_overlay;

        let app_config = Arc::new(Mutex::new(loaded_cfg));
        let autostart_flag = Arc::new(AtomicBool::new(autostart::is_enabled()));
        let autostart_error = Arc::new(Mutex::new(None));

        let shared_state = Arc::new(Mutex::new(SharedState {
            devices: Arc::from([]),
            last_updated: None,
            polling: true,
            poll_interval: initial_interval,
            low_battery_alert: None,
        }));

        let (cmd_tx, cmd_rx) = mpsc::channel::<PollCommand>();
        let overlay = Arc::new(TaskbarOverlay::spawn(hwnd_raw, initial_overlay));

        let tray = match init_tray(
            hwnd_raw,
            cmd_tx.clone(),
            Arc::clone(&overlay),
            Arc::clone(&app_config),
            Arc::clone(&autostart_flag),
            Arc::clone(&autostart_error),
        ) {
            Ok(handle) => Some(handle),
            Err(err) => {
                eprintln!("No se pudo inicializar el icono de bandeja: {err}");
                None
            }
        };

        let poller_handle = spawn_poller(
            default_providers(),
            Arc::clone(&shared_state),
            cmd_rx,
            hwnd_raw,
            Arc::clone(&overlay),
            initial_interval,
        );

        let tray_failed = tray.is_none();
        let initial_dpi = match GetDpiForWindow(main_hwnd) {
            0 => 96,
            d => d,
        };

        let win_state = Box::new(MainWinState {
            lifecycle: WindowTrayMachine::new(!tray_failed),
            timer_active: false,
            tracking_mouse: false,
            cached_dpi: initial_dpi,
            scroll_y: 0,
            max_scroll_y: 0,
            hovered: None,
            pressed: None,
            controls: Vec::with_capacity(12),
            fonts: None,
            paint_surface: None,
            cursor_arrow,
            cursor_hand,
            state: shared_state,
            cmd_tx,
            poller_handle: Some(poller_handle),
            tray,
            overlay,
            app_config,
            autostart_flag,
            autostart_error,
            last_tooltip: String::new(),
        });

        SetWindowLongPtrW(main_hwnd, GWLP_USERDATA, Box::into_raw(win_state) as isize);

        // If creating the system tray icon failed (e.g. in release builds without console),
        // open the main window so the process never remains stranded and invisible.
        if tray_failed {
            post_to_main(hwnd_raw, WM_APP_SHOW_MAIN);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        cleanup_window_resources(owner_hwnd, bg_brush, app_icon_big, app_icon_sm);
    }
}

unsafe fn cleanup_window_resources(
    owner_hwnd: HWND,
    bg_brush: HBRUSH,
    app_icon_big: HICON,
    app_icon_sm: HICON,
) {
    if !owner_hwnd.0.is_null() {
        let _ = DestroyWindow(owner_hwnd);
    }
    if !bg_brush.0.is_null() {
        let _ = DeleteObject(bg_brush);
    }
    if !app_icon_big.0.is_null() {
        let _ = DestroyIcon(app_icon_big);
    }
    if !app_icon_sm.0.is_null() && app_icon_sm != app_icon_big {
        let _ = DestroyIcon(app_icon_sm);
    }
}

unsafe fn apply_dark_titlebar_and_corners(hwnd: HWND) {
    let dark = BOOL(1);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const BOOL as *const c_void,
        std::mem::size_of::<BOOL>() as u32,
    );
    let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner as *const DWM_WINDOW_CORNER_PREFERENCE as *const c_void,
        std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
    );
}

unsafe fn resize_for_window_dpi(
    hwnd: HWND,
    style: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE,
    ex_style: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE,
) {
    let dpi = match GetDpiForWindow(hwnd) {
        0 => 96,
        d => d,
    };
    let scale = (dpi as f32 / 96.0).max(1.0);
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: (360.0 * scale).round() as i32,
        bottom: (440.0 * scale).round() as i32,
    };
    if AdjustWindowRectExForDpi(&mut rc, style, false, ex_style, dpi).is_ok() {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            rc.right - rc.left,
            rc.bottom - rc.top,
            SWP_NOACTIVATE | SWP_NOZORDER | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE,
        );
    }
}

unsafe fn show_main_window(hwnd: HWND, st: &mut MainWinState) {
    st.lifecycle.visible = true;
    show_window_near_tray(hwnd);
    if !st.timer_active {
        let _ = SetTimer(hwnd, TIMER_ELAPSED_ID, ELAPSED_REFRESH_MS, None);
        st.timer_active = true;
    }
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe fn hide_main_window(hwnd: HWND, st: &mut MainWinState) {
    st.lifecycle.visible = false;
    if st.timer_active {
        let _ = KillTimer(hwnd, TIMER_ELAPSED_ID);
        st.timer_active = false;
    }
    st.hovered = None;
    st.pressed = None;
    hide_window_hwnd(hwnd);
}

unsafe fn apply_window_action(hwnd: HWND, st: &mut MainWinState, ev: WindowEvent) {
    match st.lifecycle.transition(ev) {
        WindowAction::None => {}
        WindowAction::ShowWindow => show_main_window(hwnd, st),
        WindowAction::HideWindow => hide_main_window(hwnd, st),
        WindowAction::ExitApp => {
            let _ = DestroyWindow(hwnd);
        }
    }
}

unsafe extern "system" fn owner_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MainWinState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),

        WM_GETMINMAXINFO => {
            if lparam.0 == 0 {
                return LRESULT(0);
            }
            let st = &*ptr;
            let scale = (st.cached_dpi as f32 / 96.0).max(1.0);
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = (320.0 * scale).round() as i32;
            mmi.ptMinTrackSize.y = (300.0 * scale).round() as i32;
            LRESULT(0)
        }

        WM_DPICHANGED => {
            let st = &mut *ptr;
            let next_dpi = (wparam.0 & 0xFFFF) as u32;
            st.cached_dpi = if next_dpi > 0 {
                next_dpi
            } else {
                match GetDpiForWindow(hwnd) {
                    0 => 96,
                    d => d,
                }
            };
            st.fonts = None;
            st.paint_surface = None;
            if lparam.0 != 0 {
                let suggested = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }

        WM_SIZE => {
            let st = &mut *ptr;
            if wparam.0 as u32 == SIZE_MINIMIZED {
                if st.tray.is_some() {
                    hide_main_window(hwnd, st);
                }
            } else if IsWindowVisible(hwnd).as_bool() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_PAINT => {
            let st = &mut *ptr;
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.0.is_null() {
                paint_main_window(hwnd, hdc, st);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }

        WM_SETCURSOR => {
            let st = &*ptr;
            let loword = (lparam.0 & 0xFFFF) as u16;
            if loword == 1 {
                // HTCLIENT
                SetCursor(if st.hovered.is_some() {
                    st.cursor_hand
                } else {
                    st.cursor_arrow
                });
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_MOUSEMOVE => {
            let st = &mut *ptr;
            if !st.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    st.tracking_mouse = true;
                }
            }
            let pt = point_from_lparam(lparam);
            let next_hover = hit_test_control(&st.controls, pt);
            if next_hover != st.hovered {
                st.hovered = next_hover;
                SetCursor(if st.hovered.is_some() {
                    st.cursor_hand
                } else {
                    st.cursor_arrow
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_MOUSELEAVE_MSG => {
            let st = &mut *ptr;
            st.tracking_mouse = false;
            if st.hovered.is_some() || st.pressed.is_some() {
                st.hovered = None;
                st.pressed = None;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_LBUTTONDOWN => {
            let st = &mut *ptr;
            let pt = point_from_lparam(lparam);
            st.pressed = hit_test_control(&st.controls, pt);
            LRESULT(0)
        }

        WM_LBUTTONUP => {
            let st = &mut *ptr;
            let pt = point_from_lparam(lparam);
            let released_on = hit_test_control(&st.controls, pt);
            let clicked = st.pressed.take().filter(|p| Some(*p) == released_on);
            if let Some(ctrl) = clicked {
                handle_control_click(hwnd, st, ctrl);
            }
            LRESULT(0)
        }

        WM_MOUSEWHEEL => {
            let st = &mut *ptr;
            if st.max_scroll_y > 0 {
                let delta = ((wparam.0 >> 16) as i16) as i32;
                let step = ((36.0 * (st.cached_dpi as f32 / 96.0)).round() as i32).max(24);
                let next_scroll = (st.scroll_y - (delta * step) / 120).clamp(0, st.max_scroll_y);
                if next_scroll != st.scroll_y {
                    st.scroll_y = next_scroll;
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == TIMER_ELAPSED_ID {
                if IsWindowVisible(hwnd).as_bool() {
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    let st = &mut *ptr;
                    hide_main_window(hwnd, st);
                }
            }
            LRESULT(0)
        }

        WM_APP_TOGGLE_MAIN => {
            let st = &mut *ptr;
            st.lifecycle.visible = IsWindowVisible(hwnd).as_bool();
            apply_window_action(hwnd, st, WindowEvent::TrayLeftClick);
            LRESULT(0)
        }

        WM_APP_SHOW_MAIN => {
            let st = &mut *ptr;
            apply_window_action(hwnd, st, WindowEvent::ShowRequested);
            LRESULT(0)
        }

        WM_APP_STATE_CHANGED => {
            let st = &mut *ptr;
            st.sync_tooltip();
            if IsWindowVisible(hwnd).as_bool() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_APP_SYNC_MENU => {
            let st = &mut *ptr;
            st.sync_tray_checks();
            if IsWindowVisible(hwnd).as_bool() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_SETTINGCHANGE => {
            let st = &mut *ptr;
            if let Some(tray) = &mut st.tray {
                tray.refresh_theme_icon();
            }
            st.overlay.notify_theme_changed();
            LRESULT(0)
        }

        WM_APP_QUIT => {
            let st = &mut *ptr;
            apply_window_action(hwnd, st, WindowEvent::QuitRequested);
            LRESULT(0)
        }

        WM_CLOSE => {
            let st = &mut *ptr;
            apply_window_action(hwnd, st, WindowEvent::CloseRequested);
            LRESULT(0)
        }

        WM_DESTROY => {
            let st = &mut *ptr;
            if st.timer_active {
                let _ = KillTimer(hwnd, TIMER_ELAPSED_ID);
                st.timer_active = false;
            }
            st.shutdown();
            PostQuitMessage(0);
            LRESULT(0)
        }

        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn handle_control_click(hwnd: HWND, st: &mut MainWinState, ctrl: ControlId) {
    match ctrl {
        ControlId::Refresh => {
            let _ = st.cmd_tx.send(PollCommand::PollNow);
            let _ = InvalidateRect(hwnd, None, false);
        }
        ControlId::Interval(secs) => {
            let interval = PollInterval::clamped(secs);
            let cfg_snapshot = {
                let mut cfg = st.app_config.lock().unwrap_or_else(|e| e.into_inner());
                if cfg.poll_interval == interval {
                    return;
                }
                cfg.poll_interval = interval;
                *cfg
            };
            config::save(&cfg_snapshot);
            let _ = st.cmd_tx.send(PollCommand::SetInterval(interval));
            let _ = InvalidateRect(hwnd, None, false);
        }
        ControlId::OverlayCheckbox => {
            let cfg_snapshot = {
                let mut cfg = st.app_config.lock().unwrap_or_else(|e| e.into_inner());
                cfg.show_taskbar_overlay = !cfg.show_taskbar_overlay;
                *cfg
            };
            config::save(&cfg_snapshot);
            st.overlay.set_enabled(cfg_snapshot.show_taskbar_overlay);
            st.sync_tray_checks();
            let _ = InvalidateRect(hwnd, None, false);
        }
        ControlId::AutostartCheckbox => {
            let next = !st.autostart_flag.load(Ordering::SeqCst);
            match autostart::set_enabled(next) {
                Ok(()) => {
                    st.autostart_flag.store(next, Ordering::SeqCst);
                    *st.autostart_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
                }
                Err(err) => {
                    *st.autostart_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(err);
                }
            }
            st.sync_tray_checks();
            let _ = InvalidateRect(hwnd, None, false);
        }
        ControlId::Hide => {
            apply_window_action(hwnd, st, WindowEvent::HideRequested);
        }
        ControlId::Quit => {
            apply_window_action(hwnd, st, WindowEvent::QuitRequested);
        }
    }
}

fn point_from_lparam(lparam: LPARAM) -> POINT {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    POINT { x, y }
}

fn hit_test_control(controls: &[(RECT, ControlId, bool)], pt: POINT) -> Option<ControlId> {
    for &(rc, id, enabled) in controls {
        if enabled && pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom {
            return Some(id);
        }
    }
    None
}

unsafe fn paint_main_window(hwnd: HWND, target_hdc: HDC, st: &mut MainWinState) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }
    let cw = client.right - client.left;
    let ch = client.bottom - client.top;
    if cw <= 0 || ch <= 0 {
        return;
    }

    let dpi = st.cached_dpi;
    let scale = (dpi as f32 / 96.0).max(1.0);
    let px = |logical: f32| -> i32 { (logical * scale).round() as i32 };

    if st.fonts.as_ref().map(|f| f.dpi) != Some(dpi) {
        st.fonts = Some(FontSet::new(dpi));
    }
    let Some(ref fonts) = st.fonts else {
        return;
    };

    let surf_matches = matches!(
        st.paint_surface,
        Some(ref s) if s.width == cw && s.height == ch
    );
    if !surf_matches {
        st.paint_surface = PaintSurface::new(cw, ch);
    }
    let Some(ref mut surf) = st.paint_surface else {
        return;
    };

    // Fill background
    let bg_pixel = [BG_MAIN[2], BG_MAIN[1], BG_MAIN[0], 255];
    for p in surf.slice_mut().as_chunks_mut::<4>().0 {
        *p = bg_pixel;
    }

    let (devices, last_updated, polling, interval_secs, low_alert) = {
        let guard = st.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            Arc::clone(&guard.devices),
            guard.last_updated,
            guard.polling,
            guard.poll_interval.as_secs(),
            guard.low_battery_alert.clone(),
        )
    };
    let show_overlay = st
        .app_config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .show_taskbar_overlay;
    let start_with_pc = st.autostart_flag.load(Ordering::SeqCst);
    let autostart_err = st
        .autostart_error
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    st.controls.clear();
    let pad = px(14.0);
    let full_clip = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };

    // --- Header Row 1: Status + Refresh Button ---
    let header_y = pad;
    let refresh_label = if polling { "..." } else { "Actualizar" };
    let refresh_w = (measure_gdi_text(surf.hdc, fonts.body, refresh_label) + px(20.0)).max(px(74.0));
    let refresh_h = px(26.0);
    let refresh_rc = RECT {
        left: cw - pad - refresh_w,
        top: header_y,
        right: cw - pad,
        bottom: header_y + refresh_h,
    };
    let refresh_bg = if polling {
        BG_BTN_DISABLED
    } else if st.hovered == Some(ControlId::Refresh) {
        BG_BTN_HOVER
    } else {
        BG_BTN
    };
    fill_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        &refresh_rc,
        px(5.0) as f32,
        refresh_bg,
        &full_clip,
    );
    stroke_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        &refresh_rc,
        px(5.0) as f32,
        BORDER_CARD,
        &full_clip,
    );
    draw_gdi_text(
        surf.hdc,
        fonts.body,
        refresh_label,
        &refresh_rc,
        if polling { TEXT_MUTED } else { TEXT_PRIMARY },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    st.controls
        .push((refresh_rc, ControlId::Refresh, !polling));

    let status_text = if polling {
        "Consultando dispositivos...".to_string()
    } else if let Some(ts) = last_updated {
        let secs = ts.elapsed().as_secs();
        if secs < 5 {
            "Actualizado ahora".to_string()
        } else {
            format!("Actualizado hace {}s", secs)
        }
    } else {
        "Sin datos aún".to_string()
    };
    let status_rc = RECT {
        left: pad,
        top: header_y,
        right: (refresh_rc.left - px(8.0)).max(pad + px(40.0)),
        bottom: header_y + refresh_h,
    };
    draw_gdi_text(
        surf.hdc,
        fonts.small,
        &status_text,
        &status_rc,
        TEXT_MUTED,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    // --- Header Row 2: Interval Selector ---
    let row2_y = header_y + refresh_h + px(6.0);
    let row2_h = px(22.0);
    let mut pill_right = cw - pad;
    for secs in POLL_INTERVAL_OPTIONS.into_iter().rev() {
        let lbl = match secs {
            30 => "30s",
            45 => "45s",
            60 => "60s",
            120 => "120s",
            _ => "45s",
        };
        let pw = measure_gdi_text(surf.hdc, fonts.small, lbl) + px(12.0);
        let pill_rc = RECT {
            left: pill_right - pw,
            top: row2_y,
            right: pill_right,
            bottom: row2_y + row2_h,
        };
        let selected = interval_secs == secs;
        let hovered = st.hovered == Some(ControlId::Interval(secs));
        if selected || hovered {
            let fill = if selected {
                BG_PILL_SELECTED
            } else {
                BG_PILL_HOVER
            };
            fill_round_rect(
                surf.slice_mut(),
                cw,
                ch,
                &pill_rc,
                px(4.0) as f32,
                fill,
                &full_clip,
            );
        }
        draw_gdi_text(
            surf.hdc,
            fonts.small,
            lbl,
            &pill_rc,
            if selected { TEXT_PRIMARY } else { TEXT_SUBTLE },
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        st.controls
            .push((pill_rc, ControlId::Interval(secs), true));
        pill_right = pill_rc.left - px(3.0);
    }

    let intervalo_rc = RECT {
        left: pad,
        top: row2_y,
        right: (pill_right - px(6.0)).max(pad + px(40.0)),
        bottom: row2_y + row2_h,
    };
    draw_gdi_text(
        surf.hdc,
        fonts.small,
        "Intervalo:",
        &intervalo_rc,
        TEXT_MUTED,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let sep_top_y = row2_y + row2_h + px(8.0);
    draw_hline(surf.slice_mut(), cw, ch, pad, cw - pad, sep_top_y, BORDER_CARD);

    // --- Bottom Panel Layout ---
    let has_tray = st.tray.is_some();
    let footer_notice: Option<(&str, [u8; 3])> = autostart_err
        .as_deref()
        .map(|msg| (msg, COLOR_RED))
        .or_else(|| low_alert.as_deref().map(|msg| (msg, COLOR_AMBER)))
        .or_else(|| {
            (!has_tray).then_some((
                "Sin icono de bandeja; cerrar saldrá de la app.",
                COLOR_AMBER,
            ))
        });
    let err_h = if footer_notice.is_some() { px(20.0) } else { 0 };
    let footer_btn_h = px(26.0);
    let chk_h = px(22.0);
    let bottom_block_h = px(10.0) + chk_h + px(4.0) + chk_h + err_h + px(10.0) + footer_btn_h + pad;
    let sep_bottom_y = (ch - bottom_block_h).max(sep_top_y + px(70.0));
    draw_hline(
        surf.slice_mut(),
        cw,
        ch,
        pad,
        cw - pad,
        sep_bottom_y,
        BORDER_CARD,
    );

    let chk1_y = sep_bottom_y + px(10.0);
    let chk1_rc = draw_checkbox_row(
        surf,
        fonts.body,
        pad,
        chk1_y,
        cw - pad * 2,
        chk_h,
        scale,
        show_overlay,
        st.hovered == Some(ControlId::OverlayCheckbox),
        "Mostrar iconos en barra de tareas",
    );
    st.controls
        .push((chk1_rc, ControlId::OverlayCheckbox, true));

    let chk2_y = chk1_y + chk_h + px(4.0);
    let chk2_rc = draw_checkbox_row(
        surf,
        fonts.body,
        pad,
        chk2_y,
        cw - pad * 2,
        chk_h,
        scale,
        start_with_pc,
        st.hovered == Some(ControlId::AutostartCheckbox),
        "Iniciar con Windows",
    );
    st.controls
        .push((chk2_rc, ControlId::AutostartCheckbox, true));

    let mut cur_bottom_y = chk2_y + chk_h;
    if let Some((notice_msg, notice_color)) = footer_notice {
        let err_rc = RECT {
            left: pad,
            top: cur_bottom_y + px(2.0),
            right: cw - pad,
            bottom: cur_bottom_y + err_h,
        };
        draw_gdi_text(
            surf.hdc,
            fonts.small,
            notice_msg,
            &err_rc,
            notice_color,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        cur_bottom_y += err_h;
    }

    let btn_y = cur_bottom_y + px(10.0);
    let hide_w = px(72.0);
    let hide_rc = RECT {
        left: pad,
        top: btn_y,
        right: pad + hide_w,
        bottom: btn_y + footer_btn_h,
    };
    fill_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        &hide_rc,
        px(5.0) as f32,
        if !has_tray {
            BG_BTN_DISABLED
        } else if st.hovered == Some(ControlId::Hide) {
            BG_BTN_HOVER
        } else {
            BG_BTN
        },
        &full_clip,
    );
    stroke_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        &hide_rc,
        px(5.0) as f32,
        BORDER_CARD,
        &full_clip,
    );
    draw_gdi_text(
        surf.hdc,
        fonts.body,
        "Ocultar",
        &hide_rc,
        if has_tray { TEXT_PRIMARY } else { TEXT_MUTED },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    st.controls.push((hide_rc, ControlId::Hide, has_tray));

    let quit_w = px(64.0);
    let quit_rc = RECT {
        left: cw - pad - quit_w,
        top: btn_y,
        right: cw - pad,
        bottom: btn_y + footer_btn_h,
    };
    fill_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        &quit_rc,
        px(5.0) as f32,
        if st.hovered == Some(ControlId::Quit) {
            BG_BTN_HOVER
        } else {
            BG_BTN
        },
        &full_clip,
    );
    stroke_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        &quit_rc,
        px(5.0) as f32,
        BORDER_CARD,
        &full_clip,
    );
    draw_gdi_text(
        surf.hdc,
        fonts.body,
        "Salir",
        &quit_rc,
        TEXT_PRIMARY,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    st.controls.push((quit_rc, ControlId::Quit, true));

    // --- Scrollable Device List Region ---
    let list_clip = RECT {
        left: 0,
        top: sep_top_y + px(6.0),
        right: cw,
        bottom: sep_bottom_y - px(6.0),
    };
    let view_h = (list_clip.bottom - list_clip.top).max(0);

    if devices.is_empty() {
        st.scroll_y = 0;
        st.max_scroll_y = 0;
        let empty_top = list_clip.top + px(28.0);
        let msg1_rc = RECT {
            left: pad,
            top: empty_top,
            right: cw - pad,
            bottom: empty_top + px(22.0),
        };
        draw_gdi_text(
            surf.hdc,
            fonts.card_title,
            "No se detectaron dispositivos inalámbricos.",
            &msg1_rc,
            TEXT_SUBTLE,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let msg2_rc = RECT {
            left: pad + px(8.0),
            top: msg1_rc.bottom + px(6.0),
            right: cw - pad - px(8.0),
            bottom: (msg1_rc.bottom + px(48.0)).min(list_clip.bottom),
        };
        draw_gdi_text(
            surf.hdc,
            fonts.small,
            "Verifica que Bluetooth, el dongle 2.4 GHz o el receptor Xbox estén conectados.",
            &msg2_rc,
            TEXT_MUTED,
            DT_CENTER | DT_WORDBREAK | DT_NOPREFIX,
        );
    } else {
        let card_h = px(74.0);
        let card_gap = px(8.0);
        let total_h = (devices.len() as i32) * card_h
            + ((devices.len().saturating_sub(1)) as i32) * card_gap;
        st.max_scroll_y = (total_h - view_h).max(0);
        st.scroll_y = st.scroll_y.clamp(0, st.max_scroll_y);

        // Save/apply GDI clip region so text inside scrolled cards stays cleanly clipped
        let saved_dc = windows::Win32::Graphics::Gdi::SaveDC(surf.hdc);
        let _ = windows::Win32::Graphics::Gdi::IntersectClipRect(
            surf.hdc,
            list_clip.left,
            list_clip.top,
            list_clip.right,
            list_clip.bottom,
        );

        let right_margin = if st.max_scroll_y > 0 {
            pad + px(6.0)
        } else {
            pad
        };

        let mut cy = list_clip.top + px(2.0) - st.scroll_y;
        for dev in devices.iter() {
            let card_rc = RECT {
                left: pad,
                top: cy,
                right: cw - right_margin,
                bottom: cy + card_h,
            };
            if card_rc.bottom > list_clip.top && card_rc.top < list_clip.bottom {
                draw_device_card_gdi(surf, fonts, dev, &card_rc, scale, &list_clip);
            }
            cy += card_h + card_gap;
        }

        if saved_dc != 0 {
            let _ = windows::Win32::Graphics::Gdi::RestoreDC(surf.hdc, saved_dc);
        }

        // Subtle scrollbar thumb when scrollable
        if st.max_scroll_y > 0 && view_h > px(20.0) {
            let track_h = view_h - px(4.0);
            let thumb_h = ((view_h as f32 / total_h as f32) * track_h as f32)
                .round() as i32;
            let thumb_h = thumb_h.clamp(px(18.0), track_h);
            let thumb_travel = (track_h - thumb_h).max(1);
            let thumb_y = list_clip.top
                + px(2.0)
                + ((st.scroll_y as f32 / st.max_scroll_y as f32) * thumb_travel as f32).round()
                    as i32;
            let sb_rc = RECT {
                left: cw - px(9.0),
                top: thumb_y,
                right: cw - px(5.0),
                bottom: thumb_y + thumb_h,
            };
            fill_round_rect(
                surf.slice_mut(),
                cw,
                ch,
                &sb_rc,
                px(2.0) as f32,
                BORDER_CARD,
                &list_clip,
            );
        }
    }

    // GDI DrawTextW zeroes out the alpha byte on touched pixels; since BitBlt(SRCCOPY)
    // copies BGR directly to the opaque client DC, all pixels render crisply with zero flicker.
    let _ = BitBlt(target_hdc, 0, 0, cw, ch, surf.hdc, 0, 0, SRCCOPY);
}

unsafe fn draw_device_card_gdi(
    surf: &mut PaintSurface,
    fonts: &FontSet,
    dev: &DeviceBattery,
    card_rc: &RECT,
    scale: f32,
    clip: &RECT,
) {
    let cw = surf.width;
    let ch = surf.height;
    let px = |logical: f32| -> i32 { (logical * scale).round() as i32 };
    let accent = battery_color_rgb(dev.level, dev.charging);

    fill_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        card_rc,
        px(8.0) as f32,
        BG_CARD,
        clip,
    );
    stroke_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        card_rc,
        px(8.0) as f32,
        BORDER_CARD,
        clip,
    );

    let inner_pad = px(10.0);
    let mut stack_buf = [0u8; 8];
    let level_label: &str = match dev.level {
        Some(pct) => {
            let mut pos;
            let n = pct.get();
            if n >= 100 {
                stack_buf[0] = b'1';
                stack_buf[1] = b'0';
                stack_buf[2] = b'0';
                pos = 3;
            } else if n >= 10 {
                stack_buf[0] = b'0' + (n / 10);
                stack_buf[1] = b'0' + (n % 10);
                pos = 2;
            } else {
                stack_buf[0] = b'0' + n;
                pos = 1;
            }
            stack_buf[pos] = b'%';
            pos += 1;
            std::str::from_utf8(&stack_buf[..pos]).unwrap_or("--%")
        }
        None => "En reposo",
    };
    let level_w = measure_gdi_text(surf.hdc, fonts.level, level_label) + px(8.0);
    let level_rc = RECT {
        left: card_rc.right - inner_pad - level_w,
        top: card_rc.top + inner_pad,
        right: card_rc.right - inner_pad,
        bottom: card_rc.top + inner_pad + px(38.0),
    };
    draw_gdi_text(
        surf.hdc,
        fonts.level,
        level_label,
        &level_rc,
        accent,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let icon_sz = px(16.0);
    let icon_x = card_rc.left + inner_pad;
    let icon_y = card_rc.top + inner_pad + px(2.0);
    if icon_y >= clip.top && icon_y + icon_sz <= clip.bottom {
        draw_device_icon(
            surf.slice_mut(),
            cw,
            ch,
            icon_x,
            icon_y,
            icon_sz,
            scale,
            dev.kind,
            TEXT_SUBTLE,
        );
    }

    let name_rc = RECT {
        left: icon_x + icon_sz + px(6.0),
        top: card_rc.top + inner_pad - px(1.0),
        right: (level_rc.left - px(6.0)).max(icon_x + icon_sz + px(20.0)),
        bottom: card_rc.top + inner_pad + px(20.0),
    };
    draw_gdi_text(
        surf.hdc,
        fonts.card_title,
        &dev.name,
        &name_rc,
        TEXT_PRIMARY,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    // Connection badge + charging indicator
    let badge_text = dev.connection.label();
    let badge_w = measure_gdi_text(surf.hdc, fonts.small, badge_text) + px(12.0);
    let badge_y = name_rc.bottom + px(3.0);
    let badge_h = px(18.0);
    let badge_rc = RECT {
        left: card_rc.left + inner_pad,
        top: badge_y,
        right: card_rc.left + inner_pad + badge_w,
        bottom: badge_y + badge_h,
    };
    fill_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        &badge_rc,
        px(4.0) as f32,
        BG_BADGE,
        clip,
    );
    draw_gdi_text(
        surf.hdc,
        fonts.small,
        badge_text,
        &badge_rc,
        TEXT_MUTED,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    if dev.charging {
        let chg_rc = RECT {
            left: badge_rc.right + px(8.0),
            top: badge_y,
            right: level_rc.left - px(4.0),
            bottom: badge_y + badge_h,
        };
        draw_gdi_text(
            surf.hdc,
            fonts.small,
            "Cargando",
            &chg_rc,
            COLOR_BLUE,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }

    // Progress bar
    let bar_h = px(7.0).max(4);
    let bar_rc = RECT {
        left: card_rc.left + inner_pad,
        top: card_rc.bottom - inner_pad - bar_h,
        right: card_rc.right - inner_pad,
        bottom: card_rc.bottom - inner_pad,
    };
    let bar_r = (bar_h as f32) * 0.5;
    fill_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        &bar_rc,
        bar_r,
        BG_BADGE,
        clip,
    );

    if let Some(pct) = dev.level {
        let pct_val = pct.get();
        if pct_val > 0 {
            let total_bar_w = (bar_rc.right - bar_rc.left).max(0);
            let fill_w = ((total_bar_w as f32) * (pct_val as f32 / 100.0)).round() as i32;
            let fill_w = fill_w.max(bar_h).min(total_bar_w);
            let fill_rc = RECT {
                left: bar_rc.left,
                top: bar_rc.top,
                right: bar_rc.left + fill_w,
                bottom: bar_rc.bottom,
            };
            fill_round_rect(surf.slice_mut(), cw, ch, &fill_rc, bar_r, accent, clip);
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_checkbox_row(
    surf: &mut PaintSurface,
    font: HFONT,
    x: i32,
    y: i32,
    max_w: i32,
    h: i32,
    scale: f32,
    checked: bool,
    hovered: bool,
    label: &str,
) -> RECT {
    let cw = surf.width;
    let ch = surf.height;
    let clip = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };
    let box_sz = ((15.0 * scale).round() as i32).max(12);
    let box_y = y + (h - box_sz) / 2;
    let box_rc = RECT {
        left: x,
        top: box_y,
        right: x + box_sz,
        bottom: box_y + box_sz,
    };

    let fill = if checked {
        BG_PILL_SELECTED
    } else if hovered {
        BG_BTN_HOVER
    } else {
        BG_CARD
    };
    fill_round_rect(
        surf.slice_mut(),
        cw,
        ch,
        &box_rc,
        (3.0 * scale).round(),
        fill,
        &clip,
    );
    if !checked {
        stroke_round_rect(
            surf.slice_mut(),
            cw,
            ch,
            &box_rc,
            (3.0 * scale).round(),
            if hovered { TEXT_MUTED } else { BORDER_CARD },
            &clip,
        );
    } else {
        draw_checkmark(surf.slice_mut(), cw, ch, &box_rc, scale, TEXT_PRIMARY);
    }

    let text_gap = (8.0 * scale).round() as i32;
    let text_w = measure_gdi_text(surf.hdc, font, label);
    let text_rc = RECT {
        left: box_rc.right + text_gap,
        top: y,
        right: (x + max_w).max(box_rc.right + text_gap),
        bottom: y + h,
    };
    draw_gdi_text(
        surf.hdc,
        font,
        label,
        &text_rc,
        if hovered { TEXT_PRIMARY } else { TEXT_SUBTLE },
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );

    RECT {
        left: x,
        top: y,
        right: (box_rc.right + text_gap + text_w + 4).min(x + max_w),
        bottom: y + h,
    }
}

fn draw_checkmark(buf: &mut [u8], buf_w: i32, buf_h: i32, rc: &RECT, scale: f32, rgb: [u8; 3]) {
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    let p1 = (rc.left as f32 + w * 0.24, rc.top as f32 + h * 0.53);
    let p2 = (rc.left as f32 + w * 0.44, rc.top as f32 + h * 0.73);
    let p3 = (rc.left as f32 + w * 0.78, rc.top as f32 + h * 0.29);
    let half_t = (0.85 * scale).max(0.8);

    for py in rc.top..rc.bottom {
        if py < 0 || py >= buf_h {
            continue;
        }
        for px in rc.left..rc.right {
            if px < 0 || px >= buf_w {
                continue;
            }
            let fx = px as f32 + 0.5;
            let fy = py as f32 + 0.5;
            let d = sdf_segment(fx, fy, p1.0, p1.1, p2.0, p2.1)
                .min(sdf_segment(fx, fy, p2.0, p2.1, p3.0, p3.1));
            let cov = (half_t + 0.6 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_opaque_rgb(buf, ((py * buf_w + px) * 4) as usize, rgb, (cov * 255.0) as u8);
            }
        }
    }
}

fn draw_hline(buf: &mut [u8], buf_w: i32, buf_h: i32, x0: i32, x1: i32, y: i32, rgb: [u8; 3]) {
    if y < 0 || y >= buf_h {
        return;
    }
    let start = x0.clamp(0, buf_w);
    let end = x1.clamp(0, buf_w);
    for x in start..end {
        let idx = ((y * buf_w + x) * 4) as usize;
        buf[idx] = rgb[2];
        buf[idx + 1] = rgb[1];
        buf[idx + 2] = rgb[0];
        buf[idx + 3] = 255;
    }
}

fn fill_round_rect(
    buf: &mut [u8],
    buf_w: i32,
    buf_h: i32,
    rc: &RECT,
    radius: f32,
    rgb: [u8; 3],
    clip: &RECT,
) {
    let y0 = rc.top.max(clip.top).max(0);
    let y1 = rc.bottom.min(clip.bottom).min(buf_h);
    let x0 = rc.left.max(clip.left).max(0);
    let x1 = rc.right.min(clip.right).min(buf_w);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let cx = (rc.left + rc.right) as f32 * 0.5;
    let cy = (rc.top + rc.bottom) as f32 * 0.5;
    let hx = (rc.right - rc.left) as f32 * 0.5;
    let hy = (rc.bottom - rc.top) as f32 * 0.5;
    let r = radius.min(hx).min(hy).max(0.0);

    for py in y0..y1 {
        let qy = (py as f32 + 0.5 - cy).abs() - hy + r;
        for px in x0..x1 {
            let qx = (px as f32 + 0.5 - cx).abs() - hx + r;
            let idx = ((py * buf_w + px) * 4) as usize;
            if qx <= -1.0 && qy <= -1.0 {
                buf[idx] = rgb[2];
                buf[idx + 1] = rgb[1];
                buf[idx + 2] = rgb[0];
                buf[idx + 3] = 255;
            } else {
                let d = sdf_round_box(px as f32 + 0.5 - cx, py as f32 + 0.5 - cy, hx, hy, r);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend_opaque_rgb(buf, idx, rgb, (cov * 255.0).round() as u8);
                }
            }
        }
    }
}

fn stroke_round_rect(
    buf: &mut [u8],
    buf_w: i32,
    buf_h: i32,
    rc: &RECT,
    radius: f32,
    rgb: [u8; 3],
    clip: &RECT,
) {
    let y0 = rc.top.max(clip.top).max(0);
    let y1 = rc.bottom.min(clip.bottom).min(buf_h);
    let x0 = rc.left.max(clip.left).max(0);
    let x1 = rc.right.min(clip.right).min(buf_w);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let cx = (rc.left + rc.right) as f32 * 0.5;
    let cy = (rc.top + rc.bottom) as f32 * 0.5;
    let hx = (rc.right - rc.left) as f32 * 0.5 - 0.5;
    let hy = (rc.bottom - rc.top) as f32 * 0.5 - 0.5;
    let r = (radius - 0.5).min(hx).min(hy).max(0.0);

    for py in y0..y1 {
        let qy = (py as f32 + 0.5 - cy).abs() - hy + r;
        for px in x0..x1 {
            let qx = (px as f32 + 0.5 - cx).abs() - hx + r;
            if qx < -2.0 && qy < -2.0 {
                continue;
            }
            let d = sdf_round_box(px as f32 + 0.5 - cx, py as f32 + 0.5 - cy, hx, hy, r).abs();
            let cov = (1.0 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = ((py * buf_w + px) * 4) as usize;
                blend_opaque_rgb(buf, idx, rgb, (cov * 255.0).round() as u8);
            }
        }
    }
}

#[inline]
fn blend_opaque_rgb(buf: &mut [u8], idx: usize, rgb: [u8; 3], alpha: u8) {
    if idx + 3 >= buf.len() {
        return;
    }
    let a = alpha as u16;
    let inv = 255 - a;
    buf[idx] = ((rgb[2] as u16 * a + buf[idx] as u16 * inv + 127) / 255) as u8;
    buf[idx + 1] = ((rgb[1] as u16 * a + buf[idx + 1] as u16 * inv + 127) / 255) as u8;
    buf[idx + 2] = ((rgb[0] as u16 * a + buf[idx + 2] as u16 * inv + 127) / 255) as u8;
    buf[idx + 3] = 255;
}

unsafe fn with_utf16_stack<R>(text: &str, f: impl FnOnce(&mut [u16]) -> R) -> R {
    let mut stack = [0u16; 128];
    let mut len = 0usize;
    let mut overflow = false;
    for unit in text.encode_utf16() {
        if len < stack.len() {
            stack[len] = unit;
            len += 1;
        } else {
            overflow = true;
            break;
        }
    }
    if !overflow {
        return f(&mut stack[..len]);
    }
    let mut heap: Vec<u16> = text.encode_utf16().collect();
    f(&mut heap)
}

unsafe fn create_font(height: i32, weight: i32) -> HFONT {
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        ANTIALIASED_QUALITY.0 as u32,
        (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
        w!("Segoe UI"),
    )
}

unsafe fn measure_gdi_text(hdc: HDC, font: HFONT, text: &str) -> i32 {
    if hdc.0.is_null() || font.0.is_null() {
        return (text.chars().count() as i32) * 7;
    }
    let old = SelectObject(hdc, font);
    let w = with_utf16_stack(text, |wide| {
        let mut sz = SIZE::default();
        if GetTextExtentPoint32W(hdc, wide, &mut sz).as_bool() {
            sz.cx
        } else {
            (text.chars().count() as i32) * 7
        }
    });
    SelectObject(hdc, old);
    w
}

unsafe fn draw_gdi_text(
    hdc: HDC,
    font: HFONT,
    text: &str,
    rc: &RECT,
    rgb: [u8; 3],
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) {
    if hdc.0.is_null() || font.0.is_null() || rc.right <= rc.left || rc.bottom <= rc.top {
        return;
    }
    let old = SelectObject(hdc, font);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(
        hdc,
        COLORREF((rgb[0] as u32) | ((rgb[1] as u32) << 8) | ((rgb[2] as u32) << 16)),
    );
    let mut draw_rc = *rc;
    with_utf16_stack(text, |wide| {
        DrawTextW(hdc, wide, &mut draw_rc, flags);
    });
    SelectObject(hdc, old);
}

unsafe fn load_win32_app_icon(hinstance: HINSTANCE, small: bool) -> Option<HICON> {
    let (cx, cy) = if small {
        (GetSystemMetrics(SM_CXSMICON).max(16), GetSystemMetrics(SM_CYSMICON).max(16))
    } else {
        (GetSystemMetrics(SM_CXICON).max(32), GetSystemMetrics(SM_CYICON).max(32))
    };

    if let Ok(handle) = LoadImageW(
        hinstance,
        PCWSTR(std::ptr::without_provenance::<u16>(1)),
        IMAGE_ICON,
        cx,
        cy,
        LR_DEFAULTCOLOR,
    ) {
        if !handle.0.is_null() {
            return Some(HICON(handle.0));
        }
    }

    create_win32_app_icon(cx)
}

unsafe fn create_win32_app_icon(size: i32) -> Option<HICON> {
    let rgba = render_app_tile_rgba(size as usize);

    let hdc = CreateCompatibleDC(None);
    if hdc.0.is_null() {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let Ok(color_bmp) = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) else {
        let _ = DeleteDC(hdc);
        return None;
    };
    let _ = DeleteDC(hdc);

    if bits_ptr.is_null() {
        let _ = DeleteObject(color_bmp);
        return None;
    }

    let dst = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (size * size * 4) as usize);
    for (src_px, dst_px) in rgba.as_chunks::<4>().0.iter().zip(dst.as_chunks_mut::<4>().0) {
        dst_px[0] = src_px[2];
        dst_px[1] = src_px[1];
        dst_px[2] = src_px[0];
        dst_px[3] = src_px[3];
    }

    let mask_bmp = CreateBitmap(size, size, 1, 1, None);
    let icon_info = ICONINFO {
        fIcon: BOOL(1),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let icon = CreateIconIndirect(&icon_info).ok();

    if !mask_bmp.0.is_null() {
        let _ = DeleteObject(mask_bmp);
    }
    let _ = DeleteObject(color_bmp);
    icon
}

fn spawn_poller(
    providers: Vec<Box<dyn BatteryProvider>>,
    state: Arc<Mutex<SharedState>>,
    cmd_rx: mpsc::Receiver<PollCommand>,
    main_hwnd_raw: isize,
    overlay: Arc<TaskbarOverlay>,
    initial_interval: PollInterval,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut interval = initial_interval;
        let mut prev_devices: Arc<[DeviceBattery]> = Arc::from([]);
        let mut smoother = BatterySmoother::new();
        let mut alert_tracker = LowBatteryAlertTracker::default();
        let mut force_notify = true;

        'poll_loop: loop {
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.polling = true;
            }
            if force_notify {
                post_to_main(main_hwnd_raw, WM_APP_STATE_CHANGED);
            }

            let mut collected = poll_all_providers(&providers);
            smoother.apply(&mut collected);

            collected.sort_by(|a, b| {
                b.level
                    .is_some()
                    .cmp(&a.level.is_some())
                    .then_with(|| a.kind.cmp(&b.kind))
                    .then_with(|| cmp_ignore_case(&a.name, &b.name))
            });

            let alerts = alert_tracker.update(&collected);
            let low_alert_msg = alerts
                .first()
                .map(|a| format!("Batería baja: {} ({}%)", a.name, a.level.get()));

            let collected_arc: Arc<[DeviceBattery]> = Arc::from(collected);
            let changed = *collected_arc != *prev_devices;
            if changed {
                prev_devices = Arc::clone(&collected_arc);
                overlay.update_devices(Arc::clone(&collected_arc));
            }

            let finished_at = Instant::now();
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.devices = collected_arc;
                guard.last_updated = Some(finished_at);
                guard.polling = false;
                guard.poll_interval = interval;
                if low_alert_msg.is_some() {
                    guard.low_battery_alert = low_alert_msg;
                } else if !guard
                    .devices
                    .iter()
                    .any(|d| alert_tracker.is_alerted(&d.id))
                {
                    guard.low_battery_alert = None;
                }
            }

            let main_visible = main_hwnd_raw != 0
                && unsafe { IsWindowVisible(HWND(main_hwnd_raw as *mut c_void)).as_bool() };
            if changed || force_notify || main_visible {
                post_to_main(main_hwnd_raw, WM_APP_STATE_CHANGED);
            }
            force_notify = false;

            loop {
                let target_wait = Duration::from_secs(interval.as_secs());
                let elapsed = finished_at.elapsed();
                let Some(remaining) = target_wait.checked_sub(elapsed) else {
                    break;
                };

                match cmd_rx.recv_timeout(remaining) {
                    Ok(PollCommand::PollNow) => {
                        while let Ok(extra) = cmd_rx.try_recv() {
                            match extra {
                                PollCommand::PollNow => {}
                                PollCommand::SetInterval(next) => {
                                    interval = next;
                                }
                                PollCommand::Stop => break 'poll_loop,
                            }
                        }
                        force_notify = true;
                        break;
                    }
                    Ok(PollCommand::SetInterval(next)) => {
                        interval = next;
                        {
                            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                            guard.poll_interval = interval;
                        }
                        post_to_main(main_hwnd_raw, WM_APP_STATE_CHANGED);
                    }
                    Ok(PollCommand::Stop) | Err(RecvTimeoutError::Disconnected) => {
                        break 'poll_loop;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        break;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
fn should_exit_on_close(allow_close: bool, has_tray: bool) -> bool {
    if allow_close {
        return true;
    }
    let mut m = WindowTrayMachine::new(has_tray);
    matches!(m.transition(WindowEvent::CloseRequested), WindowAction::ExitApp)
}

fn battery_color_rgb(level: Option<BatteryLevel>, charging: bool) -> [u8; 3] {
    if charging {
        return COLOR_BLUE;
    }
    match level.map(BatteryLevel::get) {
        Some(v) if v >= 50 => COLOR_GREEN,
        Some(v) if v > 20 => COLOR_AMBER,
        Some(_) => COLOR_RED,
        None => COLOR_SLATE,
    }
}

pub(crate) fn build_tooltip(devices: &[DeviceBattery]) -> String {
    if devices.is_empty() {
        return "Monitor de Baterías - Sin dispositivos".to_string();
    }
    let mut joined = String::with_capacity(devices.len().min(4) * 28);
    for (idx, d) in devices.iter().take(4).enumerate() {
        if idx > 0 {
            joined.push_str(" | ");
        }
        match d.level {
            Some(pct) => {
                let _ = write!(joined, "{}: {}%", d.name, pct.get());
            }
            None => {
                let _ = write!(joined, "{}: reposo", d.name);
            }
        }
    }
    truncate_utf16(&joined, 120)
}

/// Safely truncates a string on Rust `char` boundaries so its UTF-16 representation
/// never exceeds `max_utf16_units` (Windows NOTIFYICONDATAW.szTip allows 127 UTF-16 units).
fn truncate_utf16(text: &str, max_utf16_units: usize) -> String {
    let total_units: usize = text.encode_utf16().count();
    if total_units <= max_utf16_units {
        return text.to_string();
    }
    let budget = max_utf16_units.saturating_sub(3);
    let mut used = 0usize;
    let mut end_byte = 0usize;
    for (idx, ch) in text.char_indices() {
        let ch_units = ch.len_utf16();
        if used + ch_units > budget {
            break;
        }
        used += ch_units;
        end_byte = idx + ch.len_utf8();
    }
    format!("{}...", &text[..end_byte])
}

#[cfg(test)]
mod tests {
    use super::*;
    use battery_monitor::model::{ConnectionType, DeviceKind};

    #[test]
    fn build_tooltip_handles_multibyte_utf8_and_emojis_without_panic() {
        let devices = vec![
            DeviceBattery {
                id: "1".to_string(),
                name: "Auriculares inalámbricos de Sofía 🎧⚡".to_string(),
                level: BatteryLevel::new(95),
                charging: false,
                connection: ConnectionType::Bluetooth,
                kind: DeviceKind::Headphones,
            },
            DeviceBattery {
                id: "2".to_string(),
                name: "Ratón óptico Redragon King 1K Edición Especial".to_string(),
                level: BatteryLevel::new(42),
                charging: true,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            },
            DeviceBattery {
                id: "3".to_string(),
                name: "Teclado mecánico español ñáéíóú 🔋".to_string(),
                level: None,
                charging: false,
                connection: ConnectionType::Bluetooth,
                kind: DeviceKind::Keyboard,
            },
        ];

        let tip = build_tooltip(&devices);
        assert!(tip.ends_with("..."));
        assert!(tip.encode_utf16().count() <= 120);
    }

    #[test]
    fn hit_test_respects_enabled_state_and_bounds() {
        let rc = RECT {
            left: 10,
            top: 20,
            right: 90,
            bottom: 46,
        };
        let controls = vec![
            (rc, ControlId::Refresh, false),
            (
                RECT {
                    left: 100,
                    top: 20,
                    right: 160,
                    bottom: 46,
                },
                ControlId::Hide,
                true,
            ),
        ];

        assert_eq!(hit_test_control(&controls, POINT { x: 50, y: 30 }), None);
        assert_eq!(
            hit_test_control(&controls, POINT { x: 120, y: 30 }),
            Some(ControlId::Hide)
        );
    }

    #[test]
    fn close_exits_instead_of_hiding_when_tray_unavailable() {
        assert!(!should_exit_on_close(false, true));
        assert!(should_exit_on_close(true, true));
        assert!(should_exit_on_close(false, false));
        assert!(should_exit_on_close(true, false));
    }

    #[test]
    fn window_tray_machine_bfs_exhaustive() {
        let events = [
            WindowEvent::TrayLeftClick,
            WindowEvent::ShowRequested,
            WindowEvent::HideRequested,
            WindowEvent::CloseRequested,
            WindowEvent::QuitRequested,
        ];

        for has_tray in [false, true] {
            let mut visited = vec![WindowTrayMachine::new(has_tray)];
            let mut idx = 0;
            while idx < visited.len() {
                let st = visited[idx];
                assert!(
                    st.has_tray || st.visible || st.exiting,
                    "stranded invisible without tray: {st:?}"
                );
                for ev in events {
                    let mut next = st;
                    let action = next.transition(ev);
                    if st.exiting {
                        assert_eq!(action, WindowAction::None);
                        assert_eq!(next, st);
                    }
                    if !st.exiting && ev == WindowEvent::CloseRequested {
                        if st.has_tray {
                            assert_eq!(action, WindowAction::HideWindow);
                            assert!(!next.visible);
                            assert!(!next.exiting);
                        } else {
                            assert_eq!(action, WindowAction::ExitApp);
                            assert!(next.exiting);
                        }
                    }
                    if !visited.contains(&next) {
                        visited.push(next);
                    }
                }
                idx += 1;
            }
            assert!(visited.len() >= 2);
        }
    }

    proptest::proptest! {
        #[test]
        fn window_tray_machine_arbitrary_sequences(
            has_tray in proptest::prelude::any::<bool>(),
            steps in proptest::collection::vec(0u8..5, 0..64),
        ) {
            let mut m = WindowTrayMachine::new(has_tray);
            for s in steps {
                let ev = match s {
                    0 => WindowEvent::TrayLeftClick,
                    1 => WindowEvent::ShowRequested,
                    2 => WindowEvent::HideRequested,
                    3 => WindowEvent::CloseRequested,
                    _ => WindowEvent::QuitRequested,
                };
                let was_exiting = m.exiting;
                let action = m.transition(ev);
                if was_exiting {
                    proptest::prop_assert_eq!(action, WindowAction::None);
                    proptest::prop_assert!(m.exiting);
                }
                proptest::prop_assert!(m.has_tray || m.visible || m.exiting);
            }
        }

        #[test]
        fn build_tooltip_arbitrary_unicode_never_panics_and_fits_utf16_limit(
            items in proptest::collection::vec(
                ("\\PC{0,32}", proptest::option::of(0u8..=100u8), proptest::prelude::any::<bool>()),
                0..8
            )
        ) {
            let devices: Vec<DeviceBattery> = items
                .into_iter()
                .enumerate()
                .map(|(i, (name, lvl, charging))| DeviceBattery {
                    id: format!("dev-{i}"),
                    name,
                    level: lvl.and_then(BatteryLevel::new),
                    charging,
                    connection: ConnectionType::Bluetooth,
                    kind: DeviceKind::Other,
                })
                .collect();
            let tip = build_tooltip(&devices);
            proptest::prop_assert!(tip.encode_utf16().count() <= 120);
        }
    }
}
