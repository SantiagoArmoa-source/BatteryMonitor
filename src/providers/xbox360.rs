use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::UI::Input::XboxController::{
    XInputGetBatteryInformation, BATTERY_DEVTYPE_GAMEPAD, BATTERY_LEVEL, BATTERY_LEVEL_EMPTY,
    BATTERY_LEVEL_FULL, BATTERY_LEVEL_LOW, BATTERY_LEVEL_MEDIUM, BATTERY_TYPE,
    BATTERY_TYPE_ALKALINE, BATTERY_TYPE_DISCONNECTED, BATTERY_TYPE_NIMH, BATTERY_TYPE_UNKNOWN,
    BATTERY_TYPE_WIRED, XINPUT_BATTERY_INFORMATION,
};

use crate::model::{BatteryLevel, BatteryProvider, ConnectionType, DeviceBattery, DeviceKind};

pub struct Xbox360Provider;

impl BatteryProvider for Xbox360Provider {
    fn name(&self) -> &'static str {
        "Xbox (XInput)"
    }

    fn poll(&self) -> Vec<DeviceBattery> {
        let mut devices = Vec::with_capacity(4);
        for user_index in 0..4u32 {
            let mut info = XINPUT_BATTERY_INFORMATION::default();
            let res = unsafe {
                XInputGetBatteryInformation(user_index, BATTERY_DEVTYPE_GAMEPAD, &mut info)
            };
            if res == ERROR_SUCCESS.0 {
                if let Some(dev) =
                    map_xinput_battery(user_index, info.BatteryType, info.BatteryLevel)
                {
                    devices.push(dev);
                }
            }
        }
        devices
    }
}

pub(crate) fn map_xinput_battery(
    user_index: u32,
    battery_type: BATTERY_TYPE,
    battery_level: BATTERY_LEVEL,
) -> Option<DeviceBattery> {
    if battery_type == BATTERY_TYPE_DISCONNECTED {
        return None;
    }

    let id = format!("xbox-{}", user_index);
    let name = format!("Xbox Controller #{}", user_index + 1);

    if battery_type == BATTERY_TYPE_WIRED {
        return Some(DeviceBattery {
            id,
            name,
            level: Some(BatteryLevel::MAX),
            charging: false,
            connection: ConnectionType::Wired,
            kind: DeviceKind::Gamepad,
        });
    }

    if battery_type == BATTERY_TYPE_ALKALINE
        || battery_type == BATTERY_TYPE_NIMH
        || battery_type == BATTERY_TYPE_UNKNOWN
    {
        let level = match battery_level {
            x if x == BATTERY_LEVEL_EMPTY => BatteryLevel::new(10),
            x if x == BATTERY_LEVEL_LOW => BatteryLevel::new(35),
            x if x == BATTERY_LEVEL_MEDIUM => BatteryLevel::new(70),
            x if x == BATTERY_LEVEL_FULL => BatteryLevel::new(100),
            _ => None,
        };

        return Some(DeviceBattery {
            id,
            name,
            level,
            charging: false,
            connection: ConnectionType::XboxWireless,
            kind: DeviceKind::Gamepad,
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_disconnected_to_none() {
        assert_eq!(
            map_xinput_battery(0, BATTERY_TYPE_DISCONNECTED, BATTERY_LEVEL_FULL),
            None
        );
    }

    #[test]
    fn maps_wired_controller_without_false_charging_flag() {
        let dev = map_xinput_battery(1, BATTERY_TYPE_WIRED, BATTERY_LEVEL_EMPTY).unwrap();
        assert_eq!(dev.id, "xbox-1");
        assert_eq!(dev.name, "Xbox Controller #2");
        assert_eq!(dev.level, BatteryLevel::new(100));
        assert!(!dev.charging);
        assert_eq!(dev.connection, ConnectionType::Wired);
    }

    #[test]
    fn maps_wireless_levels() {
        let cases = [
            (BATTERY_LEVEL_EMPTY, 10),
            (BATTERY_LEVEL_LOW, 35),
            (BATTERY_LEVEL_MEDIUM, 70),
            (BATTERY_LEVEL_FULL, 100),
        ];

        for (raw_level, expected_pct) in cases {
            let dev = map_xinput_battery(0, BATTERY_TYPE_NIMH, raw_level).unwrap();
            assert_eq!(dev.level, BatteryLevel::new(expected_pct));
            assert!(!dev.charging);
            assert_eq!(dev.connection, ConnectionType::XboxWireless);
        }
    }

    #[test]
    fn exhaustive_xinput_domain_never_panics_and_bounds_level() {
        for user_index in 0..4u32 {
            for btype in 0u8..=255u8 {
                for blevel in 0u8..=255u8 {
                    if let Some(dev) =
                        map_xinput_battery(user_index, BATTERY_TYPE(btype), BATTERY_LEVEL(blevel))
                    {
                        if let Some(lvl) = dev.level {
                            assert!(lvl.get() <= 100);
                        }
                    }
                }
            }
        }
    }
}
