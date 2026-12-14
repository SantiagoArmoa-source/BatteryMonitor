use std::collections::HashMap;
use std::sync::Mutex;

use hidapi::{DeviceInfo, HidApi, HidDevice};

use crate::model::{infer_device_kind, BatteryLevel, ConnectionType, DeviceBattery, DeviceKind};
use crate::providers::hid_hub::{
    deduplicate_by_active_name, group_by_device, hid_read_into, physical_interface_key,
    HidProtocolHandler,
};

pub const LOGITECH_VID: u16 = 0x046D;

pub const HIDPP_SHORT_ID: u8 = 0x10;
pub const HIDPP_LONG_ID: u8 = 0x11;
pub const HIDPP_SHORT_LEN: usize = 7;
pub const HIDPP_LONG_LEN: usize = 20;

/// Fixed software ID nibble (1..=15) to tag our requests and ignore unrelated traffic.
pub const SW_ID: u8 = 0x0A;
const PING_MARKER: u8 = 0x5A;

const FEAT_ROOT: u16 = 0x0000;
const FEAT_DEVICE_TYPE_AND_NAME: u16 = 0x0005;
const FEAT_BATTERY_STATUS: u16 = 0x1000;
const FEAT_BATTERY_VOLTAGE: u16 = 0x1001;
const FEAT_UNIFIED_BATTERY: u16 = 0x1004;
const FEAT_ADC_MEASUREMENT: u16 = 0x1F20;

const USAGE_PAGE_HIDPP: u16 = 0xFF00;
const USAGE_PAGE_GAMING_HIDPP: u16 = 0xFF43;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryFeature {
    UnifiedBattery(u8), // 0x1004
    BatteryStatus(u8),  // 0x1000
    BatteryVoltage(u8), // 0x1001
    AdcMeasurement(u8), // 0x1F20
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HidppError {
    DeviceOffline,
    NoSuchDevice,
    Unsupported,
    ProtocolError(u8),
    IoOrTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParsedBattery {
    Active { level: u8, charging: bool },
    Offline,
}

#[derive(Clone)]
struct CachedSlot {
    name: String,
    kind: DeviceKind,
    battery_feature: BatteryFeature,
}

pub struct LogitechProvider {
    cache: Mutex<HashMap<(String, u8), CachedSlot>>,
}

impl Default for LogitechProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl LogitechProvider {
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(HashMap::new()),
        }
    }
}

impl HidProtocolHandler for LogitechProvider {
    fn matches(&self, info: &DeviceInfo) -> bool {
        if info.vendor_id() != LOGITECH_VID {
            return false;
        }
        matches!(
            info.usage_page(),
            USAGE_PAGE_HIDPP | USAGE_PAGE_GAMING_HIDPP
        )
    }

    fn poll_devices(&self, api: &HidApi, matched: &[&DeviceInfo]) -> Vec<DeviceBattery> {
        let grouped = group_by_device(matched, physical_interface_key);

        let mut raw_results = Vec::new();
        for (group_key, mut interfaces) in grouped {
            interfaces.sort_by_key(|i| collection_priority(i.usage_page(), i.usage()));

            let pid = interfaces[0].product_id();
            let fallback_prod = interfaces
                .iter()
                .find_map(|i| clean_logitech_usb_name(i.product_string()));
            let has_gaming_page = interfaces
                .iter()
                .any(|i| i.usage_page() == USAGE_PAGE_GAMING_HIDPP);

            for info in interfaces {
                let Ok(dev) = info.open_device(api) else {
                    continue;
                };
                let use_long = prefers_long_reports(info.usage_page(), info.usage());
                let queried = self.poll_open_interface(
                    &dev,
                    use_long,
                    &group_key,
                    pid,
                    has_gaming_page,
                    fallback_prod.as_deref(),
                );
                if !queried.is_empty() {
                    raw_results.extend(queried);
                    break;
                }
            }
        }

        deduplicate_by_active_name(raw_results)
    }
}

