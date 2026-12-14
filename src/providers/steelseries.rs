use std::collections::HashSet;
use std::sync::Mutex;

use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::model::{BatteryLevel, ConnectionType, DeviceBattery, DeviceKind};
use crate::providers::hid_hub::{
    deduplicate_by_active_name, group_by_device, hid_write_read_into, physical_device_key,
    HidProtocolHandler,
};

pub const STEELSERIES_VID: u16 = 0x1038;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteelSeriesProtocol {
    Arctis7,
    Arctis1,
    Arctis9,
    ArctisPro,
    ArctisNova7,
    ArctisNovaPro,
    MouseModern { cmd: u8 },
    MouseRival650,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteelSeriesBattery {
    Active { level: u8, charging: bool },
    Offline,
}

#[derive(Clone, Copy)]
struct KnownSteelSeriesDevice {
    pid: u16,
    name: &'static str,
    kind: DeviceKind,
    connection: ConnectionType,
    protocol: SteelSeriesProtocol,
    preferred_interface: Option<i32>,
}

const KNOWN_STEELSERIES_DEVICES: &[KnownSteelSeriesDevice] = &[
    // --- Headsets (Sapd/HeadsetControl & Linux hid-steelseries) ---
    KnownSteelSeriesDevice {
        pid: 0x1260,
        name: "SteelSeries Arctis 7",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::Arctis7,
        preferred_interface: Some(5),
    },
    KnownSteelSeriesDevice {
        pid: 0x12AD,
        name: "SteelSeries Arctis 7 (2019)",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::Arctis7,
        preferred_interface: Some(5),
    },
    KnownSteelSeriesDevice {
        pid: 0x12B3,
        name: "SteelSeries Arctis 1 Wireless",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::Arctis1,
        preferred_interface: Some(5),
    },
    KnownSteelSeriesDevice {
        pid: 0x12B6,
        name: "SteelSeries Arctis 1 Wireless Xbox",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::Arctis1,
        preferred_interface: Some(5),
    },
    KnownSteelSeriesDevice {
        pid: 0x12D5,
        name: "SteelSeries Arctis 7P",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::Arctis1,
        preferred_interface: Some(5),
    },
    KnownSteelSeriesDevice {
        pid: 0x12D7,
        name: "SteelSeries Arctis 7X",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::Arctis1,
        preferred_interface: Some(5),
    },
    KnownSteelSeriesDevice {
        pid: 0x12C2,
        name: "SteelSeries Arctis 9",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::Arctis9,
        preferred_interface: Some(0),
    },
    KnownSteelSeriesDevice {
        pid: 0x1290,
        name: "SteelSeries Arctis Pro Wireless",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisPro,
        preferred_interface: Some(0),
    },
    KnownSteelSeriesDevice {
        pid: 0x220E,
        name: "SteelSeries Arctis 7+",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x2212,
        name: "SteelSeries Arctis 7P+",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x2216,
        name: "SteelSeries Arctis 7X+",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x2202,
        name: "SteelSeries Arctis Nova 7",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x2206,
        name: "SteelSeries Arctis Nova 7X",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x220A,
        name: "SteelSeries Arctis Nova 7P",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x223A,
        name: "SteelSeries Arctis Nova 7 Diablo IV",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x2258,
        name: "SteelSeries Arctis Nova 7 Dragon",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x2232,
        name: "SteelSeries Arctis Nova 5",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x2253,
        name: "SteelSeries Arctis Nova 5X",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x2255,
        name: "SteelSeries Arctis Nova 5P",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNova7,
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x12E0,
        name: "SteelSeries Arctis Nova Pro Wireless",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNovaPro,
        preferred_interface: Some(4),
    },
    KnownSteelSeriesDevice {
        pid: 0x12E5,
        name: "SteelSeries Arctis Nova Pro Wireless Xbox",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::ArctisNovaPro,
        preferred_interface: Some(4),
    },
    // --- Wireless Mice (yurtemre7/steel-mouse & flozz/rivalcfg) ---
    KnownSteelSeriesDevice {
        pid: 0x1838,
        name: "SteelSeries Aerox 3 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0xD2 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x183A,
        name: "SteelSeries Aerox 3 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Wired,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0x92 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x1836,
        name: "SteelSeries Aerox 3 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0xD2 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x1839,
        name: "SteelSeries Aerox 3 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Wired,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0x92 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x1852,
        name: "SteelSeries Aerox 5 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0xD2 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x1854,
        name: "SteelSeries Aerox 5 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Wired,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0x92 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x1856,
        name: "SteelSeries Aerox 5 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0xD2 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x1858,
        name: "SteelSeries Aerox 5 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Wired,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0x92 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x185A,
        name: "SteelSeries Aerox 9 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0xD2 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x185C,
        name: "SteelSeries Aerox 9 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Wired,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0x92 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x1842,
        name: "SteelSeries Prime Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0xD2 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x1840,
        name: "SteelSeries Prime Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Wired,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0x92 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x184C,
        name: "SteelSeries Prime Mini Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0xD2 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x184A,
        name: "SteelSeries Prime Mini Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Wired,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0x92 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x1830,
        name: "SteelSeries Rival 3 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::MouseModern { cmd: 0xD2 },
        preferred_interface: Some(3),
    },
    KnownSteelSeriesDevice {
        pid: 0x1826,
        name: "SteelSeries Rival 650 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Dongle24Ghz,
        protocol: SteelSeriesProtocol::MouseRival650,
        preferred_interface: Some(0),
    },
    KnownSteelSeriesDevice {
        pid: 0x182B,
        name: "SteelSeries Rival 650 Wireless",
        kind: DeviceKind::Mouse,
        connection: ConnectionType::Wired,
        protocol: SteelSeriesProtocol::MouseRival650,
        preferred_interface: Some(0),
    },
];

pub struct SteelSeriesProvider {
    /// Remembers `(pid, dev_key)` IDs that have reported a direct percentage (`> 21`)
    /// so subsequent readings `<= 21` are interpreted literally instead of 1..=21 stepped buckets.
    direct_pct_devices: Mutex<HashSet<String>>,
}

impl SteelSeriesProvider {
    pub fn new() -> Self {
        Self {
            direct_pct_devices: Mutex::new(HashSet::new()),
        }
    }
}

impl Default for SteelSeriesProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl HidProtocolHandler for SteelSeriesProvider {
    fn matches(&self, info: &DeviceInfo) -> bool {
        info.vendor_id() == STEELSERIES_VID && lookup_device(info.product_id()).is_some()
    }

    fn poll_devices(&self, api: &HidApi, matched: &[&DeviceInfo]) -> Vec<DeviceBattery> {
        let by_device = group_by_device(matched, |info| {
            (info.product_id(), physical_device_key(info))
        });

        let mut raw_results = Vec::new();
        for ((pid, dev_key), mut interfaces) in by_device {
            let Some(spec) = lookup_device(pid) else {
                continue;
            };

            interfaces.sort_by_key(|i| interface_priority(i, spec.preferred_interface));

            let device_id = format!("steelseries-{pid:04x}-{dev_key}");
            let is_direct = self
                .direct_pct_devices
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&device_id);
            let mut saw_direct_pct = false;

            let mut queried: Option<SteelSeriesBattery> = None;
            for info in interfaces {
                let Ok(dev) = info.open_device(api) else {
                    continue;
                };
                if let Some(status) =
                    query_protocol(&dev, spec.protocol, is_direct, &mut saw_direct_pct)
                {
                    queried = Some(status);
                    break;
                }
            }

            if saw_direct_pct && !is_direct {
                self.direct_pct_devices
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(device_id.clone());
            }

            let (level, charging) = match queried {
                Some(SteelSeriesBattery::Active { level, charging }) => {
                    (BatteryLevel::new(level), charging)
                }
                Some(SteelSeriesBattery::Offline) | None => (None, false),
            };

            raw_results.push(DeviceBattery {
                id: device_id,
                name: spec.name.to_string(),
                level,
                charging,
                connection: spec.connection,
                kind: spec.kind,
            });
        }

        deduplicate_by_active_name(raw_results)
    }
}

