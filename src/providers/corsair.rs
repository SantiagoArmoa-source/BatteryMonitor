use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::model::{contains_ci, infer_device_kind, BatteryLevel, ConnectionType, DeviceBattery, DeviceKind};
use crate::providers::hid_hub::{
    deduplicate_by_active_name, group_by_device, hid_read_into, hid_write_read_into,
    physical_device_key, HidProtocolHandler,
};

pub const CORSAIR_VID: u16 = 0x1B1C;

const BRAGI_MARKER: u8 = 0x08;
const BRAGI_CMD_GET_PROPERTY: u8 = 0x02;
const BRAGI_PROP_BATTERY_LEVEL: u8 = 0x0F;
const BRAGI_PROP_BATTERY_STATUS: u8 = 0x10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorsairProtocol {
    LegacyVoid,
    BragiSingle,
    BragiSlipstreamMulti,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorsairBattery {
    Active { level: u8, charging: bool },
    Offline,
}

#[derive(Clone, Copy)]
struct KnownCorsairDevice {
    pid: u16,
    name: &'static str,
    kind: DeviceKind,
    connection: ConnectionType,
    protocol: CorsairProtocol,
}

const KNOWN_CORSAIR_DEVICES: &[KnownCorsairDevice] = &[
    // --- Legacy Headsets (VOID / VOID Pro / VOID Elite / HS70) ---
    KnownCorsairDevice { pid: 0x1B27, name: "Corsair VOID Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::LegacyVoid },
    KnownCorsairDevice { pid: 0x0A14, name: "Corsair VOID Pro Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::LegacyVoid },
    KnownCorsairDevice { pid: 0x0A16, name: "Corsair VOID Pro Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::LegacyVoid },
    KnownCorsairDevice { pid: 0x0A1A, name: "Corsair VOID Pro Wireless SE", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::LegacyVoid },
    KnownCorsairDevice { pid: 0x0A51, name: "Corsair VOID Elite Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::LegacyVoid },
    KnownCorsairDevice { pid: 0x0A55, name: "Corsair VOID Elite Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::LegacyVoid },
    KnownCorsairDevice { pid: 0x0A38, name: "Corsair HS70 Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::LegacyVoid },
    KnownCorsairDevice { pid: 0x0A4F, name: "Corsair HS70 Pro Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::LegacyVoid },
    // --- Bragi Headsets (Virtuoso / HS80) ---
    KnownCorsairDevice { pid: 0x0A3D, name: "Corsair Virtuoso RGB Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A3E, name: "Corsair Virtuoso RGB Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A3F, name: "Corsair Virtuoso RGB Wireless SE", kind: DeviceKind::Headphones, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A40, name: "Corsair Virtuoso RGB Wireless SE", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A5B, name: "Corsair Virtuoso RGB Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A5C, name: "Corsair Virtuoso RGB Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A63, name: "Corsair Virtuoso RGB Wireless XT", kind: DeviceKind::Headphones, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A64, name: "Corsair Virtuoso RGB Wireless XT", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A6B, name: "Corsair HS80 RGB Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A6C, name: "Corsair HS80 RGB Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A96, name: "Corsair HS80 MAX Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x0A97, name: "Corsair HS80 MAX Wireless", kind: DeviceKind::Headphones, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    // --- Bragi Wireless Mice & Slipstream Receivers ---
    KnownCorsairDevice { pid: 0x1B5E, name: "Corsair Harpoon RGB Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B65, name: "Corsair Harpoon RGB Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B4B, name: "Corsair Dark Core RGB", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B51, name: "Corsair Dark Core RGB", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B7E, name: "Corsair Dark Core RGB Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B80, name: "Corsair Dark Core RGB Pro", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B81, name: "Corsair Dark Core RGB Pro SE", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B66, name: "Corsair Ironclaw RGB Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B67, name: "Corsair Ironclaw RGB Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B7B, name: "Corsair Katar Pro Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B96, name: "Corsair Sabre RGB Pro Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B98, name: "Corsair Sabre RGB Pro Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1BC3, name: "Corsair Scimitar Elite Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1BC4, name: "Corsair Scimitar Elite Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1BC7, name: "Corsair M75 Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1BC8, name: "Corsair M75 Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Wired, protocol: CorsairProtocol::BragiSingle },
    KnownCorsairDevice { pid: 0x1B7D, name: "Corsair Slipstream Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSlipstreamMulti },
    KnownCorsairDevice { pid: 0x1B95, name: "Corsair Slipstream Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSlipstreamMulti },
    KnownCorsairDevice { pid: 0x1BA6, name: "Corsair Slipstream Wireless", kind: DeviceKind::Mouse, connection: ConnectionType::Dongle24Ghz, protocol: CorsairProtocol::BragiSlipstreamMulti },
];

pub struct CorsairProvider {
    /// Remembers active Slipstream child devices `(child_id -> (name, kind))` so they
    /// stay visible as sleeping (`level: None`) while their dongle remains connected.
    slipstream_children: Mutex<HashMap<String, (String, DeviceKind)>>,
}

impl CorsairProvider {
    pub fn new() -> Self {
        Self {
            slipstream_children: Mutex::new(HashMap::new()),
        }
    }
}

impl Default for CorsairProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl HidProtocolHandler for CorsairProvider {
    fn matches(&self, info: &DeviceInfo) -> bool {
        if info.vendor_id() != CORSAIR_VID {
            return false;
        }
        if lookup_device(info.product_id()).is_some() {
            return true;
        }
        if info.usage_page() >= 0xFF00 {
            if let Some(prod) = info.product_string() {
                return contains_ci(prod, "wireless") || contains_ci(prod, "slipstream");
            }
        }
        false
    }

    fn poll_devices(&self, api: &HidApi, matched: &[&DeviceInfo]) -> Vec<DeviceBattery> {
        let by_device = group_by_device(matched, |info| {
            (info.product_id(), physical_device_key(info))
        });

        let mut raw_results = Vec::new();
        let mut active_slipstream_prefixes: Vec<String> = Vec::new();
        for ((pid, dev_key), mut interfaces) in by_device {
            let spec = lookup_device(pid);
            let protocol = spec
                .map(|s| s.protocol)
                .unwrap_or(CorsairProtocol::BragiSingle);
            let base_name = spec
                .map(|s| s.name.to_string())
                .or_else(|| {
                    interfaces
                        .iter()
                        .find_map(|i| clean_corsair_name(i.product_string()))
                })
                .unwrap_or_else(|| format!("Corsair Wireless ({pid:04X})"));
            let connection = spec
                .map(|s| s.connection)
                .unwrap_or(ConnectionType::Dongle24Ghz);
            let kind = spec
                .map(|s| s.kind)
                .unwrap_or_else(|| infer_device_kind(&base_name, connection));

            interfaces.sort_by_key(|i| interface_priority(i, protocol));

            match protocol {
                CorsairProtocol::LegacyVoid => {
                    for info in interfaces {
                        let Ok(dev) = info.open_device(api) else {
                            continue;
                        };
                        if let Some(status) = query_legacy_void(&dev) {
                            let (level, charging) = status.into_level_charging();
                            raw_results.push(DeviceBattery {
                                id: format!("corsair-{pid:04x}-{dev_key}"),
                                name: base_name,
                                level,
                                charging,
                                connection,
                                kind,
                            });
                            break;
                        }
                    }
                }
                CorsairProtocol::BragiSingle => {
                    let targets: &[u8] = if connection == ConnectionType::Wired {
                        &[BRAGI_MARKER]
                    } else {
                        &[BRAGI_MARKER | 1, BRAGI_MARKER]
                    };
                    'iface_single: for info in interfaces {
                        let Ok(dev) = info.open_device(api) else {
                            continue;
                        };
                        for &target in targets {
                            if let Some(status) = query_bragi_target(&dev, target) {
                                let (level, charging) = status.into_level_charging();
                                raw_results.push(DeviceBattery {
                                    id: format!("corsair-{pid:04x}-{dev_key}"),
                                    name: base_name,
                                    level,
                                    charging,
                                    connection,
                                    kind,
                                });
                                break 'iface_single;
                            }
                        }
                    }
                }
                CorsairProtocol::BragiSlipstreamMulti => {
                    let prefix = format!("corsair-{pid:04x}-{dev_key}-c");
                    active_slipstream_prefixes.push(prefix);
                    let mut seen_active_ids: HashSet<String> = HashSet::new();

                    for info in interfaces {
                        let Ok(dev) = info.open_device(api) else {
                            continue;
                        };
                        let mut any_found = false;
                        for child in 1u8..=3u8 {
                            let target = BRAGI_MARKER | child;
                            if let Some(CorsairBattery::Active { level, charging }) =
                                query_bragi_target(&dev, target)
                            {
                                any_found = true;
                                let child_id = format!("corsair-{pid:04x}-{dev_key}-c{child}");
                                let child_name = format!("{base_name} #{child}");
                                self.slipstream_children
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .insert(child_id.clone(), (child_name.clone(), kind));
                                seen_active_ids.insert(child_id.clone());
                                raw_results.push(DeviceBattery {
                                    id: child_id,
                                    name: child_name,
                                    level: BatteryLevel::new(level),
                                    charging,
                                    connection: ConnectionType::Dongle24Ghz,
                                    kind,
                                });
                            }
                        }
                        if any_found {
                            break;
                        }
                    }

                    // Emit previously detected Slipstream children as sleeping when inactive.
                    let children_guard = self
                        .slipstream_children
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    for child in 1u8..=3u8 {
                        let child_id = format!("corsair-{pid:04x}-{dev_key}-c{child}");
                        if seen_active_ids.contains(&child_id) {
                            continue;
                        }
                        if let Some((saved_name, saved_kind)) = children_guard.get(&child_id) {
                            raw_results.push(DeviceBattery {
                                id: child_id,
                                name: saved_name.clone(),
                                level: None,
                                charging: false,
                                connection: ConnectionType::Dongle24Ghz,
                                kind: *saved_kind,
                            });
                        }
                    }
                }
            }
        }

        // Purge Slipstream children whose physical dongle is no longer connected.
        self.slipstream_children
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, _| active_slipstream_prefixes.iter().any(|p| id.starts_with(p)));

        deduplicate_by_active_name(raw_results)
    }
}

impl CorsairBattery {
    fn into_level_charging(self) -> (Option<BatteryLevel>, bool) {
        match self {
            CorsairBattery::Active { level, charging } => (BatteryLevel::new(level), charging),
            CorsairBattery::Offline => (None, false),
        }
    }
}

fn lookup_device(pid: u16) -> Option<&'static KnownCorsairDevice> {
    KNOWN_CORSAIR_DEVICES.iter().find(|d| d.pid == pid)
}

fn interface_priority(info: &DeviceInfo, protocol: CorsairProtocol) -> u8 {
    let is_vendor = info.usage_page() >= 0xFF00;
    match protocol {
        CorsairProtocol::LegacyVoid => {
            if is_vendor {
                0
            } else {
                1
            }
        }
        CorsairProtocol::BragiSingle | CorsairProtocol::BragiSlipstreamMulti => {
            match (info.interface_number() == 1, is_vendor) {
                (true, true) => 0,
                (false, true) => 1,
                (true, false) => 2,
                (false, false) => 3,
            }
        }
    }
}

fn clean_corsair_name(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    let cleaned = s.trim_end_matches(" Dongle").trim_end_matches(" Receiver").trim();
    if cleaned.to_lowercase().starts_with("corsair") {
        Some(cleaned.to_string())
    } else {
        Some(format!("Corsair {cleaned}"))
    }
}

fn query_legacy_void(dev: &HidDevice) -> Option<CorsairBattery> {
    let mut req = [0u8; 64];
    req[0] = 0xC9;
    req[1] = 0x64;
    let mut buf = [0u8; 64];
    let slice = hid_write_read_into(dev, &req, &mut buf, 180)?;
    parse_legacy_void_response(slice)
}

pub fn parse_legacy_void_response(resp: &[u8]) -> Option<CorsairBattery> {
    if resp.len() < 5 {
        return None;
    }
    // HeadsetControl corsair_void.cpp:
    // resp[0] == 0x64 or 0x00/0xC9 depending on OS report ID stripping;
    // resp[4] == status (0 = disconnected, 1/2 = discharging, 4/5 = charging),
    // resp[2] == level (bit 0x80 also indicates charging on VOID Pro/Elite).
    let status = resp[4];
    if status == 0x00 {
        return Some(CorsairBattery::Offline);
    }
    let raw_level = resp[2];
    let charging = matches!(status, 0x04 | 0x05) || (raw_level & 0x80) != 0;
    let level = (raw_level & 0x7F).min(100);
    Some(CorsairBattery::Active { level, charging })
}

pub fn build_bragi_get_property(target: u8, property_id: u8) -> [u8; 65] {
    let mut pkt = [0u8; 65];
    pkt[0] = 0x00; // HID Report ID
    pkt[1] = target; // 0x08 direct/dongle, 0x09..0x0B Slipstream child 1..3
    pkt[2] = BRAGI_CMD_GET_PROPERTY;
    pkt[3] = property_id;
    pkt
}

pub fn parse_bragi_property_u16(resp: &[u8]) -> Option<u16> {
    // Response: [0]=channel/0x00, [1]=0x02 (echo GET_PROPERTY), [2]=status (0x00=OK), [3..5]=LE u16
    if resp.len() < 5 || resp[1] != BRAGI_CMD_GET_PROPERTY {
        return None;
    }
    if resp[2] != 0x00 {
        return None;
    }
    Some(u16::from_le_bytes([resp[3], resp[4]]))
}

pub fn bragi_raw_level_to_percent(raw: u16) -> Option<u8> {
    if raw > 1000 {
        return None;
    }
    // Bragi property 0x0F reports tenths of a percent (0..=1000)
    Some(((raw + 5) / 10).min(100) as u8)
}

fn bragi_target_matches(byte: u8, expected_target: u8) -> bool {
    byte == 0x00
        || byte == expected_target
        || (expected_target > BRAGI_MARKER && byte == (expected_target & 0x07))
}

/// Validates Bragi response target/channel and optional echoed property ID before parsing
/// the little-endian `u16` payload.
pub fn parse_bragi_property_u16_for(
    resp: &[u8],
    expected_target: u8,
    expected_prop_id: u8,
) -> Option<u16> {
    let body = if resp.len() >= 6
        && resp[0] == 0x00
        && resp[1] == expected_target
        && resp[2] == BRAGI_CMD_GET_PROPERTY
    {
        &resp[1..]
    } else {
        resp
    };

    if body.len() < 5
        || !bragi_target_matches(body[0], expected_target)
        || body[1] != BRAGI_CMD_GET_PROPERTY
    {
        return None;
    }

    if body[2] == 0x00 {
        return parse_bragi_property_u16(body);
    }

    if body[2] == expected_prop_id && body.len() >= 6 && body[3] == 0x00 {
        return Some(u16::from_le_bytes([body[4], body[5]]));
    }

    None
}

fn send_bragi_get_property(dev: &HidDevice, target: u8, prop_id: u8) -> Option<u16> {
    // Drain stale input reports before sending a new Bragi GET_PROPERTY request.
    let mut drain_buf = [0u8; 65];
    for _ in 0..8 {
        if hid_read_into(dev, &mut drain_buf, 1).is_none() {
            break;
        }
    }

    let req = build_bragi_get_property(target, prop_id);
    if dev.write(&req).is_err() {
        return None;
    }
    let mut buf = [0u8; 65];
    for _ in 0..4 {
        let Some(slice) = hid_read_into(dev, &mut buf, 120) else {
            break;
        };
        if let Some(val) = parse_bragi_property_u16_for(slice, target, prop_id) {
            return Some(val);
        }
    }
    None
}

fn query_bragi_target(dev: &HidDevice, target: u8) -> Option<CorsairBattery> {
    let raw_level = send_bragi_get_property(dev, target, BRAGI_PROP_BATTERY_LEVEL)?;
    let level = bragi_raw_level_to_percent(raw_level)?;

    let charging = match send_bragi_get_property(dev, target, BRAGI_PROP_BATTERY_STATUS) {
        Some(st) => matches!(st & 0xFF, 2 | 3), // 1=discharging, 2=charging, 3=charged
        None => false,
    };

    if raw_level == 0 && !charging {
        return Some(CorsairBattery::Offline);
    }

    Some(CorsairBattery::Active { level, charging })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_legacy_corsair_void_packets() {
        // Offline (status byte 4 == 0x00)
        assert_eq!(
            parse_legacy_void_response(&[0x64, 0x00, 0x00, 0x00, 0x00]),
            Some(CorsairBattery::Offline)
        );
        // Discharging 73%
        assert_eq!(
            parse_legacy_void_response(&[0x64, 0x00, 73, 0x00, 0x01]),
            Some(CorsairBattery::Active {
                level: 73,
                charging: false
            })
        );
        // Charging 85% with bit 0x80 set and status 0x04
        assert_eq!(
            parse_legacy_void_response(&[0x64, 0x00, 0x80 | 85, 0x00, 0x04]),
            Some(CorsairBattery::Active {
                level: 85,
                charging: true
            })
        );
    }

    #[test]
    fn builds_and_parses_bragi_battery_packets() {
        let req = build_bragi_get_property(0x09, BRAGI_PROP_BATTERY_LEVEL);
        assert_eq!(req[0], 0x00);
        assert_eq!(req[1], 0x09);
        assert_eq!(req[2], 0x02);
        assert_eq!(req[3], 0x0F);

        // 850 (85.0%) encoded as LE u16 -> [0x52, 0x03]
        let le = 850u16.to_le_bytes();
        let resp = [0x00, 0x02, 0x00, le[0], le[1], 0x00];
        let raw = parse_bragi_property_u16(&resp).unwrap();
        assert_eq!(raw, 850);
        assert_eq!(bragi_raw_level_to_percent(raw), Some(85));

        // Error status byte (resp[2] == 0x05 unsupported/offline) -> None
        let err_resp = [0x00, 0x02, 0x05, 0x00, 0x00];
        assert_eq!(parse_bragi_property_u16(&err_resp), None);

        // Target echo validation: matching target passes, mismatched target fails
        let child1_resp = [0x09, 0x02, 0x00, le[0], le[1], 0x00];
        assert_eq!(
            parse_bragi_property_u16_for(&child1_resp, 0x09, BRAGI_PROP_BATTERY_LEVEL),
            Some(850)
        );
        assert_eq!(
            parse_bragi_property_u16_for(&child1_resp, 0x0A, BRAGI_PROP_BATTERY_LEVEL),
            None
        );

        // Echoed property ID validation
        let echoed_prop_resp = [0x09, 0x02, BRAGI_PROP_BATTERY_LEVEL, 0x00, le[0], le[1]];
        assert_eq!(
            parse_bragi_property_u16_for(&echoed_prop_resp, 0x09, BRAGI_PROP_BATTERY_LEVEL),
            Some(850)
        );
        assert_eq!(
            parse_bragi_property_u16_for(&echoed_prop_resp, 0x09, BRAGI_PROP_BATTERY_STATUS),
            None
        );
    }
}
