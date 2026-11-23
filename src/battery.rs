//! Sudoless extended battery & USB-PD charging telemetry via IOKit `AppleSmartBattery`.
//!
//! Reads battery health %, cycle count, remaining / time-to-full minutes,
//! negotiated USB-PD adapter wattage, pack voltage, signed net charge/discharge power,
//! and cell temperature with strict CoreFoundation / IOKit RAII cleanup (zero leaks).

use std::ffi::{c_char, c_void, CString};
use std::ptr;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {}

type CFTypeRef = *const c_void;
type CFTypeID = usize;
type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFMutableDictionaryRef = *mut c_void;
type CFNumberRef = *const c_void;
type CFBooleanRef = *const c_void;
type IoObjectT = u32;
type KernReturnT = i32;

const KERN_SUCCESS: KernReturnT = 0;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;

unsafe extern "C" {
    static kCFAllocatorDefault: CFAllocatorRef;

    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFDictionaryGetTypeID() -> CFTypeID;
    fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFNumberGetTypeID() -> CFTypeID;
    fn CFNumberGetValue(
        number: CFNumberRef,
        the_type: isize,
        value_ptr: *mut c_void,
    ) -> u8;
    fn CFBooleanGetTypeID() -> CFTypeID;
    fn CFBooleanGetValue(boolean: CFBooleanRef) -> u8;

    fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    fn IOServiceGetMatchingService(master_port: u32, matching: CFDictionaryRef) -> IoObjectT;
    fn IORegistryEntryCreateCFProperties(
        entry: IoObjectT,
        properties: *mut CFMutableDictionaryRef,
        allocator: CFAllocatorRef,
        options: u32,
    ) -> KernReturnT;
    fn IOObjectRelease(object: IoObjectT) -> KernReturnT;
}

/// RAII wrapper for owned CoreFoundation references (`CFRelease` on drop).
struct CfOwned(CFTypeRef);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CFRelease(self.0);
            }
        }
    }
}

/// Extended battery & charging telemetry extracted from `AppleSmartBattery`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BatteryDetails {
    pub health_pct: Option<f32>,
    pub cycle_count: Option<u32>,
    pub design_cycle_count: Option<u32>,
    pub design_capacity_mah: Option<u32>,
    pub max_capacity_mah: Option<u32>,
    pub current_capacity_mah: Option<u32>,
    pub time_to_empty_mins: Option<u32>,
    pub time_to_full_mins: Option<u32>,
    pub adapter_watts: Option<u32>,
    pub voltage_v: Option<f32>,
    pub net_power_w: Option<f32>,
    pub temperature_c: Option<f32>,
    pub fully_charged: bool,
}

/// Basic battery flags also available from `AppleSmartBattery` for fallback sampling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatteryBasicFlags {
    pub percent: Option<u8>,
    pub is_charging: Option<bool>,
    pub is_plugged: Option<bool>,
}

/// Raw integer/boolean snapshot parsed from `AppleSmartBattery` before unit normalization.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RawBatteryProps {
    pub cycle_count: Option<i64>,
    pub design_cycle_count: Option<i64>,
    pub design_capacity: Option<i64>,
    pub nominal_charge_capacity: Option<i64>,
    pub raw_max_capacity: Option<i64>,
    pub full_charge_capacity: Option<i64>,
    pub legacy_max_capacity: Option<i64>,
    pub raw_current_capacity: Option<i64>,
    pub remaining_capacity: Option<i64>,
    pub current_capacity_pct: Option<i64>,
    pub avg_time_to_empty: Option<i64>,
    pub instant_time_to_empty: Option<i64>,
    pub time_remaining: Option<i64>,
    pub avg_time_to_full: Option<i64>,
    pub voltage_mv: Option<i64>,
    pub instant_amperage_raw: Option<i64>,
    pub amperage_raw: Option<i64>,
    pub battery_power_mw_raw: Option<i64>,
    pub adapter_watts: Option<i64>,
    pub adapter_voltage_mv: Option<i64>,
    pub adapter_current_ma: Option<i64>,
    pub temperature_raw: Option<i64>,
    pub is_charging: Option<bool>,
    pub external_connected: Option<bool>,
    pub fully_charged: Option<bool>,
}

/// Decodes a 64-bit two's-complement IOKit current/power reading to signed `i64`.
#[inline]
pub fn decode_signed_i64(raw: i64) -> i64 {
    raw
}