impl LogitechProvider {
    fn poll_open_interface(
        &self,
        dev: &HidDevice,
        use_long: bool,
        group_key: &str,
        pid: u16,
        has_gaming_page: bool,
        fallback_usb_name: Option<&str>,
    ) -> Vec<DeviceBattery> {
        let mut found = Vec::new();
        let candidate_slots = candidate_device_indices(pid, has_gaming_page);
        let is_multi_slot_receiver = is_receiver_pid(pid);

        for &dev_idx in candidate_slots {
            let cache_key = (group_key.to_string(), dev_idx);
            let cached = self
                .cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&cache_key)
                .cloned();

            let connection = infer_logitech_connection(pid, dev_idx, has_gaming_page);

            if let Some(mut slot) = cached {
                let orig_feature = slot.battery_feature;
                match query_battery_feature(dev, use_long, dev_idx, &mut slot.battery_feature) {
                    Ok(ParsedBattery::Active { level, charging }) => {
                        if slot.battery_feature != orig_feature {
                            if let Some(entry) = self
                                .cache
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get_mut(&cache_key)
                            {
                                entry.battery_feature = slot.battery_feature;
                            }
                        }
                        found.push(DeviceBattery {
                            id: format!("logi-{group_key}-{dev_idx}"),
                            name: slot.name,
                            level: BatteryLevel::new(level),
                            charging,
                            connection,
                            kind: slot.kind,
                        });
                        continue;
                    }
                    Ok(ParsedBattery::Offline) | Err(HidppError::DeviceOffline) => {
                        found.push(DeviceBattery {
                            id: format!("logi-{group_key}-{dev_idx}"),
                            name: slot.name,
                            level: None,
                            charging: false,
                            connection,
                            kind: slot.kind,
                        });
                        continue;
                    }
                    Err(HidppError::NoSuchDevice | HidppError::Unsupported) => {
                        self.cache
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&cache_key);
                        continue;
                    }
                    Err(HidppError::ProtocolError(_) | HidppError::IoOrTimeout) => {
                        // Feature table may have shifted after device reset; fall through to re-discover.
                        self.cache
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&cache_key);
                    }
                }
            }

            // Ping HID++ 2.0 Root::getProtocolVersion (feature 0x00, func 0x01)
            match hidpp_request(dev, use_long, dev_idx, 0x00, 0x01, [0x00, 0x00, PING_MARKER]) {
                Ok(params) if params.get(2).copied() == Some(PING_MARKER) => {}
                Err(HidppError::DeviceOffline) => {
                    // Paired device is asleep before we ever saw it awake; if single-device dongle
                    // has a non-generic USB product name (e.g. "G733 Gaming Headset"), report sleeping.
                    if !is_multi_slot_receiver || candidate_slots.len() <= 2 {
                        if let Some(usb_name) = fallback_usb_name {
                            if dev_idx == candidate_slots[0] {
                                let kind = infer_device_kind(usb_name, connection);
                                found.push(DeviceBattery {
                                    id: format!("logi-{group_key}-{dev_idx}"),
                                    name: usb_name.to_string(),
                                    level: None,
                                    charging: false,
                                    connection,
                                    kind,
                                });
                            }
                        }
                    }
                    continue;
                }
                _ => {
                    continue;
                }
            }

            let Some(mut battery_feature) = discover_battery_feature(dev, use_long, dev_idx) else {
                // Wired non-battery HID++ 2.0 peripheral (e.g. wired mouse/keyboard) -> ignore.
                continue;
            };

            let (fw_name, fw_kind) =
                query_device_name_and_kind(dev, use_long, dev_idx, connection, fallback_usb_name);

            let query_res = query_battery_feature(dev, use_long, dev_idx, &mut battery_feature);

            let slot_entry = CachedSlot {
                name: fw_name.clone(),
                kind: fw_kind,
                battery_feature,
            };
            self.cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(cache_key, slot_entry);

            match query_res {
                Ok(ParsedBattery::Active { level, charging }) => {
                    found.push(DeviceBattery {
                        id: format!("logi-{group_key}-{dev_idx}"),
                        name: fw_name,
                        level: BatteryLevel::new(level),
                        charging,
                        connection,
                        kind: fw_kind,
                    });
                }
                Ok(ParsedBattery::Offline) | Err(HidppError::DeviceOffline) => {
                    found.push(DeviceBattery {
                        id: format!("logi-{group_key}-{dev_idx}"),
                        name: fw_name,
                        level: None,
                        charging: false,
                        connection,
                        kind: fw_kind,
                    });
                }
                Err(_) => {}
            }

            // Direct 0xFF succeeded -> don't probe fallback slot 0x01 on the same direct device.
            if dev_idx == 0xFF && !found.is_empty() {
                break;
            }
        }

        found
    }
}