fn lookup_device(pid: u16) -> Option<&'static KnownSteelSeriesDevice> {
    KNOWN_STEELSERIES_DEVICES.iter().find(|d| d.pid == pid)
}

fn interface_priority(info: &DeviceInfo, preferred_iface: Option<i32>) -> u8 {
    let is_vendor = info.usage_page() >= 0xFF00;
    let matches_iface = preferred_iface == Some(info.interface_number());
    match (matches_iface, is_vendor) {
        (true, true) => 0,
        (true, false) => 1,
        (false, true) => 2,
        (false, false) => 3,
    }
}

fn query_protocol(
    dev: &HidDevice,
    protocol: SteelSeriesProtocol,
    direct_pct: bool,
    saw_direct_pct: &mut bool,
) -> Option<SteelSeriesBattery> {
    let mut buf = [0u8; 64];
    match protocol {
        SteelSeriesProtocol::Arctis7 => {
            // Check connection status: [0x06, 0x14] -> resp[2] == 0x03
            let mut status_req = [0u8; 32];
            status_req[0] = 0x06;
            status_req[1] = 0x14;
            let status_resp = hid_write_read_into(dev, &status_req, &mut buf, 180)?;
            if !parse_arctis7_connected(status_resp) {
                return Some(SteelSeriesBattery::Offline);
            }

            let mut bat_req = [0u8; 32];
            bat_req[0] = 0x06;
            bat_req[1] = 0x18;
            let bat_resp = hid_write_read_into(dev, &bat_req, &mut buf, 180)?;
            parse_arctis7_battery(bat_resp)
        }
        SteelSeriesProtocol::Arctis1 => {
            let mut req = [0u8; 32];
            req[0] = 0x06;
            req[1] = 0x12;
            let resp = hid_write_read_into(dev, &req, &mut buf, 180)?;
            parse_arctis1_battery(resp)
        }
        SteelSeriesProtocol::Arctis9 => {
            let mut req = [0u8; 32];
            req[0] = 0x00;
            req[1] = 0x20;
            let resp = hid_write_read_into(dev, &req, &mut buf, 180)?;
            parse_arctis9_battery(resp)
        }
        SteelSeriesProtocol::ArctisPro => {
            let mut status_req = [0u8; 32];
            status_req[0] = 0x41;
            status_req[1] = 0xAA;
            let status_resp = hid_write_read_into(dev, &status_req, &mut buf, 180)?;
            if status_resp.first().copied().unwrap_or(0) != 0x04 {
                return Some(SteelSeriesBattery::Offline);
            }
            let mut bat_req = [0u8; 32];
            bat_req[0] = 0x40;
            bat_req[1] = 0xAA;
            let bat_resp = hid_write_read_into(dev, &bat_req, &mut buf, 180)?;
            parse_arctis_pro_battery(bat_resp)
        }
        SteelSeriesProtocol::ArctisNova7 => {
            let mut req = [0u8; 65];
            req[0] = 0x00;
            req[1] = 0xB0;
            let resp = hid_write_read_into(dev, &req, &mut buf, 180)?;
            parse_nova7_battery(resp)
        }
        SteelSeriesProtocol::ArctisNovaPro => {
            let mut req = [0u8; 65];
            req[0] = 0x06;
            req[1] = 0xB0;
            let resp = hid_write_read_into(dev, &req, &mut buf, 180)?;
            parse_nova_pro_battery(resp)
        }
        SteelSeriesProtocol::MouseModern { cmd } => {
            let mut req = [0u8; 65];
            req[0] = 0x00;
            req[1] = cmd;
            if let Some(resp) = hid_write_read_into(dev, &req, &mut buf, 180) {
                if let Some(parsed) = parse_modern_mouse_battery_mode(resp, cmd, direct_pct) {
                    if resp.len() >= 2 && resp[1] != 0x00 {
                        let raw = resp[1] & 0x7F;
                        if raw > 21 && raw <= 100 {
                            *saw_direct_pct = true;
                        }
                    }
                    return Some(parsed);
                }
            }
            // Fallback to alternate command (0x92 <-> 0xD2) in case of firmware/PID revision
            let alt = if cmd == 0xD2 { 0x92 } else { 0xD2 };
            req[1] = alt;
            let resp = hid_write_read_into(dev, &req, &mut buf, 180)?;
            let parsed = parse_modern_mouse_battery_mode(resp, alt, direct_pct)?;
            if resp.len() >= 2 && resp[1] != 0x00 {
                let raw = resp[1] & 0x7F;
                if raw > 21 && raw <= 100 {
                    *saw_direct_pct = true;
                }
            }
            Some(parsed)
        }
        SteelSeriesProtocol::MouseRival650 => {
            let mut req = [0u8; 65];
            req[0] = 0x00;
            req[1] = 0xAA;
            req[2] = 0x01;
            let resp = hid_write_read_into(dev, &req, &mut buf, 180)?;
            parse_rival650_battery(resp)
        }
    }
}