/// Computes battery health percentage `(max_mah / design_mah) * 100.0` clamped to `0..=100`.
pub fn compute_health_pct(max_mah: u32, design_mah: u32) -> Option<f32> {
    if design_mah == 0 || max_mah == 0 {
        return None;
    }
    Some(((max_mah as f32 / design_mah as f32) * 100.0).clamp(0.0, 100.0))
}

/// Filters IOKit minute counters, rejecting sentinel values (`<= 0` or `>= 65535`).
pub fn filter_valid_minutes(raw: i64) -> Option<u32> {
    if raw <= 0 || raw >= 65535 {
        None
    } else {
        u32::try_from(raw).ok()
    }
}

/// Computes signed net battery power in Watts (negative = discharging, positive = charging).
pub fn compute_net_power_w(voltage_mv: i64, signed_amperage_ma: i64) -> Option<f32> {
    if voltage_mv <= 0 {
        return None;
    }
    let v = voltage_mv as f64 / 1000.0;
    let a = signed_amperage_ma as f64 / 1000.0;
    let w = (v * a) as f32;
    if w.is_finite() && w.abs() <= 250.0 {
        Some(w)
    } else {
        None
    }
}

/// Decodes `AppleSmartBattery` `Temperature` (centi-Kelvin when `> 20000`, else centi-Celsius).
pub fn decode_battery_temp_c(raw: i64) -> Option<f32> {
    if raw <= 0 {
        return None;
    }
    let temp_c = if raw > 20_000 {
        (raw as f32 / 100.0) - 273.15
    } else {
        raw as f32 / 100.0
    };
    if temp_c.is_finite() && temp_c > 5.0 && temp_c < 125.0 {
        Some(temp_c)
    } else {
        None
    }
}

/// Formats battery time remaining in minutes compactly (`"4h 41m"`, `"45m"`).
pub fn format_battery_duration(mins: u32) -> String {
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 {
        format!("{}h {}m", h, m)
    } else {
        format!("{}m", m)
    }
}

pub(crate) fn build_battery_details(raw: &RawBatteryProps) -> (BatteryDetails, BatteryBasicFlags) {
    let cycle_count = raw.cycle_count.and_then(|v| if v >= 0 { u32::try_from(v).ok() } else { None });
    let design_cycle_count = raw
        .design_cycle_count
        .and_then(|v| if v > 0 { u32::try_from(v).ok() } else { None });

    let design_capacity_mah = raw
        .design_capacity
        .and_then(|v| if v > 100 { u32::try_from(v).ok() } else { None });

    // Prefer NominalChargeCapacity (closest to macOS Battery Health %), then AppleRawMaxCapacity / FullChargeCapacity.
    let max_capacity_mah = raw
        .nominal_charge_capacity
        .or(raw.raw_max_capacity)
        .or(raw.full_charge_capacity)
        .or_else(|| raw.legacy_max_capacity.filter(|&v| v > 100))
        .and_then(|v| if v > 100 { u32::try_from(v).ok() } else { None });

    let current_capacity_mah = raw
        .raw_current_capacity
        .or(raw.remaining_capacity)
        .and_then(|v| if v >= 0 { u32::try_from(v).ok() } else { None });

    let health_pct = match (max_capacity_mah, design_capacity_mah) {
        (Some(max_c), Some(design_c)) => compute_health_pct(max_c, design_c),
        _ => None,
    };

    let time_to_empty_mins = raw
        .avg_time_to_empty
        .and_then(filter_valid_minutes)
        .or_else(|| raw.instant_time_to_empty.and_then(filter_valid_minutes))
        .or_else(|| raw.time_remaining.and_then(filter_valid_minutes));

    let time_to_full_mins = raw.avg_time_to_full.and_then(filter_valid_minutes);

    let adapter_watts = raw
        .adapter_watts
        .and_then(|w| if w > 0 { u32::try_from(w).ok() } else { None })
        .or_else(|| match (raw.adapter_voltage_mv, raw.adapter_current_ma) {
            (Some(mv), Some(ma)) if mv > 0 && ma > 0 => {
                let w = ((mv as i64 * ma as i64) + 500_000) / 1_000_000;
                u32::try_from(w).ok().filter(|&x| x > 0)
            }
            _ => None,
        });

    let voltage_v = raw
        .voltage_mv
        .and_then(|mv| if mv > 0 { Some(mv as f32 / 1000.0) } else { None });

    let signed_amp = raw.instant_amperage_raw.or(raw.amperage_raw);
    let net_power_w = match (raw.voltage_mv, signed_amp) {
        (Some(mv), Some(ma)) => compute_net_power_w(mv, decode_signed_i64(ma)),
        _ => raw.battery_power_mw_raw.and_then(|mw| {
            let w = mw as f32 / 1000.0;
            if w.is_finite() && w.abs() <= 250.0 {
                Some(w)
            } else {
                None
            }
        }),
    };

    let temperature_c = raw.temperature_raw.and_then(decode_battery_temp_c);
    let fully_charged = raw.fully_charged.unwrap_or(false);

    // Derive percent for fallback paths: Apple Silicon CurrentCapacity is already 0..=100 when MaxCapacity == 100.
    let percent = match (raw.current_capacity_pct, raw.legacy_max_capacity) {
        (Some(cur), Some(100)) if (0..=100).contains(&cur) => Some(cur as u8),
        (Some(cur), Some(max)) if max > 0 && cur >= 0 => {
            Some((((cur as f64 / max as f64) * 100.0).round() as i64).clamp(0, 100) as u8)
        }
        _ => match (current_capacity_mah, max_capacity_mah) {
            (Some(cur), Some(max)) if max > 0 => {
                Some((((cur as f64 / max as f64) * 100.0).round() as i64).clamp(0, 100) as u8)
            }
            _ => None,
        },
    };

    let details = BatteryDetails {
        health_pct,
        cycle_count,
        design_cycle_count,
        design_capacity_mah,
        max_capacity_mah,
        current_capacity_mah,
        time_to_empty_mins,
        time_to_full_mins,
        adapter_watts,
        voltage_v,
        net_power_w,
        temperature_c,
        fully_charged,
    };

    let basic = BatteryBasicFlags {
        percent,
        is_charging: raw.is_charging,
        is_plugged: raw.external_connected,
    };

    (details, basic)
}

