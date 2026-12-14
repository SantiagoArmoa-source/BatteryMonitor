use std::thread;
use std::time::Duration;

use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::model::{contains_ci, BatteryLevel, ConnectionType, DeviceBattery, DeviceKind};
use crate::providers::hid_hub::{
    deduplicate_by_active_name, group_by_device, hid_feature_into, hid_read_into,
    physical_device_key, HidProtocolHandler,
};

/// Attack Shark X11 (0x1D57:0xFA60 dongle / 0xFA55 wired) and Ajazz AJ-series
/// 64-byte vendor HID protocol (`Report ID 0x05`, `Cmd 0x40`, checksum = sum(1..63) mod 256).
pub const OEM_CMD40_VIDS: [u16; 2] = [0x1D57, 0x3151];

const REPORT_ID_OEM64: u8 = 0x05;
const CMD_GET_BATTERY: u8 = 0x40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OemMouseBattery {
    Active { level: u8, charging: bool },
    Offline,
}

#[derive(Clone, Copy)]
struct KnownOemMouse {
    vid: u16,
    pid: u16,
    name: &'static str,
    connection: ConnectionType,
}

const KNOWN_OEM_MICE: &[KnownOemMouse] = &[
    KnownOemMouse {
        vid: 0x1D57,
        pid: 0xFA60,
        name: "Attack Shark X11",
        connection: ConnectionType::Dongle24Ghz,
    },
    KnownOemMouse {
        vid: 0x1D57,
        pid: 0xFA55,
        name: "Attack Shark X11",
        connection: ConnectionType::Wired,
    },
];

pub struct OemMiceProvider;

impl OemMiceProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for OemMiceProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl HidProtocolHandler for OemMiceProvider {
    fn matches(&self, info: &DeviceInfo) -> bool {
        if info.usage_page() < 0xFF00 {
            return false;
        }
        if lookup_known(info.vendor_id(), info.product_id()).is_some() {
            return true;
        }
        if OEM_CMD40_VIDS.contains(&info.vendor_id()) {
            return true;
        }
        if let Some(prod) = info.product_string() {
            return contains_ci(prod, "attack shark")
                || contains_ci(prod, "ajazz")
                || contains_ci(prod, "aj159")
                || contains_ci(prod, "aj199")
                || contains_ci(prod, "aj339");
        }
        false
    }

    fn poll_devices(&self, api: &HidApi, matched: &[&DeviceInfo]) -> Vec<DeviceBattery> {
        let by_device = group_by_device(matched, |info| {
            (info.vendor_id(), info.product_id(), physical_device_key(info))
        });

        let mut raw_results = Vec::new();
        for ((vid, pid, dev_key), mut interfaces) in by_device {
            interfaces.sort_by_key(|i| if i.usage_page() == 0xFF00 { 0 } else { 1 });

            let known = lookup_known(vid, pid);
            let display_name = known
                .map(|m| m.name.to_string())
                .or_else(|| {
                    interfaces
                        .iter()
                        .find_map(|i| clean_oem_name(i.product_string()))
                })
                .unwrap_or_else(|| format!("Wireless Mouse ({vid:04X}:{pid:04X})"));

            let connection = known
                .map(|m| m.connection)
                .unwrap_or(ConnectionType::Dongle24Ghz);

            let mut queried: Option<OemMouseBattery> = None;
            for info in interfaces {
                let Ok(dev) = info.open_device(api) else {
                    continue;
                };
                if let Some(status) = query_oem64_battery(&dev) {
                    queried = Some(status);
                    break;
                }
            }

            // Only emit dynamically matched devices if they actually answered the 0x05/0x40 protocol
            // (known PIDs like Attack Shark X11 are always shown, displaying "En reposo" when asleep).
            if queried.is_none() && known.is_none() {
                continue;
            }

            let (level, charging) = match queried {
                Some(OemMouseBattery::Active { level, charging }) => {
                    (BatteryLevel::new(level), charging)
                }
                Some(OemMouseBattery::Offline) | None => (None, false),
            };

            raw_results.push(DeviceBattery {
                id: format!("oem-{vid:04x}-{pid:04x}-{dev_key}"),
                name: display_name,
                level,
                charging,
                connection,
                kind: DeviceKind::Mouse,
            });
        }

        deduplicate_by_active_name(raw_results)
    }
}

