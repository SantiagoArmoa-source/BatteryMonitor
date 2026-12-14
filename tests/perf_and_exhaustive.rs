use std::hint::black_box;
use std::time::Instant;

use battery_monitor::model::{
    cmp_ignore_case, contains_ci, eq_trimmed_ignore_case, infer_device_kind, BatteryLevel,
    ConnectionType, DeviceBattery, DeviceKind, LowBatteryAlertTracker,
};
use battery_monitor::providers::corsair::{
    bragi_raw_level_to_percent, parse_bragi_property_u16, parse_legacy_void_response,
    CorsairBattery,
};
use battery_monitor::providers::deduplicate_cross_provider;
use battery_monitor::providers::hyperx::{parse_cloud_flight_response, HyperXBattery};
use battery_monitor::providers::logitech::{parse_unified_battery, ParsedBattery};
use battery_monitor::providers::oem_mice::{parse_oem64_battery_response, OemMouseBattery};
use battery_monitor::providers::other_headsets::{
    parse_audeze_maxwell_response, OtherDeviceBattery,
};
use battery_monitor::providers::razer::{
    compute_razer_crc, parse_razer_feature_response, scale_razer_battery_byte, RazerReply,
    RAZER_HID_BUFFER_LEN,
};
use battery_monitor::providers::redragon::{
    classify_compx_response, parse_nordic64_battery_response, CompxResponse,
};
use battery_monitor::providers::steelseries::{parse_modern_mouse_battery, SteelSeriesBattery};

fn build_razer_reply(raw_level: u8) -> [u8; RAZER_HID_BUFFER_LEN] {
    let mut pkt = [0u8; RAZER_HID_BUFFER_LEN];
    pkt[1] = 0x02; // SUCCESS
    pkt[2] = 0x1F;
    pkt[6] = 0x02;
    pkt[7] = 0x07;
    pkt[8] = 0x80;
    pkt[10] = raw_level;
    pkt[89] = compute_razer_crc(&pkt);
    pkt
}

