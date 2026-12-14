use std::collections::{HashMap, HashSet};
use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Locate_DevNodeW, CM_LOCATE_DEVNODE_NORMAL, CR_BUFFER_SMALL,
    CR_SUCCESS, DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDevicePropertyW, SP_DEVINFO_DATA,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName,
    DEVPKEY_Device_InstanceId, DEVPKEY_Device_Parent, DEVPKEY_NAME, DEVPROPKEY, DEVPROPTYPE,
    DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING,
    DEVPROP_TYPE_UINT32,
};
use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;

use crate::model::{
    contains_ci, infer_device_kind, BatteryLevel, BatteryProvider, ConnectionType, DeviceBattery,
};

/// DEVPKEY_Bluetooth_Battery: {104EA319-6EE2-4701-BD47-8DDBF425BBE5}, PID 2
const DEVPKEY_BLUETOOTH_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_values(
        0x104EA319,
        0x6EE2,
        0x4701,
        [0xBD, 0x47, 0x8D, 0xDB, 0xF4, 0x25, 0xBB, 0xE5],
    ),
    pid: 2,
};

/// DEVPKEY_Device_IsConnected: {83DA6326-97A6-4088-9453-A1923F573B29}, PID 15
const DEVPKEY_DEVICE_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_values(
        0x83DA6326,
        0x97A6,
        0x4088,
        [0x94, 0x53, 0xA1, 0x92, 0x3F, 0x57, 0x3B, 0x29],
    ),
    pid: 15,
};

const BT_ENUMERATORS: [PCWSTR; 4] = [
    w!("BTHENUM"),
    w!("BTHLEDevice"),
    w!("BTHLE"),
    w!("BTH"),
];

const MAX_PARENT_DEPTH: usize = 4;

pub struct BluetoothProvider;

struct DevInfoSet(HDEVINFO);

impl Drop for DevInfoSet {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

impl BatteryProvider for BluetoothProvider {
    fn name(&self) -> &'static str {
        "Bluetooth"
    }

    fn poll(&self) -> Vec<DeviceBattery> {
        poll_bluetooth_devices()
    }
}

fn poll_bluetooth_devices() -> Vec<DeviceBattery> {
    let mut raw_entries: Vec<(String, String, BatteryLevel)> = Vec::new();
    let mut visited_instances: HashSet<String> = HashSet::new();

    for enumerator in BT_ENUMERATORS {
        let hdev = unsafe {
            SetupDiGetClassDevsW(
                None,
                enumerator,
                None,
                DIGCF_PRESENT | DIGCF_ALLCLASSES,
            )
        };
        let Ok(hdev) = hdev else {
            continue;
        };
        if hdev.is_invalid() {
            continue;
        }
        let _guard = DevInfoSet(hdev);

        let mut index = 0u32;
        loop {
            let mut dev_info_data = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };

            if unsafe { SetupDiEnumDeviceInfo(hdev, index, &mut dev_info_data) }.is_err() {
                break;
            }
            index += 1;

            let Some((prop_type, battery_bytes)) =
                get_device_property_bytes(hdev, &dev_info_data, &DEVPKEY_BLUETOOTH_BATTERY)
            else {
                continue;
            };

            let Some(pct) = parse_battery_percentage(prop_type, &battery_bytes) else {
                continue;
            };

            let instance_id =
                get_device_property_string(hdev, &dev_info_data, &DEVPKEY_Device_InstanceId);
            if let Some(ref inst) = instance_id {
                if !visited_instances.insert(inst.to_ascii_uppercase()) {
                    continue;
                }
            }

            let Some(name) = resolve_connected_device_name(hdev, &dev_info_data) else {
                // Device or one of its parent Bluetooth nodes explicitly reports disconnected.
                continue;
            };

            let dedup_key = get_container_id_key(hdev, &dev_info_data)
                .or(instance_id)
                .unwrap_or_else(|| format!("idx-{}", index));

            raw_entries.push((dedup_key, name, pct));
        }
    }

    deduplicate_bluetooth_entries(raw_entries)
}

