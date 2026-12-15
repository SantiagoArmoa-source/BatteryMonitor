use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use tray_icon::menu::{
    CheckMenuItem, ContextMenu, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CheckMenuRadioItem, GetCursorPos, GetWindowRect, IsWindowVisible, PostMessageW,
    SetForegroundWindow, SetWindowPos, ShowWindow, SystemParametersInfoW, HMENU, HWND_TOPMOST,
    MF_BYPOSITION, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOSIZE, SW_HIDE, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

use battery_monitor::icon::render_tray_icon_rgba;

use crate::autostart;
use crate::config::{self, AppConfig};
use crate::taskbar::{is_system_light_theme, TaskbarOverlay};
use crate::ui::{
    ui_strings, PollCommand, UiLang, WM_APP_QUIT, WM_APP_REDOCK_HUD, WM_APP_SET_LANG_EN,
    WM_APP_SET_LANG_ES, WM_APP_STATE_CHANGED, WM_APP_SYNC_MENU, WM_APP_TOGGLE_HUD,
    WM_APP_TOGGLE_MAIN,
};

pub struct TrayHandle {
    tray_icon: TrayIcon,
    toggle_item: MenuItem,
    refresh_item: MenuItem,
    hud_item: CheckMenuItem,
    redock_hud_item: MenuItem,
    overlay_item: CheckMenuItem,
    autostart_item: CheckMenuItem,
    language_submenu: Submenu,
    quit_item: MenuItem,
    last_light_theme: Option<bool>,
}

impl TrayHandle {
    pub fn set_tooltip(&self, text: &str) {
        let _ = self.tray_icon.set_tooltip(Some(text));
    }

    pub fn set_hud_checked(&self, checked: bool) {
        self.hud_item.set_checked(checked);
    }

    pub fn set_overlay_checked(&self, checked: bool) {
        self.overlay_item.set_checked(checked);
    }

    pub fn set_autostart_checked(&self, checked: bool) {
        self.autostart_item.set_checked(checked);
    }

    pub fn set_language(&self, lang: UiLang) {
        let s = ui_strings(lang);
        self.toggle_item.set_text(s.tray_toggle);
        self.refresh_item.set_text(s.tray_poll_now);
        self.hud_item.set_text(s.tray_show_hud);
        self.redock_hud_item.set_text(s.tray_redock_hud);
        self.overlay_item.set_text(s.tray_show_overlay);
        self.autostart_item.set_text(s.tray_autostart);
        self.language_submenu.set_text(s.language_menu);
        mark_tray_lang_radio(&self.language_submenu, lang);
        self.quit_item.set_text(s.tray_quit);
    }

    pub fn refresh_theme_icon(&mut self) {
        let light = is_system_light_theme();
        if self.last_light_theme == Some(light) {
            return;
        }
        if let Ok(icon) = create_battery_icon(light) {
            let _ = self.tray_icon.set_icon(Some(icon));
            self.last_light_theme = Some(light);
        }
    }
}

pub fn clear_tray_handlers() {
    TrayIconEvent::set_event_handler::<fn(TrayIconEvent)>(None);
    MenuEvent::set_event_handler::<fn(MenuEvent)>(None);
}

pub fn post_to_main(hwnd_raw: isize, msg: u32) {
    if hwnd_raw != 0 {
        let hwnd = HWND(hwnd_raw as *mut c_void);
        unsafe {
            let _ = PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn init_tray(
    hwnd_raw: isize,
    cmd_tx: Sender<PollCommand>,
    overlay: Arc<TaskbarOverlay>,
    app_config: Arc<Mutex<AppConfig>>,
    autostart_flag: Arc<AtomicBool>,
    autostart_error: Arc<Mutex<Option<String>>>,
    initial_hud_enabled: bool,
    initial_lang: UiLang,
) -> Result<TrayHandle, Box<dyn std::error::Error>> {
    let initial_overlay = app_config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .show_taskbar_overlay;
    let initial_autostart = autostart_flag.load(Ordering::SeqCst);
    let s = ui_strings(initial_lang);

    let menu = Menu::new();
    let toggle_item = MenuItem::new(s.tray_toggle, true, None);
    let refresh_item = MenuItem::new(s.tray_poll_now, true, None);
    let sep1 = PredefinedMenuItem::separator();
    let hud_item = CheckMenuItem::new(s.tray_show_hud, true, initial_hud_enabled, None);
    let redock_hud_item = MenuItem::new(s.tray_redock_hud, true, None);
    let overlay_item = CheckMenuItem::new(s.tray_show_overlay, true, initial_overlay, None);
    let autostart_item = CheckMenuItem::new(s.tray_autostart, true, initial_autostart, None);
    let sep2 = PredefinedMenuItem::separator();
    let language_submenu = Submenu::new(s.language_menu, true);
    let lang_en_item = MenuItem::new(s.lang_en, true, None);
    let lang_es_item = MenuItem::new(s.lang_es, true, None);
    language_submenu.append(&lang_en_item)?;
    language_submenu.append(&lang_es_item)?;
    mark_tray_lang_radio(&language_submenu, initial_lang);
    let sep3 = PredefinedMenuItem::separator();
    let quit_item = MenuItem::new(s.tray_quit, true, None);

    menu.append(&toggle_item)?;
    menu.append(&refresh_item)?;
    menu.append(&sep1)?;
    menu.append(&hud_item)?;
    menu.append(&redock_hud_item)?;
    menu.append(&overlay_item)?;
    menu.append(&autostart_item)?;
    menu.append(&sep2)?;
    menu.append(&language_submenu)?;
    menu.append(&sep3)?;
    menu.append(&quit_item)?;

    let toggle_id = toggle_item.id().clone();
    let refresh_id = refresh_item.id().clone();
    let hud_id = hud_item.id().clone();
    let redock_hud_id = redock_hud_item.id().clone();
    let overlay_id = overlay_item.id().clone();
    let autostart_id = autostart_item.id().clone();
    let lang_en_id = lang_en_item.id().clone();
    let lang_es_id = lang_es_item.id().clone();
    let quit_id = quit_item.id().clone();

    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            post_to_main(hwnd_raw, WM_APP_TOGGLE_MAIN);
        }
    }));

    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if event.id == toggle_id {
            post_to_main(hwnd_raw, WM_APP_TOGGLE_MAIN);
        } else if event.id == refresh_id {
            let _ = cmd_tx.send(PollCommand::PollNow);
            post_to_main(hwnd_raw, WM_APP_STATE_CHANGED);
        } else if event.id == hud_id {
            post_to_main(hwnd_raw, WM_APP_TOGGLE_HUD);
        } else if event.id == redock_hud_id {
            post_to_main(hwnd_raw, WM_APP_REDOCK_HUD);
        } else if event.id == overlay_id {
            let cfg_snapshot = {
                let mut cfg = app_config.lock().unwrap_or_else(|e| e.into_inner());
                cfg.show_taskbar_overlay = !cfg.show_taskbar_overlay;
                *cfg
            };
            config::save(&cfg_snapshot);
            overlay.set_enabled(cfg_snapshot.show_taskbar_overlay);
            post_to_main(hwnd_raw, WM_APP_SYNC_MENU);
        } else if event.id == autostart_id {
            let next = !autostart_flag.load(Ordering::SeqCst);
            match autostart::set_enabled(next) {
                Ok(()) => {
                    autostart_flag.store(next, Ordering::SeqCst);
                    *autostart_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
                }
                Err(err) => {
                    *autostart_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(err);
                }
            }
            post_to_main(hwnd_raw, WM_APP_SYNC_MENU);
        } else if event.id == lang_en_id {
            post_to_main(hwnd_raw, WM_APP_SET_LANG_EN);
        } else if event.id == lang_es_id {
            post_to_main(hwnd_raw, WM_APP_SET_LANG_ES);
        } else if event.id == quit_id {
            post_to_main(hwnd_raw, WM_APP_QUIT);
        }
    }));

    let initial_light = is_system_light_theme();
    let tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(s.app_title)
        .with_icon(create_battery_icon(initial_light)?)
        .build()?;

    Ok(TrayHandle {
        tray_icon,
        toggle_item,
        refresh_item,
        hud_item,
        redock_hud_item,
        overlay_item,
        autostart_item,
        language_submenu,
        quit_item,
        last_light_theme: Some(initial_light),
    })
}