#[test]
fn benchmark_hot_path_parse_and_dedup() {
    const ITERS: u32 = 20_000;

    let razer_pkt = build_razer_reply(191);
    let corsair_void = [0x64u8, 0x00, 73, 0x00, 0x01];
    let bragi_resp = [0x00u8, 0x02, 0x00, 0x52, 0x03, 0x00];
    let logi_unified = [85u8, 80, 0, 0];
    let mut oem_resp = [0u8; 64];
    oem_resp[0] = 0x05;
    oem_resp[1] = 0x40;
    oem_resp[4] = 68;
    oem_resp[63] = oem_resp[1..63].iter().copied().fold(0u8, u8::wrapping_add);
    let mut compx_resp = [0u8; 17];
    compx_resp[0] = 0x08;
    compx_resp[1] = 0x04;
    compx_resp[5] = 0x02;
    compx_resp[6] = 14;
    let sum = compx_resp[..16].iter().copied().fold(0u8, u8::wrapping_add);
    compx_resp[16] = 0x55u8.wrapping_sub(sum);
    let mut nordic_resp = [0u8; 64];
    nordic_resp[0] = 0x08;
    nordic_resp[1] = 0x72;
    nordic_resp[7] = 63;
    let ss_modern = [0xD2u8, 17];
    let hyperx_flight = [0x21u8, 0xFF, 0x05, 0x0E, 80];
    let audeze_pkt = [0x05u8, 0x5B, 0x04, 0x00, 0xD6, 0x09, 0x00, 88];

    let mut tracker = LowBatteryAlertTracker::default();
    let mut min_count = usize::MAX;
    let mut max_count = 0usize;

    let run_one = |tracker: &mut LowBatteryAlertTracker, seed: u8| -> usize {
        let mut devices = Vec::with_capacity(11);

        if let RazerReply::Value(raw) =
            parse_razer_feature_response(black_box(&razer_pkt), 0x07, 0x80)
        {
            let lvl = scale_razer_battery_byte(raw ^ (seed & 1));
            devices.push(DeviceBattery {
                id: "razer-1".into(),
                name: "Razer Viper V2 Pro".into(),
                level: BatteryLevel::new(lvl),
                charging: false,
                connection: ConnectionType::Dongle24Ghz,
                kind: infer_device_kind("Razer Viper V2 Pro", ConnectionType::Dongle24Ghz),
            });
        }

        if let Some(CorsairBattery::Active { level, charging }) =
            parse_legacy_void_response(black_box(&corsair_void))
        {
            devices.push(DeviceBattery {
                id: "corsair-1".into(),
                name: "Corsair HS70".into(),
                level: BatteryLevel::new(level),
                charging,
                connection: ConnectionType::Dongle24Ghz,
                kind: infer_device_kind("Corsair HS70", ConnectionType::Dongle24Ghz),
            });
        }

        if let Some(raw) = parse_bragi_property_u16(black_box(&bragi_resp)) {
            devices.push(DeviceBattery {
                id: "corsair-2".into(),
                name: "Corsair Dark Core".into(),
                level: bragi_raw_level_to_percent(raw).and_then(BatteryLevel::new),
                charging: false,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            });
        }

        if let Some(ParsedBattery::Active { level, charging }) =
            parse_unified_battery(black_box(&logi_unified))
        {
            devices.push(DeviceBattery {
                id: "logi-1".into(),
                name: "Logitech PRO X Superlight".into(),
                level: BatteryLevel::new(level),
                charging,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            });
        }

        if let Some(OemMouseBattery::Active { level, charging }) =
            parse_oem64_battery_response(black_box(&oem_resp))
        {
            devices.push(DeviceBattery {
                id: "oem-1".into(),
                name: "Attack Shark X11".into(),
                level: BatteryLevel::new(level),
                charging,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            });
        }

        if let CompxResponse::Battery { level, charging } =
            classify_compx_response(black_box(&compx_resp))
        {
            devices.push(DeviceBattery {
                id: "compx-1".into(),
                name: "Redragon King 1K".into(),
                level: BatteryLevel::new(level),
                charging,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            });
        }

        if let CompxResponse::Battery { level, charging } =
            parse_nordic64_battery_response(black_box(&nordic_resp))
        {
            devices.push(DeviceBattery {
                id: "compx-2".into(),
                name: "VXE R1 Pro".into(),
                level: BatteryLevel::new(level),
                charging,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            });
        }

        if let Some(SteelSeriesBattery::Active { level, charging }) =
            parse_modern_mouse_battery(black_box(&ss_modern), 0xD2)
        {
            devices.push(DeviceBattery {
                id: "ss-1".into(),
                name: "SteelSeries Aerox 3 Wireless".into(),
                level: BatteryLevel::new(level),
                charging,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Mouse,
            });
        }

        if let Some(HyperXBattery::Active { level, charging }) =
            parse_cloud_flight_response(black_box(&hyperx_flight))
        {
            devices.push(DeviceBattery {
                id: "hx-1".into(),
                name: "HyperX Cloud Flight".into(),
                level: BatteryLevel::new(level),
                charging,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Headphones,
            });
        }

        if let Some(OtherDeviceBattery::Active { level, charging }) =
            parse_audeze_maxwell_response(black_box(&audeze_pkt))
        {
            devices.push(DeviceBattery {
                id: "audeze-1".into(),
                name: "Audeze Maxwell".into(),
                level: BatteryLevel::new(level),
                charging,
                connection: ConnectionType::Dongle24Ghz,
                kind: DeviceKind::Headphones,
            });
        }

        // Cross-provider duplicate pair (BT Xbox + XInput shadow)
        devices.push(DeviceBattery {
            id: "bt-xbox".into(),
            name: "Xbox Wireless Controller".into(),
            level: BatteryLevel::new(78),
            charging: false,
            connection: ConnectionType::Bluetooth,
            kind: DeviceKind::Gamepad,
        });
        devices.push(DeviceBattery {
            id: "xinput-0".into(),
            name: "Xbox Controller #1".into(),
            level: BatteryLevel::new(70),
            charging: false,
            connection: ConnectionType::XboxWireless,
            kind: DeviceKind::Gamepad,
        });

        let mut deduped = deduplicate_cross_provider(devices);
        deduped.sort_by(|a, b| cmp_ignore_case(&a.name, &b.name));
        let _alerts = tracker.update(&deduped);
        deduped.len()
    };

    for i in 0..512u32 {
        black_box(run_one(&mut tracker, i as u8));
    }

    let start = Instant::now();
    for i in 0..ITERS {
        let count = run_one(&mut tracker, i as u8);
        min_count = min_count.min(count);
        max_count = max_count.max(count);
        black_box(count);
    }
    let elapsed = start.elapsed();

    let ns_per_iter = elapsed.as_nanos() as f64 / ITERS as f64;
    let iters_per_sec = ITERS as f64 / elapsed.as_secs_f64();
    println!(
        "BENCH_HOT_PATH: iters={ITERS} total_ms={:.2} ns_per_iter={ns_per_iter:.1} iters_per_sec={iters_per_sec:.0} count={min_count}..={max_count}",
        elapsed.as_secs_f64() * 1000.0
    );

    assert_eq!(min_count, 11);
    assert_eq!(max_count, 11);
}

