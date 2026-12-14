pub mod bluetooth;
pub mod corsair;
pub mod hid_hub;
pub mod hyperx;
pub mod logitech;
pub mod oem_mice;
pub mod other_headsets;
pub mod razer;
pub mod redragon;
pub mod steelseries;
pub mod xbox360;

use crate::model::{
    contains_ci, eq_trimmed_ignore_case, BatteryProvider, ConnectionType, DeviceBattery, DeviceKind,
};
use crate::providers::hid_hub::HidHubProvider;

pub fn default_providers() -> Vec<Box<dyn BatteryProvider>> {
    let hid_hub = HidHubProvider::new(vec![
        Box::new(redragon::RedragonProvider::new()),
        Box::new(logitech::LogitechProvider::new()),
        Box::new(razer::RazerProvider::new()),
        Box::new(steelseries::SteelSeriesProvider::new()),
        Box::new(corsair::CorsairProvider::new()),
        Box::new(hyperx::HyperXProvider::new()),
        Box::new(other_headsets::OtherHeadsetsProvider::new()),
        Box::new(oem_mice::OemMiceProvider::new()),
    ]);

    vec![
        Box::new(bluetooth::BluetoothProvider),
        Box::new(xbox360::Xbox360Provider),
        Box::new(hid_hub),
    ]
}

/// Polls all providers and removes cross-provider duplicates (such as an Xbox controller
/// seen via both Bluetooth and XInput, or a dual-mode mouse active on Bluetooth while its
/// 2.4 GHz dongle sits idle).
pub fn poll_all_providers(providers: &[Box<dyn BatteryProvider>]) -> Vec<DeviceBattery> {
    let mut collected = Vec::with_capacity(8);
    for provider in providers {
        collected.extend(provider.poll());
    }
    deduplicate_cross_provider(collected)
}

const MAX_XBOX_BT_XINPUT_LEVEL_DIFF: u8 = 30;

fn is_bluetooth_xbox_gamepad(dev: &DeviceBattery) -> bool {
    dev.connection == ConnectionType::Bluetooth
        && dev.kind == DeviceKind::Gamepad
        && contains_ci(&dev.name, "xbox")
}

