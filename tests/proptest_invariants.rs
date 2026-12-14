use proptest::prelude::*;

use battery_monitor::model::{
    cmp_ignore_case, contains_ci, eq_trimmed_ignore_case, infer_device_kind, BatteryLevel,
    ConnectionType, DeviceBattery, DeviceKind, LowBatteryAlertTracker,
};
use battery_monitor::providers::corsair::{
    parse_bragi_property_u16, parse_legacy_void_response, CorsairBattery,
};
use battery_monitor::providers::hid_hub::deduplicate_by_active_name;
use battery_monitor::providers::hyperx::{
    parse_cloud2_wireless_response, parse_cloud3_wireless_response, parse_cloud_alpha_response,
    parse_cloud_flight_response, HyperXBattery,
};
use battery_monitor::providers::logitech::{
    match_hidpp_response, parse_adc_measurement, parse_battery_status, parse_battery_voltage,
    parse_unified_battery, ParsedBattery,
};
use battery_monitor::providers::oem_mice::{parse_oem64_battery_response, OemMouseBattery};
use battery_monitor::providers::other_headsets::{
    parse_audeze_maxwell_response, parse_dualsense_usb_report, parse_dualshock4_usb_report,
    parse_roccat_elo_response, parse_sony_pulse3d_push, OtherDeviceBattery,
};
use battery_monitor::providers::razer::{parse_razer_feature_response, scale_razer_battery_byte, RazerReply};
use battery_monitor::providers::redragon::{
    classify_compx_response, parse_compx_battery_response, parse_nordic64_battery_response,
    CompxResponse,
};
use battery_monitor::providers::steelseries::{
    parse_arctis1_battery, parse_arctis7_battery, parse_arctis7_connected, parse_arctis9_battery,
    parse_arctis_pro_battery, parse_modern_mouse_battery, parse_nova7_battery,
    parse_nova_pro_battery, parse_rival650_battery, SteelSeriesBattery,
};
use battery_monitor::providers::deduplicate_cross_provider;

fn arb_connection() -> impl Strategy<Value = ConnectionType> {
    prop_oneof![
        Just(ConnectionType::Bluetooth),
        Just(ConnectionType::Dongle24Ghz),
        Just(ConnectionType::XboxWireless),
        Just(ConnectionType::Wired),
    ]
}

fn arb_kind() -> impl Strategy<Value = DeviceKind> {
    prop_oneof![
        Just(DeviceKind::Headphones),
        Just(DeviceKind::Mouse),
        Just(DeviceKind::Gamepad),
        Just(DeviceKind::Keyboard),
        Just(DeviceKind::Other),
    ]
}

fn arb_device_name() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("Xbox Wireless Controller".to_string()),
        Just("  xbox wireless controller ".to_string()),
        Just("Xbox Controller #1".to_string()),
        Just("Logitech MX Master 3S".to_string()),
        Just("Razer Viper V2 Pro".to_string()),
        Just("Redragon King 1K".to_string()),
        ".{0,24}",
    ]
}