#[test]
fn exhaustive_finite_domain_battery_level_and_scalers() {
    // 1. Exhaustive u8 domain for BatteryLevel
    for b in 0u8..=255u8 {
        let opt = BatteryLevel::new(b);
        if b <= 100 {
            let lvl = opt.expect("0..=100 must be valid");
            assert_eq!(lvl.get(), b);
            assert_eq!(BatteryLevel::try_from(b), Ok(lvl));
            assert_eq!(u8::from(lvl), b);
        } else {
            assert_eq!(opt, None);
            assert_eq!(BatteryLevel::try_from(b), Err(b));
        }
        let clamped = BatteryLevel::clamped(b);
        assert!(clamped.get() <= 100);
        assert_eq!(clamped.get(), b.min(100));
    }

    // 2. Exhaustive u8 domain for Razer 0..=255 -> 0..=100 monotonic scaler
    let mut prev = 0u8;
    for raw in 0u8..=255u8 {
        let scaled = scale_razer_battery_byte(raw);
        assert!(scaled <= 100, "Razer scaled {raw} -> {scaled} > 100");
        assert!(
            scaled >= prev,
            "Razer scaler not monotonic at {raw}: {prev} -> {scaled}"
        );
        prev = scaled;
    }
    assert_eq!(scale_razer_battery_byte(0), 0);
    assert_eq!(scale_razer_battery_byte(255), 100);

    // 3. Exhaustive 0..=2000 domain for Corsair Bragi tenths-of-percent
    let mut prev_bragi = 0u8;
    for raw in 0u16..=2000u16 {
        match bragi_raw_level_to_percent(raw) {
            Some(pct) => {
                assert!(raw <= 1000);
                assert!(pct <= 100);
                assert!(pct >= prev_bragi);
                prev_bragi = pct;
            }
            None => assert!(raw > 1000),
        }
    }
}

#[test]
fn exhaustive_low_battery_alert_hysteresis_and_anti_spam() {
    // Test every combination of (initial_alerted, charging, level) across the hysteresis band
    for trigger in [10u8, 15, 20] {
        let clear = trigger + 7;
        for start_pct in 0u8..=100u8 {
            for charging in [false, true] {
                let mut tracker = LowBatteryAlertTracker::new(trigger, clear);
                let dev = |lvl: Option<u8>, chg: bool| {
                    vec![DeviceBattery {
                        id: "dev-1".to_string(),
                        name: "Test Mouse".to_string(),
                        level: lvl.and_then(BatteryLevel::new),
                        charging: chg,
                        connection: ConnectionType::Dongle24Ghz,
                        kind: DeviceKind::Mouse,
                    }]
                };

                let alerts = tracker.update(&dev(Some(start_pct), charging));
                if !charging && start_pct <= trigger {
                    assert_eq!(alerts.len(), 1);
                    assert!(tracker.is_alerted("dev-1"));

                    // +/-1% jitter below `clear`, disconnect (`None`), reconnect at low, or charging
                    // must NEVER trigger a duplicate alert!
                    for jitter in [
                        Some(start_pct.saturating_sub(1)),
                        Some((start_pct + 1).min(clear - 1)),
                        None,
                        Some(trigger),
                    ] {
                        for j_chg in [false, true] {
                            let repeat = tracker.update(&dev(jitter, j_chg));
                            assert!(
                                repeat.is_empty(),
                                "Anti-spam violated: trigger={trigger} clear={clear} jitter={jitter:?} chg={j_chg}"
                            );
                        }
                    }

                    // Once recovered to >= clear, alert resets and can fire again on next drop.
                    assert!(tracker.update(&dev(Some(clear), false)).is_empty());
                    assert!(!tracker.is_alerted("dev-1"));
                    let re_alert = tracker.update(&dev(Some(trigger), false));
                    assert_eq!(re_alert.len(), 1);
                } else {
                    assert!(alerts.is_empty());
                    assert!(!tracker.is_alerted("dev-1"));
                }
            }
        }
    }
}

#[test]
fn ascii_helpers_match_lowercase_semantics() {
    let pairs = [
        ("Logitech G PRO", "g pro", true),
        ("RAZER VIPER", "viper", true),
        ("Keychron K2", "mouse", false),
        ("", "", true),
        ("abc", "abcd", false),
    ];
    for (h, n, expected) in pairs {
        assert_eq!(contains_ci(h, n), expected);
    }
    assert!(eq_trimmed_ignore_case("  Xbox Wireless ", "xbox wireless"));
    assert!(!eq_trimmed_ignore_case("Xbox A", "Xbox B"));
    assert_eq!(
        cmp_ignore_case("Alpha", "beta"),
        std::cmp::Ordering::Less
    );
}