pub fn parse_arctis7_connected(resp: &[u8]) -> bool {
    resp.len() >= 3 && resp[2] == 0x03
}

pub fn parse_arctis7_battery(resp: &[u8]) -> Option<SteelSeriesBattery> {
    if resp.len() < 3 {
        return None;
    }
    let level = resp[2];
    if level > 100 {
        return None;
    }
    Some(SteelSeriesBattery::Active {
        level,
        charging: false,
    })
}

pub fn parse_arctis1_battery(resp: &[u8]) -> Option<SteelSeriesBattery> {
    if resp.len() < 4 || resp[0] != 0x06 || resp[1] != 0x12 {
        return None;
    }
    if resp[2] == 0x00 {
        return Some(SteelSeriesBattery::Offline);
    }
    let level = resp[3];
    if level > 100 {
        return None;
    }
    let charging = resp.get(4).copied().unwrap_or(0) == 0x01;
    Some(SteelSeriesBattery::Active { level, charging })
}

pub fn parse_arctis9_battery(resp: &[u8]) -> Option<SteelSeriesBattery> {
    if resp.len() < 5 {
        return None;
    }
    if resp[1] == 0x00 {
        return Some(SteelSeriesBattery::Offline);
    }
    // HeadsetControl Arctis 9 range: 0x64 (100) = 0% .. 0x9A (154) = 100%
    const MIN_RAW: u16 = 0x64;
    const MAX_RAW: u16 = 0x9A;
    let raw = resp[3] as u16;
    let clamped = raw.clamp(MIN_RAW, MAX_RAW);
    let pct = (((clamped - MIN_RAW) * 100) / (MAX_RAW - MIN_RAW)).min(100) as u8;
    let charging = resp[4] == 0x01;
    Some(SteelSeriesBattery::Active {
        level: pct,
        charging,
    })
}