fn collection_priority(usage_page: u16, usage: u16) -> u8 {
    match (usage_page, usage) {
        (USAGE_PAGE_GAMING_HIDPP, 0x0202) => 0,
        (USAGE_PAGE_HIDPP, 0x0002) => 1,
        (USAGE_PAGE_GAMING_HIDPP, _) => 2,
        (USAGE_PAGE_HIDPP, 0x0001) => 3,
        _ => 4,
    }
}

fn prefers_long_reports(usage_page: u16, usage: u16) -> bool {
    !matches!((usage_page, usage), (USAGE_PAGE_HIDPP, 0x0001) | (USAGE_PAGE_GAMING_HIDPP, 0x0201))
}

fn is_receiver_pid(pid: u16) -> bool {
    (0xC500..=0xC5FF).contains(&pid)
}

fn candidate_device_indices(pid: u16, has_gaming_page: bool) -> &'static [u8] {
    if pid == 0xC52B || pid == 0xC532 || pid == 0xC548 {
        // Unifying / Bolt multi-device receivers (up to 6 paired peripherals)
        &[1, 2, 3, 4, 5, 6]
    } else if is_receiver_pid(pid) {
        // Lightspeed mouse/keyboard receivers (1 slot, or 2 with 2-in-1 pairing)
        &[1, 2]
    } else if has_gaming_page {
        // Lightspeed headsets answer on 0xFF (G533/G933) or 0x01 (G733/G Pro X)
        &[0xFF, 1]
    } else {
        // Direct USB-connected wireless mouse/keyboard (charging via cable) or headset dongle
        &[0xFF, 1]
    }
}

fn infer_logitech_connection(pid: u16, dev_idx: u8, has_gaming_page: bool) -> ConnectionType {
    if is_receiver_pid(pid) || has_gaming_page || (1..=6).contains(&dev_idx) || (0x0A00..=0x0BFF).contains(&pid) {
        ConnectionType::Dongle24Ghz
    } else {
        ConnectionType::Wired
    }
}

pub fn build_hidpp_request(
    use_long: bool,
    dev_idx: u8,
    feature_idx: u8,
    func_id: u8,
    params: [u8; 3],
) -> Vec<u8> {
    let len = if use_long {
        HIDPP_LONG_LEN
    } else {
        HIDPP_SHORT_LEN
    };
    let mut pkt = vec![0u8; len];
    pkt[0] = if use_long {
        HIDPP_LONG_ID
    } else {
        HIDPP_SHORT_ID
    };
    pkt[1] = dev_idx;
    pkt[2] = feature_idx;
    pkt[3] = ((func_id & 0x0F) << 4) | (SW_ID & 0x0F);
    pkt[4] = params[0];
    pkt[5] = params[1];
    pkt[6] = params[2];
    pkt
}

#[derive(Debug, PartialEq, Eq)]
pub enum HidppPacketMatch<'a> {
    Reply(&'a [u8]),
    Error(HidppError),
    Unrelated,
}

