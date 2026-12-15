use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMNCRENDERINGPOLICY, DWMNCRP_DISABLED, DWMWA_BORDER_COLOR,
    DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
    DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, GetMonitorInfoW,
    GetTextExtentPoint32W, InvalidateRect, MonitorFromPoint, MonitorFromWindow, SelectObject,
    SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLEARTYPE_NATURAL_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FF_SWISS, FW_MEDIUM, HBRUSH,
    HDC, HFONT, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
    MONITOR_DEFAULTTOPRIMARY, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, SetWinEventHook, TreeScope_Descendants,
    UIA_BoundingRectanglePropertyId, UnhookWinEvent, HWINEVENTHOOK,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey, MOD_ALT,
    MOD_CONTROL, MOD_NOREPEAT, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuRadioItem, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, EnumWindows,
    GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    KillTimer, LoadCursorW, LoadImageW, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage,
    UpdateLayeredWindow, CW_USEDEFAULT, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_REORDER, EVENT_OBJECT_SHOW,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GWLP_USERDATA,
    HCURSOR, HICON, HTCAPTION, HWND_TOPMOST, ICONINFO, IDC_ARROW, IDC_HAND, IMAGE_ICON,
    LR_DEFAULTCOLOR, MF_BYCOMMAND, MF_POPUP, MF_SEPARATOR, MF_STRING, MINMAXINFO, MSG,
    OBJID_WINDOW, SIZE_MINIMIZED, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, ULW_ALPHA, WINEVENT_OUTOFCONTEXT, WM_APP, WM_CAPTURECHANGED,
    WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO,
    WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY,
    WM_NCLBUTTONDOWN, WM_NULL, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SETTINGCHANGE, WM_SIZE,
    WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

use battery_monitor::icon::{render_app_tile_rgba, sdf_round_box, sdf_segment};
use battery_monitor::model::{
    cmp_ignore_case, BatteryLevel, BatteryProvider, BatterySmoother, ConnectionType, DeviceBattery,
    DeviceKind, LowBatteryAlertTracker,
};
use battery_monitor::providers::{default_providers, poll_all_providers};

use crate::autostart;
use crate::config::{self, AppConfig, PollInterval, POLL_INTERVAL_OPTIONS};
use crate::taskbar::{
    draw_device_icon, draw_device_icon_styled, is_system_light_theme, with_utf16_stack,
    DibSurface, TaskbarOverlay,
};
use crate::tray::{
    clear_tray_handlers, hide_window_hwnd, init_tray, post_to_main, show_window_near_tray,
    TrayHandle,
};

pub const WM_APP_TOGGLE_MAIN: u32 = WM_APP + 10;
pub const WM_APP_SHOW_MAIN: u32 = WM_APP + 11;
pub const WM_APP_STATE_CHANGED: u32 = WM_APP + 12;
pub const WM_APP_SYNC_MENU: u32 = WM_APP + 13;
pub const WM_APP_QUIT: u32 = WM_APP + 14;
pub const WM_APP_TOGGLE_HUD: u32 = WM_APP + 15;
pub const WM_APP_REDOCK_HUD: u32 = WM_APP + 16;
const WM_APP_TOGGLE_MAIN_ABOVE_HUD: u32 = WM_APP + 17;
const WM_APP_HUD_HIDE: u32 = WM_APP + 18;
const WM_APP_HUD_POLL_NOW: u32 = WM_APP + 19;
const WM_APP_HUD_DRAG_DONE: u32 = WM_APP + 20;
const WM_APP_HUD_RESNAP: u32 = WM_APP + 21;
const WM_APP_RESTORE_BAR_POS: u32 = WM_APP + 22;
const WM_APP_REASSERT_TOPMOST: u32 = WM_APP + 23;
const WM_APP_HUD_FONT_INC: u32 = WM_APP + 24;
const WM_APP_HUD_FONT_DEC: u32 = WM_APP + 25;
pub const WM_APP_SET_LANG_EN: u32 = WM_APP + 26;
pub const WM_APP_SET_LANG_ES: u32 = WM_APP + 27;
const WM_APP_HUD_IDLE_BRIGHTEN: u32 = WM_APP + 28;
const WM_APP_HUD_IDLE_DIM: u32 = WM_APP + 29;

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const TIMER_ELAPSED_ID: usize = 2;
const IDT_ZORDER_SETTLE: usize = 3;
const ELAPSED_REFRESH_MS: u32 = 5_000;

const HOTKEY_TOGGLE_HUD_ID: i32 = 1;
const VK_B: u32 = 0x42;

const MAIN_CLASS_NAME: windows::core::PCWSTR = w!("BatteryMonitorMainWindow");
const OWNER_CLASS_NAME: windows::core::PCWSTR = w!("BatteryMonitorHiddenOwner");
const HUD_CLASS_NAME: windows::core::PCWSTR = w!("BatteryMonitorDockHud");

const HUD_DEFAULT_HEIGHT: i32 = 38;
const DEFAULT_BAR_RIGHT_OFFSET: i32 = 315;
const DEFAULT_HUD_FONT_SIZE_PX: i32 = 12;
const HUD_MIN_FONT_SIZE_PX: i32 = 10;
const HUD_MAX_FONT_SIZE_PX: i32 = 24;
const HUD_DEFAULT_IDLE_OPACITY_PCT: u8 = 55;
const HUD_MIN_IDLE_OPACITY_PCT: u8 = 15;
const HUD_MAX_IDLE_OPACITY_PCT: u8 = 95;
const HUD_IDLE_OPACITY_STEP_PCT: i16 = 10;
const HUD_DARK_CORE_LUMA: f32 = 192.0;
const HUD_LIGHT_CORE_LUMA: f32 = 208.0;
const HUD_DARK_GAMMA: f32 = 0.72;
const HUD_LIGHT_GAMMA: f32 = 1.45;
const HUD_FONT_WEIGHT: i32 = FW_MEDIUM.0 as i32;
const HUD_ICON_TEXT_GAP_PX: f32 = 4.0;
const HUD_GLYPH_STROKE_PX: f32 = 1.4;
const HUD_DARK_FG_RGB: [u8; 3] = [0xFF, 0xFF, 0xFF];
const HUD_LIGHT_FG_RGB: [u8; 3] = [0x14, 0x14, 0x14];
const HUD_HOVER_ALPHA: u8 = 24;
const HUD_DRAG_THRESHOLD_PX: i32 = 4;

const IDM_HUD_POLL_NOW: usize = 1001;
const IDM_HUD_FONT_INC: usize = 1002;
const IDM_HUD_FONT_DEC: usize = 1003;
const IDM_HUD_RESTORE_BAR: usize = 1004;
const IDM_HUD_REDOCK: usize = 1005;
const IDM_HUD_HIDE: usize = 1006;
const IDM_HUD_QUIT: usize = 1007;
const IDM_HUD_IDLE_BRIGHTEN: usize = 1008;
const IDM_HUD_IDLE_DIM: usize = 1009;
const ID_LANG_EN: usize = 1010;
const ID_LANG_ES: usize = 1011;

static HUD_HOOK_HWND: AtomicIsize = AtomicIsize::new(0);
static MAIN_HOOK_HWND: AtomicIsize = AtomicIsize::new(0);
static HUD_DOCK_HOOK_HWND: AtomicIsize = AtomicIsize::new(0);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum UiLang {
    #[default]
    En,
    Es,
}

impl UiLang {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower == "en"
            || lower == "english"
            || lower.starts_with("en-")
            || lower.starts_with("en_")
        {
            Some(Self::En)
        } else if lower == "es"
            || lower == "espanol"
            || lower == "spanish"
            || lower.starts_with("es-")
            || lower.starts_with("es_")
            || trimmed.eq_ignore_ascii_case("español")
        {
            Some(Self::Es)
        } else {
            None
        }
    }

    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Es => "es",
        }
    }

    #[cfg(test)]
    pub(crate) const fn toggle(self) -> Self {
        match self {
            Self::En => Self::Es,
            Self::Es => Self::En,
        }
    }
}

pub(crate) struct UiStrings {
    pub(crate) app_title: &'static str,
    pub(crate) refresh_btn: &'static str,
    pub(crate) polling_status: &'static str,
    pub(crate) updated_now: &'static str,
    pub(crate) no_data_yet: &'static str,
    pub(crate) interval_label: &'static str,
    pub(crate) no_tray_notice: &'static str,
    pub(crate) show_taskbar_overlay: &'static str,
    pub(crate) start_with_windows: &'static str,
    pub(crate) hide_btn: &'static str,
    pub(crate) quit_btn: &'static str,
    pub(crate) no_devices_title: &'static str,
    pub(crate) no_devices_hint: &'static str,
    pub(crate) sleeping_label: &'static str,
    pub(crate) charging_label: &'static str,
    pub(crate) low_battery_label: &'static str,
    pub(crate) tooltip_no_devices: &'static str,
    pub(crate) tooltip_sleeping_word: &'static str,
    pub(crate) tray_toggle: &'static str,
    pub(crate) tray_poll_now: &'static str,
    pub(crate) tray_show_hud: &'static str,
    pub(crate) tray_redock_hud: &'static str,
    pub(crate) tray_show_overlay: &'static str,
    pub(crate) tray_autostart: &'static str,
    pub(crate) tray_quit: &'static str,
    pub(crate) hud_poll_now: &'static str,
    pub(crate) hud_font_inc: &'static str,
    pub(crate) hud_font_dec: &'static str,
    pub(crate) hud_idle_brighten: &'static str,
    pub(crate) hud_idle_dim: &'static str,
    pub(crate) hud_restore_bar: &'static str,
    pub(crate) hud_redock: &'static str,
    pub(crate) hud_hide: &'static str,
    pub(crate) hud_quit: &'static str,
    pub(crate) language_menu: &'static str,
    pub(crate) lang_en: &'static str,
    pub(crate) lang_es: &'static str,
}

const UI_STRINGS_EN: UiStrings = UiStrings {
    app_title: "Battery Monitor",
    refresh_btn: "Refresh",
    polling_status: "Checking devices...",
    updated_now: "Updated just now",
    no_data_yet: "No data yet",
    interval_label: "Interval:",
    no_tray_notice: "No tray icon; closing will exit the app.",
    show_taskbar_overlay: "Show icons on taskbar",
    start_with_windows: "Start with Windows",
    hide_btn: "Hide",
    quit_btn: "Quit",
    no_devices_title: "No devices detected",
    no_devices_hint: "Make sure Bluetooth, the 2.4 GHz dongle, or the Xbox receiver is connected.",
    sleeping_label: "Sleeping",
    charging_label: "Charging",
    low_battery_label: "Low battery",
    tooltip_no_devices: "Battery Monitor - No devices detected",
    tooltip_sleeping_word: "sleeping",
    tray_toggle: "Show / Hide",
    tray_poll_now: "Poll now",
    tray_show_hud: "Show floating mini bar",
    tray_redock_hud: "Redock next to Dock",
    tray_show_overlay: "Show on taskbar",
    tray_autostart: "Start with Windows",
    tray_quit: "Quit",
    hud_poll_now: "Poll now",
    hud_font_inc: "Increase font (+1 px)",
    hud_font_dec: "Decrease font (-1 px)",
    hud_idle_brighten: "Brighten idle (+10%)",
    hud_idle_dim: "Dim idle (-10%)",
    hud_restore_bar: "Restore bar position",
    hud_redock: "Redock next to Dock",
    hud_hide: "Hide mini bar",
    hud_quit: "Quit",
    language_menu: "Language",
    lang_en: "English",
    lang_es: "Español",
};

const UI_STRINGS_ES: UiStrings = UiStrings {
    app_title: "Monitor de Baterías",
    refresh_btn: "Actualizar",
    polling_status: "Consultando dispositivos...",
    updated_now: "Actualizado ahora",
    no_data_yet: "Sin datos aún",
    interval_label: "Intervalo:",
    no_tray_notice: "Sin icono de bandeja; cerrar saldrá de la app.",
    show_taskbar_overlay: "Mostrar iconos en barra de tareas",
    start_with_windows: "Iniciar con Windows",
    hide_btn: "Ocultar",
    quit_btn: "Salir",
    no_devices_title: "Sin dispositivos detectados",
    no_devices_hint: "Verifica que Bluetooth, el dongle 2.4 GHz o el receptor Xbox estén conectados.",
    sleeping_label: "En reposo",
    charging_label: "Cargando",
    low_battery_label: "Batería baja",
    tooltip_no_devices: "Monitor de Baterías - Sin dispositivos detectados",
    tooltip_sleeping_word: "reposo",
    tray_toggle: "Mostrar / Ocultar",
    tray_poll_now: "Sondear ahora",
    tray_show_hud: "Mostrar mini barra flotante",
    tray_redock_hud: "Reacoplar junto al Dock",
    tray_show_overlay: "Mostrar en barra de tareas",
    tray_autostart: "Iniciar con Windows",
    tray_quit: "Salir",
    hud_poll_now: "Sondear ahora",
    hud_font_inc: "Aumentar fuente (+1 px)",
    hud_font_dec: "Reducir fuente (-1 px)",
    hud_idle_brighten: "Subir brillo en reposo (+10%)",
    hud_idle_dim: "Bajar brillo en reposo (-10%)",
    hud_restore_bar: "Restaurar posición en barra",
    hud_redock: "Reacoplar junto al Dock",
    hud_hide: "Ocultar mini barra",
    hud_quit: "Salir",
    language_menu: "Idioma",
    lang_en: "English",
    lang_es: "Español",
};

pub(crate) const fn ui_strings(lang: UiLang) -> &'static UiStrings {
    match lang {
        UiLang::En => &UI_STRINGS_EN,
        UiLang::Es => &UI_STRINGS_ES,
    }
}

fn connection_label(lang: UiLang, conn: ConnectionType) -> &'static str {
    match conn {
        ConnectionType::Wired => match lang {
            UiLang::En => "Wired",
            UiLang::Es => "Cable",
        },
        _ => conn.label(),
    }
}

fn format_updated_ago(lang: UiLang, secs: u64) -> String {
    match lang {
        UiLang::En => format!("Updated {}s ago", secs),
        UiLang::Es => format!("Actualizado hace {}s", secs),
    }
}

fn format_low_battery_alert(lang: UiLang, name: &str, pct: u8) -> String {
    format!("{}: {} ({}%)", ui_strings(lang).low_battery_label, name, pct)
}

