use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::model::{BatteryLevel, ConnectionType, DeviceBattery, DeviceKind};
use crate::providers::hid_hub::{
    group_by_device, hid_read_into, hid_write_read_into, physical_device_key, HidProtocolHandler,
};

pub const SONY_VID: u16 = 0x054C;
pub const AUDEZE_VID: u16 = 0x3329;
pub const ROCCAT_VID: u16 = 0x1E7D;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherDeviceProtocol {
    AudezeMaxwell,
    RoccatElo71Air,
    SonyPulse3dPassive,
    SonyDualSenseUsb,
    SonyDualShock4Usb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherDeviceBattery {
    Active { level: u8, charging: bool },
    Offline,
}

#[derive(Clone, Copy)]
struct KnownOtherDevice {
    vid: u16,
    pid: u16,
    name: &'static str,
    kind: DeviceKind,
    connection: ConnectionType,
    protocol: OtherDeviceProtocol,
}

const KNOWN_OTHER_DEVICES: &[KnownOtherDevice] = &[
    // Audeze Maxwell (Sapd/HeadsetControl)
    KnownOtherDevice {
        vid: AUDEZE_VID,
        pid: 0x4B18,
        name: "Audeze Maxwell (Xbox)",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: OtherDeviceProtocol::AudezeMaxwell,
    },
    KnownOtherDevice {
        vid: AUDEZE_VID,
        pid: 0x4B19,
        name: "Audeze Maxwell",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: OtherDeviceProtocol::AudezeMaxwell,
    },
    KnownOtherDevice {
        vid: AUDEZE_VID,
        pid: 0x4B1A,
        name: "Audeze Maxwell",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Wired,
        protocol: OtherDeviceProtocol::AudezeMaxwell,
    },
    // ROCCAT Elo 7.1 Air (Sapd/HeadsetControl)
    KnownOtherDevice {
        vid: ROCCAT_VID,
        pid: 0x3A37,
        name: "ROCCAT Elo 7.1 Air",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: OtherDeviceProtocol::RoccatElo71Air,
    },
    // Sony PULSE 3D Wireless Adapter (push-only 0xB0 status reports)
    KnownOtherDevice {
        vid: SONY_VID,
        pid: 0x0D5E,
        name: "Sony PULSE 3D Wireless",
        kind: DeviceKind::Headphones,
        connection: ConnectionType::Dongle24Ghz,
        protocol: OtherDeviceProtocol::SonyPulse3dPassive,
    },
    // Sony DualSense / DualSense Edge / DualShock 4 over USB cable
    KnownOtherDevice {
        vid: SONY_VID,
        pid: 0x0CE6,
        name: "Sony DualSense",
        kind: DeviceKind::Gamepad,
        connection: ConnectionType::Wired,
        protocol: OtherDeviceProtocol::SonyDualSenseUsb,
    },
    KnownOtherDevice {
        vid: SONY_VID,
        pid: 0x0DF2,
        name: "Sony DualSense Edge",
        kind: DeviceKind::Gamepad,
        connection: ConnectionType::Wired,
        protocol: OtherDeviceProtocol::SonyDualSenseUsb,
    },
    KnownOtherDevice {
        vid: SONY_VID,
        pid: 0x05C4,
        name: "Sony DualShock 4",
        kind: DeviceKind::Gamepad,
        connection: ConnectionType::Wired,
        protocol: OtherDeviceProtocol::SonyDualShock4Usb,
    },
    KnownOtherDevice {
        vid: SONY_VID,
        pid: 0x09CC,
        name: "Sony DualShock 4",
        kind: DeviceKind::Gamepad,
        connection: ConnectionType::Wired,
        protocol: OtherDeviceProtocol::SonyDualShock4Usb,
    },
];

const PASSIVE_CACHE_TTL: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CachedPassiveBattery {
    level: u8,
    charging: bool,
    updated_at: Instant,
}

pub struct OtherHeadsetsProvider {
    /// Caches last passively received battery reading for push-only dongles (Sony PULSE 3D).
    passive_cache: Mutex<HashMap<String, CachedPassiveBattery>>,
    /// Keeps non-blocking HID handles open for push-only dongles (Sony PULSE 3D) so OS-queued
    /// push frames (`0xB0`) are drained reliably each cycle.
    passive_handles: Mutex<HashMap<String, HidDevice>>,
}

impl Default for OtherHeadsetsProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl OtherHeadsetsProvider {
    pub fn new() -> Self {
        Self {
            passive_cache: Mutex::new(HashMap::new()),
            passive_handles: Mutex::new(HashMap::new()),
        }
    }

    fn poll_passive_pulse3d(
        &self,
        api: &HidApi,
        cache_id: &str,
        interfaces: &[&DeviceInfo],
    ) -> Option<OtherDeviceBattery> {
        let mut handles = self
            .passive_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        if !handles.contains_key(cache_id) {
            for info in interfaces {
                if let Ok(dev) = info.open_device(api) {
                    let _ = dev.set_blocking_mode(false);
                    handles.insert(cache_id.to_string(), dev);
                    break;
                }
            }
        }

        let dev = handles.get(cache_id)?;
        let mut buf = [0u8; 64];
        let mut latest: Option<OtherDeviceBattery> = None;
        let mut remove_handle = false;

        for _ in 0..16 {
            match dev.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let slice = &buf[..n.min(buf.len())];
                    if let Some(parsed) = parse_sony_pulse3d_push(slice) {
                        latest = Some(parsed);
                    }
                }
                Err(_) => {
                    remove_handle = true;
                    break;
                }
            }
        }

        if remove_handle {
            handles.remove(cache_id);
        }

        latest
    }

    fn resolve_passive_reading(
        &self,
        cache_id: &str,
        queried: Option<OtherDeviceBattery>,
        now: Instant,
    ) -> (Option<BatteryLevel>, bool) {
        let mut cache = self.passive_cache.lock().unwrap_or_else(|e| e.into_inner());
        match queried {
            Some(OtherDeviceBattery::Active { level, charging }) => {
                cache.insert(
                    cache_id.to_string(),
                    CachedPassiveBattery {
                        level,
                        charging,
                        updated_at: now,
                    },
                );
                (BatteryLevel::new(level), charging)
            }
            Some(OtherDeviceBattery::Offline) => {
                cache.remove(cache_id);
                (None, false)
            }
            None => {
                if let Some(&entry) = cache.get(cache_id) {
                    if now.saturating_duration_since(entry.updated_at) < PASSIVE_CACHE_TTL {
                        return (BatteryLevel::new(entry.level), entry.charging);
                    }
                    cache.remove(cache_id);
                }
                (None, false)
            }
        }
    }
}

