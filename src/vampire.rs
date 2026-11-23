//! Sudoless macOS Battery Vampire, Wakeups, Sleep Blockers & Overnight Sleep Drain Tracker.
//!
//! Reads per-process `rusage_info_v4` counters (`libproc::proc_pid_rusage`) for real
//! P/E QoS CPU time, package idle wakeups (`ri_pkg_idle_wkups`), interrupt wakeups
//! (`ri_interrupt_wkups`), and disk I/O bytes; enumerates live IOKit power assertions
//! via `IOPMCopyAssertionsByProcess` for display/system sleep blockers; and tracks
//! sleep/wake durations, wake reasons, `pmset -g stats` DarkWake counts, and overnight
//! battery drain across sleep intervals.

use crate::processes::{resolve_process_name, ticks_to_ns, timebase_ratio};
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::process::Command;
use std::ptr;
use std::time::{Duration, Instant};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {}

const RUSAGE_INFO_V4: c_int = 4;
const KERN_SUCCESS: i32 = 0;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;

type CFTypeRef = *const c_void;
type CFTypeID = usize;
type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFArrayRef = *const c_void;
type CFNumberRef = *const c_void;

/// Exact layout of `struct rusage_info_v4` from `<sys/resource.h>` (16-byte UUID + 35 x u64).
#[repr(C)]
#[derive(Clone, Copy)]
struct RusageInfoV4 {
    ri_uuid: [u8; 16],
    ri_user_time: u64,
    ri_system_time: u64,
    ri_pkg_idle_wkups: u64,
    ri_interrupt_wkups: u64,
    ri_pageins: u64,
    ri_wired_size: u64,
    ri_resident_size: u64,
    ri_phys_footprint: u64,
    ri_proc_start_abstime: u64,
    ri_proc_exit_abstime: u64,
    ri_child_user_time: u64,
    ri_child_system_time: u64,
    ri_child_pkg_idle_wkups: u64,
    ri_child_interrupt_wkups: u64,
    ri_child_pageins: u64,
    ri_child_elapsed_abstime: u64,
    ri_diskio_bytesread: u64,
    ri_diskio_byteswritten: u64,
    ri_cpu_time_qos_default: u64,
    ri_cpu_time_qos_maintenance: u64,
    ri_cpu_time_qos_background: u64,
    ri_cpu_time_qos_utility: u64,
    ri_cpu_time_qos_legacy: u64,
    ri_cpu_time_qos_user_initiated: u64,
    ri_cpu_time_qos_user_interactive: u64,
    ri_billed_system_time: u64,
    ri_serviced_system_time: u64,
    ri_logical_writes: u64,
    ri_lifetime_max_phys_footprint: u64,
    ri_instructions: u64,
    ri_cycles: u64,
    ri_billed_energy: u64,
    ri_serviced_energy: u64,
    ri_interval_max_phys_footprint: u64,
    ri_runnable_time: u64,
}

const _: () = assert!(std::mem::size_of::<RusageInfoV4>() == 296);

impl Default for RusageInfoV4 {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

/// Exact 64-bit macOS `struct timeval` layout returned by `kern.sleeptime` / `kern.waketime`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TimeVal {
    tv_sec: i64,
    tv_usec: i32,
}

const _: () = assert!(std::mem::size_of::<TimeVal>() == 16);

unsafe extern "C" {
    static kCFAllocatorDefault: CFAllocatorRef;

    fn proc_listallpids(buffer: *mut c_void, buffersize: c_int) -> c_int;
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
    fn sysctlbyname(
        name: *const c_char,
        oldp: *mut c_void,
        oldlenp: *mut usize,
        newp: *mut c_void,
        newlen: usize,
    ) -> c_int;
    fn mach_absolute_time() -> u64;
    fn mach_continuous_time() -> u64;

    fn IOPMCopyAssertionsByProcess(assertions_by_pid: *mut CFDictionaryRef) -> i32;

    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFDictionaryGetTypeID() -> CFTypeID;
    fn CFDictionaryGetCount(the_dict: CFDictionaryRef) -> isize;
    fn CFDictionaryGetKeysAndValues(
        the_dict: CFDictionaryRef,
        keys: *mut *const c_void,
        values: *mut *const c_void,
    );
    fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFArrayGetTypeID() -> CFTypeID;
    fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> *const c_void;
    fn CFNumberGetTypeID() -> CFTypeID;
    fn CFNumberGetValue(number: CFNumberRef, the_type: isize, value_ptr: *mut c_void) -> u8;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;
}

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

/// Classification badge describing why a process is draining battery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VampireTag {
    #[default]
    Normal,
    HeavyDrain,
    WakeupStorm,
    SleepBlocker,
    DiskChurn,
}

impl VampireTag {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Active",
            Self::HeavyDrain => "Heavy Drain",
            Self::WakeupStorm => "Wakeup Storm",
            Self::SleepBlocker => "Sleep Blocker",
            Self::DiskChurn => "Disk Churn",
        }
    }

    pub fn severity(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::DiskChurn | Self::WakeupStorm => 1,
            Self::HeavyDrain | Self::SleepBlocker => 2,
        }
    }
}

/// Per-process battery drain, wakeups, disk churn, and sleep blocker sample.
#[derive(Debug, Clone, PartialEq)]
pub struct VampireProcess {
    pub pid: i32,
    pub name: String,
    pub energy_impact: f32,
    pub cpu_pct: f32,
    pub pkg_wakeups_per_sec: f32,
    pub intr_wakeups_per_sec: f32,
    pub disk_mb_per_sec: f32,
    pub est_watts: f32,
    pub preventing_sleep: bool,
    pub tag: VampireTag,
}

