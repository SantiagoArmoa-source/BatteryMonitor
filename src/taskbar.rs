use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use windows::core::w;
use windows::Win32::Foundation::{
    BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    GetMonitorInfoW, GetTextExtentPoint32W, MonitorFromWindow, SelectObject, SetBkMode,
    SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_MEDIUM, HBITMAP, HDC, HFONT,
    HGDIOBJ, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
    OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    REG_VALUE_TYPE,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowExW,
    FindWindowW, GetClassNameW, GetMessageW, GetWindowLongPtrW, GetWindowRect, IsIconic,
    IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow,
    GWL_EXSTYLE, GWLP_USERDATA, HWND_MESSAGE, HWND_TOPMOST, IDC_HAND, MSG, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_LBUTTONUP, WM_NCDESTROY, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use battery_monitor::icon::{sdf_round_box, sdf_segment};
use battery_monitor::model::{BatteryLevel, DeviceBattery, DeviceKind};

use crate::tray::post_to_main;
use crate::ui::WM_APP_TOGGLE_MAIN;

pub const CONTROLLER_CLASS_NAME: windows::core::PCWSTR = w!("BatteryMonitorOverlayController");
const OVERLAY_CLASS_NAME: windows::core::PCWSTR = w!("BatteryMonitorTaskbarOverlay");
const WM_APP_REFRESH: u32 = WM_APP + 1;
pub const WM_APP_SHOW_MAIN_FROM_IPC: u32 = WM_APP + 2;
const WM_APP_THEME_CHANGED: u32 = WM_APP + 3;

const TIMER_SYNC_ID: usize = 1;
const SYNC_INTERVAL_MS: u32 = 500;
const THEME_FALLBACK_TICKS: u32 = 120; // 60s fallback; WM_SETTINGCHANGE triggers immediate update
const MAX_OVERLAY_DEVICES: usize = 4;

struct OverlayShared {
    devices: Arc<[DeviceBattery]>,
    enabled: bool,
    version: u64,
}

struct ClickTarget {
    main_hwnd: isize,
}

struct OverlaySlot {
    overlay_hwnd: HWND,
    visible: bool,
    last_pos_size: Option<(i32, i32, i32, i32)>,
    cached_size_key: Option<(u64, u32)>,
    cached_size: (i32, i32),
    rendered_version: u64,
    rendered_dpi: u32,
    rendered_light_theme: Option<bool>,
    rendered_size: (i32, i32),
}

struct CachedFont {
    dpi_bits: u32,
    font: HFONT,
}

impl Drop for CachedFont {
    fn drop(&mut self) {
        if !self.font.0.is_null() {
            unsafe {
                let _ = DeleteObject(self.font);
            }
        }
    }
}

struct ControllerState {
    main_hwnd: isize,
    hinstance: HINSTANCE,
    shared: Arc<Mutex<OverlayShared>>,
    overlays: HashMap<isize, OverlaySlot>,
    cached_light_theme: bool,
    theme_tick_counter: u32,
    timer_active: bool,
    cached_devices: Arc<[DeviceBattery]>,
    cached_devices_version: u64,
    measure_hdc: HDC,
    cached_font: Option<CachedFont>,
    cached_target: Option<(i32, i32, DibSurface)>,
    cached_scratch: Option<(i32, i32, DibSurface)>,
    scratch_taskbars: Vec<(HWND, bool)>,
    scratch_ignored: Vec<isize>,
    scratch_candidates: Vec<TaskbarCandidate>,
}

impl Drop for ControllerState {
    fn drop(&mut self) {
        self.cached_font.take();
        if !self.measure_hdc.0.is_null() {
            unsafe {
                let _ = DeleteDC(self.measure_hdc);
            }
        }
    }
}

pub struct TaskbarOverlay {
    hwnd: Arc<AtomicIsize>,
    stop_requested: Arc<AtomicBool>,
    shared: Arc<Mutex<OverlayShared>>,
    thread_handle: Mutex<Option<JoinHandle<()>>>,
}

impl TaskbarOverlay {
    pub fn spawn(main_hwnd: isize, initial_enabled: bool) -> Self {
        let hwnd = Arc::new(AtomicIsize::new(0));
        let stop_requested = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(OverlayShared {
            devices: Arc::from([]),
            enabled: initial_enabled,
            version: 1,
        }));

        let hwnd_clone = Arc::clone(&hwnd);
        let stop_clone = Arc::clone(&stop_requested);
        let shared_clone = Arc::clone(&shared);

        let thread_handle = thread::spawn(move || {
            run_overlay_loop(main_hwnd, hwnd_clone, stop_clone, shared_clone);
        });

        Self {
            hwnd,
            stop_requested,
            shared,
            thread_handle: Mutex::new(Some(thread_handle)),
        }
    }

    pub fn update_devices(&self, devices: Arc<[DeviceBattery]>) {
        let changed = {
            let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if *guard.devices != *devices {
                guard.devices = devices;
                guard.version = guard.version.wrapping_add(1);
                true
            } else {
                false
            }
        };
        if changed {
            self.post_msg(WM_APP_REFRESH);
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        let changed = {
            let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if guard.enabled != enabled {
                guard.enabled = enabled;
                guard.version = guard.version.wrapping_add(1);
                true
            } else {
                false
            }
        };
        if changed {
            self.post_msg(WM_APP_REFRESH);
        }
    }

    pub fn notify_theme_changed(&self) {
        self.post_msg(WM_APP_THEME_CHANGED);
    }

    pub fn shutdown(&self) {
        self.stop_requested.store(true, Ordering::SeqCst);
        self.post_msg(WM_CLOSE);
        let handle = self
            .thread_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }

    fn post_msg(&self, msg: u32) {
        let raw = self.hwnd.load(Ordering::SeqCst);
        if raw != 0 {
            let hwnd = HWND(raw as *mut c_void);
            unsafe {
                let _ = PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl Drop for TaskbarOverlay {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_overlay_loop(
    main_hwnd: isize,
    hwnd_slot: Arc<AtomicIsize>,
    stop_requested: Arc<AtomicBool>,
    shared: Arc<Mutex<OverlayShared>>,
) {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let hinstance = HINSTANCE(module.0);

        let ctrl_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(controller_wnd_proc),
            hInstance: hinstance,
            lpszClassName: CONTROLLER_CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassExW(&ctrl_wc);

        let cursor = LoadCursorW(None, IDC_HAND).unwrap_or_default();
        let overlay_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            lpszClassName: OVERLAY_CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassExW(&overlay_wc);

        let Ok(ctrl_hwnd) = CreateWindowExW(
            Default::default(),
            CONTROLLER_CLASS_NAME,
            CONTROLLER_CLASS_NAME,
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            hinstance,
            None,
        ) else {
            return;
        };

        let ctrl_state = Box::new(ControllerState {
            main_hwnd,
            hinstance,
            shared,
            overlays: HashMap::new(),
            cached_light_theme: is_system_light_theme(),
            theme_tick_counter: 0,
            timer_active: false,
            cached_devices: Arc::from([]),
            cached_devices_version: 0,
            measure_hdc: CreateCompatibleDC(None),
            cached_font: None,
            cached_target: None,
            cached_scratch: None,
            scratch_taskbars: Vec::with_capacity(4),
            scratch_ignored: Vec::with_capacity(5),
            scratch_candidates: Vec::with_capacity(4),
        });
        SetWindowLongPtrW(ctrl_hwnd, GWLP_USERDATA, Box::into_raw(ctrl_state) as isize);

        hwnd_slot.store(ctrl_hwnd.0 as isize, Ordering::SeqCst);
        if stop_requested.load(Ordering::SeqCst) {
            hwnd_slot.store(0, Ordering::SeqCst);
            let _ = DestroyWindow(ctrl_hwnd);
            return;
        }

        let _ = PostMessageW(ctrl_hwnd, WM_APP_REFRESH, WPARAM(0), LPARAM(0));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        hwnd_slot.store(0, Ordering::SeqCst);
    }
}

unsafe extern "system" fn controller_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ControllerState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_APP_REFRESH => {
            let state = &mut *ptr;
            sync_all_taskbars(hwnd, state);
            LRESULT(0)
        }
        WM_APP_THEME_CHANGED => {
            let state = &mut *ptr;
            let light = is_system_light_theme();
            if light != state.cached_light_theme {
                state.cached_light_theme = light;
                state.theme_tick_counter = 0;
                sync_all_taskbars(hwnd, state);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            let state = &mut *ptr;
            state.theme_tick_counter = state.theme_tick_counter.wrapping_add(1);
            if state.theme_tick_counter >= THEME_FALLBACK_TICKS {
                state.theme_tick_counter = 0;
                state.cached_light_theme = is_system_light_theme();
            }
            sync_all_taskbars(hwnd, state);
            LRESULT(0)
        }
        WM_APP_SHOW_MAIN_FROM_IPC => {
            let state = &*ptr;
            post_to_main(state.main_hwnd, crate::ui::WM_APP_SHOW_MAIN);
            LRESULT(0)
        }
        WM_DESTROY => {
            let state = &mut *ptr;
            if state.timer_active {
                let _ = KillTimer(hwnd, TIMER_SYNC_ID);
                state.timer_active = false;
            }
            for (_, slot) in state.overlays.drain() {
                let _ = DestroyWindow(slot.overlay_hwnd);
            }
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

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ClickTarget;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_LBUTTONUP => {
            let target = &*ptr;
            post_to_main(target.main_hwnd, WM_APP_TOGGLE_MAIN);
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

unsafe fn create_overlay_window(hinstance: HINSTANCE, main_hwnd: isize) -> Option<HWND> {
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
        OVERLAY_CLASS_NAME,
        OVERLAY_CLASS_NAME,
        WS_POPUP,
        0,
        0,
        1,
        1,
        None,
        None,
        hinstance,
        None,
    )
    .ok()?;

    let target = Box::new(ClickTarget { main_hwnd });
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(target) as isize);
    Some(hwnd)
}

unsafe fn enumerate_taskbars_into(taskbars: &mut Vec<(HWND, bool)>) {
    taskbars.clear();

    if let Ok(primary) = FindWindowW(w!("Shell_TrayWnd"), None) {
        if !primary.0.is_null() {
            taskbars.push((primary, true));
        }
    }

    let mut prev = HWND::default();
    for _ in 0..16 {
        match FindWindowExW(None, prev, w!("Shell_SecondaryTrayWnd"), None) {
            Ok(sec) if !sec.0.is_null() && sec != prev => {
                taskbars.push((sec, false));
                prev = sec;
            }
            _ => break,
        }
    }
}

struct TaskbarCandidate {
    key: isize,
    taskbar_hwnd: HWND,
    overlay_hwnd: HWND,
    overlay_rect: RECT,
    mon_rect: RECT,
    overlay_in_work_area: bool,
    hmon_taskbar: HMONITOR,
    dpi: u32,
    scale: f32,
    seen_overlay: bool,
    seen_taskbar: bool,
    taskbar_above_overlay: bool,
    occluded: bool,
}

struct BatchOcclusionQuery<'a> {
    candidates: &'a mut [TaskbarCandidate],
    ignored_hwnds: &'a [isize],
}

unsafe fn sync_all_taskbars(ctrl_hwnd: HWND, state: &mut ControllerState) {
    let (enabled, version) = {
        let guard = state.shared.lock().unwrap_or_else(|e| e.into_inner());
        if guard.version != state.cached_devices_version {
            state.cached_devices = Arc::clone(&guard.devices);
            state.cached_devices_version = guard.version;
        }
        (guard.enabled, guard.version)
    };

    let should_run_timer = enabled && !state.cached_devices.is_empty();
    if should_run_timer && !state.timer_active {
        let _ = SetTimer(ctrl_hwnd, TIMER_SYNC_ID, SYNC_INTERVAL_MS, None);
        state.timer_active = true;
    } else if !should_run_timer && state.timer_active {
        let _ = KillTimer(ctrl_hwnd, TIMER_SYNC_ID);
        state.timer_active = false;
    }

    if !enabled || state.cached_devices.is_empty() {
        for slot in state.overlays.values_mut() {
            hide_slot(slot);
        }
        return;
    }

    enumerate_taskbars_into(&mut state.scratch_taskbars);

    // Remove overlays for disconnected monitors/taskbars without allocating a HashSet
    state.overlays.retain(|k, slot| {
        if state.scratch_taskbars.iter().any(|(h, _)| h.0 as isize == *k) {
            true
        } else {
            let _ = DestroyWindow(slot.overlay_hwnd);
            false
        }
    });

    let light_theme = state.cached_light_theme;
    let display_devices = &state.cached_devices[..state.cached_devices.len().min(MAX_OVERLAY_DEVICES)];

    for &(taskbar_hwnd, _) in &state.scratch_taskbars {
        let key = taskbar_hwnd.0 as isize;
        if !state.overlays.contains_key(&key) {
            let Some(overlay_hwnd) = create_overlay_window(state.hinstance, state.main_hwnd)
            else {
                continue;
            };
            state.overlays.insert(
                key,
                OverlaySlot {
                    overlay_hwnd,
                    visible: false,
                    last_pos_size: None,
                    cached_size_key: None,
                    cached_size: (0, 0),
                    rendered_version: 0,
                    rendered_dpi: 0,
                    rendered_light_theme: None,
                    rendered_size: (0, 0),
                },
            );
        }
    }

    state.scratch_ignored.clear();
    for slot in state.overlays.values() {
        state.scratch_ignored.push(slot.overlay_hwnd.0 as isize);
    }
    if state.main_hwnd != 0 {
        state.scratch_ignored.push(state.main_hwnd);
    }

    state.scratch_candidates.clear();
    for idx in 0..state.scratch_taskbars.len() {
        let (taskbar_hwnd, is_primary) = state.scratch_taskbars[idx];
        let key = taskbar_hwnd.0 as isize;
        let Some(slot) = state.overlays.get_mut(&key) else {
            continue;
        };

        let mut tray_rect = RECT::default();
        if GetWindowRect(taskbar_hwnd, &mut tray_rect).is_err() {
            hide_slot(slot);
            continue;
        }

        let hmon_taskbar = MonitorFromWindow(taskbar_hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon_taskbar.0.is_null() {
            hide_slot(slot);
            continue;
        }
        let mut mon_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon_taskbar, &mut mon_info).as_bool() {
            hide_slot(slot);
            continue;
        }

        let dpi = match GetDpiForWindow(taskbar_hwnd) {
            0 => 96,
            d => d,
        };
        let scale = (dpi as f32 / 96.0).max(1.0);

        if !is_taskbar_visibly_docked(taskbar_hwnd, &tray_rect, &mon_info.rcMonitor, scale) {
            hide_slot(slot);
            continue;
        }

        let size_key = (version, dpi);
        let (raw_w, raw_h) = if slot.cached_size_key == Some(size_key) {
            slot.cached_size
        } else {
            let font = ensure_cached_font(&mut state.cached_font, scale);
            let measured = measure_overlay_size(state.measure_hdc, font, display_devices, scale);
            slot.cached_size_key = Some(size_key);
            slot.cached_size = measured;
            measured
        };
        let width = raw_w.max(1);
        let height = raw_h.max(1);

        let x = compute_taskbar_x(taskbar_hwnd, is_primary, &tray_rect, width, scale);
        let tray_h = (tray_rect.bottom - tray_rect.top).max(height);
        let y = tray_rect.top + (tray_h - height) / 2;

        let overlay_rect = RECT {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        };

        state.scratch_candidates.push(TaskbarCandidate {
            key,
            taskbar_hwnd,
            overlay_hwnd: slot.overlay_hwnd,
            overlay_rect,
            mon_rect: mon_info.rcMonitor,
            overlay_in_work_area: rects_intersect(&mon_info.rcWork, &overlay_rect),
            hmon_taskbar,
            dpi,
            scale,
            seen_overlay: false,
            seen_taskbar: false,
            taskbar_above_overlay: false,
            occluded: false,
        });
    }

    if state.scratch_candidates.is_empty() {
        return;
    }

    evaluate_occlusion_batch(&mut state.scratch_candidates, &state.scratch_ignored);

    for cand_idx in 0..state.scratch_candidates.len() {
        let cand_key = state.scratch_candidates[cand_idx].key;
        let cand_occluded = state.scratch_candidates[cand_idx].occluded;
        let cand_rect = state.scratch_candidates[cand_idx].overlay_rect;
        let cand_dpi = state.scratch_candidates[cand_idx].dpi;
        let cand_scale = state.scratch_candidates[cand_idx].scale;
        let cand_above = state.scratch_candidates[cand_idx].taskbar_above_overlay;

        let Some(slot) = state.overlays.get_mut(&cand_key) else {
            continue;
        };

        if cand_occluded {
            hide_slot(slot);
            continue;
        }

        let x = cand_rect.left;
        let y = cand_rect.top;
        let width = cand_rect.right - cand_rect.left;
        let height = cand_rect.bottom - cand_rect.top;

        let needs_redraw = slot.rendered_version != version
            || slot.rendered_dpi != cand_dpi
            || slot.rendered_light_theme != Some(light_theme)
            || slot.rendered_size != (width, height);

        let pos_size = (x, y, width, height);
        let pos_changed = slot.last_pos_size != Some(pos_size);

        if needs_redraw {
            let font = ensure_cached_font(&mut state.cached_font, cand_scale);
            render_layered_bitmap(
                slot.overlay_hwnd,
                display_devices,
                x,
                y,
                width,
                height,
                cand_scale,
                light_theme,
                font,
                &mut state.cached_target,
                &mut state.cached_scratch,
            );
            slot.rendered_version = version;
            slot.rendered_dpi = cand_dpi;
            slot.rendered_light_theme = Some(light_theme);
            slot.rendered_size = (width, height);
        }

        let actually_visible = slot.visible && IsWindowVisible(slot.overlay_hwnd).as_bool();
        if !actually_visible || pos_changed || cand_above {
            let flags = if actually_visible && !pos_changed {
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE
            } else {
                SWP_NOACTIVATE | SWP_SHOWWINDOW
            };
            let _ = SetWindowPos(
                slot.overlay_hwnd,
                HWND_TOPMOST,
                x,
                y,
                width,
                height,
                flags,
            );
            slot.visible = true;
            slot.last_pos_size = Some(pos_size);
        } else if needs_redraw {
            slot.last_pos_size = Some(pos_size);
        }
    }
}

unsafe fn compute_taskbar_x(
    taskbar_hwnd: HWND,
    is_primary: bool,
    tray_rect: &RECT,
    width: i32,
    scale: f32,
) -> i32 {
    if is_primary {
        let mut notify_rect = RECT::default();
        let has_notify = FindWindowExW(taskbar_hwnd, None, w!("TrayNotifyWnd"), None)
            .ok()
            .filter(|h| !h.0.is_null())
            .and_then(|h| GetWindowRect(h, &mut notify_rect).ok())
            .is_some()
            && notify_rect.left > tray_rect.left
            && notify_rect.left < tray_rect.right;

        let gap = (6.0 * scale).round() as i32;
        if has_notify {
            (notify_rect.left - width - gap).max(tray_rect.left + 4)
        } else {
            (tray_rect.right - width - (160.0 * scale).round() as i32).max(tray_rect.left + 4)
        }
    } else {
        let clock_rect = [w!("ClockButton"), w!("TrayClockWClass")]
            .into_iter()
            .find_map(|cls| {
                let h = FindWindowExW(taskbar_hwnd, None, cls, None).ok()?;
                if h.0.is_null() {
                    return None;
                }
                let mut r = RECT::default();
                GetWindowRect(h, &mut r).ok()?;
                if r.left > tray_rect.left && r.left < tray_rect.right {
                    Some(r)
                } else {
                    None
                }
            });

        if let Some(cr) = clock_rect {
            let gap = (8.0 * scale).round() as i32;
            (cr.left - width - gap).max(tray_rect.left + 4)
        } else {
            // Windows 11 secondary taskbar renders its XAML clock at the right edge (~80-92px wide)
            (tray_rect.right - width - (96.0 * scale).round() as i32).max(tray_rect.left + 4)
        }
    }
}

unsafe fn hide_slot(slot: &mut OverlaySlot) {
    if slot.visible || IsWindowVisible(slot.overlay_hwnd).as_bool() {
        let _ = ShowWindow(slot.overlay_hwnd, SW_HIDE);
    }
    slot.visible = false;
    slot.last_pos_size = None;
}

unsafe fn is_taskbar_visibly_docked(
    taskbar_hwnd: HWND,
    tray_rect: &RECT,
    mon_rect: &RECT,
    scale: f32,
) -> bool {
    if !IsWindowVisible(taskbar_hwnd).as_bool() || is_window_cloaked(taskbar_hwnd) {
        return false;
    }
    let (iw, ih) = rect_intersection_size(tray_rect, mon_rect);
    let min_h = (24.0 * scale).round() as i32;
    iw >= 100 && ih >= min_h
}

unsafe fn evaluate_occlusion_batch(
    candidates: &mut [TaskbarCandidate],
    ignored_hwnds: &[isize],
) {
    let mut query = BatchOcclusionQuery {
        candidates,
        ignored_hwnds,
    };
    let _ = EnumWindows(
        Some(occlusion_enum_proc),
        LPARAM(&mut query as *mut BatchOcclusionQuery<'_> as isize),
    );
}

fn is_ignored_shell_class_utf16(cls: &[u16]) -> bool {
    const PROGMAN: &[u16] = &[b'P' as u16, b'r' as u16, b'o' as u16, b'g' as u16, b'm' as u16, b'a' as u16, b'n' as u16];
    const WORKERW: &[u16] = &[b'W' as u16, b'o' as u16, b'r' as u16, b'k' as u16, b'e' as u16, b'r' as u16, b'W' as u16];
    const SHELL_TRAY: &[u16] = &[
        b'S' as u16, b'h' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'_' as u16,
        b'T' as u16, b'r' as u16, b'a' as u16, b'y' as u16, b'W' as u16, b'n' as u16, b'd' as u16,
    ];
    const SHELL_SEC_TRAY: &[u16] = &[
        b'S' as u16, b'h' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'_' as u16,
        b'S' as u16, b'e' as u16, b'c' as u16, b'o' as u16, b'n' as u16, b'd' as u16, b'a' as u16,
        b'r' as u16, b'y' as u16, b'T' as u16, b'r' as u16, b'a' as u16, b'y' as u16,
        b'W' as u16, b'n' as u16, b'd' as u16,
    ];
    const INPUT_SWITCH: &[u16] = &[
        b'S' as u16, b'h' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'_' as u16,
        b'I' as u16, b'n' as u16, b'p' as u16, b'u' as u16, b't' as u16, b'S' as u16, b'w' as u16,
        b'i' as u16, b't' as u16, b'c' as u16, b'h' as u16, b'T' as u16, b'o' as u16, b'p' as u16,
        b'L' as u16, b'e' as u16, b'v' as u16, b'e' as u16, b'l' as u16, b'W' as u16, b'i' as u16,
        b'n' as u16, b'd' as u16, b'o' as u16, b'w' as u16,
    ];

    cls == PROGMAN
        || cls == WORKERW
        || cls == SHELL_TRAY
        || cls == SHELL_SEC_TRAY
        || cls == INPUT_SWITCH
}

unsafe extern "system" fn occlusion_enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let query = &mut *(lparam.0 as *mut BatchOcclusionQuery<'_>);

    for cand in query.candidates.iter_mut() {
        if hwnd == cand.overlay_hwnd {
            cand.seen_overlay = true;
        }
        if hwnd == cand.taskbar_hwnd {
            cand.seen_taskbar = true;
            if !cand.seen_overlay {
                cand.taskbar_above_overlay = true;
            }
        }
    }

    if query
        .candidates
        .iter()
        .all(|c| c.occluded || (c.seen_taskbar && !c.overlay_in_work_area))
    {
        return BOOL(0);
    }

    if query.ignored_hwnds.contains(&(hwnd.0 as isize)) {
        return BOOL(1);
    }

    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || is_window_cloaked(hwnd) {
        return BOOL(1);
    }

    // Ignore click-through transparent overlays (Discord, Steam, NVIDIA/RTSS, color filters).
    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if (ex_style & WS_EX_TRANSPARENT.0) != 0 && (ex_style & WS_EX_LAYERED.0) != 0 {
        return BOOL(1);
    }

    let mut cls = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut cls);
    if len > 0 && is_ignored_shell_class_utf16(&cls[..len as usize]) {
        return BOOL(1);
    }

    let Some(w_rect) = get_visible_window_rect(hwnd) else {
        return BOOL(1);
    };
    if w_rect.right <= w_rect.left || w_rect.bottom <= w_rect.top {
        return BOOL(1);
    }

    let hmon_w = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);

    for cand in query.candidates.iter_mut() {
        if cand.occluded {
            continue;
        }

        // 1. Any real window above the taskbar in Z-order overlapping our overlay
        if !cand.seen_taskbar && rects_intersect(&w_rect, &cand.overlay_rect) {
            cand.occluded = true;
            continue;
        }

        // 2. Fullscreen window above the taskbar on this monitor (games, video players, F11)
        if !cand.seen_taskbar
            && !hmon_w.0.is_null()
            && hmon_w == cand.hmon_taskbar
            && w_rect.left <= cand.mon_rect.left
            && w_rect.top <= cand.mon_rect.top
            && w_rect.right >= cand.mon_rect.right
            && w_rect.bottom >= cand.mon_rect.bottom
        {
            cand.occluded = true;
            continue;
        }

        // 3. If overlay sits inside the monitor's work area (e.g. auto-hide taskbar),
        // hide when any window overlaps it.
        if cand.overlay_in_work_area && rects_intersect(&w_rect, &cand.overlay_rect) {
            cand.occluded = true;
        }
    }

    if query.candidates.iter().all(|c| c.occluded) {
        BOOL(0)
    } else {
        BOOL(1)
    }
}

unsafe fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let res = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut c_void,
        std::mem::size_of::<u32>() as u32,
    );
    res.is_ok() && cloaked != 0
}

unsafe fn get_visible_window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut rect as *mut RECT as *mut c_void,
        std::mem::size_of::<RECT>() as u32,
    )
    .is_ok()
    {
        return Some(rect);
    }
    GetWindowRect(hwnd, &mut rect).ok().map(|_| rect)
}