impl HidProtocolHandler for OtherHeadsetsProvider {
    fn matches(&self, info: &DeviceInfo) -> bool {
        lookup_device(info.vendor_id(), info.product_id()).is_some()
    }

    fn poll_devices(&self, api: &HidApi, matched: &[&DeviceInfo]) -> Vec<DeviceBattery> {
        let by_device = group_by_device(matched, |info| {
            (info.vendor_id(), info.product_id(), physical_device_key(info))
        });

        let now = Instant::now();
        let mut seen_passive_ids = HashSet::new();
        let mut results = Vec::new();
        for ((vid, pid, dev_key), mut interfaces) in by_device {
            let Some(spec) = lookup_device(vid, pid) else {
                continue;
            };

            interfaces.sort_by_key(|i| interface_priority(i, spec.protocol));

            let cache_id = format!("other-{vid:04x}-{pid:04x}-{dev_key}");
            let (level, charging) = if spec.protocol == OtherDeviceProtocol::SonyPulse3dPassive {
                seen_passive_ids.insert(cache_id.clone());
                let queried = self.poll_passive_pulse3d(api, &cache_id, &interfaces);
                self.resolve_passive_reading(&cache_id, queried, now)
            } else {
                let mut queried: Option<OtherDeviceBattery> = None;
                for info in interfaces {
                    let Ok(dev) = info.open_device(api) else {
                        continue;
                    };
                    if let Some(status) = query_protocol(&dev, spec.protocol) {
                        queried = Some(status);
                        break;
                    }
                }
                match queried {
                    Some(OtherDeviceBattery::Active { level, charging }) => {
                        (BatteryLevel::new(level), charging)
                    }
                    Some(OtherDeviceBattery::Offline) | None => (None, false),
                }
            };

            results.push(DeviceBattery {
                id: cache_id,
                name: spec.name.to_string(),
                level,
                charging,
                connection: spec.connection,
                kind: spec.kind,
            });
        }

        // Drop passive entries and handles for unplugged dongles or expired readings.
        self.passive_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, entry| {
                seen_passive_ids.contains(id)
                    && now.saturating_duration_since(entry.updated_at) < PASSIVE_CACHE_TTL
            });
        self.passive_handles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, _| seen_passive_ids.contains(id));

        results
    }
}

fn lookup_device(vid: u16, pid: u16) -> Option<&'static KnownOtherDevice> {
    KNOWN_OTHER_DEVICES
        .iter()
        .find(|d| d.vid == vid && d.pid == pid)
}