pub fn parse_arctis_pro_battery(resp: &[u8]) -> Option<SteelSeriesBattery> {
    let bars = *resp.first()?;
    if bars > 4 {
        return None;
    }
    Some(SteelSeriesBattery::Active {
        level: bars * 25,
        charging: false,
    })
}

pub fn parse_nova7_battery(resp: &[u8]) -> Option<SteelSeriesBattery> {
    // Allow either [0xB0, online, level, charging, ...] or [0x00, 0xB0, online, level, charging, ...]
    let payload = if resp.first().copied() == Some(0xB0) {
        resp
    } else if resp.len() >= 5 && resp[1] == 0xB0 {
        &resp[1..]
    } else {
        return None;
    };

    if payload.len() < 4 {
        return None;
    }

    let online = payload[1];
    // 0x00 / 0x02 = headset powered off / disconnected; 0x03 (or 0x01) = connected
    if online == 0x00 || online == 0x02 {
        return Some(SteelSeriesBattery::Offline);
    }

    let raw_level = payload[2];
    let level = if raw_level <= 4 {
        raw_level * 25
    } else if raw_level <= 100 {
        raw_level
    } else {
        return None;
    };

    let chg_status = payload[3];
    let charging = chg_status == 0x01 || chg_status == 0x03;
    Some(SteelSeriesBattery::Active { level, charging })
}

