use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::model::{BatteryLevel, ConnectionType, DeviceBattery, DeviceKind};
use crate::providers::hid_hub::{
    deduplicate_by_active_name, group_by_device, hid_feature_into, hid_read_into,
    physical_interface_key, HidProtocolHandler,
};

/// CompX / Beken / VXE / ATK / MCHOSE 2.4 GHz mouse receiver Vendor IDs.
pub const COMPX_VIDS: [u16; 3] = [0x3554, 0x25A7, 0x373B];
pub const COMPX_REPORT_ID: u8 = 0x08;
pub const COMPX_CMD_GET_BATTERY: u8 = 0x04;

/// Default CompX offsets for battery percentage (0..=100) and charging flag.
/// Verify against your hardware using `cargo run --bin probe_mouse`.
pub const BATTERY_LEVEL_INDEX: usize = 6;
pub const CHARGING_FLAG_INDEX: usize = 7;

const KNOWN_COMPX_MICE: &[(u16, u16, &str, ConnectionType)] = &[
    (0x3554, 0xF55D, "Redragon K1NG Pro 1K", ConnectionType::Dongle24Ghz),
    (0x3554, 0xF5D5, "Redragon K1NG Pro 1K", ConnectionType::Dongle24Ghz),
    (0x3554, 0xF55E, "Redragon K1NG Pro 1K", ConnectionType::Wired),
    (0x3554, 0xF55F, "Redragon K1NG Pro 1K", ConnectionType::Wired),
    (0x3554, 0xF54D, "Redragon K1NG Pro 4K", ConnectionType::Dongle24Ghz),
    (0x3554, 0xF54F, "Redragon K1NG Pro 4K", ConnectionType::Dongle24Ghz),
    (0x3554, 0xF54E, "Redragon K1NG Pro 4K", ConnectionType::Wired),
];

fn lookup_known_compx_mouse(vid: u16, pid: u16) -> Option<(&'static str, ConnectionType)> {
    KNOWN_COMPX_MICE
        .iter()
        .find(|&&(v, p, _, _)| v == vid && p == pid)
        .map(|&(_, _, name, conn)| (name, conn))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompxResponse {
    Battery { level: u8, charging: bool },
    OfflineOrNak,
    Unrelated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompxTransport {
    Nordic64,
    Compx17,
}

pub struct RedragonProvider {
    /// Caches winning `(usage_page, interface_number, transport)` per `group_key`.
    transport_cache: Mutex<HashMap<String, (u16, i32, CompxTransport)>>,
}

impl Default for RedragonProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl RedragonProvider {
    pub fn new() -> Self {
        Self {
            transport_cache: Mutex::new(HashMap::new()),
        }
    }
}

impl HidProtocolHandler for RedragonProvider {
    fn matches(&self, info: &DeviceInfo) -> bool {
        COMPX_VIDS.contains(&info.vendor_id()) && info.usage_page() >= 0xFF00
    }

    fn poll_devices(&self, api: &HidApi, matched: &[&DeviceInfo]) -> Vec<DeviceBattery> {
        let grouped = group_by_device(matched, physical_interface_key);

        let mut seen_keys = HashSet::new();
        let mut results = Vec::new();
        for (group_key, mut interfaces) in grouped {
            seen_keys.insert(group_key.clone());
            interfaces.sort_by_key(|i| match i.usage_page() {
                0xFF02 => 0,
                0xFF05 => 1,
                _ => 2,
            });

            let Some(first) = interfaces.first() else {
                continue;
            };
            let vid = first.vendor_id();
            let pid = first.product_id();
            let known_mouse = lookup_known_compx_mouse(vid, pid);
            let display_name = known_mouse
                .map(|(name, _)| name.to_string())
                .or_else(|| {
                    interfaces
                        .iter()
                        .find_map(|i| clean_product_name(i.product_string()))
                })
                .or_else(|| {
                    interfaces
                        .iter()
                        .find_map(|i| clean_manufacturer_fallback(i.manufacturer_string()))
                })
                .unwrap_or_else(|| default_name_for_vid(vid));
            let connection = known_mouse
                .map(|(_, conn)| conn)
                .unwrap_or(ConnectionType::Dongle24Ghz);

            let mut outcome = CompxResponse::Unrelated;

            let cached = self
                .transport_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&group_key)
                .copied();

            if let Some((cached_up, cached_iface, cached_transport)) = cached {
                if let Some(info) = interfaces
                    .iter()
                    .copied()
                    .find(|i| i.usage_page() == cached_up && i.interface_number() == cached_iface)
                {
                    let res = query_interface_with_transport(api, info, cached_transport);
                    if res != CompxResponse::Unrelated {
                        outcome = res;
                    }
                }
                if outcome == CompxResponse::Unrelated {
                    self.transport_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&group_key);
                }
            }

            if outcome == CompxResponse::Unrelated {
                for info in interfaces {
                    let (res, used_transport) = query_interface_battery(api, info);
                    match res {
                        CompxResponse::Battery { .. } | CompxResponse::OfflineOrNak => {
                            outcome = res;
                            if let Some(transport) = used_transport {
                                self.transport_cache
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .insert(
                                        group_key.clone(),
                                        (info.usage_page(), info.interface_number(), transport),
                                    );
                            }
                            break;
                        }
                        CompxResponse::Unrelated => {}
                    }
                }
            }

            if outcome == CompxResponse::Unrelated && (known_mouse.is_some() || cached.is_some()) {
                outcome = CompxResponse::OfflineOrNak;
                if let Some(cached_entry) = cached {
                    self.transport_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(group_key.clone(), cached_entry);
                }
            }

            let Some((level, charging)) = compx_outcome_to_battery(outcome) else {
                // Device never answered the CompX/Nordic64 battery protocol; skip to avoid ghost entries.
                continue;
            };

            results.push(DeviceBattery {
                id: format!("compx-{group_key}"),
                name: display_name,
                level,
                charging,
                connection,
                kind: DeviceKind::Mouse,
            });
        }

        self.transport_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k, _| seen_keys.contains(k));

        deduplicate_by_active_name(results)
    }
}