fn interface_priority(info: &DeviceInfo, protocol: OtherDeviceProtocol) -> u8 {
    match protocol {
        OtherDeviceProtocol::SonyDualSenseUsb | OtherDeviceProtocol::SonyDualShock4Usb => {
            if info.usage_page() == 0x0001 && info.usage() == 0x0005 {
                0
            } else {
                1
            }
        }
        _ => {
            if info.usage_page() >= 0xFF00 {
                0
            } else {
                1
            }
        }
    }
}

fn query_protocol(dev: &HidDevice, protocol: OtherDeviceProtocol) -> Option<OtherDeviceBattery> {
    let mut buf = [0u8; 64];
    match protocol {
        OtherDeviceProtocol::AudezeMaxwell => {
            let req = build_audeze_maxwell_request();
            if dev.write(&req).is_err() {
                return None;
            }
            for _ in 0..3 {
                let Some(slice) = hid_read_into(dev, &mut buf, 180) else {
                    break;
                };
                if let Some(parsed) = parse_audeze_maxwell_response(slice) {
                    return Some(parsed);
                }
            }
            None
        }
        OtherDeviceProtocol::RoccatElo71Air => {
            let mut req = [0u8; 16];
            req[0] = 0xFF;
            req[1] = 0x04;
            let slice = hid_write_read_into(dev, &req, &mut buf, 180)?;
            parse_roccat_elo_response(slice)
        }
        OtherDeviceProtocol::SonyPulse3dPassive => {
            let slice = hid_read_into(dev, &mut buf, 40)?;
            parse_sony_pulse3d_push(slice)
        }
        OtherDeviceProtocol::SonyDualSenseUsb => {
            let slice = hid_read_into(dev, &mut buf, 80)?;
            (slice.len() >= 54).then(|| parse_dualsense_usb_report(slice))?
        }
        OtherDeviceProtocol::SonyDualShock4Usb => {
            let slice = hid_read_into(dev, &mut buf, 80)?;
            (slice.len() >= 31).then(|| parse_dualshock4_usb_report(slice))?
        }
    }
}

/// Builds the 62-byte Airoha RACE GetBattery (`0x09D6`) HID report used by Audeze Maxwell.
pub fn build_audeze_maxwell_request() -> [u8; 62] {
    let mut pkt = [0u8; 62];
    pkt[0] = 0x06; // Report ID
    pkt[1] = 0x07;
    pkt[2] = 0x00;
    pkt[3] = 0x80;
    pkt[4] = 0x05; // RACE command marker
    pkt[5] = 0x5A; // RACE request
    pkt[6] = 0x04; // Payload len
    pkt[7] = 0x00;
    pkt[8] = 0x01;
    pkt[9] = 0x09; // Command hi (0x09D6)
    pkt[10] = 0xD6; // Command lo
    pkt
}

pub fn parse_audeze_maxwell_response(resp: &[u8]) -> Option<OtherDeviceBattery> {
    // Scan for Airoha RACE response sequence: 0x05, 0x5B, <len_lo>, <len_hi>, 0xD6, 0x09, <status>, <level>
    // (or byte-swapped 0x09, 0xD6 depending on dongle firmware revision).
    for i in 0..resp.len().saturating_sub(7) {
        if resp[i] == 0x05 && resp[i + 1] == 0x5B {
            let is_bat_cmd = (resp[i + 4] == 0xD6 && resp[i + 5] == 0x09)
                || (resp[i + 4] == 0x09 && resp[i + 5] == 0xD6);
            if is_bat_cmd {
                let status = resp[i + 6];
                let level = resp[i + 7];
                if status != 0x00 {
                    return Some(OtherDeviceBattery::Offline);
                }
                if level > 100 {
                    return None;
                }
                let payload_len = u16::from_le_bytes([resp[i + 2], resp[i + 3]]);
                let charging = payload_len >= 5 && resp.get(i + 8).copied() == Some(0x01);
                return Some(OtherDeviceBattery::Active { level, charging });
            }
        }
    }
    None
}

pub fn parse_roccat_elo_response(resp: &[u8]) -> Option<OtherDeviceBattery> {
    if resp.len() < 4 || resp[0] != 0xFF || resp[1] != 0x04 {
        return None;
    }
    let level = resp[3];
    if level == 0 {
        return Some(OtherDeviceBattery::Offline);
    }
    if level > 100 {
        return None;
    }
    let charging = resp[2] == 0x01;
    Some(OtherDeviceBattery::Active { level, charging })
}

