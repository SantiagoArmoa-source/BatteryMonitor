use std::collections::HashMap;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::model::{
    contains_ci, infer_device_kind, BatteryLevel, ConnectionType, DeviceBattery, DeviceKind,
};
use crate::providers::hid_hub::{
    deduplicate_by_active_name, group_by_device, hid_feature_into, physical_device_key,
    HidProtocolHandler,
};

pub const RAZER_VID: u16 = 0x1532;

/// 1 byte HID Report ID (`0x00`) + 90 bytes `struct razer_report`.
pub const RAZER_HID_BUFFER_LEN: usize = 91;

const RAZER_STATUS_BUSY: u8 = 0x01;
const RAZER_STATUS_SUCCESS: u8 = 0x02;
const RAZER_STATUS_FAILURE: u8 = 0x03;
const RAZER_STATUS_TIMEOUT: u8 = 0x04;
const RAZER_STATUS_NOT_SUPPORTED: u8 = 0x05;

const CMD_CLASS_MISC: u8 = 0x07;
pub const CMD_GET_BATTERY_LEVEL: u8 = 0x80;
pub const CMD_GET_CHARGING_STATUS: u8 = 0x84;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RazerReply {
    Value(u8),
    DeviceOffline,
    Unsupported,
    IoOrBusy,
}

#[derive(Clone, Copy)]
struct KnownRazerModel {
    pid: u16,
    name: &'static str,
    kind: DeviceKind,
    connection: ConnectionType,
    preferred_tx_id: u8,
}

