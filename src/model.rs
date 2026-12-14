use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionType {
    Bluetooth,
    Dongle24Ghz,
    XboxWireless,
    Wired,
}

impl ConnectionType {
    pub fn label(&self) -> &'static str {
        match self {
            ConnectionType::Bluetooth => "Bluetooth",
            ConnectionType::Dongle24Ghz => "2.4 GHz",
            ConnectionType::XboxWireless => "Xbox Wireless",
            ConnectionType::Wired => "Cable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeviceKind {
    Headphones,
    Mouse,
    Gamepad,
    Keyboard,
    Other,
}

/// Validated battery percentage guaranteed to lie in `0..=100`.
/// Illegal values (> 100) are unrepresentable at the type level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BatteryLevel(u8);

impl BatteryLevel {
    pub const MIN: Self = Self(0);
    pub const MAX: Self = Self(100);

    #[inline]
    pub const fn new(raw: u8) -> Option<Self> {
        if raw <= 100 {
            Some(Self(raw))
        } else {
            None
        }
    }

    #[inline]
    pub const fn clamped(raw: u8) -> Self {
        if raw > 100 {
            Self(100)
        } else {
            Self(raw)
        }
    }

    #[inline]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for BatteryLevel {
    type Error = u8;

    #[inline]
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value).ok_or(value)
    }
}

impl From<BatteryLevel> for u8 {
    #[inline]
    fn from(level: BatteryLevel) -> Self {
        level.0
    }
}

impl std::fmt::Display for BatteryLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceBattery {
    pub id: String,
    pub name: String,
    pub level: Option<BatteryLevel>,
    pub charging: bool,
    pub connection: ConnectionType,
    pub kind: DeviceKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LowBatteryAlert {
    pub id: String,
    pub name: String,
    pub level: BatteryLevel,
}

/// Stateful hysteresis / anti-spam tracker for low-battery alerts.
///
/// Guarantees:
/// - Never fires while `charging == true` or `level.is_none()`.
/// - Fires once when `level <= trigger_pct` while discharging.
/// - Does not re-fire on +/-1% jitter, disconnect/reconnect (`None -> Some`),
///   or brief plug/unplug cycles until level recovers to `>= clear_pct`.
#[derive(Debug, Clone)]
pub struct LowBatteryAlertTracker {
    trigger_pct: u8,
    clear_pct: u8,
    states: Vec<(String, bool)>,
}

impl Default for LowBatteryAlertTracker {
    fn default() -> Self {
        Self::new(15, 22)
    }
}

impl LowBatteryAlertTracker {
    pub const fn new(trigger_pct: u8, clear_pct: u8) -> Self {
        let trig = if trigger_pct > 100 { 100 } else { trigger_pct };
        let clr = if clear_pct < trig {
            trig
        } else if clear_pct > 100 {
            100
        } else {
            clear_pct
        };
        Self {
            trigger_pct: trig,
            clear_pct: clr,
            states: Vec::new(),
        }
    }

    pub const fn trigger_pct(&self) -> u8 {
        self.trigger_pct
    }

    pub const fn clear_pct(&self) -> u8 {
        self.clear_pct
    }

    pub fn is_alerted(&self, id: &str) -> bool {
        self.states
            .iter()
            .find(|(k, _)| k == id)
            .is_some_and(|(_, alerted)| *alerted)
    }