fn arb_device() -> impl Strategy<Value = DeviceBattery> {
    (
        "[a-z0-9\\-]{1,12}",
        arb_device_name(),
        prop::option::of(0u8..=100u8),
        any::<bool>(),
        arb_connection(),
        arb_kind(),
    )
        .prop_map(|(id, name, lvl, charging, connection, kind)| DeviceBattery {
            id,
            name,
            level: lvl.and_then(BatteryLevel::new),
            charging,
            connection,
            kind,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn fuzz_all_hid_parsers_never_panic_and_respect_level_bounds(
        data in prop::collection::vec(any::<u8>(), 0..128),
        arg1 in any::<u8>(),
        arg2 in any::<u8>(),
        arg3 in any::<u8>(),
    ) {
        if let RazerReply::Value(v) = parse_razer_feature_response(&data, arg1, arg2) {
            prop_assert!(scale_razer_battery_byte(v) <= 100);
        }

        if let Some(CorsairBattery::Active { level, .. }) = parse_legacy_void_response(&data) {
            prop_assert!(level <= 100);
        }
        let _ = parse_bragi_property_u16(&data);

        for parsed in [
            parse_cloud_flight_response(&data),
            parse_cloud2_wireless_response(&data),
            parse_cloud_alpha_response(&data),
            parse_cloud3_wireless_response(&data),
        ] {
            if let Some(HyperXBattery::Active { level, .. }) = parsed {
                prop_assert!(level <= 100);
            }
        }

        let _ = match_hidpp_response(&data, arg1, arg2, arg3);
        for parsed in [
            parse_unified_battery(&data),
            parse_battery_status(&data),
            parse_battery_voltage(&data),
            parse_adc_measurement(&data),
        ] {
            if let Some(ParsedBattery::Active { level, .. }) = parsed {
                prop_assert!(level <= 100);
            }
        }

        if let Some(OemMouseBattery::Active { level, .. }) = parse_oem64_battery_response(&data) {
            prop_assert!(level <= 100);
        }

        for parsed in [
            parse_audeze_maxwell_response(&data),
            parse_roccat_elo_response(&data),
            parse_sony_pulse3d_push(&data),
            parse_dualsense_usb_report(&data),
            parse_dualshock4_usb_report(&data),
        ] {
            if let Some(OtherDeviceBattery::Active { level, .. }) = parsed {
                prop_assert!(level <= 100);
            }
        }

        if let CompxResponse::Battery { level, .. } = classify_compx_response(&data) {
            prop_assert!(level <= 100);
        }
        if let CompxResponse::Battery { level, .. } = parse_nordic64_battery_response(&data) {
            prop_assert!(level <= 100);
        }
        if let Some((level, _)) = parse_compx_battery_response(&data) {
            prop_assert!(level <= 100);
        }

        let _ = parse_arctis7_connected(&data);
        for parsed in [
            parse_arctis7_battery(&data),
            parse_arctis1_battery(&data),
            parse_arctis9_battery(&data),
            parse_arctis_pro_battery(&data),
            parse_nova7_battery(&data),
            parse_nova_pro_battery(&data),
            parse_modern_mouse_battery(&data, arg1),
            parse_rival650_battery(&data),
        ] {
            if let Some(SteelSeriesBattery::Active { level, .. }) = parsed {
                prop_assert!(level <= 100);
            }
        }
    }

    #[test]
    fn dedup_cross_provider_preserves_invariants_and_never_panics(
        devices in prop::collection::vec(arb_device(), 0..48)
    ) {
        let bt_xbox_active = devices
            .iter()
            .filter(|d| {
                d.level.is_some()
                    && d.connection == ConnectionType::Bluetooth
                    && d.kind == DeviceKind::Gamepad
                    && contains_ci(&d.name, "xbox")
            })
            .count();
        let xinput_before = devices
            .iter()
            .filter(|d| {
                d.level.is_some()
                    && d.connection == ConnectionType::XboxWireless
                    && d.kind == DeviceKind::Gamepad
            })
            .count();

        let once = deduplicate_cross_provider(devices.clone());

        prop_assert!(once.len() <= devices.len());

        // Bipartite matching conservation: at most `bt_xbox_active` XInput gamepads can be suppressed.
        let xinput_after = once
            .iter()
            .filter(|d| {
                d.level.is_some()
                    && d.connection == ConnectionType::XboxWireless
                    && d.kind == DeviceKind::Gamepad
            })
            .count();
        prop_assert!(xinput_after >= xinput_before.saturating_sub(bt_xbox_active));

        // Non-gamepad XboxWireless devices (e.g. headsets) are never suppressed by BT Xbox gamepads.
        let non_gamepad_xw_before = devices
            .iter()
            .filter(|d| {
                d.level.is_some()
                    && d.connection == ConnectionType::XboxWireless
                    && d.kind != DeviceKind::Gamepad
            })
            .count();
        let non_gamepad_xw_after = once
            .iter()
            .filter(|d| {
                d.level.is_some()
                    && d.connection == ConnectionType::XboxWireless
                    && d.kind != DeviceKind::Gamepad
            })
            .count();
        prop_assert_eq!(non_gamepad_xw_after, non_gamepad_xw_before);

        // No sleeping entry survives if an active entry with the same trimmed case-insensitive name survived.
        for d in &once {
            if d.level.is_none() {
                let clash = once.iter().any(|other| {
                    other.level.is_some() && eq_trimmed_ignore_case(&other.name, &d.name)
                });
                prop_assert!(!clash, "sleeping entry '{}' survived next to active one", d.name);
            }
        }
    }

    #[test]
    fn dedup_by_active_name_is_idempotent_and_unique_per_active_name(
        devices in prop::collection::vec(arb_device(), 0..48)
    ) {
        let once = deduplicate_by_active_name(devices.clone());
        let twice = deduplicate_by_active_name(once.clone());

        prop_assert_eq!(&once, &twice, "deduplicate_by_active_name must be idempotent");

        for (i, a) in once.iter().enumerate() {
            if a.level.is_some() {
                let dup_active = once[i + 1..]
                    .iter()
                    .any(|b| b.level.is_some() && eq_trimmed_ignore_case(&a.name, &b.name));
                prop_assert!(!dup_active, "duplicate active entry for '{}'", a.name);
            } else {
                let has_active = once
                    .iter()
                    .any(|b| b.level.is_some() && eq_trimmed_ignore_case(&a.name, &b.name));
                prop_assert!(!has_active, "sleeping entry '{}' survived next to active", a.name);
            }
        }
    }

    #[test]
    fn stateful_low_battery_alert_tracker_never_spams(
        steps in prop::collection::vec((prop::option::of(0u8..=100u8), any::<bool>()), 0..128),
        trigger_pct in 0u8..=100u8,
        clear_pct in 0u8..=100u8,
    ) {
        let clear = clear_pct.max(trigger_pct);
        let mut tracker = LowBatteryAlertTracker::new(trigger_pct, clear);
        let mut model_alerted = false;

        for (lvl_opt, charging) in steps {
            let devs = vec![DeviceBattery {
                id: "dev-stateful".to_string(),
                name: "Stateful Mouse".to_string(),
                level: lvl_opt.and_then(BatteryLevel::new),
                charging,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            }];

            let alerts = tracker.update(&devs);
            prop_assert!(alerts.len() <= 1);

            if charging || lvl_opt.is_none() {
                prop_assert!(alerts.is_empty(), "must never alert when charging or level is None");
            }
            if let Some(pct) = lvl_opt {
                if pct >= clear {
                    model_alerted = false;
                    prop_assert!(alerts.is_empty() || trigger_pct == clear && !charging);
                } else if !charging && pct <= trigger_pct && !model_alerted {
                    model_alerted = true;
                    prop_assert_eq!(alerts.len(), 1);
                } else {
                    prop_assert!(alerts.is_empty(), "repeated alert before reaching clear_pct");
                }
            }
            prop_assert_eq!(tracker.is_alerted("dev-stateful"), model_alerted);
        }
    }

    #[test]
    fn string_helpers_and_hid_path_normalization_never_panic(
        s1 in "\\PC{0,64}",
        s2 in "\\PC{0,32}",
        conn in arb_connection(),
    ) {
        let _ = infer_device_kind(&s1, conn);
        let _ = contains_ci(&s1, &s2);
        let _ = eq_trimmed_ignore_case(&s1, &s2);
        prop_assert_eq!(
            cmp_ignore_case(&s1, &s2),
            cmp_ignore_case(&s2, &s1).reverse()
        );
    }
}