/// Curated PID map from OpenRazer (`razermouse_driver.h`, `razerkbd_driver.h`) and HeadsetControl.
/// Unknown wireless Razer PIDs still work automatically via dynamic fallback probing.
const KNOWN_RAZER_MODELS: &[KnownRazerModel] = &[
    // Viper series
    KnownRazerModel { pid: 0x007A, name: "Razer Viper Ultimate", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x3F },
    KnownRazerModel { pid: 0x007B, name: "Razer Viper Ultimate", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x3F },
    KnownRazerModel { pid: 0x00A5, name: "Razer Viper V2 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00A6, name: "Razer Viper V2 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00B4, name: "Razer Viper Mini SE", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00B5, name: "Razer Viper Mini SE", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00B9, name: "Razer Viper V3 HyperSpeed", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00C0, name: "Razer Viper V3 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00C1, name: "Razer Viper V3 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    // DeathAdder series
    KnownRazerModel { pid: 0x007C, name: "Razer DeathAdder V2 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x3F },
    KnownRazerModel { pid: 0x007D, name: "Razer DeathAdder V2 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x3F },
    KnownRazerModel { pid: 0x009C, name: "Razer DeathAdder V2 X HyperSpeed", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00B6, name: "Razer DeathAdder V3 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00B7, name: "Razer DeathAdder V3 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00C2, name: "Razer DeathAdder V3 HyperSpeed", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00C3, name: "Razer DeathAdder V3 HyperSpeed", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    // Basilisk series
    KnownRazerModel { pid: 0x0083, name: "Razer Basilisk X HyperSpeed", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x0086, name: "Razer Basilisk Ultimate", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x3F },
    KnownRazerModel { pid: 0x0088, name: "Razer Basilisk Ultimate", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x3F },
    KnownRazerModel { pid: 0x00AA, name: "Razer Basilisk V3 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00AB, name: "Razer Basilisk V3 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00B8, name: "Razer Basilisk V3 X HyperSpeed", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00CC, name: "Razer Basilisk V3 Pro 35K", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00CD, name: "Razer Basilisk V3 Pro 35K", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    // Naga / Cobra / Orochi / Mamba / Pro Click / HyperPolling
    KnownRazerModel { pid: 0x0072, name: "Razer Mamba Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x3F },
    KnownRazerModel { pid: 0x0073, name: "Razer Mamba Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x3F },
    KnownRazerModel { pid: 0x008F, name: "Razer Naga Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x0090, name: "Razer Naga Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x0093, name: "Razer Pro Click", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x3F },
    KnownRazerModel { pid: 0x0094, name: "Razer Orochi V2", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x009A, name: "Razer Pro Click Mini", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00A4, name: "Razer Mouse Dock Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00A7, name: "Razer Naga V2 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00A8, name: "Razer Naga V2 Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00AF, name: "Razer Cobra Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00B0, name: "Razer Cobra Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00B2, name: "Razer Naga V2 HyperSpeed", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x00B3, name: "Razer HyperPolling Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    // Wireless Keyboards & Chroma-protocol Headsets
    KnownRazerModel { pid: 0x0258, name: "Razer BlackWidow V3 Mini HyperSpeed", kind: DeviceKind::Keyboard, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x0271, name: "Razer BlackWidow V3 Mini HyperSpeed", kind: DeviceKind::Keyboard, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x025A, name: "Razer BlackWidow V3 Pro", kind: DeviceKind::Keyboard, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x025C, name: "Razer BlackWidow V3 Pro", kind: DeviceKind::Keyboard, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x0295, name: "Razer DeathStalker V2 Pro", kind: DeviceKind::Keyboard, connection: ConnectionType::Wired, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x0296, name: "Razer DeathStalker V2 Pro", kind: DeviceKind::Keyboard, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x0298, name: "Razer DeathStalker V2 Pro TKL", kind: DeviceKind::Keyboard, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x0528, name: "Razer BlackShark V2 Pro", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x3F },
    KnownRazerModel { pid: 0x0555, name: "Razer BlackShark V2 Pro (2023)", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
    KnownRazerModel { pid: 0x1014, name: "Razer BlackShark V2 Pro", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, preferred_tx_id: 0x1F },
];

pub struct RazerProvider {
    tx_cache: Mutex<HashMap<String, u8>>,
}

impl Default for RazerProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl RazerProvider {
    pub fn new() -> Self {
        Self {
            tx_cache: Mutex::new(HashMap::new()),
        }
    }
}

impl HidProtocolHandler for RazerProvider {
    fn matches(&self, info: &DeviceInfo) -> bool {
        if info.vendor_id() != RAZER_VID {
            return false;
        }
        let pid = info.product_id();
        if lookup_known_model(pid).is_some() {
            return true;
        }
        if let Some(prod) = info.product_string() {
            return contains_ci(prod, "wireless")
                || contains_ci(prod, "hyperspeed")
                || contains_ci(prod, "hyperpolling")
                || contains_ci(prod, "ultimate")
                || contains_ci(prod, "dongle")
                || contains_ci(prod, "receiver")
                || contains_ci(prod, "dock")
                || contains_ci(prod, "v2 pro")
                || contains_ci(prod, "v3 pro");
        }
        false
    }

    fn poll_devices(&self, api: &HidApi, matched: &[&DeviceInfo]) -> Vec<DeviceBattery> {
        // Group all interfaces of the same physical USB PID+serial/container together.
        // Note: on Windows, Razer exposes multiple USB interfaces (mi_00, mi_01, mi_02),
        // only one of which declares the 90-byte feature report.
        let by_device = group_by_device(matched, |info| {
            (info.product_id(), physical_device_key(info))
        });

        let mut raw_results = Vec::new();
        for ((pid, dev_key), mut interfaces) in by_device {
            interfaces.sort_by_key(|i| interface_priority(i));

            let known = lookup_known_model(pid);
            let display_name = known
                .map(|m| m.name.to_string())
                .or_else(|| {
                    interfaces
                        .iter()
                        .find_map(|i| clean_razer_product_name(i.product_string()))
                })
                .unwrap_or_else(|| format!("Razer Wireless ({pid:04X})"));

            let connection = known.map(|m| m.connection).unwrap_or_else(|| {
                if is_likely_wireless_dongle(&display_name, &interfaces) {
                    ConnectionType::Dongle24Ghz
                } else {
                    ConnectionType::Wired
                }
            });

            let kind = known
                .map(|m| m.kind)
                .unwrap_or_else(|| infer_device_kind(&display_name, connection));

            let preferred_tx = self
                .tx_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&dev_key)
                .copied()
                .or_else(|| known.map(|m| m.preferred_tx_id));

            let tx_candidates = build_tx_candidates(preferred_tx);

            let mut queried: Option<(Option<BatteryLevel>, bool)> = None;
            'iface_loop: for info in interfaces {
                let Ok(dev) = info.open_device(api) else {
                    continue;
                };

                for &tx_id in &tx_candidates {
                    match query_razer_battery_and_charging(&dev, tx_id, connection) {
                        Some((lvl_opt, chg)) => {
                            self.tx_cache
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(dev_key.clone(), tx_id);
                            queried = Some((lvl_opt, chg));
                            break 'iface_loop;
                        }
                        None => continue,
                    }
                }
            }

            if let Some((level, charging)) = queried {
                raw_results.push(DeviceBattery {
                    id: format!("razer-{pid:04x}-{dev_key}"),
                    name: display_name,
                    level,
                    charging,
                    connection,
                    kind,
                });
            }
        }

        deduplicate_by_active_name(raw_results)
    }
}

fn lookup_known_model(pid: u16) -> Option<&'static KnownRazerModel> {
    KNOWN_RAZER_MODELS.iter().find(|m| m.pid == pid)
}

fn interface_priority(info: &DeviceInfo) -> u8 {
    // Prefer vendor-specific or control collections over standard boot mouse/keyboard
    if info.usage_page() >= 0xFF00 {
        0
    } else if info.interface_number() == 0 && info.usage() != 0x0002 && info.usage() != 0x0006 {
        1
    } else if info.usage_page() == 0x000C {
        2
    } else {
        3
    }
}

fn is_likely_wireless_dongle(name: &str, interfaces: &[&DeviceInfo]) -> bool {
    let lower = name.to_lowercase();
    if lower.contains("dongle")
        || lower.contains("receiver")
        || lower.contains("dock")
        || lower.contains("hyperspeed")
        || lower.contains("hyperpolling")
    {
        return true;
    }
    interfaces.iter().any(|i| {
        i.product_string()
            .map(|s| {
                let sl = s.to_lowercase();
                sl.contains("dongle") || sl.contains("receiver") || sl.contains("dock")
            })
            .unwrap_or(false)
    })
}

fn clean_razer_product_name(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    let stripped = s
        .trim_end_matches(" Dongle")
        .trim_end_matches(" Receiver")
        .trim_end_matches(" 2.4")
        .trim();
    if stripped.to_lowercase().starts_with("razer") {
        Some(stripped.to_string())
    } else {
        Some(format!("Razer {stripped}"))
    }
}

fn build_tx_candidates(preferred: Option<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(4);
    if let Some(tx) = preferred {
        out.push(tx);
    }
    for fallback in [0x1F, 0x3F, 0xFF] {
        if !out.contains(&fallback) {
            out.push(fallback);
        }
    }
    out
}

/// Builds a 91-byte Windows HID feature report buffer (`[0x00]` Report ID + 90-byte `razer_report`).
pub fn build_razer_feature_request(tx_id: u8, cmd_class: u8, cmd_id: u8, data_size: u8) -> [u8; RAZER_HID_BUFFER_LEN] {
    let mut buf = [0u8; RAZER_HID_BUFFER_LEN];
    buf[0] = 0x00; // HID Report ID
    buf[1] = 0x00; // status = New Command
    buf[2] = tx_id; // transaction_id
    buf[3] = 0x00; // remaining_packets hi
    buf[4] = 0x00; // remaining_packets lo
    buf[5] = 0x00; // protocol_type
    buf[6] = data_size;
    buf[7] = cmd_class;
    buf[8] = cmd_id;
    // CRC is XOR of Razer report bytes [2..88] => buffer indices [3..89]
    buf[89] = compute_razer_crc(&buf);
    buf[90] = 0x00; // reserved
    buf
}

pub fn compute_razer_crc(buf: &[u8; RAZER_HID_BUFFER_LEN]) -> u8 {
    buf[3..89].iter().copied().fold(0u8, |acc, b| acc ^ b)
}

pub fn parse_razer_feature_response_with_tx(
    resp: &[u8],
    expected_tx_id: Option<u8>,
    expected_class: u8,
    expected_cmd: u8,
) -> RazerReply {
    // Allow either 91-byte (with leading 0x00 report ID) or 90-byte raw razer_report
    let r = if resp.len() >= RAZER_HID_BUFFER_LEN {
        &resp[1..RAZER_HID_BUFFER_LEN]
    } else if resp.len() == 90 {
        &resp[..90]
    } else {
        return RazerReply::Unsupported;
    };

    if let Some(tx) = expected_tx_id {
        if r[1] != tx {
            return RazerReply::IoOrBusy;
        }
    }

    let status = r[0];
    let resp_class = r[6];
    let resp_cmd = r[7];

    if resp_class != expected_class || (resp_cmd & 0x7F) != (expected_cmd & 0x7F) {
        return RazerReply::Unsupported;
    }

    match status {
        RAZER_STATUS_SUCCESS => {
            let expected_crc = r[2..88].iter().copied().fold(0u8, |acc, b| acc ^ b);
            if r[88] != expected_crc && r[88] != 0 {
                return RazerReply::IoOrBusy;
            }
            // arguments[1] = r[9] holds the returned battery byte (0..=255) or charging flag (0/1)
            RazerReply::Value(r[9])
        }
        RAZER_STATUS_TIMEOUT => RazerReply::DeviceOffline,
        RAZER_STATUS_BUSY | 0x00 => RazerReply::IoOrBusy,
        RAZER_STATUS_FAILURE | RAZER_STATUS_NOT_SUPPORTED => RazerReply::Unsupported,
        _ => RazerReply::Unsupported,
    }
}

pub fn parse_razer_feature_response(
    resp: &[u8],
    expected_class: u8,
    expected_cmd: u8,
) -> RazerReply {
    parse_razer_feature_response_with_tx(resp, None, expected_class, expected_cmd)
}

pub fn scale_razer_battery_byte(raw: u8) -> u8 {
    ((raw as u16 * 100 + 127) / 255).min(100) as u8
}

fn send_and_recv_razer_cmd(
    dev: &HidDevice,
    tx_id: u8,
    cmd_class: u8,
    cmd_id: u8,
) -> RazerReply {
    let req = build_razer_feature_request(tx_id, cmd_class, cmd_id, 0x02);
    if dev.send_feature_report(&req).is_err() {
        return RazerReply::Unsupported;
    }

    let mut resp = [0u8; RAZER_HID_BUFFER_LEN];
    for attempt in 0..4u64 {
        thread::sleep(Duration::from_millis(15 + attempt * 5));
        resp[0] = 0x00;
        let Some(slice) = hid_feature_into(dev, &mut resp) else {
            return RazerReply::Unsupported;
        };
        match parse_razer_feature_response_with_tx(slice, Some(tx_id), cmd_class, cmd_id) {
            RazerReply::IoOrBusy => continue,
            other => return other,
        }
    }

    RazerReply::IoOrBusy
}

fn query_razer_battery_and_charging(
    dev: &HidDevice,
    tx_id: u8,
    connection: ConnectionType,
) -> Option<(Option<BatteryLevel>, bool)> {
    let raw_level = match send_and_recv_razer_cmd(dev, tx_id, CMD_CLASS_MISC, CMD_GET_BATTERY_LEVEL)
    {
        RazerReply::Value(v) => v,
        RazerReply::DeviceOffline => return Some((None, false)),
        RazerReply::Unsupported | RazerReply::IoOrBusy => return None,
    };

    thread::sleep(Duration::from_millis(12));

    let charging = match send_and_recv_razer_cmd(
        dev,
        tx_id,
        CMD_CLASS_MISC,
        CMD_GET_CHARGING_STATUS,
    ) {
        RazerReply::Value(v) => v != 0,
        _ => false,
    };

    // OpenRazer quirk: wireless dongles report raw_level == 0 && !charging when the mouse is asleep
    if raw_level == 0 && !charging && connection == ConnectionType::Dongle24Ghz {
        return Some((None, false));
    }

    Some((Some(BatteryLevel::clamped(scale_razer_battery_byte(raw_level))), charging))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_91_byte_razer_feature_report_and_crc() {
        let pkt = build_razer_feature_request(0x1F, CMD_CLASS_MISC, CMD_GET_BATTERY_LEVEL, 0x02);
        assert_eq!(pkt.len(), 91);
        assert_eq!(pkt[0], 0x00); // Report ID
        assert_eq!(pkt[1], 0x00); // New command status
        assert_eq!(pkt[2], 0x1F); // Transaction ID
        assert_eq!(pkt[6], 0x02); // Data size
        assert_eq!(pkt[7], 0x07); // Command class
        assert_eq!(pkt[8], 0x80); // Command ID
        // XOR of 0x02 ^ 0x07 ^ 0x80 = 0x85 at index 89 (r[88])
        assert_eq!(pkt[89], 0x02 ^ 0x07 ^ 0x80);
        assert_eq!(pkt[90], 0x00);
    }

    #[test]
    fn parses_razer_battery_charging_and_sleep_responses() {
        let mut resp = [0u8; 91];
        resp[0] = 0x00;
        resp[1] = RAZER_STATUS_SUCCESS;
        resp[2] = 0x1F;
        resp[6] = 0x02;
        resp[7] = CMD_CLASS_MISC;
        resp[8] = CMD_GET_BATTERY_LEVEL;
        resp[10] = 191; // ~75% (191 / 255)
        resp[89] = compute_razer_crc(&resp);

        assert_eq!(
            parse_razer_feature_response(&resp, CMD_CLASS_MISC, CMD_GET_BATTERY_LEVEL),
            RazerReply::Value(191)
        );
        assert_eq!(scale_razer_battery_byte(191), 75);
        assert_eq!(scale_razer_battery_byte(255), 100);
        assert_eq!(scale_razer_battery_byte(0), 0);

        // Timeout status 0x04 -> DeviceOffline (mouse asleep)
        resp[1] = RAZER_STATUS_TIMEOUT;
        resp[89] = compute_razer_crc(&resp);
        assert_eq!(
            parse_razer_feature_response(&resp, CMD_CLASS_MISC, CMD_GET_BATTERY_LEVEL),
            RazerReply::DeviceOffline
        );
    }

    #[test]
    fn deduplicates_wired_charging_and_sleeping_hyperspeed_dongle() {
        let items = vec![
            DeviceBattery {
                id: "razer-00a6-dongle".to_string(),
                name: "Razer Viper V2 Pro".to_string(),
                level: None,
                charging: false,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            },
            DeviceBattery {
                id: "razer-00a5-wired".to_string(),
                name: "Razer Viper V2 Pro".to_string(),
                level: BatteryLevel::new(48),
                charging: true,
                connection: ConnectionType::Wired,
                kind: DeviceKind::Mouse,
            },
        ];

        let deduped = deduplicate_by_active_name(items);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].connection, ConnectionType::Wired);
        assert_eq!(deduped[0].level, BatteryLevel::new(48));
        assert!(deduped[0].charging);
    }

    #[test]
    fn discards_razer_responses_with_mismatched_tx_id() {
        let mut resp = [0u8; 91];
        resp[0] = 0x00;
        resp[1] = RAZER_STATUS_SUCCESS;
        resp[2] = 0x1F; // tx_id in reply
        resp[6] = 0x02;
        resp[7] = CMD_CLASS_MISC;
        resp[8] = CMD_GET_BATTERY_LEVEL;
        resp[10] = 200;
        resp[89] = compute_razer_crc(&resp);

        // Matching tx_id succeeds
        assert_eq!(
            parse_razer_feature_response_with_tx(
                &resp,
                Some(0x1F),
                CMD_CLASS_MISC,
                CMD_GET_BATTERY_LEVEL
            ),
            RazerReply::Value(200)
        );
        // Mismatched tx_id is rejected as IoOrBusy so caller retries
        assert_eq!(
            parse_razer_feature_response_with_tx(
                &resp,
                Some(0x3F),
                CMD_CLASS_MISC,
                CMD_GET_BATTERY_LEVEL
            ),
            RazerReply::IoOrBusy
        );
    }
}