pub fn match_hidpp_response(
    resp: &[u8],
    expected_dev_idx: u8,
    expected_feature_idx: u8,
    expected_func_id: u8,
) -> HidppPacketMatch<'_> {
    if resp.len() < HIDPP_SHORT_LEN {
        return HidppPacketMatch::Unrelated;
    }
    if resp[0] != HIDPP_SHORT_ID && resp[0] != HIDPP_LONG_ID {
        return HidppPacketMatch::Unrelated;
    }
    if resp[1] != expected_dev_idx && !(expected_dev_idx == 0xFF && resp[1] == 0x00) {
        return HidppPacketMatch::Unrelated;
    }

    let expected_fn_sw = ((expected_func_id & 0x0F) << 4) | (SW_ID & 0x0F);

    // HID++ 2.0 error packet (0xFF)
    if resp[2] == 0xFF && resp[3] == expected_feature_idx && resp[4] == expected_fn_sw {
        let code = resp[5];
        let err = match code {
            0x04 | 0x07 => HidppError::DeviceOffline,
            0x08 | 0x09 => HidppError::NoSuchDevice,
            _ => HidppError::ProtocolError(code),
        };
        return HidppPacketMatch::Error(err);
    }

    // HID++ 1.0 error packet (0x8F) returned by receivers for empty/sleeping slots
    if resp[2] == 0x8F && resp[3] == expected_feature_idx && resp[4] == expected_fn_sw {
        let code = resp[5];
        let err = match code {
            0x04 => HidppError::DeviceOffline,
            0x08 | 0x09 => HidppError::NoSuchDevice,
            0x01 => HidppError::Unsupported,
            _ => HidppError::ProtocolError(code),
        };
        return HidppPacketMatch::Error(err);
    }

    if resp[2] == expected_feature_idx && resp[3] == expected_fn_sw {
        let max_len = if resp[0] == HIDPP_LONG_ID {
            resp.len().min(HIDPP_LONG_LEN)
        } else {
            resp.len().min(HIDPP_SHORT_LEN)
        };
        return HidppPacketMatch::Reply(&resp[4..max_len]);
    }

    HidppPacketMatch::Unrelated
}

#[derive(Clone, Copy)]
struct HidppReply {
    data: [u8; 16],
    len: usize,
}