pub fn build_compx_cmd_request(cmd: u8) -> [u8; 17] {
    let mut req = [0u8; 17];
    req[0] = COMPX_REPORT_ID;
    req[1] = cmd;
    let sum = req[0..16].iter().copied().fold(0u8, u8::wrapping_add);
    req[16] = 0x55u8.wrapping_sub(sum);
    req
}

pub fn build_compx_battery_request() -> [u8; 17] {
    build_compx_cmd_request(COMPX_CMD_GET_BATTERY)
}

/// 64-byte Nordic variant used on newer VXE/ATK/MCHOSE `0x373B` (`usage_page 0xFF05`) dongles.
pub fn build_nordic64_battery_request() -> [u8; 64] {
    let mut req = [0u8; 64];
    req[0] = 0x08;
    req[1] = 0x7D;
    req[2] = 0x72;
    req[3] = 0x02;
    req[4] = 0x00;
    req[5] = 0x01;
    req[6] = 0x07;
    req[7] = 0x01;
    req
}

pub fn parse_nordic64_battery_response(resp: &[u8]) -> CompxResponse {
    if resp.len() < 10 || resp[0] != 0x08 || resp[1] != 0x72 {
        return CompxResponse::Unrelated;
    }
    let level = resp[7];
    if level == 0 {
        return CompxResponse::OfflineOrNak;
    }
    if level > 100 {
        return CompxResponse::OfflineOrNak;
    }
    let charging = resp.get(6).copied().unwrap_or(0) == 0x01;
    CompxResponse::Battery { level, charging }
}

pub fn classify_compx_response(resp: &[u8]) -> CompxResponse {
    if resp.len() <= CHARGING_FLAG_INDEX {
        return CompxResponse::Unrelated;
    }
    if resp[0] != COMPX_REPORT_ID || resp[1] != COMPX_CMD_GET_BATTERY {
        return CompxResponse::Unrelated;
    }
    if resp.len() >= 17 && resp[..17].iter().copied().fold(0u8, u8::wrapping_add) != 0x55 {
        return CompxResponse::Unrelated;
    }
    if resp[2] != 0x00 {
        return CompxResponse::OfflineOrNak;
    }
    let charging = resp[CHARGING_FLAG_INDEX] != 0;
    let level = resp[BATTERY_LEVEL_INDEX];
    if (level == 0 && !charging) || level > 100 {
        return CompxResponse::OfflineOrNak;
    }
    CompxResponse::Battery { level, charging }
}

pub fn parse_compx_battery_response(resp: &[u8]) -> Option<(u8, bool)> {
    match classify_compx_response(resp) {
        CompxResponse::Battery { level, charging } => Some((level, charging)),
        CompxResponse::OfflineOrNak | CompxResponse::Unrelated => None,
    }
}

