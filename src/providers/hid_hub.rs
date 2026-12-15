use std::fmt::Write as _;
use std::sync::Mutex;

use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::model::{eq_trimmed_ignore_case, BatteryProvider, DeviceBattery};

/// Trait implemented by each USB/2.4 GHz HID dongle protocol family.
/// All handlers share a single `HidApi` enumeration pass per poll cycle.
pub trait HidProtocolHandler: Send + Sync {
    fn matches(&self, info: &DeviceInfo) -> bool;
    fn poll_devices(&self, api: &HidApi, matched: &[&DeviceInfo]) -> Vec<DeviceBattery>;
}

pub struct HidHubProvider {
    api: Mutex<Option<HidApi>>,
    handlers: Vec<Box<dyn HidProtocolHandler>>,
}

impl HidHubProvider {
    pub fn new(handlers: Vec<Box<dyn HidProtocolHandler>>) -> Self {
        Self {
            api: Mutex::new(None),
            handlers,
        }
    }
}

impl BatteryProvider for HidHubProvider {
    fn name(&self) -> &'static str {
        "USB / 2.4 GHz HID Hub"
    }

    fn poll(&self) -> Vec<DeviceBattery> {
        let mut guard = self.api.lock().unwrap_or_else(|e| e.into_inner());
        let api = match guard.as_mut() {
            Some(existing) => {
                if existing.refresh_devices().is_err() {
                    *guard = HidApi::new().ok();
                    let Some(recreated) = guard.as_ref() else {
                        return Vec::new();
                    };
                    recreated
                } else {
                    existing
                }
            }
            None => {
                *guard = HidApi::new().ok();
                let Some(created) = guard.as_ref() else {
                    return Vec::new();
                };
                created
            }
        };

        let all_infos: Vec<&DeviceInfo> = api.device_list().collect();
        let mut buckets: Vec<Vec<&DeviceInfo>> = vec![Vec::new(); self.handlers.len()];
        for &info in &all_infos {
            for (idx, handler) in self.handlers.iter().enumerate() {
                if handler.matches(info) {
                    buckets[idx].push(info);
                }
            }
        }

        let mut results = Vec::new();
        for (handler, matched) in self.handlers.iter().zip(buckets.iter()) {
            if !matched.is_empty() {
                results.extend(handler.poll_devices(api, matched));
            }
        }

        results
    }
}

/// Groups HID interfaces by physical device key in deterministic first-seen order
/// without `BTreeMap` node allocations.
pub fn group_by_device<'a, K: Eq, F: FnMut(&DeviceInfo) -> K>(
    matched: &[&'a DeviceInfo],
    mut key_fn: F,
) -> Vec<(K, Vec<&'a DeviceInfo>)> {
    let mut groups: Vec<(K, Vec<&'a DeviceInfo>)> = Vec::with_capacity(matched.len().min(4));
    for &info in matched {
        let key = key_fn(info);
        if let Some((_, list)) = groups.iter_mut().find(|(k, _)| *k == key) {
            list.push(info);
        } else {
            groups.push((key, vec![info]));
        }
    }
    groups
}

/// Safe, zero-allocation HID Output + Input read into a caller-supplied buffer.
/// Clamps returned slice length to `buf.len()` to prevent any OOB slice panic.
#[inline]
pub fn hid_write_read_into<'a>(
    dev: &HidDevice,
    req: &[u8],
    buf: &'a mut [u8],
    timeout_ms: i32,
) -> Option<&'a [u8]> {
    if dev.write(req).is_err() {
        return None;
    }
    hid_read_into(dev, buf, timeout_ms)
}

/// Safe, zero-allocation HID Input read into a caller-supplied buffer.
#[inline]
pub fn hid_read_into<'a>(
    dev: &HidDevice,
    buf: &'a mut [u8],
    timeout_ms: i32,
) -> Option<&'a [u8]> {
    match dev.read_timeout(buf, timeout_ms) {
        Ok(n) if n > 0 => Some(&buf[..n.min(buf.len())]),
        _ => None,
    }
}

/// Safe, zero-allocation HID Feature report read into a caller-supplied buffer.
#[inline]
pub fn hid_feature_into<'a>(dev: &HidDevice, buf: &'a mut [u8]) -> Option<&'a [u8]> {
    match dev.get_feature_report(buf) {
        Ok(n) if n > 0 => Some(&buf[..n.min(buf.len())]),
        _ => None,
    }
}