pub fn parse_nova_pro_battery(resp: &[u8]) -> Option<SteelSeriesBattery> {
    if resp.len() < 16 || resp[0] != 0x06 || resp[1] != 0xB0 {
        return None;
    }
    let conn = resp[15];
    // 0x08 = connected wirelessly, 0x01 = cable/charging, 0x02 / 0x00 = disconnected
    if conn == 0x00 || conn == 0x02 {
        return Some(SteelSeriesBattery::Offline);
    }
    let raw = resp[6];
    let level = if raw <= 8 {
        ((raw as u16 * 100 + 4) / 8).min(100) as u8
    } else if raw <= 100 {
        raw
    } else {
        return None;
    };
    let charging = conn == 0x01;
    Some(SteelSeriesBattery::Active { level, charging })
}

pub fn parse_modern_mouse_battery_mode(
    resp: &[u8],
    expected_cmd: u8,
    direct_pct: bool,
) -> Option<SteelSeriesBattery> {
    if resp.len() < 2 || resp[0] != expected_cmd {
        return None;
    }
    let val = resp[1];
    if val == 0x00 {
        return Some(SteelSeriesBattery::Offline);
    }
    let charging = (val & 0x80) != 0;
    let raw = val & 0x7F;
    let level = if direct_pct {
        if raw <= 100 {
            raw
        } else {
            return None;
        }
    } else if (1..=21).contains(&raw) {
        ((raw - 1) * 5).min(100)
    } else if raw <= 100 {
        raw
    } else {
        return None;
    };
    Some(SteelSeriesBattery::Active { level, charging })
}

pub fn parse_modern_mouse_battery(resp: &[u8], expected_cmd: u8) -> Option<SteelSeriesBattery> {
    parse_modern_mouse_battery_mode(resp, expected_cmd, false)
}