impl std::ops::Deref for HidppReply {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

fn build_hidpp_request_buf(
    use_long: bool,
    dev_idx: u8,
    feature_idx: u8,
    func_id: u8,
    params: [u8; 3],
) -> ([u8; HIDPP_LONG_LEN], usize) {
    let len = if use_long {
        HIDPP_LONG_LEN
    } else {
        HIDPP_SHORT_LEN
    };
    let mut pkt = [0u8; HIDPP_LONG_LEN];
    pkt[0] = if use_long {
        HIDPP_LONG_ID
    } else {
        HIDPP_SHORT_ID
    };
    pkt[1] = dev_idx;
    pkt[2] = feature_idx;
    pkt[3] = ((func_id & 0x0F) << 4) | (SW_ID & 0x0F);
    pkt[4] = params[0];
    pkt[5] = params[1];
    pkt[6] = params[2];
    (pkt, len)
}

fn hidpp_request(
    dev: &HidDevice,
    use_long: bool,
    dev_idx: u8,
    feature_idx: u8,
    func_id: u8,
    params: [u8; 3],
) -> Result<HidppReply, HidppError> {
    let (req_buf, req_len) = build_hidpp_request_buf(use_long, dev_idx, feature_idx, func_id, params);
    if dev.write(&req_buf[..req_len]).is_err() {
        return Err(HidppError::IoOrTimeout);
    }

    let mut buf = [0u8; 64];
    for _ in 0..6 {
        let Some(slice) = hid_read_into(dev, &mut buf, 120) else {
            return Err(HidppError::IoOrTimeout);
        };
        match match_hidpp_response(slice, dev_idx, feature_idx, func_id) {
            HidppPacketMatch::Reply(payload) => {
                let mut data = [0u8; 16];
                let copy_len = payload.len().min(data.len());
                data[..copy_len].copy_from_slice(&payload[..copy_len]);
                return Ok(HidppReply {
                    data,
                    len: copy_len,
                });
            }
            HidppPacketMatch::Error(err) => return Err(err),
            HidppPacketMatch::Unrelated => continue,
        }
    }
    Err(HidppError::IoOrTimeout)
}

fn query_feature_index(
    dev: &HidDevice,
    use_long: bool,
    dev_idx: u8,
    feature_id: u16,
) -> Result<Option<u8>, HidppError> {
    let hi = (feature_id >> 8) as u8;
    let lo = (feature_id & 0xFF) as u8;
    let params = hidpp_request(dev, use_long, dev_idx, FEAT_ROOT as u8, 0x00, [hi, lo, 0x00])?;
    let idx = params.first().copied().unwrap_or(0);
    Ok((idx != 0).then_some(idx))
}

fn discover_battery_feature(
    dev: &HidDevice,
    use_long: bool,
    dev_idx: u8,
) -> Option<BatteryFeature> {
    let candidates = [
        (FEAT_UNIFIED_BATTERY, BatteryFeature::UnifiedBattery as fn(u8) -> BatteryFeature),
        (FEAT_BATTERY_STATUS, BatteryFeature::BatteryStatus),
        (FEAT_BATTERY_VOLTAGE, BatteryFeature::BatteryVoltage),
        (FEAT_ADC_MEASUREMENT, BatteryFeature::AdcMeasurement),
    ];

    for (feat_id, ctor) in candidates {
        if let Ok(Some(idx)) = query_feature_index(dev, use_long, dev_idx, feat_id) {
            return Some(ctor(idx));
        }
    }
    None
}

fn query_battery_feature(
    dev: &HidDevice,
    use_long: bool,
    dev_idx: u8,
    feature: &mut BatteryFeature,
) -> Result<ParsedBattery, HidppError> {
    match *feature {
        BatteryFeature::UnifiedBattery(idx) => {
            // CMD_UNIFIED_BATTERY_GET_STATUS = func 0x01
            let params = hidpp_request(dev, use_long, dev_idx, idx, 0x01, [0, 0, 0])?;
            let parsed = parse_unified_battery(&params).ok_or(HidppError::ProtocolError(0))?;
            // If UnifiedBattery only reports coarse level_flags (soc == 0), prefer 1% features
            // (BatteryVoltage 0x1001 or BatteryStatus 0x1000) when available.
            if params.first().copied() == Some(0) && matches!(parsed, ParsedBattery::Active { .. })
            {
                let fallbacks = [
                    (
                        FEAT_BATTERY_VOLTAGE,
                        BatteryFeature::BatteryVoltage as fn(u8) -> BatteryFeature,
                    ),
                    (FEAT_BATTERY_STATUS, BatteryFeature::BatteryStatus),
                ];
                for (feat_id, ctor) in fallbacks {
                    if let Ok(Some(fb_idx)) = query_feature_index(dev, use_long, dev_idx, feat_id) {
                        let mut fb_feat = ctor(fb_idx);
                        if let Ok(fb_res @ ParsedBattery::Active { .. }) =
                            query_battery_feature(dev, use_long, dev_idx, &mut fb_feat)
                        {
                            *feature = fb_feat;
                            return Ok(fb_res);
                        }
                    }
                }
            }
            Ok(parsed)
        }
        BatteryFeature::BatteryStatus(idx) => {
            // CMD_BATTERY_LEVEL_STATUS_GET_BATTERY_LEVEL_STATUS = func 0x00
            let params = hidpp_request(dev, use_long, dev_idx, idx, 0x00, [0, 0, 0])?;
            parse_battery_status(&params).ok_or(HidppError::ProtocolError(0))
        }
        BatteryFeature::BatteryVoltage(idx) => {
            // CMD_BATTERY_VOLTAGE_GET_BATTERY_VOLTAGE = func 0x00
            let params = hidpp_request(dev, use_long, dev_idx, idx, 0x00, [0, 0, 0])?;
            parse_battery_voltage(&params).ok_or(HidppError::ProtocolError(0))
        }
        BatteryFeature::AdcMeasurement(idx) => {
            // CMD_ADC_MEASUREMENT_GET_ADC_MEASUREMENT = func 0x00
            let params = hidpp_request(dev, use_long, dev_idx, idx, 0x00, [0, 0, 0])?;
            parse_adc_measurement(&params).ok_or(HidppError::ProtocolError(0))
        }
    }
}

pub fn parse_unified_battery(params: &[u8]) -> Option<ParsedBattery> {
    if params.len() < 3 {
        return None;
    }
    let soc = params[0];
    let level_flags = params[1];
    let status = params[2];
    let ext_power = params.get(3).copied().unwrap_or(0);

    // Status: 0=discharging, 1=recharging, 2=almost full, 3=charged, 4=slow recharge, >=5=error
    if status >= 5 && soc == 0 {
        return Some(ParsedBattery::Offline);
    }

    let pct = if (1..=100).contains(&soc) {
        soc
    } else if soc == 0 {
        if (level_flags & 0x08) != 0 {
            90
        } else if (level_flags & 0x04) != 0 {
            50
        } else if (level_flags & 0x02) != 0 {
            20
        } else if (level_flags & 0x01) != 0 {
            5
        } else {
            0
        }
    } else {
        return None;
    };

    let charging = matches!(status, 1 | 2 | 4) || (status == 3 && ext_power == 1);
    Some(ParsedBattery::Active {
        level: pct,
        charging,
    })
}

pub fn parse_battery_status(params: &[u8]) -> Option<ParsedBattery> {
    if params.len() < 3 {
        return None;
    }
    let level = params[0];
    let status = params[2];

    if status >= 5 && level == 0 {
        return Some(ParsedBattery::Offline);
    }
    if level == 0 && status == 0 {
        // HID++ 2.0 0x1000 reports 0/0 when wireless device just went unreachable on some firmwares
        return Some(ParsedBattery::Offline);
    }
    if level > 100 {
        return None;
    }
    let charging = matches!(status, 1..=4);
    Some(ParsedBattery::Active { level, charging })
}

pub fn parse_battery_voltage(params: &[u8]) -> Option<ParsedBattery> {
    if params.len() < 3 {
        return None;
    }
    let mv = u16::from_be_bytes([params[0], params[1]]);
    if mv < 2500 {
        return Some(ParsedBattery::Offline);
    }
    let flags = params[2];
    let ext_power = (flags & 0x80) != 0;
    let chg_state = flags & 0x07;
    let charging = ext_power && matches!(chg_state, 0x00..=0x01);
    let level = lipo_mv_to_percent(mv);
    Some(ParsedBattery::Active { level, charging })
}

pub fn parse_adc_measurement(params: &[u8]) -> Option<ParsedBattery> {
    if params.len() < 3 {
        return None;
    }
    let mv = u16::from_be_bytes([params[0], params[1]]);
    let flags = params[2];
    // HeadsetControl: flags == 0x00 or very low mV means Lightspeed headset is switched off.
    if flags == 0x00 || mv < 2500 {
        return Some(ParsedBattery::Offline);
    }
    let charging = (flags & 0x02) != 0 || flags == 0x03;
    let level = lipo_mv_to_percent(mv);
    Some(ParsedBattery::Active { level, charging })
}

pub fn lipo_mv_to_percent(mv: u16) -> u8 {
    const CURVE: &[(u16, u8)] = &[
        (4180, 100),
        (4060, 90),
        (3980, 80),
        (3920, 70),
        (3870, 60),
        (3820, 50),
        (3790, 40),
        (3770, 30),
        (3740, 20),
        (3680, 10),
        (3500, 0),
    ];

    if mv >= CURVE[0].0 {
        return 100;
    }
    if mv <= CURVE[CURVE.len() - 1].0 {
        return 0;
    }

    for window in CURVE.windows(2) {
        let (hi_mv, hi_pct) = window[0];
        let (lo_mv, lo_pct) = window[1];
        if mv <= hi_mv && mv >= lo_mv {
            let span_mv = (hi_mv - lo_mv) as u32;
            let span_pct = (hi_pct - lo_pct) as u32;
            let offset = (mv - lo_mv) as u32;
            let interpolated = lo_pct as u32 + (offset * span_pct + span_mv / 2) / span_mv;
            return interpolated.min(100) as u8;
        }
    }
    0
}

fn query_device_name_and_kind(
    dev: &HidDevice,
    use_long: bool,
    dev_idx: u8,
    connection: ConnectionType,
    fallback_usb_name: Option<&str>,
) -> (String, DeviceKind) {
    let mut resolved_name: Option<String> = None;
    let mut resolved_kind: Option<DeviceKind> = None;

    if let Ok(Some(feat_idx)) =
        query_feature_index(dev, use_long, dev_idx, FEAT_DEVICE_TYPE_AND_NAME)
    {
        // func 0x00: getDeviceNameCount -> params[0]
        if let Ok(count_params) = hidpp_request(dev, use_long, dev_idx, feat_idx, 0x00, [0, 0, 0]) {
            let total_len = count_params.first().copied().unwrap_or(0) as usize;
            if (1..=64).contains(&total_len) {
                let mut raw_bytes = Vec::with_capacity(total_len);
                while raw_bytes.len() < total_len {
                    let offset = raw_bytes.len() as u8;
                    let Ok(chunk) =
                        hidpp_request(dev, use_long, dev_idx, feat_idx, 0x01, [offset, 0, 0])
                    else {
                        break;
                    };
                    if chunk.is_empty() {
                        break;
                    }
                    let remaining = total_len - raw_bytes.len();
                    let take_n = chunk
                        .iter()
                        .position(|&b| b == 0)
                        .unwrap_or(chunk.len())
                        .min(remaining);
                    if take_n == 0 {
                        break;
                    }
                    raw_bytes.extend_from_slice(&chunk[..take_n]);
                }
                let s = String::from_utf8_lossy(&raw_bytes).trim().to_string();
                if !s.is_empty() {
                    resolved_name = Some(prefix_logitech_brand(&s));
                }
            }
        }

        // func 0x02: getDeviceType -> params[0]
        if let Ok(type_params) = hidpp_request(dev, use_long, dev_idx, feat_idx, 0x02, [0, 0, 0]) {
            if let Some(&dev_type) = type_params.first() {
                resolved_kind = map_hidpp_device_type(dev_type);
            }
        }
    }

    let final_name = resolved_name
        .or_else(|| fallback_usb_name.map(prefix_logitech_brand))
        .unwrap_or_else(|| "Logitech Wireless".to_string());

    let final_kind = resolved_kind.unwrap_or_else(|| infer_device_kind(&final_name, connection));
    (final_name, final_kind)
}

fn map_hidpp_device_type(dev_type: u8) -> Option<DeviceKind> {
    match dev_type {
        0 | 2 => Some(DeviceKind::Keyboard), // Keyboard / Numpad
        3..=5 => Some(DeviceKind::Mouse),    // Mouse / Touchpad / Trackball
        8 => Some(DeviceKind::Headphones),   // Headset
        11 => Some(DeviceKind::Gamepad),     // Gamepad
        _ => None,
    }
}

fn prefix_logitech_brand(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed
        .as_bytes()
        .get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"logi"))
    {
        trimmed.to_string()
    } else {
        format!("Logitech {trimmed}")
    }
}