pub(crate) fn compx_outcome_to_battery(
    outcome: CompxResponse,
) -> Option<(Option<BatteryLevel>, bool)> {
    match outcome {
        CompxResponse::Battery { level, charging } => Some((BatteryLevel::new(level), charging)),
        CompxResponse::OfflineOrNak => Some((None, false)),
        CompxResponse::Unrelated => None,
    }
}

fn clean_product_name(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if [
        "usb receiver",
        "2.4g wireless receiver",
        "2.4g receiver",
        "wireless receiver",
        "wireless mouse",
        "2.4g mouse",
        "cx 2.4g receiver",
        "cx 2.4g wireless receiver",
        "cx wireless receiver",
        "cx mouse",
    ]
    .iter()
    .any(|g| s.eq_ignore_ascii_case(g))
    {
        return None;
    }
    Some(s.to_string())
}

fn clean_manufacturer_fallback(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_lowercase();
    if lower == "cx"
        || lower.starts_with("cx ")
        || lower.contains("compx")
        || lower.contains("beken")
        || lower.contains("jiangmeng")
    {
        return None;
    }
    Some(format!("{s} Mouse (2.4 GHz)"))
}

fn default_name_for_vid(vid: u16) -> String {
    match vid {
        0x373B => "VXE / ATK Mouse (2.4 GHz)".to_string(),
        _ => "Wireless Mouse (2.4 GHz)".to_string(),
    }
}

fn query_nordic64(device: &HidDevice) -> CompxResponse {
    let req = build_nordic64_battery_request();
    if device.write(&req).is_err() {
        return CompxResponse::Unrelated;
    }
    let mut buf = [0u8; 64];
    for _ in 0..3 {
        buf.fill(0);
        let Some(slice) = hid_read_into(device, &mut buf, 150) else {
            break;
        };
        let res = parse_nordic64_battery_response(slice);
        if res != CompxResponse::Unrelated {
            return res;
        }
    }
    CompxResponse::Unrelated
}

fn query_compx17(device: &HidDevice) -> CompxResponse {
    let req = build_compx_battery_request();

    if device.write(&req).is_ok() {
        let mut buf = [0u8; 64];
        for _ in 0..4 {
            buf.fill(0);
            let Some(slice) = hid_read_into(device, &mut buf, 150) else {
                break;
            };
            let res = classify_compx_response(slice);
            if res != CompxResponse::Unrelated {
                return res;
            }
        }
    }

    if device.send_feature_report(&req).is_ok() {
        let mut fbuf = [0u8; 65];
        fbuf[0] = COMPX_REPORT_ID;
        if let Some(slice) = hid_feature_into(device, &mut fbuf) {
            let res = classify_compx_response(slice);
            if res != CompxResponse::Unrelated {
                return res;
            }
        }
    }

    CompxResponse::Unrelated
}

fn query_interface_with_transport(
    api: &HidApi,
    info: &DeviceInfo,
    transport: CompxTransport,
) -> CompxResponse {
    let Ok(device) = info.open_device(api) else {
        return CompxResponse::Unrelated;
    };
    match transport {
        CompxTransport::Nordic64 => query_nordic64(&device),
        CompxTransport::Compx17 => query_compx17(&device),
    }
}