pub fn parse_rival650_battery(resp: &[u8]) -> Option<SteelSeriesBattery> {
    if resp.is_empty() {
        return None;
    }
    let raw = if resp.len() >= 2 && resp[0] == 0xAA {
        resp[1]
    } else {
        resp[0]
    };
    if raw == 0 {
        return Some(SteelSeriesBattery::Offline);
    }
    if raw > 100 {
        return None;
    }
    Some(SteelSeriesBattery::Active {
        level: raw,
        charging: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_arctis_headset_families() {
        // Arctis 7
        assert!(parse_arctis7_connected(&[0x06, 0x14, 0x03]));
        assert!(!parse_arctis7_connected(&[0x06, 0x14, 0x01]));
        assert_eq!(
            parse_arctis7_battery(&[0x06, 0x18, 78]),
            Some(SteelSeriesBattery::Active {
                level: 78,
                charging: false
            })
        );

        // Arctis 1 / 7P / 7X
        assert_eq!(
            parse_arctis1_battery(&[0x06, 0x12, 0x00, 0x00, 0x00]),
            Some(SteelSeriesBattery::Offline)
        );
        assert_eq!(
            parse_arctis1_battery(&[0x06, 0x12, 0x01, 64, 0x01]),
            Some(SteelSeriesBattery::Active {
                level: 64,
                charging: true
            })
        );

        // Arctis 9 (0x64..=0x9A)
        assert_eq!(
            parse_arctis9_battery(&[0x20, 0x01, 0x00, 0x9A, 0x00]),
            Some(SteelSeriesBattery::Active {
                level: 100,
                charging: false
            })
        );
        assert_eq!(
            parse_arctis9_battery(&[0x20, 0x00, 0x00, 0x64, 0x00]),
            Some(SteelSeriesBattery::Offline)
        );
    }

    #[test]
    fn parses_nova7_and_nova_pro_headsets() {
        // Nova 7 step mode (0..=4) charging
        assert_eq!(
            parse_nova7_battery(&[0xB0, 0x03, 0x03, 0x01]),
            Some(SteelSeriesBattery::Active {
                level: 75,
                charging: true
            })
        );
        // Nova 5 / Gen 2 direct percentage mode
        assert_eq!(
            parse_nova7_battery(&[0xB0, 0x03, 88, 0x00]),
            Some(SteelSeriesBattery::Active {
                level: 88,
                charging: false
            })
        );
        // Nova 7 offline
        assert_eq!(
            parse_nova7_battery(&[0xB0, 0x02, 0x00, 0x00]),
            Some(SteelSeriesBattery::Offline)
        );

        // Nova Pro Wireless (0..=8 scale at byte 6, connection at byte 15)
        let mut pro_pkt = [0u8; 16];
        pro_pkt[0] = 0x06;
        pro_pkt[1] = 0xB0;
        pro_pkt[6] = 6; // 6/8 = 75%
        pro_pkt[15] = 0x08; // Wireless connected
        assert_eq!(
            parse_nova_pro_battery(&pro_pkt),
            Some(SteelSeriesBattery::Active {
                level: 75,
                charging: false
            })
        );
    }

    #[test]
    fn parses_aerox_prime_rival_modern_mouse_bitmask() {
        // 0xD2 reply: step 17 -> (17 - 1) * 5 = 80%, not charging
        assert_eq!(
            parse_modern_mouse_battery(&[0xD2, 17], 0xD2),
            Some(SteelSeriesBattery::Active {
                level: 80,
                charging: false
            })
        );
        // 0x92 wired charging: 0x80 | 21 -> 100%, charging = true
        assert_eq!(
            parse_modern_mouse_battery(&[0x92, 0x80 | 21], 0x92),
            Some(SteelSeriesBattery::Active {
                level: 100,
                charging: true
            })
        );
        // 0x00 -> mouse asleep
        assert_eq!(
            parse_modern_mouse_battery(&[0xD2, 0x00], 0xD2),
            Some(SteelSeriesBattery::Offline)
        );
    }

    #[test]
    fn parses_modern_mouse_direct_pct_mode_without_22_to_100_jump() {
        // Firmware reporting direct percentage (0..=100): 22% -> 21% must stay 21%, not 100%.
        assert_eq!(
            parse_modern_mouse_battery_mode(&[0xD2, 22], 0xD2, false),
            Some(SteelSeriesBattery::Active {
                level: 22,
                charging: false
            })
        );
        assert_eq!(
            parse_modern_mouse_battery_mode(&[0xD2, 21], 0xD2, true),
            Some(SteelSeriesBattery::Active {
                level: 21,
                charging: false
            })
        );
        assert_eq!(
            parse_modern_mouse_battery_mode(&[0xD2, 0x80 | 15], 0xD2, true),
            Some(SteelSeriesBattery::Active {
                level: 15,
                charging: true
            })
        );
        // Legacy stepped mode (direct_pct = false) still maps 21 -> 100%
        assert_eq!(
            parse_modern_mouse_battery_mode(&[0xD2, 21], 0xD2, false),
            Some(SteelSeriesBattery::Active {
                level: 100,
                charging: false
            })
        );
    }
}