/// Active IOKit power assertion blocking display or system sleep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SleepBlocker {
    pub pid: i32,
    pub name: String,
    pub blocks_display: bool,
    pub blocks_system: bool,
    pub reason: String,
}

impl SleepBlocker {
    pub fn scope_label(&self) -> &'static str {
        match (self.blocks_display, self.blocks_system) {
            (true, true) => "Display+Sleep",
            (true, false) => "Display",
            (false, true) => "Sleep",
            (false, false) => "Assertion",
        }
    }
}

/// System-wide cumulative sleep & DarkWake counters from `pmset -g stats`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PmsetSleepStats {
    pub sleep_count: u32,
    pub dark_wake_count: u32,
    pub user_wake_count: u32,
}

/// Recorded summary of the most recent system sleep / overnight drain session.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SleepSessionSummary {
    pub duration_secs: u64,
    pub wake_reason: String,
    pub drain_pct: Option<u8>,
    pub drain_mah: Option<u32>,
    pub drain_pct_per_hr: Option<f32>,
    pub on_battery: bool,
    pub dark_wakes_delta: Option<u32>,
    pub high_sleep_drain: bool,
}

/// Complete battery vampire, wakeups, sleep assertions & sleep drain report.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VampireReport {
    pub top_vampires: Vec<VampireProcess>,
    pub sleep_blockers: Vec<SleepBlocker>,
    pub total_pkg_wakeups_per_sec: f32,
    pub total_intr_wakeups_per_sec: f32,
    pub total_energy_impact: f32,
    pub ready: bool,
    pub last_sleep: Option<SleepSessionSummary>,
    pub pmset_stats: Option<PmsetSleepStats>,
}

// ============================================================================
// Pure Scoring, Classification & Formatting Helpers
// ============================================================================

/// Computes composite Activity-Monitor-inspired Energy Impact score (0..~250+).
///
/// Weights P-core / user-interactive / initiated / default CPU work higher than
/// background / maintenance / E-core-friendly QoS CPU work, and penalizes idle-package
/// wakeups, interrupt wakeups, heavy disk throughput, and sleep assertions.
#[allow(clippy::too_many_arguments)]
pub fn compute_energy_impact(
    p_qos_pct: f32,
    e_qos_pct: f32,
    total_cpu_pct: f32,
    pkg_wk_s: f32,
    intr_wk_s: f32,
    disk_mb_s: f32,
    blocks_display: bool,
    blocks_system: bool,
) -> f32 {
    let p = if p_qos_pct.is_finite() { p_qos_pct.max(0.0) } else { 0.0 };
    let e = if e_qos_pct.is_finite() { e_qos_pct.max(0.0) } else { 0.0 };
    let tot = if total_cpu_pct.is_finite() {
        total_cpu_pct.max(0.0)
    } else {
        0.0
    };
    let cpu_weighted = if p + e > 0.01 {
        p * 1.0 + e * 0.45
    } else {
        tot * 0.85
    };

    let pkg = if pkg_wk_s.is_finite() { pkg_wk_s.max(0.0) } else { 0.0 };
    let intr = if intr_wk_s.is_finite() {
        intr_wk_s.max(0.0)
    } else {
        0.0
    };
    let disk = if disk_mb_s.is_finite() {
        disk_mb_s.max(0.0)
    } else {
        0.0
    };

    let wakeup_impact = pkg * 0.12 + intr * 0.015;
    let disk_impact = (disk * 0.6).min(15.0);
    let sleep_penalty =
        (if blocks_display { 4.0 } else { 0.0 }) + (if blocks_system { 2.5 } else { 0.0 });

    let total = cpu_weighted + wakeup_impact + disk_impact + sleep_penalty;
    if total.is_finite() {
        total.max(0.0)
    } else {
        0.0
    }
}

/// Classifies the primary reason a process ranks as a battery vampire.
pub fn classify_vampire(
    impact: f32,
    cpu_pct: f32,
    pkg_wk_s: f32,
    intr_wk_s: f32,
    disk_mb_s: f32,
    preventing_sleep: bool,
) -> VampireTag {
    if preventing_sleep {
        VampireTag::SleepBlocker
    } else if pkg_wk_s >= 25.0 || (intr_wk_s >= 150.0 && cpu_pct < 25.0) {
        VampireTag::WakeupStorm
    } else if impact >= 35.0 || cpu_pct >= 40.0 {
        VampireTag::HeavyDrain
    } else if disk_mb_s >= 15.0 {
        VampireTag::DiskChurn
    } else {
        VampireTag::Normal
    }
}

/// Normalizes verbose kernel `kern.wakereason` strings into concise human labels.
pub fn parse_wake_reason(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "System Wake".to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("usb-c") || lower.contains("usb") {
        "USB-C".to_string()
    } else if lower.contains("lid") {
        "Lid Open".to_string()
    } else if lower.contains("rtc") || lower.contains("alarm") {
        "RTC / DarkWake".to_string()
    } else if lower.contains("darkpme") || lower.contains("dark") {
        "DarkWake".to_string()
    } else if lower.contains("wlan") || lower.contains("wifi") || lower.contains("wi-fi") {
        "Wi-Fi".to_string()
    } else if lower.contains("bt")
        || lower.contains("bluetooth")
        || lower.contains("hid")
        || lower.contains("keyboard")
    {
        "BT / HID".to_string()
    } else if lower.contains("powerbutton") || lower.contains("pwrb") || lower.contains("button") {
        "Power Btn".to_string()
    } else {
        let first_tok = trimmed
            .split_whitespace()
            .find(|s| !s.is_empty())
            .unwrap_or(trimmed);
        first_tok.chars().take(22).collect()
    }
}