fn clean_logitech_usb_name(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if [
        "usb receiver",
        "logitech usb receiver",
        "lightspeed receiver",
        "bolt receiver",
        "logi bolt receiver",
        "unifying receiver",
    ]
    .iter()
    .any(|g| s.eq_ignore_ascii_case(g))
    {
        return None;
    }
    Some(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_matches_hidpp20_packets_and_errors() {
        let req = build_hidpp_request(true, 0x01, 0x06, 0x01, [0, 0, 0]);
        assert_eq!(req.len(), 20);
        assert_eq!(req[0], 0x11);
        assert_eq!(req[1], 0x01);
        assert_eq!(req[2], 0x06);
        assert_eq!(req[3], 0x1A); // func 1, sw_id 0x0A

        // Matching reply
        let mut reply = [0u8; 20];
        reply[0] = 0x11;
        reply[1] = 0x01;
        reply[2] = 0x06;
        reply[3] = 0x1A;
        reply[4] = 84; // 84%
        reply[5] = 0x08;
        reply[6] = 0x01; // Charging
        assert_eq!(
            match_hidpp_response(&reply, 0x01, 0x06, 0x01),
            HidppPacketMatch::Reply(&reply[4..20])
        );
        assert_eq!(
            parse_unified_battery(&reply[4..20]),
            Some(ParsedBattery::Active {
                level: 84,
                charging: true
            })
        );

        // HID++ 1.0 receiver error 0x04 -> DeviceOffline (sleeping wireless mouse)
        let err_sleep = [0x10, 0x01, 0x8F, 0x06, 0x1A, 0x04, 0x00];
        assert_eq!(
            match_hidpp_response(&err_sleep, 0x01, 0x06, 0x01),
            HidppPacketMatch::Error(HidppError::DeviceOffline)
        );

        // HID++ 1.0 receiver error 0x08 -> NoSuchDevice (unpaired Unifying/Bolt slot)
        let err_empty = [0x10, 0x03, 0x8F, 0x00, 0x1A, 0x08, 0x00];
        assert_eq!(
            match_hidpp_response(&err_empty, 0x03, 0x00, 0x01),
            HidppPacketMatch::Error(HidppError::NoSuchDevice)
        );
    }

    #[test]
    fn parses_voltage_and_adc_headset_battery() {
        // 4060 mV = 90%, flags = 0x80 (external power charging)
        let v_bytes = 4060u16.to_be_bytes();
        assert_eq!(
            parse_battery_voltage(&[v_bytes[0], v_bytes[1], 0x80]),
            Some(ParsedBattery::Active {
                level: 90,
                charging: true
            })
        );

        // Lightspeed headset ADC (0x1F20): flags == 0x00 means powered off
        assert_eq!(
            parse_adc_measurement(&[v_bytes[0], v_bytes[1], 0x00]),
            Some(ParsedBattery::Offline)
        );
        // Powered on discharging (flags == 0x01) at 3820 mV -> 50%
        let mid = 3820u16.to_be_bytes();
        assert_eq!(
            parse_adc_measurement(&[mid[0], mid[1], 0x01]),
            Some(ParsedBattery::Active {
                level: 50,
                charging: false
            })
        );
    }

    #[test]
    fn deduplicates_wired_charging_and_sleeping_dongle_entry() {
        let entries = vec![
            DeviceBattery {
                id: "logi-dongle-1".to_string(),
                name: "Logitech PRO X Superlight".to_string(),
                level: None,
                charging: false,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            },
            DeviceBattery {
                id: "logi-wired-255".to_string(),
                name: "Logitech PRO X Superlight".to_string(),
                level: BatteryLevel::new(62),
                charging: true,
                connection: ConnectionType::Wired,
                kind: DeviceKind::Mouse,
            },
        ];

        let deduped = deduplicate_by_active_name(entries);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].level, BatteryLevel::new(62));
        assert!(deduped[0].charging);
        assert_eq!(deduped[0].connection, ConnectionType::Wired);
    }

    proptest::proptest! {
        #[test]
        fn prefix_logitech_brand_never_panics_on_multibyte_utf8(s in "\\PC{0,32}") {
            let out = prefix_logitech_brand(&s);
            proptest::prop_assert!(!out.is_empty());
        }
    }
}