unsafe fn dict_get_raw_ptr(dict: CFDictionaryRef, key: &str) -> Option<*const c_void> {
    if dict.is_null() {
        return None;
    }
    let c_key = CString::new(key).ok()?;
    let cf_key = unsafe {
        CFStringCreateWithCString(kCFAllocatorDefault, c_key.as_ptr(), K_CF_STRING_ENCODING_UTF8)
    };
    if cf_key.is_null() {
        return None;
    }
    let _guard = CfOwned(cf_key);
    let val = unsafe { CFDictionaryGetValue(dict, cf_key) };
    if val.is_null() {
        None
    } else {
        Some(val)
    }
}

unsafe fn dict_get_i64(dict: CFDictionaryRef, key: &str) -> Option<i64> {
    let val = unsafe { dict_get_raw_ptr(dict, key)? };
    unsafe {
        if CFGetTypeID(val) == CFNumberGetTypeID() {
            let mut out: i64 = 0;
            if CFNumberGetValue(val, K_CF_NUMBER_SINT64_TYPE, &mut out as *mut i64 as *mut c_void)
                != 0
            {
                return Some(out);
            }
        }
    }
    None
}

unsafe fn dict_get_bool(dict: CFDictionaryRef, key: &str) -> Option<bool> {
    let val = unsafe { dict_get_raw_ptr(dict, key)? };
    unsafe {
        if CFGetTypeID(val) == CFBooleanGetTypeID() {
            return Some(CFBooleanGetValue(val) != 0);
        }
        if CFGetTypeID(val) == CFNumberGetTypeID() {
            let mut out: i64 = 0;
            if CFNumberGetValue(val, K_CF_NUMBER_SINT64_TYPE, &mut out as *mut i64 as *mut c_void)
                != 0
            {
                return Some(out != 0);
            }
        }
    }
    None
}

unsafe fn dict_get_subdict(dict: CFDictionaryRef, key: &str) -> Option<CFDictionaryRef> {
    let val = unsafe { dict_get_raw_ptr(dict, key)? };
    unsafe {
        if CFGetTypeID(val) == CFDictionaryGetTypeID() {
            Some(val)
        } else {
            None
        }
    }
}

/// Persistent sudoless IOKit `AppleSmartBattery` reader.
/// Releases the cached `io_service_t` cleanly on `Drop`.
pub struct BatteryReader {
    service: IoObjectT,
}

impl Default for BatteryReader {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for BatteryReader {
    fn drop(&mut self) {
        if self.service != 0 {
            unsafe {
                let _ = IOObjectRelease(self.service);
            }
            self.service = 0;
        }
    }
}

impl BatteryReader {
    pub fn new() -> Self {
        let service = Self::lookup_service();
        Self { service }
    }