pub fn parse_sony_pulse3d_push(resp: &[u8]) -> Option<OtherDeviceBattery> {
    if resp.len() < 4 || resp[0] != 0xB0 {
        return None;
    }
    let raw = resp[2];
    let charging = resp[1] == 0x01 || (raw & 0x80) != 0;
    let level_bits = raw & 0x7F;
    let level = if level_bits <= 4 {
        level_bits * 25
    } else if level_bits <= 100 {
        level_bits
    } else {
        return None;
    };
    Some(OtherDeviceBattery::Active { level, charging })
}

pub fn parse_dualsense_usb_report(resp: &[u8]) -> Option<OtherDeviceBattery> {
    if resp.len() < 54 || resp[0] != 0x01 {
        return None;
    }
    let bat_byte = resp[53];
    let state = (bat_byte >> 4) & 0x0F;
    let raw_step = bat_byte & 0x0F;
    let level = ((raw_step.min(10) * 10) + 5).min(100);
    let charging = state == 0x01 || state == 0x02;
    Some(OtherDeviceBattery::Active { level, charging })
}

pub fn parse_dualshock4_usb_report(resp: &[u8]) -> Option<OtherDeviceBattery> {
    if resp.len() < 31 || resp[0] != 0x01 {
        return None;
    }
    let bat_byte = resp[30];
    let cable_connected = (bat_byte & 0x10) != 0;
    let raw_step = bat_byte & 0x0F;
    let level = (raw_step.min(10) * 10).min(100);
    Some(OtherDeviceBattery::Active {
        level,
        charging: cable_connected && level < 100,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses_audeze_maxwell_race_packet() {
        let req = build_audeze_maxwell_request();
        assert_eq!(req[0], 0x06);
        assert_eq!(req[4], 0x05);
        assert_eq!(req[5], 0x5A);
        assert_eq!(req[9], 0x09);
        assert_eq!(req[10], 0xD6);

        let resp = [0x07, 0x00, 0x05, 0x5B, 0x04, 0x00, 0xD6, 0x09, 0x00, 82];
        assert_eq!(
            parse_audeze_maxwell_response(&resp),
            Some(OtherDeviceBattery::Active {
                level: 82,
                charging: false
            })
        );

        // Payload length >= 5 with charging byte 0x01 at resp[i + 8]
        let resp_charging = [0x07, 0x00, 0x05, 0x5B, 0x05, 0x00, 0xD6, 0x09, 0x00, 64, 0x01];
        assert_eq!(
            parse_audeze_maxwell_response(&resp_charging),
            Some(OtherDeviceBattery::Active {
                level: 64,
                charging: true
            })
        );

        // Payload length < 5 must ignore trailing byte at resp[i + 8]
        let resp_short_len = [0x07, 0x00, 0x05, 0x5B, 0x04, 0x00, 0xD6, 0x09, 0x00, 64, 0x01];
        assert_eq!(
            parse_audeze_maxwell_response(&resp_short_len),
            Some(OtherDeviceBattery::Active {
                level: 64,
                charging: false
            })
        );
    }

    #[test]
    fn parses_roccat_sony_pulse3d_and_dualsense_reports() {
        assert_eq!(
            parse_roccat_elo_response(&[0xFF, 0x04, 0x01, 65]),
            Some(OtherDeviceBattery::Active {
                level: 65,
                charging: true
            })
        );
        assert_eq!(
            parse_sony_pulse3d_push(&[0xB0, 0x00, 0x03, 0x00]),
            Some(OtherDeviceBattery::Active {
                level: 75,
                charging: false
            })
        );

        let mut ds = [0u8; 64];
        ds[0] = 0x01;
        ds[53] = (0x01 << 4) | 7; // charging, step 7 -> 75%
        assert_eq!(
            parse_dualsense_usb_report(&ds),
            Some(OtherDeviceBattery::Active {
                level: 75,
                charging: true
            })
        );
    }

    #[test]
    fn passive_cache_serves_fresh_readings_and_expires_after_ttl() {
        let provider = OtherHeadsetsProvider::new();
        let id = "other-054c-0d5e-dongle";
        let t0 = Instant::now();

        assert_eq!(
            provider.resolve_passive_reading(
                id,
                Some(OtherDeviceBattery::Active {
                    level: 75,
                    charging: false,
                }),
                t0,
            ),
            (BatteryLevel::new(75), false)
        );

        // Before TTL expires, missing push falls back to cached value
        assert_eq!(
            provider.resolve_passive_reading(id, None, t0 + Duration::from_secs(60)),
            (BatteryLevel::new(75), false)
        );

        // Once TTL has elapsed, stale reading expires to sleeping (None)
        assert_eq!(
            provider.resolve_passive_reading(id, None, t0 + PASSIVE_CACHE_TTL),
            (None, false)
        );
        assert!(provider.passive_cache.lock().unwrap().get(id).is_none());
    }
}