fn mark_tray_lang_radio(submenu: &Submenu, lang: UiLang) {
    unsafe {
        let hmenu = HMENU(submenu.hpopupmenu() as *mut c_void);
        if !hmenu.0.is_null() {
            let active_pos = if lang == UiLang::En { 0u32 } else { 1u32 };
            let _ = CheckMenuRadioItem(hmenu, 0, 1, active_pos, MF_BYPOSITION.0);
        }
    }
}

pub fn show_window_near_tray(hwnd: HWND) {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            position_near_tray(hwnd);
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn hide_window_hwnd(hwnd: HWND) {
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

unsafe fn position_near_tray(hwnd: HWND) {
    let mut win_rect = RECT::default();
    if GetWindowRect(hwnd, &mut win_rect).is_err() {
        return;
    }

    let width = (win_rect.right - win_rect.left).max(300);
    let height = (win_rect.bottom - win_rect.top).max(240);

    let mut cursor_pt = POINT::default();
    let has_cursor = GetCursorPos(&mut cursor_pt).is_ok();

    let work_area = if has_cursor {
        let hmon = MonitorFromPoint(cursor_pt, MONITOR_DEFAULTTONEAREST);
        let mut mon_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mon_info).as_bool() {
            Some((mon_info.rcWork, Some(cursor_pt)))
        } else {
            None
        }
    } else {
        None
    }
    .or_else(|| {
        let mut area = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut area as *mut RECT as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()
        .map(|_| (area, None))
    });

    if let Some((area, cursor)) = work_area {
        let (x, y) = compute_popup_position(&area, width, height, cursor);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

const POPUP_MARGIN_PX: i32 = 12;

pub(crate) fn compute_popup_position(
    work_area: &RECT,
    width: i32,
    height: i32,
    cursor: Option<POINT>,
) -> (i32, i32) {
    let min_x = work_area.left + POPUP_MARGIN_PX;
    let max_x = (work_area.right - width - POPUP_MARGIN_PX).max(work_area.left);
    let min_y = work_area.top + POPUP_MARGIN_PX;
    let max_y = (work_area.bottom - height - POPUP_MARGIN_PX).max(work_area.top);

    if let Some(pt) = cursor {
        let desired_x = pt.x - width / 2;
        let x = desired_x.clamp(min_x.min(max_x), max_x);
        let mid_y = work_area.top + (work_area.bottom - work_area.top) / 2;
        let y = if pt.y < mid_y { min_y } else { max_y };
        (x, y)
    } else {
        (max_x, max_y)
    }
}

fn create_battery_icon(light_theme: bool) -> Result<Icon, tray_icon::BadIcon> {
    const SIZE: usize = 32;
    let rgba = render_tray_icon_rgba(SIZE, light_theme);
    Icon::from_rgba(rgba, SIZE as u32, SIZE as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_popup_on_secondary_monitor_work_area() {
        let secondary_work = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1040,
        };
        let click = POINT { x: 3700, y: 1060 };
        let (x, y) = compute_popup_position(&secondary_work, 360, 440, Some(click));
        assert!(x >= secondary_work.left && x + 360 <= secondary_work.right);
        assert_eq!(y, 1040 - 440 - 12);
    }
}