    fn lookup_service() -> IoObjectT {
        let Ok(name) = CString::new("AppleSmartBattery") else {
            return 0;
        };
        unsafe {
            let matching = IOServiceMatching(name.as_ptr());
            if matching.is_null() {
                return 0;
            }
            // IOServiceGetMatchingService consumes one reference to `matching`.
            IOServiceGetMatchingService(0, matching as CFDictionaryRef)
        }
    }

    /// Reads extended battery telemetry, returning `None` on desktop Macs or when unavailable.
    #[allow(dead_code)]
    pub fn read(&mut self) -> Option<BatteryDetails> {
        self.read_with_basic().map(|(details, _)| details)
    }

    /// Reads both extended `BatteryDetails` and basic battery percentage/charging/plugged flags.
    pub fn read_with_basic(&mut self) -> Option<(BatteryDetails, BatteryBasicFlags)> {
        if self.service == 0 {
            self.service = Self::lookup_service();
        }
        if self.service == 0 {
            return None;
        }

        let mut props: CFMutableDictionaryRef = ptr::null_mut();
        let kr = unsafe {
            IORegistryEntryCreateCFProperties(self.service, &mut props, kCFAllocatorDefault, 0)
        };
        if kr != KERN_SUCCESS || props.is_null() {
            // Re-try service lookup once in case the registry node restarted.
            unsafe {
                let _ = IOObjectRelease(self.service);
            }
            self.service = Self::lookup_service();
            if self.service == 0 {
                return None;
            }
            props = ptr::null_mut();
            let kr2 = unsafe {
                IORegistryEntryCreateCFProperties(self.service, &mut props, kCFAllocatorDefault, 0)
            };
            if kr2 != KERN_SUCCESS || props.is_null() {
                return None;
            }
        }

        let _props_guard = CfOwned(props as CFTypeRef);
        let dict = props as CFDictionaryRef;

        unsafe {
            // Skip desktops / entries without a physical battery installed
            if dict_get_bool(dict, "BatteryInstalled") == Some(false) {
                return None;
            }

            let bat_data = dict_get_subdict(dict, "BatteryData");
            let adapter_data = dict_get_subdict(dict, "AdapterDetails");

            let raw = RawBatteryProps {
                cycle_count: dict_get_i64(dict, "CycleCount"),
                design_cycle_count: dict_get_i64(dict, "DesignCycleCount9C"),
                design_capacity: dict_get_i64(dict, "DesignCapacity")
                    .or_else(|| bat_data.and_then(|d| dict_get_i64(d, "DesignCapacity"))),
                nominal_charge_capacity: dict_get_i64(dict, "NominalChargeCapacity")
                    .or_else(|| bat_data.and_then(|d| dict_get_i64(d, "NominalChargeCapacity"))),
                raw_max_capacity: dict_get_i64(dict, "AppleRawMaxCapacity")
                    .or_else(|| bat_data.and_then(|d| dict_get_i64(d, "AppleRawMaxCapacity"))),
                full_charge_capacity: dict_get_i64(dict, "FullChargeCapacity")
                    .or_else(|| bat_data.and_then(|d| dict_get_i64(d, "FullChargeCapacity"))),
                legacy_max_capacity: dict_get_i64(dict, "MaxCapacity"),
                raw_current_capacity: dict_get_i64(dict, "AppleRawCurrentCapacity")
                    .or_else(|| bat_data.and_then(|d| dict_get_i64(d, "AppleRawCurrentCapacity"))),
                remaining_capacity: bat_data
                    .and_then(|d| dict_get_i64(d, "RemainingCapacity"))
                    .or_else(|| dict_get_i64(dict, "CurrentCapacity")),
                current_capacity_pct: dict_get_i64(dict, "CurrentCapacity"),
                avg_time_to_empty: dict_get_i64(dict, "AvgTimeToEmpty")
                    .or_else(|| bat_data.and_then(|d| dict_get_i64(d, "AvgTimeToEmpty"))),
                instant_time_to_empty: dict_get_i64(dict, "InstantTimeToEmpty"),
                time_remaining: dict_get_i64(dict, "TimeRemaining"),
                avg_time_to_full: dict_get_i64(dict, "AvgTimeToFull"),
                voltage_mv: dict_get_i64(dict, "Voltage")
                    .or_else(|| dict_get_i64(dict, "AppleRawBatteryVoltage")),
                instant_amperage_raw: dict_get_i64(dict, "InstantAmperage"),
                amperage_raw: dict_get_i64(dict, "Amperage"),
                battery_power_mw_raw: bat_data.and_then(|d| dict_get_i64(d, "BatteryPower")),
                adapter_watts: adapter_data.and_then(|d| dict_get_i64(d, "Watts")),
                adapter_voltage_mv: adapter_data.and_then(|d| dict_get_i64(d, "AdapterVoltage")),
                adapter_current_ma: adapter_data.and_then(|d| dict_get_i64(d, "Current")),
                temperature_raw: dict_get_i64(dict, "Temperature"),
                is_charging: dict_get_bool(dict, "IsCharging"),
                external_connected: dict_get_bool(dict, "ExternalConnected"),
                fully_charged: dict_get_bool(dict, "FullyCharged"),
            };

            Some(build_battery_details(&raw))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_signed_amperage_twos_complement_and_net_power() {
        // Real observed Apple Silicon AppleSmartBattery InstantAmperage value (`-2529` mA)
        let raw_u64: u64 = 18_446_744_073_709_549_087;
        let signed_ma = decode_signed_i64(raw_u64 as i64);
        assert_eq!(signed_ma, -2529);

        let discharging_w = compute_net_power_w(12_472, signed_ma).expect("net power");
        assert!(discharging_w < -31.0 && discharging_w > -32.0, "got {discharging_w}");

        let charging_w = compute_net_power_w(12_600, 2100).expect("charging power");
        assert!(charging_w > 26.0 && charging_w < 27.0, "got {charging_w}");
    }

    #[test]
    fn test_health_pct_and_invalid_minutes_filtering() {
        let health = compute_health_pct(4405, 4629).expect("health %");
        assert!((health - 95.16).abs() < 0.1, "got {health}");
        assert_eq!(compute_health_pct(5000, 4629), Some(100.0));
        assert_eq!(compute_health_pct(4000, 0), None);

        assert_eq!(filter_valid_minutes(65535), None);
        assert_eq!(filter_valid_minutes(0), None);
        assert_eq!(filter_valid_minutes(-1), None);
        assert_eq!(filter_valid_minutes(281), Some(281));
    }

    #[test]
    fn test_build_battery_details_apple_silicon_payload() {
        let raw = RawBatteryProps {
            cycle_count: Some(133),
            design_cycle_count: Some(1000),
            design_capacity: Some(4629),
            nominal_charge_capacity: Some(4405),
            raw_max_capacity: Some(4278),
            legacy_max_capacity: Some(100),
            raw_current_capacity: Some(3865),
            current_capacity_pct: Some(95),
            avg_time_to_empty: Some(281),
            time_remaining: Some(65535),
            avg_time_to_full: Some(65535),
            voltage_mv: Some(12_472),
            instant_amperage_raw: Some(18_446_744_073_709_549_087u64 as i64),
            adapter_watts: Some(50),
            is_charging: Some(false),
            external_connected: Some(true),
            fully_charged: Some(false),
            ..Default::default()
        };

        let (details, basic) = build_battery_details(&raw);
        assert_eq!(details.cycle_count, Some(133));
        assert_eq!(details.design_cycle_count, Some(1000));
        assert_eq!(details.time_to_empty_mins, Some(281));
        assert_eq!(details.time_to_full_mins, None);
        assert_eq!(details.adapter_watts, Some(50));
        assert!((details.health_pct.unwrap() - 95.16).abs() < 0.1);
        assert!(details.net_power_w.unwrap() < 0.0);
        assert_eq!(basic.percent, Some(95));
        assert_eq!(basic.is_charging, Some(false));
        assert_eq!(basic.is_plugged, Some(true));
    }

    #[test]
    fn test_format_duration_and_temp_decode() {
        assert_eq!(format_battery_duration(281), "4h 41m");
        assert_eq!(format_battery_duration(45), "45m");

        // 29.85 °C in centi-Kelvin (30300) and centi-Celsius (2985)
        let ck = decode_battery_temp_c(30_300).unwrap();
        let cc = decode_battery_temp_c(2_985).unwrap();
        assert!((ck - 29.85).abs() < 0.05);
        assert!((cc - 29.85).abs() < 0.05);
    }

    #[test]
    fn test_battery_reader_repeated_reads_no_crash() {
        let mut reader = BatteryReader::new();
        for _ in 0..10 {
            let _ = reader.read_with_basic();
        }
    }
}
