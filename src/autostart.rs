use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::w;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE,
    REG_SZ, REG_VALUE_TYPE,
};

const RUN_SUBKEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: windows::core::PCWSTR = w!("BatteryMonitor");

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn encode_quoted_wide_path(path: &Path) -> Vec<u16> {
    let wide_len = path.as_os_str().encode_wide().count();
    let mut wide = Vec::with_capacity(wide_len + 3);
    wide.push(b'"' as u16);
    wide.extend(path.as_os_str().encode_wide());
    wide.push(b'"' as u16);
    wide.push(0);
    wide
}

pub(crate) fn extract_exe_from_run_cmd(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split_once('"').map(|(exe, _)| exe).unwrap_or(rest).trim()
    } else {
        trimmed
            .split_whitespace()
            .next()
            .unwrap_or(trimmed)
            .trim()
    }
}

pub(crate) fn run_value_matches_exe(reg_value: &str, exe_path: &Path) -> bool {
    let reg_exe = extract_exe_from_run_cmd(reg_value);
    if reg_exe.is_empty() {
        return false;
    }
    let norm_reg = reg_exe.strip_prefix(r"\\?\").unwrap_or(reg_exe);
    let exe_str = exe_path.to_string_lossy();
    let norm_exe = exe_str.strip_prefix(r"\\?\").unwrap_or(&exe_str);
    if norm_reg.is_ascii() && norm_exe.is_ascii() {
        norm_reg.eq_ignore_ascii_case(norm_exe)
    } else {
        norm_reg.to_lowercase() == norm_exe.to_lowercase()
    }
}

pub fn is_enabled() -> bool {
    let Ok(exe_path) = std::env::current_exe() else {
        return false;
    };

    let mut hkey = HKEY::default();
    let status =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_QUERY_VALUE, &mut hkey) };
    if status.is_err() {
        return false;
    }
    let _guard = RegKeyGuard(hkey);

    let mut reg_type = REG_VALUE_TYPE::default();
    let mut size = 0u32;
    let query_res = unsafe {
        RegQueryValueExW(
            hkey,
            VALUE_NAME,
            None,
            Some(&mut reg_type),
            None,
            Some(&mut size),
        )
    };
    if query_res.is_err() || size < 4 || (reg_type != REG_SZ && reg_type != REG_EXPAND_SZ) {
        return false;
    }

    let mut buf = vec![0u8; size as usize];
    let read_res = unsafe {
        RegQueryValueExW(
            hkey,
            VALUE_NAME,
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    if read_res.is_err() || (size as usize) < 2 {
        return false;
    }

    let u16_len = (size as usize).min(buf.len()) / 2;
    let u16s: Vec<u16> = buf[..u16_len * 2]
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    let nul_pos = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
    let reg_str = String::from_utf16_lossy(&u16s[..nul_pos]);

    run_value_matches_exe(&reg_str, &exe_path)
}

pub fn set_enabled(enable: bool) -> Result<(), String> {
    if enable {
        let mut hkey = HKEY::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN_SUBKEY,
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
        };
        if let Err(err) = status.ok() {
            return Err(format!("No se pudo abrir el registro de inicio: {err}"));
        }
        let _guard = RegKeyGuard(hkey);

        let exe_path = std::env::current_exe()
            .map_err(|e| format!("No se pudo obtener la ruta del ejecutable: {e}"))?;
        let wide = encode_quoted_wide_path(&exe_path);
        let bytes: &[u8] =
            unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };

        let set_status = unsafe { RegSetValueExW(hkey, VALUE_NAME, 0, REG_SZ, Some(bytes)) };
        set_status
            .ok()
            .map_err(|e| format!("No se pudo guardar en el registro: {e}"))
    } else {
        let mut hkey = HKEY::default();
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_SET_VALUE, &mut hkey) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if let Err(err) = status.ok() {
            return Err(format!("No se pudo abrir el registro de inicio: {err}"));
        }
        let _guard = RegKeyGuard(hkey);

        let del_status = unsafe { RegDeleteValueW(hkey, VALUE_NAME) };
        if del_status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        del_status
            .ok()
            .map_err(|e| format!("No se pudo quitar del registro: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn quotes_executable_path() {
        let path = PathBuf::from(r"C:\Program Files\Battery Monitor\battery-monitor.exe");
        let wide = encode_quoted_wide_path(&path);
        assert_eq!(wide.last(), Some(&0));
        let decoded = String::from_utf16_lossy(&wide[..wide.len() - 1]);
        assert_eq!(
            decoded,
            r#""C:\Program Files\Battery Monitor\battery-monitor.exe""#
        );
    }

    #[test]
    fn matches_current_exe_and_rejects_stale_paths() {
        let exe = PathBuf::from(r"D:\Apps\Battery Monitor\battery-monitor.exe");
        assert!(run_value_matches_exe(
            r#""d:\apps\battery monitor\battery-monitor.exe" --minimized"#,
            &exe
        ));
        assert!(run_value_matches_exe(
            r#""\\?\D:\Apps\Battery Monitor\battery-monitor.exe""#,
            &exe
        ));
        assert!(!run_value_matches_exe(
            r#""C:\OldFolder\battery-monitor.exe""#,
            &exe
        ));
    }

    proptest::proptest! {
        #[test]
        fn extract_and_match_never_panic_on_arbitrary_strings(raw in "\\PC{0,128}") {
            let _ = extract_exe_from_run_cmd(&raw);
            let exe = PathBuf::from(r"D:\Apps\Battery Monitor\battery-monitor.exe");
            let _ = run_value_matches_exe(&raw, &exe);
        }
    }
}
