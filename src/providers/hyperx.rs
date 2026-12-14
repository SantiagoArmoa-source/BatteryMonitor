use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::model::{BatteryLevel, ConnectionType, DeviceBattery, DeviceKind};
use crate::providers::hid_hub::{
    group_by_device, hid_write_read_into, physical_device_key, HidProtocolHandler,
};

pub const KINGSTON_HYPERX_VID: u16 = 0x0951;
pub const HP_HYPERX_VID: u16 = 0x03F0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyperXProtocol {
    CloudFlight,
    Cloud2Wireless,
    CloudAlphaWireless,
    Cloud3Wireless,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyperXBattery {
    Active { level: u8, charging: bool },
    Offline,
}

#[derive(Clone, Copy)]
struct KnownHyperXHeadset {
    vid: u16,
    pid: u16,
    name: &'static str,
    protocol: HyperXProtocol,
    preferred_usage_page: Option<u16>,
}

const KNOWN_HYPERX_HEADSETS: &[KnownHyperXHeadset] = &[
    // Cloud Flight / Flight S (Kingston)
    KnownHyperXHeadset {
        vid: KINGSTON_HYPERX_VID,
        pid: 0x16C4,
        name: "HyperX Cloud Flight",
        protocol: HyperXProtocol::CloudFlight,
        preferred_usage_page: Some(0xFF00),
    },
    KnownHyperXHeadset {
        vid: KINGSTON_HYPERX_VID,
        pid: 0x1723,
        name: "HyperX Cloud Flight",
        protocol: HyperXProtocol::CloudFlight,
        preferred_usage_page: Some(0xFF00),
    },
    KnownHyperXHeadset {
        vid: KINGSTON_HYPERX_VID,
        pid: 0x16EA,
        name: "HyperX Cloud Flight S",
        protocol: HyperXProtocol::CloudFlight,
        preferred_usage_page: Some(0xFF00),
    },
    // Cloud II Wireless / Cloud II Core / Cloud Stinger Core & 2 Wireless
    KnownHyperXHeadset {
        vid: KINGSTON_HYPERX_VID,
        pid: 0x1718,
        name: "HyperX Cloud II Wireless",
        protocol: HyperXProtocol::Cloud2Wireless,
        preferred_usage_page: Some(0xFF90),
    },
    KnownHyperXHeadset {
        vid: HP_HYPERX_VID,
        pid: 0x018B,
        name: "HyperX Cloud II Wireless",
        protocol: HyperXProtocol::Cloud2Wireless,
        preferred_usage_page: Some(0xFF90),
    },
    KnownHyperXHeadset {
        vid: HP_HYPERX_VID,
        pid: 0x0995,
        name: "HyperX Cloud II Core Wireless",
        protocol: HyperXProtocol::Cloud2Wireless,
        preferred_usage_page: Some(0xFF90),
    },
    KnownHyperXHeadset {
        vid: KINGSTON_HYPERX_VID,
        pid: 0x1710,
        name: "HyperX Cloud Stinger Core Wireless",
        protocol: HyperXProtocol::Cloud2Wireless,
        preferred_usage_page: Some(0xFF90),
    },
    KnownHyperXHeadset {
        vid: HP_HYPERX_VID,
        pid: 0x0B92,
        name: "HyperX Cloud Stinger 2 Wireless",
        protocol: HyperXProtocol::Cloud2Wireless,
        preferred_usage_page: Some(0xFF90),
    },
    // Cloud Alpha Wireless (HP)
    KnownHyperXHeadset {
        vid: HP_HYPERX_VID,
        pid: 0x098D,
        name: "HyperX Cloud Alpha Wireless",
        protocol: HyperXProtocol::CloudAlphaWireless,
        preferred_usage_page: Some(0xFF90),
    },
    // Cloud III Wireless (HP)
    KnownHyperXHeadset {
        vid: HP_HYPERX_VID,
        pid: 0x05B7,
        name: "HyperX Cloud III Wireless",
        protocol: HyperXProtocol::Cloud3Wireless,
        preferred_usage_page: Some(0xFF13),
    },
    KnownHyperXHeadset {
        vid: HP_HYPERX_VID,
        pid: 0x0C93,
        name: "HyperX Cloud III Wireless",
        protocol: HyperXProtocol::Cloud3Wireless,
        preferred_usage_page: Some(0xFF13),
    },
];

pub struct HyperXProvider;

impl HyperXProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for HyperXProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl HidProtocolHandler for HyperXProvider {
    fn matches(&self, info: &DeviceInfo) -> bool {
        lookup_headset(info.vendor_id(), info.product_id()).is_some()
    }

    fn poll_devices(&self, api: &HidApi, matched: &[&DeviceInfo]) -> Vec<DeviceBattery> {
        let by_device = group_by_device(matched, |info| {
            (info.vendor_id(), info.product_id(), physical_device_key(info))
        });

        let mut results = Vec::new();
        for ((vid, pid, dev_key), mut interfaces) in by_device {
            let Some(spec) = lookup_headset(vid, pid) else {
                continue;
            };

            interfaces.sort_by_key(|i| interface_priority(i, spec.preferred_usage_page));

            let mut queried: Option<HyperXBattery> = None;
            for info in interfaces {
                let Ok(dev) = info.open_device(api) else {
                    continue;
                };
                if let Some(status) = query_hyperx_protocol(&dev, spec.protocol) {
                    queried = Some(status);
                    break;
                }
            }

            let (level, charging) = match queried {
                Some(HyperXBattery::Active { level, charging }) => {
                    (BatteryLevel::new(level), charging)
                }
                Some(HyperXBattery::Offline) | None => (None, false),
            };

            results.push(DeviceBattery {
                id: format!("hyperx-{vid:04x}-{pid:04x}-{dev_key}"),
                name: spec.name.to_string(),
                level,
                charging,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Headphones,
            });
        }

        results
    }
}

fn lookup_headset(vid: u16, pid: u16) -> Option<&'static KnownHyperXHeadset> {
    KNOWN_HYPERX_HEADSETS
        .iter()
        .find(|h| h.vid == vid && h.pid == pid)
}