fn lookup_known(vid: u16, pid: u16) -> Option<&'static KnownOemMouse> {
    KNOWN_OEM_MICE
        .iter()
        .find(|m| m.vid == vid && m.pid == pid)
}

fn clean_oem_name(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if [
        "usb receiver",
        "2.4g wireless receiver",
        "2.4g receiver",
        "wireless mouse",
    ]
    .iter()
    .any(|g| s.eq_ignore_ascii_case(g))
    {
        return None;
    }
    Some(s.to_string())
}

pub fn build_oem64_battery_request() -> [u8; 64] {
    let mut pkt = [0u8; 64];
    pkt[0] = REPORT_ID_OEM64;
    pkt[1] = CMD_GET_BATTERY;
    pkt[63] = compute_oem64_checksum(&pkt);
    pkt
}

pub fn compute_oem64_checksum(pkt: &[u8; 64]) -> u8 {
    pkt[1..63].iter().copied().fold(0u8, u8::wrapping_add)
}

pub fn parse_oem64_battery_response(resp: &[u8]) -> Option<OemMouseBattery> {
    if resp.len() < 6 || resp[0] != REPORT_ID_OEM64 || resp[1] != CMD_GET_BATTERY {
        return None;
    }
    if resp.len() >= 64 {
        let sum = resp[1..63].iter().copied().fold(0u8, u8::wrapping_add);
        if resp[63] != sum && resp[63] != 0 {
            return None;
        }
    }
    let raw = resp[4];
    if raw == 0xFF || raw == 0x00 {
        return Some(OemMouseBattery::Offline);
    }
    if raw > 100 {
        return None;
    }
    let charging = resp[5] == 0x01;
    Some(OemMouseBattery::Active {
        level: raw,
        charging,
    })
}

fn query_oem64_battery(dev: &HidDevice) -> Option<OemMouseBattery> {
    let req = build_oem64_battery_request();

    // Try Feature Report first (standard on Attack Shark X11 / Ajazz AJ-series)
    if dev.send_feature_report(&req).is_ok() {
        let mut fbuf = [0u8; 65];
        let mut saw_zero_offline = false;
        for attempt in 0..3u64 {
            thread::sleep(Duration::from_millis(20 + attempt * 15));
            fbuf.fill(0);
            fbuf[0] = REPORT_ID_OEM64;
            if let Some(slice) = hid_feature_into(dev, &mut fbuf) {
                if let Some(parsed) = parse_oem64_battery_response(slice) {
                    match parsed {
                        OemMouseBattery::Active { .. } => return Some(parsed),
                        OemMouseBattery::Offline => {
                            if slice.get(4).copied() == Some(0xFF) {
                                return Some(OemMouseBattery::Offline);
                            }
                            saw_zero_offline = true;
                        }
                    }
                }
            }
        }
        if saw_zero_offline {
            return Some(OemMouseBattery::Offline);
        }
    }

    // Fallback to Output + Input Report
    if dev.write(&req).is_ok() {
        let mut buf = [0u8; 64];
        for _ in 0..3 {
            let Some(slice) = hid_read_into(dev, &mut buf, 150) else {
                break;
            };
            if let Some(parsed) = parse_oem64_battery_response(slice) {
                return Some(parsed);
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses_oem64_cmd40_packets() {
        let req = build_oem64_battery_request();
        assert_eq!(req[0], 0x05);
        assert_eq!(req[1], 0x40);
        assert_eq!(req[63], 0x40);

        let mut resp = [0u8; 64];
        resp[0] = 0x05;
        resp[1] = 0x40;
        resp[3] = 0x01;
        resp[4] = 77;
        resp[5] = 0x01;
        resp[63] = compute_oem64_checksum(&resp);

        assert_eq!(
            parse_oem64_battery_response(&resp),
            Some(OemMouseBattery::Active {
                level: 77,
                charging: true
            })
        );

        // 0xFF indicates wireless mouse offline/asleep
        resp[4] = 0xFF;
        resp[5] = 0x00;
        resp[63] = compute_oem64_checksum(&resp);
        assert_eq!(
            parse_oem64_battery_response(&resp),
            Some(OemMouseBattery::Offline)
        );
    }
}