fn query_interface_battery(api: &HidApi, info: &DeviceInfo) -> (CompxResponse, Option<CompxTransport>) {
    let Ok(device) = info.open_device(api) else {
        return (CompxResponse::Unrelated, None);
    };

    if info.vendor_id() == 0x373B && info.usage_page() == 0xFF05 {
        let nordic = query_nordic64(&device);
        if nordic != CompxResponse::Unrelated {
            return (nordic, Some(CompxTransport::Nordic64));
        }
    }

    let compx = query_compx17(&device);
    if compx != CompxResponse::Unrelated {
        return (compx, Some(CompxTransport::Compx17));
    }

    (CompxResponse::Unrelated, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finalize_checksum(pkt: &mut [u8; 17]) {
        let sum = pkt[0..16].iter().copied().fold(0u8, u8::wrapping_add);
        pkt[16] = 0x55u8.wrapping_sub(sum);
    }

    #[test]
    fn builds_valid_compx_request() {
        let req = build_compx_battery_request();
        assert_eq!(req.len(), 17);
        assert_eq!(req[0], 0x08);
        assert_eq!(req[1], 0x04);
        assert_eq!(req[16], 0x49);
        assert_eq!(req.iter().copied().fold(0u8, u8::wrapping_add), 0x55);
    }

    #[test]
    fn parses_valid_and_nak_compx_responses() {
        let mut resp = [0u8; 17];
        resp[0] = COMPX_REPORT_ID;
        resp[1] = COMPX_CMD_GET_BATTERY;
        resp[2] = 0x00;
        resp[5] = 0x02;
        resp[BATTERY_LEVEL_INDEX] = 85;
        resp[CHARGING_FLAG_INDEX] = 1;
        finalize_checksum(&mut resp);

        assert_eq!(parse_compx_battery_response(&resp), Some((85, true)));

        resp[CHARGING_FLAG_INDEX] = 0;
        finalize_checksum(&mut resp);
        assert_eq!(parse_compx_battery_response(&resp), Some((85, false)));

        // NAK / asleep status byte (e.g., resp[2] == 0x01) is recognized as OfflineOrNak
        resp[2] = 0x01;
        finalize_checksum(&mut resp);
        assert_eq!(classify_compx_response(&resp), CompxResponse::OfflineOrNak);
        assert_eq!(parse_compx_battery_response(&resp), None);

        // Invalid percentage (> 100)
        resp[2] = 0x00;
        resp[BATTERY_LEVEL_INDEX] = 101;
        finalize_checksum(&mut resp);
        assert_eq!(parse_compx_battery_response(&resp), None);

        // Level 0 while not charging -> OfflineOrNak (asleep)
        resp[2] = 0x00;
        resp[5] = 0x00;
        resp[BATTERY_LEVEL_INDEX] = 0;
        resp[CHARGING_FLAG_INDEX] = 0;
        finalize_checksum(&mut resp);
        assert_eq!(classify_compx_response(&resp), CompxResponse::OfflineOrNak);
    }

    #[test]
    fn parses_cx52850p_response_with_zero_byte5() {
        let mut resp = [0u8; 17];
        resp[0] = COMPX_REPORT_ID;
        resp[1] = COMPX_CMD_GET_BATTERY;
        resp[2] = 0x00;
        resp[5] = 0x00;
        resp[BATTERY_LEVEL_INDEX] = 74;
        resp[CHARGING_FLAG_INDEX] = 0;
        finalize_checksum(&mut resp);

        assert_eq!(
            classify_compx_response(&resp),
            CompxResponse::Battery {
                level: 74,
                charging: false
            }
        );
    }

    #[test]
    fn parses_nordic64_vxe_response() {
        let mut resp = [0u8; 64];
        resp[0] = 0x08;
        resp[1] = 0x72;
        resp[6] = 0x00;
        resp[7] = 63;
        assert_eq!(
            parse_nordic64_battery_response(&resp),
            CompxResponse::Battery {
                level: 63,
                charging: false
            }
        );
    }

    #[test]
    fn filters_generic_cx_compx_names() {
        assert_eq!(clean_product_name(Some("2.4G Wireless Receiver")), None);
        assert_eq!(clean_product_name(Some("CX 2.4G Receiver")), None);
        assert_eq!(clean_product_name(Some("CX Mouse")), None);
        assert_eq!(
            clean_product_name(Some("VXE R1 Pro")),
            Some("VXE R1 Pro".to_string())
        );

        assert_eq!(clean_manufacturer_fallback(Some("CX")), None);
        assert_eq!(clean_manufacturer_fallback(Some("CX 2.4G")), None);
        assert_eq!(clean_manufacturer_fallback(Some("CompX")), None);
        assert_eq!(
            clean_manufacturer_fallback(Some("MCHOSE")),
            Some("MCHOSE Mouse (2.4 GHz)".to_string())
        );
        assert_eq!(
            default_name_for_vid(0x3554),
            "Wireless Mouse (2.4 GHz)".to_string()
        );
        assert_eq!(
            default_name_for_vid(0x25A7),
            "Wireless Mouse (2.4 GHz)".to_string()
        );
        assert_eq!(
            default_name_for_vid(0x373B),
            "VXE / ATK Mouse (2.4 GHz)".to_string()
        );
    }

    #[test]
    fn skips_unresponsive_compx_devices_to_avoid_ghosts() {
        assert_eq!(compx_outcome_to_battery(CompxResponse::Unrelated), None);
        assert_eq!(
            compx_outcome_to_battery(CompxResponse::OfflineOrNak),
            Some((None, false))
        );
        assert_eq!(
            compx_outcome_to_battery(CompxResponse::Battery {
                level: 72,
                charging: true
            }),
            Some((BatteryLevel::new(72), true))
        );
    }
}