/// Checks connection state and resolves the best friendly name across the node and up to
/// `MAX_PARENT_DEPTH` ancestor devnodes. Returns `None` if the device is disconnected.
fn resolve_connected_device_name(
    hdev: HDEVINFO,
    dev_info_data: &SP_DEVINFO_DATA,
) -> Option<String> {
    let mut known_connected = get_device_is_connected(hdev, dev_info_data);
    if known_connected == Some(false) {
        return None;
    }

    let mut best_name = get_best_device_name(hdev, dev_info_data).unwrap_or_default();
    let mut next_parent =
        get_device_property_string(hdev, dev_info_data, &DEVPKEY_Device_Parent);

    for _ in 0..MAX_PARENT_DEPTH {
        if known_connected == Some(true) && !is_generic_bt_name(&best_name) {
            break;
        }
        let Some(parent_id) = next_parent.take() else {
            break;
        };
        let Some(devinst) = locate_devnode(&parent_id) else {
            break;
        };

        if known_connected.is_none() {
            if let Some(conn) = get_devnode_is_connected(devinst) {
                if !conn {
                    return None;
                }
                known_connected = Some(true);
            }
        }

        if is_generic_bt_name(&best_name) {
            if let Some(parent_name) = get_devnode_best_name(devinst) {
                if !is_generic_bt_name(&parent_name) || best_name.is_empty() {
                    best_name = parent_name;
                }
            }
        }

        next_parent = get_devnode_property_string(devinst, &DEVPKEY_Device_Parent);
    }

    if best_name.trim().is_empty() {
        best_name = "Dispositivo Bluetooth".to_string();
    }

    Some(best_name)
}

fn get_device_is_connected(hdev: HDEVINFO, dev_info_data: &SP_DEVINFO_DATA) -> Option<bool> {
    let (prop_type, bytes) =
        get_device_property_bytes(hdev, dev_info_data, &DEVPKEY_DEVICE_IS_CONNECTED)?;
    parse_devprop_boolean(prop_type, &bytes)
}

fn get_devnode_is_connected(devinst: u32) -> Option<bool> {
    let (prop_type, bytes) = get_devnode_property_bytes(devinst, &DEVPKEY_DEVICE_IS_CONNECTED)?;
    parse_devprop_boolean(prop_type, &bytes)
}

fn parse_devprop_boolean(prop_type: DEVPROPTYPE, bytes: &[u8]) -> Option<bool> {
    if prop_type != DEVPROP_TYPE_BOOLEAN || bytes.is_empty() {
        return None;
    }
    Some(bytes[0] != 0)
}

fn get_device_property_bytes(
    hdev: HDEVINFO,
    dev_info_data: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<(DEVPROPTYPE, Vec<u8>)> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut required_size = 0u32;

    let first = unsafe {
        SetupDiGetDevicePropertyW(
            hdev,
            dev_info_data,
            key,
            &mut prop_type,
            None,
            Some(&mut required_size),
            0,
        )
    };

    if let Err(err) = first {
        if err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult() {
            return None;
        }
    }

    if required_size == 0 {
        return None;
    }

    let mut buffer = vec![0u8; required_size as usize];
    let mut actual_size = 0u32;
    let second = unsafe {
        SetupDiGetDevicePropertyW(
            hdev,
            dev_info_data,
            key,
            &mut prop_type,
            Some(buffer.as_mut_slice()),
            Some(&mut actual_size),
            0,
        )
    };

    if second.is_err() {
        return None;
    }

    if actual_size > 0 && (actual_size as usize) < buffer.len() {
        buffer.truncate(actual_size as usize);
    }

    Some((prop_type, buffer))
}