    pub fn update(&mut self, devices: &[DeviceBattery]) -> Vec<LowBatteryAlert> {
        let mut alerts = Vec::new();
        for dev in devices {
            let entry = if let Some(pos) = self.states.iter().position(|(k, _)| k == &dev.id) {
                &mut self.states[pos].1
            } else {
                self.states.push((dev.id.clone(), false));
                let Some((_, alerted)) = self.states.last_mut() else {
                    continue;
                };
                alerted
            };

            let Some(level) = dev.level else {
                // Keep existing alerted state across sleep/disconnect so reconnecting
                // at low battery does not re-spam.
                continue;
            };

            let pct = level.get();
            if pct >= self.clear_pct {
                *entry = false;
            } else if !dev.charging && pct <= self.trigger_pct && !*entry {
                *entry = true;
                alerts.push(LowBatteryAlert {
                    id: dev.id.clone(),
                    name: dev.name.clone(),
                    level,
                });
            }
        }
        alerts
    }
}

#[derive(Debug, Clone, Copy)]
struct SmoothState {
    level: Option<u8>,
    last_charging: bool,
    was_sleeping: bool,
    pending_wake_boundary: bool,
}

/// Stabilizes noisy 2.4 GHz dongle battery readings by filtering wake-up boundary
/// transients (0%/100%), blocking discharge voltage-sag rebounds, and smoothing
/// abrupt jumps with integer EMA while preserving genuine battery swaps and
/// leaving Bluetooth, XInput, and Wired devices untouched.
#[derive(Debug, Default)]
pub struct BatterySmoother {
    states: HashMap<String, SmoothState>,
}

impl BatterySmoother {
    pub fn new() -> Self {
        Self {
            states: HashMap::new(),
        }
    }

    pub fn apply(&mut self, devices: &mut [DeviceBattery]) {
        self.states
            .retain(|id, _| devices.iter().any(|d| d.id == *id));

        for dev in devices.iter_mut() {
            if dev.connection != ConnectionType::Dongle24Ghz {
                let next_state = SmoothState {
                    level: dev.level.map(BatteryLevel::get),
                    last_charging: dev.charging,
                    was_sleeping: dev.level.is_none(),
                    pending_wake_boundary: false,
                };
                if let Some(st) = self.states.get_mut(&dev.id) {
                    *st = next_state;
                } else {
                    self.states.insert(dev.id.clone(), next_state);
                }
                continue;
            }

            let Some(raw_level) = dev.level else {
                let reset = SmoothState {
                    level: None,
                    last_charging: dev.charging,
                    was_sleeping: true,
                    pending_wake_boundary: false,
                };
                if let Some(st) = self.states.get_mut(&dev.id) {
                    *st = reset;
                } else {
                    self.states.insert(dev.id.clone(), reset);
                }
                continue;
            };

            let raw = raw_level.get();
            let Some(st) = self.states.get_mut(&dev.id) else {
                self.states.insert(
                    dev.id.clone(),
                    SmoothState {
                        level: Some(raw),
                        last_charging: dev.charging,
                        was_sleeping: false,
                        pending_wake_boundary: false,
                    },
                );
                continue;
            };

            let Some(p) = st.level else {
                if st.was_sleeping && !st.pending_wake_boundary && (raw == 0 || raw == 100) {
                    st.pending_wake_boundary = true;
                    st.last_charging = dev.charging;
                    dev.level = None;
                } else {
                    st.level = Some(raw);
                    st.last_charging = dev.charging;
                    st.was_sleeping = false;
                    st.pending_wake_boundary = false;
                }
                continue;
            };

            let smoothed = if dev.charging {
                if raw < p {
                    if p - raw <= 3 {
                        p
                    } else {
                        raw
                    }
                } else if raw > p {
                    let ema = ((p as u16 * 3 + raw as u16 + 2) / 4) as u8;
                    ema.max(p.saturating_add(1)).min(raw)
                } else {
                    p
                }
            } else if st.last_charging {
                raw
            } else if raw > p {
                let rise = raw - p;
                if rise <= 6 {
                    p
                } else if rise <= 14 {
                    ((p as u16 * 3 + raw as u16 + 2) / 4) as u8
                } else {
                    raw
                }
            } else if raw < p {
                let ema = ((p as u16 * 3 + raw as u16 + 2) / 4) as u8;
                ema.min(p.saturating_sub(1)).max(raw)
            } else {
                p
            };

            st.level = Some(smoothed);
            st.last_charging = dev.charging;
            st.was_sleeping = false;
            st.pending_wake_boundary = false;
            dev.level = Some(BatteryLevel::clamped(smoothed));
        }
    }
}

/// Zero-allocation case-insensitive substring check for ASCII inputs,
/// with Unicode lowercase fallback when `haystack` or `needle` contains non-ASCII.
#[inline]
pub fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle.as_bytes();
        return hb.len() >= nb.len() && hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb));
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// Zero-allocation case-insensitive ordering for ASCII strings,
/// with Unicode lowercase fallback when either string contains non-ASCII.
#[inline]
pub fn cmp_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        for (&ab, &bb) in a.as_bytes().iter().zip(b.as_bytes().iter()) {
            let ord = ab.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        return a.len().cmp(&b.len());
    }
    a.to_lowercase().cmp(&b.to_lowercase())
}

