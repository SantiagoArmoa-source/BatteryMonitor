#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod config;
mod taskbar;
mod tray;
mod ui;

use windows::core::w;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, PostMessageW, HWND_MESSAGE};

use crate::taskbar::{CONTROLLER_CLASS_NAME, WM_APP_SHOW_MAIN_FROM_IPC};

struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    unsafe {
        let Ok(handle) = CreateMutexW(None, false, w!("Local\\BatteryMonitorSingleInstance"))
        else {
            return None;
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            if let Ok(ctrl_hwnd) =
                FindWindowExW(HWND_MESSAGE, None, CONTROLLER_CLASS_NAME, None)
            {
                if !ctrl_hwnd.0.is_null() {
                    let _ = PostMessageW(
                        ctrl_hwnd,
                        WM_APP_SHOW_MAIN_FROM_IPC,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            return None;
        }
        Some(SingleInstanceGuard(handle))
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let Some(_instance_guard) = acquire_single_instance() else {
        return;
    };

    ui::run_native_app();
}