fn rect_intersection_size(a: &RECT, b: &RECT) -> (i32, i32) {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0);
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0);
    (w, h)
}

fn rects_intersect(a: &RECT, b: &RECT) -> bool {
    let (w, h) = rect_intersection_size(a, b);
    w > 0 && h > 0
}

pub(crate) fn is_system_light_theme() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        let subkey = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, 0, KEY_QUERY_VALUE, &mut hkey).is_err() {
            return false;
        }
        let query_dword = |name: windows::core::PCWSTR| -> Option<u32> {
            let mut val: u32 = 0;
            let mut size = std::mem::size_of::<u32>() as u32;
            let mut reg_type = REG_VALUE_TYPE::default();
            let res = RegQueryValueExW(
                hkey,
                name,
                None,
                Some(&mut reg_type),
                Some(&mut val as *mut u32 as *mut u8),
                Some(&mut size),
            );
            res.is_ok().then_some(val)
        };
        let val = query_dword(w!("SystemUsesLightTheme"))
            .or_else(|| query_dword(w!("AppsUseLightTheme")));
        let _ = RegCloseKey(hkey);
        val == Some(1)
    }
}

pub(crate) struct DibSurface {
    pub(crate) hdc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    pub(crate) width: i32,
    pub(crate) height: i32,
    byte_len: usize,
}