fn get_device_property_string(
    hdev: HDEVINFO,
    dev_info_data: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<String> {
    let (prop_type, bytes) = get_device_property_bytes(hdev, dev_info_data, key)?;
    if prop_type != DEVPROP_TYPE_STRING {
        return None;
    }
    decode_utf16_bytes(&bytes)
}

fn get_best_device_name(hdev: HDEVINFO, dev_info_data: &SP_DEVINFO_DATA) -> Option<String> {
    for key in [
        &DEVPKEY_Device_FriendlyName,
        &DEVPKEY_NAME,
        &DEVPKEY_Device_DeviceDesc,
    ] {
        if let Some(val) = get_device_property_string(hdev, dev_info_data, key) {
            if !val.trim().is_empty() {
                return Some(val);
            }
        }
    }
    None
}

fn locate_devnode(instance_id: &str) -> Option<u32> {
    let wide_id: Vec<u16> = instance_id.encode_utf16().chain(std::iter::once(0)).collect();
    let mut devinst = 0u32;
    let cr = unsafe {
        CM_Locate_DevNodeW(
            &mut devinst,
            PCWSTR(wide_id.as_ptr()),
            CM_LOCATE_DEVNODE_NORMAL,
        )
    };
    (cr == CR_SUCCESS).then_some(devinst)
}

fn get_devnode_property_string(devinst: u32, key: &DEVPROPKEY) -> Option<String> {
    let (prop_type, bytes) = get_devnode_property_bytes(devinst, key)?;
    if prop_type != DEVPROP_TYPE_STRING {
        return None;
    }
    decode_utf16_bytes(&bytes)
}

fn get_devnode_best_name(devinst: u32) -> Option<String> {
    for key in [
        &DEVPKEY_Device_FriendlyName,
        &DEVPKEY_NAME,
        &DEVPKEY_Device_DeviceDesc,
    ] {
        if let Some(s) = get_devnode_property_string(devinst, key) {
            if !s.trim().is_empty() {
                return Some(s);
            }
        }
    }
    None
}

fn get_devnode_property_bytes(devinst: u32, key: &DEVPROPKEY) -> Option<(DEVPROPTYPE, Vec<u8>)> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut size = 0u32;
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(devinst, key, &mut prop_type, None, &mut size, 0)
    };
    if cr != CR_BUFFER_SMALL && cr != CR_SUCCESS {
        return None;
    }
    if size == 0 {
        return None;
    }

    let mut buffer = vec![0u8; size as usize];
    let cr2 = unsafe {
        CM_Get_DevNode_PropertyW(
            devinst,
            key,
            &mut prop_type,
            Some(buffer.as_mut_ptr()),
            &mut size,
            0,
        )
    };
    if cr2 != CR_SUCCESS {
        return None;
    }
    if (size as usize) < buffer.len() {
        buffer.truncate(size as usize);
    }
    Some((prop_type, buffer))
}

fn get_container_id_key(hdev: HDEVINFO, dev_info_data: &SP_DEVINFO_DATA) -> Option<String> {
    let (prop_type, bytes) =
        get_device_property_bytes(hdev, dev_info_data, &DEVPKEY_Device_ContainerId)?;
    if prop_type != DEVPROP_TYPE_GUID || bytes.len() != 16 {
        return None;
    }
    if bytes.iter().all(|&b| b == 0) {
        return None;
    }
    let mut hex = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{:02x}", b);
    }
    Some(hex)
}

fn decode_utf16_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 {
        return None;
    }
    let mut stack = [0u16; 128];
    let pair_count = bytes.len() / 2;
    let decoded = if pair_count <= stack.len() {
        for (i, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
            let code = u16::from_le_bytes(*chunk);
            if code == 0 {
                let s = String::from_utf16_lossy(&stack[..i]);
                let trimmed = s.trim();
                return (!trimmed.is_empty()).then(|| trimmed.to_string());
            }
            stack[i] = code;
        }
        String::from_utf16_lossy(&stack[..pair_count])
    } else {
        let u16s: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        let len = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
        String::from_utf16_lossy(&u16s[..len])
    };
    let trimmed = decoded.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn parse_battery_percentage(prop_type: DEVPROPTYPE, bytes: &[u8]) -> Option<BatteryLevel> {
    match (prop_type, bytes.len()) {
        (DEVPROP_TYPE_BYTE, 1) | (_, 1) => BatteryLevel::new(bytes[0]),
        (DEVPROP_TYPE_UINT32, 4) | (_, 4) => {
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            u8::try_from(raw).ok().and_then(BatteryLevel::new)
        }
        _ => None,
    }
}

fn is_generic_bt_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return true;
    }
    contains_ci(trimmed, "hands-free")
        || contains_ci(trimmed, "bluetooth low energy")
        || contains_ci(trimmed, "generic attribute")
        || contains_ci(trimmed, "battery service")
        || contains_ci(trimmed, "avrcp")
        || contains_ci(trimmed, "hid device")
        || [
            "dispositivo bluetooth",
            "bluetooth device",
            "audio",
            "stereo",
            "headset",
            "headphones",
            "gatt",
        ]
        .iter()
        .any(|g| trimmed.eq_ignore_ascii_case(g))
}

fn choose_preferred_name(current: &str, candidate: &str) -> String {
    let cur_generic = is_generic_bt_name(current);
    let cand_generic = is_generic_bt_name(candidate);

    if cur_generic && !cand_generic {
        return candidate.to_string();
    }
    if !cur_generic && cand_generic {
        return current.to_string();
    }
    let cand_trimmed = candidate.trim();
    let cur_trimmed = current.trim();
    let cand_chars = cand_trimmed.chars().count();
    let cur_chars = cur_trimmed.chars().count();

    if cand_chars >= 4 && cand_chars < cur_chars {
        return cand_trimmed.to_string();
    }
    current.to_string()
}