fn interface_priority(info: &DeviceInfo, preferred_usage_page: Option<u16>) -> u8 {
    let page = info.usage_page();
    if preferred_usage_page == Some(page) {
        0
    } else if page >= 0xFF00 {
        1
    } else {
        2
    }
}

fn query_hyperx_protocol(dev: &HidDevice, protocol: HyperXProtocol) -> Option<HyperXBattery> {
    let mut buf = [0u8; 64];
    match protocol {
        HyperXProtocol::CloudFlight => {
            let mut req = [0u8; 20];
            req[0] = 0x21;
            req[1] = 0xFF;
            req[2] = 0x05;
            let resp = hid_write_read_into(dev, &req, &mut buf, 200)?;
            parse_cloud_flight_response(resp)
        }
        HyperXProtocol::Cloud2Wireless => {
            let mut req = [0u8; 20];
            req[0] = 0x06;
            req[1] = 0xFF;
            req[2] = 0xBB;
            req[3] = 0x02;
            let resp = hid_write_read_into(dev, &req, &mut buf, 200)?;
            parse_cloud2_wireless_response(resp)
        }
        HyperXProtocol::CloudAlphaWireless => {
            // Connection check: [0x21, 0xBB, 0x03] -> resp[3] == 0x01 means disconnected
            let mut status_req = [0u8; 31];
            status_req[0] = 0x21;
            status_req[1] = 0xBB;
            status_req[2] = 0x03;
            if let Some(sresp) = hid_write_read_into(dev, &status_req, &mut buf, 200) {
                if sresp.len() >= 4
                    && sresp[0] == 0x21
                    && sresp[1] == 0xBB
                    && sresp[2] == 0x03
                    && sresp[3] == 0x01
                {
                    return Some(HyperXBattery::Offline);
                }
            }

            let mut bat_req = [0u8; 31];
            bat_req[0] = 0x21;
            bat_req[1] = 0xBB;
            bat_req[2] = 0x0B;
            let resp = hid_write_read_into(dev, &bat_req, &mut buf, 200)?;
            parse_cloud_alpha_response(resp)
        }
        HyperXProtocol::Cloud3Wireless => {
            let mut req = [0u8; 64];
            req[0] = 0x66;
            req[1] = 0x89;
            let resp = hid_write_read_into(dev, &req, &mut buf, 200)?;
            parse_cloud3_wireless_response(resp)
        }
    }
}