impl DibSurface {
    pub(crate) unsafe fn new(width: i32, height: i32) -> Option<Self> {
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
        let Ok(bitmap) = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) else {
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

    pub(crate) unsafe fn slice_mut(&mut self) -> &mut [u8] {
        std::slice::from_raw_parts_mut(self.bits, self.byte_len)
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_bitmap);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.hdc);
        }
    }
}

unsafe fn ensure_cached_font(slot: &mut Option<CachedFont>, scale: f32) -> HFONT {
    let bits = scale.to_bits();
    if let Some(cf) = slot {
        if cf.dpi_bits == bits && !cf.font.0.is_null() {
            return cf.font;
        }
    }
    let font = create_ui_font(scale);
    *slot = Some(CachedFont {
        dpi_bits: bits,
        font,
    });
    font
}

unsafe fn ensure_cached_dib(
    slot: &mut Option<(i32, i32, DibSurface)>,
    width: i32,
    height: i32,
) -> Option<&mut DibSurface> {
    let matches = matches!(slot, Some((w, h, _)) if *w == width && *h == height);
    if !matches {
        *slot = DibSurface::new(width, height).map(|d| (width, height, d));
    }
    slot.as_mut().map(|(_, _, d)| d)
}

unsafe fn create_ui_font(scale: f32) -> HFONT {
    let clamped_scale = scale.clamp(1.0, 8.0);
    let font_height = -(12.0 * clamped_scale).round() as i32;
    CreateFontW(
        font_height,
        0,
        0,
        0,
        FW_MEDIUM.0 as i32,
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

pub(crate) fn with_utf16_stack<R>(text: &str, f: impl FnOnce(&mut [u16]) -> R) -> R {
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

unsafe fn measure_text_width(hdc: HDC, text: &str) -> i32 {
    if hdc.0.is_null() {
        return (text.chars().count() as i32) * 8;
    }
    with_utf16_stack(text, |wide| {
        let mut size = SIZE::default();
        if GetTextExtentPoint32W(hdc, wide, &mut size).as_bool() {
            size.cx
        } else {
            (text.chars().count() as i32) * 8
        }
    })
}

unsafe fn measure_overlay_size(
    hdc: HDC,
    font: HFONT,
    devices: &[DeviceBattery],
    scale: f32,
) -> (i32, i32) {
    let icon_size = (18.0 * scale).round() as i32;
    let icon_gap = (4.0 * scale).round() as i32;
    let item_gap = (14.0 * scale).round() as i32;
    let pad_x = (8.0 * scale).round() as i32;
    let height = (32.0 * scale).round() as i32;

    let old_font = if !hdc.0.is_null() && !font.0.is_null() {
        Some(SelectObject(hdc, font))
    } else {
        None
    };

    let mut total_w = pad_x * 2;
    let mut stack_buf = [0u8; 8];
    for (idx, dev) in devices.iter().enumerate() {
        if idx > 0 {
            total_w += item_gap;
        }
        let label = format_level_into(dev.level, &mut stack_buf);
        let text_w = measure_text_width(hdc, label);
        total_w += icon_size + icon_gap + text_w;
    }

    if let Some(old) = old_font {
        SelectObject(hdc, old);
    }

    (total_w, height)
}

#[allow(clippy::too_many_arguments)]
unsafe fn render_layered_bitmap(
    hwnd: HWND,
    devices: &[DeviceBattery],
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    scale: f32,
    light_theme: bool,
    font: HFONT,
    cached_target: &mut Option<(i32, i32, DibSurface)>,
    cached_scratch: &mut Option<(i32, i32, DibSurface)>,
) {
    let Some(target) = ensure_cached_dib(cached_target, width, height) else {
        return;
    };

    // Alpha = 1 (nearly invisible) allows the layered window to receive WM_LBUTTONUP
    // clicks anywhere within its rectangular hit area instead of passing clicks through.
    for px in target.slice_mut().as_chunks_mut::<4>().0 {
        *px = [0, 0, 0, 1];
    }

    let scratch_w = ((96.0 * scale).round() as i32).max(64);
    let mut text_scratch = ensure_cached_dib(cached_scratch, scratch_w, height);

    let icon_size = (18.0 * scale).round() as i32;
    let icon_gap = (4.0 * scale).round() as i32;
    let item_gap = (14.0 * scale).round() as i32;
    let pad_x = (8.0 * scale).round() as i32;

    let base_fg: [u8; 3] = if light_theme {
        [0x14, 0x14, 0x14]
    } else {
        [0xFF, 0xFF, 0xFF]
    };

    let mut cursor_x = pad_x;
    let mut stack_buf = [0u8; 8];
    for dev in devices {
        let fg = item_color(dev, base_fg);
        let icon_y = (height - icon_size) / 2;

        draw_device_icon(
            target.slice_mut(),
            width,
            height,
            cursor_x,
            icon_y,
            icon_size,
            scale,
            dev.kind,
            fg,
        );
        cursor_x += icon_size + icon_gap;

        let label = format_level_into(dev.level, &mut stack_buf);
        let text_w = if let Some(ref mut scratch) = text_scratch {
            draw_text_antialiased(
                target.slice_mut(),
                width,
                height,
                cursor_x,
                height,
                scratch,
                scratch_w,
                font,
                label,
                fg,
            )
        } else {
            0
        };
        cursor_x += text_w + item_gap;
    }

    let pt_dst = POINT { x, y };
    let size = SIZE {
        cx: width,
        cy: height,
    };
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
        target.hdc,
        Some(&pt_src),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_text_antialiased(
    dst_bgra: &mut [u8],
    dst_w: i32,
    dst_h: i32,
    x: i32,
    box_h: i32,
    scratch: &mut DibSurface,
    scratch_w: i32,
    font: HFONT,
    text: &str,
    fg_rgb: [u8; 3],
) -> i32 {
    let scratch_hdc = scratch.hdc;
    let scratch_buf = scratch.slice_mut();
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

    scratch_buf.fill(0);

    let old_font = SelectObject(scratch_hdc, font);
    let text_w = measure_text_width(scratch_hdc, text).clamp(0, scratch_w);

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

    let max_y = dst_h.min(box_h);
    let start_px = (-x).max(0);
    let end_px = text_w.min(dst_w - x);

    if start_px < end_px {
        for py in 0..max_y {
            for px in start_px..end_px {
                let s_idx = ((py * scratch_w + px) * 4) as usize;
                let Some(&lum) = scratch_buf.get(s_idx + 2) else {
                    continue;
                };
                if lum == 0 {
                    continue;
                }
                let alpha = calibrate_stroke_alpha(lum as f32 / 255.0);
                let d_idx = ((py * dst_w + (x + px)) * 4) as usize;
                blend_premul(dst_bgra, d_idx, fg_rgb, alpha);
            }
        }
    }

    text_w
}

fn format_level_into(level: Option<BatteryLevel>, buf: &mut [u8; 8]) -> &str {
    let mut w = BufWriter { buf, pos: 0 };
    match level {
        Some(pct) => {
            let _ = write!(w, "{}%", pct.get());
        }
        None => {
            let _ = w.write_str("--%");
        }
    }
    let len = w.pos;
    std::str::from_utf8(&buf[..len]).unwrap_or("--%")
}

struct BufWriter<'a> {
    buf: &'a mut [u8; 8],
    pos: usize,
}

impl std::fmt::Write for BufWriter<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let bytes = s.as_bytes();
        let avail = self.buf.len().saturating_sub(self.pos);
        let n = bytes.len().min(avail);
        self.buf[self.pos..self.pos + n].copy_from_slice(&bytes[..n]);
        self.pos += n;
        Ok(())
    }
}

fn item_color(dev: &DeviceBattery, base_fg: [u8; 3]) -> [u8; 3] {
    if dev.charging {
        [96, 165, 250]
    } else if matches!(dev.level, Some(v) if v.get() <= 20) {
        [248, 113, 113]
    } else {
        base_fg
    }
}

#[inline]
fn blend_premul(buf: &mut [u8], idx: usize, rgb: [u8; 3], alpha: u8) {
    if idx + 3 >= buf.len() || alpha == 0 {
        return;
    }
    let a = alpha as u32;
    let src_b = ((rgb[2] as u32 * a + 127) / 255) as u8;
    let src_g = ((rgb[1] as u32 * a + 127) / 255) as u8;
    let src_r = ((rgb[0] as u32 * a + 127) / 255) as u8;

    let dst_b = buf[idx] as u32;
    let dst_g = buf[idx + 1] as u32;
    let dst_r = buf[idx + 2] as u32;
    let dst_a = buf[idx + 3] as u32;

    if dst_b == 0 && dst_g == 0 && dst_r == 0 && dst_a <= 1 {
        buf[idx] = src_b;
        buf[idx + 1] = src_g;
        buf[idx + 2] = src_r;
        buf[idx + 3] = alpha;
        return;
    }

    let inv = 255 - a;
    buf[idx] = (src_b as u32 + (dst_b * inv + 127) / 255).min(255) as u8;
    buf[idx + 1] = (src_g as u32 + (dst_g * inv + 127) / 255).min(255) as u8;
    buf[idx + 2] = (src_r as u32 + (dst_r * inv + 127) / 255).min(255) as u8;
    buf[idx + 3] = (a + (dst_a * inv + 127) / 255).min(255) as u8;
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_device_icon(
    buf: &mut [u8],
    buf_w: i32,
    buf_h: i32,
    ox: i32,
    oy: i32,
    size: i32,
    scale: f32,
    kind: DeviceKind,
    rgb: [u8; 3],
) {
    draw_device_icon_styled(buf, buf_w, buf_h, ox, oy, size, scale, kind, rgb, 1.5, 100);
}

#[inline]
fn calibrate_stroke_alpha(cov: f32) -> u8 {
    if cov <= 0.0 {
        return 0;
    }
    ((cov / 0.80).clamp(0.0, 1.0) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_device_icon_styled(
    buf: &mut [u8],
    buf_w: i32,
    buf_h: i32,
    ox: i32,
    oy: i32,
    size: i32,
    scale: f32,
    kind: DeviceKind,
    rgb: [u8; 3],
    stroke_px: f32,
    opacity_pct: u8,
) {
    if size <= 0 || buf_w <= 0 || buf_h <= 0 || opacity_pct == 0 {
        return;
    }
    let size_f = size as f32;
    let half_stroke = (0.5 * stroke_px * scale) / size_f;
    let aa = 0.50 / size_f;
    let opacity = opacity_pct.min(100) as u32;

    for py in 0..size {
        let dy = oy + py;
        if dy < 0 || dy >= buf_h {
            continue;
        }
        for px in 0..size {
            let dx = ox + px;
            if dx < 0 || dx >= buf_w {
                continue;
            }

            let mut cov = 0.0f32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let u = (px as f32 + (sx as f32 + 0.5) * 0.25) / size_f;
                    let v = (py as f32 + (sy as f32 + 0.5) * 0.25) / size_f;
                    let d = icon_sdf(kind, u, v);
                    let alpha = ((half_stroke + aa - d) / (2.0 * aa)).clamp(0.0, 1.0);
                    cov += alpha;
                }
            }
            let raw_alpha = calibrate_stroke_alpha(cov / 16.0);
            let eff_alpha = if opacity == 100 {
                raw_alpha
            } else {
                ((raw_alpha as u32 * opacity + 50) / 100) as u8
            };
            if eff_alpha > 0 {
                let idx = ((dy * buf_w + dx) * 4) as usize;
                blend_premul(buf, idx, rgb, eff_alpha);
            }
        }
    }
}

fn icon_sdf(kind: DeviceKind, u: f32, v: f32) -> f32 {
    match kind {
        DeviceKind::Headphones => {
            let arc_cy = 0.50;
            let dx = u - 0.5;
            let dy = v - arc_cy;
            let d_arc = if v <= arc_cy + 0.04 {
                ((dx * dx + dy * dy).sqrt() - 0.34).abs()
            } else {
                1.0
            };

            let d_left = sdf_round_box(u - 0.21, v - 0.66, 0.075, 0.145, 0.055).abs();
            let d_right = sdf_round_box(u - 0.79, v - 0.66, 0.075, 0.145, 0.055).abs();

            d_arc.min(d_left).min(d_right)
        }
        DeviceKind::Mouse => {
            let d_body = sdf_round_box(u - 0.5, v - 0.5, 0.24, 0.37, 0.22).abs();
            let d_wheel = sdf_segment(u, v, 0.5, 0.23, 0.5, 0.39);
            d_body.min(d_wheel)
        }
        DeviceKind::Gamepad => {
            let d_body = sdf_round_box(u - 0.5, v - 0.52, 0.36, 0.22, 0.14).abs();
            let d_dpad_h = sdf_segment(u, v, 0.27, 0.52, 0.39, 0.52);
            let d_dpad_v = sdf_segment(u, v, 0.33, 0.46, 0.33, 0.58);
            let d_btn1 = ((u - 0.68) * (u - 0.68) + (v - 0.48) * (v - 0.48)).sqrt() - 0.025;
            let d_btn2 = ((u - 0.62) * (u - 0.62) + (v - 0.56) * (v - 0.56)).sqrt() - 0.025;
            d_body.min(d_dpad_h).min(d_dpad_v).min(d_btn1).min(d_btn2)
        }
        DeviceKind::Keyboard => {
            let d_body = sdf_round_box(u - 0.5, v - 0.52, 0.39, 0.22, 0.06).abs();
            let d_row1 = sdf_segment(u, v, 0.24, 0.45, 0.76, 0.45);
            let d_space = sdf_segment(u, v, 0.34, 0.61, 0.66, 0.61);
            d_body.min(d_row1).min(d_space)
        }
        DeviceKind::Other => {
            let d_body = sdf_round_box(u - 0.47, v - 0.5, 0.33, 0.20, 0.06).abs();
            let d_cap = sdf_segment(u, v, 0.85, 0.42, 0.85, 0.58);
            d_body.min(d_cap)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_intersection_checks_overlap() {
        let a = RECT {
            left: 100,
            top: 1000,
            right: 260,
            bottom: 1032,
        };
        let b = RECT {
            left: 200,
            top: 1010,
            right: 300,
            bottom: 1080,
        };
        assert!(rects_intersect(&a, &b));
        assert_eq!(rect_intersection_size(&a, &b), (60, 22));

        let disjoint = RECT {
            left: 260,
            top: 1000,
            right: 400,
            bottom: 1032,
        };
        assert!(!rects_intersect(&a, &disjoint));
        assert_eq!(rect_intersection_size(&a, &disjoint), (0, 32));
    }

    #[test]
    fn utf16_shell_class_matcher_matches_exact_names() {
        let workerw: Vec<u16> = "WorkerW".encode_utf16().collect();
        let tray: Vec<u16> = "Shell_TrayWnd".encode_utf16().collect();
        let notepad: Vec<u16> = "Notepad".encode_utf16().collect();

        assert!(is_ignored_shell_class_utf16(&workerw));
        assert!(is_ignored_shell_class_utf16(&tray));
        assert!(!is_ignored_shell_class_utf16(&notepad));
    }

    #[test]
    fn dib_surface_rejects_non_positive_dimensions() {
        unsafe {
            assert!(DibSurface::new(0, 32).is_none());
            assert!(DibSurface::new(100, -5).is_none());
        }
    }

    #[test]
    fn blend_premul_composites_correctly() {
        let mut px = [0u8, 0, 0, 1];
        blend_premul(&mut px, 0, [200, 100, 50], 255);
        assert_eq!(px, [50, 100, 200, 255]);
    }

    #[test]
    fn glyph_stroke_core_reaches_pure_alpha_255_and_dims_when_idle() {
        assert_eq!(calibrate_stroke_alpha(0.0), 0);
        assert!(calibrate_stroke_alpha(0.40) > 0 && calibrate_stroke_alpha(0.40) < 255);
        assert_eq!(calibrate_stroke_alpha(0.80), 255);
        assert_eq!(calibrate_stroke_alpha(1.0), 255);

        let size = 14i32;
        let mut active_buf = vec![0u8; (size * size * 4) as usize];
        draw_device_icon_styled(
            &mut active_buf,
            size,
            size,
            0,
            0,
            size,
            1.0,
            DeviceKind::Mouse,
            [0xFF, 0xFF, 0xFF],
            1.4,
            100,
        );
        let pure_white_pixels = active_buf
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| **px == [0xFF, 0xFF, 0xFF, 255])
            .count();
        let edge_aa_pixels = active_buf
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 0 && px[3] < 255)
            .count();
        assert!(pure_white_pixels > 0, "stroke core must hit pure #FFFFFF alpha=255");
        assert!(edge_aa_pixels > 0, "subpixel edges must stay anti-aliased");

        let mut idle_buf = vec![0u8; (size * size * 4) as usize];
        draw_device_icon_styled(
            &mut idle_buf,
            size,
            size,
            0,
            0,
            size,
            1.0,
            DeviceKind::Mouse,
            [0xFF, 0xFF, 0xFF],
            1.4,
            55,
        );
        let max_idle_alpha = idle_buf
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| px[3])
            .max()
            .unwrap_or(0);
        assert_eq!(max_idle_alpha, 140);
    }
}