/// Parses `Sleep Count`, `Dark Wake Count`, and `User Wake Count` from `pmset -g stats`.
pub fn parse_pmset_stats(output: &str) -> Option<PmsetSleepStats> {
    let mut stats = PmsetSleepStats::default();
    let mut matched = 0u8;

    for line in output.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Sleep Count:") {
            if let Ok(v) = rest.trim().parse::<u32>() {
                stats.sleep_count = v;
                matched += 1;
            }
        } else if let Some(rest) = l.strip_prefix("Dark Wake Count:") {
            if let Ok(v) = rest.trim().parse::<u32>() {
                stats.dark_wake_count = v;
                matched += 1;
            }
        } else if let Some(rest) = l.strip_prefix("User Wake Count:") {
            if let Ok(v) = rest.trim().parse::<u32>() {
                stats.user_wake_count = v;
                matched += 1;
            }
        }
    }

    if matched > 0 {
        Some(stats)
    } else {
        None
    }
}

pub fn format_power_compact(watts: f32) -> String {
    let w = if watts.is_finite() { watts.max(0.0) } else { 0.0 };
    if w >= 1.0 {
        format!("{:.1}W", w)
    } else if w >= 0.05 {
        format!("{:.0}mW", (w * 1000.0).round())
    } else {
        "<0.1W".to_string()
    }
}

pub fn format_wakeups_compact(wk_per_sec: f32) -> String {
    let w = if wk_per_sec.is_finite() {
        wk_per_sec.max(0.0)
    } else {
        0.0
    };
    if w >= 1000.0 {
        format!("{:.1}k/s", w / 1000.0)
    } else {
        format!("{:.0}/s", w.round())
    }
}

pub fn format_sleep_duration(secs: u64) -> String {
    if secs >= 3600 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        format!("{}h {}m", h, m)
    } else if secs >= 60 {
        format!("{}m", secs / 60)
    } else {
        format!("{}s", secs)
    }
}

// ============================================================================
// Native macOS Sysctl / pmset / IOKit Sleep Assertions Readers
// ============================================================================