pub fn parse_cloud_flight_response(resp: &[u8]) -> Option<HyperXBattery> {
    if resp.len() < 5 || resp[0] != 0x21 || resp[1] != 0xFF || resp[2] != 0x05 {
        return None;
    }
    let state = resp[3];
    let val = resp[4];

    // HeadsetControl hyperx_cflight.cpp mapping
    match state {
        0x10 => {
            let pct = if val >= 0x14 { 100 } else { 50 };
            Some(HyperXBattery::Active {
                level: pct,
                charging: true,
            })
        }
        0x0E => {
            let pct = if val <= 89 { 10 } else { 15 };
            Some(HyperXBattery::Active {
                level: pct,
                charging: false,
            })
        }
        0x0F => {
            let pct = match val {
                0..=119 => 20,
                120..=148 => 35,
                149..=169 => 55,
                170..=199 => 75,
                200..=229 => 90,
                _ => 100,
            };
            Some(HyperXBattery::Active {
                level: pct,
                charging: false,
            })
        }
        0x00 => Some(HyperXBattery::Offline),
        _ => None,
    }
}

pub fn parse_cloud2_wireless_response(resp: &[u8]) -> Option<HyperXBattery> {
    if resp.len() < 8
        || resp[0] != 0x06
        || resp[1] != 0xFF
        || resp[2] != 0xBB
        || resp[3] != 0x02
    {
        return None;
    }
    let level = resp[7];
    if level == 0 {
        return Some(HyperXBattery::Offline);
    }
    if level > 100 {
        return None;
    }
    let charging = resp.get(6).copied().unwrap_or(0) == 0x01;
    Some(HyperXBattery::Active { level, charging })
}

pub fn parse_cloud_alpha_response(resp: &[u8]) -> Option<HyperXBattery> {
    if resp.len() < 4 || resp[0] != 0x21 || resp[1] != 0xBB || resp[2] != 0x0B {
        return None;
    }
    let level = resp[3];
    if level == 0 {
        return Some(HyperXBattery::Offline);
    }
    if level > 100 {
        return None;
    }
    Some(HyperXBattery::Active {
        level,
        charging: false,
    })
}

pub fn parse_cloud3_wireless_response(resp: &[u8]) -> Option<HyperXBattery> {
    if resp.len() < 5 || resp[0] != 0x66 || resp[1] != 0x89 {
        return None;
    }
    let level = resp[4];
    if level == 0 {
        return Some(HyperXBattery::Offline);
    }
    if level > 100 {
        return None;
    }
    let charging = resp.get(5).copied().unwrap_or(0) == 0x01;
    Some(HyperXBattery::Active { level, charging })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cloud_flight_and_cloud2_responses() {
        // Cloud Flight discharging band (0x0F, 180 -> 75%)
        assert_eq!(
            parse_cloud_flight_response(&[0x21, 0xFF, 0x05, 0x0F, 180]),
            Some(HyperXBattery::Active {
                level: 75,
                charging: false
            })
        );
        // Cloud Flight charging
        assert_eq!(
            parse_cloud_flight_response(&[0x21, 0xFF, 0x05, 0x10, 0x14]),
            Some(HyperXBattery::Active {
                level: 100,
                charging: true
            })
        );
        // Cloud II Wireless (byte 7 = 68%)
        assert_eq!(
            parse_cloud2_wireless_response(&[0x06, 0xFF, 0xBB, 0x02, 0, 0, 0, 68]),
            Some(HyperXBattery::Active {
                level: 68,
                charging: false
            })
        );
        // Cloud II Wireless offline (byte 7 = 0)
        assert_eq!(
            parse_cloud2_wireless_response(&[0x06, 0xFF, 0xBB, 0x02, 0, 0, 0, 0]),
            Some(HyperXBattery::Offline)
        );
    }

    #[test]
    fn parses_cloud_alpha_and_cloud3_responses() {
        assert_eq!(
            parse_cloud_alpha_response(&[0x21, 0xBB, 0x0B, 92]),
            Some(HyperXBattery::Active {
                level: 92,
                charging: false
            })
        );
        assert_eq!(
            parse_cloud_alpha_response(&[0x21, 0xBB, 0x0B, 0]),
            Some(HyperXBattery::Offline)
        );

        assert_eq!(
            parse_cloud3_wireless_response(&[0x66, 0x89, 0x00, 0x00, 81, 0x01]),
            Some(HyperXBattery::Active {
                level: 81,
                charging: true
            })
        );
    }
}