struct SharedState {
    devices: Arc<[DeviceBattery]>,
    last_updated: Option<Instant>,
    polling: bool,
    poll_interval: PollInterval,
    low_battery_alert: Option<(String, u8)>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HudConfig {
    enabled: bool,
    auto_dock: bool,
    pos: Option<(i32, i32)>,
    bar_right_offset: i32,
    bar_offset_manual: bool,
    font_size_px: i32,
    idle_opacity_pct: u8,
    lang: UiLang,
}

impl Default for HudConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_dock: true,
            pos: None,
            bar_right_offset: DEFAULT_BAR_RIGHT_OFFSET,
            bar_offset_manual: false,
            font_size_px: DEFAULT_HUD_FONT_SIZE_PX,
            idle_opacity_pct: HUD_DEFAULT_IDLE_OPACITY_PCT,
            lang: UiLang::En,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HudDeviceItem {
    kind: DeviceKind,
    level: Option<u8>,
    is_active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HudPlacement {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    right_x: i32,
    embedded_in_bar: bool,
}

struct HudWindowData {
    main_hwnd: HWND,
    dock_hwnd: HWND,
    wm_taskbar_created: u32,
    dpi: u32,
    font_size_px: i32,
    idle_opacity_pct: u8,
    lang: UiLang,
    enabled: bool,
    auto_dock: bool,
    items: Vec<HudDeviceItem>,
    dirty: bool,
    embedded_in_bar: bool,
    light_theme: bool,
    hovered: bool,
    tracking_mouse: bool,
    measure_hdc: HDC,
    cached_font: Option<(u32, i32, HFONT)>,
    cached_surface: Option<DibSurface>,
    scratch_surface: Option<DibSurface>,
    drag_pending: bool,
    dragging_horizontal: bool,
    drag_start_cursor: POINT,
    drag_start_rect: RECT,
    drag_min_x: i32,
    drag_max_x: i32,
}

impl Drop for HudWindowData {
    fn drop(&mut self) {
        if let Some((_, _, font)) = self.cached_font.take() {
            if !font.0.is_null() {
                unsafe {
                    let _ = DeleteObject(font);
                }
            }
        }
        self.scratch_surface.take();
        self.cached_surface.take();
        if !self.measure_hdc.0.is_null() {
            unsafe {
                let _ = DeleteDC(self.measure_hdc);
            }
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
    paint_surface: Option<DibSurface>,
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
    hud_hwnd: HWND,
    hud_config: HudConfig,
    hud_visible: bool,
    hud_right_x: Option<i32>,
    hud_y: i32,
    hud_height: i32,
    hud_dock_found: bool,
    hud_embedded_in_bar: bool,
    hud_dock_hwnd: HWND,
    hud_dock_rect: Option<RECT>,
    hud_light_theme: bool,
    hud_last_pos_size: Option<(i32, i32, i32, i32)>,
    hud_last_items: Vec<HudDeviceItem>,
    last_known_levels: HashMap<String, u8>,
    uia: Option<IUIAutomation>,
    win_event_hooks: Vec<HWINEVENTHOOK>,
    hotkey_registered: bool,
    wm_taskbar_created: u32,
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
            build_tooltip(&guard.devices, self.hud_config.lang)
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
            tray.set_hud_checked(self.hud_config.enabled);
            tray.set_overlay_checked(show_overlay);
            tray.set_autostart_checked(autostart_on);
        }
    }
}

pub fn run_native_app() {
    unsafe {
        let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let com_initialized = com_hr.0 == 0 || com_hr.0 == 1;

        let Ok(module) = GetModuleHandleW(None) else {
            if com_initialized {
                CoUninitialize();
            }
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

        let hud_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(hud_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor_hand,
            lpszClassName: HUD_CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassExW(&hud_wc);

        let wm_taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));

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

        let hud_config = load_hud_config();
        let initial_title: Vec<u16> = ui_strings(hud_config.lang)
            .app_title
            .encode_utf16()
            .chain(Some(0))
            .collect();

        let Ok(main_hwnd) = CreateWindowExW(
            win_ex_style,
            MAIN_CLASS_NAME,
            PCWSTR(initial_title.as_ptr()),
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
            if com_initialized {
                CoUninitialize();
            }
            return;
        };

        apply_dark_titlebar_and_corners(main_hwnd);
        resize_for_window_dpi(main_hwnd, win_style, win_ex_style);

        let initial_light_theme = is_system_light_theme();
        let hud_hwnd = create_hud_window(
            hinstance,
            main_hwnd,
            wm_taskbar_created,
            initial_light_theme,
            hud_config.enabled,
            hud_config.auto_dock,
            hud_config.font_size_px,
            hud_config.idle_opacity_pct,
            hud_config.lang,
        )
        .unwrap_or_default();
        HUD_HOOK_HWND.store(hud_hwnd.0 as isize, Ordering::SeqCst);
        MAIN_HOOK_HWND.store(main_hwnd.0 as isize, Ordering::SeqCst);
        let win_event_hooks = install_hud_win_event_hooks();
        let uia: Option<IUIAutomation> =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
        let hotkey_registered = RegisterHotKey(
            main_hwnd,
            HOTKEY_TOGGLE_HUD_ID,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            VK_B,
        )
        .is_ok();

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
            hud_config.enabled,
            hud_config.lang,
        ) {
            Ok(handle) => Some(handle),
            Err(err) => {
                eprintln!("Failed to initialize tray icon: {err}");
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
            hud_hwnd,
            hud_config,
            hud_visible: false,
            hud_right_x: None,
            hud_y: 0,
            hud_height: HUD_DEFAULT_HEIGHT,
            hud_dock_found: false,
            hud_embedded_in_bar: false,
            hud_dock_hwnd: HWND::default(),
            hud_dock_rect: None,
            hud_light_theme: initial_light_theme,
            hud_last_pos_size: None,
            hud_last_items: Vec::new(),
            last_known_levels: HashMap::new(),
            uia,
            win_event_hooks,
            hotkey_registered,
            wm_taskbar_created,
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
        if com_initialized {
            CoUninitialize();
        }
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
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE,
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
    if !st.hud_hwnd.0.is_null() {
        let _ = PostMessageW(st.hud_hwnd, WM_APP_REASSERT_TOPMOST, WPARAM(0), LPARAM(0));
    }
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

        WM_APP_TOGGLE_MAIN_ABOVE_HUD => {
            let st = &mut *ptr;
            st.lifecycle.visible = IsWindowVisible(hwnd).as_bool();
            match st.lifecycle.transition(WindowEvent::TrayLeftClick) {
                WindowAction::ShowWindow => show_main_window_above_hud(hwnd, st),
                WindowAction::HideWindow => hide_main_window(hwnd, st),
                WindowAction::ExitApp => {
                    let _ = DestroyWindow(hwnd);
                }
                WindowAction::None => {}
            }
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
            sync_hud(st, false, false);
            if IsWindowVisible(hwnd).as_bool() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_APP_SYNC_MENU => {
            let st = &mut *ptr;
            st.sync_tray_checks();
            if !st.hud_hwnd.0.is_null() {
                let _ = PostMessageW(st.hud_hwnd, WM_APP_REASSERT_TOPMOST, WPARAM(0), LPARAM(0));
            }
            if IsWindowVisible(hwnd).as_bool() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_TOGGLE_HUD_ID {
                let st = &mut *ptr;
                toggle_hud_enabled(st);
            }
            LRESULT(0)
        }

        WM_APP_TOGGLE_HUD => {
            let st = &mut *ptr;
            toggle_hud_enabled(st);
            LRESULT(0)
        }

        WM_APP_HUD_HIDE => {
            let st = &mut *ptr;
            if st.hud_config.enabled {
                st.hud_config.enabled = false;
                save_hud_config(&st.hud_config);
                st.sync_tray_checks();
            }
            sync_hud(st, false, false);
            LRESULT(0)
        }

        WM_APP_REDOCK_HUD | WM_APP_RESTORE_BAR_POS => {
            let st = &mut *ptr;
            st.hud_config.auto_dock = true;
            st.hud_config.enabled = true;
            st.hud_config.pos = None;
            st.hud_config.bar_right_offset = DEFAULT_BAR_RIGHT_OFFSET;
            st.hud_config.bar_offset_manual = false;
            st.hud_right_x = None;
            st.hud_dock_found = false;
            save_hud_config(&st.hud_config);
            st.sync_tray_checks();
            sync_hud(st, true, true);
            LRESULT(0)
        }

        WM_APP_HUD_POLL_NOW => {
            let st = &mut *ptr;
            let _ = st.cmd_tx.send(PollCommand::PollNow);
            if IsWindowVisible(hwnd).as_bool() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_APP_HUD_FONT_INC | WM_APP_HUD_FONT_DEC => {
            let st = &mut *ptr;
            let delta = if msg == WM_APP_HUD_FONT_INC { 1 } else { -1 };
            let next_size = (st.hud_config.font_size_px + delta)
                .clamp(HUD_MIN_FONT_SIZE_PX, HUD_MAX_FONT_SIZE_PX);
            if next_size != st.hud_config.font_size_px {
                st.hud_config.font_size_px = next_size;
                save_hud_config(&st.hud_config);
                if !st.hud_hwnd.0.is_null() {
                    let _ = with_hud_data(st.hud_hwnd, |data| {
                        data.font_size_px = next_size;
                        data.dirty = true;
                        let _ = ensure_hud_font(data);
                    });
                    sync_hud(st, false, true);
                }
            }
            LRESULT(0)
        }

        WM_APP_HUD_IDLE_BRIGHTEN | WM_APP_HUD_IDLE_DIM => {
            let st = &mut *ptr;
            let delta = if msg == WM_APP_HUD_IDLE_BRIGHTEN {
                HUD_IDLE_OPACITY_STEP_PCT
            } else {
                -HUD_IDLE_OPACITY_STEP_PCT
            };
            let next_opacity = ((st.hud_config.idle_opacity_pct as i16) + delta)
                .clamp(
                    HUD_MIN_IDLE_OPACITY_PCT as i16,
                    HUD_MAX_IDLE_OPACITY_PCT as i16,
                ) as u8;
            if next_opacity != st.hud_config.idle_opacity_pct {
                st.hud_config.idle_opacity_pct = next_opacity;
                save_hud_config(&st.hud_config);
                if !st.hud_hwnd.0.is_null() {
                    let _ = with_hud_data(st.hud_hwnd, |data| {
                        data.idle_opacity_pct = next_opacity;
                        data.dirty = true;
                        render_hud_layered(st.hud_hwnd, data, None);
                    });
                }
            }
            LRESULT(0)
        }

        WM_APP_SET_LANG_EN | WM_APP_SET_LANG_ES => {
            let st = &mut *ptr;
            let next_lang = if msg == WM_APP_SET_LANG_EN {
                UiLang::En
            } else {
                UiLang::Es
            };
            st.hud_config.lang = next_lang;
            save_hud_config(&st.hud_config);
            let title_wide: Vec<u16> = ui_strings(next_lang)
                .app_title
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let _ = SetWindowTextW(hwnd, PCWSTR(title_wide.as_ptr()));
            if let Some(tray) = &st.tray {
                tray.set_language(next_lang);
            }
            st.last_tooltip.clear();
            st.sync_tooltip();
            if !st.hud_hwnd.0.is_null() {
                let _ = with_hud_data(st.hud_hwnd, |data| {
                    data.lang = next_lang;
                    data.dirty = true;
                    render_hud_layered(st.hud_hwnd, data, None);
                });
            }
            st.overlay.notify_theme_changed();
            if IsWindowVisible(hwnd).as_bool() {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_APP_HUD_DRAG_DONE => {
            let st = &mut *ptr;
            if !st.hud_hwnd.0.is_null() {
                let mut rect = RECT::default();
                if GetWindowRect(st.hud_hwnd, &mut rect).is_ok() {
                    let w = (rect.right - rect.left).max(1);
                    let h = (rect.bottom - rect.top).max(1);
                    if st.hud_embedded_in_bar {
                        if let Some(dock_rect) = st.hud_dock_rect {
                            let new_offset = compute_bar_right_offset(&dock_rect, rect.right);
                            st.hud_config.bar_right_offset = new_offset;
                            st.hud_config.bar_offset_manual = true;
                            st.hud_config.auto_dock = true;
                            st.hud_right_x = Some(rect.right);
                            st.hud_y = rect.top;
                            st.hud_height = h;
                            st.hud_last_pos_size = Some((rect.left, rect.top, w, h));
                            save_hud_config(&st.hud_config);
                        }
                    } else {
                        st.hud_config.auto_dock = false;
                        st.hud_config.pos = Some((rect.left, rect.top));
                        st.hud_right_x = Some(rect.right);
                        st.hud_y = rect.top;
                        st.hud_height = h;
                        st.hud_dock_found = false;
                        st.hud_dock_hwnd = HWND::default();
                        st.hud_dock_rect = None;
                        st.hud_last_pos_size = Some((rect.left, rect.top, w, h));
                        HUD_DOCK_HOOK_HWND.store(0, Ordering::Relaxed);
                        let _ = with_hud_data(st.hud_hwnd, |data| {
                            data.auto_dock = false;
                            data.dock_hwnd = HWND::default();
                        });
                        save_hud_config(&st.hud_config);
                    }
                }
            }
            LRESULT(0)
        }

        WM_APP_HUD_RESNAP => {
            let st = &mut *ptr;
            sync_hud(st, st.hud_config.auto_dock, false);
            LRESULT(0)
        }

        WM_DISPLAYCHANGE => {
            let st = &mut *ptr;
            sync_hud(st, st.hud_config.auto_dock, true);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_SETTINGCHANGE => {
            let st = &mut *ptr;
            let light = is_system_light_theme();
            if let Some(tray) = &mut st.tray {
                tray.refresh_theme_icon();
            }
            st.overlay.notify_theme_changed();
            if light != st.hud_light_theme {
                st.hud_light_theme = light;
                if !st.hud_hwnd.0.is_null() {
                    let _ = with_hud_data(st.hud_hwnd, |data| {
                        data.light_theme = light;
                        data.dirty = true;
                        render_hud_layered(st.hud_hwnd, data, None);
                    });
                }
            }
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
            HUD_HOOK_HWND.store(0, Ordering::SeqCst);
            MAIN_HOOK_HWND.store(0, Ordering::SeqCst);
            HUD_DOCK_HOOK_HWND.store(0, Ordering::SeqCst);
            for hook in st.win_event_hooks.drain(..) {
                if !hook.0.is_null() {
                    let _ = UnhookWinEvent(hook);
                }
            }
            st.uia.take();
            if st.hotkey_registered {
                let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_HUD_ID);
                st.hotkey_registered = false;
            }
            if !st.hud_hwnd.0.is_null() {
                let hud = st.hud_hwnd;
                st.hud_hwnd = HWND::default();
                let _ = DestroyWindow(hud);
            }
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

        _ => {
            let st = &mut *ptr;
            if st.wm_taskbar_created != 0 && msg == st.wm_taskbar_created {
                if st.hud_config.auto_dock {
                    sync_hud(st, true, true);
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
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
            if !st.hud_hwnd.0.is_null() {
                let _ = PostMessageW(st.hud_hwnd, WM_APP_REASSERT_TOPMOST, WPARAM(0), LPARAM(0));
            }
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
        st.paint_surface = DibSurface::new(cw, ch);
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
    let lang = st.hud_config.lang;
    let tr = ui_strings(lang);
    let header_y = pad;
    let refresh_label = if polling { "..." } else { tr.refresh_btn };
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
        tr.polling_status.to_string()
    } else if let Some(ts) = last_updated {
        let secs = ts.elapsed().as_secs();
        if secs < 5 {
            tr.updated_now.to_string()
        } else {
            format_updated_ago(lang, secs)
        }
    } else {
        tr.no_data_yet.to_string()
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
        tr.interval_label,
        &intervalo_rc,
        TEXT_MUTED,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    let sep_top_y = row2_y + row2_h + px(8.0);
    draw_hline(surf.slice_mut(), cw, ch, pad, cw - pad, sep_top_y, BORDER_CARD);

    // --- Bottom Panel Layout ---
    let has_tray = st.tray.is_some();
    let low_alert_formatted = low_alert
        .as_ref()
        .map(|(name, pct)| format_low_battery_alert(lang, name, *pct));
    let footer_notice: Option<(&str, [u8; 3])> = autostart_err
        .as_deref()
        .map(|msg| (msg, COLOR_RED))
        .or_else(|| low_alert_formatted.as_deref().map(|msg| (msg, COLOR_AMBER)))
        .or_else(|| (!has_tray).then_some((tr.no_tray_notice, COLOR_AMBER)));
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
        tr.show_taskbar_overlay,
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
        tr.start_with_windows,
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
        tr.hide_btn,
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
        tr.quit_btn,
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
            tr.no_devices_title,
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
            tr.no_devices_hint,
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
                draw_device_card_gdi(surf, fonts, dev, &card_rc, scale, &list_clip, lang);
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
    surf: &mut DibSurface,
    fonts: &FontSet,
    dev: &DeviceBattery,
    card_rc: &RECT,
    scale: f32,
    clip: &RECT,
    lang: UiLang,
) {
    let tr = ui_strings(lang);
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
        Some(pct) => format_pct_into(pct.get(), &mut stack_buf),
        None => tr.sleeping_label,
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
    let badge_text = connection_label(lang, dev.connection);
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
            tr.charging_label,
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
    surf: &mut DibSurface,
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
    if size <= 0 {
        return None;
    }
    let byte_len = (size as usize)
        .checked_mul(size as usize)?
        .checked_mul(4)?;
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

    let dst = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, byte_len);
    for (src_px, dst_px) in rgba.as_chunks::<4>().0.iter().zip(dst.as_chunks_mut::<4>().0) {
        dst_px[0] = src_px[2];
        dst_px[1] = src_px[1];
        dst_px[2] = src_px[0];
        dst_px[3] = src_px[3];
    }

    let mask_bmp = CreateBitmap(size, size, 1, 1, None);
    if mask_bmp.0.is_null() {
        let _ = DeleteObject(color_bmp);
        return None;
    }
    let icon_info = ICONINFO {
        fIcon: BOOL(1),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let icon = CreateIconIndirect(&icon_info).ok();

    let _ = DeleteObject(mask_bmp);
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
            let low_alert_msg = alerts.first().map(|a| (a.name.clone(), a.level.get()));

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

pub(crate) fn build_tooltip(devices: &[DeviceBattery], lang: UiLang) -> String {
    let tr = ui_strings(lang);
    if devices.is_empty() {
        return tr.tooltip_no_devices.to_string();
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
                let _ = write!(joined, "{}: {}", d.name, tr.tooltip_sleeping_word);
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

// ============================================================================
// Floating Dock-style Mini Bar HUD (Win32 GDI/DIB + RustyFiles Dock auto-snap)
// ============================================================================

fn hud_config_path() -> Option<PathBuf> {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let mut p = PathBuf::from(appdata);
        p.push("BatteryMonitor");
        p.push("hud.ini");
        return Some(p);
    }
    let mut p = std::env::current_exe().ok()?;
    p.pop();
    p.push("hud.ini");
    Some(p)
}

fn load_hud_config() -> HudConfig {
    let Some(path) = hud_config_path() else {
        return HudConfig::default();
    };
    let Ok(content) = fs::read_to_string(path) else {
        return HudConfig::default();
    };
    parse_hud_config(&content)
}

fn save_hud_config(cfg: &HudConfig) {
    let Some(path) = hud_config_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp_path = path.with_extension("ini.tmp");
    let data = serialize_hud_config(cfg);
    if fs::write(&tmp_path, &data).is_ok() {
        if fs::rename(&tmp_path, &path).is_err() {
            let _ = fs::write(&path, &data);
            let _ = fs::remove_file(&tmp_path);
        }
    } else {
        let _ = fs::remove_file(&tmp_path);
        let _ = fs::write(&path, &data);
    }
}

fn parse_ini_bool(val: &str) -> Option<bool> {
    if val == "1" || val.eq_ignore_ascii_case("true") {
        Some(true)
    } else if val == "0" || val.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

fn parse_hud_config(text: &str) -> HudConfig {
    let mut cfg = HudConfig::default();
    let mut parsed_x: Option<i32> = None;
    let mut parsed_y: Option<i32> = None;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let key = key.trim();
            let val = val.trim();
            match key {
                "enabled" => {
                    if let Some(b) = parse_ini_bool(val) {
                        cfg.enabled = b;
                    }
                }
                "auto_dock" => {
                    if let Some(b) = parse_ini_bool(val) {
                        cfg.auto_dock = b;
                    }
                }
                "x" => {
                    if let Ok(v) = val.parse::<i32>() {
                        parsed_x = Some(v);
                    }
                }
                "y" => {
                    if let Ok(v) = val.parse::<i32>() {
                        parsed_y = Some(v);
                    }
                }
                "bar_right_offset" => {
                    if let Ok(v) = val.parse::<i32>() {
                        cfg.bar_right_offset = v.clamp(0, 2000);
                    }
                }
                "bar_offset_manual" => {
                    if let Some(b) = parse_ini_bool(val) {
                        cfg.bar_offset_manual = b;
                    }
                }
                "font_size_px" => {
                    if let Ok(v) = val.parse::<i32>() {
                        cfg.font_size_px = v.clamp(HUD_MIN_FONT_SIZE_PX, HUD_MAX_FONT_SIZE_PX);
                    }
                }
                "idle_opacity_pct" => {
                    if let Ok(v) = val.parse::<i32>() {
                        cfg.idle_opacity_pct = v.clamp(
                            HUD_MIN_IDLE_OPACITY_PCT as i32,
                            HUD_MAX_IDLE_OPACITY_PCT as i32,
                        ) as u8;
                    }
                }
                "lang" => {
                    if let Some(parsed_lang) = UiLang::parse(val) {
                        cfg.lang = parsed_lang;
                    }
                }
                _ => {}
            }
        }
    }

    if let (Some(x), Some(y)) = (parsed_x, parsed_y) {
        cfg.pos = Some((x, y));
    } else if !cfg.auto_dock {
        // Without valid saved coordinates, safely revert to auto_dock.
        cfg.auto_dock = true;
    }

    cfg
}

fn serialize_hud_config(cfg: &HudConfig) -> String {
    let mut out = format!(
        "enabled={}\nauto_dock={}\nbar_right_offset={}\nbar_offset_manual={}\nfont_size_px={}\nidle_opacity_pct={}\nlang={}\n",
        if cfg.enabled { 1 } else { 0 },
        if cfg.auto_dock { 1 } else { 0 },
        cfg.bar_right_offset,
        if cfg.bar_offset_manual { 1 } else { 0 },
        cfg.font_size_px.clamp(HUD_MIN_FONT_SIZE_PX, HUD_MAX_FONT_SIZE_PX),
        cfg.idle_opacity_pct
            .clamp(HUD_MIN_IDLE_OPACITY_PCT, HUD_MAX_IDLE_OPACITY_PCT),
        cfg.lang.code(),
    );
    if let Some((x, y)) = cfg.pos {
        let _ = writeln!(out, "x={x}\ny={y}");
    }
    out
}

fn compute_scaled_font_px(font_size_px: i32, dpi: u32) -> i32 {
    let clamped_px = font_size_px.clamp(HUD_MIN_FONT_SIZE_PX, HUD_MAX_FONT_SIZE_PX);
    let eff_dpi = if dpi == 0 { 96 } else { dpi } as i32;
    (clamped_px * eff_dpi + 48) / 96
}

fn compute_hud_glyph_px(scaled_font_px: i32) -> i32 {
    (scaled_font_px + 2).clamp(12, 26)
}

fn compute_hud_icon_gap_px(dpi: u32) -> i32 {
    let eff_dpi = if dpi == 0 { 96 } else { dpi };
    let scale = (eff_dpi as f32 / 96.0).max(1.0);
    (HUD_ICON_TEXT_GAP_PX * scale).round() as i32
}

fn should_hud_be_visible(
    enabled: bool,
    has_devices: bool,
    auto_dock: bool,
    dock_available_and_visible: bool,
    foreground_fullscreen: bool,
) -> bool {
    enabled && has_devices && (!auto_dock || dock_available_and_visible) && !foreground_fullscreen
}

fn extract_hud_items(
    devices: &[DeviceBattery],
    last_known_levels: &mut HashMap<String, u8>,
) -> Vec<HudDeviceItem> {
    last_known_levels.retain(|id, _| devices.iter().any(|d| d.id == *id));
    devices
        .iter()
        .map(|d| {
            let (level, is_active) = match d.level {
                Some(lvl) => {
                    let v = lvl.get();
                    last_known_levels.insert(d.id.clone(), v);
                    (Some(v), true)
                }
                None => (last_known_levels.get(&d.id).copied(), false),
            };
            HudDeviceItem {
                kind: d.kind,
                level,
                is_active,
            }
        })
        .collect()
}

fn format_hud_label(level: Option<u8>, buf: &mut [u8; 8]) -> &str {
    match level {
        Some(lvl) => format_pct_into(lvl, buf),
        None => "--%",
    }
}

fn format_pct_into(level: u8, buf: &mut [u8; 8]) -> &str {
    let n = level.min(100);
    let mut pos;
    if n >= 100 {
        buf[0] = b'1';
        buf[1] = b'0';
        buf[2] = b'0';
        pos = 3;
    } else if n >= 10 {
        buf[0] = b'0' + (n / 10);
        buf[1] = b'0' + (n % 10);
        pos = 2;
    } else {
        buf[0] = b'0' + n;
        pos = 1;
    }
    buf[pos] = b'%';
    pos += 1;
    std::str::from_utf8(&buf[..pos]).unwrap_or("--%")
}

fn is_dock_island_candidate_rect(rect: &RECT, monitor: &RECT) -> bool {
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    width > 0
        && (28..=64).contains(&height)
        && rect.bottom >= monitor.bottom - 28
        && rect.bottom <= monitor.bottom
}

fn utf16_path_ends_with_exe_ci(path: &[u16], exe_ascii_lower: &[u8]) -> bool {
    let start = path
        .iter()
        .rposition(|&u| u == b'\\' as u16 || u == b'/' as u16)
        .map_or(0, |idx| idx + 1);
    let filename = &path[start..];
    if filename.len() != exe_ascii_lower.len() {
        return false;
    }
    filename.iter().zip(exe_ascii_lower.iter()).all(|(&u, &b)| {
        u <= 0x7F && (u as u8).to_ascii_lowercase() == b
    })
}

fn select_leftmost_uia_tray_edge(dock: &RECT, rects: &[RECT]) -> Option<i32> {
    let min_x = dock.right - 520;
    let max_x = dock.right - 140;
    rects
        .iter()
        .filter(|rc| {
            rc.right > rc.left
                && rc.bottom > rc.top
                && rc.left >= min_x
                && rc.left <= max_x
                && rc.left > dock.left + 120
                && rc.bottom > dock.top
                && rc.top < dock.bottom
        })
        .map(|rc| rc.left)
        .min()
}

fn compute_bar_right_offset(dock: &RECT, hud_right: i32) -> i32 {
    let max_offset = (dock.right - dock.left - 16).max(0);
    (dock.right - (hud_right + 6)).clamp(0, max_offset)
}

fn compute_dock_snapped_placement(
    monitor: &RECT,
    dock: Option<RECT>,
    uia_tray_left: Option<i32>,
    cfg: &HudConfig,
    hud_width: i32,
    default_height: i32,
) -> HudPlacement {
    let w = hud_width.max(1);
    let default_h = default_height.max(1);

    match dock {
        Some(d) if d.left > monitor.left + 120 => {
            // 3 floating islands mode: snap 8px left of the right island with matching height.
            let height = (d.bottom - d.top).max(28);
            let raw_x = d.left - w - 8;
            let min_x = monitor.left;
            let max_x = (monitor.right - w).max(min_x);
            let x = raw_x.clamp(min_x, max_x);
            let min_y = monitor.top;
            let max_y = (monitor.bottom - height).max(min_y);
            let y = d.top.clamp(min_y, max_y);
            HudPlacement {
                x,
                y,
                width: w,
                height,
                right_x: x + w,
                embedded_in_bar: false,
            }
        }
        Some(d) => {
            // Full-bar mode: embed centered vertically inside the bar to the left of `^`.
            let bar_h = (d.bottom - d.top).max(1);
            let height = (bar_h - 8).clamp(28, 36);
            let raw_y = d.top + (bar_h - height) / 2;
            let min_y = monitor.top;
            let max_y = (monitor.bottom - height).max(min_y);
            let y = raw_y.clamp(min_y, max_y);

            let anchor_right_x = if cfg.bar_offset_manual {
                d.right - cfg.bar_right_offset
            } else {
                uia_tray_left.unwrap_or(d.right - cfg.bar_right_offset)
            };
            let raw_x = anchor_right_x - w - 6;
            let min_x = (d.left + 8).max(monitor.left);
            let max_x = (d.right - w - 6).min(monitor.right - w).max(min_x);
            let x = raw_x.clamp(min_x, max_x);
            HudPlacement {
                x,
                y,
                width: w,
                height,
                right_x: x + w,
                embedded_in_bar: true,
            }
        }
        None => {
            let height = default_h;
            let raw_x = monitor.right - 340 - w;
            let min_x = monitor.left;
            let max_x = (monitor.right - w).max(min_x);
            let x = raw_x.clamp(min_x, max_x);
            let min_y = monitor.top;
            let max_y = (monitor.bottom - height).max(min_y);
            let y = (monitor.bottom - 48).clamp(min_y, max_y);
            HudPlacement {
                x,
                y,
                width: w,
                height,
                right_x: x + w,
                embedded_in_bar: false,
            }
        }
    }
}

fn compute_anchored_x(right_x: i32, new_width: i32, bounds: Option<&RECT>) -> i32 {
    let w = new_width.max(1);
    let raw_x = right_x - w;
    if let Some(b) = bounds {
        let max_x = (b.right - w).max(b.left);
        raw_x.clamp(b.left, max_x)
    } else {
        raw_x
    }
}

fn compute_popup_above_hud(
    hud_rect: &RECT,
    popup_w: i32,
    popup_h: i32,
    monitor: &RECT,
) -> (i32, i32) {
    let w = popup_w.max(1);
    let h = popup_h.max(1);
    let min_x = monitor.left + 8;
    let max_x = (monitor.right - w - 8).max(monitor.left);
    let desired_x = (hud_rect.left + hud_rect.right - w) / 2;
    let x = desired_x.clamp(min_x.min(max_x), max_x);

    let min_y = monitor.top + 8;
    let max_y = (monitor.bottom - h - 8).max(monitor.top);
    let above_y = hud_rect.top - h - 8;
    let y = if above_y >= min_y {
        above_y
    } else {
        (hud_rect.bottom + 8).clamp(min_y.min(max_y), max_y)
    };
    (x, y)
}

unsafe fn primary_monitor_rect() -> Option<(HMONITOR, RECT)> {
    let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
    if hmon.0.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(hmon, &mut info).as_bool() {
        Some((hmon, info.rcMonitor))
    } else {
        None
    }
}

unsafe fn monitor_rect_for_point(pt: POINT) -> Option<RECT> {
    let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    if hmon.0.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(hmon, &mut info).as_bool() {
        Some(info.rcMonitor)
    } else {
        None
    }
}

struct DockEnumQuery {
    primary_hmon: HMONITOR,
    monitor_rect: RECT,
    matches: Vec<(HWND, RECT)>,
}

unsafe fn is_hwnd_rustyfiles_exe(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 {
        return false;
    }

    let Ok(proc_handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
        return false;
    };

    let mut path_buf = [0u16; 1024];
    let mut path_len = path_buf.len() as u32;
    let ok = QueryFullProcessImageNameW(
        proc_handle,
        PROCESS_NAME_WIN32,
        PWSTR(path_buf.as_mut_ptr()),
        &mut path_len,
    )
    .is_ok();
    let _ = CloseHandle(proc_handle);

    if !ok {
        return false;
    }
    let len = (path_len as usize).min(path_buf.len());
    utf16_path_ends_with_exe_ci(&path_buf[..len], b"rustyfiles.exe")
}

unsafe extern "system" fn rustyfiles_dock_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let query = &mut *(lparam.0 as *mut DockEnumQuery);

    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }

    if MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) != query.primary_hmon {
        return BOOL(1);
    }

    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return BOOL(1);
    }

    if !is_dock_island_candidate_rect(&rect, &query.monitor_rect) {
        return BOOL(1);
    }

    if is_hwnd_rustyfiles_exe(hwnd) {
        query.matches.push((hwnd, rect));
    }

    BOOL(1)
}

unsafe fn find_rustyfiles_dock_island() -> Option<(HWND, RECT)> {
    let (primary_hmon, monitor_rect) = primary_monitor_rect()?;
    let mut query = DockEnumQuery {
        primary_hmon,
        monitor_rect,
        matches: Vec::with_capacity(4),
    };
    let _ = EnumWindows(
        Some(rustyfiles_dock_enum_proc),
        LPARAM(&mut query as *mut DockEnumQuery as isize),
    );
    query.matches.into_iter().max_by_key(|(_, r)| r.right)
}

unsafe fn query_uia_tray_left(
    uia_opt: &mut Option<IUIAutomation>,
    dock_hwnd: HWND,
    dock_rect: &RECT,
) -> Option<i32> {
    if dock_hwnd.0.is_null() {
        return None;
    }
    if uia_opt.is_none() {
        *uia_opt = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
    }
    let uia = uia_opt.as_ref()?;
    let root = uia.ElementFromHandle(dock_hwnd).ok()?;
    let true_cond = uia.CreateTrueCondition().ok()?;
    let cache_req = uia.CreateCacheRequest().ok()?;
    cache_req.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
    let elements = root
        .FindAllBuildCache(TreeScope_Descendants, &true_cond, &cache_req)
        .ok()?;
    let len = elements.Length().ok()?;
    if len <= 0 {
        return None;
    }

    let mut rects = Vec::with_capacity((len as usize).min(64));
    for i in 0..len {
        if let Ok(elem) = elements.GetElement(i) {
            if let Ok(rc) = elem.CachedBoundingRectangle() {
                rects.push(rc);
            }
        }
    }
    select_leftmost_uia_tray_edge(dock_rect, &rects)
}

fn is_rect_fullscreen_covering(fg_rect: &RECT, rc_monitor: &RECT) -> bool {
    fg_rect.left <= rc_monitor.left + 2
        && fg_rect.top <= rc_monitor.top + 2
        && fg_rect.right >= rc_monitor.right - 2
        && fg_rect.bottom >= rc_monitor.bottom - 2
}

fn is_desktop_class_utf16(cls: &[u16]) -> bool {
    const PROGMAN: &[u16] = &[
        b'P' as u16, b'r' as u16, b'o' as u16, b'g' as u16, b'm' as u16, b'a' as u16, b'n' as u16,
    ];
    const WORKERW: &[u16] = &[
        b'W' as u16, b'o' as u16, b'r' as u16, b'k' as u16, b'e' as u16, b'r' as u16, b'W' as u16,
    ];
    cls == PROGMAN || cls == WORKERW
}

fn should_forward_win_event(
    event: u32,
    hwnd_is_hud: bool,
    id_object: i32,
    id_child: i32,
    is_foreground: bool,
) -> bool {
    if hwnd_is_hud {
        return false;
    }
    match event {
        EVENT_SYSTEM_FOREGROUND | EVENT_SYSTEM_MINIMIZESTART | EVENT_SYSTEM_MINIMIZEEND => true,
        EVENT_OBJECT_LOCATIONCHANGE => {
            id_object == OBJID_WINDOW.0 && id_child == 0 && is_foreground
        }
        EVENT_OBJECT_DESTROY | EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_REORDER => {
            id_object == OBJID_WINDOW.0 && id_child == 0
        }
        _ => false,
    }
}

unsafe fn is_ignored_desktop_class(hwnd: HWND) -> bool {
    let mut cls = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut cls);
    len > 0 && is_desktop_class_utf16(&cls[..len as usize])
}

unsafe fn should_hide_hud_for_foreground(hud_hwnd: HWND, main_hwnd: HWND) -> bool {
    let fg = GetForegroundWindow();
    if fg.0.is_null() || fg == hud_hwnd || (!main_hwnd.0.is_null() && fg == main_hwnd) {
        return false;
    }

    let mut fg_pid: u32 = 0;
    GetWindowThreadProcessId(fg, Some(&mut fg_pid));
    if fg_pid == 0 || fg_pid == GetCurrentProcessId() {
        return false;
    }

    if is_ignored_desktop_class(fg) || is_hwnd_rustyfiles_exe(fg) {
        return false;
    }

    if !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
        return false;
    }

    let hud_hmon = MonitorFromWindow(hud_hwnd, MONITOR_DEFAULTTONEAREST);
    if hud_hmon.0.is_null() {
        return false;
    }
    let fg_hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
    if fg_hmon != hud_hmon {
        return false;
    }

    let mut mon_info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(hud_hmon, &mut mon_info).as_bool() {
        return false;
    }

    let mut fg_rect = RECT::default();
    if GetWindowRect(fg, &mut fg_rect).is_err() {
        return false;
    }
    is_rect_fullscreen_covering(&fg_rect, &mon_info.rcMonitor)
}

unsafe fn sync_hud_visibility_and_zorder(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    let (enabled, has_devices, auto_dock, main_hwnd, dock_hwnd) = {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HudWindowData;
        if ptr.is_null() {
            return;
        }
        let data = &*ptr;
        (
            data.enabled,
            !data.items.is_empty(),
            data.auto_dock,
            data.main_hwnd,
            data.dock_hwnd,
        )
    };

    let dock_available_and_visible = !dock_hwnd.0.is_null()
        && IsWindowVisible(dock_hwnd).as_bool()
        && !IsIconic(dock_hwnd).as_bool();
    if !should_hud_be_visible(
        enabled,
        has_devices,
        auto_dock,
        dock_available_and_visible,
        should_hide_hud_for_foreground(hwnd, main_hwnd),
    ) {
        let _ = KillTimer(hwnd, IDT_ZORDER_SETTLE);
        if IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        return;
    }

    if !IsWindowVisible(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    let _ = SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
    );
    let _ = SetTimer(hwnd, IDT_ZORDER_SETTLE, 50, None);
}

unsafe extern "system" fn hud_win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if hwnd.0.is_null() {
        return;
    }
    let hud_raw = HUD_HOOK_HWND.load(Ordering::Relaxed);
    if hud_raw == 0 {
        return;
    }
    let hud_hwnd = HWND(hud_raw as *mut c_void);
    let is_fg = event == EVENT_OBJECT_LOCATIONCHANGE && hwnd == GetForegroundWindow();
    if !should_forward_win_event(event, hwnd == hud_hwnd, id_object, id_child, is_fg) {
        return;
    }

    let _ = PostMessageW(hud_hwnd, WM_APP_REASSERT_TOPMOST, WPARAM(0), LPARAM(0));

    let tracked_dock = HUD_DOCK_HOOK_HWND.load(Ordering::Relaxed);
    let dock_lifecycle_hit = ((event == EVENT_OBJECT_HIDE || event == EVENT_OBJECT_DESTROY)
        && tracked_dock != 0
        && hwnd.0 as isize == tracked_dock)
        || ((event == EVENT_SYSTEM_FOREGROUND
            || event == EVENT_OBJECT_SHOW
            || event == EVENT_OBJECT_HIDE)
            && is_hwnd_rustyfiles_exe(hwnd));

    if dock_lifecycle_hit {
        let main_raw = MAIN_HOOK_HWND.load(Ordering::Relaxed);
        if main_raw != 0 {
            let _ = PostMessageW(
                HWND(main_raw as *mut c_void),
                WM_APP_HUD_RESNAP,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

unsafe fn install_hud_win_event_hooks() -> Vec<HWINEVENTHOOK> {
    let ranges = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_REORDER),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
    ];
    let mut hooks = Vec::with_capacity(ranges.len());
    for (min_ev, max_ev) in ranges {
        let hook = SetWinEventHook(
            min_ev,
            max_ev,
            None,
            Some(hud_win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        if !hook.0.is_null() {
            hooks.push(hook);
        }
    }
    hooks
}

unsafe fn snap_hud_to_dock(
    uia: &mut Option<IUIAutomation>,
    cfg: &HudConfig,
    hud_width: i32,
) -> Option<(HudPlacement, Option<(HWND, RECT)>)> {
    let (_, monitor_rect) = primary_monitor_rect()?;
    let dock_hit = find_rustyfiles_dock_island();
    let (dock_rect, uia_tray_left) = match dock_hit {
        Some((dock_hwnd, rect)) => {
            let is_full_bar = rect.left <= monitor_rect.left + 120;
            let uia_left = if is_full_bar && !cfg.bar_offset_manual {
                query_uia_tray_left(uia, dock_hwnd, &rect)
            } else {
                None
            };
            (Some(rect), uia_left)
        }
        None => (None, None),
    };
    let placement = compute_dock_snapped_placement(
        &monitor_rect,
        dock_rect,
        uia_tray_left,
        cfg,
        hud_width,
        HUD_DEFAULT_HEIGHT,
    );
    Some((placement, dock_hit))
}

unsafe fn apply_hud_window_style(hwnd: HWND) {
    let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner as *const DWM_WINDOW_CORNER_PREFERENCE as *const c_void,
        std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
    );
    let border_color = COLORREF(DWMWA_COLOR_NONE);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        &border_color as *const COLORREF as *const c_void,
        std::mem::size_of::<COLORREF>() as u32,
    );
    let nc_policy: DWMNCRENDERINGPOLICY = DWMNCRP_DISABLED;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_NCRENDERING_POLICY,
        &nc_policy as *const DWMNCRENDERINGPOLICY as *const c_void,
        std::mem::size_of::<DWMNCRENDERINGPOLICY>() as u32,
    );
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_hud_window(
    hinstance: HINSTANCE,
    main_hwnd: HWND,
    wm_taskbar_created: u32,
    light_theme: bool,
    enabled: bool,
    auto_dock: bool,
    font_size_px: i32,
    idle_opacity_pct: u8,
    lang: UiLang,
) -> Option<HWND> {
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
        HUD_CLASS_NAME,
        w!("BatteryMonitor HUD"),
        WS_POPUP,
        0,
        0,
        120,
        HUD_DEFAULT_HEIGHT,
        None,
        None,
        hinstance,
        None,
    )
    .ok()?;

    apply_hud_window_style(hwnd);

    let dpi = match GetDpiForWindow(hwnd) {
        0 => 96,
        d => d,
    };

    let data = Box::new(HudWindowData {
        main_hwnd,
        dock_hwnd: HWND::default(),
        wm_taskbar_created,
        dpi,
        font_size_px: font_size_px.clamp(HUD_MIN_FONT_SIZE_PX, HUD_MAX_FONT_SIZE_PX),
        idle_opacity_pct: idle_opacity_pct
            .clamp(HUD_MIN_IDLE_OPACITY_PCT, HUD_MAX_IDLE_OPACITY_PCT),
        lang,
        enabled,
        auto_dock,
        items: Vec::new(),
        dirty: true,
        embedded_in_bar: false,
        light_theme,
        hovered: false,
        tracking_mouse: false,
        measure_hdc: CreateCompatibleDC(None),
        cached_font: None,
        cached_surface: None,
        scratch_surface: None,
        drag_pending: false,
        dragging_horizontal: false,
        drag_start_cursor: POINT::default(),
        drag_start_rect: RECT::default(),
        drag_min_x: 0,
        drag_max_x: 1920,
    });
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(data) as isize);
    Some(hwnd)
}

unsafe fn ensure_hud_font(data: &mut HudWindowData) -> HFONT {
    let dpi = data.dpi.max(96);
    let font_size_px = data
        .font_size_px
        .clamp(HUD_MIN_FONT_SIZE_PX, HUD_MAX_FONT_SIZE_PX);
    if let Some((cached_dpi, cached_size_px, font)) = data.cached_font {
        if cached_dpi == dpi && cached_size_px == font_size_px && !font.0.is_null() {
            return font;
        }
        if !font.0.is_null() {
            let _ = DeleteObject(font);
        }
    }
    let scaled_font_px = compute_scaled_font_px(font_size_px, dpi);
    let font = CreateFontW(
        -scaled_font_px,
        0,
        0,
        0,
        HUD_FONT_WEIGHT,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_NATURAL_QUALITY,
        (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
        w!("Segoe UI"),
    );
    data.cached_font = Some((dpi, font_size_px, font));
    font
}

unsafe fn measure_hud_width(data: &mut HudWindowData, items: &[HudDeviceItem]) -> i32 {
    let dpi = data.dpi.max(96);
    let scale = (dpi as f32 / 96.0).max(1.0);
    let scaled_font_px = compute_scaled_font_px(data.font_size_px, dpi);
    let glyph_px = compute_hud_glyph_px(scaled_font_px);
    let pad_x = (12.0 * scale).round() as i32;
    let icon_gap = compute_hud_icon_gap_px(dpi);
    let item_gap = (14.0 * scale).round() as i32;

    let font = ensure_hud_font(data);
    let hdc = data.measure_hdc;

    let mut total_w = pad_x * 2;
    let mut pct_buf = [0u8; 8];
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            total_w += item_gap;
        }
        let label = format_hud_label(item.level, &mut pct_buf);
        let text_w = measure_gdi_text(hdc, font, label);
        total_w += glyph_px + icon_gap + text_w;
    }
    total_w.max(pad_x * 2 + glyph_px)
}

/// Runs a non-reentrant closure against `HudWindowData` so `&mut` references are
/// never held across synchronous Win32 window-messaging calls.
unsafe fn with_hud_data<R>(hud_hwnd: HWND, f: impl FnOnce(&mut HudWindowData) -> R) -> Option<R> {
    if hud_hwnd.0.is_null() {
        return None;
    }
    let ptr = GetWindowLongPtrW(hud_hwnd, GWLP_USERDATA) as *mut HudWindowData;
    if ptr.is_null() {
        return None;
    }
    Some(f(&mut *ptr))
}

unsafe fn toggle_hud_enabled(st: &mut MainWinState) {
    st.hud_config.enabled = !st.hud_config.enabled;
    save_hud_config(&st.hud_config);
    st.sync_tray_checks();
    sync_hud(st, st.hud_config.auto_dock, true);
}

unsafe fn hide_hud(st: &mut MainWinState) {
    if !st.hud_hwnd.0.is_null() {
        let _ = with_hud_data(st.hud_hwnd, |data| {
            data.enabled = st.hud_config.enabled;
            data.auto_dock = st.hud_config.auto_dock;
        });
        sync_hud_visibility_and_zorder(st.hud_hwnd);
    }
    st.hud_visible = false;
    st.hud_last_pos_size = None;
}

unsafe fn sync_hud(st: &mut MainWinState, force_resnap: bool, force_layout: bool) {
    if st.hud_hwnd.0.is_null() {
        return;
    }

    let hud_items = {
        let guard = st.state.lock().unwrap_or_else(|e| e.into_inner());
        extract_hud_items(&guard.devices, &mut st.last_known_levels)
    };

    let items_changed = hud_items != st.hud_last_items;
    if !st.hud_config.enabled || hud_items.is_empty() {
        if items_changed {
            let _ = with_hud_data(st.hud_hwnd, |data| {
                data.items = hud_items.clone();
                data.dirty = true;
            });
        }
        st.hud_last_items = hud_items;
        hide_hud(st);
        return;
    }

    let dock_became_invisible = st.hud_config.auto_dock
        && !st.hud_dock_hwnd.0.is_null()
        && (!IsWindowVisible(st.hud_dock_hwnd).as_bool() || IsIconic(st.hud_dock_hwnd).as_bool());
    let should_check_dock = force_resnap
        || force_layout
        || dock_became_invisible
        || (st.hud_config.auto_dock
            && (st.hud_right_x.is_none() || !st.hud_dock_found || st.hud_dock_hwnd.0.is_null()));
    let data_dirty = with_hud_data(st.hud_hwnd, |d| d.dirty).unwrap_or(false);

    if !items_changed && !should_check_dock && !data_dirty && st.hud_last_pos_size.is_some() {
        let _ = with_hud_data(st.hud_hwnd, |data| {
            data.enabled = true;
            data.auto_dock = st.hud_config.auto_dock;
        });
        sync_hud_visibility_and_zorder(st.hud_hwnd);
        st.hud_visible = IsWindowVisible(st.hud_hwnd).as_bool();
        return;
    }

    let Some(measured_w) = with_hud_data(st.hud_hwnd, |data| {
        data.enabled = true;
        data.auto_dock = st.hud_config.auto_dock;
        data.font_size_px = st.hud_config.font_size_px;
        data.idle_opacity_pct = st.hud_config.idle_opacity_pct;
        data.lang = st.hud_config.lang;
        if items_changed {
            data.items = hud_items.clone();
            data.dirty = true;
        }
        measure_hud_width(data, &hud_items)
    }) else {
        return;
    };

    let mut next_embedded = st.hud_embedded_in_bar;
    let mut next_dock_hwnd = st.hud_dock_hwnd;
    let mut next_dock_rect = st.hud_dock_rect;

    let (x, y, width, height) = if st.hud_config.auto_dock {
        let live_dock = if should_check_dock {
            find_rustyfiles_dock_island()
        } else {
            None
        };
        if should_check_dock && live_dock.is_none() {
            // In auto_dock mode, keep the HUD hidden when RustyFiles Dock is closed so
            // Windows 11's native Shell_TrayWnd only shows the single system tray icon.
            st.hud_dock_found = false;
            st.hud_dock_hwnd = HWND::default();
            st.hud_dock_rect = None;
            st.hud_embedded_in_bar = false;
            st.hud_right_x = None;
            st.hud_last_items = hud_items;
            HUD_DOCK_HOOK_HWND.store(0, Ordering::Relaxed);
            let _ = with_hud_data(st.hud_hwnd, |data| {
                data.auto_dock = true;
                data.dock_hwnd = HWND::default();
                data.embedded_in_bar = false;
            });
            hide_hud(st);
            return;
        }
        let live_hwnd = live_dock.map(|(h, _)| h).unwrap_or_default();
        let live_rect = live_dock.map(|(_, r)| r);
        let dock_changed =
            should_check_dock && (live_rect != st.hud_dock_rect || live_hwnd != st.hud_dock_hwnd);

        if force_layout || dock_changed || st.hud_right_x.is_none() || !st.hud_dock_found {
            let mon_rect = primary_monitor_rect().map(|(_, r)| r);
            if let Some(mon) = mon_rect {
                let (dock_hwnd, dock_rect, uia_left) = match live_dock {
                    Some((dock_hwnd, rect)) => {
                        let is_full_bar = rect.left <= mon.left + 120;
                        let uia = if is_full_bar && !st.hud_config.bar_offset_manual {
                            query_uia_tray_left(&mut st.uia, dock_hwnd, &rect)
                        } else {
                            None
                        };
                        (dock_hwnd, Some(rect), uia)
                    }
                    None => (HWND::default(), None, None),
                };
                let placement = compute_dock_snapped_placement(
                    &mon,
                    dock_rect,
                    uia_left,
                    &st.hud_config,
                    measured_w,
                    HUD_DEFAULT_HEIGHT,
                );
                st.hud_dock_found = dock_rect.is_some();
                st.hud_right_x = Some(placement.right_x);
                st.hud_y = placement.y;
                st.hud_height = placement.height;
                next_embedded = placement.embedded_in_bar;
                next_dock_hwnd = dock_hwnd;
                next_dock_rect = dock_rect;
                (placement.x, placement.y, placement.width, placement.height)
            } else {
                let fallback_right = st.hud_right_x.unwrap_or(measured_w + 16);
                let x = compute_anchored_x(fallback_right, measured_w, None);
                (x, st.hud_y, measured_w, st.hud_height.max(HUD_DEFAULT_HEIGHT))
            }
        } else {
            let right_x = st.hud_right_x.unwrap_or(measured_w + 16);
            let clamp_bounds = if st.hud_embedded_in_bar {
                st.hud_dock_rect.map(|d| RECT {
                    left: d.left + 8,
                    top: d.top,
                    right: d.right - 6,
                    bottom: d.bottom,
                })
            } else {
                primary_monitor_rect().map(|(_, r)| r)
            };
            let x = compute_anchored_x(right_x, measured_w, clamp_bounds.as_ref());
            (x, st.hud_y, measured_w, st.hud_height.max(1))
        }
    } else if let Some(right_x) = st.hud_right_x {
        next_embedded = false;
        next_dock_hwnd = HWND::default();
        next_dock_rect = None;
        let h = st.hud_height.max(1);
        let mon = monitor_rect_for_point(POINT {
            x: right_x.saturating_sub(1),
            y: st.hud_y,
        })
        .or_else(|| primary_monitor_rect().map(|(_, r)| r));
        let x = compute_anchored_x(right_x, measured_w, mon.as_ref());
        let y = if let Some(m) = mon {
            let max_y = (m.bottom - h).max(m.top);
            st.hud_y.clamp(m.top, max_y)
        } else {
            st.hud_y
        };
        st.hud_y = y;
        (x, y, measured_w, h)
    } else if let Some((saved_x, saved_y)) = st.hud_config.pos {
        next_embedded = false;
        next_dock_hwnd = HWND::default();
        next_dock_rect = None;
        let h = HUD_DEFAULT_HEIGHT;
        let mon = monitor_rect_for_point(POINT {
            x: saved_x,
            y: saved_y,
        });
        let (x, y) = if let Some(m) = mon {
            let max_x = (m.right - measured_w).max(m.left);
            let max_y = (m.bottom - h).max(m.top);
            (saved_x.clamp(m.left, max_x), saved_y.clamp(m.top, max_y))
        } else {
            (saved_x, saved_y)
        };
        st.hud_right_x = Some(x + measured_w);
        st.hud_y = y;
        st.hud_height = h;
        (x, y, measured_w, h)
    } else if let Some((placement, dock_hit)) =
        snap_hud_to_dock(&mut st.uia, &st.hud_config, measured_w)
    {
        st.hud_dock_found = dock_hit.is_some();
        st.hud_right_x = Some(placement.right_x);
        st.hud_y = placement.y;
        st.hud_height = placement.height;
        next_embedded = placement.embedded_in_bar;
        next_dock_hwnd = dock_hit.map(|(h, _)| h).unwrap_or_default();
        next_dock_rect = dock_hit.map(|(_, r)| r);
        (placement.x, placement.y, placement.width, placement.height)
    } else {
        next_embedded = false;
        next_dock_hwnd = HWND::default();
        next_dock_rect = None;
        (0, 0, measured_w, HUD_DEFAULT_HEIGHT)
    };

    st.hud_dock_hwnd = next_dock_hwnd;
    st.hud_dock_rect = next_dock_rect;
    HUD_DOCK_HOOK_HWND.store(
        if st.hud_config.auto_dock {
            next_dock_hwnd.0 as isize
        } else {
            0
        },
        Ordering::Relaxed,
    );
    let mode_changed = next_embedded != st.hud_embedded_in_bar;
    if mode_changed {
        st.hud_embedded_in_bar = next_embedded;
    }

    let (drag_min_x, drag_max_x) = if let Some(d) = next_dock_rect {
        let min_x = d.left + 8;
        let max_x = (d.right - width - 6).max(min_x);
        (min_x, max_x)
    } else if let Some((_, m)) = primary_monitor_rect() {
        (m.left, (m.right - width).max(m.left))
    } else {
        (0, 1920)
    };

    let _ = with_hud_data(st.hud_hwnd, |data| {
        if data.embedded_in_bar != next_embedded {
            data.embedded_in_bar = next_embedded;
            data.dirty = true;
        }
        data.auto_dock = st.hud_config.auto_dock;
        data.dock_hwnd = next_dock_hwnd;
        data.drag_min_x = drag_min_x;
        data.drag_max_x = drag_max_x;
    });

    let pos_size = (x, y, width, height);
    let size_or_pos_changed = st.hud_last_pos_size != Some(pos_size);
    let was_unpositioned = st.hud_last_pos_size.is_none();

    if size_or_pos_changed {
        let _ = SetWindowPos(
            st.hud_hwnd,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
        st.hud_last_pos_size = Some(pos_size);
    }

    let _ = with_hud_data(st.hud_hwnd, |data| {
        if items_changed || size_or_pos_changed || was_unpositioned || mode_changed {
            data.dirty = true;
        }
        if data.dirty || size_or_pos_changed || was_unpositioned || mode_changed {
            render_hud_layered(st.hud_hwnd, data, Some(pos_size));
        }
    });

    sync_hud_visibility_and_zorder(st.hud_hwnd);
    st.hud_visible = IsWindowVisible(st.hud_hwnd).as_bool();
    st.hud_last_items = hud_items;
}

unsafe fn show_main_window_above_hud(hwnd: HWND, st: &mut MainWinState) {
    st.lifecycle.visible = true;
    let mut positioned = false;
    if !st.hud_hwnd.0.is_null() && IsWindowVisible(st.hud_hwnd).as_bool() {
        let mut hud_rect = RECT::default();
        let mut main_rect = RECT::default();
        if GetWindowRect(st.hud_hwnd, &mut hud_rect).is_ok()
            && GetWindowRect(hwnd, &mut main_rect).is_ok()
        {
            let main_w = (main_rect.right - main_rect.left).max(300);
            let main_h = (main_rect.bottom - main_rect.top).max(240);
            let mon = monitor_rect_for_point(POINT {
                x: (hud_rect.left + hud_rect.right) / 2,
                y: (hud_rect.top + hud_rect.bottom) / 2,
            })
            .or_else(|| primary_monitor_rect().map(|(_, r)| r));
            if let Some(m) = mon {
                let (x, y) = compute_popup_above_hud(&hud_rect, main_w, main_h, &m);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                positioned = true;
            }
        }
    }
    if !positioned {
        show_window_near_tray(hwnd);
    }
    if !st.timer_active {
        let _ = SetTimer(hwnd, TIMER_ELAPSED_ID, ELAPSED_REFRESH_MS, None);
        st.timer_active = true;
    }
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe fn append_menu_str(
    hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    id: usize,
    text: &str,
) {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let _ = AppendMenuW(hmenu, MF_STRING, id, PCWSTR(wide.as_ptr()));
}

const fn active_lang_menu_id(lang: UiLang) -> usize {
    match lang {
        UiLang::En => ID_LANG_EN,
        UiLang::Es => ID_LANG_ES,
    }
}

unsafe fn show_hud_context_menu(hud_hwnd: HWND, main_hwnd: HWND, lang: UiLang) {
    let Ok(hmenu) = CreatePopupMenu() else {
        return;
    };
    let tr = ui_strings(lang);
    append_menu_str(hmenu, IDM_HUD_POLL_NOW, tr.hud_poll_now);
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    append_menu_str(hmenu, IDM_HUD_FONT_INC, tr.hud_font_inc);
    append_menu_str(hmenu, IDM_HUD_FONT_DEC, tr.hud_font_dec);
    append_menu_str(hmenu, IDM_HUD_IDLE_BRIGHTEN, tr.hud_idle_brighten);
    append_menu_str(hmenu, IDM_HUD_IDLE_DIM, tr.hud_idle_dim);
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    append_menu_str(hmenu, IDM_HUD_RESTORE_BAR, tr.hud_restore_bar);
    append_menu_str(hmenu, IDM_HUD_REDOCK, tr.hud_redock);
    append_menu_str(hmenu, IDM_HUD_HIDE, tr.hud_hide);
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    if let Ok(lang_menu) = CreatePopupMenu() {
        append_menu_str(lang_menu, ID_LANG_EN, tr.lang_en);
        append_menu_str(lang_menu, ID_LANG_ES, tr.lang_es);
        let _ = CheckMenuRadioItem(
            lang_menu,
            ID_LANG_EN as u32,
            ID_LANG_ES as u32,
            active_lang_menu_id(lang) as u32,
            MF_BYCOMMAND.0,
        );
        let parent_wide: Vec<u16> = tr
            .language_menu
            .encode_utf16()
            .chain(Some(0))
            .collect();
        if AppendMenuW(
            hmenu,
            MF_POPUP,
            lang_menu.0 as usize,
            PCWSTR(parent_wide.as_ptr()),
        )
        .is_err()
        {
            let _ = DestroyMenu(lang_menu);
        }
    }
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    append_menu_str(hmenu, IDM_HUD_QUIT, tr.hud_quit);

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);

    let _ = SetForegroundWindow(hud_hwnd);
    let cmd = TrackPopupMenu(
        hmenu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hud_hwnd,
        None,
    )
    .0 as usize;
    let _ = PostMessageW(hud_hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(hmenu);
    let _ = with_hud_data(hud_hwnd, |data| {
        render_hud_layered(hud_hwnd, data, None);
    });

    match cmd {
        IDM_HUD_POLL_NOW => {
            let _ = PostMessageW(main_hwnd, WM_APP_HUD_POLL_NOW, WPARAM(0), LPARAM(0));
        }
        IDM_HUD_FONT_INC => {
            let _ = PostMessageW(main_hwnd, WM_APP_HUD_FONT_INC, WPARAM(0), LPARAM(0));
        }
        IDM_HUD_FONT_DEC => {
            let _ = PostMessageW(main_hwnd, WM_APP_HUD_FONT_DEC, WPARAM(0), LPARAM(0));
        }
        IDM_HUD_IDLE_BRIGHTEN => {
            let _ = PostMessageW(main_hwnd, WM_APP_HUD_IDLE_BRIGHTEN, WPARAM(0), LPARAM(0));
        }
        IDM_HUD_IDLE_DIM => {
            let _ = PostMessageW(main_hwnd, WM_APP_HUD_IDLE_DIM, WPARAM(0), LPARAM(0));
        }
        IDM_HUD_RESTORE_BAR => {
            let _ = PostMessageW(main_hwnd, WM_APP_RESTORE_BAR_POS, WPARAM(0), LPARAM(0));
        }
        IDM_HUD_REDOCK => {
            let _ = PostMessageW(main_hwnd, WM_APP_REDOCK_HUD, WPARAM(0), LPARAM(0));
        }
        IDM_HUD_HIDE => {
            let _ = PostMessageW(main_hwnd, WM_APP_HUD_HIDE, WPARAM(0), LPARAM(0));
        }
        ID_LANG_EN => {
            let _ = PostMessageW(main_hwnd, WM_APP_SET_LANG_EN, WPARAM(0), LPARAM(0));
        }
        ID_LANG_ES => {
            let _ = PostMessageW(main_hwnd, WM_APP_SET_LANG_ES, WPARAM(0), LPARAM(0));
        }
        IDM_HUD_QUIT => {
            let _ = PostMessageW(main_hwnd, WM_APP_QUIT, WPARAM(0), LPARAM(0));
        }
        _ => {}
    }
}

#[inline]
fn perceptual_luma_u8(r: u8, g: u8, b: u8) -> u8 {
    ((77u32 * r as u32 + 150u32 * g as u32 + 29u32 * b as u32) >> 8) as u8
}

#[inline]
fn apply_theme_gamma(luma: u8, light_theme: bool) -> u8 {
    if luma == 0 {
        return 0;
    }
    let (core_luma, gamma) = if light_theme {
        (HUD_LIGHT_CORE_LUMA, HUD_LIGHT_GAMMA)
    } else {
        (HUD_DARK_CORE_LUMA, HUD_DARK_GAMMA)
    };
    let norm = (luma as f32 / core_luma).clamp(0.0, 1.0);
    if norm >= 1.0 {
        return 255;
    }
    (norm.powf(gamma) * 255.0).round().clamp(0.0, 255.0) as u8
}

#[inline]
fn scale_alpha_by_opacity_pct(alpha: u8, opacity_pct: u8) -> u8 {
    let pct = opacity_pct.min(100) as u32;
    if pct == 100 || alpha == 0 {
        return alpha;
    }
    ((alpha as u32 * pct + 50) / 100) as u8
}

#[inline]
fn premultiply_bgra(base_rgb: [u8; 3], alpha: u8) -> [u8; 4] {
    let a = alpha as u32;
    let r_pre = ((base_rgb[0] as u32 * a + 127) / 255) as u8;
    let g_pre = ((base_rgb[1] as u32 * a + 127) / 255) as u8;
    let b_pre = ((base_rgb[2] as u32 * a + 127) / 255) as u8;
    [b_pre, g_pre, r_pre, alpha]
}

#[inline]
fn composite_premul_bgra(dst_bgra: &mut [u8], idx: usize, src: [u8; 4]) {
    if idx + 3 >= dst_bgra.len() || src[3] == 0 {
        return;
    }
    let dst_b = dst_bgra[idx] as u32;
    let dst_g = dst_bgra[idx + 1] as u32;
    let dst_r = dst_bgra[idx + 2] as u32;
    let dst_a = dst_bgra[idx + 3] as u32;
    if dst_b == 0 && dst_g == 0 && dst_r == 0 && dst_a <= 1 {
        dst_bgra[idx..idx + 4].copy_from_slice(&src);
        return;
    }
    let inv = 255 - src[3] as u32;
    dst_bgra[idx] = (src[0] as u32 + (dst_b * inv + 127) / 255).min(255) as u8;
    dst_bgra[idx + 1] = (src[1] as u32 + (dst_g * inv + 127) / 255).min(255) as u8;
    dst_bgra[idx + 2] = (src[2] as u32 + (dst_r * inv + 127) / 255).min(255) as u8;
    dst_bgra[idx + 3] = (src[3] as u32 + (dst_a * inv + 127) / 255).min(255) as u8;
}

#[cfg(test)]
fn hud_text_pixel_bgra(r: u8, g: u8, b: u8, light_theme: bool, opacity_pct: u8) -> [u8; 4] {
    let luma = perceptual_luma_u8(r, g, b);
    let gamma_a = apply_theme_gamma(luma, light_theme);
    let alpha = scale_alpha_by_opacity_pct(gamma_a, opacity_pct);
    let base_rgb = if light_theme {
        HUD_LIGHT_FG_RGB
    } else {
        HUD_DARK_FG_RGB
    };
    premultiply_bgra(base_rgb, alpha)
}

fn hud_palette(light_theme: bool, hovered: bool) -> ([u8; 4], [u8; 3]) {
    let bg_premul = if !hovered {
        // Alpha = 1 makes the background invisible over the bar while keeping full-rect hit testing.
        [0, 0, 0, 1]
    } else if light_theme {
        [0, 0, 0, HUD_HOVER_ALPHA]
    } else {
        [
            HUD_HOVER_ALPHA,
            HUD_HOVER_ALPHA,
            HUD_HOVER_ALPHA,
            HUD_HOVER_ALPHA,
        ]
    };
    let fg_rgb = if light_theme {
        HUD_LIGHT_FG_RGB
    } else {
        HUD_DARK_FG_RGB
    };
    (bg_premul, fg_rgb)
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_hud_text_cleartype(
    dst_bgra: &mut [u8],
    dst_w: i32,
    dst_h: i32,
    x: i32,
    box_h: i32,
    scratch_hdc: HDC,
    scratch_buf: &mut [u8],
    scratch_w: i32,
    font: HFONT,
    text: &str,
    light_theme: bool,
    opacity_pct: u8,
) -> i32 {
    if x >= dst_w
        || box_h <= 0
        || dst_w <= 0
        || dst_h <= 0
        || scratch_w <= 0
        || scratch_hdc.0.is_null()
        || font.0.is_null()
    {
        return 0;
    }

    // Pure black GDI background (0x000000) for clean ClearType luminance extraction.
    scratch_buf.fill(0);

    let text_w = measure_gdi_text(scratch_hdc, font, text).clamp(0, scratch_w);
    let old_font = SelectObject(scratch_hdc, font);
    SetBkMode(scratch_hdc, TRANSPARENT);
    SetTextColor(scratch_hdc, COLORREF(0x00FF_FFFF));

    let mut rc = RECT {
        left: 0,
        top: 0,
        right: scratch_w,
        bottom: box_h,
    };
    with_utf16_stack(text, |wide| {
        DrawTextW(
            scratch_hdc,
            wide,
            &mut rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    });
    SelectObject(scratch_hdc, old_font);

    let base_rgb = if light_theme {
        HUD_LIGHT_FG_RGB
    } else {
        HUD_DARK_FG_RGB
    };
    let max_y = dst_h.min(box_h);
    let start_px = (-x).max(0);
    let end_px = text_w.min(dst_w - x);

    if start_px < end_px {
        for py in 0..max_y {
            for px in start_px..end_px {
                let s_idx = ((py * scratch_w + px) * 4) as usize;
                let (Some(&b), Some(&g), Some(&r)) = (
                    scratch_buf.get(s_idx),
                    scratch_buf.get(s_idx + 1),
                    scratch_buf.get(s_idx + 2),
                ) else {
                    continue;
                };
                if r == 0 && g == 0 && b == 0 {
                    continue;
                }
                let luma = perceptual_luma_u8(r, g, b);
                let gamma_a = apply_theme_gamma(luma, light_theme);
                let alpha = scale_alpha_by_opacity_pct(gamma_a, opacity_pct);
                if alpha == 0 {
                    continue;
                }
                let d_idx = ((py * dst_w + (x + px)) * 4) as usize;
                let src = premultiply_bgra(base_rgb, alpha);
                composite_premul_bgra(dst_bgra, d_idx, src);
            }
        }
    }

    text_w
}

unsafe fn render_hud_layered(
    hwnd: HWND,
    data: &mut HudWindowData,
    pos_size: Option<(i32, i32, i32, i32)>,
) {
    let (pt_dst, cw, ch) = match pos_size {
        Some((x, y, w, h)) => (POINT { x, y }, w, h),
        None => {
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &mut wr).is_err() {
                return;
            }
            (
                POINT {
                    x: wr.left,
                    y: wr.top,
                },
                wr.right - wr.left,
                wr.bottom - wr.top,
            )
        }
    };
    if cw <= 0 || ch <= 0 {
        return;
    }

    let surf_matches = matches!(
        data.cached_surface,
        Some(ref s) if s.width == cw && s.height == ch
    );
    if !surf_matches {
        data.cached_surface = DibSurface::new(cw, ch);
        data.dirty = true;
    }

    let dpi = data.dpi.max(96);
    let scale = (dpi as f32 / 96.0).max(1.0);
    let scratch_w = ((180.0 * scale).round() as i32).max(128);
    let scratch_matches = matches!(
        data.scratch_surface,
        Some(ref s) if s.width == scratch_w && s.height == ch
    );
    if !scratch_matches {
        data.scratch_surface = DibSurface::new(scratch_w, ch);
        data.dirty = true;
    }

    let font = ensure_hud_font(data);
    let Some(ref mut surf) = data.cached_surface else {
        return;
    };

    if data.dirty {
        let (bg_premul, base_fg_rgb) = hud_palette(data.light_theme, data.hovered);
        for px in surf.slice_mut().as_chunks_mut::<4>().0 {
            *px = bg_premul;
        }

        let scaled_font_px = compute_scaled_font_px(data.font_size_px, dpi);
        let glyph_px = compute_hud_glyph_px(scaled_font_px);
        let pad_x = (12.0 * scale).round() as i32;
        let icon_gap = compute_hud_icon_gap_px(dpi);
        let item_gap = (14.0 * scale).round() as i32;
        let icon_y = (ch - glyph_px) / 2;
        let idle_opacity = data
            .idle_opacity_pct
            .clamp(HUD_MIN_IDLE_OPACITY_PCT, HUD_MAX_IDLE_OPACITY_PCT);

        let mut cursor_x = pad_x;
        let mut pct_buf = [0u8; 8];
        for item in &data.items {
            let opacity_pct = if item.is_active { 100 } else { idle_opacity };
            draw_device_icon_styled(
                surf.slice_mut(),
                cw,
                ch,
                cursor_x,
                icon_y,
                glyph_px,
                scale,
                item.kind,
                base_fg_rgb,
                HUD_GLYPH_STROKE_PX,
                opacity_pct,
            );
            cursor_x += glyph_px + icon_gap;

            let label = format_hud_label(item.level, &mut pct_buf);
            let text_w = if let Some(ref mut scratch) = data.scratch_surface {
                let scratch_hdc = scratch.hdc;
                draw_hud_text_cleartype(
                    surf.slice_mut(),
                    cw,
                    ch,
                    cursor_x,
                    ch,
                    scratch_hdc,
                    scratch.slice_mut(),
                    scratch_w,
                    font,
                    label,
                    data.light_theme,
                    opacity_pct,
                )
            } else {
                0
            };
            cursor_x += text_w + item_gap;
        }

        data.dirty = false;
    }

    let size = SIZE { cx: cw, cy: ch };
    let pt_src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(
        hwnd,
        None,
        Some(&pt_dst),
        Some(&size),
        surf.hdc,
        Some(&pt_src),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HudWindowData;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),

        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }

        WM_DPICHANGED => {
            let main_hwnd = {
                let data = &mut *ptr;
                let next_dpi = (wparam.0 & 0xFFFF) as u32;
                data.dpi = if next_dpi > 0 {
                    next_dpi
                } else {
                    match GetDpiForWindow(hwnd) {
                        0 => 96,
                        d => d,
                    }
                };
                data.dirty = true;
                let _ = ensure_hud_font(data);
                render_hud_layered(hwnd, data, None);
                data.main_hwnd
            };
            let _ = PostMessageW(main_hwnd, WM_APP_HUD_RESNAP, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }

        WM_DISPLAYCHANGE => {
            let main_hwnd = (*ptr).main_hwnd;
            let _ = PostMessageW(main_hwnd, WM_APP_HUD_RESNAP, WPARAM(0), LPARAM(0));
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_SETTINGCHANGE => {
            let light = is_system_light_theme();
            let data = &mut *ptr;
            if data.light_theme != light {
                data.light_theme = light;
                data.dirty = true;
                render_hud_layered(hwnd, data, None);
            }
            LRESULT(0)
        }

        WM_LBUTTONDOWN => {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let mut start_rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut start_rect);
            {
                let data = &mut *ptr;
                data.drag_pending = true;
                data.dragging_horizontal = false;
                data.drag_start_cursor = cursor;
                data.drag_start_rect = start_rect;
            }
            SetCapture(hwnd);
            LRESULT(0)
        }

        WM_MOUSEMOVE => {
            let mut horiz_move: Option<(i32, i32)> = None;
            let mut free_drag: Option<(RECT, HWND)> = None;

            {
                let data = &mut *ptr;
                if !data.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut tme).is_ok() {
                        data.tracking_mouse = true;
                    }
                }
                if !data.hovered {
                    data.hovered = true;
                    data.dirty = true;
                    render_hud_layered(hwnd, data, None);
                }

                if data.dragging_horizontal {
                    let mut cur = POINT::default();
                    if GetCursorPos(&mut cur).is_ok() {
                        let dx = cur.x - data.drag_start_cursor.x;
                        let new_x = (data.drag_start_rect.left + dx)
                            .clamp(data.drag_min_x, data.drag_max_x);
                        horiz_move = Some((new_x, data.drag_start_rect.top));
                    }
                } else if data.drag_pending {
                    let mut cur = POINT::default();
                    if GetCursorPos(&mut cur).is_ok()
                        && ((cur.x - data.drag_start_cursor.x).abs() >= HUD_DRAG_THRESHOLD_PX
                            || (cur.y - data.drag_start_cursor.y).abs() >= HUD_DRAG_THRESHOLD_PX)
                    {
                        data.drag_pending = false;
                        if data.embedded_in_bar {
                            data.dragging_horizontal = true;
                            let dx = cur.x - data.drag_start_cursor.x;
                            let new_x = (data.drag_start_rect.left + dx)
                                .clamp(data.drag_min_x, data.drag_max_x);
                            horiz_move = Some((new_x, data.drag_start_rect.top));
                        } else {
                            free_drag = Some((data.drag_start_rect, data.main_hwnd));
                        }
                    }
                }
            }

            if let Some((new_x, fixed_y)) = horiz_move {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    new_x,
                    fixed_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE,
                );
            } else if let Some((start_rect, main_hwnd)) = free_drag {
                let _ = ReleaseCapture();
                let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(0));
                let mut end_rect = RECT::default();
                if GetWindowRect(hwnd, &mut end_rect).is_ok()
                    && (end_rect.left != start_rect.left || end_rect.top != start_rect.top)
                {
                    let _ = PostMessageW(main_hwnd, WM_APP_HUD_DRAG_DONE, WPARAM(0), LPARAM(0));
                }
                let _ = with_hud_data(hwnd, |data| {
                    render_hud_layered(hwnd, data, None);
                });
            }
            LRESULT(0)
        }

        WM_MOUSELEAVE_MSG => {
            let data = &mut *ptr;
            data.tracking_mouse = false;
            if data.hovered {
                data.hovered = false;
                data.dirty = true;
                render_hud_layered(hwnd, data, None);
            }
            LRESULT(0)
        }

        WM_LBUTTONUP => {
            enum UpAction {
                FinishHoriz(HWND),
                ClickToggle(HWND),
                None,
            }
            let action = {
                let data = &mut *ptr;
                if data.dragging_horizontal {
                    data.dragging_horizontal = false;
                    UpAction::FinishHoriz(data.main_hwnd)
                } else if data.drag_pending {
                    data.drag_pending = false;
                    UpAction::ClickToggle(data.main_hwnd)
                } else {
                    UpAction::None
                }
            };
            match action {
                UpAction::FinishHoriz(main_hwnd) => {
                    let _ = ReleaseCapture();
                    let _ = PostMessageW(main_hwnd, WM_APP_HUD_DRAG_DONE, WPARAM(0), LPARAM(0));
                }
                UpAction::ClickToggle(main_hwnd) => {
                    let _ = ReleaseCapture();
                    let _ = PostMessageW(
                        main_hwnd,
                        WM_APP_TOGGLE_MAIN_ABOVE_HUD,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                UpAction::None => {}
            }
            LRESULT(0)
        }

        WM_CAPTURECHANGED => {
            let finish_main = {
                let data = &mut *ptr;
                data.drag_pending = false;
                if data.dragging_horizontal {
                    data.dragging_horizontal = false;
                    Some(data.main_hwnd)
                } else {
                    None
                }
            };
            if let Some(main_hwnd) = finish_main {
                let _ = PostMessageW(main_hwnd, WM_APP_HUD_DRAG_DONE, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_RBUTTONUP => {
            let (main_hwnd, lang) = {
                let data = &mut *ptr;
                data.drag_pending = false;
                data.dragging_horizontal = false;
                (data.main_hwnd, data.lang)
            };
            let _ = ReleaseCapture();
            show_hud_context_menu(hwnd, main_hwnd, lang);
            LRESULT(0)
        }

        WM_APP_REASSERT_TOPMOST => {
            sync_hud_visibility_and_zorder(hwnd);
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == IDT_ZORDER_SETTLE {
                let _ = KillTimer(hwnd, IDT_ZORDER_SETTLE);
                let (enabled, has_devices, auto_dock, main_hwnd, dock_hwnd) = {
                    let data = &*ptr;
                    (
                        data.enabled,
                        !data.items.is_empty(),
                        data.auto_dock,
                        data.main_hwnd,
                        data.dock_hwnd,
                    )
                };
                let dock_available_and_visible = !dock_hwnd.0.is_null()
                    && IsWindowVisible(dock_hwnd).as_bool()
                    && !IsIconic(dock_hwnd).as_bool();
                if !should_hud_be_visible(
                    enabled,
                    has_devices,
                    auto_dock,
                    dock_available_and_visible,
                    should_hide_hud_for_foreground(hwnd, main_hwnd),
                ) {
                    if IsWindowVisible(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                } else if IsWindowVisible(hwnd).as_bool() {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }

        WM_DESTROY => {
            let _ = KillTimer(hwnd, IDT_ZORDER_SETTLE);
            LRESULT(0)
        }

        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        _ => {
            let (wm_tb, main_hwnd) = {
                let data = &*ptr;
                (data.wm_taskbar_created, data.main_hwnd)
            };
            if wm_tb != 0 && msg == wm_tb {
                let _ = PostMessageW(main_hwnd, WM_APP_HUD_RESNAP, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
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

        let tip = build_tooltip(&devices, UiLang::En);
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
            let tip = build_tooltip(&devices, UiLang::En);
            proptest::prop_assert!(tip.encode_utf16().count() <= 120);
        }

        #[test]
        fn parse_hud_config_arbitrary_text_never_panics(text in "\\PC{0,256}") {
            let cfg = parse_hud_config(&text);
            proptest::prop_assert!(cfg.auto_dock || cfg.pos.is_some());
        }

        #[test]
        fn hud_dock_island_right_anchor_never_overlaps_dock(
            dock_left in 400i32..1700,
            dock_w in 80i32..220,
            dock_h in 28i32..=64,
            w1 in 50i32..260,
            w2 in 50i32..260,
        ) {
            let monitor = RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            };
            let dock = RECT {
                left: dock_left,
                top: 1080 - dock_h - 4,
                right: (dock_left + dock_w).min(1920),
                bottom: 1080 - 4,
            };
            let cfg = HudConfig::default();
            let p1 = compute_dock_snapped_placement(
                &monitor,
                Some(dock),
                None,
                &cfg,
                w1,
                HUD_DEFAULT_HEIGHT,
            );
            let x2 = compute_anchored_x(p1.right_x, w2, Some(&monitor));
            proptest::prop_assert!(!p1.embedded_in_bar);
            proptest::prop_assert_eq!(p1.height, dock_h);
            proptest::prop_assert_eq!(p1.right_x, dock.left - 8);
            proptest::prop_assert!(p1.x + p1.width <= dock.left - 8);
            proptest::prop_assert!(x2 + w2 <= dock.left - 8);
        }

        #[test]
        fn full_bar_embedded_hud_grows_left_without_overlapping_tray_anchor(
            bar_h in 32i32..=64,
            tray_offset in 160i32..480,
            w1 in 50i32..200,
            w2 in 50i32..200,
        ) {
            let monitor = RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            };
            let full_bar = RECT {
                left: 0,
                top: 1080 - bar_h,
                right: 1920,
                bottom: 1080,
            };
            let anchor_right = full_bar.right - tray_offset;
            let cfg = HudConfig::default();
            let p1 = compute_dock_snapped_placement(
                &monitor,
                Some(full_bar),
                Some(anchor_right),
                &cfg,
                w1,
                HUD_DEFAULT_HEIGHT,
            );
            let bar_bounds = RECT {
                left: full_bar.left + 8,
                top: full_bar.top,
                right: full_bar.right - 6,
                bottom: full_bar.bottom,
            };
            let x2 = compute_anchored_x(p1.right_x, w2, Some(&bar_bounds));
            proptest::prop_assert!(p1.embedded_in_bar);
            proptest::prop_assert_eq!(p1.height, (bar_h - 8).clamp(28, 36));
            proptest::prop_assert!(p1.y >= full_bar.top && p1.y + p1.height <= full_bar.bottom);
            proptest::prop_assert_eq!(p1.right_x, anchor_right - 6);
            proptest::prop_assert!(x2 + w2 <= anchor_right - 6);
        }
    }

    #[test]
    fn hud_config_defaults_and_roundtrip() {
        assert_eq!(
            HudConfig::default(),
            HudConfig {
                enabled: true,
                auto_dock: true,
                pos: None,
                bar_right_offset: DEFAULT_BAR_RIGHT_OFFSET,
                bar_offset_manual: false,
                font_size_px: DEFAULT_HUD_FONT_SIZE_PX,
                idle_opacity_pct: HUD_DEFAULT_IDLE_OPACITY_PCT,
                lang: UiLang::En,
            }
        );

        let manual = HudConfig {
            enabled: false,
            auto_dock: false,
            pos: Some((1420, 1028)),
            bar_right_offset: 280,
            bar_offset_manual: true,
            font_size_px: 16,
            idle_opacity_pct: 70,
            lang: UiLang::Es,
        };
        let serialized = serialize_hud_config(&manual);
        assert!(serialized.contains("enabled=0"));
        assert!(serialized.contains("auto_dock=0"));
        assert!(serialized.contains("bar_right_offset=280"));
        assert!(serialized.contains("bar_offset_manual=1"));
        assert!(serialized.contains("font_size_px=16"));
        assert!(serialized.contains("idle_opacity_pct=70"));
        assert!(serialized.contains("lang=es"));
        assert!(serialized.contains("x=1420"));
        assert!(serialized.contains("y=1028"));
        assert_eq!(parse_hud_config(&serialized), manual);

        // Clamps out-of-range font_size_px to [10, 24] and idle_opacity_pct to [15, 95]
        assert_eq!(parse_hud_config("font_size_px=4\n").font_size_px, 10);
        assert_eq!(parse_hud_config("font_size_px=99\n").font_size_px, 24);
        assert_eq!(parse_hud_config("idle_opacity_pct=5\n").idle_opacity_pct, 15);
        assert_eq!(
            parse_hud_config("idle_opacity_pct=100\n").idle_opacity_pct,
            95
        );

        // Missing coordinates with auto_dock=0 reverts safely to auto_dock=1
        let incomplete = parse_hud_config("enabled=1\nauto_dock=0\nx=100\n");
        assert!(incomplete.enabled);
        assert!(incomplete.auto_dock);
        assert_eq!(incomplete.pos, None);
    }

    #[test]
    fn hud_font_and_glyph_scaling_match_dpi_formula() {
        assert_eq!(compute_scaled_font_px(13, 96), 13);
        assert_eq!(compute_scaled_font_px(13, 0), 13);
        assert_eq!(compute_scaled_font_px(13, 120), 16); // (13*120 + 48)/96 = 16
        assert_eq!(compute_scaled_font_px(13, 144), 20); // (13*144 + 48)/96 = 20
        assert_eq!(compute_scaled_font_px(13, 192), 26);

        // Clamps font_size_px input to [10, 24]
        assert_eq!(compute_scaled_font_px(4, 96), 10);
        assert_eq!(compute_scaled_font_px(40, 96), 24);

        // Glyph = (scaled_font_px + 2).clamp(12, 26)
        assert_eq!(compute_hud_glyph_px(9), 12);
        assert_eq!(compute_hud_glyph_px(13), 15);
        assert_eq!(compute_hud_glyph_px(20), 22);
        assert_eq!(compute_hud_glyph_px(26), 26);

        // Icon-to-text gap = 4 px scaled by DPI, font weight = FW_MEDIUM (500)
        assert_eq!(HUD_FONT_WEIGHT, 500);
        assert_eq!(DEFAULT_HUD_FONT_SIZE_PX, 12);
        assert_eq!(compute_hud_icon_gap_px(0), 4);
        assert_eq!(compute_hud_icon_gap_px(96), 4);
        assert_eq!(compute_hud_icon_gap_px(120), 5);
        assert_eq!(compute_hud_icon_gap_px(144), 6);
        assert_eq!(compute_hud_icon_gap_px(192), 8);
    }

    #[test]
    fn auto_dock_visibility_hides_without_rustyfiles_dock_and_shows_when_present() {
        // auto_dock=true + RustyFiles Dock closed -> hidden (avoid duplicate on native Shell_TrayWnd)
        assert!(!should_hud_be_visible(true, true, true, false, false));
        // auto_dock=true + RustyFiles Dock visible -> shown
        assert!(should_hud_be_visible(true, true, true, true, false));
        // auto_dock=true + fullscreen app covering monitor -> hidden
        assert!(!should_hud_be_visible(true, true, true, true, true));
        // auto_dock=false (manual floating placement) + no dock -> stays shown
        assert!(should_hud_be_visible(true, true, false, false, false));
        // Disabled or no devices -> always hidden
        assert!(!should_hud_be_visible(false, true, true, true, false));
        assert!(!should_hud_be_visible(true, false, true, true, false));
    }

    #[test]
    fn dock_island_candidate_and_exe_matcher_behave_as_specified() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let valid_island = RECT {
            left: 1620,
            top: 1032,
            right: 1908,
            bottom: 1072,
        };
        assert!(is_dock_island_candidate_rect(&valid_island, &mon));

        let too_high = RECT {
            left: 1620,
            top: 900,
            right: 1908,
            bottom: 940,
        };
        assert!(!is_dock_island_candidate_rect(&too_high, &mon));

        let too_tall = RECT {
            left: 1620,
            top: 1000,
            right: 1908,
            bottom: 1075,
        };
        assert!(!is_dock_island_candidate_rect(&too_tall, &mon));

        let good_path: Vec<u16> = "C:\\Program Files\\RustyFiles\\RustyFiles.exe"
            .encode_utf16()
            .collect();
        let upper_path: Vec<u16> = "D:\\Apps\\RUSTYFILES.EXE".encode_utf16().collect();
        let bad_prefix: Vec<u16> = "C:\\Tools\\fake_rustyfiles.exe".encode_utf16().collect();
        let other_app: Vec<u16> = "C:\\Windows\\explorer.exe".encode_utf16().collect();

        assert!(utf16_path_ends_with_exe_ci(&good_path, b"rustyfiles.exe"));
        assert!(utf16_path_ends_with_exe_ci(&upper_path, b"rustyfiles.exe"));
        assert!(!utf16_path_ends_with_exe_ci(&bad_prefix, b"rustyfiles.exe"));
        assert!(!utf16_path_ends_with_exe_ci(&other_app, b"rustyfiles.exe"));
    }

    #[test]
    fn snap_hud_to_dock_handles_island_full_bar_and_fallback() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let cfg = HudConfig::default();

        // 1. Separate right island (dock.left > monitor.left + 120)
        let island = RECT {
            left: 1580,
            top: 1030,
            right: 1912,
            bottom: 1072,
        };
        let p_island = compute_dock_snapped_placement(
            &mon,
            Some(island),
            None,
            &cfg,
            150,
            HUD_DEFAULT_HEIGHT,
        );
        assert!(!p_island.embedded_in_bar);
        assert_eq!(p_island.height, 42);
        assert_eq!(p_island.x, 1580 - 150 - 8);
        assert_eq!(p_island.y, 1030);
        assert_eq!(p_island.right_x, 1580 - 8);

        // Island matches exact dock height (30px)
        let thin_island = RECT {
            left: 1580,
            top: 1046,
            right: 1912,
            bottom: 1076,
        };
        let p_thin = compute_dock_snapped_placement(
            &mon,
            Some(thin_island),
            None,
            &cfg,
            150,
            HUD_DEFAULT_HEIGHT,
        );
        assert_eq!(p_thin.height, 30);

        // 2. Full single-bar Dock (dock.left <= monitor.left + 120) with UIA vs fallback
        let full_bar = RECT {
            left: 0,
            top: 1032,
            right: 1920,
            bottom: 1080,
        };
        let p_full_uia = compute_dock_snapped_placement(
            &mon,
            Some(full_bar),
            Some(1640),
            &cfg,
            150,
            HUD_DEFAULT_HEIGHT,
        );
        assert!(p_full_uia.embedded_in_bar);
        assert_eq!(p_full_uia.height, 36); // (48 - 8).clamp(28, 36)
        assert_eq!(p_full_uia.y, 1032 + (48 - 36) / 2);
        assert_eq!(p_full_uia.x, 1640 - 150 - 6);
        assert_eq!(p_full_uia.right_x, 1640 - 6);

        // Fallback to dock.right - bar_right_offset (default 315) when UIA exposes no children
        let p_full_fallback = compute_dock_snapped_placement(
            &mon,
            Some(full_bar),
            None,
            &cfg,
            150,
            HUD_DEFAULT_HEIGHT,
        );
        assert!(p_full_fallback.embedded_in_bar);
        assert_eq!(p_full_fallback.x, (1920 - 315) - 150 - 6);
        assert_eq!(p_full_fallback.right_x, 1920 - 315 - 6);

        // Manual horizontal drag offset overrides UIA and round-trips bar_right_offset
        let dragged_offset = compute_bar_right_offset(&full_bar, 1520);
        let manual_cfg = HudConfig {
            bar_right_offset: dragged_offset,
            bar_offset_manual: true,
            ..cfg
        };
        let p_manual = compute_dock_snapped_placement(
            &mon,
            Some(full_bar),
            Some(1640),
            &manual_cfg,
            150,
            HUD_DEFAULT_HEIGHT,
        );
        assert_eq!(p_manual.right_x, 1520);
        assert_eq!(p_manual.x, 1520 - 150);

        // 3. Fallback when Dock is not running yet
        let p_none =
            compute_dock_snapped_placement(&mon, None, None, &cfg, 150, HUD_DEFAULT_HEIGHT);
        assert!(!p_none.embedded_in_bar);
        assert_eq!(p_none.height, HUD_DEFAULT_HEIGHT);
        assert_eq!(p_none.x, 1920 - 340 - 150);
        assert_eq!(p_none.y, 1080 - 48);
        assert_eq!(p_none.right_x, 1920 - 340);
    }

    #[test]
    fn uia_tray_edge_selector_and_theme_palette_behave_as_specified() {
        let dock = RECT {
            left: 0,
            top: 1032,
            right: 1920,
            bottom: 1080,
        };
        let rects = vec![
            // Full-bar root container (excluded)
            RECT {
                left: 0,
                top: 1032,
                right: 1920,
                bottom: 1080,
            },
            // Left taskbar pinned apps (excluded)
            RECT {
                left: 120,
                top: 1036,
                right: 600,
                bottom: 1076,
            },
            // Chevron `^` button at left edge of tray block
            RECT {
                left: 1590,
                top: 1038,
                right: 1620,
                bottom: 1074,
            },
            // Clock further right
            RECT {
                left: 1830,
                top: 1038,
                right: 1910,
                bottom: 1074,
            },
        ];
        assert_eq!(select_leftmost_uia_tray_edge(&dock, &rects), Some(1590));
        assert_eq!(select_leftmost_uia_tray_edge(&dock, &rects[..2]), None);

        assert_eq!(
            hud_palette(false, false),
            ([0, 0, 0, 1], [0xFF, 0xFF, 0xFF])
        );
        assert_eq!(
            hud_palette(false, true),
            ([24, 24, 24, 24], [0xFF, 0xFF, 0xFF])
        );
        assert_eq!(
            hud_palette(true, false),
            ([0, 0, 0, 1], [0x14, 0x14, 0x14])
        );
        assert_eq!(
            hud_palette(true, true),
            ([0, 0, 0, 24], [0x14, 0x14, 0x14])
        );
    }

    #[test]
    fn popup_positions_above_hud_and_flips_below_near_top() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let bottom_hud = RECT {
            left: 1422,
            top: 1032,
            right: 1572,
            bottom: 1070,
        };
        let (x, y) = compute_popup_above_hud(&bottom_hud, 360, 440, &mon);
        assert_eq!(y, 1032 - 440 - 8);
        assert!(x >= mon.left + 8 && x + 360 <= mon.right - 8);

        let top_hud = RECT {
            left: 800,
            top: 10,
            right: 960,
            bottom: 48,
        };
        let (_, y_top) = compute_popup_above_hud(&top_hud, 360, 440, &mon);
        assert_eq!(y_top, 48 + 8);
    }

    #[test]
    fn extract_hud_items_keeps_sleeping_devices_and_tracks_last_known_levels() {
        let mut last_known: HashMap<String, u8> = HashMap::new();
        let dev_headset = DeviceBattery {
            id: "h1".to_string(),
            name: "Headset".to_string(),
            level: BatteryLevel::new(30),
            charging: false,
            connection: ConnectionType::Bluetooth,
            kind: DeviceKind::Headphones,
        };
        let dev_mouse = DeviceBattery {
            id: "m1".to_string(),
            name: "Mouse".to_string(),
            level: BatteryLevel::new(93),
            charging: false,
            connection: ConnectionType::Dongle24Ghz,
            kind: DeviceKind::Mouse,
        };
        let dev_pad_sleeping = DeviceBattery {
            id: "g1".to_string(),
            name: "Sleeping Pad".to_string(),
            level: None,
            charging: false,
            connection: ConnectionType::XboxWireless,
            kind: DeviceKind::Gamepad,
        };

        let items = extract_hud_items(
            &[dev_headset.clone(), dev_mouse.clone(), dev_pad_sleeping.clone()],
            &mut last_known,
        );
        assert_eq!(
            items,
            vec![
                HudDeviceItem {
                    kind: DeviceKind::Headphones,
                    level: Some(30),
                    is_active: true,
                },
                HudDeviceItem {
                    kind: DeviceKind::Mouse,
                    level: Some(93),
                    is_active: true,
                },
                HudDeviceItem {
                    kind: DeviceKind::Gamepad,
                    level: None,
                    is_active: false,
                },
            ]
        );
        assert_eq!(last_known.get("h1").copied(), Some(30));
        assert_eq!(last_known.get("m1").copied(), Some(93));
        assert_eq!(last_known.get("g1"), None);

        // Headset enters sleep -> keeps last known 30% in dim gray (`is_active: false`).
        let mut dev_headset_sleep = dev_headset.clone();
        dev_headset_sleep.level = None;
        let items_sleep = extract_hud_items(
            &[dev_headset_sleep.clone(), dev_mouse.clone()],
            &mut last_known,
        );
        assert_eq!(
            items_sleep,
            vec![
                HudDeviceItem {
                    kind: DeviceKind::Headphones,
                    level: Some(30),
                    is_active: false,
                },
                HudDeviceItem {
                    kind: DeviceKind::Mouse,
                    level: Some(93),
                    is_active: true,
                },
            ]
        );
        assert_eq!(last_known.get("h1").copied(), Some(30));

        // Disconnecting headset purges it from `last_known_levels`.
        let items_disconnected = extract_hud_items(&[dev_mouse], &mut last_known);
        assert_eq!(items_disconnected.len(), 1);
        assert!(!last_known.contains_key("h1"));

        // If h1 comes back already sleeping before reporting a battery read, it shows "--%" (None).
        let items_reconnected_sleep = extract_hud_items(&[dev_headset_sleep], &mut last_known);
        assert_eq!(
            items_reconnected_sleep,
            vec![HudDeviceItem {
                kind: DeviceKind::Headphones,
                level: None,
                is_active: false,
            }]
        );

        let mut buf = [0u8; 8];
        assert_eq!(format_hud_label(Some(0), &mut buf), "0%");
        assert_eq!(format_hud_label(Some(30), &mut buf), "30%");
        assert_eq!(format_hud_label(Some(100), &mut buf), "100%");
        assert_eq!(format_hud_label(Some(200), &mut buf), "100%");
        assert_eq!(format_hud_label(None, &mut buf), "--%");
    }

    #[test]
    fn fullscreen_covering_desktop_class_and_win_event_filters() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let fullscreen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let fullscreen_within_2px = RECT {
            left: 2,
            top: 2,
            right: 1918,
            bottom: 1078,
        };
        let maximized_above_taskbar = RECT {
            left: -8,
            top: -8,
            right: 1928,
            bottom: 1032,
        };
        let partial_window = RECT {
            left: 100,
            top: 100,
            right: 1700,
            bottom: 1000,
        };
        let other_monitor_fullscreen = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        };

        assert!(is_rect_fullscreen_covering(&fullscreen, &mon));
        assert!(is_rect_fullscreen_covering(&fullscreen_within_2px, &mon));
        assert!(!is_rect_fullscreen_covering(&maximized_above_taskbar, &mon));
        assert!(!is_rect_fullscreen_covering(&partial_window, &mon));
        assert!(!is_rect_fullscreen_covering(&other_monitor_fullscreen, &mon));

        let progman: Vec<u16> = "Progman".encode_utf16().collect();
        let workerw: Vec<u16> = "WorkerW".encode_utf16().collect();
        let chrome: Vec<u16> = "Chrome_WidgetWin_1".encode_utf16().collect();
        assert!(is_desktop_class_utf16(&progman));
        assert!(is_desktop_class_utf16(&workerw));
        assert!(!is_desktop_class_utf16(&chrome));

        // Self HUD hwnd is always ignored
        assert!(!should_forward_win_event(
            EVENT_SYSTEM_FOREGROUND,
            true,
            OBJID_WINDOW.0,
            0,
            true
        ));
        // Foreground / Minimize events pass
        assert!(should_forward_win_event(
            EVENT_SYSTEM_FOREGROUND,
            false,
            OBJID_WINDOW.0,
            0,
            false
        ));
        assert!(should_forward_win_event(
            EVENT_SYSTEM_MINIMIZESTART,
            false,
            OBJID_WINDOW.0,
            0,
            false
        ));
        assert!(should_forward_win_event(
            EVENT_SYSTEM_MINIMIZEEND,
            false,
            OBJID_WINDOW.0,
            0,
            false
        ));
        // Show/Hide/Destroy/Reorder pass only for OBJID_WINDOW && child 0
        assert!(should_forward_win_event(
            EVENT_OBJECT_DESTROY,
            false,
            OBJID_WINDOW.0,
            0,
            false
        ));
        assert!(should_forward_win_event(
            EVENT_OBJECT_HIDE,
            false,
            OBJID_WINDOW.0,
            0,
            false
        ));
        assert!(!should_forward_win_event(
            EVENT_OBJECT_SHOW,
            false,
            -4,
            0,
            false
        ));
        assert!(!should_forward_win_event(
            EVENT_OBJECT_REORDER,
            false,
            OBJID_WINDOW.0,
            1,
            false
        ));
        // LocationChange passes only for foreground OBJID_WINDOW && child 0
        assert!(should_forward_win_event(
            EVENT_OBJECT_LOCATIONCHANGE,
            false,
            OBJID_WINDOW.0,
            0,
            true
        ));
        assert!(!should_forward_win_event(
            EVENT_OBJECT_LOCATIONCHANGE,
            false,
            OBJID_WINDOW.0,
            0,
            false
        ));
    }

    #[test]
    fn i18n_defaults_parsing_and_all_translations_non_empty() {
        assert_eq!(UiLang::En.code(), "en");
        assert_eq!(UiLang::Es.code(), "es");
        assert_eq!(DEFAULT_HUD_FONT_SIZE_PX, 12);
        assert_eq!(HUD_DEFAULT_IDLE_OPACITY_PCT, 55);

        let cfg_default = parse_hud_config("");
        assert_eq!(cfg_default.lang, UiLang::En);
        assert_eq!(cfg_default.font_size_px, 12);
        assert_eq!(cfg_default.idle_opacity_pct, 55);

        assert_eq!(parse_hud_config("lang=es\n").lang, UiLang::Es);
        assert_eq!(parse_hud_config("lang=EN\n").lang, UiLang::En);
        assert_eq!(parse_hud_config("lang=fr\n").lang, UiLang::En);
        assert_eq!(parse_hud_config("lang=\n").lang, UiLang::En);

        assert_eq!(UiLang::En.toggle(), UiLang::Es);
        assert_eq!(UiLang::Es.toggle(), UiLang::En);

        for lang in [UiLang::En, UiLang::Es] {
            let s = ui_strings(lang);
            for field in [
                s.app_title,
                s.refresh_btn,
                s.polling_status,
                s.updated_now,
                s.no_data_yet,
                s.interval_label,
                s.no_tray_notice,
                s.show_taskbar_overlay,
                s.start_with_windows,
                s.hide_btn,
                s.quit_btn,
                s.no_devices_title,
                s.no_devices_hint,
                s.sleeping_label,
                s.charging_label,
                s.low_battery_label,
                s.tooltip_no_devices,
                s.tooltip_sleeping_word,
                s.tray_toggle,
                s.tray_poll_now,
                s.tray_show_hud,
                s.tray_redock_hud,
                s.tray_show_overlay,
                s.tray_autostart,
                s.tray_quit,
                s.hud_poll_now,
                s.hud_font_inc,
                s.hud_font_dec,
                s.hud_idle_brighten,
                s.hud_idle_dim,
                s.hud_restore_bar,
                s.hud_redock,
                s.hud_hide,
                s.hud_quit,
                s.language_menu,
                s.lang_en,
                s.lang_es,
            ] {
                assert!(!field.is_empty());
            }
        }

        let en = ui_strings(UiLang::En);
        let es = ui_strings(UiLang::Es);
        assert_eq!(en.language_menu, "Language");
        assert_eq!(es.language_menu, "Idioma");
        assert_eq!(en.lang_en, "English");
        assert_eq!(en.lang_es, "Español");
        assert_eq!(es.lang_en, "English");
        assert_eq!(es.lang_es, "Español");
        assert_eq!(active_lang_menu_id(UiLang::En), ID_LANG_EN);
        assert_eq!(active_lang_menu_id(UiLang::Es), ID_LANG_ES);
        assert_ne!(en.sleeping_label, es.sleeping_label);
        assert_ne!(en.charging_label, es.charging_label);
        assert_ne!(en.hud_idle_brighten, es.hud_idle_brighten);
        assert_ne!(en.hud_idle_dim, es.hud_idle_dim);

        let tip_en = build_tooltip(&[], UiLang::En);
        let tip_es = build_tooltip(&[], UiLang::Es);
        assert!(tip_en.contains("No devices detected"));
        assert!(tip_es.contains("Sin dispositivos detectados"));

        assert_eq!(format_updated_ago(UiLang::En, 12), "Updated 12s ago");
        assert_eq!(format_updated_ago(UiLang::Es, 12), "Actualizado hace 12s");
        assert_eq!(
            format_low_battery_alert(UiLang::En, "Mouse", 10),
            "Low battery: Mouse (10%)"
        );
        assert_eq!(
            format_low_battery_alert(UiLang::Es, "Mouse", 10),
            "Batería baja: Mouse (10%)"
        );
    }

    #[test]
    fn argb_premultiplication_gamma_and_idle_opacity_calibration() {
        assert_eq!(perceptual_luma_u8(0, 0, 0), 0);
        assert_eq!(perceptual_luma_u8(255, 255, 255), 255);
        assert_eq!(perceptual_luma_u8(255, 0, 0), 76);
        assert_eq!(perceptual_luma_u8(0, 255, 0), 149);
        assert_eq!(perceptual_luma_u8(0, 0, 255), 28);

        // Stroke interiors reach pure alpha=255; subpixel edges stay smooth (dark boosts, light thins).
        assert!(apply_theme_gamma(128, false) > 128);
        assert!(apply_theme_gamma(128, false) < 255);
        assert!(apply_theme_gamma(128, true) < 128);
        assert!(apply_theme_gamma(128, true) > 0);
        assert_eq!(apply_theme_gamma(0, false), 0);
        assert_eq!(apply_theme_gamma(192, false), 255);
        assert_eq!(apply_theme_gamma(255, false), 255);
        assert_eq!(apply_theme_gamma(0, true), 0);
        assert_eq!(apply_theme_gamma(208, true), 255);
        assert_eq!(apply_theme_gamma(255, true), 255);

        let dark_full = premultiply_bgra(HUD_DARK_FG_RGB, 255);
        assert_eq!(dark_full, [0xFF, 0xFF, 0xFF, 255]);
        let dark_half = premultiply_bgra(HUD_DARK_FG_RGB, 128);
        let expected_dark_ch = ((0xFFu32 * 128 + 127) / 255) as u8;
        assert_eq!(
            dark_half,
            [expected_dark_ch, expected_dark_ch, expected_dark_ch, 128]
        );
        assert!(dark_half[0] <= dark_half[3]);

        let light_full = premultiply_bgra(HUD_LIGHT_FG_RGB, 255);
        assert_eq!(light_full, [0x14, 0x14, 0x14, 255]);
        let light_half = premultiply_bgra(HUD_LIGHT_FG_RGB, 128);
        let expected_light_ch = ((0x14u32 * 128 + 127) / 255) as u8;
        assert_eq!(
            light_half,
            [expected_light_ch, expected_light_ch, expected_light_ch, 128]
        );
        assert!(light_half[0] <= light_half[3]);

        assert_eq!(scale_alpha_by_opacity_pct(255, 55), 140);
        assert_eq!(scale_alpha_by_opacity_pct(255, 100), 255);
        assert_eq!(scale_alpha_by_opacity_pct(255, 0), 0);

        // Interior ClearType pixels hit pure #FFFFFF / #141414 with alpha=255 when active.
        let px_dark_active = hud_text_pixel_bgra(210, 235, 195, false, 100);
        assert_eq!(px_dark_active, [0xFF, 0xFF, 0xFF, 255]);
        let px_light_active = hud_text_pixel_bgra(215, 240, 200, true, 100);
        assert_eq!(px_light_active, [0x14, 0x14, 0x14, 255]);

        let px_dark_idle = hud_text_pixel_bgra(255, 255, 255, false, 55);
        assert_eq!(px_dark_idle[3], 140);
        assert!(px_dark_idle[0] <= px_dark_idle[3]);
        assert!(px_dark_idle[1] <= px_dark_idle[3]);
        assert!(px_dark_idle[2] <= px_dark_idle[3]);

        let px_light_idle = hud_text_pixel_bgra(255, 255, 255, true, 55);
        assert_eq!(px_light_idle[3], 140);
        let expected_light_idle_ch = ((0x14u32 * 140 + 127) / 255) as u8;
        assert_eq!(
            px_light_idle,
            [
                expected_light_idle_ch,
                expected_light_idle_ch,
                expected_light_idle_ch,
                140
            ]
        );

        let px_mid_dark = hud_text_pixel_bgra(128, 128, 128, false, 55);
        let px_mid_light = hud_text_pixel_bgra(128, 128, 128, true, 55);
        assert!(px_mid_dark[3] > px_mid_light[3]);
        assert!(px_mid_dark[0] <= px_mid_dark[3]);
        assert!(px_mid_light[0] <= px_mid_light[3]);
    }

    #[test]
    fn idle_persistence_transitions_75_to_sleeping_and_purges_on_disconnect() {
        let mut last_known: HashMap<String, u8> = HashMap::new();
        let dev_awake = DeviceBattery {
            id: "dev1".to_string(),
            name: "TestPad".to_string(),
            level: BatteryLevel::new(75),
            charging: false,
            connection: ConnectionType::Dongle24Ghz,
            kind: DeviceKind::Gamepad,
        };

        let items_awake = extract_hud_items(&[dev_awake], &mut last_known);
        assert_eq!(items_awake.len(), 1);
        assert!(items_awake[0].is_active);
        assert_eq!(items_awake[0].level, Some(75));
        assert_eq!(last_known.get("dev1"), Some(&75u8));

        let dev_sleeping = DeviceBattery {
            id: "dev1".to_string(),
            name: "TestPad".to_string(),
            level: None,
            charging: false,
            connection: ConnectionType::Dongle24Ghz,
            kind: DeviceKind::Gamepad,
        };
        let items_sleeping = extract_hud_items(&[dev_sleeping], &mut last_known);
        assert_eq!(items_sleeping.len(), 1);
        assert!(!items_sleeping[0].is_active);
        assert_eq!(items_sleeping[0].level, Some(75));
        assert_eq!(last_known.get("dev1"), Some(&75u8));

        let mut buf = [0u8; 8];
        assert_eq!(format_hud_label(items_sleeping[0].level, &mut buf), "75%");

        // Fresh device already sleeping on startup -> None ("--%").
        let dev_fresh_sleep = DeviceBattery {
            id: "dev2".to_string(),
            name: "FreshMouse".to_string(),
            level: None,
            charging: false,
            connection: ConnectionType::Bluetooth,
            kind: DeviceKind::Mouse,
        };
        let items_fresh = extract_hud_items(&[dev_fresh_sleep], &mut last_known);
        assert_eq!(items_fresh.len(), 1);
        assert!(!items_fresh[0].is_active);
        assert_eq!(items_fresh[0].level, None);
        assert_eq!(format_hud_label(items_fresh[0].level, &mut buf), "--%");
        // Disconnected dev1 must have been purged from last_known.
        assert!(!last_known.contains_key("dev1"));

        let items_empty = extract_hud_items(&[], &mut last_known);
        assert!(items_empty.is_empty());
        assert!(last_known.is_empty());
    }

    #[test]
    fn i18n_bcp47_and_connection_labels_and_idle_opacity_clamping() {
        assert_eq!(UiLang::parse("en-US"), Some(UiLang::En));
        assert_eq!(UiLang::parse("en_GB"), Some(UiLang::En));
        assert_eq!(UiLang::parse("es-ES"), Some(UiLang::Es));
        assert_eq!(UiLang::parse("es-AR"), Some(UiLang::Es));
        assert_eq!(UiLang::parse("es_419"), Some(UiLang::Es));
        assert_eq!(UiLang::parse("spanish"), Some(UiLang::Es));
        assert_eq!(UiLang::parse("fr-FR"), None);

        assert_eq!(connection_label(UiLang::En, ConnectionType::Wired), "Wired");
        assert_eq!(connection_label(UiLang::Es, ConnectionType::Wired), "Cable");
        assert_eq!(
            connection_label(UiLang::En, ConnectionType::Bluetooth),
            "Bluetooth"
        );

        let over = parse_hud_config("idle_opacity_pct=999\n");
        assert_eq!(over.idle_opacity_pct, HUD_MAX_IDLE_OPACITY_PCT);
        let under = parse_hud_config("idle_opacity_pct=-15\n");
        assert_eq!(under.idle_opacity_pct, HUD_MIN_IDLE_OPACITY_PCT);
    }
}