fn read_sysctl_timeval(name: &str) -> Option<i64> {
    let c_name = CString::new(name).ok()?;
    let mut tv = TimeVal::default();
    let mut size = std::mem::size_of::<TimeVal>();
    let rc = unsafe {
        sysctlbyname(
            c_name.as_ptr(),
            &mut tv as *mut TimeVal as *mut c_void,
            &mut size,
            ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && tv.tv_sec > 0 {
        Some(tv.tv_sec)
    } else {
        None
    }
}

fn read_sysctl_string(name: &str) -> Option<String> {
    let c_name = CString::new(name).ok()?;
    let mut buf = [0u8; 256];
    let mut size = buf.len();
    let rc = unsafe {
        sysctlbyname(
            c_name.as_ptr(),
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
            ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && size > 0 {
        let used = size.min(buf.len());
        let s = std::str::from_utf8(&buf[..used]).ok()?;
        let clean = s.trim_end_matches('\0').trim();
        if !clean.is_empty() {
            return Some(clean.to_string());
        }
    }
    None
}

/// Fast kernel wake timestamp check (`kern.waketime`) for background wake change detection.
pub fn read_kernel_waketime_sec() -> Option<i64> {
    read_sysctl_timeval("kern.waketime")
}

/// Reads `(kern.sleeptime, kern.waketime, kern.wakereason)` via `sysctlbyname`.
pub fn read_kernel_sleep_wake() -> (Option<i64>, Option<i64>, Option<String>) {
    (
        read_sysctl_timeval("kern.sleeptime"),
        read_sysctl_timeval("kern.waketime"),
        read_sysctl_string("kern.wakereason"),
    )
}

/// Reads cumulative sleep / DarkWake stats via `/usr/bin/pmset -g stats`.
///
/// Only call from a background thread (on startup / wake transition) or CLI commands;
/// never call on the main UI thread. Returns `None` gracefully inside sandboxes.
pub fn read_pmset_sleep_stats() -> Option<PmsetSleepStats> {
    let out = Command::new("/usr/bin/pmset")
        .args(["-g", "stats"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_pmset_stats(&text)
}

fn cumulative_system_sleep_secs() -> u64 {
    let cont = unsafe { mach_continuous_time() };
    let abs = unsafe { mach_absolute_time() };
    let sleep_ticks = cont.saturating_sub(abs);
    let (numer, denom) = timebase_ratio();
    ticks_to_ns(sleep_ticks, numer, denom) / 1_000_000_000
}

unsafe fn cf_dict_get_str(dict: CFDictionaryRef, key: &str) -> Option<String> {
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
        return None;
    }
    unsafe {
        if CFGetTypeID(val) != CFStringGetTypeID() {
            return None;
        }
        let mut buf = [0 as c_char; 256];
        if CFStringGetCString(
            val,
            buf.as_mut_ptr(),
            buf.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
        ) != 0
        {
            let s = CStr::from_ptr(buf.as_ptr()).to_str().ok()?.trim();
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

unsafe fn cf_dict_get_i64(dict: CFDictionaryRef, key: &str) -> Option<i64> {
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
        return None;
    }
    unsafe {
        if CFGetTypeID(val) == CFNumberGetTypeID() {
            let mut out: i64 = 0;
            if CFNumberGetValue(
                val,
                K_CF_NUMBER_SINT64_TYPE,
                &mut out as *mut i64 as *mut c_void,
            ) != 0
            {
                return Some(out);
            }
        }
    }
    None
}

/// Enumerates active user-space display/system sleep assertions via `IOPMCopyAssertionsByProcess`.
///
/// Gracefully returns an empty `Vec` if IOKit denies access (e.g. inside strict sandboxes).
pub fn sample_sleep_blockers() -> Vec<SleepBlocker> {
    let mut dict: CFDictionaryRef = ptr::null();
    let kr = unsafe { IOPMCopyAssertionsByProcess(&mut dict) };
    if kr != KERN_SUCCESS || dict.is_null() {
        return Vec::new();
    }
    let _dict_guard = CfOwned(dict);

    unsafe {
        if CFGetTypeID(dict) != CFDictionaryGetTypeID() {
            return Vec::new();
        }
        let count = CFDictionaryGetCount(dict);
        if count <= 0 {
            return Vec::new();
        }
        let n = count as usize;
        let mut keys: Vec<*const c_void> = vec![ptr::null(); n];
        let mut vals: Vec<*const c_void> = vec![ptr::null(); n];
        CFDictionaryGetKeysAndValues(dict, keys.as_mut_ptr(), vals.as_mut_ptr());

        let mut merged: HashMap<i32, (bool, bool, String)> = HashMap::with_capacity(n);

        for i in 0..n {
            let key = keys[i];
            let val = vals[i];
            if key.is_null() || val.is_null() {
                continue;
            }
            if CFGetTypeID(key) != CFNumberGetTypeID() || CFGetTypeID(val) != CFArrayGetTypeID() {
                continue;
            }
            let mut raw_pid: i64 = 0;
            if CFNumberGetValue(
                key,
                K_CF_NUMBER_SINT64_TYPE,
                &mut raw_pid as *mut i64 as *mut c_void,
            ) == 0
                || raw_pid <= 0
            {
                continue;
            }
            let owner_pid = raw_pid as i32;

            let arr_cnt = CFArrayGetCount(val);
            for j in 0..arr_cnt {
                let entry = CFArrayGetValueAtIndex(val, j);
                if entry.is_null() || CFGetTypeID(entry) != CFDictionaryGetTypeID() {
                    continue;
                }
                let level = cf_dict_get_i64(entry, "AssertLevel").unwrap_or(0);
                if level <= 0 {
                    continue;
                }
                let Some(assert_type) = cf_dict_get_str(entry, "AssertType") else {
                    continue;
                };
                let (blocks_display, blocks_system) = match assert_type.as_str() {
                    "PreventUserIdleDisplaySleep" | "NoDisplaySleepAssertion" => (true, false),
                    "PreventUserIdleSystemSleep"
                    | "PreventSystemSleep"
                    | "NoIdleSleepAssertion"
                    | "PreventDiskIdle" => (false, true),
                    _ => continue,
                };

                let assert_name = cf_dict_get_str(entry, "AssertName").unwrap_or_default();
                // Skip powerd's standard display-on blanket assertion
                if assert_name.starts_with("Powerd - Prevent sleep while display is on") {
                    continue;
                }

                // Attribute runningboardd/coreaudiod assertions to the client PID if specified
                let target_pid = cf_dict_get_i64(entry, "AssertionOnBehalfOfPID")
                    .and_then(|p| if p > 0 { i32::try_from(p).ok() } else { None })
                    .unwrap_or(owner_pid);

                let reason = if assert_name.is_empty() {
                    assert_type
                } else {
                    assert_name
                };

                let slot = merged.entry(target_pid).or_insert((false, false, String::new()));
                slot.0 |= blocks_display;
                slot.1 |= blocks_system;
                if slot.2.is_empty() || (!reason.is_empty() && blocks_display) {
                    slot.2 = reason;
                }
            }
        }

        let mut out: Vec<SleepBlocker> = merged
            .into_iter()
            .map(|(pid, (bd, bs, reason))| SleepBlocker {
                pid,
                name: resolve_process_name(pid),
                blocks_display: bd,
                blocks_system: bs,
                reason,
            })
            .collect();

        out.sort_by(|a, b| {
            b.blocks_display
                .cmp(&a.blocks_display)
                .then_with(|| b.blocks_system.cmp(&a.blocks_system))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        out
    }
}

// ============================================================================
// Sleep Drain & DarkWake Tracker
// ============================================================================

/// Tracks transitions across system sleep (`kern.sleeptime` / `kern.waketime`)
/// and correlates overnight battery % / mAh drain with `pmset -g stats` DarkWakes.
#[derive(Debug, Default)]
pub struct SleepTracker {
    last_waketime_sec: Option<i64>,
    prev_sleep_secs: Option<u64>,
    pre_sleep_battery_pct: Option<u8>,
    pre_sleep_battery_mah: Option<u32>,
    pre_sleep_plugged: bool,
    prev_pmset: Option<PmsetSleepStats>,
    pub latest_pmset: Option<PmsetSleepStats>,
    pub last_session: Option<SleepSessionSummary>,
}

impl SleepTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Reads current kernel sleep/wake sysctls + monotonic sleep clock and updates session state.
    pub fn observe_tick(
        &mut self,
        battery_pct: Option<u8>,
        battery_mah: Option<u32>,
        is_plugged: bool,
        pmset_stats: Option<PmsetSleepStats>,
    ) {
        let (sleeptime, waketime, reason) = read_kernel_sleep_wake();
        let cum_sleep = cumulative_system_sleep_secs();
        self.observe_state(
            sleeptime,
            waketime,
            reason,
            cum_sleep,
            battery_pct,
            battery_mah,
            is_plugged,
            pmset_stats,
        );
    }

    /// Pure deterministic transition handler (unit-testable offline).
    #[allow(clippy::too_many_arguments)]
    pub fn observe_state(
        &mut self,
        sleeptime_sec: Option<i64>,
        waketime_sec: Option<i64>,
        wake_reason: Option<String>,
        cumulative_sleep_secs: u64,
        battery_pct: Option<u8>,
        battery_mah: Option<u32>,
        is_plugged: bool,
        pmset_stats: Option<PmsetSleepStats>,
    ) {
        if pmset_stats.is_some() {
            self.latest_pmset = pmset_stats;
        }

        let Some(wake_sec) = waketime_sec.filter(|&w| w > 0) else {
            self.pre_sleep_battery_pct = battery_pct;
            self.pre_sleep_battery_mah = battery_mah;
            self.pre_sleep_plugged = is_plugged;
            self.prev_sleep_secs = Some(cumulative_sleep_secs);
            if pmset_stats.is_some() {
                self.prev_pmset = pmset_stats;
            }
            return;
        };

        let kernel_duration = sleeptime_sec
            .filter(|&s| s > 0 && wake_sec > s)
            .map(|s| (wake_sec - s) as u64)
            .unwrap_or(0);
        let reason_label = parse_wake_reason(wake_reason.as_deref().unwrap_or(""));

        match self.last_waketime_sec {
            None => {
                // First observation: seed baseline from kernel timestamps without fabricating drain.
                self.last_waketime_sec = Some(wake_sec);
                self.prev_sleep_secs = Some(cumulative_sleep_secs);
                self.pre_sleep_battery_pct = battery_pct;
                self.pre_sleep_battery_mah = battery_mah;
                self.pre_sleep_plugged = is_plugged;
                if pmset_stats.is_some() {
                    self.prev_pmset = pmset_stats;
                }
                if kernel_duration > 0 {
                    self.last_session = Some(SleepSessionSummary {
                        duration_secs: kernel_duration,
                        wake_reason: reason_label,
                        drain_pct: None,
                        drain_mah: None,
                        drain_pct_per_hr: None,
                        on_battery: !is_plugged,
                        dark_wakes_delta: None,
                        high_sleep_drain: false,
                    });
                }
            }
            Some(prev_wake) if wake_sec > prev_wake => {
                // Genuine sleep -> wake transition occurred while MacMon was running!
                let clock_delta = self
                    .prev_sleep_secs
                    .map(|p| cumulative_sleep_secs.saturating_sub(p))
                    .unwrap_or(0);
                let duration_secs = if clock_delta > 0 {
                    clock_delta
                } else {
                    kernel_duration
                };

                let on_battery = !self.pre_sleep_plugged && !is_plugged;
                let drain_pct = if on_battery {
                    match (self.pre_sleep_battery_pct, battery_pct) {
                        (Some(before), Some(after)) => Some(before.saturating_sub(after)),
                        _ => None,
                    }
                } else {
                    None
                };
                let drain_mah = if on_battery {
                    match (self.pre_sleep_battery_mah, battery_mah) {
                        (Some(before), Some(after)) => Some(before.saturating_sub(after)),
                        _ => None,
                    }
                } else {
                    None
                };
                let drain_pct_per_hr = match drain_pct {
                    Some(dp) if duration_secs >= 120 => {
                        Some(dp as f32 / (duration_secs as f32 / 3600.0))
                    }
                    _ => None,
                };
                let dark_wakes_delta = match (self.prev_pmset, self.latest_pmset) {
                    (Some(before), Some(after)) => {
                        Some(after.dark_wake_count.saturating_sub(before.dark_wake_count))
                    }
                    _ => None,
                };
                let high_sleep_drain = drain_pct_per_hr.is_some_and(|r| r >= 1.5)
                    || dark_wakes_delta.is_some_and(|d| d >= 6);

                self.last_session = Some(SleepSessionSummary {
                    duration_secs,
                    wake_reason: reason_label,
                    drain_pct,
                    drain_mah,
                    drain_pct_per_hr,
                    on_battery,
                    dark_wakes_delta,
                    high_sleep_drain,
                });

                self.last_waketime_sec = Some(wake_sec);
                self.prev_sleep_secs = Some(cumulative_sleep_secs);
                self.pre_sleep_battery_pct = battery_pct;
                self.pre_sleep_battery_mah = battery_mah;
                self.pre_sleep_plugged = is_plugged;
                if self.latest_pmset.is_some() {
                    self.prev_pmset = self.latest_pmset;
                }
            }
            Some(_) => {
                // Still in same awake session: continuously keep pre-sleep battery snapshot fresh.
                self.prev_sleep_secs = Some(cumulative_sleep_secs);
                self.pre_sleep_battery_pct = battery_pct;
                self.pre_sleep_battery_mah = battery_mah;
                self.pre_sleep_plugged = is_plugged;
                if self.prev_pmset.is_none() && self.latest_pmset.is_some() {
                    self.prev_pmset = self.latest_pmset;
                }
            }
        }
    }
}

// ============================================================================
// Lazy Stateful Battery Vampire Sampler
// ============================================================================

#[derive(Clone, Copy)]
struct PrevRusageSample {
    cpu_ns: u64,
    p_qos_ns: u64,
    e_qos_ns: u64,
    pkg_idle_wkups: u64,
    intr_wkups: u64,
    disk_bytes: u64,
}

#[derive(Clone, Copy)]
struct RawVampireCandidate {
    pid: i32,
    energy_impact: f32,
    cpu_pct: f32,
    pkg_wk_s: f32,
    intr_wk_s: f32,
    disk_mb_s: f32,
    preventing_sleep: bool,
    tag: VampireTag,
}

/// Lazy per-process Energy Impact & wakeups sampler paired with [`SleepTracker`].
///
/// Only enumerates processes when explicitly sampled (dropdown open or CLI `--once`).
pub struct VampireSampler {
    prev_rusage: HashMap<i32, PrevRusageSample>,
    last_sample_at: Option<Instant>,
    pid_scratch: Vec<i32>,
    pub sleep_tracker: SleepTracker,
}

impl Default for VampireSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl VampireSampler {
    pub fn new() -> Self {
        Self {
            prev_rusage: HashMap::new(),
            last_sample_at: None,
            pid_scratch: Vec::with_capacity(512),
            sleep_tracker: SleepTracker::new(),
        }
    }

    pub fn is_cold(&self) -> bool {
        self.last_sample_at
            .map_or(true, |t| t.elapsed() > Duration::from_secs(10))
    }

    /// Releases tracked PID deltas when the dropdown menu closes (preserves `sleep_tracker`).
    pub fn clear_process_history(&mut self) {
        self.prev_rusage.clear();
        self.last_sample_at = None;
    }

    /// Clears both per-process history and sleep session state when toggled OFF.
    pub fn reset_all(&mut self) {
        self.clear_process_history();
        self.sleep_tracker.reset();
    }

    /// Samples per-process Energy Impact, package/interrupt wakeups, and sleep assertions.
    ///
    /// Resolves process names ONLY for the top `limit` winners (plus sleep blockers).
    pub fn sample(&mut self, limit: usize, reference_power_w: f32) -> VampireReport {
        let now = Instant::now();
        let elapsed_ns = self
            .last_sample_at
            .map(|prev| now.saturating_duration_since(prev).as_nanos())
            .filter(|&ns| ns >= 50_000_000 && ns <= 15_000_000_000);
        let ready = elapsed_ns.is_some() && !self.prev_rusage.is_empty();
        let elapsed_secs = elapsed_ns.map(|ns| ns as f64 / 1_000_000_000.0).unwrap_or(0.0);

        let sleep_blockers = sample_sleep_blockers();
        let blocker_map: HashMap<i32, (bool, bool)> = sleep_blockers
            .iter()
            .map(|b| (b.pid, (b.blocks_display, b.blocks_system)))
            .collect();

        let count_hint = unsafe { proc_listallpids(ptr::null_mut(), 0) };
        if count_hint <= 0 {
            return VampireReport {
                sleep_blockers,
                last_sleep: self.sleep_tracker.last_session.clone(),
                pmset_stats: self.sleep_tracker.latest_pmset,
                ..Default::default()
            };
        }

        let cap = (count_hint as usize).saturating_add(64);
        self.pid_scratch.resize(cap, 0);
        let bytes_written = unsafe {
            proc_listallpids(
                self.pid_scratch.as_mut_ptr() as *mut c_void,
                (self.pid_scratch.len() * std::mem::size_of::<i32>()) as c_int,
            )
        };
        if bytes_written <= 0 {
            return VampireReport {
                sleep_blockers,
                last_sleep: self.sleep_tracker.last_session.clone(),
                pmset_stats: self.sleep_tracker.latest_pmset,
                ..Default::default()
            };
        }
        let pid_count =
            (bytes_written as usize / std::mem::size_of::<i32>()).min(self.pid_scratch.len());

        let (numer, denom) = timebase_ratio();
        let mut next_rusage = HashMap::with_capacity(pid_count);
        let mut candidates = Vec::with_capacity(pid_count);
        let mut total_pkg_wk = 0.0_f32;
        let mut total_intr_wk = 0.0_f32;
        let mut total_impact = 0.0_f32;

        for idx in 0..pid_count {
            let pid = self.pid_scratch[idx];
            if pid <= 0 {
                continue;
            }
            let mut ru = RusageInfoV4::default();
            let rc = unsafe {
                proc_pid_rusage(pid, RUSAGE_INFO_V4, &mut ru as *mut RusageInfoV4 as *mut c_void)
            };
            if rc != 0 {
                continue;
            }

            let cpu_ticks = ru.ri_user_time.saturating_add(ru.ri_system_time);
            let p_qos_ticks = ru
                .ri_cpu_time_qos_user_interactive
                .saturating_add(ru.ri_cpu_time_qos_user_initiated)
                .saturating_add(ru.ri_cpu_time_qos_default)
                .saturating_add(ru.ri_cpu_time_qos_legacy);
            let e_qos_ticks = ru
                .ri_cpu_time_qos_utility
                .saturating_add(ru.ri_cpu_time_qos_background)
                .saturating_add(ru.ri_cpu_time_qos_maintenance);

            let cur = PrevRusageSample {
                cpu_ns: ticks_to_ns(cpu_ticks, numer, denom),
                p_qos_ns: ticks_to_ns(p_qos_ticks, numer, denom),
                e_qos_ns: ticks_to_ns(e_qos_ticks, numer, denom),
                pkg_idle_wkups: ru.ri_pkg_idle_wkups,
                intr_wkups: ru.ri_interrupt_wkups,
                disk_bytes: ru
                    .ri_diskio_bytesread
                    .saturating_add(ru.ri_diskio_byteswritten),
            };
            next_rusage.insert(pid, cur);

            if !ready {
                continue;
            }
            let Some(prev) = self.prev_rusage.get(&pid) else {
                continue;
            };
            if elapsed_secs <= 0.0 {
                continue;
            }

            let cpu_pct =
                ((cur.cpu_ns.saturating_sub(prev.cpu_ns) as f64 / (elapsed_secs * 1e9)) * 100.0)
                    as f32;
            let p_qos_pct =
                ((cur.p_qos_ns.saturating_sub(prev.p_qos_ns) as f64 / (elapsed_secs * 1e9))
                    * 100.0) as f32;
            let e_qos_pct =
                ((cur.e_qos_ns.saturating_sub(prev.e_qos_ns) as f64 / (elapsed_secs * 1e9))
                    * 100.0) as f32;
            let pkg_wk_s =
                (cur.pkg_idle_wkups.saturating_sub(prev.pkg_idle_wkups) as f64 / elapsed_secs)
                    as f32;
            let intr_wk_s =
                (cur.intr_wkups.saturating_sub(prev.intr_wkups) as f64 / elapsed_secs) as f32;
            let disk_mb_s = (cur.disk_bytes.saturating_sub(prev.disk_bytes) as f64
                / (1024.0 * 1024.0 * elapsed_secs)) as f32;

            let (blocks_display, blocks_system) =
                blocker_map.get(&pid).copied().unwrap_or((false, false));
            let preventing_sleep = blocks_display || blocks_system;

            let impact = compute_energy_impact(
                p_qos_pct,
                e_qos_pct,
                cpu_pct,
                pkg_wk_s,
                intr_wk_s,
                disk_mb_s,
                blocks_display,
                blocks_system,
            );
            let tag = classify_vampire(
                impact,
                cpu_pct,
                pkg_wk_s,
                intr_wk_s,
                disk_mb_s,
                preventing_sleep,
            );

            total_pkg_wk += pkg_wk_s;
            total_intr_wk += intr_wk_s;
            total_impact += impact;

            candidates.push(RawVampireCandidate {
                pid,
                energy_impact: impact,
                cpu_pct,
                pkg_wk_s,
                intr_wk_s,
                disk_mb_s,
                preventing_sleep,
                tag,
            });
        }

        self.prev_rusage = next_rusage;
        self.last_sample_at = Some(now);

        candidates.sort_by(|a, b| {
            b.energy_impact
                .partial_cmp(&a.energy_impact)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.pkg_wk_s
                        .partial_cmp(&a.pkg_wk_s)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| {
                    b.cpu_pct
                        .partial_cmp(&a.cpu_pct)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.pid.cmp(&b.pid))
        });

        let ref_w = if reference_power_w.is_finite() {
            reference_power_w.max(0.5)
        } else {
            2.0
        };
        let impact_denom = total_impact.max(1.0);

        let top_vampires = if ready && limit > 0 {
            candidates
                .into_iter()
                .take(limit)
                .map(|c| VampireProcess {
                    pid: c.pid,
                    name: resolve_process_name(c.pid),
                    energy_impact: c.energy_impact,
                    cpu_pct: c.cpu_pct,
                    pkg_wakeups_per_sec: c.pkg_wk_s,
                    intr_wakeups_per_sec: c.intr_wk_s,
                    disk_mb_per_sec: c.disk_mb_s,
                    est_watts: (c.energy_impact / impact_denom) * ref_w,
                    preventing_sleep: c.preventing_sleep,
                    tag: c.tag,
                })
                .collect()
        } else {
            Vec::new()
        };

        VampireReport {
            top_vampires,
            sleep_blockers,
            total_pkg_wakeups_per_sec: total_pkg_wk,
            total_intr_wakeups_per_sec: total_intr_wk,
            total_energy_impact: total_impact,
            ready,
            last_sleep: self.sleep_tracker.last_session.clone(),
            pmset_stats: self.sleep_tracker.latest_pmset,
        }
    }

    /// Collects a warmup delta sample (for `--once` CLI or `--report`).
    pub fn sample_blocking(
        &mut self,
        warmup_ms: u64,
        limit: usize,
        reference_power_w: f32,
    ) -> VampireReport {
        let _ = self.sample(limit, reference_power_w);
        if warmup_ms > 0 {
            std::thread::sleep(Duration::from_millis(warmup_ms));
        }
        self.sample(limit, reference_power_w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rusage_v4_and_timeval_sizes_match_sdk() {
        assert_eq!(std::mem::size_of::<RusageInfoV4>(), 296);
        assert_eq!(std::mem::size_of::<TimeVal>(), 16);
    }

    #[test]
    fn test_energy_impact_scoring_and_vampire_classification() {
        // P-core workload scores noticeably higher than identical % on E/background QoS
        let p_score = compute_energy_impact(50.0, 0.0, 50.0, 10.0, 20.0, 0.0, false, false);
        let e_score = compute_energy_impact(0.0, 50.0, 50.0, 10.0, 20.0, 0.0, false, false);
        assert!(p_score > e_score + 20.0, "P={p_score}, E={e_score}");

        // NaN/negative inputs sanitize safely
        let safe = compute_energy_impact(f32::NAN, -5.0, f32::INFINITY, -1.0, f32::NAN, -2.0, true, false);
        assert!(safe.is_finite() && (safe - 4.0).abs() < 1e-4);

        assert_eq!(
            classify_vampire(10.0, 5.0, 2.0, 5.0, 0.0, true),
            VampireTag::SleepBlocker
        );
        assert_eq!(
            classify_vampire(8.0, 4.0, 42.0, 10.0, 0.0, false),
            VampireTag::WakeupStorm
        );
        assert_eq!(
            classify_vampire(60.0, 75.0, 8.0, 15.0, 0.0, false),
            VampireTag::HeavyDrain
        );
        assert_eq!(
            classify_vampire(12.0, 4.0, 2.0, 4.0, 28.0, false),
            VampireTag::DiskChurn
        );
        assert_eq!(
            classify_vampire(4.0, 3.0, 1.0, 5.0, 0.2, false),
            VampireTag::Normal
        );
    }

    #[test]
    fn test_parse_wake_reason_and_pmset_stats() {
        assert_eq!(
            parse_wake_reason("smc.sysState.Wake(0x70070000) USB-C_plug SMC.OutboxNotEmpty"),
            "USB-C"
        );
        assert_eq!(parse_wake_reason("SMC.OutboxNotEmpty LidOpen"), "Lid Open");
        assert_eq!(parse_wake_reason("RTC/Maintenance"), "RTC / DarkWake");
        assert_eq!(parse_wake_reason("DarkPME.WLAN"), "DarkWake");
        assert_eq!(parse_wake_reason(""), "System Wake");

        let sample_pmset = "\
Sleep Count:99
Dark Wake Count:94
User Wake Count:10
";
        let stats = parse_pmset_stats(sample_pmset).expect("parse pmset stats");
        assert_eq!(stats.sleep_count, 99);
        assert_eq!(stats.dark_wake_count, 94);
        assert_eq!(stats.user_wake_count, 10);
        assert_eq!(parse_pmset_stats("Internal failure: failed"), None);
    }

    #[test]
    fn test_sleep_tracker_detects_overnight_drain_and_darkwakes() {
        let mut tracker = SleepTracker::new();

        // 1. Pre-sleep baseline (plugged=false, 92%, 4100 mAh, DW=5)
        tracker.observe_state(
            Some(900),
            Some(1000),
            Some("LidOpen".into()),
            100,
            Some(94),
            Some(4200),
            false,
            Some(PmsetSleepStats {
                sleep_count: 10,
                dark_wake_count: 5,
                user_wake_count: 5,
            }),
        );
        // Awake work tick updates pre-sleep battery level right before closing lid (now 90%, 4000 mAh)
        tracker.observe_state(
            Some(900),
            Some(1000),
            Some("LidOpen".into()),
            100,
            Some(90),
            Some(4000),
            false,
            Some(PmsetSleepStats {
                sleep_count: 10,
                dark_wake_count: 5,
                user_wake_count: 5,
            }),
        );

        // 2. Wake after 5-hour overnight battery sleep -> 81% (-9%), 3600 mAh (-400 mAh), DW=14 (+9)
        tracker.observe_state(
            Some(2000),
            Some(20000),
            Some("smc.sysState.Wake(0x70) RTC Alarm".into()),
            100 + 18_000,
            Some(81),
            Some(3600),
            false,
            Some(PmsetSleepStats {
                sleep_count: 20,
                dark_wake_count: 14,
                user_wake_count: 6,
            }),
        );

        let sess = tracker.last_session.as_ref().expect("recorded sleep session");
        assert_eq!(sess.duration_secs, 18_000);
        assert_eq!(sess.wake_reason, "RTC / DarkWake");
        assert!(sess.on_battery);
        assert_eq!(sess.drain_pct, Some(9));
        assert_eq!(sess.drain_mah, Some(400));
        assert!((sess.drain_pct_per_hr.unwrap() - 1.8).abs() < 0.01);
        assert_eq!(sess.dark_wakes_delta, Some(9));
        assert!(sess.high_sleep_drain);
    }

    #[test]
    fn test_vampire_sampler_live_lifecycle() {
        let mut sampler = VampireSampler::new();
        assert!(sampler.is_cold());

        let first = sampler.sample(5, 8.0);
        assert!(!first.ready);
        assert!(first.top_vampires.is_empty());
        assert!(!sampler.is_cold());

        std::thread::sleep(Duration::from_millis(80));
        let second = sampler.sample(5, 8.0);
        assert!(second.ready);
        assert!(!second.top_vampires.is_empty());
        assert!(second.top_vampires.len() <= 5);
        for pair in second.top_vampires.windows(2) {
            assert!(pair[0].energy_impact >= pair[1].energy_impact - 1e-4);
        }

        sampler.clear_process_history();
        assert!(sampler.is_cold());
    }
}