pub(crate) fn deduplicate_bluetooth_entries(
    entries: Vec<(String, String, BatteryLevel)>,
) -> Vec<DeviceBattery> {
    let mut map: HashMap<String, (String, BatteryLevel)> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    for (key, name, level) in entries {
        if let Some((existing_name, existing_level)) = map.get_mut(&key) {
            *existing_name = choose_preferred_name(existing_name, &name);
            if existing_level.get() == 0 || level.get() > 0 {
                *existing_level = level;
            }
        } else {
            order.push(key.clone());
            map.insert(key, (name, level));
        }
    }

    order
        .into_iter()
        .filter_map(|key| {
            map.remove(&key).map(|(name, level)| {
                let kind = infer_device_kind(&name, ConnectionType::Bluetooth);
                DeviceBattery {
                    id: format!("bt-{}", key),
                    name,
                    level: Some(level),
                    charging: false,
                    connection: ConnectionType::Bluetooth,
                    kind,
                }
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_prefers_non_generic_shorter_name_and_ignores_tiny_junk() {
        let entries = vec![
            (
                "container-1".to_string(),
                "Sony WH-1000XM4 Hands-Free AG Audio".to_string(),
                BatteryLevel::clamped(80),
            ),
            (
                "container-1".to_string(),
                "Sony WH-1000XM4".to_string(),
                BatteryLevel::clamped(80),
            ),
            (
                "container-1".to_string(),
                "BT".to_string(),
                BatteryLevel::MIN,
            ),
            (
                "container-2".to_string(),
                "Keychron K2".to_string(),
                BatteryLevel::clamped(55),
            ),
        ];

        let devices = deduplicate_bluetooth_entries(entries);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].id, "bt-container-1");
        assert_eq!(devices[0].name, "Sony WH-1000XM4");
        assert_eq!(devices[0].level, BatteryLevel::new(80));
        assert_eq!(devices[0].connection, ConnectionType::Bluetooth);
        assert_eq!(devices[1].name, "Keychron K2");
        assert_eq!(devices[1].level, BatteryLevel::new(55));
    }

    #[test]
    fn parses_1_byte_and_4_byte_battery() {
        assert_eq!(parse_battery_percentage(DEVPROP_TYPE_BYTE, &[75]), BatteryLevel::new(75));
        assert_eq!(
            parse_battery_percentage(DEVPROP_TYPE_BYTE, &[100]),
            BatteryLevel::new(100)
        );
        assert_eq!(parse_battery_percentage(DEVPROP_TYPE_BYTE, &[255]), None);
        assert_eq!(
            parse_battery_percentage(DEVPROP_TYPE_UINT32, &42u32.to_le_bytes()),
            BatteryLevel::new(42)
        );
        assert_eq!(
            parse_battery_percentage(DEVPROP_TYPE_UINT32, &120u32.to_le_bytes()),
            None
        );
    }

    #[test]
    fn parses_devprop_boolean_connected_flag() {
        assert_eq!(parse_devprop_boolean(DEVPROP_TYPE_BOOLEAN, &[0xFF]), Some(true));
        assert_eq!(parse_devprop_boolean(DEVPROP_TYPE_BOOLEAN, &[0x00]), Some(false));
        assert_eq!(parse_devprop_boolean(DEVPROP_TYPE_BYTE, &[0xFF]), None);
    }

    #[test]
    fn exhaustive_bluetooth_byte_battery_domain() {
        for b in 0u8..=255u8 {
            let res = parse_battery_percentage(DEVPROP_TYPE_BYTE, &[b]);
            if b <= 100 {
                assert_eq!(res, BatteryLevel::new(b));
            } else {
                assert_eq!(res, None);
            }
        }
    }

    proptest::proptest! {
        #[test]
        fn fuzz_bluetooth_decode_and_dedup(
            raw in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..128),
            entries in proptest::collection::vec(
                ("[a-z0-9]{1,8}", "\\PC{0,32}", 0u8..=100u8),
                0..24
            )
        ) {
            let _ = decode_utf16_bytes(&raw);
            let typed: Vec<(String, String, BatteryLevel)> = entries
                .into_iter()
                .map(|(k, n, l)| (k, n, BatteryLevel::clamped(l)))
                .collect();
            let deduped = deduplicate_bluetooth_entries(typed);
            for d in deduped {
                proptest::prop_assert!(d.level.is_some());
            }
        }
    }
}