pub fn deduplicate_cross_provider(devices: Vec<DeviceBattery>) -> Vec<DeviceBattery> {
    let n = devices.len();
    if n <= 1 {
        return devices;
    }

    let mut suppressed_xinput = vec![false; n];
    let mut used_bt = vec![false; n];

    // Only consider active (level.is_some()) BT Xbox and XInput wireless controllers
    // so a None-level device never prevents pairing or breaks the early-exit invariant.
    let bt_active_count = devices
        .iter()
        .filter(|d| d.level.is_some() && is_bluetooth_xbox_gamepad(d))
        .count();

    if bt_active_count > 0 {
        let mut candidates: Vec<(u8, usize, usize)> = Vec::with_capacity(bt_active_count * 2);
        for (bt_idx, bt_dev) in devices.iter().enumerate() {
            let Some(bt_lvl) = bt_dev.level else {
                continue;
            };
            if !is_bluetooth_xbox_gamepad(bt_dev) {
                continue;
            }
            for (x_idx, x_dev) in devices.iter().enumerate() {
                if x_dev.connection != ConnectionType::XboxWireless
                    || x_dev.kind != DeviceKind::Gamepad
                {
                    continue;
                }
                if let Some(x_lvl) = x_dev.level {
                    let diff = bt_lvl.get().abs_diff(x_lvl.get());
                    if diff <= MAX_XBOX_BT_XINPUT_LEVEL_DIFF {
                        candidates.push((diff, x_idx, bt_idx));
                    }
                }
            }
        }

        candidates.sort_unstable();

        let mut matched_bt = 0usize;
        for (_, x_idx, bt_idx) in candidates {
            if !used_bt[bt_idx] && !suppressed_xinput[x_idx] {
                used_bt[bt_idx] = true;
                suppressed_xinput[x_idx] = true;
                matched_bt += 1;
                if matched_bt == bt_active_count {
                    break;
                }
            }
        }
    }

    // Determine which sleeping (level.is_none()) entries have an active counterpart of the same name.
    let mut drop_sleeping = vec![false; n];
    for (idx, dev) in devices.iter().enumerate() {
        if suppressed_xinput[idx] || dev.level.is_some() {
            continue;
        }
        let has_active = devices.iter().enumerate().any(|(j, other)| {
            j != idx
                && !suppressed_xinput[j]
                && other.level.is_some()
                && eq_trimmed_ignore_case(&other.name, &dev.name)
        });
        drop_sleeping[idx] = has_active;
    }

    let mut out = Vec::with_capacity(n);
    for (idx, dev) in devices.into_iter().enumerate() {
        if suppressed_xinput[idx] || drop_sleeping[idx] {
            continue;
        }
        out.push(dev);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BatteryLevel;

    #[test]
    fn suppresses_duplicate_xinput_entry_for_bluetooth_xbox_controller() {
        let devices = vec![
            DeviceBattery {
                id: "bt-1".to_string(),
                name: "Xbox Wireless Controller".to_string(),
                level: BatteryLevel::new(78),
                charging: false,
                connection: ConnectionType::Bluetooth,
                kind: DeviceKind::Gamepad,
            },
            DeviceBattery {
                id: "xbox-0".to_string(),
                name: "Xbox Controller #1".to_string(),
                level: BatteryLevel::new(70),
                charging: false,
                connection: ConnectionType::XboxWireless,
                kind: DeviceKind::Gamepad,
            },
            DeviceBattery {
                id: "xbox-1".to_string(),
                name: "Xbox Controller #2".to_string(),
                level: BatteryLevel::new(100),
                charging: false,
                connection: ConnectionType::XboxWireless,
                kind: DeviceKind::Gamepad,
            },
        ];

        let deduped = deduplicate_cross_provider(devices);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].id, "bt-1");
        assert_eq!(deduped[0].level, BatteryLevel::new(78));
        assert_eq!(deduped[1].id, "xbox-1");
    }

    #[test]
    fn suppresses_sleeping_dongle_when_same_device_is_active_on_bluetooth() {
        let devices = vec![
            DeviceBattery {
                id: "bt-mx".to_string(),
                name: "Logitech MX Master 3S".to_string(),
                level: BatteryLevel::new(85),
                charging: false,
                connection: ConnectionType::Bluetooth,
                kind: DeviceKind::Mouse,
            },
            DeviceBattery {
                id: "logi-bolt-1".to_string(),
                name: "Logitech MX Master 3S".to_string(),
                level: None,
                charging: false,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            },
        ];

        let deduped = deduplicate_cross_provider(devices);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].connection, ConnectionType::Bluetooth);
        assert_eq!(deduped[0].level, BatteryLevel::new(85));
    }

    #[test]
    fn preserves_xbox360_controller_when_mixed_with_bluetooth_xbox_controller() {
        let devices = vec![
            DeviceBattery {
                id: "bt-series".to_string(),
                name: "Xbox Wireless Controller".to_string(),
                level: BatteryLevel::new(78),
                charging: false,
                connection: ConnectionType::Bluetooth,
                kind: DeviceKind::Gamepad,
            },
            // Slot 0 is an Xbox 360 Wireless controller at 35% (Low)
            DeviceBattery {
                id: "xbox-0".to_string(),
                name: "Xbox Controller #1".to_string(),
                level: BatteryLevel::new(35),
                charging: false,
                connection: ConnectionType::XboxWireless,
                kind: DeviceKind::Gamepad,
            },
            // Slot 1 is the XInput shadow of the Bluetooth Xbox controller (70% Medium)
            DeviceBattery {
                id: "xbox-1".to_string(),
                name: "Xbox Controller #2".to_string(),
                level: BatteryLevel::new(70),
                charging: false,
                connection: ConnectionType::XboxWireless,
                kind: DeviceKind::Gamepad,
            },
        ];

        let deduped = deduplicate_cross_provider(devices);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].id, "bt-series");
        assert_eq!(deduped[1].id, "xbox-0");
        assert_eq!(deduped[1].level, BatteryLevel::new(35));
    }

    #[test]
    fn does_not_hide_xbox360_when_bluetooth_xbox_has_no_matching_xinput_bucket() {
        let devices = vec![
            DeviceBattery {
                id: "bt-series".to_string(),
                name: "Xbox Wireless Controller".to_string(),
                level: BatteryLevel::new(90),
                charging: false,
                connection: ConnectionType::Bluetooth,
                kind: DeviceKind::Gamepad,
            },
            DeviceBattery {
                id: "xbox-0".to_string(),
                name: "Xbox Controller #1".to_string(),
                level: BatteryLevel::new(10),
                charging: false,
                connection: ConnectionType::XboxWireless,
                kind: DeviceKind::Gamepad,
            },
        ];

        let deduped = deduplicate_cross_provider(devices);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].id, "bt-series");
        assert_eq!(deduped[1].id, "xbox-0");
    }
}