/// Deduplicates per-provider device readings by case-insensitive device name:
/// - Keeps at most one active (`level.is_some()`) entry per name.
/// - Drops sleeping (`level.is_none()`) entries when an active entry or an earlier
///   sleeping entry of the same name already exists.
pub fn deduplicate_by_active_name(devices: Vec<DeviceBattery>) -> Vec<DeviceBattery> {
    let mut out: Vec<DeviceBattery> = Vec::with_capacity(devices.len());
    for d in devices {
        if d.level.is_some() {
            if out
                .iter()
                .any(|e| e.level.is_some() && eq_trimmed_ignore_case(&e.name, &d.name))
            {
                continue;
            }
            out.push(d);
        } else {
            if out
                .iter()
                .any(|e| eq_trimmed_ignore_case(&e.name, &d.name))
            {
                continue;
            }
            out.push(d);
        }
    }

    // Drop sleeping entries that have a matching active entry (second pass avoids
    // order-dependence when the sleeping dongle precedes the active wired entry).
    let mut idx = 0;
    while idx < out.len() {
        if out[idx].level.is_none() {
            let has_active = out
                .iter()
                .any(|e| e.level.is_some() && eq_trimmed_ignore_case(&e.name, &out[idx].name));
            if has_active {
                out.swap_remove(idx);
                continue;
            }
        }
        idx += 1;
    }
    out
}

fn build_physical_key(
    info: &DeviceInfo,
    require_nonzero_serial: bool,
    include_vid_pid_in_serial: bool,
    strip_mi: bool,
) -> String {
    let serial = info.serial_number().unwrap_or_default().trim();
    let serial_valid =
        !serial.is_empty() && (!require_nonzero_serial || serial.bytes().any(|b| b != b'0'));
    if serial_valid {
        let mut out = String::with_capacity(13 + serial.len());
        if include_vid_pid_in_serial {
            let _ = write!(out, "{:04x}:{:04x}:sn:", info.vendor_id(), info.product_id());
        } else {
            out.push_str("sn:");
        }
        for ch in serial.chars() {
            out.push(ch.to_ascii_lowercase());
        }
        return out;
    }

    let raw_path = info.path().to_string_lossy();
    let mut out = String::with_capacity(48);
    let _ = write!(out, "{:04x}:{:04x}:", info.vendor_id(), info.product_id());
    if !write_normalized_windows_hid_path(&raw_path, strip_mi, &mut out) {
        let _ = write!(out, "if{}", info.interface_number());
    }
    out
}

/// Unified physical device grouping key across USB/2.4 GHz HID providers:
/// prefers non-zero serial number, otherwise normalizes the Windows HID path
/// without `mi_XX` so all interfaces of one dongle merge cleanly.
pub fn physical_device_key(info: &DeviceInfo) -> String {
    build_physical_key(info, true, false, true)
}