/// Zero-allocation trimmed case-insensitive equality for ASCII strings.
#[inline]
pub fn eq_trimmed_ignore_case(a: &str, b: &str) -> bool {
    let at = a.trim();
    let bt = b.trim();
    if at.is_ascii() && bt.is_ascii() {
        at.eq_ignore_ascii_case(bt)
    } else {
        at.to_lowercase() == bt.to_lowercase()
    }
}

pub trait BatteryProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn poll(&self) -> Vec<DeviceBattery>;
}

pub fn infer_device_kind(name: &str, connection: ConnectionType) -> DeviceKind {
    if connection == ConnectionType::XboxWireless {
        return DeviceKind::Gamepad;
    }

    // Fast path for ASCII device names: zero heap allocations.
    if name.is_ascii() {
        return infer_device_kind_with(connection, |kw| contains_ci(name, kw));
    }

    let lower = name.to_lowercase();
    infer_device_kind_with(connection, |kw| lower.contains(kw))
}

fn infer_device_kind_with<F: Fn(&str) -> bool>(
    connection: ConnectionType,
    has: F,
) -> DeviceKind {
    // 1. Explicit device category keywords take priority over brand/model names.
    const EXPLICIT_MOUSE_KEYWORDS: &[&str] = &["mouse", "raton", "ratón", "trackball"];
    if EXPLICIT_MOUSE_KEYWORDS.iter().any(|k| has(k)) {
        return DeviceKind::Mouse;
    }

    const EXPLICIT_GAMEPAD_KEYWORDS: &[&str] = &[
        "gamepad",
        "controller",
        "joystick",
        "joy-con",
        "dualsense",
        "dualshock",
    ];
    if EXPLICIT_GAMEPAD_KEYWORDS.iter().any(|k| has(k)) {
        return DeviceKind::Gamepad;
    }

    const EXPLICIT_KEYBOARD_KEYWORDS: &[&str] = &["keyboard", "teclado", "keypad", "numpad"];
    if EXPLICIT_KEYBOARD_KEYWORDS.iter().any(|k| has(k)) {
        return DeviceKind::Keyboard;
    }

    const EXPLICIT_HEADPHONE_KEYWORDS: &[&str] = &[
        "headphone",
        "headset",
        "auric",
        "audif",
        "audíf",
        "earbud",
        "earphone",
        "airpods",
        "buds",
        "speaker",
        "parlante",
    ];
    if EXPLICIT_HEADPHONE_KEYWORDS.iter().any(|k| has(k)) {
        return DeviceKind::Headphones;
    }

    // 2. Specific model / product-family keywords.
    const MOUSE_MODEL_KEYWORDS: &[&str] = &[
        "king 1k",
        "king 4k",
        "viper",
        "deathadder",
        "superlight",
        "g pro",
        "g305",
        "g502",
        "g703",
        "g903",
        "mx master",
        "mx anywhere",
        "mx vertical",
        "basilisk",
        "cobra",
        "orochi",
        "naga",
        "aerox",
        "prime wireless",
        "prime mini",
        "rival",
        "harpoon",
        "dark core",
        "katar",
        "ironclaw",
        "sabre",
        "scimitar",
        "m75",
        "model o",
        "pulsefire",
        "mamba",
        "lamzu",
        "vxe",
        "attack shark",
        "ajazz",
        "aj159",
        "aj199",
        "aj339",
        "mchose",
        "darmoshark",
        "zaopin",
    ];
    if MOUSE_MODEL_KEYWORDS.iter().any(|k| has(k)) {
        return DeviceKind::Mouse;
    }

    const GAMEPAD_MODEL_KEYWORDS: &[&str] = &["xbox", "8bitdo"];
    if GAMEPAD_MODEL_KEYWORDS.iter().any(|k| has(k)) {
        return DeviceKind::Gamepad;
    }

    const KEYBOARD_MODEL_KEYWORDS: &[&str] = &[
        "keychron",
        "rk61",
        "anne pro",
        "k380",
        "mx keys",
        "mx mechanical",
        "g915",
        "g715",
        "blackwidow",
        "deathstalker",
        "draconic",
        "k530",
    ];
    if KEYBOARD_MODEL_KEYWORDS.iter().any(|k| has(k)) {
        return DeviceKind::Keyboard;
    }

    const HEADPHONE_MODEL_KEYWORDS: &[&str] = &[
        "wh-",
        "wf-",
        "sony",
        "jbl",
        "bose",
        "beats",
        "hyperx",
        "cloud",
        "arctis",
        "nova 5",
        "nova 7",
        "nova pro",
        "barracuda",
        "kraken",
        "blackshark",
        "hs70",
        "hs80",
        "void",
        "virtuoso",
        "g533",
        "g535",
        "g633",
        "g733",
        "g933",
        "g935",
        "g435",
        "maxwell",
        "audeze",
        "pulse 3d",
        "elo 7.1",
        "roccat",
        "momentum",
        "sennheiser",
        "anker",
        "soundcore",
        "pods",
        "audio",
    ];
    if HEADPHONE_MODEL_KEYWORDS.iter().any(|k| has(k)) {
        return DeviceKind::Headphones;
    }

    if has("redragon") || connection == ConnectionType::Dongle24Ghz {
        DeviceKind::Mouse
    } else if connection == ConnectionType::Wired {
        DeviceKind::Gamepad
    } else {
        DeviceKind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_expected_device_kinds() {
        assert_eq!(
            infer_device_kind("Sony WH-1000XM4", ConnectionType::Bluetooth),
            DeviceKind::Headphones
        );
        assert_eq!(
            infer_device_kind("Redragon King 1K", ConnectionType::Dongle24Ghz),
            DeviceKind::Mouse
        );
        assert_eq!(
            infer_device_kind("Keychron K2", ConnectionType::Bluetooth),
            DeviceKind::Keyboard
        );
        assert_eq!(
            infer_device_kind("DualSense Wireless Controller", ConnectionType::Bluetooth),
            DeviceKind::Gamepad
        );
        assert_eq!(
            infer_device_kind("Xbox 360 Controller #1", ConnectionType::XboxWireless),
            DeviceKind::Gamepad
        );
        assert_eq!(
            infer_device_kind("Generic BT Gadget", ConnectionType::Bluetooth),
            DeviceKind::Other
        );
    }

    #[test]
    fn explicit_type_beats_brand_ambiguity() {
        assert_eq!(
            infer_device_kind("Redragon K530 Keyboard", ConnectionType::Bluetooth),
            DeviceKind::Keyboard
        );
        assert_eq!(
            infer_device_kind("Redragon Zeus Headset", ConnectionType::Bluetooth),
            DeviceKind::Headphones
        );
        assert_eq!(
            infer_device_kind("Kingston HyperX Cloud Flight", ConnectionType::Bluetooth),
            DeviceKind::Headphones
        );
        assert_eq!(
            infer_device_kind("Linear Gear Gadget", ConnectionType::Bluetooth),
            DeviceKind::Other
        );
    }

    fn mk_dev(id: &str, level: Option<u8>, charging: bool, conn: ConnectionType) -> DeviceBattery {
        DeviceBattery {
            id: id.to_string(),
            name: "Test Mouse".to_string(),
            level: level.and_then(BatteryLevel::new),
            charging,
            connection: conn,
            kind: DeviceKind::Mouse,
        }
    }

    #[test]
    fn smoother_blocks_discharge_rebound_and_accepts_battery_swap() {
        let mut smoother = BatterySmoother::new();

        // Initial reading at 60%
        let mut devs = vec![mk_dev("m1", Some(60), false, ConnectionType::Dongle24Ghz)];
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, BatteryLevel::new(60));

        // +1%..=+6% voltage-sag rebound while discharging is ignored
        for bounce in [61u8, 63, 66] {
            devs[0].level = BatteryLevel::new(bounce);
            smoother.apply(&mut devs);
            assert_eq!(devs[0].level, BatteryLevel::new(60));
        }

        // +7%..=+14% uses integer EMA: (60*3 + 70 + 2)/4 = 63
        devs[0].level = BatteryLevel::new(70);
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, BatteryLevel::new(63));

        // Downward reading uses bounded integer EMA: (63*3 + 55 + 2)/4 = 61
        devs[0].level = BatteryLevel::new(55);
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, BatteryLevel::new(61));

        // >= +15% jump (AA/AAA physical battery swap) is accepted immediately
        devs[0].level = BatteryLevel::new(98);
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, BatteryLevel::new(98));
    }

    #[test]
    fn smoother_filters_wake_up_boundary_zero_and_hundred() {
        let mut smoother = BatterySmoother::new();

        // Device starts sleeping (None)
        let mut devs = vec![mk_dev("m1", None, false, ConnectionType::Dongle24Ghz)];
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, None);

        // First active sample at 100% is held as None for 1 poll cycle
        devs[0].level = BatteryLevel::new(100);
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, None);

        // Second active sample at 100% is published
        devs[0].level = BatteryLevel::new(100);
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, BatteryLevel::new(100));

        // Goes back to sleep -> resets smoothed state
        devs[0].level = None;
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, None);

        // First active sample at 0% is also filtered for 1 poll cycle
        devs[0].level = BatteryLevel::new(0);
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, None);

        // Next sample at real level 72% is published cleanly
        devs[0].level = BatteryLevel::new(72);
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, BatteryLevel::new(72));
    }

    #[test]
    fn smoother_handles_charging_and_passes_through_non_dongle_devices() {
        let mut smoother = BatterySmoother::new();

        let mut devs = vec![
            mk_dev("m1", Some(50), true, ConnectionType::Dongle24Ghz),
            mk_dev("bt1", Some(50), false, ConnectionType::Bluetooth),
        ];
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, BatteryLevel::new(50));
        assert_eq!(devs[1].level, BatteryLevel::new(50));

        // Charging blocks spurious drop <= 3%; Bluetooth passes through unfiltered (+2% allowed)
        devs[0].level = BatteryLevel::new(47);
        devs[1].level = BatteryLevel::new(52);
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, BatteryLevel::new(50));
        assert_eq!(devs[1].level, BatteryLevel::new(52));

        // Charging rise guarantees at least +1% via integer EMA
        devs[0].level = BatteryLevel::new(51);
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, BatteryLevel::new(51));

        // Transition charging -> discharging accepts raw immediately
        devs[0].charging = false;
        devs[0].level = BatteryLevel::new(54);
        smoother.apply(&mut devs);
        assert_eq!(devs[0].level, BatteryLevel::new(54));

        // Removing device purges stale state
        let mut empty: Vec<DeviceBattery> = Vec::new();
        smoother.apply(&mut empty);
        assert!(smoother.states.is_empty());
    }
}