/// Builds a stable grouping key for multiple top-level HID collections belonging
/// to the same physical USB interface/dongle on Windows, even when `serial_number` is empty.
pub fn physical_interface_key(info: &DeviceInfo) -> String {
    build_physical_key(info, false, true, false)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn normalize_windows_hid_path(path: &str) -> Option<String> {
    let mut out = String::with_capacity(40);
    write_normalized_windows_hid_path(path, false, &mut out).then_some(out)
}

fn write_normalized_windows_hid_path(path: &str, strip_mi: bool, out: &mut String) -> bool {
    // Example Windows HID path:
    // \\?\hid#vid_046d&pid_c547&mi_02&col02#8&2a3b4c5d&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}
    let mut parts = path.split('#');
    let _prefix = parts.next();
    let Some(hw_part) = parts.next() else {
        return false;
    };
    let Some(inst_part) = parts.next() else {
        return false;
    };

    let mut wrote_hw = false;
    for tok in hw_part.split('&') {
        let tb = tok.as_bytes();
        let is_col = tb.get(..3).is_some_and(|p| p.eq_ignore_ascii_case(b"col"));
        let is_mi = strip_mi && tb.get(..3).is_some_and(|p| p.eq_ignore_ascii_case(b"mi_"));
        if is_col || is_mi {
            continue;
        }
        if wrote_hw {
            out.push('&');
        }
        push_lowercased(tok, out);
        wrote_hw = true;
    }
    out.push('#');

    // Keep parent instance prefix (e.g., "8&2a3b4c5d&0") without trailing collection index ("0001").
    let amp_count = inst_part.bytes().filter(|&b| b == b'&').count();
    let trimmed_inst = if amp_count >= 2 {
        match inst_part.rfind('&') {
            Some(pos) => &inst_part[..pos],
            None => inst_part,
        }
    } else {
        inst_part
    };
    push_lowercased(trimmed_inst, out);
    true
}

#[inline]
fn push_lowercased(s: &str, out: &mut String) {
    if s.is_ascii() {
        for b in s.bytes() {
            out.push((b as char).to_ascii_lowercase());
        }
    } else {
        for ch in s.chars() {
            out.extend(ch.to_lowercase());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_collections_on_same_usb_interface_and_separates_second_dongle() {
        let col1 = r"\\?\hid#vid_046d&pid_c547&mi_02&col01#8&2a3b4c5d&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let col2 = r"\\?\hid#vid_046d&pid_c547&mi_02&col02#8&2a3b4c5d&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let other_port = r"\\?\hid#vid_046d&pid_c547&mi_02&col02#8&99887766&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}";

        assert_eq!(
            normalize_windows_hid_path(col1),
            normalize_windows_hid_path(col2)
        );
        assert_ne!(
            normalize_windows_hid_path(col1),
            normalize_windows_hid_path(other_port)
        );
        // Regression test for counterexample discovered by proptest: multibyte UTF-8 at byte 3
        assert!(normalize_windows_hid_path("#  ®#").is_some());
    }

    #[test]
    fn deduplicate_by_active_name_collapses_duplicate_sleeping_entries() {
        use crate::model::{BatteryLevel, ConnectionType, DeviceKind};
        let sleep_a = DeviceBattery {
            id: "d1".into(),
            name: "Viper V2 Pro".into(),
            level: None,
            charging: false,
            connection: ConnectionType::Dongle24Ghz,
            kind: DeviceKind::Mouse,
        };
        let sleep_b = DeviceBattery {
            id: "d2".into(),
            name: " viper v2 pro ".into(),
            level: None,
            charging: false,
            connection: ConnectionType::Dongle24Ghz,
            kind: DeviceKind::Mouse,
        };
        let deduped = deduplicate_by_active_name(vec![sleep_a.clone(), sleep_b]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].id, "d1");

        let active = DeviceBattery {
            id: "d3".into(),
            name: "VIPER V2 PRO".into(),
            level: BatteryLevel::new(82),
            charging: true,
            connection: ConnectionType::Wired,
            kind: DeviceKind::Mouse,
        };
        let with_active = deduplicate_by_active_name(vec![sleep_a, active]);
        assert_eq!(with_active.len(), 1);
        assert_eq!(with_active[0].id, "d3");
    }

    proptest::proptest! {
        #[test]
        fn normalize_windows_hid_path_never_panics_and_merges_collections(
            vid in 0u16..=0xFFFFu16,
            pid in 0u16..=0xFFFFu16,
            mi in 0u8..16u8,
            col1 in 0u8..16u8,
            col2 in 0u8..16u8,
            inst in "[0-9a-f]{4,8}",
            arb in "\\PC{0,64}",
        ) {
            let _ = normalize_windows_hid_path(&arb);
            let p1 = format!(r"\\?\hid#vid_{vid:04x}&pid_{pid:04x}&mi_{mi:02x}&col{col1:02x}#8&{inst}&0&{col1:04x}#{{4d1e55b2-f16f-11cf-88cb-001111000030}}");
            let p2 = format!(r"\\?\hid#vid_{vid:04x}&pid_{pid:04x}&mi_{mi:02x}&col{col2:02x}#8&{inst}&0&{col2:04x}#{{4d1e55b2-f16f-11cf-88cb-001111000030}}");
            let n1 = normalize_windows_hid_path(&p1);
            let n2 = normalize_windows_hid_path(&p2);
            proptest::prop_assert!(n1.is_some());
            proptest::prop_assert_eq!(n1, n2);
        }
    }
}
